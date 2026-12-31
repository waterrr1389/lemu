//! Several cores in one machine, which take turns.
//!
//! The core that makes the next step is in the machine itself, where the
//! interpreter reaches it directly. The others are parked beside it. Whose turn
//! it is, is always settled: whatever changes the machine from outside ends
//! with [`Machine::settle`], and so does each step that may end a turn.

use super::{
    Machine,
    machine::Core,
    sysreg::{CNTKCTL, MASK_F, MASK_I},
};
use crate::{Idle, Turns};

/// Steps that a core has at least once it has lost a mark to another one. The
/// architecture asks for at most 128 bytes of code from the exclusive load to the
/// store, which are 32 instructions, and there is some for the way back to it.
const RETRY: u64 = 64;

/// Why a core could not be started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NotStarted {
    /// There is none with this number.
    Absent,
    /// It is on.
    On,
    /// It cannot begin at this address.
    Address,
}

/// When `CNTKCTL_EL1` next sends an event, after this time.
fn next_of_stream(control: u64, time: u64) -> Option<u64> {
    const EVNTEN: u64 = 1 << 2;
    /// From 1 to 0 instead of from 0 to 1.
    const EVNTDIR: u64 = 1 << 3;
    // The bit of the counter whose changes are events.
    let bit = 1 << (control >> 4 & 0xf);
    let period = 2 * bit;
    let phase = if control & EVNTDIR == 0 { bit } else { 0 };
    let left = period - time.wrapping_sub(phase) % period;
    (control & EVNTEN != 0).then(|| time.saturating_add(left))
}

impl Core {
    /// To be called when somebody else stores bytes in RAM. If a mark ends by that,
    /// it is an event for the core.
    pub fn notice_store(&mut self, place: usize, len: usize) {
        if self.mark.take_if(|mark| mark.is_near(place, len)).is_some() {
            self.has_lost_mark = true;
            self.event = true;
        }
    }

    /// Ends the mark by what the core does itself.
    #[inline]
    pub fn clear_mark(&mut self) {
        self.mark = None;
        self.has_lost_mark = false;
    }
}

impl Machine {
    /// The state of a core. Panics if there is none with this number.
    #[inline]
    pub(super) fn state(&self, hart: u8) -> &Core {
        if hart == self.core.id {
            return &self.core;
        }
        let parked = self.parked.get(usize::from(hart));
        let parked = parked.and_then(Option::as_deref);
        parked.unwrap_or_else(|| panic!("there is no hart {hart}"))
    }

    /// All of them, that in place first.
    pub(super) fn cores(&self) -> impl Iterator<Item = &Core> {
        std::iter::once(&self.core).chain(self.parked.iter().flatten().map(|core| &**core))
    }

    /// Changes a core that need not be the one that makes the next step. `change`
    /// finds it in the place of that one. Panics if there is none with this
    /// number.
    pub(super) fn change<T>(&mut self, hart: u8, change: impl FnOnce(&mut Self) -> T) -> T {
        let present = self.core.id;
        assert!(hart < self.order.harts(), "there is no hart {hart}");
        self.seat(hart);
        let result = change(self);
        self.seat(present);
        self.settle();
        result
    }

    /// Puts a core in the place of the one that is there, which is parked.
    fn seat(&mut self, hart: u8) {
        let parked = self.parked.get_mut(usize::from(hart));
        let Some(mut state) = parked.and_then(Option::take) else {
            return;
        };
        std::mem::swap(&mut self.core, &mut state);
        let place = usize::from(state.id);
        self.parked[place] = Some(state);
        self.caches.forget_mode();
        self.reconsider_interrupts();
    }

    /// Whether a core can go on. `WFI` is over once an interrupt is signalled,
    /// whether it is masked or not; `WFE` with the event register set, or by an
    /// interrupt that is not masked.
    fn is_awake(&self, core: &Core) -> bool {
        self.idle(core).is_none()
    }

    fn idle(&self, core: &Core) -> Option<Idle> {
        let time = self.time();
        if !core.on {
            return Some(Idle::Off);
        }
        if core.asleep {
            let wakes = self.signal_at(core, time).is_some();
            return (!wakes).then_some(Idle::Interrupt);
        }
        let until = core.waits_until?;
        let interrupted = self.signal_at(core, time).is_some_and(|signal| {
            let mask = if signal.fast { MASK_F } else { MASK_I };
            core.daif & mask == 0
        });
        let goes_on = core.event || time >= until || interrupted;
        (!goes_on).then_some(Idle::Event)
    }

