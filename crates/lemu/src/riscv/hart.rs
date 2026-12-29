//! Several harts in one machine, which take turns.
//!
//! The hart that makes the next step is in the machine itself, where the
//! interpreter reaches it directly. The others are parked beside it. Whose turn
//! it is, is always settled: whatever changes the machine from outside ends
//! with [`Machine::settle`], and so does each step that may end a turn.

use super::{
    Machine,
    csr::{Csrs, MACHINE},
    machine::Aside,
};
use crate::Computer;

/// Most harts that a machine can have.
pub(super) const HARTS: u8 = 8;

/// How the harts of a machine take turns. A turn also ends when its hart
/// sleeps, or when an `amoswap` finds the value that it stores: somebody has the
/// lock. Then the next one that is awake goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Turns {
    /// Steps of a turn, on average. At least 1.
    pub mean: u32,
    /// Lets turns have random lengths, from one step to twice the mean less one.
    /// They follow from this number, so the same one gives the same run.
    ///
    /// Without it every turn is as long as the others. That hides mistakes of
    /// programs whose harts depend on each other, because their loops fall into
    /// step with the turns.
    pub seed: Option<u64>,
}

impl Default for Turns {
    /// Random turns of 300 steps on average, always the same ones.
    ///
    /// A mistake that needs a switch in a short piece of a program shows the more
    /// often the shorter turns are, but each switch takes time of the host. At this
    /// length they cost a few percent more than very long turns.
    fn default() -> Self {
        Self {
            mean: 300,
            seed: Some(0),
        }
    }
}

/// What one hart has for itself, besides the memory and the devices that all
/// of them share.
#[derive(Clone, PartialEq)]
pub(super) struct HartState {
    /// Its number.
    pub id: u8,
    pub pc: u64,
    /// On RV32 the upper halves are zero.
    pub regs: [u64; 32],
    /// Narrower numbers have ones above them.
    pub floats: [u64; 32],
    pub privilege: u8,
    pub csrs: Csrs,
    /// What the last load-reserved has reserved. A trap ends it, so that no
    /// other context can use it by accident.
    pub reservation: Option<Reservation>,
    /// Interrupts sent from outside and not taken yet, as bits of `mip`.
    pub injected: u64,
    /// `WFI` has completed, and only something from outside can wake the hart.
    pub asleep: bool,
    /// The number of its protected memory in [`Caches`](super::cache::Caches),
    /// or 0 if it has to be looked up.
    pub protection: Aside<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Reservation {
    /// The address the program used.
    pub virt: u64,
    /// Where that is in RAM.
    pub place: usize,
    pub size: u8,
}

impl Reservation {
    /// Whether it has any of the `len` bytes at `place`.
    pub fn overlaps(&self, place: usize, len: usize) -> bool {
        self.place < place + len && place < self.place + usize::from(self.size)
    }
}

impl HartState {
    /// A hart at reset. It gets its number as an argument, as from firmware.
    pub fn new(id: u8, pc: u64, csrs: Csrs) -> Self {
        let mut regs = [0; 32];
        regs[10] = id.into();
        Self {
            id,
            pc,
            regs,
            floats: [0; 32],
            privilege: MACHINE,
            csrs,
            reservation: None,
            injected: 0,
            asleep: false,
            protection: Aside::default(),
        }
    }

    /// `x0` to `x31`, and from 32 on the floating point registers. Panics if
    /// there is no such register.
    pub fn register(&self, index: u8) -> u64 {
        match index {
            0..32 => self.regs[usize::from(index)],
            _ => self.floats[usize::from(index - 32)],
        }
    }
}

impl Machine {
    /// The state of a hart. Panics if there is none with this number.
    #[inline]
    pub(super) fn state(&self, hart: u8) -> &HartState {
        if hart == self.hart.id {
            return &self.hart;
        }
        let parked = self.parked.get(usize::from(hart));
        let parked = parked.and_then(Option::as_deref);
        parked.unwrap_or_else(|| panic!("there is no hart {hart}"))
    }

    /// Changes a hart that need not be the one that makes the next step. `change`
    /// finds it in the place of that one. Panics if there is none with this
    /// number.
    pub(super) fn change<T>(&mut self, hart: u8, change: impl FnOnce(&mut Self) -> T) -> T {
        let present = self.hart.id;
        assert!(hart < self.harts(), "there is no hart {hart}");
        self.seat(hart);
        let result = change(self);
        self.seat(present);
        self.settle();
        result
    }

    /// Puts a hart in the place of the one that is there, which is parked.
    fn seat(&mut self, hart: u8) {
        let parked = self.parked.get_mut(usize::from(hart));
        let Some(mut state) = parked.and_then(Option::take) else {
            return;
        };
        // What a hart has executed is counted from the steps of the machine only
        // while the steps are its own.
        let count = &mut self.hart.csrs.instret;
        *count = count.wrapping_add(self.steps);
        let count = &mut state.csrs.instret;
        *count = count.wrapping_sub(self.steps);
        std::mem::swap(&mut self.hart, &mut state);
        let place = usize::from(state.id);
        self.parked[place] = Some(state);
        self.caches.forget_mode();
        self.reconsider_interrupts();
    }

