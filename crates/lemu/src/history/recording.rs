//! What it takes to get every past state back.

use crate::{Access, Computer, DiskTransfer, Observer, Snapshot, Stop, Trap};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

/// Steps between two snapshots, at least. Replaying them takes some
/// milliseconds.
const SPACING: u64 = 1 << 22;
/// Further steps for each byte a snapshot costs, so that copying memory stays
/// a small part of the time however much a program writes.
const STEPS_PER_BYTE: u64 = 2;
/// Snapshots kept at most.
const SNAPSHOTS: usize = 512;
/// Default for [`Recording::set_memory`]. A snapshot may need as much as the whole RAM of
/// the machine, 128 MiB for xv6, and with room for only a few of those almost all are
/// dropped.
const MEMORY: u64 = 1 << 30;

/// Bytes of output kept at least, if that much was printed.
const OUTPUT: usize = 1 << 20;
/// Steps replayed between two looks at a [`Progress`].
const SLICE: u64 = 1 << 20;

/// A change made to a machine from outside the rules of its architecture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Edit {
    /// Gives a register a value. One that it cannot hold is refused.
    Register {
        /// The hart that has it.
        hart: u8,
        /// Its number.
        index: u8,
        /// What to write.
        value: u64,
    },
    /// Writes a control register, which may keep only some of the bits.
    Control {
        /// The hart that has it.
        hart: u8,
        /// Its number.
        index: u16,
        /// What to write.
        value: u64,
    },
    /// Lets a hart continue elsewhere, also after the program had ended.
    Pc {
        /// Which hart.
        hart: u8,
        /// The address where it goes on.
        value: u64,
    },
    /// Writes memory. All of it has to be RAM.
    Memory {
        /// Where the first byte goes.
        addr: u64,
        /// What to write.
        bytes: Vec<u8>,
    },
}

impl Edit {
    /// Applies the edit, or changes nothing and tells why it is impossible.
    pub fn apply<C: Computer>(&self, computer: &mut C) -> Result<(), String> {
        let isa = computer.isa();
        if let Self::Register { hart, .. } | Self::Control { hart, .. } | Self::Pc { hart, .. } =
            *self
            && hart >= computer.harts()
        {
            return Err(format!("there is no hart {hart}"));
        }
        match *self {
            Self::Register { hart, index, value } => {
                let name = isa
                    .registers
                    .get(usize::from(index))
                    .ok_or_else(|| format!("{} has no register {index}", isa.name))?;
                let old = computer.register_of(hart, index);
                computer.set_register_of(hart, index, value);
                if computer.register_of(hart, index) != value {
                    computer.set_register_of(hart, index, old);
                    return Err(format!("{name} cannot hold {value:#x}"));
                }
            }
            Self::Control { hart, index, value } => {
                if !computer.set_control_of(hart, index, value) {
                    return Err(format!("there is no control register {index:#x}"));
                }
            }
            Self::Pc { hart, value: pc } => {
                if isa.word < 8 && pc >> (8 * u32::from(isa.word)) != 0 {
                    return Err(format!("{pc:#x} is not an address of {}", isa.name));
                }
                computer.set_pc_of(hart, pc);
            }
            Self::Memory { addr, ref bytes } => {
                if !computer.write(addr, bytes) {
                    let count = bytes.len();
                    return Err(format!("{count} bytes at {addr:#x} are not all in RAM"));
                }
            }
        }
        Ok(())
    }
}

/// Something that happened to a machine between two steps. `I` is what its
/// [`Computer::Input`] is.
#[derive(Clone, Debug, PartialEq)]
pub enum Event<I> {
    /// Something arrived from outside.
    Input(I),
    /// Somebody changed the machine.
    Edit(Edit),
}

/// Connects a long search with whoever waits for it on another thread. See
/// [`Recording::with_progress`].
#[derive(Debug, Default)]
pub struct Progress {
    cancelled: AtomicBool,
    position: AtomicU64,
}

impl Progress {
    /// Makes the search give up soon.
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    /// Whether [`cancel`](Self::cancel) was called. That lasts: a further search
    /// needs a new one of these.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    /// A position that was looked at recently.
    pub fn position(&self) -> u64 {
        self.position.load(Relaxed)
    }
}

/// The end of what was printed.
#[derive(Clone, Default)]
struct Output {
    kept: Vec<u8>,
    /// Bytes printed before the kept ones.
    dropped: u64,
}

