//! One machine with its past, and the position and hart somebody looks at.

use super::{
    memory,
    stops::{Detail, Hit, Lookout, Point, place_of},
    view::View,
};
use crate::run::Due;
use lemu::{
    Access, Computer, Edit, Event, Execution, Flow, Input, Machine, Observer, Progress, Recording,
    Step, Stop, Trap, Wait,
    history::{Nearby, Stepper},
    riscv::Exception,
};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

/// Steps between two looks at the outside world while a machine runs live.
const SLICE: u64 = 1_000_000;

/// Steps of the other harts after which one that makes none is given up. That is a
/// second of the machine's clock: a timer that it waits for may ring later, so whoever
/// is told has to be able to wait on.
const PATIENCE: u64 = 100_000_000;

#[derive(Clone)]
pub struct Timeline {
    run: Execution<Machine>,
    /// The machine at an earlier position than the last one, while that is
    /// looked at.
    past: Option<Box<Machine>>,
    /// Makes looking around here cheap.
    nearby: RefCell<Nearby<Machine>>,
    /// The hart that is looked at, which need not make the next step.
    hart: u8,
    /// Where a movement ended at a place, and the hart that stood there.
    reached: Option<(u64, u8)>,
    patience: u64,
}

/// How a machine that runs live is connected with the outside, between parts of
/// its run.
pub trait Live {
    /// Takes the output of the last part, and may send something.
    fn exchange(&mut self, run: &mut Execution<Machine>);
    /// Called before the machine goes on, and also if it is `waiting` for
    /// something from outside. False if that will not come.
    fn go_on(&mut self, run: &mut Execution<Machine>, waiting: bool) -> bool {
        let _ = run;
        !waiting
    }
    /// The most steps of the next part, and when it ends early because the
    /// machine has to wait for the real clock.
    fn part(&self) -> (u64, Option<Due>) {
        (SLICE, None)
    }
}

/// Only exchanges input and output.
struct Exchange<F>(F);

impl<F: FnMut(&mut Execution<Machine>)> Live for Exchange<F> {
    fn exchange(&mut self, run: &mut Execution<Machine>) {
        (self.0)(run);
    }
}

/// The steps of a turn that ends only when all harts go on again.
const HELD: u64 = u64::MAX;

/// Which harts go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    /// All in turn.
    All,
    /// Only the one that is looked at.
    Alone,
}

/// What a movement ends at besides points.
enum Goal {
    Nothing,
    /// The end of a step over or out.
    Step(Box<Stepper>),
    Leave(Leaving),
    Own(Own),
}

/// Ends once a hart has made some steps, however many others make in between.
struct Own {
    hart: u8,
    /// How many steps are left.
    left: u64,
    /// Whether to go on after them until the hart is about to make another.
    before_next: bool,
    /// The position after its last step, or where this began.
    since: Option<u64>,
    patience: u64,
    given_up: bool,
}

impl Own {
    /// `made` is the hart that made a step since the last question.
    fn arrived(&mut self, machine: &Machine, made: Option<u8>) -> bool {
        let position = machine.position();
        if made == Some(self.hart) {
            self.left = self.left.saturating_sub(1);
            self.since = Some(position);
        }
        let since = *self.since.get_or_insert(position);
        if self.left == 0 && (!self.before_next || machine.hart() == self.hart) {
            return true;
        }
        self.given_up = position - since >= self.patience;
        self.given_up
    }
}

/// Counts the steps of a hart, and stops after the one with the number `wanted`,
/// from 0 on.
struct Count {
    hart: u8,
    wanted: Option<u64>,
    first: Option<u64>,
    /// The position when asked last, and the hart that was about to go on.
    now: Option<(u64, u8)>,
    made: u64,
}

impl Count {
    fn new(hart: u8, wanted: Option<u64>) -> Self {
        Self {
            hart,
            wanted,
            first: None,
            now: None,
            made: 0,
        }
    }
}

impl Observer<Machine> for Count {
    fn stop(&mut self, machine: &Machine) -> bool {
        let position = machine.position();
        self.first.get_or_insert(position);
        let last = self.now.replace((position, machine.hart()));
        let made = last.is_some_and(|last| last.0 < position && last.1 == self.hart);
        self.made += u64::from(made);
        made && self.wanted == Some(self.made - 1)
    }
}

/// Ends once an instruction has led out of a range of addresses. The handler of
/// an interrupt that comes in between is no such instruction, wherever it is.
struct Leaving {
    hart: u8,
    range: Range<u64>,
    /// Where the machine was when asked last, and its position.
    here: Option<(Context, u64)>,
    interrupt: bool,
    /// What an interrupt handler will return to.
    away: Option<Context>,
}

/// The place in a program and the thread that is there: other threads have
/// another stack or address space.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Context {
    pc: u64,
    stack: u64,
    space: Option<u64>,
    privilege: u8,
}

impl Context {
    fn of(machine: View) -> Self {
        Self {
            pc: machine.pc(),
            stack: machine.register(machine.isa().stack_pointer),
            space: machine.address_space(),
            privilege: machine.privilege(),
        }
    }

    /// Whether both are of one thread that has not called or returned in
    /// between.
    fn is_with(&self, other: &Self) -> bool {
        Self {
            pc: other.pc,
            ..*self
        } == *other
    }
}

/// Finds the last trap that a thread was in when it had this stack.
struct Trapped {
    thread: Context,
    /// Where the machine was when asked last, and its position.
    here: Option<(Context, u64)>,
    /// The position before the trap, and whether that was an interrupt of the
    /// instruction where the thread is.
    found: Option<(u64, bool)>,
}

impl Observer<Machine> for Trapped {
    fn stop(&mut self, machine: &Machine) -> bool {
        self.here = Some((Context::of(View::next(machine)), machine.position()));
        false
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        if let Some((context, position)) = self.here
            && context.is_with(&self.thread)
        {
            let interrupted = trap.interrupt && context == self.thread;
            self.found = Some((position, interrupted));
        }
    }
}

impl Leaving {
    fn new(hart: u8, range: Range<u64>) -> Self {
        Self {
            hart,
            range,
            here: None,
            interrupt: false,
            away: None,
        }
    }

    /// `made` is the hart that made a step since the last question.
    fn arrived(&mut self, machine: &Machine, made: Option<u8>) -> bool {
        if self.here.is_some() && made != Some(self.hart) {
            return false;
        }
        let position = machine.position();
        let context = Context::of(View::new(machine, self.hart));
        let last = self.here.replace((context, position));
        let interrupt = std::mem::take(&mut self.interrupt);
        // Two parts of a run ask twice where they meet.
        let Some((last, _)) = last.filter(|last| last.1 != position) else {
            return false;
        };
        if let Some(away) = self.away {
            // Then the interrupted instruction is still to come.
            if away == context {
                self.away = None;
            }
            return false;
        }
        if interrupt {
            self.away = Some(last);
            return false;
        }
        !self.range.contains(&context.pc)
    }
}

/// Listens to a run for points, for its goal, and for the time.
struct Listener<'a> {
    lookout: Lookout<'a>,
    goal: Goal,
    arrived: bool,
    /// The position when asked last, and the hart that was about to go on.
    now: Option<(u64, u8)>,
    /// The hart that made the last step.
    made: Option<u8>,
    /// Whether one hart goes on alone and it is another one's turn.
    turn_is_over: bool,
    due: Option<Due>,
    /// Whether there is a goal or a time, so that runs with only points ask
    /// once before each step.
    more: bool,
}

impl Listener<'_> {
    fn arrived_or_due(&mut self, machine: &Machine) -> bool {
        let position = machine.position();
        let last = self.now.replace((position, machine.hart()));
        let made = last.filter(|last| last.0 < position).map(|last| last.1);
        self.made = made.or(self.made);
        self.arrived |= match &mut self.goal {
            Goal::Nothing => false,
            Goal::Step(stepper) => stepper.stop(machine),
            Goal::Leave(leaving) => leaving.arrived(machine, made),
            Goal::Own(own) => own.arrived(machine, made),
        };
        self.turn_is_over = self
            .lookout
            .alone
            .is_some_and(|hart| hart != machine.hart());
        self.arrived || self.turn_is_over || self.due.is_some_and(|due| due.has_passed(machine))
    }

    fn set_due(&mut self, due: Option<Due>) {
        self.due = due;
        let bound = self.lookout.alone.is_some() || !matches!(self.goal, Goal::Nothing);
        self.more = due.is_some() || bound;
    }
}

impl Observer<Machine> for Listener<'_> {
    #[inline]
    fn stop(&mut self, machine: &Machine) -> bool {
        let more = self.more && self.arrived_or_due(machine);
        self.lookout.stop(machine) || more
    }
    fn hart(&mut self, hart: u8, pc: u64) {
        if let Goal::Step(stepper) = &mut self.goal {
            Observer::<Machine>::hart(&mut **stepper, hart, pc);
        }
    }
    #[inline]
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        if let Goal::Step(stepper) = &mut self.goal {
            Observer::<Machine>::fetch(&mut **stepper, pc, raw, len);
        }
    }
    #[inline]
    fn register(&mut self, index: u8, value: u64) {
        Observer::<Machine>::register(&mut self.lookout, index, value);
    }
    #[inline]
    fn access(&mut self, access: Access) {
        Observer::<Machine>::access(&mut self.lookout, access);
    }
    #[inline]
    fn control(&mut self, index: u16, value: u64) {
        Observer::<Machine>::control(&mut self.lookout, index, value);
    }
    #[inline]
    fn trap(&mut self, trap: Trap, to: u64) {
        match &mut self.goal {
            Goal::Nothing | Goal::Own(_) => {}
            Goal::Step(stepper) => Observer::<Machine>::trap(&mut **stepper, trap, to),
            Goal::Leave(leaving) => {
                if self.now.is_some_and(|now| now.1 == leaving.hart) {
                    leaving.interrupt = trap.interrupt;
                }
            }
        }
    }
}

