//! A machine that runs in the background while somebody watches and drives it.
//!
//! One thread owns the machine. It takes [`Command`]s and publishes
//! [`Frame`]s; nothing else is shared, so the window never waits for it.

use super::{
    console::Console,
    guest::{Guest, Instant as State, Stimulus},
    pace::{Pace, Speed},
};
use rvbranch::{Access, AccessKind, Observer, Snapshot, Stop, Wait};
use std::{
    collections::BTreeSet,
    ops::Range,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    },
    time::{Duration, Instant},
};

/// Commands are looked at this often while the machine runs.
const SLICE: Duration = Duration::from_millis(2);
/// A running machine is shown this often.
const FRAME: Duration = Duration::from_millis(16);
const LONGEST_SLICE: u64 = 20_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Run,
    /// Runs until the program counter is at this address again.
    RunTo(u64),
    Pause,
    Step(u64),
    /// Back to the state at the start, stopped.
    Reset,
    Speed(Speed),
    Send(Stimulus),
    Edit(Edit),
    Stops(Stops),
}

/// A change to the present state.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Pc(u64),
    Register(u8, u64),
    Memory(u64, Vec<u8>),
}

/// Where a run stops by itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stops {
    pub breakpoints: BTreeSet<u64>,
    /// Stops after a store to any of these addresses.
    pub watched: Vec<Range<u64>>,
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
    Fault(String),
}

/// Why a machine is paused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause {
    /// Nothing has been executed yet.
    Start,
    /// Somebody asked for it.
    Asked,
    Breakpoint(u64),
    /// This store was made to a watched address.
    Watched(Access),
}

/// The present, as the window shows it.
#[derive(Clone)]
pub struct Frame {
    pub status: Status,
    pub state: Arc<dyn State>,
    pub console: Console,
    pub speed: Speed,
    /// Steps per second, as measured lately. Zero unless running.
    pub rate: f64,
    /// Why the last command had no effect.
    pub refusal: Option<String>,
}

struct Shared {
    frame: Mutex<Arc<Frame>>,
    /// Called after every new frame, from the machine's thread.
    changed: Box<dyn Fn() + Send + Sync>,
}

/// A machine and the thread it lives on. Dropping this ends both.
pub struct Session {
    commands: Sender<Command>,
    shared: Arc<Shared>,
}

impl Session {
    /// Takes over a machine as it is and leaves it stopped.
    pub fn start<C: Guest>(
        mut machine: C,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let origin = Snapshot::of(&mut machine);
        // A screen shows real time; everything else is better done sooner.
        let speed = if machine.screen().is_some() {
            Speed::Real(1.)
        } else {
            Speed::Unlimited
        };
        let frame = Frame {
            status: Status::Paused(Cause::Start),
            state: Arc::new(origin.clone()),
            console: Console::default(),
            speed,
            rate: 0.,
            refusal: None,
        };
        let shared = Arc::new(Shared {
            frame: Mutex::new(Arc::new(frame.clone())),
            changed: Box::new(changed),
        });
        let (commands, inbox) = channel();
        let now = Instant::now();
        let worker = Worker {
            pace: Pace::new(speed, now, machine.elapsed(), machine.position()),
            origin,
            machine,
            inbox,
            shared: shared.clone(),
            next: frame,
            stops: Stops::default(),
            goal: None,
            leaving: false,
            slice: 100_000,
            shown: now,
            measured: (now, 0),
        };
        std::thread::Builder::new()
            .name("machine".into())
            .spawn(move || worker.live())?;
        Ok(Self { commands, shared })
    }

    pub fn send(&self, command: Command) {
        // Fails only if the thread is gone, and then there is nobody to tell.
        self.commands.send(command).ok();
    }

    /// The latest picture of the present.
    pub fn frame(&self) -> Arc<Frame> {
        self.shared.frame.lock().expect("no panics inside").clone()
    }
}

/// What a running machine is running for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goal {
    Forever,
    Address(u64),
    Position(u64),
}