impl Output {
    fn append(&mut self, bytes: &mut Vec<u8>) {
        self.kept.append(bytes);
        // Dropping rarely and much makes moving the rest cheap.
        if self.kept.len() > 2 * OUTPUT {
            let excess = self.kept.len() - OUTPUT;
            self.kept.drain(..excess);
            self.dropped += excess as u64;
        }
    }

    fn total(&self) -> u64 {
        self.dropped + self.kept.len() as u64
    }

    /// What is kept of the first `total` bytes.
    fn until(&self, total: u64) -> &[u8] {
        &self.kept[..total.saturating_sub(self.dropped) as usize]
    }
}

/// A snapshot in a recording, with how much of the rest belongs to its past.
#[derive(Clone)]
struct Mark<C> {
    position: u64,
    state: Arc<Snapshot<C>>,
    events: usize,
    /// Bytes printed before it.
    printed: u64,
    /// Bytes not shared with the mark before.
    cost: u64,
}

/// The past of one machine, as snapshots and the inputs and edits between them.
///
/// A position in it is a [step count](Computer::position); the state there
/// includes what arrived there. Nothing in here changes by looking at it.
///
/// Snapshots become sparser with their distance from the end, so going back a
/// little is fast and hours still fit into memory. A copy shares everything with
/// the original and can be searched on another thread while that goes on.
#[derive(Clone)]
pub struct Recording<C: Computer> {
    /// Ascending. The first one is the start and is never dropped.
    marks: Arc<Vec<Mark<C>>>,
    events: Arc<Vec<(u64, Event<C::Input>)>>,
    output: Arc<Output>,
    end: u64,
    next_mark: u64,
    /// Steps between two marks, at least, and further steps for each byte that
    /// the last one costs.
    spacing: (u64, u64),
    memory: u64,
    progress: Option<Arc<Progress>>,
    /// See [`replayed`](Self::replayed).
    replayed: Arc<AtomicU64>,
}

impl<C: Computer> Recording<C> {
    pub(super) fn new(computer: &mut C) -> Self {
        let mut output = Output::default();
        output.append(&mut computer.take_output());
        let position = computer.position();
        Self {
            marks: Arc::new(vec![Mark {
                position,
                state: Arc::new(Snapshot::of(computer)),
                events: 0,
                printed: output.total(),
                cost: 0,
            }]),
            events: Arc::default(),
            output: Arc::new(output),
            end: position,
            next_mark: position + SPACING,
            spacing: (SPACING, STEPS_PER_BYTE),
            memory: MEMORY,
            progress: None,
            replayed: Arc::default(),
        }
    }

    /// The first position.
    pub fn start(&self) -> u64 {
        self.marks[0].position
    }

    /// The machine at the first position.
    pub fn first(&self) -> &C {
        &self.marks[0].state
    }

    /// The last position, which is the present of the machine it belongs to.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Everything that came from outside, with its position, in order.
    pub fn events(&self) -> &[(u64, Event<C::Input>)] {
        &self.events
    }

    /// The states kept as snapshots, in order: a sample of the whole run that
    /// costs nothing to look at.
    pub fn snapshots(&self) -> impl Iterator<Item = &Snapshot<C>> {
        self.marks.iter().map(|mark| &*mark.state)
    }

    /// What was printed. Of very much, only the end is kept, but at least
    /// 1 MiB.
    pub fn output(&self) -> &[u8] {
        &self.output.kept
    }

    /// The number of bytes printed, including those not kept.
    pub fn printed(&self) -> u64 {
        self.output.total()
    }

    /// The last bytes printed, at most 1 MiB. Unlike [`output`](Self::output),
    /// this does not depend on the parts in which the machine was run.
    pub(crate) fn output_tail(&self) -> &[u8] {
        let kept = self.output();
        &kept[kept.len().saturating_sub(OUTPUT)..]
    }

    /// What had been printed at `position`, as far as it is still kept. `None`
    /// if that is not in the recording, or if this was
    /// [cancelled](Self::with_progress).
    pub fn output_at(&self, position: u64) -> Option<&[u8]> {
        if position == self.end {
            return Some(self.output());
        }
        let mut replay = self.replay_at(position)?;
        Some(self.output.until(replay.printed()))
    }

    /// The same recording, whose questions can be followed and cancelled from
    /// another thread.
    ///
    /// A cancelled one answers `None`, which otherwise means that there is no
    /// such position or nothing was found. [`Progress::is_cancelled`] tells the
    /// two apart.
    pub fn with_progress(&self, progress: Arc<Progress>) -> Self {
        Self {
            progress: Some(progress),
            ..self.clone()
        }
    }