/// Why a movement ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Reason {
    Hit(Hit),
    /// It got where it was meant to: as many steps as were asked for, or over
    /// or out of a call.
    Limit,
    /// The machine cannot go on by itself.
    Stopped(Stop<Exception>),
    /// The hart that was to make a step has made none for so many steps of the
    /// machine.
    Idle {
        hart: u8,
        steps: u64,
    },
    /// The hart that was to go on alone cannot: it sleeps, or this is the past and
    /// another one had the turn.
    Held {
        hart: u8,
    },
    /// Going back reached the first position.
    Start,
    /// Somebody asked for a pause. The machine is where it had got to by then, which in
    /// the past is as far as it is known that there was nothing to stop at.
    Interrupted,
}

/// Lets the harts take turns again at the end of a run, if one had gone on alone.
pub fn release(run: &mut Execution<Machine>) {
    let events = run.recording().events().iter().rev();
    let mut turns = events.filter_map(|(_, event)| match event {
        Event::Input(Input::Turn { hart, steps }) => Some((*hart, *steps)),
        Event::Input(Input::Turns(_)) => Some((0, 0)),
        _ => None,
    });
    if let Some((hart, HELD)) = turns.next() {
        // One that sleeps has lost its turn already.
        let _ = run.send(Input::Turn { hart, steps: 1 });
    }
}

/// Lets a long search be given up when `interrupted` becomes true.
fn cancellable<T>(interrupted: &AtomicBool, search: impl FnOnce(Arc<Progress>) -> T) -> T {
    let progress = Arc::new(Progress::default());
    // A short search may be over before the watcher looks.
    if interrupted.load(Relaxed) {
        progress.cancel();
    }
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !done.load(Relaxed) {
                if interrupted.load(Relaxed) {
                    progress.cancel();
                }
                std::thread::park_timeout(Duration::from_millis(20));
            }
        });
        let result = search(progress.clone());
        done.store(true, Relaxed);
        watcher.thread().unpark();
        result
    })
}

impl Timeline {
    pub fn new(run: Execution<Machine>) -> Self {
        Self {
            hart: run.machine().hart(),
            run,
            past: None,
            nearby: RefCell::default(),
            reached: None,
            patience: PATIENCE,
        }
    }

    /// The machine at the position that is looked at.
    pub fn machine(&self) -> &Machine {
        self.past.as_deref().unwrap_or_else(|| self.run.machine())
    }

    pub fn position(&self) -> u64 {
        self.machine().position()
    }

    /// The hart that is looked at. A movement that ends at what a hart did, or is
    /// about to do, goes over to that one.
    pub fn hart(&self) -> u8 {
        self.hart
    }

    /// Looks at another hart. Panics if there is none with this number.
    pub fn look_at(&mut self, hart: u8) {
        assert!(hart < self.machine().harts(), "there is no hart {hart}");
        self.hart = hart;
    }

    /// The last position that has been executed.
    pub fn end(&self) -> u64 {
        self.run.position()
    }

    pub fn is_past(&self) -> bool {
        self.past.is_some()
    }

    pub fn recording(&self) -> &Recording<Machine> {
        self.run.recording()
    }

    pub fn execution(&self) -> &Execution<Machine> {
        &self.run
    }

    /// Forgets output that nobody has taken yet.
    pub fn discard_output(&mut self) {
        self.run.take_output();
    }

    /// The machine as it was at a position. `None` if that has not been executed.
    pub fn at(&self, position: u64) -> Option<Machine> {
        self.nearby.borrow_mut().at(self.recording(), position)
    }

    /// Looks at another position in the past or at the end.
    pub fn go_to(&mut self, position: u64) -> Result<(), String> {
        if position == self.end() {
            self.past = None;
            return Ok(());
        }
        let machine = self.at(position).ok_or_else(|| {
            let recording = self.recording();
            let (start, end) = (recording.start(), recording.end());
            format!("position {position} has not been executed; there are {start} to {end}")
        })?;
        self.past = Some(machine.into());
        Ok(())
    }

    fn edits(&self) -> Vec<u64> {
        let events = self.recording().events().iter();
        events
            .filter(|(_, event)| matches!(event, Event::Edit(_)))
            .map(|(position, _)| *position)
            .collect()
    }

    /// Runs forward to the first point, but at most `limit` steps: first through
    /// what has been executed before, then on from the end. `live` is called
    /// between slices of the latter, to exchange input and output.
    pub fn forward(
        &mut self,
        limit: u64,
        points: &[Point],
        interrupted: &AtomicBool,
        live: impl FnMut(&mut Execution<Machine>),
    ) -> Reason {
        self.follow(limit, points, Goal::Nothing, interrupted, Exchange(live))
    }

    /// The same, but also ends where a stepper does. It is made when the hart that
    /// is looked at is about to make a step, and so follows the thread there.
    pub fn step(
        &mut self,
        stepper: impl FnOnce(&Machine) -> Stepper,
        points: &[Point],
        interrupted: &AtomicBool,
        mut live: impl FnMut(&mut Execution<Machine>),
    ) -> Reason {
        if self.machine().hart() != self.hart {
            let goal = self.own(0, true);
            let reason = self.follow(u64::MAX, points, goal, interrupted, Exchange(&mut live));
            if reason != Reason::Limit {
                return reason;
            }
        }
        let goal = Goal::Step(Box::new(stepper(self.machine())));
        self.follow(u64::MAX, points, goal, interrupted, Exchange(live))
    }

    /// Runs forward until the hart that is looked at has made some steps, while the
    /// others take their turns.
    pub fn steps(
        &mut self,
        count: u64,
        interrupted: &AtomicBool,
        live: impl FnMut(&mut Execution<Machine>),
    ) -> Reason {
        if self.machine().harts() == 1 {
            return self.forward(count, &[], interrupted, live);
        }
        let goal = self.own(count, false);
        self.follow(u64::MAX, &[], goal, interrupted, Exchange(live))
    }

    /// The same one by one, for few steps, with the position of each that was made.
    pub fn each_step(
        &mut self,
        count: u64,
        interrupted: &AtomicBool,
        mut live: impl FnMut(&mut Execution<Machine>),
    ) -> (Reason, Vec<u64>) {
        let mut made = vec![];
        for _ in 0..count {
            let reason = self.steps(1, interrupted, &mut live);
            if reason != Reason::Limit {
                return (reason, made);
            }
            made.push(self.position() - 1);
        }
        (Reason::Limit, made)
    }

    fn own(&self, left: u64, before_next: bool) -> Goal {
        Goal::Own(Own {
            hart: self.hart,
            left,
            before_next,
            since: None,
            patience: self.patience,
            given_up: false,
        })
    }

    /// Runs forward to the first point, connected with the outside by `live`.
    /// With a `range`, it executes one instruction and goes on while the next
    /// is in there. Handlers of interrupts do not count for that, but points in
    /// them do. The range is that of the hart that is looked at.
    ///
    /// A hart that goes on `Alone` keeps the turn, which is an input at the end of the
    /// recording. In the past, where it has happened otherwise, it goes on only as
    /// long as its turn. Where it arrives at a point with the last step of its turn,
    /// that is no matter, so the order of the harts stays as it was.
    pub fn go_on(
        &mut self,
        who: Who,
        range: Option<Range<u64>>,
        points: &[Point],
        interrupted: &AtomicBool,
        live: impl Live,
    ) -> Reason {
        let leaving = |range| Goal::Leave(Leaving::new(self.hart, range));
        let goal = range.map_or(Goal::Nothing, leaving);
        self.follow_as(who, u64::MAX, points, goal, interrupted, live)
    }

    fn follow(
        &mut self,
        limit: u64,
        points: &[Point],
        goal: Goal,
        interrupted: &AtomicBool,
        live: impl Live,
    ) -> Reason {
        self.follow_as(Who::All, limit, points, goal, interrupted, live)
    }

    /// Gives the hart that goes on alone the turn that is over. Otherwise tells why
    /// it has to stop.
    fn keep_turn(&mut self, start: u64, points: &[Point]) -> Result<(), Reason> {
        let hart = self.hart;
        if self.position() > start
            && let Some(hit) = place_of(points, View::new(self.machine(), hart))
        {
            return Err(Reason::Hit(hit));
        }
        if !self.is_past() {
            let _ = self.run.send(Input::Turn { hart, steps: HELD });
        }
        if self.machine().hart() == hart {
            Ok(())
        } else {
            Err(Reason::Held { hart })
        }
    }