struct Worker<C: Guest> {
    origin: Snapshot<C>,
    machine: C,
    inbox: Receiver<Command>,
    shared: Arc<Shared>,
    /// The next frame, up to date except for the state.
    next: Frame,
    pace: Pace,
    stops: Stops,
    /// Present as long as somebody wants the machine to run, also while it
    /// waits for something.
    goal: Option<Goal>,
    /// The run has not left its starting point: a breakpoint there is where
    /// it stopped before.
    leaving: bool,
    /// Steps that take about [`SLICE`].
    slice: u64,
    shown: Instant,
    /// When and where the rate was measured last.
    measured: (Instant, u64),
}

impl<C: Guest> Worker<C> {
    /// Runs until the session is dropped.
    fn live(mut self) {
        loop {
            let running = self.goal.is_some() && self.next.status == Status::Running;
            let mut wait = None;
            if running {
                let (elapsed, position) = (self.machine.elapsed(), self.machine.position());
                match self.pace.allowance(Instant::now(), elapsed, position) {
                    Ok(steps) => self.advance(steps),
                    Err(ahead) => wait = Some(ahead),
                }
            }
            let still = self.goal.is_some() && self.next.status == Status::Running;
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
            self.obey(command);
            // Whatever else has arrived belongs to the same picture.
            while let Ok(command) = self.inbox.try_recv() {
                self.obey(command);
            }
            self.show(true);
        }
    }

    fn obey(&mut self, command: Command) {
        self.next.refusal = None;
        match command {
            Command::Run => self.go(Goal::Forever),
            Command::RunTo(addr) => self.go(Goal::Address(addr)),
            Command::Step(steps) => {
                let end = self.machine.position().saturating_add(steps);
                self.go(Goal::Position(end));
            }
            Command::Pause => {
                self.goal = None;
                match &mut self.next.status {
                    Status::Waiting { resumes, .. } => *resumes = false,
                    status @ Status::Running => *status = Status::Paused(Cause::Asked),
                    _ => {}
                }
            }
            Command::Reset => {
                self.machine = self.origin.fork();
                self.goal = None;
                self.next.console = Console::default();
                self.next.status = Status::Paused(Cause::Start);
            }
            Command::Speed(speed) => {
                self.next.speed = speed;
                self.keep_pace();
            }
            Command::Stops(stops) => self.stops = stops,
            Command::Send(stimulus) => match self.machine.input(stimulus) {
                Some(input) => {
                    self.machine.send(input);
                    self.wake();
                }
                None => self.refuse("This machine has nothing that could receive that."),
            },
            Command::Edit(edit) => {
                let done = match edit {
                    Edit::Pc(pc) => {
                        self.machine.set_pc(pc);
                        true
                    }
                    Edit::Register(index, value) => {
                        self.machine.set_register(index, value);
                        true
                    }
                    Edit::Memory(addr, bytes) => self.machine.write(addr, &bytes),
                };
                if !done {
                    return self.refuse("There is no RAM at that address.");
                }
                // What stopped the machine may no longer hold.
                match self.next.status {
                    Status::Waiting { .. } => self.wake(),
                    Status::Halted(_) | Status::Fault(_) => {
                        self.next.status = Status::Paused(Cause::Asked);
                    }
                    _ => {}
                }
            }
        }
    }

    fn refuse(&mut self, reason: &str) {
        self.next.refusal = Some(reason.into());
    }

    fn go(&mut self, goal: Goal) {
        if let Status::Halted(_) = self.next.status {
            return self.refuse("The program has ended. Reset the machine to run it again.");
        }
        self.goal = Some(goal);
        self.leaving = true;
        self.next.status = Status::Running;
        self.keep_pace();
        self.measured = (Instant::now(), self.machine.position());
        self.next.rate = 0.;
    }

    /// Something changed that a waiting machine may have waited for.
    fn wake(&mut self) {
        if let Status::Waiting { resumes, .. } = self.next.status {
            self.next.status = if resumes {
                self.keep_pace();
                Status::Running
            } else {
                Status::Paused(Cause::Asked)
            };
        }
    }

    /// Counts time from now on.
    fn keep_pace(&mut self) {
        let (elapsed, position) = (self.machine.elapsed(), self.machine.position());
        self.pace = Pace::new(self.next.speed, Instant::now(), elapsed, position);
    }