    /// How many steps have been executed again to answer questions about this
    /// recording and its copies: what the answers have cost, however fast the
    /// host is. What a [`Search`](super::Search) or a finished
    /// [`Trace`](super::Trace) executes is not in it.
    pub fn replayed(&self) -> u64 {
        self.replayed.load(Relaxed)
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.progress.as_ref().is_some_and(|p| p.is_cancelled())
    }

    /// Bytes that snapshots may use beyond the first one, 1 GiB at first. With less,
    /// going back far takes longer.
    pub fn set_memory(&mut self, bytes: u64) {
        self.memory = bytes;
        self.thin_out();
    }

    /// The machine as it was at `position`, ready to run on by itself. `None`
    /// if that is not in the recording, or if this was
    /// [cancelled](Self::with_progress).
    pub fn at(&self, position: u64) -> Option<C> {
        Some(self.replay_at(position)?.finish())
    }

    /// Executes the steps from position `from` to `to` again for `observer`,
    /// and returns the machine as it was at the end, or where the observer
    /// stopped it. `None` if they are not all in the recording, or if this was
    /// [cancelled](Self::with_progress).
    pub fn replay<O: Observer<C>>(&self, from: u64, to: u64, observer: &mut O) -> Option<C> {
        if from > to || to > self.end {
            return None;
        }
        let mut replay = self.replay_at(from)?;
        if from < to {
            replay.run(to, observer);
        }
        (!self.is_cancelled()).then(|| replay.finish())
    }

    /// The last mark whose position is not after `position`.
    pub(super) fn mark_before(&self, position: u64) -> Option<usize> {
        if position > self.end {
            return None;
        }
        let after = self.marks.partition_point(|m| m.position <= position);
        after.checked_sub(1)
    }

    pub(super) fn state_of(&self, mark: usize) -> Option<&C> {
        let state: &C = &self.marks.get(mark)?.state;
        Some(state)
    }

    pub(super) fn position_of(&self, mark: usize) -> u64 {
        self.marks[mark].position
    }

    pub(super) fn replay_from(&self, mark: usize) -> Replay<'_, C> {
        let mark = &self.marks[mark];
        Replay {
            computer: mark.state.fork(),
            events: &self.events,
            next: mark.events,
            printed: mark.printed,
            progress: self.progress.as_deref(),
            over: None,
            replayed: Some(&self.replayed),
        }
    }

    /// A replay that has come to `position`, unless it was cancelled.
    pub(super) fn replay_at(&self, position: u64) -> Option<Replay<'_, C>> {
        let mut replay = self.replay_from(self.mark_before(position)?);
        replay.go(position);
        (!self.is_cancelled()).then_some(replay)
    }

    /// The machine and the recording up to `position`, for a fork that
    /// continues from there, with only the first `events` events. At least the
    /// events before `position` must be among them.
    pub(super) fn split_off(&self, position: u64, events: usize) -> Option<(C, Self)> {
        let mark = self.mark_before(position)?;
        let mut replay = self.replay_from(mark);
        replay.events = &self.events[..events];
        replay.go(position);
        if self.is_cancelled() {
            return None;
        }
        let printed = replay.printed();
        let kept = self.output.until(printed).to_vec();
        let recording = Self {
            marks: Arc::new(self.marks[..=mark].to_vec()),
            events: Arc::new(replay.events.to_vec()),
            output: Arc::new(Output {
                dropped: printed - kept.len() as u64,
                kept,
            }),
            end: position,
            next_mark: (self.position_of(mark) + self.spacing.0).max(position + 1),
            spacing: self.spacing,
            memory: self.memory,
            progress: None,
            replayed: Arc::default(),
        };
        Some((replay.finish(), recording))
    }

    pub(super) fn log(&mut self, position: u64, event: Event<C::Input>) {
        Arc::make_mut(&mut self.events).push((position, event));
    }

    /// Lets marks follow each other more closely than is worth it for a long
    /// run.
    #[cfg(test)]
    pub(super) fn set_spacing(&mut self, steps: u64) {
        self.spacing = (steps, 0);
        self.next_mark = self.end + steps;
    }

    #[cfg(test)]
    pub(super) fn mark_count(&self) -> usize {
        self.marks.len()
    }

    pub(super) fn next_mark(&self) -> u64 {
        self.next_mark
    }

    /// Takes note of how far the machine has come.
    pub(super) fn follow(&mut self, computer: &mut C) {
        self.end = computer.position();
        let mut printed = computer.take_output();
        if !printed.is_empty() {
            Arc::make_mut(&mut self.output).append(&mut printed);
        }
        if self.end < self.next_mark {
            return;
        }
        let state = Snapshot::of(computer);
        let last = self.marks.last().expect("there is always the start");
        let cost = state.unshared(&last.state);
        let mark = Mark {
            position: self.end,
            state: Arc::new(state),
            events: self.events.len(),
            printed: self.output.total(),
            cost,
        };
        Arc::make_mut(&mut self.marks).push(mark);
        self.next_mark = self.end + self.spacing.0.max(cost.saturating_mul(self.spacing.1));
        self.thin_out();
    }

    /// Drops marks until the rest is within the limits. The first and the last
    /// one stay.
    fn thin_out(&mut self) {
        let mut memory: u64 = self.marks.iter().map(|m| m.cost).sum();
        while self.marks.len() > 2 && (self.marks.len() > SNAPSHOTS || memory > self.memory) {
            // The replay that a gap causes should be short in proportion to
            // how far back it is. The constant part stands for the present,
            // where the proportion alone would ask for no gap at all.
            let present = (self.end - self.start()) as f64 / 1024.0;
            let harm = |i: usize| {
                let (from, to) = (self.marks[i - 1].position, self.marks[i + 1].position);
                (to - from) as f64 / ((self.end - from) as f64 + present)
            };
            let least = (1..self.marks.len() - 1)
                .min_by(|&a, &b| harm(a).total_cmp(&harm(b)))
                .expect("there are more than two");
            let marks = Arc::make_mut(&mut self.marks);
            let dropped = marks.remove(least);
            let cost = marks[least].state.unshared(&marks[least - 1].state);
            memory = memory - dropped.cost - marks[least].cost + cost;
            marks[least].cost = cost;
        }
    }
}

