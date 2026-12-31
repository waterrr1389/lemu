//! Machines that run in the background while somebody watches and drives them.
//!
//! One thread owns every run of a program, of which one at a time is the
//! present. It takes [`Command`]s and publishes [`Frame`]s; nothing else is
//! shared, so the window never waits for it.

use super::{
    console::Console,
    harts::{Move, Mover, PATIENCE},
    machine::{Kind, elapsed, ticks},
    pace::{Pace, Speed},
    samples::Samples,
    stops::Stops,
};
use lemu::{
    Access, Computer, Observer, OnHart, SavedInput, Snapshot, Stop, Symbols, Trap, Wait,
    history::{Edit, Event, Execution, Lookout, Recording},
};
use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    },
    time::{Duration, Instant},
};

/// Commands are looked at this often while a machine runs.
const SLICE: Duration = Duration::from_millis(2);
/// A running machine is shown this often.
const FRAME: Duration = Duration::from_millis(16);
/// The past of a running machine is handed out this often. The machine has to
/// copy what it goes on writing to, such as its output.
const RECORDING: Duration = Duration::from_millis(500);
const LONGEST_SLICE: u64 = 20_000_000;

/// Identifies a run as long as the session lasts.
pub type RunId = usize;

#[derive(Clone)]
pub enum Command<C: Kind> {
    Run,
    /// Runs until it is at one of these places again, or has another reason to
    /// stop.
    RunTo(Stops),
    Pause,
    /// Makes steps of whichever harts are next.
    Step(u64),
    /// Moves this hart, while the others take their turns.
    Move(u8, Move),
    /// Starts the program again from its beginning.
    Reset,
    Speed(Speed),
    Send(C::Input),
    Edit(Edit),
    Stops(Stops),
    /// Takes other names for the same program.
    Symbols(Arc<Symbols>),
    /// Makes a new run out of the past of one, and makes it the present. Without
    /// a change it is there for other input: what somebody typed later in the old
    /// run does not arrive in it.
    Branch {
        run: RunId,
        position: u64,
        change: Option<Change>,
        /// Whether it runs at once.
        start: bool,
    },
    /// Makes another run the present. The one before is paused.
    Switch(RunId),
    Rename(RunId, String),
    /// Forgets a run, which must not be the present or have branches.
    Discard(RunId),
    /// Lets nothing arrive any more that is still to come.
    DropInputs,
    /// Lets arrive after all what was dropped and is still ahead.
    KeepInputs,
}

/// How a branch differs from the past it was made from.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Edit(Edit),
    /// Another value for the next read that asks for one.
    Answer(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Stopped, and ready to go on.
    Paused(Cause),
    Running,
    /// Goes on by itself once something arrives if `resumes`; otherwise it was
    /// paused or stepped there.
    Waiting {
        wait: Wait,
        resumes: bool,
    },
    Halted(u64),
    Fault {
        reason: String,
        /// Where a load or store found nothing.
        missing: Option<u64>,
    },
}

/// Why a machine is paused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause {
    /// Nothing has been executed yet.
    Start,
    /// Somebody asked for it.
    Asked,
    Breakpoint,
    /// This access was made to a watched address, by this hart.
    Watched(Access, u8),
    /// This hart was to go on, and made no step for long.
    Idle(u8),
}

/// A run as others see it.
#[derive(Clone)]
pub struct Run<C: Kind> {
    pub id: RunId,
    /// Changes when the run starts anew, so that nothing learned about its past
    /// is taken for true any longer.
    pub life: u64,
    pub name: String,
    /// The run it was made from, and at which position.
    pub parent: Option<(RunId, u64)>,
    pub change: Option<Change>,
    pub status: Status,
    /// Inputs that will arrive because they did in the run before the branch, or
    /// came with the program.
    pub coming: usize,
    /// How many of those that were dropped are still ahead. `None` if none ever
    /// was.
    pub dropped: Option<usize>,
    /// For the present run while it goes on, a little behind.
    pub recording: Recording<C>,
    /// As far behind as the recording.
    pub samples: Arc<Samples>,
}

