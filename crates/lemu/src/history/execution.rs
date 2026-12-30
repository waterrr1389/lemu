//! A live machine that remembers its past.

use super::recording::{Edit, Event, Part, Recording};
use crate::{Computer, Observer, Snapshot, Stop, Wait};
use std::collections::VecDeque;

/// Position of an input that is kept until a read asks for it.
const ON_DEMAND: u64 = u64::MAX;

/// A machine that runs, together with its [`Recording`] and with what will
/// arrive from outside.
///
/// Everything that changes the machine goes through this type, so the recording
/// is always complete. It costs a few percent of speed.
///
/// ```
/// use lemu::{Execution, Program, Stop, riscv::Input};
///
/// let code: [u32; 4] = [
///     0x100002b7, // lui t0, 0x10000
///     0x0002a503, // lw a0, 0(t0)
///     0x00150513, // addi a0, a0, 1
///     0x00100073, // ebreak
/// ];
/// let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
/// let machine = Program::load("example", &image)?.machine()?;
/// let mut run = Execution::new(machine);
/// assert!(run.provide(Input::Answer(6)));
/// assert_eq!(run.run(100), Stop::Halted(7));
///
/// // The same past, with another answer.
/// let mut other = run.fork_at(1).unwrap();
/// assert!(other.replace_answer(Input::Answer(8)));
/// assert_eq!(other.run(100), Stop::Halted(9));
/// # Ok::<(), String>(())
/// ```
#[derive(Clone)]
pub struct Execution<C: Computer> {
    machine: C,
    recording: Recording<C>,
    /// What will arrive, by position; at one position in this order.
    schedule: VecDeque<(u64, C::Input)>,
    /// How much of the output [`take_output`](Self::take_output) has given.
    taken: u64,
}

impl<C: Computer> Execution<C> {
    /// Takes over a machine. The recording starts at its present state.
    pub fn new(mut machine: C) -> Self {
        Self {
            recording: Recording::new(&mut machine),
            machine,
            schedule: VecDeque::new(),
            taken: 0,
        }
    }

    /// Builds an execution again from the state it started in, the
    /// [events](Recording::events) of its recording, and how far it came. This
    /// takes as long as the original run. Use a [`Repeat`] to do it in parts.
    ///
    /// Events may come from an untrusted source. An error tells which of them
    /// cannot have happened to this machine.
    pub fn repeat(
        machine: C,
        events: impl IntoIterator<Item = (u64, Event<C::Input>)>,
        end: u64,
    ) -> Result<Self, String> {
        let mut repeat = Repeat::new(machine, events, end);
        while !repeat.run(u64::MAX)? {}
        Ok(repeat.finish())
    }

    /// The machine as it is now. To change it, use [`edit`](Self::edit) and
    /// [`send`](Self::send).
    pub fn machine(&self) -> &C {
        &self.machine
    }

    /// Its past, to look at and to search.
    pub fn recording(&self) -> &Recording<C> {
        &self.recording
    }

    /// The present, set aside to look at while this goes on. It shares its
    /// memory, so that one can be taken for every picture of a running machine.
    pub fn snapshot(&mut self) -> Snapshot<C> {
        Snapshot::of(&mut self.machine)
    }

    #[cfg(test)]
    pub(super) fn set_spacing(&mut self, steps: u64) {
        self.recording.set_spacing(steps);
    }

    /// See [`Recording::set_memory`].
    pub fn set_memory(&mut self, bytes: u64) {
        self.recording.set_memory(bytes);
    }

    /// The present [position](Computer::position), where its recording ends.
    pub fn position(&self) -> u64 {
        self.machine.position()
    }

    /// Executes one step. An error tells why the machine cannot go on, which
    /// may be because this was the program's last step.
    pub fn step(&mut self) -> Result<(), Stop<C::Trap>> {
        match self.run(1) {
            Stop::Limit => Ok(()),
            stop => Err(stop),
        }
    }

    /// Runs at most `limit` steps.
    pub fn run(&mut self, limit: u64) -> Stop<C::Trap> {
        // Nobody is asked anything, so the parts need no disguise.
        self.run_parts(limit, |machine, steps, _| machine.run_with(steps, &mut ()))
    }

    /// Runs until `condition` holds before a step. One that already holds stops
    /// at once.
    pub fn run_until(&mut self, limit: u64, condition: impl FnMut(&C) -> bool) -> Stop<C::Trap> {
        self.run_with(limit, &mut Until(condition))
    }