/// A machine on its way through a recording.
pub(super) struct Replay<'a, C: Computer> {
    pub computer: C,
    pub events: &'a [(u64, Event<C::Input>)],
    /// Index of the event that comes next.
    pub next: usize,
    /// Bytes printed before the mark it started from.
    printed: u64,
    progress: Option<&'a Progress>,
    /// Ends it, too, if this becomes true.
    pub over: Option<&'a AtomicBool>,
    /// Where its steps are counted.
    replayed: Option<&'a AtomicU64>,
}

impl<'a, C: Computer> Replay<'a, C> {
    /// Continues with a machine that has seen the first `next` of the events.
    /// `recording` tells when to give up, and counts the steps.
    pub fn new(
        computer: C,
        events: &'a [(u64, Event<C::Input>)],
        next: usize,
        recording: Option<&'a Recording<C>>,
    ) -> Self {
        Self {
            computer,
            events,
            next,
            printed: 0,
            progress: recording.and_then(|r| r.progress.as_deref()),
            over: None,
            replayed: recording.map(|r| &*r.replayed),
        }
    }

    /// Runs up to position `to` and lets happen what arrives there. True if the
    /// observer stopped it before. It also ends early when it is cancelled, and
    /// then nothing found by it means anything.
    ///
    /// The observer is asked at `to` before anything arrives there, and at
    /// every other position after that.
    pub fn run<O: Observer<C>>(&mut self, to: u64, observer: &mut O) -> bool {
        self.run_parts(to, |computer, steps, skip| {
            let answered = None;
            let mut part = Part {
                observer,
                skip,
                answered,
            };
            computer.run_with(steps, &mut part)
        })
    }

    /// Runs up to position `to` without an observer, which is faster.
    pub fn go(&mut self, to: u64) {
        self.run_parts(to, |computer, steps, _| computer.run_with(steps, &mut ()));
    }

    fn run_parts(
        &mut self,
        to: u64,
        mut run: impl FnMut(&mut C, u64, Option<u64>) -> Stop<C::Trap>,
    ) -> bool {
        loop {
            let now = self.computer.position();
            while let Some((at, event)) = self.events.get(self.next)
                && *at == now
            {
                match event {
                    Event::Input(input) => {
                        let taken = self.computer.send(input.clone());
                        assert!(taken, "an input that was taken once is taken again");
                    }
                    Event::Edit(edit) => edit
                        .apply(&mut self.computer)
                        .expect("an edit that was possible once is possible again"),
                }
                self.next += 1;
            }
            if now == to {
                return false;
            }
            let mut until = self.events.get(self.next).map_or(to, |e| e.0.min(to));
            if let Some(progress) = self.progress {
                if progress.is_cancelled() {
                    return false;
                }
                progress.position.store(now, Relaxed);
                until = until.min(now + SLICE);
            }
            if let Some(over) = self.over {
                if over.load(Relaxed) {
                    return false;
                }
                until = until.min(now + SLICE);
            }
            let skip = (until < to).then_some(until);
            let stop = run(&mut self.computer, until - now, skip);
            if let Some(replayed) = self.replayed {
                replayed.fetch_add(self.computer.position() - now, Relaxed);
            }
            if stop == Stop::Met {
                return true;
            }
            assert_eq!(
                self.computer.position(),
                until,
                "a computer has to repeat its run exactly"
            );
        }
    }

