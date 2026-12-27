//! Questions about the past that are answered by executing it again, from the
//! end backwards, one stretch between two snapshots at a time.

use super::recording::{Edit, Event, Recording, Replay};
use crate::{Access, AccessKind, Computer, Observer};
use std::ops::Range;

/// A place that holds a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    Register(u8),
    Control(u16),
    Memory { addr: u64, size: u8 },
}

/// What gave a location the value it has at some position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// Nothing did; the value was there when the recording started.
    Initial,
    /// The step from this position.
    Step(u64),
    /// An edit at this position.
    Edit(u64),
}

/// Whether two ranges of addresses, given by start and size, share a byte.
pub(super) fn overlap(a: (u64, u64), b: (u64, u64)) -> bool {
    let within = |addr: u64, range: (u64, u64)| addr.wrapping_sub(range.0) < range.1;
    a.1 > 0 && b.1 > 0 && (within(a.0, b) || within(b.0, a))
}

impl Location {
    /// Whether an access leaves a new value in it.
    pub(super) fn written_by(&self, access: &Access) -> bool {
        let writes = !matches!(
            access.kind,
            AccessKind::Load | AccessKind::DeviceLoad | AccessKind::Input
        );
        match *self {
            Self::Memory { addr, size } if writes => {
                overlap((access.addr, access.size.into()), (addr, size.into()))
            }
            _ => false,
        }
    }

    pub(super) fn changed_by(&self, edit: &Edit) -> bool {
        match (self, edit) {
            (Self::Register(a), Edit::Register(b, _)) => a == b,
            (Self::Control(a), Edit::Control(b, _)) => a == b,
            (
                &Self::Memory { addr, size },
                &Edit::Memory {
                    addr: at,
                    ref bytes,
                },
            ) => overlap((at, bytes.len() as u64), (addr, size.into())),
            _ => false,
        }
    }
}

/// Listens for something and remembers the last step that did it.
struct LastStep<F> {
    /// The position the machine was at when it was asked last.
    now: u64,
    /// Whether the step from there did it, as far as it got.
    does: bool,
    found: Option<u64>,
    matches: F,
}

/// What a step may do, as an observer hears it.
enum Effect<'a> {
    Register(u8),
    Control(u16),
    Access(&'a Access),
}

impl<C: Computer, F: FnMut(Effect) -> bool> Observer<C> for LastStep<F> {
    #[inline]
    fn stop(&mut self, computer: &C) -> bool {
        let position = computer.position();
        if std::mem::take(&mut self.does) && position > self.now {
            self.found = Some(self.now);
        }
        self.now = position;
        false
    }
    #[inline]
    fn register(&mut self, index: u8, _: u64) {
        self.does |= (self.matches)(Effect::Register(index));
    }
    #[inline]
    fn control(&mut self, index: u16, _: u64) {
        self.does |= (self.matches)(Effect::Control(index));
    }
    #[inline]
    fn access(&mut self, access: Access) {
        self.does |= (self.matches)(Effect::Access(&access));
    }
}

/// Remembers the last position at which a condition held.
struct LastPosition<F> {
    end: u64,
    found: Option<u64>,
    condition: F,
}

impl<C: Computer, F: FnMut(&C) -> bool> Observer<C> for LastPosition<F> {
    #[inline]
    fn stop(&mut self, computer: &C) -> bool {
        let position = computer.position();
        // The end belongs to the next stretch.
        if position < self.end && (self.condition)(computer) {
            self.found = Some(position);
        }
        false
    }
}

struct First<F> {
    end: u64,
    condition: F,
}

impl<C: Computer, F: FnMut(&C) -> bool> Observer<C> for First<F> {
    #[inline]
    fn stop(&mut self, computer: &C) -> bool {
        computer.position() < self.end && (self.condition)(computer)
    }
}

impl<C: Computer> Recording<C> {
    /// Executes `range` again in stretches, the last one first, until `search`
    /// finds something in one. It gets a stretch as a replay at its start and
    /// the position of its end.
    pub(super) fn backwards<T>(
        &self,
        range: Range<u64>,
        mut search: impl FnMut(&mut Replay<C>, Range<u64>) -> Option<T>,
    ) -> Option<T> {
        let range = range.start.max(self.start())..range.end.min(self.end());
        let mut end = range.end;
        while end > range.start {
            let mark = self.mark_before(end - 1)?;
            let start = self.position_of(mark).max(range.start);
            let mut replay = self.replay_from(mark);
            replay.go(start);
            let found = search(&mut replay, start..end);
            if self.is_cancelled() {
                return None;
            }
            if found.is_some() {
                return found;
            }
            end = start;
        }
        None
    }

    /// The last position before `before` where `condition` holds. This looks at
    /// every state on the way back, so it can take as long as the whole run.
    pub fn rfind(&self, before: u64, mut condition: impl FnMut(&C) -> bool) -> Option<u64> {
        self.backwards(0..before, |replay, part| {
            let mut last = LastPosition {
                end: part.end,
                found: None,
                condition: &mut condition,
            };
            replay.run(part.end, &mut last);
            last.found
        })
    }

    /// The first position from `from` on where `condition` holds.
    pub fn find(&self, from: u64, condition: impl FnMut(&C) -> bool) -> Option<u64> {
        let end = self.end();
        let mut first = First { end, condition };
        let machine = self.replay(from, end, &mut first)?;
        let found = machine.position();
        // Unlike the others, the last state is looked at with what arrived.
        (found < end || (first.condition)(&machine)).then_some(found)
    }

    /// What gave `location` the value it has at `position`; for memory, any
    /// byte of it. A write of the value already there counts. Devices that
    /// change memory by themselves are not steps of this kind and are missed.
    /// `None` if the position is not in the recording.
    pub fn last_write(&self, location: Location, position: u64) -> Option<Write> {
        if !(self.start()..=self.end()).contains(&position) {
            return None;
        }
        let events = self.events();
        let edited = events[..events.partition_point(|e| e.0 <= position)]
            .iter()
            .rev()
            .find_map(|(at, event)| match event {
                Event::Edit(edit) if location.changed_by(edit) => Some(*at),
                _ => None,
            });
        // A step from the position of the edit comes after it.
        let since = edited.unwrap_or(self.start());
        let step = self.last_step(since..position, |effect| match effect {
            Effect::Register(index) => location == Location::Register(index),
            Effect::Control(index) => location == Location::Control(index),
            Effect::Access(access) => location.written_by(access),
        });
        if self.is_cancelled() {
            return None;
        }
        Some(match (step, edited) {
            (Some(step), _) => Write::Step(step),
            (None, Some(edit)) => Write::Edit(edit),
            (None, None) => Write::Initial,
        })
    }

    /// The last step before `before` with an access for which `condition`
    /// holds.
    pub fn last_access(
        &self,
        before: u64,
        mut condition: impl FnMut(&Access) -> bool,
    ) -> Option<u64> {
        self.last_step(0..before, |effect| match effect {
            Effect::Access(access) => condition(access),
            _ => false,
        })
    }

    fn last_step(&self, range: Range<u64>, mut matches: impl FnMut(Effect) -> bool) -> Option<u64> {
        self.backwards(range, |replay, part| {
            let mut last = LastStep {
                now: part.start,
                does: false,
                found: None,
                matches: &mut matches,
            };
            replay.run(part.end, &mut last);
            last.found
        })
    }
}