    /// Why a core makes no step. Panics if there is none with this number.
    pub(super) fn idle_of(&self, hart: u8) -> Option<Idle> {
        self.idle(self.state(hart))
    }

    /// Leaves the core asleep until an interrupt is signalled. If one that comes by
    /// itself is the first thing that can happen, the clock has moved on to it, and
    /// the core and its turn go on.
    pub(super) fn sleep(&mut self) {
        self.core.asleep = true;
        let awake = self.is_awake(&self.core) || self.skip_sleep() == Some(self.core.id);
        self.core.asleep = !awake;
        self.reconsider_interrupts();
    }

    /// Lets the core wait for an event, and the others go on. A core that has its
    /// turn to itself goes on, as `WFE` may complete at any time.
    pub(super) fn wait_for_event(&mut self) {
        if self.order.can_be_given_away() {
            let control = self.core.control::<CNTKCTL>();
            let until = next_of_stream(control, self.time());
            self.core.waits_until = Some(until.unwrap_or(u64::MAX));
            self.reconsider_interrupts();
        }
    }

    /// If no core can go on and none waits for an event, the clock moves on at
    /// once to the first interrupt that a timer raises by itself. Tells whose that
    /// is.
    fn skip_sleep(&mut self) -> Option<u8> {
        let now = self.time();
        let mut first: Option<(u64, u8)> = None;
        for core in self.cores().filter(|core| core.on) {
            if core.waits_until.is_some() || self.is_awake(core) {
                return None;
            }
            let mut times = core.alarms(now);
            if let Some(time) = times.find(|&time| self.signal_at(core, time).is_some())
                && first.is_none_or(|first| time < first.0)
            {
                first = Some((time, core.id));
            }
        }
        let (time, hart) = first?;
        self.clock = self.clock.wrapping_add(time - now);
        Some(hart)
    }

    /// Whether the core in place may not be the one that makes the next step.
    #[inline(always)]
    pub(super) fn turn_is_over(&self) -> bool {
        let core = &self.core;
        let rests = !core.on || core.asleep || core.waits_until.is_some();
        rests || self.steps >= self.order.end()
    }

    /// Sees to it that the core in place is the one that makes the next step. To
    /// be called between steps when something may have ended a turn or a sleep.
    /// Doing it again changes nothing.
    ///
    /// If none can go on, one that waits for an event does, since `WFE` may complete
    /// at any time. So the machine does not stop for a program that misses an event.
    /// If there is no such core either, the last one that went to sleep stays.
    pub(super) fn settle(&mut self) {
        if !self.turn_is_over() || self.halted.is_some() {
            return;
        }
        let present = self.core.id;
        let next = self
            .next_awake()
            .or_else(|| {
                let waits = |hart| {
                    let core = self.state(hart);
                    core.on && core.waits_until.is_some()
                };
                self.order.next(present, waits)
            })
            .or_else(|| {
                self.skip_sleep()?;
                self.next_awake()
            });
        if let Some(next) = next {
            self.order.begin(self.steps);
            self.take_seat(next);
        }
    }

    fn next_awake(&self) -> Option<u8> {
        let awake = |hart| self.is_awake(self.state(hart));
        self.order.next(self.core.id, awake)
    }

    /// Lets a core that is on make the next steps.
    fn take_seat(&mut self, hart: u8) {
        self.seat(hart);
        self.core.asleep = false;
        self.core.waits_until = None;
        self.reconsider_interrupts();
    }

    /// An [`Input::Turn`](super::Input::Turn). False if there is no such core, or
    /// no other that could have the turn.
    pub(super) fn turn_to(&mut self, hart: u8, steps: u64) -> bool {
        if hart >= self.order.harts() || self.order.harts() == 1 {
            return false;
        }
        let can = matches!(self.idle_of(hart), None | Some(Idle::Event));
        if can && self.halted.is_none() && steps > 0 {
            self.order.begin_with(self.steps, steps);
            self.take_seat(hart);
        }
        true
    }