    /// How much had been printed by now.
    fn printed(&mut self) -> u64 {
        self.printed += self.computer.take_output().len() as u64;
        self.printed
    }

    /// The machine, without the output that a mark happens to be away from.
    pub fn finish(mut self) -> C {
        self.computer.take_output();
        self.computer
    }
}

/// Hides from an observer that a run is executed in parts, where it would be
/// asked twice at one position whether to stop.
pub(super) struct Part<'a, O> {
    pub observer: &'a mut O,
    /// The end of this part, if another one follows, where it is not asked.
    pub skip: Option<u64>,
    /// Where it was asked before something came that the machine waited for, and
    /// the hart that it was asked about.
    pub answered: Option<(u64, u8)>,
}

impl<C: Computer, O: Observer<C>> Observer<C> for Part<'_, O> {
    #[inline(always)]
    fn stop(&mut self, computer: &C) -> bool {
        let position = Some(computer.position());
        if self.skip == position {
            return false;
        }
        if let Some((at, asked)) = self.answered
            && position == Some(at)
        {
            let hart = computer.hart();
            if hart == asked {
                return false;
            }
            // The answer was about the step of another hart.
            self.observer.hart(hart, computer.pc_of(hart));
        }
        self.observer.stop(computer)
    }
    #[inline(always)]
    fn hart(&mut self, hart: u8, pc: u64) {
        self.observer.hart(hart, pc);
    }
    #[inline(always)]
    fn start_hart(&mut self, hart: u8, pc: u64) {
        self.observer.start_hart(hart, pc);
    }
    #[inline(always)]
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        self.observer.fetch(pc, raw, len);
    }
    #[inline(always)]
    fn register(&mut self, index: u8, value: u64) {
        self.observer.register(index, value);
    }
    #[inline(always)]
    fn access(&mut self, access: Access) {
        self.observer.access(access);
    }
    #[inline(always)]
    fn disk(&mut self, moved: DiskTransfer) {
        self.observer.disk(moved);
    }
    #[inline(always)]
    fn control(&mut self, index: u16, value: u64) {
        self.observer.control(index, value);
    }
    #[inline(always)]
    fn trap(&mut self, trap: Trap, to: u64) {
        self.observer.trap(trap, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_endless_output_the_end_is_kept() {
        let mut output = Output::default();
        output.append(&mut vec![1; 5]);
        assert_eq!((output.until(3).len(), output.total()), (3, 5));
        output.append(&mut vec![2; 2 * OUTPUT]);
        output.append(&mut vec![3]);
        assert_eq!(output.total(), 2 * OUTPUT as u64 + 6);
        assert_eq!(output.kept.len(), OUTPUT + 1);
        assert_eq!(output.kept.last(), Some(&3));
        assert_eq!(output.until(output.total() - 1).last(), Some(&2));
        assert_eq!(output.until(4), []);
    }

    #[test]
    fn the_end_of_the_output_does_not_depend_on_the_parts_of_a_run() {
        let recording = |parts: &[usize]| {
            let mut machine = crate::riscv::Machine::new(crate::riscv::Config::default()).unwrap();
            let mut recording = Recording::new(&mut machine);
            let mut bytes = (0..).map(|i: u32| (i % 251) as u8);
            for &part in parts {
                let mut printed = bytes.by_ref().take(part).collect();
                Arc::make_mut(&mut recording.output).append(&mut printed);
            }
            recording
        };
        let once = recording(&[2 * OUTPUT + 9]);
        let parts = recording(&[OUTPUT + 7, OUTPUT, 2]);
        let kept = |recording: &Recording<crate::riscv::Machine>| recording.output().len();
        assert_ne!(kept(&once), kept(&parts));
        assert_eq!(once.output_tail(), parts.output_tail());
    }
}