/// The present, as the window shows it.
#[derive(Clone)]
pub struct Frame<C: Kind> {
    /// The run that is the present.
    pub run: RunId,
    /// Every run, parents before their branches.
    pub runs: Arc<Vec<Run<C>>>,
    pub status: Status,
    /// The hart that a movement ended with: the one that caused it to end, or
    /// that was moved. The number counts such movements.
    pub ended_with: (u64, u8),
    pub state: Arc<Snapshot<C>>,
    /// Counts what changed the machine: runs, inputs, edits and others that
    /// took its place. Frames with the same number show the same state.
    pub generation: u64,
    pub console: Console,
    pub speed: Speed,
    /// Steps per second, as measured lately. Zero unless running.
    pub rate: f64,
    pub stops: Stops,
    /// Why the last command had no effect.
    pub refusal: Option<String>,
}

struct Shared<C: Kind> {
    frame: Mutex<Arc<Frame<C>>>,
    /// Called after every new frame, from the machine's thread.
    changed: Box<dyn Fn() + Send + Sync>,
}

impl<C: Kind> Shared<C> {
    /// Tells that the thread is gone. The last picture would otherwise claim
    /// forever that the machine runs.
    fn fail(&self) {
        let mut shown = self.frame.lock().unwrap_or_else(PoisonError::into_inner);
        let mut frame = Frame::clone(&shown);
        frame.status = Status::Fault {
            reason: "Studio failed while running this machine.".into(),
            missing: None,
        };
        *shown = Arc::new(frame);
        drop(shown);
        (self.changed)();
    }
}

/// The runs of a program and the thread they live on. Dropping this ends them.
pub struct Session<C: Kind> {
    commands: Sender<Command<C>>,
    shared: Arc<Shared<C>>,
}

/// The exit code of a program that has ended.
fn ended<C: Computer>(machine: &C) -> Option<u64> {
    // A machine that has ended says so before it does anything else.
    match machine.clone().run_with(0, &mut ()) {
        Stop::Halted(code) => Some(code),
        _ => None,
    }
}

/// An input as every kind of machine has it, to tell what it is.
fn common<C: Kind>(input: &C::Input) -> SavedInput {
    input.clone().into()
}

impl<C: Kind> Session<C> {
    /// Takes over a program that has not run, and leaves it stopped.
    pub fn start(
        execution: Execution<C>,
        symbols: Arc<Symbols>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        Self::resume(execution.clone(), execution, symbols, changed)
    }

    /// Takes over an execution as it is and leaves it stopped. `origin` is what
    /// a reset leads to.
    pub fn resume(
        execution: Execution<C>,
        origin: Execution<C>,
        symbols: Arc<Symbols>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let machine = execution.machine();
        // A screen shows real time, and an operating system that has nothing to do
        // sleeps until its timer. Everything else is better done sooner.
        let speed = if machine.screen().is_some() || machine.has_disk_place() {
            Speed::Real(1.)
        } else {
            Speed::Unlimited
        };
        let now = Instant::now();
        let mut state = machine.clone();
        let recording = execution.recording();
        let has_run = machine.position() > recording.start();
        let status = match ended(machine) {
            Some(code) => Status::Halted(code),
            None if has_run => Status::Paused(Cause::Asked),
            None => Status::Paused(Cause::Start),
        };
        let samples = match has_run {
            true => Samples::of(recording),
            false => Samples::default(),
        };
        let console = Console::resume(recording.output(), recording.printed());
        let generation = u64::from(has_run);
        let life = Life {
            run: Run {
                id: 0,
                life: 0,
                name: "Run 1".into(),
                parent: None,
                change: None,
                status,
                coming: execution.scheduled().count(),
                dropped: None,
                recording: recording.clone(),
                samples: Arc::new(samples.clone()),
            },
            samples,
            console: console.clone(),
            dropped: vec![],
            execution: execution.clone(),
        };
        let frame = Frame {
            run: 0,
            runs: Arc::new(vec![life.run.clone()]),
            status: life.run.status.clone(),
            ended_with: (0, state.hart()),
            state: Arc::new(Snapshot::of(&mut state)),
            generation,
            console,
            speed,
            rate: 0.,
            stops: Stops::default(),
            refusal: None,
        };
        let frame_ended = frame.ended_with;
        let shared = Arc::new(Shared {
            frame: Mutex::new(Arc::new(frame)),
            changed: Box::new(changed),
        });
        let (commands, inbox) = channel();
        let worker = Worker {
            pace: Pace::new(speed, now, elapsed(machine), machine.position()),
            origin,
            symbols,
            lives: vec![life],
            present: 0,
            made: 1,
            born: 0,
            inbox,
            shared: shared.clone(),
            ended_with: frame_ended,
            stops: Stops::default(),
            target: Stops::default(),
            goal: None,
            lookout: None,
            mover: None,
            slice: 100_000,
            generation,
            refusal: None,
            shown: now,
            handed_out: now,
            measured: (now, 0),
            rate: 0.,
        };
        std::thread::Builder::new()
            .name("machine".into())
            .spawn(move || {
                let shared = worker.shared.clone();
                if catch_unwind(AssertUnwindSafe(|| worker.live())).is_err() {
                    shared.fail();
                }
            })?;
        Ok(Self { commands, shared })
    }