    fn advance(&mut self, allowed: u64) {
        let Some(goal) = self.goal else { return };
        let from = self.machine.position();
        let mut limit = self.slice.min(allowed);
        if let Goal::Position(end) = goal {
            limit = limit.min(end - from);
        }
        let target = match goal {
            Goal::Address(addr) => Some(addr),
            _ => None,
        };
        let began = Instant::now();
        let stop = if target.is_none()
            && self.stops.breakpoints.is_empty()
            && self.stops.watched.is_empty()
        {
            self.machine.run_with(limit, &mut ())
        } else {
            let mut guard = Guard {
                stops: &self.stops,
                target,
                leaving: self.leaving,
                watched: None,
                met: None,
            };
            let stop = self.machine.run_with(limit, &mut guard);
            if stop == Stop::Met {
                self.goal = None;
                self.next.status = Status::Paused(guard.met.unwrap_or(Cause::Asked));
            }
            stop
        };
        let took = began.elapsed();
        let steps = self.machine.position() - from;
        self.leaving &= steps == 0;
        if steps == limit && limit == self.slice {
            let ideal = SLICE.as_secs_f64() / took.as_secs_f64().max(1e-7);
            let next = steps as f64 * ideal.clamp(0.25, 4.);
            self.slice = (next as u64).clamp(1000, LONGEST_SLICE);
        }
        let output = self.machine.take_output();
        self.next.console.print(&output);

        match stop {
            Stop::Met => {}
            Stop::Limit => {
                if goal == Goal::Position(self.machine.position()) {
                    self.goal = None;
                    self.next.status = Status::Paused(Cause::Asked);
                }
            }
            Stop::Halted(code) => {
                self.goal = None;
                self.next.status = Status::Halted(code);
            }
            Stop::Fault(trap) => {
                self.goal = None;
                self.next.status = Status::Fault(trap.to_string());
            }
            Stop::Waiting(wait) => {
                // A step ends where it cannot be completed.
                if matches!(goal, Goal::Position(_)) {
                    self.goal = None;
                }
                let resumes = self.goal.is_some();
                self.next.status = Status::Waiting { wait, resumes };
            }
        }
        self.show(self.next.status != Status::Running);
    }

    /// Publishes a frame, unless the last one is recent and `now` is false.
    fn show(&mut self, now: bool) {
        if !now && self.shown.elapsed() < FRAME {
            return;
        }
        let (since, from) = self.measured;
        let position = self.machine.position();
        if self.next.status != Status::Running {
            self.next.rate = 0.;
        } else if since.elapsed() >= Duration::from_millis(250) {
            self.next.rate = position.saturating_sub(from) as f64 / since.elapsed().as_secs_f64();
            self.measured = (Instant::now(), position);
        }
        self.next.state = Arc::new(Snapshot::of(&mut self.machine));
        self.shown = Instant::now();
        let frame = Arc::new(self.next.clone());
        *self.shared.frame.lock().expect("no panics inside") = frame;
        (self.shared.changed)();
    }
}

/// Looks for the reasons to stop that a [`Stops`] lists.
struct Guard<'a> {
    stops: &'a Stops,
    target: Option<u64>,
    leaving: bool,
    watched: Option<Access>,
    met: Option<Cause>,
}

impl<C: Guest> Observer<C> for Guard<'_> {
    fn stop(&mut self, machine: &C) -> bool {
        let leaving = std::mem::take(&mut self.leaving);
        if let Some(access) = self.watched.take() {
            self.met = Some(Cause::Watched(access));
        } else if !leaving && self.stops.breakpoints.contains(&machine.pc()) {
            self.met = Some(Cause::Breakpoint(machine.pc()));
        } else if !leaving && self.target == Some(machine.pc()) {
            self.met = Some(Cause::Asked);
        }
        self.met.is_some()
    }

    fn access(&mut self, access: Access) {
        let end = access.addr.saturating_add(access.size.into());
        let touched = |range: &Range<u64>| access.addr < range.end && range.start < end;
        if access.kind == AccessKind::Store && self.stops.watched.iter().any(touched) {
            self.watched = Some(access);
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
