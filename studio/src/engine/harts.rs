//! Moving one hart while the others take their turns.

use lemu::{Computer, Observer, Symbols, Trap, history::Stepper, riscv::Machine};
use std::sync::Arc;

/// Steps after which a hart that makes none is given up. That is a second of the
/// machine's clock: a timer that it waits for may ring later, so whoever is told
/// can wait on.
pub const PATIENCE: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// One step of the hart.
    Step,
    /// A step and everything that it calls, of the thread that the hart runs.
    Over,
    /// Up to where the function of that thread has returned to.
    Out,
}

/// Stops a run once a hart has made a move, however many steps others make in
/// between. It may be used for several runs of one machine in succession.
pub struct Mover {
    hart: u8,
    how: Move,
    symbols: Arc<Symbols>,
    /// Follows the thread, from where the hart makes its next step.
    stepper: Option<Stepper>,
    /// The position when asked last, and the hart that was about to go on.
    now: Option<(u64, u8)>,
    /// The hart that made the last step.
    made: Option<u8>,
    /// Whether the hart has made a step.
    moved: bool,
    /// Whether the move has come to its end.
    done: bool,
    /// Steps to wait for the hart, and where that began.
    patience: u64,
    since: Option<u64>,
    given_up: bool,
}

impl Mover {
    pub fn new(hart: u8, how: Move, symbols: Arc<Symbols>) -> Self {
        Self {
            hart,
            how,
            symbols,
            stepper: None,
            now: None,
            made: None,
            moved: false,
            done: false,
            patience: u64::MAX,
            since: None,
            given_up: false,
        }
    }

    /// Gives up once so many steps were made without one of this hart.
    #[must_use]
    pub fn with_patience(self, patience: u64) -> Self {
        Self { patience, ..self }
    }

    pub fn hart(&self) -> u8 {
        self.hart
    }

    /// Whether the run stopped because the hart made no step.
    pub fn has_given_up(&self) -> bool {
        self.given_up
    }

    /// Whether a run that ended at `position` tells where the move ends. A call may
    /// go on there.
    pub fn reaches(&self, position: u64) -> bool {
        self.moved && self.now.is_some_and(|now| now.0 == position)
    }

    /// The hart that the thread is on: it may have gone on with another one. While a
    /// call goes on, the one that was to be moved.
    pub fn arrived_on(&self) -> u8 {
        match self.how {
            Move::Step => self.hart,
            Move::Over | Move::Out if !self.done => self.hart,
            Move::Over | Move::Out => self.made.unwrap_or(self.hart),
        }
    }
}

impl Observer<Machine> for Mover {
    fn stop(&mut self, machine: &Machine) -> bool {
        let (position, next) = (machine.position(), machine.hart());
        let last = self.now.replace((position, next));
        let made = last.filter(|last| last.0 < position).map(|last| last.1);
        self.made = made.or(self.made);
        self.moved |= made == Some(self.hart);
        if let Some(stepper) = &mut self.stepper {
            self.done = stepper.stop(machine);
            return self.done;
        }
        // Without a stepper there was no call to follow: the hart slept until now.
        if self.moved {
            self.done = true;
            return true;
        }
        // One that sleeps may be passed over when something arrives.
        if next == self.hart && !machine.is_asleep(next) {
            self.stepper = match self.how {
                Move::Step => None,
                Move::Over => Some(Stepper::over(machine, &self.symbols)),
                Move::Out => Some(Stepper::out(machine, &self.symbols)),
            };
            return false;
        }
        let since = *self.since.get_or_insert(position);
        self.given_up = position - since >= self.patience;
        self.given_up
    }

    fn hart(&mut self, hart: u8, pc: u64) {
        if let Some(stepper) = &mut self.stepper {
            Observer::<Machine>::hart(stepper, hart, pc);
        }
    }

    #[inline]
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        if let Some(stepper) = &mut self.stepper {
            Observer::<Machine>::fetch(stepper, pc, raw, len);
        }
    }

    #[inline]
    fn trap(&mut self, trap: Trap, to: u64) {
        if let Some(stepper) = &mut self.stepper {
            Observer::<Machine>::trap(stepper, trap, to);
        }
    }
}

/// The turns of some steps: where each begins and whose it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turns {
    turns: Vec<(u64, u8)>,
    end: u64,
}

impl Turns {
    /// `harts` are those that make the steps from `begin` on.
    pub fn new(begin: u64, harts: impl IntoIterator<Item = u8>) -> Self {
        let (mut turns, mut end) = (Vec::<(u64, u8)>::new(), begin);
        for hart in harts {
            if turns.last().is_none_or(|last| last.1 != hart) {
                turns.push((end, hart));
            }
            end += 1;
        }
        Self { turns, end }
    }

    /// The steps from `start` to `end` that one hart made without another in
    /// between, ascending.
    pub fn iter(&self) -> impl Iterator<Item = (u64, u64, u8)> {
        (0..self.turns.len()).map(|index| self.turn(index))
    }

    /// Those of [`iter`](Self::iter) that have steps between two positions.
    pub fn between(&self, from: u64, to: u64) -> impl Iterator<Item = (u64, u64, u8)> {
        let first = self.turns.partition_point(|turn| turn.0 <= from);
        let last = self.turns.partition_point(|turn| turn.0 < to);
        let turns = (first.saturating_sub(1)..last).map(|index| self.turn(index));
        turns.filter(move |turn| turn.1 > from)
    }

    fn turn(&self, index: usize) -> (u64, u64, u8) {
        let (start, hart) = self.turns[index];
        let end = self.turns.get(index + 1).map_or(self.end, |next| next.0);
        (start, end, hart)
    }

    /// The first step of a hart from `position` on.
    pub fn next(&self, hart: u8, position: u64) -> Option<u64> {
        let from = self.turns.partition_point(|turn| turn.0 <= position);
        let turns = (from.saturating_sub(1)..self.turns.len()).map(|index| self.turn(index));
        let mut own = turns.filter(|turn| turn.2 == hart && turn.1 > position);
        own.next().map(|turn| turn.0.max(position))
    }

    /// The last step of a hart before `position`.
    pub fn last(&self, hart: u8, position: u64) -> Option<u64> {
        let until = self.turns.partition_point(|turn| turn.0 < position);
        let turns = (0..until).rev().map(|index| self.turn(index));
        let mut own = turns.filter(|turn| turn.2 == hart);
        own.next().map(|turn| turn.1.min(position) - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hart_finds_its_steps_in_the_turns() {
        let harts = [0, 0, 1, 1, 1, 0, 2, 0];
        let turns = Turns::new(10, harts);
        let expected = [
            (10, 12, 0),
            (12, 15, 1),
            (15, 16, 0),
            (16, 17, 2),
            (17, 18, 0),
        ];
        assert!(turns.iter().eq(expected));
        // Against a look at every step, also from places outside.
        let steps = || (10..).zip(harts);
        for hart in 0..4 {
            for position in 8..20 {
                let next = steps().find(|step| step.0 >= position && step.1 == hart);
                let last = steps().filter(|step| step.0 < position && step.1 == hart);
                assert_eq!(turns.next(hart, position), next.map(|step| step.0));
                assert_eq!(turns.last(hart, position), last.last().map(|step| step.0));
            }
        }
        for (from, to) in (8..20).flat_map(|from| (from..20).map(move |to| (from, to))) {
            let met = expected.iter().filter(|turn| turn.0 < to && turn.1 > from);
            assert!(turns.between(from, to).eq(met.copied()), "{from} to {to}");
        }
        assert_eq!(Turns::default().next(0, 0), None);
    }
}