    pub fn send(&self, command: Command<C>) {
        // Fails only if the thread is gone, and then there is nobody to tell.
        self.commands.send(command).ok();
    }

    /// The latest picture of the present.
    pub fn frame(&self) -> Arc<Frame<C>> {
        self.shared.frame.lock().expect("no panics inside").clone()
    }
}

/// What a running machine is running for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goal {
    Forever,
    /// One of the places in [`Worker::target`].
    Target,
    Position(u64),
    /// The end of the step that the mover follows.
    Step,
    /// The end of the call that it follows.
    Call,
}

struct Life<C: Kind> {
    run: Run<C>,
    samples: Samples,
    console: Console,
    /// Inputs that will not arrive, by position.
    dropped: Vec<(u64, C::Input)>,
    execution: Execution<C>,
}

impl<C: Kind> Life<C> {
    /// Takes the inputs still to come for which `drops` holds away.
    fn drop_inputs(&mut self, mut drops: impl FnMut(&C::Input) -> bool) {
        let all: Vec<_> = self.execution.scheduled().cloned().collect();
        let (dropped, kept): (Vec<_>, _) = all.into_iter().partition(|(_, input)| drops(input));
        if dropped.is_empty() {
            return;
        }
        self.execution.forget_schedule();
        self.expect(kept);
        self.dropped.extend(dropped);
        self.dropped.sort_by_key(|&(position, _)| position);
    }

    /// Drops what somebody typed in the old future, on the console or for the
    /// screen. `provided` answers came with the program and belong to it.
    fn drop_typed(&mut self, provided: usize) {
        // The k-th read gets the k-th answer.
        let events = self.execution.recording().events().iter();
        let is_answer = |input: &C::Input| matches!(common::<C>(input), SavedInput::Answer(_));
        let given = events.filter(|(_, e)| matches!(e, Event::Input(input) if is_answer(input)));
        let mut provided = provided.saturating_sub(given.count());
        let mut pressed = BTreeSet::new();
        self.drop_inputs(|input| match common::<C>(input) {
            SavedInput::Serial(_) => true,
            SavedInput::Answer(_) => {
                let typed = provided == 0;
                provided = provided.saturating_sub(1);
                typed
            }
            SavedInput::Key { code, down: true } => {
                pressed.insert(code);
                true
            }
            // A key that is down already has to go up some time.
            SavedInput::Key { code, down: false } => pressed.contains(&code),
            _ => false,
        });
    }

    /// Lets go of the keys that were held in the old future.
    fn release_keys(&mut self) {
        let all: Vec<_> = self.execution.scheduled().cloned().collect();
        let (keys, kept): (Vec<_>, _) = all
            .into_iter()
            .partition(|(_, input)| matches!(common::<C>(input), SavedInput::Key { .. }));
        if keys.is_empty() {
            return;
        }
        self.execution.forget_schedule();
        self.expect(kept);
        for (_, key) in keys {
            let taken = self.execution.send(key);
            debug_assert!(taken, "it was scheduled for this machine");
        }
    }