    /// Runs at most `limit` steps while `observer` listens.
    pub fn run_with<O: Observer<C>>(&mut self, limit: u64, observer: &mut O) -> Stop<C::Trap> {
        self.run_parts(limit, |machine, steps, (skip, answered)| {
            let mut part = Part {
                observer,
                skip,
                answered,
            };
            machine.run_with(steps, &mut part)
        })
    }

    /// Runs in parts, between which snapshots are taken and inputs arrive. `run`
    /// executes one, given its length and [`Part::skip`] and [`Part::answered`] for
    /// an observer.
    fn run_parts(
        &mut self,
        limit: u64,
        mut run: impl FnMut(&mut C, u64, (Option<u64>, Option<(u64, u8)>)) -> Stop<C::Trap>,
    ) -> Stop<C::Trap> {
        let end = self.position().saturating_add(limit);
        let mut answered = None;
        loop {
            let now = self.position();
            while self.schedule.front().is_some_and(|next| next.0 <= now) {
                self.arrive(0);
            }
            let next = self.schedule.front().map_or(ON_DEMAND, |next| next.0);
            let until = end.min(next).min(self.recording.next_mark());
            let inner = until < end;
            let skip = (inner.then_some(until), answered.take());
            let stop = run(&mut self.machine, until - now, skip);
            self.recording.follow(&mut self.machine);
            let asked = (self.position(), self.machine.hart());
            match stop {
                // The observer has not been asked here, which may matter even
                // if the machine cannot go on.
                _ if inner && self.position() == until => {}
                Stop::Waiting(wait) if self.supply(wait) => answered = Some(asked),
                stop => return stop,
            }
        }
    }

    /// Delivers something from outside now. False, without any change, if this
    /// machine has nothing that could take it.
    #[must_use]
    pub fn send(&mut self, input: C::Input) -> bool {
        let taken = self.machine.send(input.clone());
        if taken {
            self.recording.log(self.position(), Event::Input(input));
        }
        taken
    }

    /// Changes the machine, or tells why that is not possible.
    pub fn edit(&mut self, edit: Edit) -> Result<(), String> {
        edit.apply(&mut self.machine)?;
        self.recording.log(self.position(), Event::Edit(edit));
        Ok(())
    }

    /// Lets something arrive once the machine is at `position`, or before the
    /// next step if it is there already. False, without any change, if this
    /// machine has nothing that could take it.
    ///
    /// A machine that can only wait gets it earlier: an answer when a read asks
    /// for one, and what may [wake](Computer::wakes) it when the program sleeps until
    /// an interrupt.
    #[must_use]
    pub fn schedule(&mut self, position: u64, input: C::Input) -> bool {
        // Only a machine can tell. One that is frozen is cheap to copy.
        self.machine.freeze();
        let taken = self.machine.clone().send(input.clone());
        if taken {
            // What arrives late arrives now, and a fork has to repeat that.
            let position = position.max(self.position());
            let after = self.schedule.partition_point(|next| next.0 <= position);
            self.schedule.insert(after, (position, input));
        }
        taken
    }

    /// Keeps the value for a read until one asks for it that finds nothing
    /// scheduled before. False, without any change, if this machine asks for
    /// nothing.
    #[must_use]
    pub fn provide(&mut self, answer: C::Input) -> bool {
        self.schedule(ON_DEMAND, answer)
    }

    /// What will arrive, in order. Answers without a position have
    /// `u64::MAX`.
    pub fn scheduled(&self) -> impl Iterator<Item = &(u64, C::Input)> {
        self.schedule.iter()
    }

    /// Forgets what would arrive, to decide about it live.
    pub fn forget_schedule(&mut self) {
        self.schedule.clear();
    }

    /// Changes the next scheduled answer, or provides one if there is none, and
    /// leaves the following ones as they are. False, without any change, if
    /// this machine asks for nothing.
    #[must_use]
    pub fn replace_answer(&mut self, answer: C::Input) -> bool {
        let next = self.next_answer();
        let position = next.map_or(ON_DEMAND, |next| self.schedule[next].0);
        let taken = self.schedule(position, answer);
        if let Some(next) = next
            && taken
            && let Some(new) = self.schedule.remove(self.last_at(position))
        {
            self.schedule[next] = new;
        }
        taken
    }

    /// Index of the last input scheduled for `position`, where there is one.
    fn last_at(&self, position: u64) -> usize {
        self.schedule.partition_point(|next| next.0 <= position) - 1
    }

    /// Takes what was printed since the last call, as far as it is
    /// [kept](Recording::output). A fork begins with nothing.
    pub fn take_output(&mut self) -> Vec<u8> {
        let new = (self.recording.printed() - self.taken) as usize;
        self.taken = self.recording.printed();
        let kept = self.recording.output();
        kept[kept.len().saturating_sub(new)..].to_vec()
    }

