//! Questions about the past that are answered by executing it again, from the
//! end backwards, one stretch between two snapshots at a time.

use super::{
    breakpoints::Watch,
    nearby::Nearby,
    recording::{Edit, Event, Recording, Replay},
};
use crate::{Access, Computer, DiskTransfer, Location, Observer, Trap};
use std::{
    collections::VecDeque,
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
};

/// How many stretches a search may have begun for each thread before the latest of
/// them is over. They are for nothing if that one has what is looked for.
const AHEAD: usize = 4;

/// What gave a location the value it has at some position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrittenBy {
    /// Nothing did; the value was there when the recording started.
    Initial,
    /// Nothing in the window of a [`Trace`](super::Trace) did.
    Earlier,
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
        match *self {
            Self::Memory { addr, size } if access.kind.writes() => {
                overlap((access.addr, access.size.into()), (addr, size.into()))
            }
            _ => false,
        }
    }

    /// The place that holds this one, see [`Computer::whole`]. Every write of
    /// this place is reported as one of that place, too.
    pub fn whole<C: Computer>(self, computer: &C) -> Self {
        match self {
            Self::Control { hart, index } => Self::Control {
                hart,
                index: computer.whole(index),
            },
            place => place,
        }
    }

    /// Whether it belongs to this hart.
    fn is_of(&self, of: u8) -> bool {
        match *self {
            Self::Register { hart, .. } | Self::Control { hart, .. } => hart == of,
            Self::Memory { .. } => false,
        }
    }

    /// Whether an edit gives this location a value, perhaps the one it had.
    pub fn changed_by<C: Computer>(&self, edit: &Edit, computer: &C) -> bool {
        match (self, edit) {
            (
                Self::Register { hart, index },
                Edit::Register {
                    hart: h, index: i, ..
                },
            ) => (hart, index) == (h, i),
            (
                &Self::Control { hart, index },
                &Edit::Control {
                    hart: h, index: i, ..
                },
            ) => hart == h && computer.whole(index) == computer.whole(i),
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
    /// The hart that makes the step from there.
    hart: u8,
    /// Whether that step did it, as far as it got.
    does: bool,
    found: Option<u64>,
    matches: F,
}

/// What a step may do, as an observer hears it.
enum Effect<'a> {
    Fetch(u64),
    Trap(&'a Trap),
    /// Hart and number.
    Register(u8, u8),
    Control(u8, u16),
    /// The hart that was started. All of its registers have new values.
    Start(u8),
    Access(&'a Access),
    Disk(&'a DiskTransfer),
}

impl<C: Computer, F: Fn(Effect) -> bool> Observer<C> for LastStep<F> {
    #[inline]
    fn stop(&mut self, computer: &C) -> bool {
        let position = computer.position();
        if std::mem::take(&mut self.does) && position > self.now {
            self.found = Some(self.now);
        }
        self.now = position;
        self.hart = computer.hart();
        false
    }
    #[inline]
    fn fetch(&mut self, pc: u64, _: u32, _: u8) {
        self.does |= (self.matches)(Effect::Fetch(pc));
    }
    #[inline]
    fn start_hart(&mut self, hart: u8, _: u64) {
        self.does |= (self.matches)(Effect::Start(hart));
    }
    #[inline]
    fn trap(&mut self, trap: Trap, _: u64) {
        self.does |= (self.matches)(Effect::Trap(&trap));
    }
    #[inline]
    fn register(&mut self, index: u8, _: u64) {
        self.does |= (self.matches)(Effect::Register(self.hart, index));
    }
    #[inline]
    fn control(&mut self, index: u16, _: u64) {
        self.does |= (self.matches)(Effect::Control(self.hart, index));
    }
    #[inline]
    fn access(&mut self, access: Access) {
        self.does |= (self.matches)(Effect::Access(&access));
    }
    #[inline]
    fn disk(&mut self, moved: DiskTransfer) {
        self.does |= (self.matches)(Effect::Disk(&moved));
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
    /// The stretches between snapshots that make up `range`, the last one first,
    /// each with the mark before it.
    fn stretches(&self, range: Range<u64>) -> impl Iterator<Item = (usize, Range<u64>)> {
        let start = range.start.max(self.start());
        let mut end = range.end.min(self.end());
        std::iter::from_fn(move || {
            if end <= start {
                return None;
            }
            let mark = self.mark_before(end - 1)?;
            let stretch = self.position_of(mark).max(start)..end;
            end = stretch.start;
            Some((mark, stretch))
        })
    }

    /// The machine at a mark and at the next one, if there is one.
    fn states_around(&self, mark: usize) -> Option<(&C, &C)> {
        self.state_of(mark).zip(self.state_of(mark + 1))
    }

    /// Whether nothing between a mark and the next one wrote to this memory. If
    /// it is false, something may have.
    pub(super) fn unwritten_after(&self, mark: usize, addr: u64, size: u64) -> bool {
        let states = self.states_around(mark);
        states.is_some_and(|(earlier, next)| next.unwritten_since(earlier, addr, size))
    }

    /// What is `found` in the last stretch of `range` that has it, by an observer
    /// that listens to all of one stretch. So it is asked for the latest one first,
    /// and may count.
    ///
    /// A stretch begins at a position where nothing arrives from outside, or where the
    /// range does: at its end an observer is asked before anything arrives, so it would
    /// not see what that changes. Where `writes` are given, nothing but accesses that
    /// match them is looked for, and stretches that left this memory alone are passed
    /// over.
    ///
    /// `nearby` makes it fast to ask again from about where something was found. Give
    /// it the same one each time.
    ///
    /// An error means that this was [cancelled](Self::with_progress). It holds the
    /// position from which on everything was searched, and nothing was found.
    pub fn look_back<O: Observer<C> + Send, T>(
        &self,
        range: Range<u64>,
        nearby: &mut Nearby<C>,
        writes: Option<&[Watch]>,
        observer: impl Fn() -> O + Sync,
        mut found: impl FnMut(O) -> Option<T>,
    ) -> Result<Option<T>, u64> {
        let mut end = range.end.min(self.end());
        let start = range.start.max(self.start());
        if start >= end {
            return Ok(None);
        }
        // What is looked for may be close, so there should be places to start from
        // close by, besides the snapshots.
        nearby.at(self, end).ok_or(end)?;
        let mark = self.mark_before(end - 1).map_or(0, |m| self.position_of(m));
        let within = |position: &u64| (start.max(mark) + 1..end).contains(position);
        let close = nearby.positions().filter(within);
        let close = close.filter(|p| !self.arrives_at(*p));
        // Where the range begins is close, too, if it is after the last snapshot.
        // From that one it may be far, even for a range of one step.
        let first = (start > mark).then_some(start);
        let close: Vec<_> = first.into_iter().chain(close).collect();
        for from in close.into_iter().rev() {
            let mut observer = observer();
            nearby.replay(self, from, end, &mut observer).ok_or(end)?;
            if let Some(found) = found(observer) {
                return Ok(Some(found));
            }
            end = from;
        }
        let skip = |mark| writes.is_some_and(|all| self.leaves_alone(mark, all));
        self.backwards(start..end, skip, |_, _| observer(), found)
    }

    /// Whether something came from outside at a position.
    fn arrives_at(&self, position: u64) -> bool {
        let events = self.events();
        events.binary_search_by_key(&position, |e| e.0).is_ok()
    }

    /// Whether nothing between a mark and the next one wrote to what is watched.
    pub(super) fn leaves_alone(&self, mark: usize, watches: &[Watch]) -> bool {
        let mut watches = watches.iter();
        watches.all(|watch| self.unwritten_after(mark, watch.addr, watch.size))
    }

    /// As [`look_back`](Self::look_back), but only from marks. `skip` names those after
    /// which there certainly is nothing. An observer is made with the machine at the
    /// start of its stretch.
    ///
    /// Stretches do not depend on each other, so several are executed at once
    /// if there are processors for it. The first one is executed alone, since
    /// what is looked for is often close.
    pub(super) fn backwards<O: Observer<C> + Send, T>(
        &self,
        range: Range<u64>,
        skip: impl Fn(usize) -> bool,
        observer: impl Fn(&C, &Range<u64>) -> O + Sync,
        mut found: impl FnMut(O) -> Option<T>,
    ) -> Result<Option<T>, u64> {
        let start = range.start.max(self.start());
        let mut parts = self.stretches(range);
        let mut stretches = std::iter::from_fn(|| {
            loop {
                let (mut mark, mut stretch) = parts.next()?;
                let mut skipped = skip(mark);
                while stretch.start > start && self.arrives_at(stretch.start) {
                    let (earlier, part) = parts.next()?;
                    skipped &= skip(earlier);
                    (mark, stretch.start) = (earlier, part.start);
                }
                if !skipped {
                    return Some((mark, stretch));
                }
            }
        });
        let over = AtomicBool::new(false);
        // An error if it was cancelled before the end.
        let listen = |(mark, stretch): (usize, Range<u64>)| -> Result<O, u64> {
            let mut replay = self.replay_from(mark);
            replay.over = Some(&over);
            replay.go(stretch.start);
            if replay.computer.position() == stretch.start {
                let mut observer = observer(&replay.computer, &stretch);
                // An observer may have heard enough before the end.
                let stopped = replay.run(stretch.end, &mut observer);
                if stopped || replay.computer.position() == stretch.end {
                    return Ok(observer);
                }
            }
            Err(stretch.end)
        };
        // An error means that there are no threads here, as in a browser.
        let limit = std::thread::available_parallelism().map_or(1, usize::from);
        if limit == 1 {
            for stretch in stretches {
                if let Some(found) = found(listen(stretch)?) {
                    return Ok(Some(found));
                }
            }
            return Ok(None);
        }
        // Some stretches are much longer than others, so none waits for the end of
        // another one. What was heard counts from the last stretch to the first. Where
        // one was cancelled, a later place may have been missed.
        let (done, results) = mpsc::channel();
        std::thread::scope(|scope| {
            let listen = &listen;
            let mut heard = VecDeque::new();
            // How many were started and taken from `heard`, how many run, and how many
            // may.
            let (mut taken, mut running, mut most) = (0, 0, 1);
            loop {
                while running < most && heard.len() < AHEAD * most {
                    let Some(stretch) = stretches.next() else {
                        break;
                    };
                    let (done, number) = (done.clone(), taken + heard.len());
                    heard.push_back(None);
                    running += 1;
                    scope.spawn(move || {
                        let result = catch_unwind(AssertUnwindSafe(|| listen(stretch)));
                        // Nobody waits any more if something was found.
                        let _ = done.send((number, result));
                    });
                }
                if running == 0 {
                    return Ok(None);
                }
                let (number, result) = results.recv().expect("there is a sender here");
                running -= 1;
                most = (most + 1).min(limit);
                heard[number - taken] = Some(result.unwrap_or_else(|panic| {
                    over.store(true, Relaxed);
                    resume_unwind(panic)
                }));
                while let Some(Some(_)) = heard.front() {
                    let result = heard.pop_front().flatten().expect("it is there");
                    taken += 1;
                    let found = result.map(&mut found).transpose();
                    if let Some(found) = found {
                        // The threads that are left need not go on.
                        over.store(true, Relaxed);
                        return found.map(Some);
                    }
                }
            }
        })
    }

    /// The last position before `before` where `condition` holds. This looks at
    /// every state on the way back, so it can take as long as the whole run.
    /// `None` if there is none, or if this was [cancelled](Self::with_progress).
    pub fn rfind(&self, before: u64, mut condition: impl FnMut(&C) -> bool) -> Option<u64> {
        // The condition may count, so it sees one stretch after the other.
        self.stretches(0..before).find_map(|(mark, part)| {
            let mut replay = self.replay_from(mark);
            replay.go(part.start);
            let mut last = LastPosition {
                end: part.end,
                found: None,
                condition: &mut condition,
            };
            replay.run(part.end, &mut last);
            last.found.filter(|_| !self.is_cancelled())
        })
    }

    /// The first position from `from` on where `condition` holds. `None` if there
    /// is none, if `from` is not in the recording, or if this was
    /// [cancelled](Self::with_progress).
    pub fn find(&self, from: u64, condition: impl FnMut(&C) -> bool) -> Option<u64> {
        let end = self.end();
        let mut first = First { end, condition };
        let machine = self.replay(from, end, &mut first)?;
        let found = machine.position();
        // Unlike the others, the last state is looked at with what arrived.
        (found < end || (first.condition)(&machine)).then_some(found)
    }

    /// What gave `location` the value it has at `position`; for memory, any
    /// byte of it. A write of the value already there counts, and so does one
    /// that a device or the marking of page tables did during a step. `None`
    /// if the position is not in the recording, or if this was
    /// [cancelled](Self::with_progress).
    pub fn last_write(&self, location: Location, position: u64) -> Option<WrittenBy> {
        if !(self.start()..=self.end()).contains(&position) {
            return None;
        }
        let computer = self.first();
        let location = location.whole(computer);
        let edited = self.last_edit(location, position);
        // A step from the position of the edit comes after it.
        let since = edited.unwrap_or(self.start());
        let skip = |mark| match location {
            Location::Memory { addr, size } => self.unwritten_after(mark, addr, size.into()),
            _ => false,
        };
        let step = self.last_step(since..position, skip, |effect| match effect {
            Effect::Register(hart, index) => location == Location::Register { hart, index },
            Effect::Control(hart, index) => {
                location == Location::Control { hart, index }.whole(computer)
            }
            Effect::Start(hart) => location.is_of(hart),
            Effect::Access(access) => location.written_by(access),
            _ => false,
        });
        if self.is_cancelled() {
            return None;
        }
        Some(match (step, edited) {
            (Some(step), _) => WrittenBy::Step(step),
            (None, Some(edit)) => WrittenBy::Edit(edit),
            (None, None) => WrittenBy::Initial,
        })
    }

    /// The position of the last edit, at `position` or before, that gave
    /// `location` a value.
    pub fn last_edit(&self, location: Location, position: u64) -> Option<u64> {
        let events = self.events();
        let before = &events[..events.partition_point(|e| e.0 <= position)];
        before.iter().rev().find_map(|(at, event)| match event {
            Event::Edit(edit) if location.changed_by(edit, self.first()) => Some(*at),
            _ => None,
        })
    }

    /// Prepares to look for the last step from a position in `range` that did
    /// something, in parts.
    pub fn search(&self, sought: Sought, range: Range<u64>) -> Search<C> {
        let sought = match sought {
            Sought::Write(location) => Sought::Write(location.whole(self.first())),
            other => other,
        };
        let start = range.start.max(self.start());
        Search {
            recording: self.clone(),
            sought,
            start,
            end: range.end.clamp(start, self.end().max(start)),
            stretch: None,
        }
    }

    /// The last step before `before` with an access for which `condition`
    /// holds. `None` if there is none, or if this was
    /// [cancelled](Self::with_progress).
    pub fn last_access(
        &self,
        before: u64,
        condition: impl Fn(&Access) -> bool + Sync,
    ) -> Option<u64> {
        self.last_step(
            0..before,
            |_| false,
            |effect| match effect {
                Effect::Access(access) => condition(access),
                _ => false,
            },
        )
    }

    fn last_step(
        &self,
        range: Range<u64>,
        skip: impl Fn(usize) -> bool,
        matches: impl Fn(Effect) -> bool + Sync,
    ) -> Option<u64> {
        let observer = |computer: &C, part: &Range<u64>| LastStep {
            now: part.start,
            hart: computer.hart(),
            does: false,
            found: None,
            matches: &matches,
        };
        let step = self.backwards(range, skip, observer, |last| last.found);
        step.ok().flatten()
    }
}

/// What a [`Search`] looks for in a step.
#[derive(Clone, Copy, Debug)]
pub enum Sought {
    /// It gave this location a value, as for [`Recording::last_write`]. Edits
    /// are not steps, see [`Recording::last_edit`].
    Write(Location),
    /// It wrote to one of these bytes of the disk.
    Disk {
        /// Place of the first one.
        offset: u64,
        /// How many.
        len: u64,
    },
    /// It executed the instruction at this address.
    Fetch(u64),
    /// It took a trap for which this is true.
    Trap(fn(&Trap) -> bool),
}

/// A search backwards that is done in parts, for callers that have only one
/// thread and something else to do in between. [`Recording::search`] makes one.
///
/// It keeps the past as it was then. To cancel it, drop it.
pub struct Search<C: Computer> {
    recording: Recording<C>,
    sought: Sought,
    /// Where it gives up.
    start: u64,
    /// Everything from here on has been looked at.
    end: u64,
    stretch: Option<Stretch<C>>,
}

/// A stretch between two snapshots that is being executed again.
struct Stretch<C> {
    computer: C,
    /// Index of the event that comes next.
    next: usize,
    range: Range<u64>,
    found: Option<u64>,
}

impl<C: Computer> Search<C> {
    /// Executes about `steps` steps. `None` if it has to go on after that;
    /// otherwise the position of the step, or `None` if there is none.
    pub fn run(&mut self, steps: u64) -> Option<Option<u64>> {
        match self.sought {
            Sought::Write(location) => self.run_for(steps, |effect| match effect {
                Effect::Register(hart, index) => location == Location::Register { hart, index },
                Effect::Control(hart, index) => location == Location::Control { hart, index },
                Effect::Start(hart) => location.is_of(hart),
                Effect::Access(access) => location.written_by(access),
                _ => false,
            }),
            Sought::Disk { offset, len } => self.run_for(steps, |effect| match effect {
                Effect::Disk(moved) => {
                    moved.to_disk && overlap((moved.offset, moved.len), (offset, len))
                }
                _ => false,
            }),
            Sought::Fetch(addr) => self.run_for(
                steps,
                |effect| matches!(effect, Effect::Fetch(pc) if pc == addr),
            ),
            Sought::Trap(wanted) => self.run_for(
                steps,
                |effect| matches!(effect, Effect::Trap(trap) if wanted(trap)),
            ),
        }
    }

    /// How many positions are left to look at, if it finds nothing.
    pub fn left(&self) -> u64 {
        self.end - self.start
    }

    fn run_for(&mut self, steps: u64, matches: impl Fn(Effect) -> bool) -> Option<Option<u64>> {
        let mut left = steps.max(1);
        while left > 0 {
            let Some(mut stretch) = self.stretch.take() else {
                let next = self.recording.stretches(self.start..self.end).next();
                let Some((mark, range)) = next else {
                    return Some(None);
                };
                let unwritten = match self.sought {
                    Sought::Write(Location::Memory { addr, size }) => {
                        self.recording.unwritten_after(mark, addr, size.into())
                    }
                    Sought::Disk { offset, len } => {
                        let states = self.recording.states_around(mark);
                        states.is_some_and(|(earlier, next)| {
                            next.disk_unwritten_since(earlier, offset, len)
                        })
                    }
                    _ => false,
                };
                if unwritten {
                    self.end = range.start;
                    continue;
                }
                let replay = self.recording.replay_from(mark);
                self.stretch = Some(Stretch {
                    next: replay.next,
                    computer: replay.computer,
                    range,
                    found: None,
                });
                continue;
            };
            let now = stretch.computer.position();
            let Range { start, end } = stretch.range;
            if now == end {
                if stretch.found.is_some() {
                    return Some(stretch.found);
                }
                self.end = start;
                continue;
            }
            let part = if now < start { start } else { end };
            let to = part.min(now.saturating_add(left));
            let events = self.recording.events();
            let mut replay = Replay::new(stretch.computer, events, stretch.next, None);
            if now < start {
                replay.go(to);
            } else {
                let mut last = LastStep {
                    now,
                    hart: replay.computer.hart(),
                    does: false,
                    found: stretch.found,
                    matches: &matches,
                };
                replay.run(to, &mut last);
                stretch.found = last.found;
            }
            left -= to - now;
            stretch.next = replay.next;
            stretch.computer = replay.computer;
            self.stretch = Some(stretch);
        }
        None
    }
}