    fn expect(&mut self, inputs: Vec<(u64, C::Input)>) {
        for (position, input) in inputs {
            let taken = self.execution.schedule(position, input);
            debug_assert!(taken, "it was scheduled for this machine before");
        }
    }

    fn dropped_ahead(&self) -> usize {
        let position = self.execution.position();
        let ahead = self.dropped.iter().filter(|(at, _)| *at >= position);
        ahead.count()
    }

    fn keep_inputs(&mut self) {
        let position = self.execution.position();
        let mut dropped = std::mem::take(&mut self.dropped);
        dropped.retain(|&(at, _)| at >= position);
        self.expect(dropped);
    }
}

struct Worker<C: Kind> {
    /// The program before it ran.
    origin: Execution<C>,
    symbols: Arc<Symbols>,
    lives: Vec<Life<C>>,
    /// Index of the present one.
    present: usize,
    /// Runs made so far, for their names and numbers.
    made: usize,
    born: u64,
    inbox: Receiver<Command<C>>,
    shared: Arc<Shared<C>>,
    pace: Pace,
    stops: Stops,
    /// Where to run to.
    target: Stops,
    /// Present as long as somebody wants the machine to run, also while it
    /// waits for something.
    goal: Option<Goal>,
    /// Looks for a reason to stop during one run, however many slices it has.
    lookout: Option<Lookout>,
    /// Looks for the end of a move, if that is the goal.
    mover: Option<Mover>,
    /// As in [`Frame`].
    ended_with: (u64, u8),
    /// Steps that take about [`SLICE`].
    slice: u64,
    generation: u64,
    refusal: Option<String>,
    shown: Instant,
    /// When the recording was handed out last.
    handed_out: Instant,
    /// When and where the rate was measured last.
    measured: (Instant, u64),
    rate: f64,
}

impl<C: Kind> Worker<C> {
    fn life(&mut self) -> &mut Life<C> {
        &mut self.lives[self.present]
    }

    fn status(&self) -> &Status {
        &self.lives[self.present].run.status
    }

    fn machine(&self) -> &C {
        self.lives[self.present].execution.machine()
    }

    /// Runs until the session is dropped.
    fn live(mut self) {
        loop {
            let mut wait = None;
            if self.goal.is_some() && *self.status() == Status::Running {
                let (time, position) = (elapsed(self.machine()), self.machine().position());
                let allowance = match self.goal {
                    // One step is asked for, and the turns of others come before it.
                    Some(Goal::Step) => Ok(u64::MAX),
                    _ => self.pace.allowance(Instant::now(), time, position),
                };
                match allowance {
                    Ok(steps) => self.advance(steps),
                    Err(ahead) => wait = Some(ahead),
                }
            }
            let still = self.goal.is_some() && *self.status() == Status::Running;
            let command = if !still {
                self.inbox.recv().map_err(|_| ())
            } else if let Some(wait) = wait {
                // What was done just before a pause should be seen during it.
                self.show(false);
                match self.inbox.recv_timeout(wait.min(FRAME)) {
                    Ok(command) => Ok(command),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => Err(()),
                }
            } else {
                match self.inbox.try_recv() {
                    Ok(command) => Ok(command),
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => Err(()),
                }
            };
            let Ok(command) = command else { return };
            self.refusal = None;
            self.obey(command);
            // Whatever else has arrived belongs to the same picture.
            while let Ok(command) = self.inbox.try_recv() {
                self.obey(command);
            }
            // A step that is over in no time should not look like a run.
            self.show(*self.status() != Status::Running);
        }
    }

