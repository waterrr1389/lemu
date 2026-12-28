//! One machine with its past, and the position somebody looks at.

use super::stops::{Hit, Lookout, Point};
use lemu::{
    Access, Computer, Edit, Event, Execution, Input, Machine, Observer, Progress, Recording, Stop,
    Trap, history::Stepper, riscv::Exception,
};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

/// Steps between two looks at the outside world while a machine runs live.
const SLICE: u64 = 1_000_000;

#[derive(Clone)]
pub struct Timeline {
    run: Execution<Machine>,
    /// The machine at an earlier position than the last one, while that is
    /// looked at.
    past: Option<Box<Machine>>,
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
    /// The most steps of the next part, and the time of the machine's clock at
    /// which it ends early.
    fn part(&self) -> (u64, Option<u64>) {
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

/// What a movement ends at besides points.
enum Goal {
    Nothing,
    /// The end of a step over or out.
    Step(Stepper),
    Leave(Leaving),
}

/// Ends once an instruction has led out of a range of addresses. The handler of
/// an interrupt that comes in between is no such instruction, wherever it is.
struct Leaving {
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

impl Leaving {
    fn new(range: Range<u64>) -> Self {
        Self {
            range,
            here: None,
            interrupt: false,
            away: None,
        }
    }

    fn arrived(&mut self, machine: &Machine) -> bool {
        let position = machine.position();
        let context = Context {
            pc: machine.pc(),
            stack: machine.register(machine.isa().stack_pointer),
            space: machine.address_space(),
            privilege: machine.privilege(),
        };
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
    due: Option<u64>,
    /// Whether there is a goal or a time, so that runs with only points ask
    /// once before each step.
    more: bool,
}

impl Listener<'_> {
    fn arrived_or_due(&mut self, machine: &Machine) -> bool {
        self.arrived |= match &mut self.goal {
            Goal::Nothing => false,
            Goal::Step(stepper) => stepper.stop(machine),
            Goal::Leave(leaving) => leaving.arrived(machine),
        };
        self.arrived || self.due.is_some_and(|due| machine.time() > due)
    }

    fn set_due(&mut self, due: Option<u64>) {
        self.due = due;
        self.more = due.is_some() || !matches!(self.goal, Goal::Nothing);
    }
}

impl Observer<Machine> for Listener<'_> {
    #[inline]
    fn stop(&mut self, machine: &Machine) -> bool {
        let more = self.more && self.arrived_or_due(machine);
        self.lookout.stop(machine) || more
    }
    #[inline]
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        if let Goal::Step(stepper) = &mut self.goal {
            Observer::<Machine>::fetch(stepper, pc, raw, len);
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
            Goal::Nothing => {}
            Goal::Step(stepper) => Observer::<Machine>::trap(stepper, trap, to),
            Goal::Leave(leaving) => leaving.interrupt = trap.interrupt,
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
    /// Going back reached the first position.
    Start,
    Interrupted,
}

/// Lets a long search be given up when `interrupted` becomes true.
fn cancellable<T>(interrupted: &AtomicBool, search: impl FnOnce(Arc<Progress>) -> T) -> T {
    let progress = Arc::new(Progress::default());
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
        Self { run, past: None }
    }

    /// The machine at the position that is looked at.
    pub fn machine(&self) -> &Machine {
        self.past.as_deref().unwrap_or_else(|| self.run.machine())
    }

    pub fn position(&self) -> u64 {
        self.machine().position()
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

    /// Looks at another position in the past or at the end.
    pub fn go_to(&mut self, position: u64) -> Result<(), String> {
        if position == self.end() {
            self.past = None;
            return Ok(());
        }
        let recording = self.recording();
        let machine = recording.at(position).ok_or_else(|| {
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

    /// The same, but also ends where a stepper does.
    pub fn step(
        &mut self,
        stepper: Stepper,
        points: &[Point],
        interrupted: &AtomicBool,
        live: impl FnMut(&mut Execution<Machine>),
    ) -> Reason {
        let (goal, live) = (Goal::Step(stepper), Exchange(live));
        self.follow(u64::MAX, points, goal, interrupted, live)
    }

    /// Runs forward to the first point, connected with the outside by `live`.
    /// With a `range`, it executes one instruction and goes on while the next
    /// is in there. Handlers of interrupts do not count for that, but points in
    /// them do.
    pub fn go_on(
        &mut self,
        range: Option<Range<u64>>,
        points: &[Point],
        interrupted: &AtomicBool,
        live: impl Live,
    ) -> Reason {
        let goal = range.map_or(Goal::Nothing, |range| Goal::Leave(Leaving::new(range)));
        self.follow(u64::MAX, points, goal, interrupted, live)
    }

    fn follow(
        &mut self,
        limit: u64,
        points: &[Point],
        goal: Goal,
        interrupted: &AtomicBool,
        mut live: impl Live,
    ) -> Reason {
        let start = self.position();
        let target = start.saturating_add(limit);
        let mut listener = Listener {
            lookout: Lookout::first(points, start, self.edits()),
            goal,
            arrived: false,
            due: None,
            more: false,
        };
        listener.set_due(None);
        if self.is_past() {
            let to = target.min(self.end());
            let machine = cancellable(interrupted, |progress| {
                let recording = self.recording().with_progress(progress);
                recording.replay(start, to, &mut listener)
            });
            let Some(machine) = machine else {
                return Reason::Interrupted;
            };
            self.past = (machine.position() < self.end()).then(|| machine.into());
            if let Some(hit) = listener.lookout.hit {
                return Reason::Hit(hit);
            }
            if listener.arrived || self.position() == target {
                return Reason::Limit;
            }
        }
        loop {
            let (part, due) = live.part();
            let steps = part.min(target - self.end());
            listener.set_due(due);
            let plain = points.is_empty() && matches!(listener.goal, Goal::Nothing);
            let stop = match due {
                None if plain => self.run.run(steps),
                Some(due) if plain => self.run.run_until(steps, |machine| machine.time() > due),
                _ => self.run.run_with(steps, &mut listener),
            };
            live.exchange(&mut self.run);
            if let Some(hit) = listener.lookout.hit {
                return Reason::Hit(hit);
            }
            if listener.arrived {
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
        let here = self.position();
        let first = self.recording().start();
        let target = here.saturating_sub(limit).max(first);
        let found = if points.is_empty() {
            Ok(None)
        } else {
            self.search_back(target..here, points, interrupted)
        };
        let Ok(hit) = found else {
            return Reason::Interrupted;
        };
        let to = hit.as_ref().map_or(target, |hit| hit.step);
        self.go_to(to).expect("the position is in the recording");
        match hit {
            Some(hit) => Reason::Hit(hit),
            None if limit > here - first => Reason::Start,
            None => Reason::Limit,
        }
    }

    /// The last hit in a range, looking at the latest stretch first. An error
    /// means that the search was interrupted.
    fn search_back(
        &self,
        range: Range<u64>,
        points: &[Point],
        interrupted: &AtomicBool,
    ) -> Result<Option<Hit>, ()> {
        let edits = self.edits();
        // Replaying is cheapest from where a snapshot is.
        let mut starts: Vec<_> = self
            .recording()
            .snapshots()
            .map(|snapshot| snapshot.position())
            .filter(|position| range.contains(position) && *position > range.start)
            .collect();
        starts.insert(0, range.start);
        cancellable(interrupted, |progress| {
            let recording = self.recording().with_progress(progress);
            let mut end = range.end;
            for &start in starts.iter().rev() {
                let mut lookout = Lookout::last(points, range.end, edits.clone());
                if start < end {
                    recording.replay(start, end, &mut lookout).ok_or(())?;
                }
                if lookout.hit.is_some() {
                    return Ok(lookout.hit);
                }
                end = start;
            }
            Ok(None)
        })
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
        Self::new(run.expect("the position is in the recording"))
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
                    return Err(refused(&input));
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
fn refused(input: &Input) -> String {
    match input {
        Input::Answer(_) | Input::BusError => "nothing in this machine asks for numbers".into(),
        Input::Serial(_) => "this machine has no serial line".into(),
        Input::Key { .. } => "this machine has no keyboard".into(),
        Input::Interrupt(cause) => {
            format!("interrupt {cause} does not exist; there are 3, 7 and 11")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::expr, super::stops::Kind, *};
    use lemu::{Accesses, Config, Program, Step, Symbols, Watch, riscv::Xlen};

    const BASE: u64 = 0x8000_0000;

    /// Counts in a0 for ever, stores the count, and every fourth time also a
    /// half of it.
    fn counting() -> Timeline {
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
        let machine = program.machine_with(Config::default()).unwrap();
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
    /// position: the step, and where running forward stops for it.
    fn expected(timeline: &Timeline, point: &Point) -> Vec<(u64, u64)> {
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
                    let holds = |c: &expr::Expr| c.eval(machine).unwrap() != 0;
                    machine.pc() == *addr && condition.as_ref().is_none_or(holds)
                }
                Kind::When(condition) => {
                    let holds = |machine: &Machine| condition.eval(machine).unwrap() != 0;
                    holds(machine) && before.is_some_and(|before| !holds(before))
                }
                Kind::Change(value) => {
                    let differs = |before: &Machine| value.eval(before) != value.eval(machine);
                    if before.is_some_and(differs) && !edits.contains(&position) {
                        found.push((position - 1, position));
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
                        found.push((position, position + 1));
                    }
                    false
                }
            };
            if hit {
                found.push((position, position));
            }
        }
        found
    }

    fn check(timeline: &Timeline, point: &Point, hits: &[(u64, u64)], from: u64) {
        let points = std::slice::from_ref(point);
        let mut looking = timeline.clone();
        looking.go_to(from).unwrap();
        let length = timeline.end() - from;
        let reason = looking.forward(length, points, &quiet(), |_| {});
        match hits.iter().find(|hit| hit.1 > from) {
            Some(&(step, stop)) => {
                assert!(
                    matches!(&reason, Reason::Hit(hit) if hit.step == step),
                    "{point:?} from {from}: {reason:?}, not {step}"
                );
                assert_eq!(looking.position(), stop, "{point:?} from {from}");
            }
            None => assert_eq!(reason, Reason::Limit, "{point:?} from {from}"),
        }

        looking.go_to(from).unwrap();
        let reason = looking.back(u64::MAX, points, &quiet());
        match hits.iter().rfind(|hit| hit.0 < from) {
            Some(&(step, _)) => {
                assert!(
                    matches!(&reason, Reason::Hit(hit) if hit.step == step),
                    "{point:?} back from {from}: {reason:?}, not {step}"
                );
                assert_eq!(looking.position(), step, "{point:?} back from {from}");
            }
            None => assert_eq!(reason, Reason::Start, "{point:?} back from {from}"),
        }
    }

    fn points(timeline: &Timeline) -> Vec<Point> {
        let symbols = Symbols::default();
        let names = expr::Names::new(timeline.machine(), &symbols);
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
                condition: Some(parse("a0 % 5 == 2")),
                owner: None,
            },
            Kind::When(parse("a0 & 4 != 0")),
            Kind::Change(parse("u16[0x80001004]")),
            Kind::Change(parse("a2 == 0")),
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
        // Between two steps, somebody changes what the points look at.
        timeline.edit(Edit::Register(10, 1000)).unwrap();
        let bytes = vec![9, 9];
        let addr = 0x8000_1004;
        timeline.edit(Edit::Memory { addr, bytes }).unwrap();
        timeline.forward(60, &[], &quiet(), |_| {});
        for point in points(&timeline) {
            let hits = expected(&timeline, &point);
            assert!(!hits.is_empty(), "{point:?}");
            for from in 0..=120 {
                check(&timeline, &point, &hits, from);
            }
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
            assert!(machine.set_control(csr, value));
        }
        machine.set_register(8, 1 << 17 | 1 << 11);
        Timeline::new(Execution::new(machine))
    }

    #[test]
    fn values_are_followed_through_address_spaces() {
        let mut timeline = switching();
        timeline.forward(40, &[], &quiet(), |_| {});
        let symbols = Symbols::default();
        let names = expr::Names::new(timeline.machine(), &symbols);
        let value = expr::parse("u8[0x80200000]", &names).unwrap();
        let mapped = expr::parse("u8[0x80200000] == 2", &names).unwrap();
        drop(names);
        for kind in [Kind::When(mapped), Kind::Change(value.clone())] {
            let point = point(1, kind);
            let hits = expected(&timeline, &point);
            assert!(hits.len() >= 7, "{point:?}: {hits:?}");
            for from in 0..=40 {
                check(&timeline, &point, &hits, from);
            }
        }
        // What was meant when asked is one place, which never changes.
        let place = point(1, Kind::Change(value.placed(timeline.machine())));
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
        let names = expr::Names::new(timeline.machine(), &symbols);
        // It begins to hold once, long ago.
        let rare = expr::parse("a0 >= 1000", &names).unwrap();
        drop(names);
        for kind in [Kind::When(rare.clone()), Kind::Change(rare)] {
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
        let count = timeline.machine().register(10);
        timeline.go_to(50).unwrap();
        let old = timeline.edit(Edit::Register(10, 7000)).unwrap().unwrap();
        assert_eq!((timeline.position(), timeline.end()), (50, 50));
        timeline.forward(50, &[], &quiet(), |_| {});
        assert!(timeline.machine().register(10) > 7000);
        assert_eq!(old.position(), 100);
        assert_eq!(old.machine().register(10), count);
        // At the end there is no other future to keep.
        assert!(timeline.edit(Edit::Register(10, 1)).unwrap().is_none());
    }

    #[test]
    fn an_interrupted_search_stays_where_it_was() {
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
        assert_eq!(timeline.machine().pc(), LOOP);
        timeline
    }

    const LOOP: u64 = BASE + 0x14;
    const HANDLER: u64 = BASE + 0x1c;

    #[test]
    fn a_step_goes_past_the_handler_of_an_interrupt() {
        let mut timeline = interruptible();
        timeline.send(vec![Input::Interrupt(3)]).unwrap();
        // While it runs live, and again in the past.
        for _ in 0..2 {
            timeline.go_to(5).unwrap();
            let step = |timeline: &mut Timeline, range| {
                let reason = timeline.go_on(Some(range), &[], &quiet(), Alone);
                assert_eq!(reason, Reason::Limit);
                let machine = timeline.machine();
                let registers = [10, 11].map(|register| machine.register(register));
                (machine.position(), machine.pc(), registers)
            };
            // The interrupt, its handler and `mret` come before the instruction.
            assert_eq!(step(&mut timeline, 0..0), (9, LOOP + 4, [1, 1]));
            assert_eq!(step(&mut timeline, 0..0), (10, LOOP, [1, 1]));
            timeline.go_to(5).unwrap();
            assert_eq!(step(&mut timeline, LOOP..LOOP + 4), (9, LOOP + 4, [1, 1]));
        }
    }

    #[test]
    fn a_step_stops_at_a_breakpoint_in_a_handler() {
        let mut timeline = interruptible();
        timeline.send(vec![Input::Interrupt(3)]).unwrap();
        let handler = Kind::Code {
            addr: HANDLER,
            condition: None,
            owner: None,
        };
        let points = [point(1, handler)];
        let reason = timeline.go_on(Some(0..0), &points, &quiet(), Alone);
        assert!(matches!(reason, Reason::Hit(_)), "{reason:?}");
        assert_eq!(timeline.machine().pc(), HANDLER);
    }
}