    fn follow_as(
        &mut self,
        who: Who,
        limit: u64,
        points: &[Point],
        goal: Goal,
        interrupted: &AtomicBool,
        mut live: impl Live,
    ) -> Reason {
        let start = self.position();
        let reached = self.reached.filter(|reached| reached.0 == start);
        let passed = 1 << self.hart | reached.map_or(0, |reached| 1 << reached.1);
        let mut listener = Listener {
            lookout: Lookout::first(points, start, passed, self.edits()),
            goal,
            arrived: false,
            now: None,
            made: None,
            turn_is_over: false,
            due: None,
            more: false,
        };
        listener.lookout.alone = (who == Who::Alone).then_some(self.hart);
        let mut reason = loop {
            let reason = self.follow_with(&mut listener, limit, points, interrupted, &mut live);
            if reason != Reason::Limit || listener.arrived || !listener.turn_is_over {
                break reason;
            }
            listener.turn_is_over = false;
            if let Err(reason) = self.keep_turn(start, points) {
                break reason;
            }
        };
        match (&listener.goal, &reason) {
            // The thread may have come to another hart.
            (Goal::Step(_), Reason::Limit) => self.hart = listener.made.unwrap_or(self.hart),
            (Goal::Own(own), Reason::Limit) if own.given_up => {
                let (hart, steps) = (own.hart, own.patience);
                reason = Reason::Idle { hart, steps };
            }
            (_, Reason::Stopped(Stop::Halted(_) | Stop::Fault(_)))
            | (_, Reason::Stopped(Stop::Waiting(Wait::Answer { .. }))) => {
                self.hart = self.machine().hart();
            }
            _ => self.look_at_cause(&reason),
        }
        reason
    }

    /// Goes over to the hart that caused a hit, if that is why a movement ended.
    fn look_at_cause(&mut self, reason: &Reason) {
        if let Reason::Hit(hit) = reason {
            self.hart = hit.hart;
            let is_place = matches!(hit.detail, Detail::Reached | Detail::Unasked(_));
            self.reached = is_place.then_some((hit.step, hit.hart));
        }
    }

    fn follow_with(
        &mut self,
        listener: &mut Listener,
        limit: u64,
        points: &[Point],
        interrupted: &AtomicBool,
        live: &mut impl Live,
    ) -> Reason {
        let start = self.position();
        let target = start.saturating_add(limit);
        listener.set_due(None);
        if self.is_past() {
            let to = target.min(self.end());
            let machine = cancellable(interrupted, |progress| {
                let recording = self.recording().with_progress(progress);
                let mut nearby = self.nearby.borrow_mut();
                nearby.replay_until_cancelled(&recording, start, to, listener)
            });
            let Some(machine) = machine else {
                return Reason::Interrupted;
            };
            self.past = (machine.position() < self.end()).then(|| machine.into());
            if let Some(hit) = listener.lookout.hit.take() {
                return Reason::Hit(hit);
            }
            if listener.arrived || listener.turn_is_over || self.position() == target {
                return Reason::Limit;
            }
            if self.position() < to {
                return Reason::Interrupted;
            }
        }
        // Also if this began in the past: the turn that does not end is at the end.
        if listener.lookout.alone.is_none() {
            release(&mut self.run);
        }
        loop {
            let (part, due) = live.part();
            let steps = part.min(target - self.end());
            listener.set_due(due);
            let plain = points.is_empty()
                && listener.lookout.alone.is_none()
                && matches!(listener.goal, Goal::Nothing);
            let stop = match due {
                None if plain => self.run.run(steps),
                Some(due) if plain => self.run.run_until(steps, |machine| due.has_passed(machine)),
                _ => self.run.run_with(steps, listener),
            };
            live.exchange(&mut self.run);
            if let Some(hit) = listener.lookout.hit.take() {
                return Reason::Hit(hit);
            }
            if listener.arrived || listener.turn_is_over {
                return Reason::Limit;
            }
            let waiting = match stop {
                Stop::Limit if self.end() == target => return Reason::Limit,
                Stop::Limit | Stop::Met => false,
                Stop::Waiting(_) => true,
                stop => return Reason::Stopped(stop),
            };
            if !live.go_on(&mut self.run, waiting) {
                return Reason::Stopped(stop);
            }
            if interrupted.load(Relaxed) {
                return Reason::Interrupted;
            }
        }
    }

    /// Goes back to the last point before the present position, but at most
    /// `limit` steps. It ends before the step in question, so that going back
    /// again finds the one before.
    pub fn back(&mut self, limit: u64, points: &[Point], interrupted: &AtomicBool) -> Reason {
        self.back_as(Who::All, limit, points, interrupted)
    }

    /// The same, but if only the hart that is looked at goes back, a point counts only
    /// for that one. The others go back with it, since the time is that of all.
    pub fn back_as(
        &mut self,
        who: Who,
        limit: u64,
        points: &[Point],
        interrupted: &AtomicBool,
    ) -> Reason {
        let here = self.position();
        let first = self.recording().start();
        let target = here.saturating_sub(limit).max(first);
        let found = if points.is_empty() {
            Ok(None)
        } else {
            self.search_back(who, target..here, points, interrupted)
        };
        let hit = match found {
            Ok(hit) => hit,
            Err(searched) => {
                self.end_search(searched, here);
                return Reason::Interrupted;
            }
        };
        let to = hit.as_ref().map_or(target, |hit| hit.step);
        self.go_to(to).expect("the position is in the recording");
        let reason = match hit {
            Some(hit) => Reason::Hit(hit),
            None if limit > here - first => Reason::Start,
            None => Reason::Limit,
        };
        self.look_at_cause(&reason);
        reason
    }

    /// Goes to where a search back from `here` was given up that had found nothing from
    /// `searched` on. That is one step after it: whether a condition began to hold there
    /// shows only in the step before, and going back from there would not ask again.
    fn end_search(&mut self, searched: u64, here: u64) {
        self.go_to(here.min(searched + 1))
            .expect("the position is in the recording");
    }

    /// Goes back before the last steps of the hart that is looked at, and of
    /// others in between.
    pub fn steps_back(&mut self, count: u64, interrupted: &AtomicBool) -> Reason {
        if self.machine().harts() == 1 || count == 0 {
            return self.back(count, &[], interrupted);
        }
        match self.own_step(count, interrupted) {
            Err(()) => Reason::Interrupted,
            Ok(found) => {
                let to = found.unwrap_or(self.recording().start());
                self.go_to(to).expect("the position is in the recording");
                found.map_or(Reason::Start, |_| Reason::Limit)
            }
        }
    }

    /// The position of a step that the hart that is looked at made before this
    /// position: of the last one, the one before, and so on for a `count` of 1, 2.
    /// `None` if it has not made so many. An error means that this was interrupted.
    pub fn own_step(&self, count: u64, interrupted: &AtomicBool) -> Result<Option<u64>, ()> {
        let (start, here) = (self.recording().start(), self.position());
        if self.machine().harts() == 1 {
            let step = here.checked_sub(count);
            return Ok(step.filter(|step| *step >= start));
        }
        let left = Cell::new(count);
        // Where a stretch begins, and the number of the step in it.
        let found = |counted: Count| {
            let index = counted.made.checked_sub(left.get());
            left.set(left.get().saturating_sub(counted.made));
            counted.first.zip(index)
        };
        let count = || Count::new(self.hart, None);
        let Some((first, index)) = self
            .backwards(start..here, interrupted, count, found)
            .map_err(drop)?
        else {
            return Ok(None);
        };
        cancellable(interrupted, |progress| {
            let recording = self.recording().with_progress(progress);
            let mut nearby = self.nearby.borrow_mut();
            let mut count = Count::new(self.hart, Some(index));
            let after = nearby
                .replay(&recording, first, here, &mut count)
                .ok_or(())?;
            Ok(Some(after.position() - 1))
        })
    }

    /// The last hit in a range. An error means that the search was interrupted, and
    /// says from where on there is none.
    fn search_back(
        &self,
        who: Who,
        range: Range<u64>,
        points: &[Point],
        interrupted: &AtomicBool,
    ) -> Result<Option<Hit>, u64> {
        let (edits, before) = (self.edits(), range.end);
        let lookout = || {
            let mut lookout = Lookout::last(points, before, edits.clone());
            lookout.alone = (who == Who::Alone).then_some(self.hart);
            lookout
        };
        self.backwards(range, interrupted, lookout, |lookout| lookout.hit)
    }

    /// What is `found` in the latest stretch of a range that has it, by an
    /// observer that listens to the whole stretch. An error means that this was
    /// interrupted. It holds the position where the last stretch begins that was
    /// searched to its end, or the end of the range: from there on nothing was found.
    fn backwards<O: Observer<Machine>, T>(
        &self,
        range: Range<u64>,
        interrupted: &AtomicBool,
        observer: impl Fn() -> O,
        found: impl Fn(O) -> Option<T>,
    ) -> Result<Option<T>, u64> {
        cancellable(interrupted, |progress| {
            let recording = self.recording().with_progress(progress);
            let mut nearby = self.nearby.borrow_mut();
            // What is looked for may be close, so there should be places to
            // start from close by, besides the snapshots.
            nearby.at(&recording, range.end).ok_or(range.end)?;
            let snapshots = recording.snapshots().map(|snapshot| snapshot.position());
            let mut starts: Vec<_> = snapshots
                .chain(nearby.positions())
                .filter(|position| range.contains(position) && *position > range.start)
                // An observer is asked at the end of a stretch before anything
                // arrives there, and would not see that it did.
                .filter(|position| {
                    let events = recording.events();
                    events
                        .binary_search_by_key(position, |event| event.0)
                        .is_err()
                })
                .collect();
            starts.sort_unstable();
            starts.dedup();
            starts.insert(0, range.start);
            let mut end = range.end;
            for &start in starts.iter().rev() {
                let mut observer = observer();
                if start < end {
                    nearby
                        .replay(&recording, start, end, &mut observer)
                        .ok_or(end)?;
                }
                if let Some(found) = found(observer) {
                    return Ok(Some(found));
                }
                end = start;
            }
            Ok(None)
        })
    }