    fn obey(&mut self, command: Command<C>) {
        match command {
            Command::Run => self.go(Goal::Forever),
            Command::RunTo(target) => {
                self.target = target;
                self.go(Goal::Target);
            }
            Command::Step(steps) => {
                let end = self.machine().position().saturating_add(steps);
                self.go(Goal::Position(end));
            }
            Command::Move(hart, how) => {
                self.go(match how {
                    Move::Step => Goal::Step,
                    Move::Over | Move::Out => Goal::Call,
                });
                let mover = Mover::new(hart, how, self.symbols.clone());
                self.mover = Some(mover.with_patience(PATIENCE));
            }
            Command::Pause => self.pause(),
            Command::Reset => {
                self.goal = None;
                let execution = self.origin.clone();
                self.born += 1;
                let born = self.born;
                let run = self.lives[self.present].run.id;
                // The past that its branches were made from is gone.
                for life in &mut self.lives {
                    if life.run.parent.is_some_and(|(parent, _)| parent == run) {
                        life.run.parent = None;
                    }
                }
                let life = self.life();
                life.run.life = born;
                life.execution = execution;
                life.console = Console::default();
                life.dropped = vec![];
                life.samples = Samples::default();
                life.run.parent = None;
                life.run.change = None;
                life.run.status = Status::Paused(Cause::Start);
                self.generation += 1;
            }
            Command::Speed(speed) => self.keep_pace(speed),
            Command::Stops(stops) => {
                self.stops = stops;
                self.look_out();
            }
            Command::Symbols(symbols) => self.symbols = symbols,
            Command::Send(input) => {
                // Whoever types does not want to be interrupted by what was
                // typed another time.
                let provided = self.provided();
                let life = self.life();
                match common::<C>(&input) {
                    SavedInput::Serial(_) | SavedInput::Answer(_) => life.drop_typed(provided),
                    SavedInput::Key { .. } => {
                        life.drop_typed(provided);
                        life.release_keys();
                    }
                    _ => {}
                }
                if self.life().execution.send(input) {
                    self.generation += 1;
                    self.wake();
                    // One that sleeps has gone ahead to its next timer. It would
                    // hear of this only when the clock has caught up.
                    self.keep_pace(self.pace.speed());
                } else {
                    self.refuse("This machine has nothing that could receive that.");
                }
            }
            Command::Edit(edit) => self.edit(edit),
            Command::Branch {
                run,
                position,
                change,
                start,
            } => self.branch(run, position, change, start),
            Command::Switch(run) => {
                let index = self.lives.iter().position(|l| l.run.id == run);
                if let Some(index) = index.filter(|&index| index != self.present) {
                    self.pause();
                    self.present = index;
                    self.generation += 1;
                }
            }
            Command::Rename(run, name) => {
                if let Some(life) = self.lives.iter_mut().find(|l| l.run.id == run) {
                    life.run.name = name;
                }
            }
            Command::Discard(run) => self.discard(run),
            Command::DropInputs => self.life().drop_inputs(|_| true),
            Command::KeepInputs => {
                self.life().keep_inputs();
                self.wake();
            }
        }
    }

    /// Answers that came with the program.
    fn provided(&self) -> usize {
        let inputs = self.origin.scheduled();
        inputs
            .filter(|(_, input)| matches!(common::<C>(input), SavedInput::Answer(_)))
            .count()
    }

    fn refuse(&mut self, reason: impl Into<String>) {
        self.refusal = Some(reason.into());
    }

    fn pause(&mut self) {
        self.goal = None;
        match &mut self.life().run.status {
            Status::Waiting { resumes, .. } => *resumes = false,
            status @ Status::Running => *status = Status::Paused(Cause::Asked),
            _ => {}
        }
        // Another run may be the present before the next picture.
        self.hand_out();
    }

    /// Lets others see the past of the present run as far as it is now.
    fn hand_out(&mut self) {
        let life = self.life();
        life.run.recording = life.execution.recording().clone();
        life.run.samples = Arc::new(life.samples.clone());
        self.handed_out = Instant::now();
    }

    fn go(&mut self, goal: Goal) {
        if let Status::Halted(_) = self.status() {
            return self.refuse("The program has ended. Reset the machine to run it again.");
        }
        self.goal = Some(goal);
        self.mover = None;
        self.life().run.status = Status::Running;
        self.look_out();
        self.keep_pace(self.pace.speed());
        self.measured = (Instant::now(), self.machine().position());
        self.rate = 0.;
    }