    /// Another execution with the same past up to `position`, and from there
    /// a future of its own. `None` if that is not in the recording.
    ///
    /// What this one did to its machine later, by edits, is left out. What came
    /// from outside is scheduled for the fork at the same positions, including
    /// what arrived at `position` itself, and so is what is still scheduled
    /// here. Reads are matched by order: the k-th read gets the k-th answer.
    /// So a fork that nobody changes repeats this execution exactly. In one that
    /// was changed, an answer meant to refuse a store goes to a read that comes
    /// before it.
    pub fn fork_at(&self, position: u64) -> Option<Self> {
        let events = self.recording.events();
        // Edits at the position are part of its state, and with them what came
        // before.
        let past = events.partition_point(|e| e.0 < position);
        let here = events.partition_point(|e| e.0 <= position);
        let edits = events[past..here]
            .iter()
            .rposition(|e| matches!(e.1, Event::Edit(_)))
            .map_or(past, |last| past + last + 1);
        let present = position == self.position() && edits == events.len();
        let (machine, recording) = if present {
            (self.machine.clone(), self.recording.clone())
        } else {
            self.recording.split_off(position, edits)?
        };
        let later = events[edits..]
            .iter()
            .filter_map(|(at, event)| match event {
                Event::Input(input) => Some((*at, input.clone())),
                Event::Edit(_) => None,
            });
        Some(Self {
            machine,
            taken: recording.printed(),
            recording,
            schedule: later.chain(self.schedule.iter().cloned()).collect(),
        })
    }

    fn next_answer(&self) -> Option<usize> {
        self.schedule.iter().position(|next| C::is_answer(&next.1))
    }

    /// Delivers a scheduled input now.
    fn arrive(&mut self, index: usize) {
        if let Some((_, input)) = self.schedule.remove(index) {
            // It could be taken when it was scheduled, and machines keep their
            // devices.
            let taken = self.send(input);
            debug_assert!(taken);
        }
    }

    /// Gives a waiting machine what is scheduled next for it. False if there is
    /// nothing.
    fn supply(&mut self, wait: Wait) -> bool {
        let next = match wait {
            Wait::Answer { .. } => self.next_answer(),
            // The position does not advance in its sleep, so what comes next and
            // may wake it comes now. The rest keeps its position.
            Wait::Interrupt => self.schedule.iter().position(|(position, input)| {
                let timed = *position != ON_DEMAND;
                timed && C::wakes(input)
            }),
        };
        next.inspect(|&next| self.arrive(next)).is_some()
    }
}

struct Until<F>(F);

impl<C: Computer, F: FnMut(&C) -> bool> Observer<C> for Until<F> {
    fn stop(&mut self, computer: &C) -> bool {
        (self.0)(computer)
    }
}

/// An execution that is built again in parts, as [`Execution::repeat`] does at
/// once.
pub struct Repeat<C: Computer> {
    execution: Execution<C>,
    events: VecDeque<(u64, Event<C::Input>)>,
    end: u64,
}

impl<C: Computer> Repeat<C> {
    /// Prepares it, from the state the execution started in.
    pub fn new(
        machine: C,
        events: impl IntoIterator<Item = (u64, Event<C::Input>)>,
        end: u64,
    ) -> Self {
        Self {
            execution: Execution::new(machine),
            events: events.into_iter().collect(),
            end,
        }
    }

    /// Goes on for at most `steps` steps. True once everything has happened. An
    /// error tells which event cannot have happened to this machine.
    pub fn run(&mut self, steps: u64) -> Result<bool, String> {
        let until = self.execution.position().saturating_add(steps);
        loop {
            let target = self.events.front().map_or(self.end, |event| event.0);
            let now = self.execution.position();
            if target < now {
                return Err(format!("position {target} comes after {now}"));
            }
            let part = target.min(until);
            self.execution.run(part - now);
            let at = self.execution.position();
            if at != part {
                return Err(format!("the run ends at {at}, before position {target}"));
            }
            if part != target {
                return Ok(false);
            }
            match self.events.pop_front() {
                Some((_, Event::Input(input))) => {
                    if !self.execution.send(input.clone()) {
                        return Err(format!("this machine cannot take {input:?}"));
                    }
                }
                Some((_, Event::Edit(edit))) => self.execution.edit(edit)?,
                None => return Ok(true),
            }
        }
    }

    /// How many steps are left.
    pub fn left(&self) -> u64 {
        self.end.saturating_sub(self.execution.position())
    }

    /// The execution as far as it has come.
    pub fn finish(self) -> Execution<C> {
        self.execution
    }
}