    /// Goes back by one instruction of the hart that is looked at, or to a point
    /// before that. As a step
    /// forward does with [`go_on`](Self::go_on), it goes past the handlers of
    /// interrupts, of which several may follow each other, but not past points in
    /// them.
    pub fn step_back(&mut self, who: Who, points: &[Point], interrupted: &AtomicBool) -> Reason {
        let hart = self.hart;
        loop {
            let here = self.position();
            let step = match self.own_step(1, interrupted) {
                Ok(Some(step)) => step,
                Ok(None) => return self.back_as(who, u64::MAX, points, interrupted),
                Err(()) => return Reason::Interrupted,
            };
            let last = self.at(step).expect("it has been executed");
            let Some(before) = self.before_interrupt(&last, interrupted) else {
                if points.is_empty() {
                    self.past = Some(last.into());
                    return Reason::Limit;
                }
                return self.back_as(who, here - step, points, interrupted);
            };
            match self.back_as(who, here - before, points, interrupted) {
                Reason::Limit => {}
                // The program was at this place all the time.
                Reason::Hit(hit) if hit.step == before && hit.hart == hart => {}
                reason => return reason,
            }
        }
    }

    /// If the step from `last`, the position before this one, returned from the
    /// handler of an interrupt: the position before that interrupt, where the
    /// program was at the same place. Other threads may have run in between, but
    /// not for long. `None` also if this was interrupted.
    fn before_interrupt(&self, last: &Machine, interrupted: &AtomicBool) -> Option<u64> {
        /// Finding nothing takes as long as executing these, and that happens
        /// where a new process begins.
        const MOST: u64 = 1 << 24;
        let returns = |raw| last.flow(raw) == Flow::TrapReturn;
        let mut raw = [0; 4];
        // Most steps are told by this, without a copy that executes them.
        if !memory::read_code(View::next(last), View::next(last).pc(), &mut raw)
            || !returns(u32::from_le_bytes(raw))
        {
            return None;
        }
        let (raw, _) = Step::take(&mut last.clone()).ok()?.inst?;
        if !returns(raw) {
            return None;
        }
        let trapped = || Trapped {
            thread: Context::of(View::new(self.machine(), self.hart)),
            here: None,
            found: None,
        };
        let here = self.position();
        let first = here.saturating_sub(MOST).max(self.recording().start());
        let trap = self.backwards(first..here, interrupted, trapped, |trapped| trapped.found);
        let (position, interrupted) = trap.ok()??;
        interrupted.then_some(position)
    }

    /// Asks the recording something that may take long.
    pub fn ask<T>(
        &self,
        interrupted: &AtomicBool,
        question: impl FnOnce(&Recording<Machine>) -> Option<T>,
    ) -> Option<T> {
        cancellable(interrupted, |progress| {
            question(&self.recording().with_progress(progress))
        })
    }

    /// An independent timeline from the position that is looked at. It repeats
    /// the inputs that follow here, until it gets others.
    pub fn fork(&self) -> Self {
        let run = self.run.fork_at(self.position());
        Self {
            hart: self.hart,
            reached: self.reached,
            ..Self::new(run.expect("the position is in the recording"))
        }
    }

    /// Changes the machine here. In the past that begins another future, and
    /// the timeline as it was is returned.
    pub fn edit(&mut self, edit: Edit) -> Result<Option<Self>, String> {
        self.change(|run| run.edit(edit))
    }

    /// Sends something here, which in the past begins another future as well.
    /// That future does not get what had been sent to the old one later on:
    /// whoever sends something now decides what comes.
    pub fn send(&mut self, inputs: Vec<Input>) -> Result<Option<Self>, String> {
        self.change_all(vec![], inputs)
    }

    /// Changes the machine and sends something, both here.
    pub fn change_all(
        &mut self,
        edits: Vec<Edit>,
        inputs: Vec<Input>,
    ) -> Result<Option<Self>, String> {
        self.change(|run| {
            for edit in edits {
                run.edit(edit)?;
            }
            if !inputs.is_empty() {
                run.forget_schedule();
            }
            for input in inputs {
                if !run.send(input) {
                    return Err(refused(&input, run.machine().harts()));
                }
            }
            Ok(())
        })
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut Execution<Machine>) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        if !self.is_past() {
            // On a copy, so that a change that fails halfway changes nothing.
            let mut run = self.run.clone();
            change(&mut run)?;
            self.run = run;
            return Ok(None);
        }
        let mut fork = self.fork();
        change(&mut fork.run)?;
        let mut old = std::mem::replace(self, fork);
        old.past = None;
        Ok(Some(old))
    }
}