    /// Prepares for the reasons to stop, from the present position on.
    fn look_out(&mut self) {
        let mut places = self.stops.places.clone();
        if self.goal == Some(Goal::Target) {
            places.code.extend(&self.target.places.code);
        }
        self.lookout = (!places.is_empty()).then(|| places.lookout(self.machine()));
    }

    fn edit(&mut self, edit: Edit) {
        let moved = matches!(edit, Edit::Pc { .. });
        if let Err(problem) = self.life().execution.edit(edit) {
            return self.refuse(format!("Nothing was changed: {problem}."));
        }
        self.generation += 1;
        // What stopped the machine may no longer hold.
        match self.status() {
            Status::Waiting { .. } => self.wake(),
            // An ended program goes on only from another place.
            Status::Halted(_) if !moved => {}
            Status::Halted(_) | Status::Fault { .. } => {
                self.life().run.status = Status::Paused(Cause::Asked);
            }
            _ => {}
        }
    }

    fn branch(&mut self, run: RunId, position: u64, change: Option<Change>, start: bool) {
        let Some(from) = self.lives.iter().find(|l| l.run.id == run) else {
            return self.refuse("That run is gone.");
        };
        let Some(mut execution) = from.execution.fork_at(position) else {
            return self.refuse("That position has not been recorded.");
        };
        let samples = from.samples.until(position);
        let done = match &change {
            None => Ok(()),
            Some(Change::Edit(edit)) => execution.edit(edit.clone()),
            Some(Change::Answer(value)) => execution
                .replace_answer(C::answer(*value))
                .then_some(())
                .ok_or_else(|| "this machine asks for nothing".into()),
        };
        if let Err(problem) = done {
            return self.refuse(format!("No branch was made: {problem}."));
        }
        self.pause();
        self.born += 1;
        let explores = change.is_none();
        let recording = execution.recording();
        let mut life = Life {
            console: Console::resume(recording.output(), recording.printed()),
            run: Run {
                id: self.made,
                life: self.born,
                name: format!("Run {}", self.made + 1),
                parent: Some((run, position)),
                change,
                // A state in which nothing can be done is found out by going
                // on, as for any other.
                status: Status::Paused(Cause::Asked),
                coming: 0,
                dropped: None,
                recording: recording.clone(),
                samples: Arc::new(samples.clone()),
            },
            samples,
            dropped: vec![],
            execution,
        };
        if explores {
            life.drop_typed(self.provided());
        }
        self.made += 1;
        self.present = self.lives.len();
        self.lives.push(life);
        self.generation += 1;
        if start {
            self.go(Goal::Forever);
        }
    }

    fn discard(&mut self, run: RunId) {
        let Some(index) = self.lives.iter().position(|l| l.run.id == run) else {
            return;
        };
        let is_parent = |l: &Life<C>| l.run.parent.is_some_and(|(parent, _)| parent == run);
        if index == self.present {
            self.refuse("Switch to another run before you discard this one.");
        } else if self.lives.iter().any(is_parent) {
            self.refuse("Other runs are branches of this one.");
        } else {
            self.lives.remove(index);
            self.present -= usize::from(index < self.present);
        }
    }

    /// Something changed that a waiting machine may have waited for.
    fn wake(&mut self) {
        if let Status::Waiting { resumes, .. } = *self.status() {
            self.life().run.status = if resumes {
                self.keep_pace(self.pace.speed());
                Status::Running
            } else {
                Status::Paused(Cause::Asked)
            };
        }
    }

    /// Counts time from now on.
    fn keep_pace(&mut self, speed: Speed) {
        let (time, position) = (elapsed(self.machine()), self.machine().position());
        self.pace = Pace::new(speed, Instant::now(), time, position);
    }