    /// Whether a hart can go on: `WFI` is over once an interrupt that the hart
    /// listens to is pending.
    #[inline]
    fn is_awake(&self, hart: &HartState) -> bool {
        !hart.asleep || self.pending(hart) & hart.csrs.mie != 0
    }

    /// Whether a hart has executed `WFI` and still waits for an interrupt: its program
    /// counter is past that instruction already, but none that is enabled in its `mie`
    /// is pending. Panics if there is no hart with this number.
    pub fn is_asleep(&self, hart: u8) -> bool {
        !self.is_awake(self.state(hart))
    }

    /// Leaves the hart asleep until an interrupt that it listens to is pending.
    /// If one is already, the hart and its turn go on.
    pub(super) fn sleep(&mut self) {
        self.hart.asleep = true;
        let awake = self.is_awake(&self.hart) || self.skip_sleep() == Some(self.hart.id);
        self.hart.asleep = !awake;
        self.reconsider_interrupts();
    }

    /// If all harts sleep, as the one in place does, the clock moves on at once
    /// to the first timer that wakes one. Tells which one that is.
    #[inline]
    fn skip_sleep(&mut self) -> Option<u8> {
        let present = &self.hart;
        let alarm = self.alarm(present, present.csrs.mie);
        let mut first = alarm.map(|ticks| (ticks, present.id));
        for hart in self.parked.iter().flatten() {
            if self.is_awake(hart) {
                return None;
            }
            if let Some(ticks) = self.alarm(hart, hart.csrs.mie)
                && first.is_none_or(|first| ticks < first.0)
            {
                first = Some((ticks, hart.id));
            }
        }
        let (ticks, hart) = first?;
        self.clock = self.clock.wrapping_add(ticks);
        Some(hart)
    }

    /// Whether the hart in place may not be the one that makes the next step.
    #[inline(always)]
    pub(super) fn turn_is_over(&self) -> bool {
        self.hart.asleep || self.steps >= self.turn_end
    }

    /// Sees to it that the hart in place is the one that makes the next step. To
    /// be called between steps when something may have ended a turn or a sleep.
    /// Doing it again changes nothing. If all harts sleep, the last one that went
    /// to sleep stays.
    pub(super) fn settle(&mut self) {
        if !self.turn_is_over() || self.halted.is_some() {
            return;
        }
        if !self.is_awake(&self.hart) {
            self.skip_sleep();
        }
        let harts = self.harts();
        let mut others = (1..=harts).map(|i| (self.hart.id + i) % harts);
        if let Some(next) = others.find(|&hart| self.is_awake(self.state(hart))) {
            let length = self.turn_length();
            self.give_turn(next, length);
        }
    }

    /// Lets a hart that is awake make the next `steps` steps.
    pub(super) fn give_turn(&mut self, hart: u8, steps: u64) {
        self.seat(hart);
        self.hart.asleep = false;
        self.turn_end = self.steps.saturating_add(steps);
        self.reconsider_interrupts();
    }

    /// Ends the turn with the present step. One without an end goes on: it is the
    /// only hart, or was told to go on alone.
    #[inline]
    pub(super) fn wait_for_others(&mut self) {
        if self.turn_end != u64::MAX {
            self.turn_end = self.steps;
            self.reconsider_interrupts();
        }
    }

    /// An [`Input::Turn`](super::Input::Turn). False if there is no such hart, or
    /// no other that could have the turn.
    pub(super) fn turn_to(&mut self, hart: u8, steps: u64) -> bool {
        if hart >= self.harts() || self.harts() == 1 {
            return false;
        }
        let can = self.halted.is_none() && self.is_awake(self.state(hart));
        if can && steps > 0 {
            self.give_turn(hart, steps);
        }
        true
    }

    /// Lets harts take turns like this from the next step on.
    pub(super) fn set_turns(&mut self, turns: Turns) {
        self.turns = turns;
        self.random = turns.seed.unwrap_or(0);
        let length = self.turn_length();
        self.turn_end = self.steps.saturating_add(length);
        self.reconsider_interrupts();
    }

    fn turn_length(&mut self) -> u64 {
        if self.harts() == 1 {
            return u64::MAX;
        }
        let mean = u64::from(self.turns.mean);
        if self.turns.seed.is_none() {
            return mean;
        }
        // SplitMix64, by Steele, Lea and Flood.
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.random;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        1 + (mixed ^ mixed >> 31) % (2 * mean - 1)
    }

    /// Ends the reservations of parked harts for bytes that somebody stores to.
    /// A store of its own does not end the one of the hart in place.
    pub(super) fn end_parked_reservations(&mut self, place: usize, len: usize) {
        for hart in self.parked.iter_mut().flatten() {
            hart.reservation.take_if(|r| r.overlaps(place, len));
        }
    }

    /// The reservations of the harts that are parked, with their numbers.
    pub(super) fn parked_reservations(&self) -> impl Iterator<Item = (u8, Reservation)> {
        let parked = self.parked.iter().flatten();
        parked.filter_map(|hart| Some((hart.id, hart.reservation?)))
    }
}