/// Explains why a machine did not take an input.
fn refused(input: &Input, harts: u8) -> String {
    match input {
        Input::Answer(_) | Input::BusError => "nothing in this machine asks for numbers".into(),
        Input::Serial(_) => "this machine has no serial line".into(),
        Input::Key { .. } => "this machine has no keyboard".into(),
        Input::Interrupt { hart, .. } if *hart >= harts => format!("there is no hart {hart}"),
        Input::Interrupt { cause, .. } => {
            format!("interrupt {cause} does not exist; there are 3, 7 and 11")
        }
        Input::Turn { .. } | Input::Turns(_) if harts == 1 => {
            "this machine has only one hart".into()
        }
        Input::Turn { hart, .. } => format!("there is no hart {hart}"),
        Input::Turns(_) => "a turn has at least one step".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::describe,
        super::expr,
        super::stops::{Condition, Kind},
        *,
    };
    use lemu::{
        Accesses, Config, Program, Step, Symbols, Watch,
        riscv::{Turns, Xlen},
    };

    const BASE: u64 = 0x8000_0000;

    /// Counts in a0 for ever, stores the count, and every fourth time also a
    /// half of it.
    fn counting() -> Timeline {
        counting_on(1, Turns::default())
    }

    /// The same on several harts, which store to the same places.
    fn counting_on(harts: u8, turns: Turns) -> Timeline {
        let image = [
            0x8000_15b7_u32, // lui a1, 0x80001
            0x0015_0513,     // loop: addi a0, a0, 1
            0x00a5_a023,     // sw a0, 0(a1)
            0x0035_7613,     // andi a2, a0, 3
            0xfe06_1ae3,     // bnez a2, loop
            0x00a5_9223,     // sh a0, 4(a1)
            0xfedf_f06f,     // j loop
        ];
        let image: Vec<u8> = image.iter().flat_map(|word| word.to_le_bytes()).collect();
        let program = Program::load("counting", &image).unwrap();
        let machine = program
            .machine_with(Config {
                harts,
                turns,
                ..Config::default()
            })
            .unwrap();
        Timeline::new(Execution::new(machine))
    }

    fn quiet() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn point(id: u32, kind: Kind) -> Point {
        Point {
            id,
            text: String::new(),
            kind,
        }
    }

    /// Where each kind of point stops in a run, found by looking at every
    /// position: the step, where running forward stops for it, and the hart that
    /// caused it.
    fn expected(timeline: &Timeline, point: &Point) -> Vec<(u64, u64, u8)> {
        let recording = timeline.recording();
        let edits = timeline.edits();
        let all: Vec<Machine> = (recording.start()..=recording.end())
            .map(|position| recording.at(position).unwrap())
            .collect();
        let mut found = vec![];
        for (at, machine) in all.iter().enumerate() {
            let position = machine.position();
            let before = at.checked_sub(1).map(|before| &all[before]);
            let hit = match &point.kind {
                Kind::Code {
                    addr, condition, ..
                } => {
                    let holds = |c: &Arc<dyn Condition>| c.holds(View::next(machine)).unwrap();
                    machine.pc_of(machine.hart()) == *addr && condition.as_ref().is_none_or(holds)
                }
                Kind::When { hart, condition } => {
                    let holds =
                        |machine: &Machine| condition.eval(View::new(machine, *hart)).unwrap() != 0;
                    holds(machine) && before.is_some_and(|before| !holds(before))
                }
                Kind::Change { hart, value } => {
                    let differs = |before: &Machine| {
                        value.eval(View::new(before, *hart))
                            != value.eval(View::new(machine, *hart))
                    };
                    if let Some(before) = before.filter(|before| differs(before))
                        && !edits.contains(&position)
                    {
                        found.push((position - 1, position, before.hart()));
                    }
                    false
                }
                Kind::Access(watch) => {
                    let concerns = |access: &Access| {
                        access.addr < watch.addr + watch.size
                            && watch.addr < access.addr + u64::from(access.size)
                    };
                    let step = Step::take(&mut machine.clone()).unwrap();
                    if step.accesses.iter().any(concerns) && at + 1 < all.len() {
                        found.push((position, position + 1, machine.hart()));
                    }
                    false
                }
            };
            if hit {
                let hart = match &point.kind {
                    Kind::When { .. } => before.expect("it began to hold").hart(),
                    _ => machine.hart(),
                };
                found.push((position, position, hart));
            }
        }
        found
    }

    /// Goes from a position to the closest hits, whichever hart is looked at.
    fn check(timeline: &Timeline, point: &Point, hits: &[(u64, u64, u8)], from: u64) {
        for hart in 0..timeline.machine().harts() {
            check_from(timeline, point, hits, (from, hart));
        }
    }

    fn check_from(
        timeline: &Timeline,
        point: &Point,
        hits: &[(u64, u64, u8)],
        (from, hart): (u64, u8),
    ) {
        let what = format!("{point:?} from {from}, looking at hart {hart}");
        let points = std::slice::from_ref(point);
        let mut looking = timeline.clone();
        looking.reached = None;
        looking.go_to(from).unwrap();
        looking.look_at(hart);
        let length = timeline.end() - from;
        let reason = looking.forward(length, points, &quiet(), |_| {});
        // Another hart than this one that stands at a place has not been seen.
        let unseen = |hit: &(u64, u64, u8)| {
            matches!(point.kind, Kind::Code { .. }) && hit.1 == from && hit.2 != hart
        };
        match hits.iter().find(|hit| hit.1 > from || unseen(hit)) {
            Some(&(step, stop, by)) => {
                assert!(
                    matches!(&reason, Reason::Hit(hit) if (hit.step, hit.hart) == (step, by)),
                    "{what}: {reason:?}, not {step} by {by}"
                );
                assert_eq!((looking.position(), looking.hart()), (stop, by), "{what}");
            }
            None => {
                assert_eq!(reason, Reason::Limit, "{what}");
                assert_eq!(looking.hart(), hart, "{what}");
            }
        }

        looking.go_to(from).unwrap();
        looking.look_at(hart);
        let reason = looking.back(u64::MAX, points, &quiet());
        match hits.iter().rfind(|hit| hit.0 < from) {
            Some(&(step, _, by)) => {
                assert!(
                    matches!(&reason, Reason::Hit(hit) if (hit.step, hit.hart) == (step, by)),
                    "back, {what}: {reason:?}, not {step} by {by}"
                );
                assert_eq!(
                    (looking.position(), looking.hart()),
                    (step, by),
                    "back, {what}"
                );
            }
            None => {
                assert_eq!(reason, Reason::Start, "back, {what}");
                assert_eq!(looking.hart(), hart, "back, {what}");
            }
        }
    }

    fn points(timeline: &Timeline, hart: u8) -> Vec<Point> {
        let symbols = Symbols::default();
        let names = expr::Names::new(View::next(timeline.machine()), &symbols);
        let parse = |text| expr::parse(text, &names).unwrap();
        let access = |addr, size| {
            Kind::Access(Watch {
                addr,
                size,
                accesses: Accesses::Writes,
            })
        };
        let kinds = [
            Kind::Code {
                addr: BASE + 4,
                condition: None,
                owner: None,
            },
            Kind::Code {
                addr: BASE + 8,
                condition: Some(Arc::new(parse("a0 % 5 == 2"))),
                owner: None,
            },
            Kind::When {
                hart,
                condition: parse("a0 & 4 != 0"),
            },
            Kind::Change {
                hart,
                value: parse("u16[0x80001004]"),
            },
            Kind::Change {
                hart,
                value: parse("a2 == 0"),
            },
            access(0x8000_1005, 1),
            access(0x8000_1002, 4),
        ];
        kinds
            .into_iter()
            .zip(1..)
            .map(|(kind, id)| point(id, kind))
            .collect()
    }

    #[test]
    fn both_directions_stop_where_looking_at_every_position_says() {
        let mut timeline = counting();
        timeline.forward(60, &[], &quiet(), |_| {});
        // Without a change from outside, only what the steps did is looked at.
        for point in points(&timeline, 0) {
            let hits = expected(&timeline, &point);
            for from in 0..=60 {
                check(&timeline, &point, &hits, from);
            }
        }
        // Between two steps, somebody changes what the points look at.
        timeline
            .edit(Edit::Register {
                hart: 0,
                index: 10,
                value: 1000,
            })
            .unwrap();
        let bytes = vec![9, 9];
        let addr = 0x8000_1004;
        timeline.edit(Edit::Memory { addr, bytes }).unwrap();
        timeline.forward(60, &[], &quiet(), |_| {});
        for point in points(&timeline, 0) {
            let hits = expected(&timeline, &point);
            assert!(!hits.is_empty(), "{point:?}");
            for from in 0..=120 {
                check(&timeline, &point, &hits, from);
            }
        }
    }

    /// Searches back from twice as far as the change, where a stretch begins.
    #[test]
    fn a_change_where_a_stretch_begins_counts_when_looking_back() {
        const HALF: u64 = 5000;
        let mut timeline = counting();
        timeline.forward(HALF, &[], &quiet(), |_| {});
        let left = timeline.machine().pc_of(0);
        timeline
            .edit(Edit::Register {
                hart: 0,
                index: 10,
                value: 1_000_000,
            })
            .unwrap();
        timeline
            .edit(Edit::Pc {
                hart: 0,
                value: BASE + 4,
            })
            .unwrap();
        assert_ne!(left, BASE + 4);
        timeline.forward(HALF, &[], &quiet(), |_| {});
        let symbols = Symbols::default();
        let names = expr::Names::new(View::next(timeline.machine()), &symbols);
        let parse = |text| expr::parse(text, &names).unwrap();
        // It begins to hold by the edit.
        let begins = point(
            1,
            Kind::When {
                hart: 0,
                condition: parse("a0 >= 1000000"),
            },
        );
        // The program was about to be there when the edit led it away.
        let place = Kind::Code {
            addr: left,
            condition: Some(Arc::new(parse("a0 < 1000000"))),
            owner: None,
        };
        for point in [begins, point(2, place)] {
            let hits = expected(&timeline, &point);
            check(&timeline, &point, &hits, 2 * HALF);
        }
    }

    /// A program that turns the translation of its loads on and off.
    fn switching() -> Timeline {
        let code = [
            0x3004_1073_u32, // csrw mstatus, s0
            0x0015_0513,     // addi a0, a0, 1
            0x3000_1073,     // csrw mstatus, zero
            0x0015_0513,     // addi a0, a0, 1
            0xff1f_f06f,     // j the first
        ];
        let image: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
        let program = Program::load("switching", &image).unwrap();
        let config = Config {
            xlen: Xlen::Rv64,
            supervisor: true,
            pmp: 16,
            ..Config::default()
        };
        let mut machine = program.machine_with(config).unwrap();
        // The addresses from 0x80200000 on are those from 0x80400000 on.
        let (root, table) = (BASE + 0x1_0000, BASE + 0x1_1000);
        let pointer = table >> 2 | 1;
        let page = (BASE + 0x40_0000) >> 2 | 0xc7;
        assert!(machine.write(root + 2 * 8, &pointer.to_le_bytes()));
        assert!(machine.write(table + 8, &page.to_le_bytes()));
        assert!(machine.write(BASE + 0x20_0000, &[1]));
        assert!(machine.write(BASE + 0x40_0000, &[2]));
        for (csr, value) in [
            (0x3b0, u64::MAX),
            (0x3a0, 0x1f),
            (0x180, 8 << 60 | root >> 12),
        ] {
            assert!(machine.set_control_of(0, csr, value));
        }
        machine.set_register_of(0, 8, 1 << 17 | 1 << 11);
        Timeline::new(Execution::new(machine))
    }

    #[test]
    fn values_are_followed_through_address_spaces() {
        let mut timeline = switching();
        timeline.forward(40, &[], &quiet(), |_| {});
        let symbols = Symbols::default();
        let names = expr::Names::new(View::next(timeline.machine()), &symbols);
        let value = expr::parse("u8[0x80200000]", &names).unwrap();
        let mapped = expr::parse("u8[0x80200000] == 2", &names).unwrap();
        drop(names);
        for kind in [
            Kind::When {
                hart: 0,
                condition: mapped,
            },
            Kind::Change {
                hart: 0,
                value: value.clone(),
            },
        ] {
            let point = point(1, kind);
            let hits = expected(&timeline, &point);
            assert!(hits.len() >= 7, "{point:?}: {hits:?}");
            for from in 0..=40 {
                check(&timeline, &point, &hits, from);
            }
        }
        // What was meant when asked is one place, which never changes.
        let place = point(
            1,
            Kind::Change {
                hart: 0,
                value: value.placed(View::next(timeline.machine())),
            },
        );
        assert!(expected(&timeline, &place).is_empty());
        check(&timeline, &place, &[], 0);
    }

    #[test]
    fn a_long_past_is_searched_in_pieces() {
        let mut timeline = counting();
        timeline.forward(5_000_000, &[], &quiet(), |_| {});
        let snapshots = timeline.recording().snapshots().count();
        assert!(snapshots > 1, "the test needs several stretches");
        let symbols = Symbols::default();
        let names = expr::Names::new(View::next(timeline.machine()), &symbols);
        // It begins to hold once, long ago.
        let rare = expr::parse("a0 >= 1000", &names).unwrap();
        drop(names);
        for kind in [
            Kind::When {
                hart: 0,
                condition: rare.clone(),
            },
            Kind::Change {
                hart: 0,
                value: rare,
            },
        ] {
            let points = [point(1, kind)];
            timeline.go_to(timeline.end()).unwrap();
            let reason = timeline.back(u64::MAX, &points, &quiet());
            assert!(matches!(reason, Reason::Hit(_)), "{reason:?}");
            let step = timeline.position();
            timeline.go_to(0).unwrap();
            let reason = timeline.forward(u64::MAX, &points, &quiet(), |_| {});
            assert!(
                matches!(&reason, Reason::Hit(hit) if hit.step == step),
                "{reason:?}, not {step}"
            );
        }
    }

    #[test]
    fn a_change_in_the_past_leaves_the_old_future_alone() {
        let mut timeline = counting();
        timeline.forward(100, &[], &quiet(), |_| {});
        let count = timeline.machine().register_of(0, 10);
        timeline.go_to(50).unwrap();
        let old = timeline
            .edit(Edit::Register {
                hart: 0,
                index: 10,
                value: 7000,
            })
            .unwrap()
            .unwrap();
        assert_eq!((timeline.position(), timeline.end()), (50, 50));
        timeline.forward(50, &[], &quiet(), |_| {});
        assert!(timeline.machine().register_of(0, 10) > 7000);
        assert_eq!(old.position(), 100);
        assert_eq!(old.machine().register_of(0, 10), count);
        // At the end there is no other future to keep.
        assert!(
            timeline
                .edit(Edit::Register {
                    hart: 0,
                    index: 10,
                    value: 1
                })
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_interrupted_run_through_the_past_ends_where_it_got_to() {
        const END: u64 = 3_000_000;
        let mut timeline = counting();
        timeline.forward(END, &[], &quiet(), |_| {});
        let symbols = Symbols::default();
        let names = expr::Names::new(View::next(timeline.machine()), &symbols);
        // They begin to hold once, close to the end that is reached last.
        let late = timeline.at(END - 1000).unwrap().register_of(0, 10);
        let late = expr::parse(&format!("a0 == {late}"), &names).unwrap();
        let early = expr::parse("a0 == 100", &names).unwrap();
        drop(names);
        let when = |condition| [point(1, Kind::When { hart: 0, condition })];
        for (forward, start, points) in [(true, 0, when(late)), (false, END, when(early))] {
            let go = |timeline: &mut Timeline, interrupted: &AtomicBool| {
                if forward {
                    timeline.forward(u64::MAX, &points, interrupted, |_| {})
                } else {
                    timeline.back(u64::MAX, &points, interrupted)
                }
            };
            timeline.go_to(start).unwrap();
            let hit = go(&mut timeline, &quiet());
            assert!(matches!(hit, Reason::Hit(_)), "{hit:?}");
            let last = timeline.position();
            let mut on_the_way = 0;
            for pause in (0..).step_by(10).map(Duration::from_millis) {
                timeline.go_to(start).unwrap();
                let now = AtomicBool::new(false);
                let reason = std::thread::scope(|scope| {
                    scope.spawn(|| {
                        std::thread::sleep(pause);
                        now.store(true, Relaxed);
                    });
                    go(&mut timeline, &now)
                });
                if reason != Reason::Interrupted {
                    assert_eq!(reason, hit);
                    break;
                }
                let there = timeline.position();
                let within = start.min(last)..=start.max(last);
                assert!(within.contains(&there), "{there}, not in {within:?}");
                if there == start {
                    continue;
                }
                on_the_way += 1;
                // Nothing was passed.
                assert_eq!(go(&mut timeline, &quiet()), hit);
                assert_eq!(timeline.position(), last);
                if on_the_way == 2 {
                    break;
                }
            }
            assert!(on_the_way > 0, "forward: {forward}");
        }
    }

    #[test]
    fn an_interrupted_search_back_knows_only_of_whole_stretches() {
        /// Notes where a stretch begins.
        struct Begins<'a>(&'a Cell<Option<u64>>);
        impl Observer<Machine> for Begins<'_> {
            fn stop(&mut self, machine: &Machine) -> bool {
                self.0.set(self.0.get().or(Some(machine.position())));
                false
            }
        }
        const END: u64 = 3_000_000;
        let mut timeline = counting();
        timeline.forward(END, &[], &quiet(), |_| {});
        for whole in 0..3 {
            let (interrupted, begun, searched) = (quiet(), Cell::new(0), Cell::new(END));
            let begins = Cell::new(None);
            let observer = || {
                searched.set(begins.take().unwrap_or(END));
                if begun.replace(begun.get() + 1) == whole {
                    interrupted.store(true, Relaxed);
                    // Until the search has been told.
                    std::thread::sleep(Duration::from_millis(200));
                }
                Begins(&begins)
            };
            let found = timeline.backwards(0..END, &interrupted, observer, |_| None::<()>);
            assert_eq!(found, Err(searched.get()), "after {whole}");
            assert_eq!(searched.get() == END, whole == 0);
        }
    }

    #[test]
    fn what_begins_to_hold_where_a_search_back_was_given_up_is_still_found() {
        let mut timeline = counting();
        timeline.forward(1000, &[], &quiet(), |_| {});
        let symbols = Symbols::default();
        let names = expr::Names::new(View::next(timeline.machine()), &symbols);
        let when = |at| Kind::When {
            hart: 0,
            condition: expr::parse(&format!("step == {at}"), &names).unwrap(),
        };
        for (at, points) in [1, 500, 999, 1000].map(|at| (at, [point(1, when(at))])) {
            // Nothing was found from there on, and before it nothing was searched.
            timeline.end_search(at, 1000);
            let reason = timeline.back(u64::MAX, &points, &quiet());
            // At the end, where it began, the machine was before.
            let found = matches!(&reason, Reason::Hit(hit) if hit.step == at);
            assert_eq!(found, at < 1000, "{reason:?} at {at}");
        }
    }

    #[test]
    fn a_run_that_was_interrupted_says_so() {
        let mut timeline = counting();
        timeline.forward(1000, &[], &quiet(), |_| {});
        let never = point(
            1,
            Kind::Code {
                addr: 4,
                condition: None,
                owner: None,
            },
        );
        let now = AtomicBool::new(true);
        let reason = timeline.forward(u64::MAX, std::slice::from_ref(&never), &now, |_| {});
        assert_eq!(reason, Reason::Interrupted);
        let refused = timeline.send(vec![Input::Key {
            code: 1,
            down: true,
        }]);
        assert_eq!(refused.err().unwrap(), "this machine has no keyboard");
    }

    /// Only runs.
    struct Alone;

    impl Live for Alone {
        fn exchange(&mut self, _: &mut Execution<Machine>) {}
    }

    /// Counts in a0 for ever, and in a1 the interrupts that it handles.
    fn interruptible() -> Timeline {
        let image = [
            0x0000_0297_u32, // auipc t0, 0
            0x01c2_8293,     // addi t0, t0, 28
            0x3052_9073,     // csrw mtvec, t0
            0x3044_5073,     // csrwi mie, 8
            0x3004_5073,     // csrwi mstatus, 8
            0x0015_0513,     // loop: addi a0, a0, 1
            0xffdf_f06f,     // j loop
            0x0015_8593,     // handler: addi a1, a1, 1
            0x3020_0073,     // mret
        ];
        let image: Vec<u8> = image.iter().flat_map(|word| word.to_le_bytes()).collect();
        let program = Program::load("interruptible", &image).unwrap();
        let machine = program.machine_with(Config::default()).unwrap();
        let mut timeline = Timeline::new(Execution::new(machine));
        timeline.forward(5, &[], &quiet(), |_| {});
        assert_eq!(timeline.machine().pc_of(0), LOOP);
        timeline
    }

    const LOOP: u64 = BASE + 0x14;
    const HANDLER: u64 = BASE + 0x1c;

    #[test]
    fn a_step_goes_past_the_handler_of_an_interrupt() {
        let mut timeline = interruptible();
        timeline
            .send(vec![Input::Interrupt { hart: 0, cause: 3 }])
            .unwrap();
        // While it runs live, and again in the past.
        for _ in 0..2 {
            timeline.go_to(5).unwrap();
            let step = |timeline: &mut Timeline, range| {
                let reason = timeline.go_on(Who::All, Some(range), &[], &quiet(), Alone);
                assert_eq!(reason, Reason::Limit);
                let machine = timeline.machine();
                let registers = [10, 11].map(|register| machine.register_of(0, register));
                (machine.position(), machine.pc_of(0), registers)
            };
            // The interrupt, its handler and `mret` come before the instruction.
            assert_eq!(step(&mut timeline, 0..0), (9, LOOP + 4, [1, 1]));
            assert_eq!(step(&mut timeline, 0..0), (10, LOOP, [1, 1]));
            timeline.go_to(5).unwrap();
            assert_eq!(step(&mut timeline, LOOP..LOOP + 4), (9, LOOP + 4, [1, 1]));
        }
    }

    #[test]
    fn a_step_back_repeats_few_steps_after_the_first() {
        const STEPS: u64 = 3_000_000;
        let mut timeline = interruptible();
        timeline.forward(STEPS, &[], &quiet(), |_| {});
        // Its handler is among the steps that are gone back over.
        timeline
            .send(vec![Input::Interrupt { hart: 0, cause: 3 }])
            .unwrap();
        timeline.forward(500, &[], &quiet(), |_| {});
        let replayed = |timeline: &Timeline| timeline.recording().replayed();
        let step = |timeline: &mut Timeline| {
            assert_eq!(timeline.step_back(Who::All, &[], &quiet()), Reason::Limit);
            assert!((LOOP..LOOP + 8).contains(&timeline.machine().pc_of(0)));
        };
        step(&mut timeline);
        let first = replayed(&timeline);
        assert!(first > 0);
        (0..1000).for_each(|_| step(&mut timeline));
        // Each alone would repeat almost all of them.
        let each = (replayed(&timeline) - first) / 1000;
        assert!(each < 1000, "{each} steps for each");
    }

    /// Two threads that count in a0 for ever, each on its own stack. The handler
    /// of an interrupt goes on with the other one.
    fn switching_threads() -> Timeline {
        let image = [
            0x0000_0297_u32, // auipc t0, 0
            0x0342_8293,     // addi t0, t0, 52
            0x3052_9073,     // csrw mtvec, t0
            0x0000_0317,     // auipc t1, 0
            0x0203_0313,     // addi t1, t1, 32
            0x3403_1073,     // csrw mscratch, t1
            0x8000_2137,     // lui sp, 0x80002
            0x8000_33b7,     // lui t2, 0x80003
            0x3044_5073,     // csrwi mie, 8
            0x3004_5073,     // csrwi mstatus, 8
            0x0000_0013,     // nop
            0x0015_0513,     // both threads: addi a0, a0, 1
            0xffdf_f06f,     // j both
            0x3410_2e73,     // handler: csrr t3, mepc
            0x340e_1e73,     // csrrw t3, mscratch, t3
            0x341e_1073,     // csrw mepc, t3
            0x0001_0e93,     // mv t4, sp
            0x0003_8113,     // mv sp, t2
            0x000e_8393,     // mv t2, t4
            0x3020_0073,     // mret
        ];
        let image: Vec<u8> = image.iter().flat_map(|word| word.to_le_bytes()).collect();
        let program = Program::load("switching", &image).unwrap();
        let machine = program.machine_with(Config::default()).unwrap();
        Timeline::new(Execution::new(machine))
    }

    #[test]
    fn the_return_from_an_interrupt_to_a_thread_is_gone_back_over_with_few_steps() {
        let mut timeline = switching_threads();
        timeline.forward(6_000_000, &[], &quiet(), |_| {});
        let stack = |timeline: &Timeline| timeline.machine().register_of(0, 2);
        let (first, before) = (stack(&timeline), timeline.position());
        // The other thread runs for longer than what is indexed at once.
        timeline
            .send(vec![Input::Interrupt { hart: 0, cause: 3 }])
            .unwrap();
        timeline.forward(1_500_000, &[], &quiet(), |_| {});
        assert_ne!(stack(&timeline), first);
        timeline
            .send(vec![Input::Interrupt { hart: 0, cause: 3 }])
            .unwrap();
        // The interrupt and its handler, and nothing of the thread yet.
        timeline.forward(8, &[], &quiet(), |_| {});
        assert_eq!(stack(&timeline), first);

        let replayed = timeline.recording().replayed();
        assert_eq!(timeline.step_back(Who::All, &[], &quiet()), Reason::Limit);
        // Twice through what the other thread did, and from the last snapshot
        // to it, but not through the whole past.
        let replayed = timeline.recording().replayed() - replayed;
        assert!(replayed < 7_000_000, "{replayed} steps");
        // In the thread that was interrupted, not in the other one.
        assert_eq!(timeline.position(), before - 1);
    }

    #[test]
    fn a_point_close_by_is_found_with_few_steps() {
        let mut timeline = interruptible();
        timeline.forward(3_000_000, &[], &quiet(), |_| {});
        let loops = Kind::Code {
            addr: LOOP,
            condition: None,
            owner: None,
        };
        let points = [point(1, loops)];
        timeline.back(u64::MAX, &points, &quiet());
        let first = timeline.recording().replayed();
        for _ in 0..1000 {
            let before = timeline.position();
            let reason = timeline.back(u64::MAX, &points, &quiet());
            assert!(matches!(reason, Reason::Hit(_)), "{reason:?}");
            assert_eq!(timeline.position(), before - 2);
        }
        let each = (timeline.recording().replayed() - first) / 1000;
        assert!(each < 2000, "{each} steps for each");
    }

    #[test]
    fn a_step_stops_at_a_breakpoint_in_a_handler() {
        let mut timeline = interruptible();
        timeline
            .send(vec![Input::Interrupt { hart: 0, cause: 3 }])
            .unwrap();
        let handler = Kind::Code {
            addr: HANDLER,
            condition: None,
            owner: None,
        };
        let points = [point(1, handler)];
        let reason = timeline.go_on(Who::All, Some(0..0), &points, &quiet(), Alone);
        assert!(matches!(reason, Reason::Hit(_)), "{reason:?}");
        assert_eq!(timeline.machine().pc_of(0), HANDLER);
    }

    fn short_turns() -> [Turns; 3] {
        let turns = |mean, seed| Turns { mean, seed };
        [turns(1, None), turns(2, Some(1)), turns(9, Some(2))]
    }

    #[test]
    fn points_of_a_hart_stop_among_the_steps_of_others() {
        for turns in short_turns() {
            let mut timeline = counting_on(3, turns);
            timeline.forward(60, &[], &quiet(), |_| {});
            let value = 1000;
            let (hart, index) = (1, 10);
            timeline
                .edit(Edit::Register { hart, index, value })
                .unwrap();
            timeline
                .send(vec![Input::Turn { hart: 2, steps: 5 }])
                .unwrap();
            timeline.forward(60, &[], &quiet(), |_| {});
            for point in points(&timeline, 1) {
                let hits = expected(&timeline, &point);
                assert!(!hits.is_empty(), "{point:?}");
                for from in 0..=120 {
                    check(&timeline, &point, &hits, from);
                }
            }
        }
    }

    #[test]
    fn going_on_leaves_the_place_that_was_reached_whichever_hart_is_looked_at() {
        let mut timeline = counting_on(
            2,
            Turns {
                mean: 3,
                seed: None,
            },
        );
        let place = Kind::Code {
            addr: BASE + 4,
            condition: None,
            owner: None,
        };
        let points = [point(1, place)];
        let mut last = None;
        for _ in 0..20 {
            let reason = timeline.forward(1000, &points, &quiet(), |_| {});
            assert!(matches!(reason, Reason::Hit(_)), "{reason:?}");
            assert!(Some(timeline.position()) > last);
            last = Some(timeline.position());
            timeline.look_at(1 - timeline.hart());
        }
    }

    #[test]
    fn steps_of_a_hart_are_counted_among_those_of_others() {
        for turns in short_turns() {
            let mut timeline = counting_on(3, turns);
            timeline.forward(200, &[], &quiet(), |_| {});
            timeline
                .send(vec![Input::Turn { hart: 1, steps: 3 }])
                .unwrap();
            timeline.forward(200, &[], &quiet(), |_| {});
            let made: Vec<u8> = (0..400)
                .map(|position| timeline.at(position).unwrap().hart())
                .collect();
            for (from, hart) in (150..250).flat_map(|from| (0..3).map(move |hart| (from, hart))) {
                let own = |position: &usize| made[*position] == hart;
                for count in [1, 2, 7] {
                    let what = format!("{count} of hart {hart} from {from}");
                    let mut looking = timeline.clone();
                    looking.go_to(from as u64).unwrap();
                    looking.look_at(hart);
                    let reason = looking.steps(count as u64, &quiet(), |_| {});
                    let last = (from..400).filter(own).nth(count - 1).unwrap();
                    assert_eq!(reason, Reason::Limit, "{what}");
                    let there = (looking.position(), looking.hart());
                    assert_eq!(there, (last as u64 + 1, hart), "{what}");

                    looking.go_to(from as u64).unwrap();
                    let reason = looking.steps_back(count as u64, &quiet());
                    let first = (0..from).rev().filter(own).nth(count - 1).unwrap();
                    assert_eq!(reason, Reason::Limit, "back, {what}");
                    let there = (looking.position(), looking.hart());
                    assert_eq!(there, (first as u64, hart), "back, {what}");

                    for who in [Who::All, Who::Alone] {
                        looking.go_to(from as u64).unwrap();
                        looking.look_at(hart);
                        for _ in 0..count {
                            let reason = looking.step_back(who, &[], &quiet());
                            assert_eq!(reason, Reason::Limit, "back, {what}");
                        }
                        let there = (looking.position(), looking.hart());
                        assert_eq!(there, (first as u64, hart), "back, {what}");
                    }
                }
            }
            timeline.go_to(30).unwrap();
            assert_eq!(timeline.steps_back(31, &quiet()), Reason::Start);
            assert_eq!(timeline.position(), 0);
        }
    }

    #[test]
    fn a_hart_that_sleeps_does_not_keep_a_step_waiting_for_ever() {
        // Hart 1 waits for an interrupt that nobody enables; the others count.
        let mut timeline = counting_on(2, Turns::default());
        let bytes = 0x1050_0073_u32.to_le_bytes().into(); // wfi
        timeline
            .edit(Edit::Memory {
                addr: BASE + 0x100,
                bytes,
            })
            .unwrap();
        timeline
            .edit(Edit::Pc {
                hart: 1,
                value: BASE + 0x100,
            })
            .unwrap();
        timeline.look_at(1);
        timeline.patience = 2000;
        assert_eq!(timeline.steps(1, &quiet(), |_| {}), Reason::Limit);
        let from = timeline.position();
        let idle = Reason::Idle {
            hart: 1,
            steps: 2000,
        };
        assert_eq!(timeline.steps(1, &quiet(), |_| {}), idle);
        assert_eq!((timeline.position(), timeline.hart()), (from + 2000, 1));
        assert_eq!(
            describe::why_idle(timeline.machine(), 1),
            "is asleep and waits for an interrupt"
        );
        // The same in what has been recorded, and for a step over a call.
        timeline.go_to(from).unwrap();
        assert_eq!(timeline.steps(1, &quiet(), |_| {}), idle);
        let symbols = Arc::default();
        let over = |machine: &Machine| Stepper::over(machine, &symbols);
        assert_eq!(timeline.step(over, &[], &quiet(), |_| {}), idle);
        assert_eq!(timeline.hart(), 1);
        // Its only step was the one that put it to sleep.
        assert_eq!(timeline.steps_back(1, &quiet()), Reason::Limit);
        assert_eq!(timeline.position(), from - 1);
        assert_eq!(timeline.steps_back(1, &quiet()), Reason::Start);
    }

    #[test]
    fn a_hart_that_an_input_wakes_stops_at_the_place_where_it_slept() {
        for woken in [0, 1] {
            let mut timeline = counting_on(
                2,
                Turns {
                    mean: 3,
                    seed: None,
                },
            );
            // wfi, and then the place.
            let bytes = [0x73, 0, 0x50, 0x10, 0x13, 0, 0, 0].into();
            let addr = BASE + 0x100;
            timeline.edit(Edit::Memory { addr, bytes }).unwrap();
            for hart in [0, 1] {
                let index = 0x304; // mie
                timeline
                    .edit(Edit::Control {
                        hart,
                        index,
                        value: 8,
                    })
                    .unwrap();
                timeline.edit(Edit::Pc { hart, value: addr }).unwrap();
            }
            let place = Kind::Code {
                addr: addr + 4,
                condition: None,
                owner: None,
            };
            let points = [point(1, place)];
            // The one that sleeps last is told about, since nobody else goes on.
            let reason = timeline.forward(100, &points, &quiet(), |_| {});
            let Reason::Hit(hit) = reason else {
                panic!("{reason:?}")
            };
            assert_eq!((hit.step, hit.hart), (2, 1));
            let waiting = Reason::Stopped(Stop::Waiting(Wait::Interrupt));
            assert_eq!(timeline.forward(100, &points, &quiet(), |_| {}), waiting);
            // Who sleeps did not cause anything.
            timeline.look_at(1 - woken);
            assert_eq!(timeline.forward(100, &points, &quiet(), |_| {}), waiting);
            assert_eq!(timeline.hart(), 1 - woken);

            timeline.reached = None;
            timeline
                .send(vec![Input::Interrupt {
                    hart: woken,
                    cause: 3,
                }])
                .unwrap();
            let reason = timeline.forward(1, &points, &quiet(), |_| {});
            assert!(
                matches!(&reason, Reason::Hit(hit) if (hit.step, hit.hart) == (2, woken)),
                "{woken}: {reason:?}"
            );
            assert_eq!((timeline.position(), timeline.hart()), (2, woken));
            // If the other one is stepped, this one's way into a fault is not its.
            if woken == 0 {
                let symbols = Arc::default();
                let over = |machine: &Machine| Stepper::over(machine, &symbols);
                let mut asleep = Timeline::new(timeline.run.fork_at(2).unwrap());
                let interrupt = Input::Interrupt { hart: 0, cause: 3 };
                asleep.send(vec![interrupt]).unwrap();
                asleep.look_at(1);
                let reason = asleep.step(over, &[], &quiet(), |_| {});
                assert!(
                    matches!(reason, Reason::Stopped(Stop::Fault(_))),
                    "{reason:?}"
                );
            }
        }
    }

    /// The program counter and registers of all harts but one.
    fn others(timeline: &Timeline, hart: u8) -> Vec<Vec<u64>> {
        let machine = timeline.machine();
        let others = (0..machine.harts()).filter(|other| *other != hart);
        others
            .map(|hart| {
                let registers = (0..32).map(|index| machine.register_of(hart, index));
                registers.chain([machine.pc_of(hart)]).collect()
            })
            .collect()
    }

    #[test]
    fn a_hart_that_was_not_resumed_never_steps() {
        for turns in short_turns() {
            let mut timeline = counting_on(3, turns);
            timeline.forward(100, &[], &quiet(), |_| {});
            let place = |machine: &Machine, hart| {
                // Where it will be after some more steps of its own.
                let mut alone = machine.clone();
                for _ in 0..7 {
                    assert!(alone.send(Input::Turn { hart, steps: 1 }));
                    alone.run(1);
                }
                alone.pc_of(hart)
            };
            for (from, hart) in (50..=100).flat_map(|from| (0..3).map(move |hart| (from, hart))) {
                let mut looking = timeline.clone();
                looking.go_to(from).unwrap();
                let past = looking.is_past();
                let front = looking.machine().hart() == hart;
                looking.look_at(hart);
                let (before, events) = (others(&looking, hart), looking.recording().events().len());

                // One step.
                let mut step = looking.clone();
                let reason = step.go_on(Who::Alone, Some(0..0), &[], &quiet(), Alone);
                assert_eq!(others(&step, hart), before);
                assert_eq!(step.hart(), hart);
                let made = u64::from(!past || front);
                assert_eq!(step.position(), from + made);
                let expected = if made == 1 {
                    Reason::Limit
                } else {
                    Reason::Held { hart }
                };
                assert_eq!(reason, expected);
                // Nobody has another turn if this one makes the next step anyway.
                let kept = step.recording().events().len() == events;
                assert_eq!(kept, past || front);

                // To a place some steps away.
                let addr = place(looking.machine(), hart);
                let points = [point(
                    1,
                    Kind::Code {
                        addr,
                        condition: None,
                        owner: None,
                    },
                )];
                let reason = looking.go_on(Who::Alone, None, &points, &quiet(), Alone);
                assert_eq!(others(&looking, hart), before);
                match reason {
                    Reason::Hit(hit) => {
                        assert_eq!((hit.hart, looking.machine().pc_of(hart)), (hart, addr));
                    }
                    // Its turn in the past was shorter.
                    reason => assert!(past && reason == Reason::Held { hart }, "{reason:?}"),
                }
                // In the past nobody gets another turn, but past the end of it.
                if looking.position() < 100 {
                    assert_eq!(
                        (looking.end(), looking.recording().events().len()),
                        (100, 0)
                    );
                }
            }
        }
    }

    #[test]
    fn a_hart_that_went_on_alone_gives_the_turn_back() {
        let turns = Turns {
            mean: 5,
            seed: None,
        };
        let mut timeline = counting_on(2, turns);
        timeline.forward(12, &[], &quiet(), |_| {});
        timeline.look_at(0);
        let store = Kind::Access(Watch {
            addr: 0x8000_1004,
            size: 2,
            accesses: Accesses::Writes,
        });
        // For much longer than a turn, and once more.
        let points = [point(1, store)];
        for _ in 0..2 {
            let reason = timeline.go_on(Who::Alone, None, &points, &quiet(), Alone);
            assert!(
                matches!(&reason, Reason::Hit(hit) if hit.hart == 0),
                "{reason:?}"
            );
        }
        let alone = 12..timeline.position();
        assert!(alone.end > 30);
        let made = |timeline: &Timeline, range: Range<u64>| -> Vec<u8> {
            let hart = |position| timeline.at(position).unwrap().hart();
            range.map(hart).collect()
        };
        assert!(made(&timeline, alone.clone()).iter().all(|hart| *hart == 0));

        let points = [point(
            1,
            Kind::Code {
                addr: 0,
                condition: None,
                owner: None,
            },
        )];
        let from = timeline.position();
        let _ = timeline.go_on(Who::All, Some(0..0), &points, &quiet(), Alone);
        timeline.forward(20, &[], &quiet(), |_| {});
        assert_eq!(
            made(&timeline, from..from + 12),
            [0, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 1]
        );
    }

    #[test]
    fn a_hart_that_goes_on_alone_keeps_its_turn_while_it_waits_for_a_lock() {
        let image = [
            0x8000_15b7_u32, // lui a1, 0x80001
            0x0010_0513,     // li a0, 1
            0x08a5_a62f,     // again: amoswap.w a2, a0, (a1)
            0xffdf_f06f,     // j again
        ];
        let image: Vec<u8> = image.iter().flat_map(|word| word.to_le_bytes()).collect();
        let program = Program::load("waiting", &image).unwrap();
        let machine = program.machine_with(Config {
            harts: 2,
            ..Config::default()
        });
        let mut timeline = Timeline::new(Execution::new(machine.unwrap()));
        timeline.forward(20, &[], &quiet(), |_| {});
        timeline.look_at(1);
        let before = (timeline.position(), others(&timeline, 1));

        // It is asked in between whether to go on, until it has waited for long.
        struct Parts(u32);
        impl Live for Parts {
            fn exchange(&mut self, _: &mut Execution<Machine>) {
                self.0 += 1;
                // Each new turn would come here, too, and there would be no end of them.
                assert!(self.0 <= 3, "the turn ended");
            }
            fn go_on(&mut self, _: &mut Execution<Machine>, _: bool) -> bool {
                self.0 < 3
            }
            fn part(&self) -> (u64, Option<Due>) {
                (1000, None)
            }
        }
        timeline.go_on(Who::Alone, None, &[], &quiet(), Parts(0));
        assert!(timeline.position() >= before.0 + 1000);
        assert_eq!(others(&timeline, 1), before.1);
        // One turn, however often it asked for the lock.
        assert!(timeline.recording().events().len() <= 3);
    }

    #[test]
    fn a_turn_kept_at_the_end_is_given_back_when_all_go_on_from_the_past() {
        let turns = Turns {
            mean: 5,
            seed: None,
        };
        let mut timeline = counting_on(2, turns);
        timeline.forward(12, &[], &quiet(), |_| {});
        timeline.look_at(0);
        while timeline.position() < 40 {
            let reason = timeline.go_on(Who::Alone, Some(0..0), &[], &quiet(), Alone);
            assert_eq!(reason, Reason::Limit);
        }
        let end = timeline.end();
        timeline.go_to(end - 10).unwrap();
        timeline.forward(40, &[], &quiet(), |_| {});
        let mut after = end..end + 30;
        assert!(after.any(|position| timeline.at(position).unwrap().hart() == 1));
    }

    #[test]
    fn a_step_over_is_about_the_hart_that_is_looked_at() {
        let symbols = Arc::default();
        for turns in short_turns() {
            let mut timeline = counting_on(3, turns);
            timeline.forward(300, &[], &quiet(), |_| {});
            for (from, hart) in (0..200).flat_map(|from| (0..3).map(move |hart| (from, hart))) {
                let mut looking = timeline.clone();
                looking.go_to(from).unwrap();
                looking.look_at(hart);
                let mut same = looking.clone();
                assert_eq!(same.steps(1, &quiet(), |_| {}), Reason::Limit);
                let over = |machine: &Machine| Stepper::over(machine, &symbols);
                let reason = looking.step(over, &[], &quiet(), |_| {});
                assert_eq!(reason, Reason::Limit);
                let there = (looking.position(), looking.hart());
                assert_eq!(there, (same.position(), hart), "from {from}");
            }
        }
    }
}