    fn advance(&mut self, allowed: u64) {
        let Some(goal) = self.goal else { return };
        let from = self.machine().position();
        let mut limit = self.slice.min(allowed);
        if let Goal::Position(end) = goal {
            limit = limit.min(end.saturating_sub(from));
        }
        let began = Instant::now();
        let deadline = self.pace.deadline(began).map(ticks);
        let deadline = deadline.filter(|_| goal != Goal::Step);
        let life = &mut self.lives[self.present];
        let mut guard = Guard {
            lookout: self.lookout.as_mut(),
            mover: self.mover.as_mut(),
            now: None,
            made: None,
            samples: &mut life.samples,
            deadline,
            late: false,
            arrived: false,
        };
        let stop = life.execution.run_with(limit, &mut guard);
        let (late, arrived, made) = (guard.late, guard.arrived, guard.made);
        let took = began.elapsed();
        let steps = life.execution.position() - from;
        let output = life.execution.take_output();
        life.console.print(&output);
        self.generation += u64::from(steps > 0);
        if steps == limit && limit == self.slice {
            let ideal = SLICE.as_secs_f64() / took.as_secs_f64().max(1e-7);
            let next = steps as f64 * ideal.clamp(0.25, 4.);
            self.slice = (next as u64).clamp(1000, LONGEST_SLICE);
        }

        let status = match stop {
            Stop::Limit if goal != Goal::Position(from + steps) => Status::Running,
            Stop::Limit => Status::Paused(Cause::Asked),
            // The machine waits for the host now, not for a person.
            Stop::Met if late => Status::Running,
            // Goes on from a breakpoint that belongs to another process.
            Stop::Met if !arrived && self.is_foreign() => {
                self.look_out();
                Status::Running
            }
            Stop::Met => Status::Paused(self.cause(made)),
            Stop::Halted(code) => Status::Halted(code),
            Stop::Fault(trap) => Status::Fault {
                reason: trap.to_string(),
                missing: C::missing(&trap),
            },
            Stop::Waiting(wait) => Status::Waiting {
                wait,
                // A step ends where it cannot be completed.
                resumes: !matches!(goal, Goal::Position(_) | Goal::Step),
            },
        };
        if !matches!(
            status,
            Status::Running | Status::Waiting { resumes: true, .. }
        ) {
            self.goal = None;
        }
        if let Some(hart) = self.concerned(&status, goal) {
            self.ended_with = (self.ended_with.0 + 1, hart);
        }
        let running = status == Status::Running;
        self.life().run.status = status;
        self.show(!running);
    }

    /// The hart that a movement ended with, if it was about one.
    fn concerned(&self, status: &Status, goal: Goal) -> Option<u8> {
        let next = self.machine().hart();
        match status {
            Status::Paused(Cause::Watched(_, hart)) => Some(*hart),
            Status::Paused(Cause::Breakpoint) => Some(next),
            Status::Paused(Cause::Asked) => match goal {
                Goal::Target => Some(next),
                Goal::Step | Goal::Call => self.mover.as_ref().map(Mover::arrived_on),
                Goal::Forever | Goal::Position(_) => None,
            },
            Status::Waiting { wait, .. } => (*wait != Wait::Interrupt).then_some(next),
            Status::Halted(_) | Status::Fault { .. } => Some(next),
            Status::Running | Status::Paused(Cause::Idle(_) | Cause::Start) => None,
        }
    }

    /// Whether the lookout stopped at a place in a program that does not run
    /// here.
    fn is_foreign(&self) -> bool {
        let hit = self.lookout.as_ref().and_then(Lookout::hit);
        let targeted = self.goal == Some(Goal::Target) && self.is_at(&self.target);
        hit.is_some_and(|hit| hit.access.is_none()) && !targeted && !self.is_at(&self.stops)
    }

    fn is_at(&self, stops: &Stops) -> bool {
        let machine = OnHart::next(self.machine());
        stops.stops_at(machine.pc(), machine, &self.symbols)
    }