    /// Lets cores take turns like this from the next step on.
    pub(super) fn set_turns(&mut self, turns: Turns) {
        self.order.set(turns, self.steps);
        self.reconsider_interrupts();
    }

    /// Ends the turn with the present step, for one that has found a lock taken. One
    /// without an end goes on.
    pub(super) fn wait_for_others(&mut self) {
        if self.order.can_be_given_away() {
            self.order.begin_with(self.steps, 0);
            self.reconsider_interrupts();
        }
    }

    /// To be called when an exclusive store has failed because another core has
    /// ended the mark. The next attempt has to fit into the present turn, or cores
    /// whose turns are short could take each other's marks for ever. It cannot fail
    /// for this reason again, so no core gets more than one such turn for each mark
    /// that it loses.
    pub(super) fn give_time_to_retry(&mut self) {
        let least = self.steps.saturating_add(1 + RETRY);
        if self.order.end() < least {
            self.order.begin_with(least, 0);
        }
    }

    /// Ends the marks of the parked cores at bytes that somebody stores to. A store
    /// of its own does not end the one of the core in place.
    pub(super) fn end_parked_marks(&mut self, place: usize, len: usize) {
        for core in self.parked.iter_mut().flatten() {
            core.notice_store(place, len);
        }
    }

    /// Where the parked cores have marks.
    pub(super) fn parked_marks(&self) -> impl Iterator<Item = usize> {
        let parked = self.parked.iter().flatten();
        parked.filter_map(|core| Some(core.mark?.place))
    }

    /// Sets the event register of every core.
    pub(super) fn send_event(&mut self) {
        self.core.event = true;
        for core in self.parked.iter_mut().flatten() {
            core.event = true;
        }
    }

    /// Turns a core on, as after a reset but for its first argument. The CPU interface of
    /// a GICv3 is a part of the core.
    pub(super) fn start_core(
        &mut self,
        hart: u64,
        entry: u64,
        argument: u64,
    ) -> Result<u8, NotStarted> {
        let hart = u8::try_from(hart).ok();
        let hart = hart.filter(|&hart| hart < self.order.harts());
        let hart = hart.ok_or(NotStarted::Absent)?;
        if self.state(hart).on {
            return Err(NotStarted::On);
        }
        if !entry.is_multiple_of(4) || self.ram.offset(entry, 4).is_none() {
            return Err(NotStarted::Address);
        }
        let mut core = Core::new(hart, entry);
        core.on = true;
        core.regs[0] = argument;
        self.parked[usize::from(hart)] = Some(Box::new(core));
        if let Some(gic) = self.gic3_mut() {
            gic.reset_interface(hart.into());
        }
        Ok(hart)
    }

    /// Turns the core in place off, for good or until another one starts it.
    pub(super) fn stop_core(&mut self) {
        self.core.on = false;
        self.core.clear_mark();
        self.reconsider_interrupts();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DDI 0601, `CNTKCTL_EL1`: EVNTI selects the bit, and EVNTDIR which of its
    /// changes counts.
    #[test]
    fn the_event_stream_follows_a_bit_of_the_counter() {
        for (control, time, expected) in [
            (0b0100, 0, Some(1)),
            (0b0100, 1, Some(3)),
            (0b1100, 0, Some(2)),
            (0b1100, 1, Some(2)),
            (0x34, 0, Some(8)),
            (0x34, 8, Some(24)),
            (0x3c, 8, Some(16)),
            (0xf4, 5, Some(1 << 15)),
            (0x30, 0, None),
        ] {
            assert_eq!(next_of_stream(control, time), expected, "{control:#x}");
        }
        for control in (0..0x100).filter(|control| control & 4 != 0) {
            let bit = |time: u64| time >> (control >> 4) & 1;
            let to = u64::from(control & 8 == 0);
            for time in 0..100 {
                let next = next_of_stream(control, time).unwrap();
                assert!(next > time);
                assert_eq!((bit(next - 1), bit(next)), (1 - to, to), "{control:#x}");
                let between = (time + 1..next).filter(|&at| bit(at - 1) != bit(at));
                assert!(between.count() <= 1, "{control:#x} from {time}");
            }
        }
    }
}