    /// What the lookout stopped for.
    fn cause(&self, made: Option<u8>) -> Cause {
        let hit = self.lookout.as_ref().and_then(Lookout::hit);
        match hit.and_then(|hit| hit.access) {
            Some(access) => Cause::Watched(access, made.unwrap_or(self.machine().hart())),
            None if self.is_at(&self.stops) => Cause::Breakpoint,
            None => match &self.mover {
                Some(mover) if mover.has_given_up() => Cause::Idle(mover.hart()),
                _ => Cause::Asked,
            },
        }
    }

    /// Publishes a frame, unless the last one is recent and `now` is false.
    fn show(&mut self, now: bool) {
        if !now && self.shown.elapsed() < FRAME {
            return;
        }
        let (since, from) = self.measured;
        let position = self.machine().position();
        let running = *self.status() == Status::Running;
        if !running {
            self.rate = 0.;
        } else if since.elapsed() >= Duration::from_millis(250) {
            self.rate = position.saturating_sub(from) as f64 / since.elapsed().as_secs_f64();
            self.measured = (Instant::now(), position);
        }
        if !running || self.handed_out.elapsed() >= RECORDING {
            self.hand_out();
        }
        let life = self.life();
        life.run.coming = life.execution.scheduled().count();
        life.run.dropped = (!life.dropped.is_empty()).then(|| life.dropped_ahead());
        let state = Arc::new(life.execution.snapshot());
        let life = &self.lives[self.present];
        let frame = Frame {
            run: life.run.id,
            runs: Arc::new(self.lives.iter().map(|l| l.run.clone()).collect()),
            status: life.run.status.clone(),
            ended_with: self.ended_with,
            state,
            generation: self.generation,
            console: life.console.clone(),
            speed: self.pace.speed(),
            rate: self.rate,
            stops: self.stops.clone(),
            refusal: self.refusal.clone(),
        };
        self.shown = Instant::now();
        *self.shared.frame.lock().expect("no panics inside") = Arc::new(frame);
        (self.shared.changed)();
    }
}

/// Ends a slice at a reason to stop, or when the machine's clock is ahead, and
/// notes where the machine is.
struct Guard<'a> {
    lookout: Option<&'a mut Lookout>,
    mover: Option<&'a mut Mover>,
    /// The position when asked last, and the hart that was about to go on.
    now: Option<(u64, u8)>,
    /// The hart that made the last step.
    made: Option<u8>,
    samples: &'a mut Samples,
    /// In ticks of the machine's clock, because it is compared at every step.
    deadline: Option<u64>,
    late: bool,
    /// Whether the mover reached its end.
    arrived: bool,
}

impl<C: Kind> Observer<C> for Guard<'_> {
    #[inline]
    fn stop(&mut self, machine: &C) -> bool {
        // Both have to hear about every step.
        self.arrived = self.mover.as_mut().is_some_and(|m| m.stop(machine));
        let now = (machine.position(), machine.hart());
        let last = self.now.replace(now);
        if let Some((_, hart)) = last.filter(|last| last.0 < now.0) {
            self.made = Some(hart);
        }
        let hit = self.lookout.as_mut().is_some_and(|l| l.stop(machine));
        if self.arrived || hit {
            return true;
        }
        self.late = self.deadline.is_some_and(|end| machine.time() > end);
        if !self.late {
            self.samples.see(now.0, machine.pc_of(now.1), now.1);
        }
        self.late
    }

    fn hart(&mut self, hart: u8, pc: u64) {
        self.now = self.now.map(|(position, _)| (position, hart));
        if let Some(mover) = &mut self.mover {
            Observer::<C>::hart(*mover, hart, pc);
        }
    }

    #[inline]
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        if let Some(mover) = &mut self.mover {
            Observer::<C>::fetch(*mover, pc, raw, len);
        }
    }

    #[inline]
    fn trap(&mut self, trap: Trap, to: u64) {
        if let Some(mover) = &mut self.mover {
            Observer::<C>::trap(*mover, trap, to);
        }
    }

    #[inline]
    fn access(&mut self, access: Access) {
        if let Some(lookout) = &mut self.lookout {
            Observer::<C>::access(*lookout, access);
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "there is one hart")]
#[path = "session_tests.rs"]
mod tests;
