//! Looking back while the present goes on.
//!
//! Getting a past state back means executing again, which takes from
//! milliseconds to minutes, so a thread of its own does it. It answers the
//! latest question only: whoever drags through time is interested in where they
//! are now. In between it surveys the steps around the place looked at.

use super::{
    console::Console,
    harts::{Move, Mover, Turns},
    session::Change,
    stops::Stops,
};
use lemu::{
    Access, AccessKind, Computer, Inspect, Location, Observer, OnHart, Snapshot, Step, Symbols,
    Trap,
    history::{Edit, Event, Hit, Progress, Recording, Trace, WrittenBy},
};
use std::{
    ops::Range,
    sync::{Arc, Condvar, Mutex, MutexGuard},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    /// The state at a position.
    At(u64),
    /// The step that gave a location the value it has at a position.
    LastWrite(Location, u64),
    /// The same for the value it had before the edits at a position.
    WriteBeforeEdit(Location, u64),
    /// What writes to a location next, after the step from a position: a step
    /// or an edit.
    NextWrite(Location, u64),
    /// Where a move of a hart from a position ends. That is the end of the record
    /// if a call goes on there, and nothing if the hart makes no step before it.
    Move(u8, Move, u64),
    /// Where a hart was before it moved to a position: before its last step, at
    /// the step of the same function before, or at the one that called it.
    MoveBack(u8, Move, u64),
    /// The last reason to stop before a position.
    LastHit(Stops, u64),
    /// The first reason to stop after a position.
    NextHit(Stops, u64),
}

/// A past state, and what is known about it.
pub struct Moment<C: Computer> {
    /// The hart that the question led to, if it was about more than a position.
    pub hart: Option<u8>,
    pub state: Snapshot<C>,
    /// What had been printed by then.
    pub console: Console,
    /// The step that led here, unless this is the start or an edit made it.
    pub last: Option<Step>,
    /// What the step from here did. The last position has none.
    pub next: Option<Step>,
}

impl<C: Computer> Moment<C> {
    /// Where to change what, so that a location gets another value here. Where
    /// the next instruction writes to it, this replaces what it writes.
    pub fn change(&self, location: Location, value: u64, edit: Edit) -> (u64, Change) {
        let position = self.state.position();
        // What comes from outside is changed there, so that the log tells what
        // the program was given.
        let reads = |step: &Step| step.accesses.iter().any(|a| a.kind == AccessKind::Input);
        let by = |step: &Option<Step>| {
            let step = step
                .as_ref()
                .filter(|step| writes(step, location, &*self.state))?;
            Some(reads(step))
        };
        match (by(&self.next), by(&self.last)) {
            // It would overwrite any value given to the location now.
            (Some(true), _) => (position, Change::Answer(value)),
            (Some(false), _) => (position + 1, Change::Edit(edit)),
            (None, Some(true)) => (position - 1, Change::Answer(value)),
            (None, _) => (position, Change::Edit(edit)),
        }
    }
}

fn changes_memory(kind: AccessKind) -> bool {
    matches!(
        kind,
        AccessKind::Store | AccessKind::PageTable | AccessKind::Transfer
    )
}

/// Whether a step of `machine` wrote to a location, perhaps the value it had.
pub fn writes<C: Computer>(step: &Step, location: Location, machine: &C) -> bool {
    // Every write of a control register that is a part of another one is reported
    // as one of that, but not the other way around.
    match location.whole(machine) {
        Location::Register { hart, index } => {
            step.hart == hart && step.registers.iter().any(|(r, _)| *r == index)
        }
        Location::Control {
            hart,
            index: number,
        } => step.hart == hart && step.controls.iter().any(|(c, _)| *c == number),
        Location::Memory { addr, size } => step.accesses.iter().any(|access| {
            let (end, access_end) = (addr + u64::from(size), access.addr + u64::from(access.size));
            changes_memory(access.kind) && access.addr < end && addr < access_end
        }),
    }
}

pub enum Answer<C: Computer> {
    Moment(Box<Moment<C>>),
    /// Nothing of the kind is in the recording.
    Nothing,
}

/// Steps that a survey covers.
const SURVEYED: u64 = 1 << 19;

/// What the steps around some position did.
pub struct Survey<C: Computer> {
    /// The [life](super::session::Run::life) that the steps belong to.
    pub life: u64,
    pub trace: Trace<C>,
    pub turns: Turns,
    /// Events of the recording when this was made. One at the end may add to
    /// the last position.
    events: usize,
}

impl<C: Computer> Survey<C> {
    /// Whether this tells what happened before and after `position`.
    pub fn covers(&self, life: u64, recording: &Recording<C>, position: u64) -> bool {
        let (begin, end) = (self.trace.begin(), self.trace.end());
        let reaches_back = begin == recording.start() || position >= begin + SURVEYED / 8;
        let at_end = end == recording.end() && self.events == recording.events().len();
        self.life == life
            && reaches_back
            && position >= begin
            && (position < end || position == end && at_end)
    }
}

/// A survey to be made.
struct Order<C: Computer> {
    life: u64,
    recording: Recording<C>,
    position: u64,
}

struct Request<C: Computer> {
    ticket: u64,
    question: Question,
    recording: Recording<C>,
    progress: Arc<Progress>,
}

struct Desk<C: Computer> {
    next: Option<Request<C>>,
    /// What is being worked on.
    current: Option<(Arc<Progress>, bool)>,
    answer: Option<(u64, Answer<C>)>,
    order: Option<Order<C>>,
    /// Present while a survey is being made.
    surveying: Option<Arc<Progress>>,
    survey: Option<Arc<Survey<C>>>,
    tickets: u64,
    closed: bool,
}

// Derived, it would ask for a machine that has a default.
impl<C: Computer> Default for Desk<C> {
    fn default() -> Self {
        Self {
            next: None,
            current: None,
            answer: None,
            order: None,
            surveying: None,
            survey: None,
            tickets: 0,
            closed: false,
        }
    }
}

struct Shared<C: Inspect> {
    symbols: Mutex<Arc<Symbols>>,
    desk: Mutex<Desk<C>>,
    arrived: Condvar,
    /// Called after every answer, from the thread that found it.
    changed: Box<dyn Fn() + Send + Sync>,
}

/// The thread that looks back. Dropping this ends it.
pub struct Past<C: Inspect>(Arc<Shared<C>>);

impl<C: Inspect> Past<C> {
    pub fn start(
        symbols: Arc<Symbols>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            symbols: Mutex::new(symbols),
            desk: Mutex::default(),
            arrived: Condvar::new(),
            changed: Box::new(changed),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("past".into())
            .spawn(move || worker.work())?;
        Ok(Self(shared))
    }

    /// Asks a question instead of the one before. The number comes back with
    /// the answer; the progress tells how far a search has come.
    pub fn ask(&self, recording: &Recording<C>, question: Question) -> (u64, Arc<Progress>) {
        let progress = Arc::new(Progress::default());
        let mut desk = self.0.desk.lock().expect("no panics inside");
        desk.tickets += 1;
        // A state that is nearly there is worth showing during a drag, but
        // nobody waits for the end of an old search.
        let quick = matches!(question, Question::At(_));
        if let Some((current, is_quick)) = &desk.current
            && !(quick && *is_quick)
        {
            current.cancel();
        }
        if let Some(survey) = &desk.surveying {
            survey.cancel();
        }
        desk.next = Some(Request {
            ticket: desk.tickets,
            question,
            recording: recording.with_progress(progress.clone()),
            progress: progress.clone(),
        });
        self.0.arrived.notify_one();
        (desk.tickets, progress)
    }

    /// Takes other names for the same program. What was surveyed with the old
    /// ones is forgotten.
    pub fn rename(&self, symbols: Arc<Symbols>) {
        *self.0.symbols.lock().expect("no panics inside") = symbols;
        let mut desk = self.0.desk.lock().expect("no panics inside");
        if let Some(survey) = &desk.surveying {
            survey.cancel();
        }
        desk.survey = None;
    }

    /// Gives up on whatever was asked.
    pub fn cancel(&self) {
        let mut desk = self.0.desk.lock().expect("no panics inside");
        desk.next = None;
        desk.answer = None;
        if let Some((current, _)) = &desk.current {
            current.cancel();
        }
    }

    /// Asks for a survey around a position, to be made when there is no
    /// question to answer.
    pub fn order(&self, life: u64, recording: &Recording<C>, position: u64) {
        let mut desk = self.0.desk.lock().expect("no panics inside");
        desk.order = Some(Order {
            life,
            recording: recording.clone(),
            position,
        });
        self.0.arrived.notify_one();
    }

    /// The survey that was finished last.
    pub fn survey(&self) -> Option<Arc<Survey<C>>> {
        let desk = self.0.desk.lock().expect("no panics inside");
        desk.survey.clone()
    }

    /// The answer that came last, if it has not been taken yet.
    pub fn answer(&self) -> Option<(u64, Answer<C>)> {
        let mut desk = self.0.desk.lock().expect("no panics inside");
        desk.answer.take()
    }
}

impl<C: Inspect> Drop for Past<C> {
    fn drop(&mut self) {
        self.cancel();
        let mut desk = self.0.desk.lock().expect("no panics inside");
        desk.closed = true;
        if let Some(survey) = &desk.surveying {
            survey.cancel();
        }
        drop(desk);
        self.0.arrived.notify_one();
    }
}

impl<C: Inspect> Shared<C> {
    fn symbols(&self) -> Arc<Symbols> {
        self.symbols.lock().expect("no panics inside").clone()
    }

    fn work(&self) {
        loop {
            let mut desk = self.desk.lock().expect("no panics inside");
            let request = loop {
                if desk.closed {
                    return;
                }
                if let Some(request) = desk.next.take() {
                    break request;
                }
                if let Some(order) = desk.order.take() {
                    desk = self.explore(desk, order);
                    continue;
                }
                desk = self.arrived.wait(desk).expect("no panics inside");
            };
            let quick = matches!(request.question, Question::At(_));
            desk.current = Some((request.progress.clone(), quick));
            drop(desk);

            let answer = answer(&request.recording, &request.question, &self.symbols());
            let mut desk = self.desk.lock().expect("no panics inside");
            desk.current = None;
            if !request.progress.is_cancelled() {
                desk.answer = Some((request.ticket, answer));
                drop(desk);
                (self.changed)();
            }
        }
    }

    /// Makes a survey. A question that comes up meanwhile goes first.
    fn explore<'a>(
        &'a self,
        mut desk: MutexGuard<'a, Desk<C>>,
        order: Order<C>,
    ) -> MutexGuard<'a, Desk<C>> {
        let progress = Arc::new(Progress::default());
        desk.surveying = Some(progress.clone());
        drop(desk);
        let recording = order.recording.with_progress(progress);
        let steps = stretch(&recording, order.position);
        let trace = Trace::new(&recording, steps, self.symbols());
        let survey = trace.map(|trace| {
            let positions = trace.begin()..trace.end();
            let states = positions.filter_map(|position| trace.state(position));
            Survey {
                life: order.life,
                turns: Turns::new(trace.begin(), states.map(|state| state.hart())),
                trace,
                events: recording.events().len(),
            }
        });

        let mut desk = self.desk.lock().expect("no panics inside");
        let cancelled = desk.surveying.take().is_some_and(|p| p.is_cancelled());
        if cancelled {
            desk.order.get_or_insert(order);
        } else if let Some(survey) = survey {
            desk.survey = Some(Arc::new(survey));
            drop(desk);
            (self.changed)();
            desk = self.desk.lock().expect("no panics inside");
        }
        desk
    }
}

/// The part to survey: mostly what came before, since that explains things.
fn stretch<C: Computer>(recording: &Recording<C>, position: u64) -> Range<u64> {
    let (start, end) = (recording.start(), recording.end());
    let to = end.min(position.saturating_add(SURVEYED / 4));
    let from = to.saturating_sub(SURVEYED).max(start);
    // Close to the start there is room for more of what follows.
    from..end.min(from + SURVEYED)
}

/// Which hart an answer is about.
enum About {
    /// Whichever is looked at.
    Any,
    /// The one that makes the step from there.
    Next,
    This(u8),
}

fn answer<C: Inspect>(
    recording: &Recording<C>,
    question: &Question,
    symbols: &Arc<Symbols>,
) -> Answer<C> {
    let mut about = About::Next;
    let position = match question {
        Question::At(position) => {
            about = About::Any;
            Some(*position)
        }
        Question::LastWrite(location, position) => {
            let found = last_write(recording, *location, *position);
            about = written(recording, *location, found);
            found
        }
        Question::WriteBeforeEdit(location, position) => {
            // Without the edits, only the step that led here comes later than
            // the position before.
            let before = position.checked_sub(1).filter(|&p| p >= recording.start());
            let found = before.and_then(|before| {
                let step = moment(recording, before)?.next?;
                if writes(&step, *location, recording.first()) {
                    return Some(before);
                }
                last_write(recording, *location, before)
            });
            about = written(recording, *location, found);
            found
        }
        Question::NextWrite(location, position) => {
            let found = next_write(recording, *location, *position);
            about = written(recording, *location, found);
            found
        }
        Question::Move(hart, how, position) => {
            let end = move_on(
                recording,
                *position,
                Mover::new(*hart, *how, symbols.clone()),
            );
            end.map(|(position, hart)| {
                about = About::This(hart);
                position
            })
        }
        Question::MoveBack(hart, how, position) => {
            let first = (*how == Move::Step).then_some(TURNS);
            let found = back(recording, *position, symbols, first, |trace| match how {
                Move::Step => trace.rfind(*position, |step| step.hart == *hart),
                Move::Over => Some(trace.step_over_of(*hart, *position, false)),
                Move::Out => Some(trace.step_out_of(*hart, *position, false)),
            });
            // Nothing before belongs to its function, so this is not about who begins.
            if found == Some(recording.start()) {
                about = About::This(*hart);
            }
            found
        }
        Question::LastHit(stops, position) => own_hit(recording, stops, symbols, |last| {
            recording.last_hit(last.unwrap_or(*position), &stops.places)
        }),
        Question::NextHit(stops, position) => own_hit(recording, stops, symbols, |last| {
            recording.next_hit(last.unwrap_or(*position), &stops.places)
        }),
    };
    let moment = position.and_then(|position| moment(recording, position));
    moment.map_or(Answer::Nothing, |mut moment| {
        moment.hart = match about {
            About::Any => None,
            About::Next => Some(moment.state.hart()),
            About::This(hart) => Some(hart),
        };
        Answer::Moment(Box::new(moment))
    })
}

/// Asks for the hit after the last one until one counts in its process.
fn own_hit<C: Computer>(
    recording: &Recording<C>,
    stops: &Stops,
    symbols: &Symbols,
    next: impl Fn(Option<u64>) -> Option<Hit>,
) -> Option<u64> {
    let mut last = None;
    loop {
        let hit = next(last)?;
        if stops.owners.is_empty() || hit.access.is_some() {
            return Some(hit.step);
        }
        if !stops.is_foreign(OnHart::next(&recording.at(hit.step)?), symbols) {
            return Some(hit.step);
        }
        last = Some(hit.step);
    }
}

fn last_write<C: Computer>(
    recording: &Recording<C>,
    location: Location,
    position: u64,
) -> Option<u64> {
    match recording.last_write(location, position)? {
        WrittenBy::Step(step) => Some(step),
        // The edit is part of the state at its position. Before it there is
        // nothing to see.
        WrittenBy::Edit(position) => Some(position),
        WrittenBy::Initial | WrittenBy::Earlier => None,
    }
}

/// Which hart a write that was found is about: the one that has the register, or
/// that stored to memory. An edit is made by none.
fn written<C: Computer>(recording: &Recording<C>, location: Location, found: Option<u64>) -> About {
    match location {
        Location::Register { hart, .. } | Location::Control { hart, .. } => About::This(hart),
        Location::Memory { .. } => {
            let edited = found.is_some_and(|found| is_edited(recording, location, found));
            if edited { About::Any } else { About::Next }
        }
    }
}

/// Whether somebody set a location at a position.
pub fn is_edited<C: Computer>(recording: &Recording<C>, location: Location, position: u64) -> bool {
    let events = recording.events();
    let from = events.partition_point(|e| e.0 < position);
    let here = events[from..].iter().take_while(|e| e.0 == position);
    here.into_iter()
        .any(|(_, event)| matches!(event, Event::Edit(edit) if location.changed_by(edit, recording.first())))
}

/// Where a move from `position` ends, and on which hart.
fn move_on<C: Inspect>(
    recording: &Recording<C>,
    position: u64,
    mut mover: Mover,
) -> Option<(u64, u8)> {
    let there = recording.replay(position, recording.end(), &mut mover)?;
    let there = there.position();
    mover.reaches(there).then_some((there, mover.arrived_on()))
}

/// Longest stretches that are searched for the beginning of a call. A trace
/// takes some 100 bytes for each step.
const STRETCHES: [u64; 3] = [1 << 17, 1 << 19, 1 << 21];
/// The first stretch that is searched for a step of a hart. It has many turns.
const TURNS: u64 = 1 << 13;

/// Asks a trace of what happened before `position` for an earlier one, beginning
/// with a `first` stretch where that is likely to be enough.
fn back<C: Computer>(
    recording: &Recording<C>,
    position: u64,
    symbols: &Arc<Symbols>,
    first: Option<u64>,
    ask: impl Fn(&Trace<C>) -> Option<u64>,
) -> Option<u64> {
    let start = recording.start();
    for stretch in first.into_iter().chain(STRETCHES) {
        let from = position.saturating_sub(stretch).max(start);
        // The step from here tells which function this is in.
        let to = recording.end().min(position + 1);
        let trace = Trace::new(recording, from..to, symbols.clone())?;
        let found = ask(&trace);
        // A trace gives its own beginning if it does not reach far enough.
        if found.is_some_and(|found| found > from) || from == start {
            return found;
        }
    }
    None
}

/// The first step after the one from `position` that writes to a location, or
/// the edit that comes before it.
fn next_write<C: Computer>(
    recording: &Recording<C>,
    location: Location,
    position: u64,
) -> Option<u64> {
    struct Next {
        location: Location,
        /// The hart that makes the step from `now`.
        hart: u8,
        now: u64,
        first: u64,
        writes: bool,
    }
    impl<C: Computer> Observer<C> for Next {
        fn stop(&mut self, machine: &C) -> bool {
            let done = self.writes && machine.position() > self.now;
            self.hart = machine.hart();
            if !done {
                (self.now, self.writes) = (machine.position(), false);
            }
            done && self.now >= self.first
        }
        fn register(&mut self, index: u8, _: u64) {
            self.writes |= self.location
                == Location::Register {
                    hart: self.hart,
                    index,
                };
        }
        fn control(&mut self, index: u16, _: u64) {
            self.writes |= self.location
                == Location::Control {
                    hart: self.hart,
                    index,
                };
        }
        fn access(&mut self, access: Access) {
            if let Location::Memory { addr, size } = self.location {
                let ends = (addr + u64::from(size), access.addr + u64::from(access.size));
                let shared = access.addr < ends.0 && addr < ends.1;
                self.writes |= shared && changes_memory(access.kind);
            }
        }
    }
    let location = location.whole(recording.first());
    let first = position.checked_add(1)?;
    let edited = recording
        .events()
        .iter()
        .find_map(|(at, event)| match event {
            Event::Edit(edit) if *at >= first && location.changed_by(edit, recording.first()) => {
                Some(*at)
            }
            _ => None,
        });
    let end = edited.unwrap_or(recording.end());
    if first >= end {
        return edited;
    }
    let mut next = Next {
        location,
        hart: 0,
        now: first,
        first,
        writes: false,
    };
    let machine = recording.replay(first, end, &mut next)?;
    // The last step of all is found by nobody asking after it.
    let found = next.writes && machine.position() > next.now;
    found.then_some(next.now).or(edited)
}

/// Listens to the steps before and after a position, and takes the state
/// between them.
struct Around<C> {
    position: u64,
    now: u64,
    state: Option<C>,
    last: Step,
    next: Step,
}

impl<C> Around<C> {
    fn step(&mut self) -> &mut Step {
        if self.now < self.position {
            &mut self.last
        } else {
            &mut self.next
        }
    }
}

impl<C: Computer> Observer<C> for Around<C> {
    fn stop(&mut self, machine: &C) -> bool {
        if machine.position() > self.now {
            let step = self.step();
            // Another hart may go on.
            step.next = machine.pc_of(step.hart);
            self.now = machine.position();
        }
        // The last state has no step from it here.
        if self.now <= self.position {
            let hart = machine.hart();
            Observer::<C>::hart(self, hart, machine.pc_of(hart));
        }
        if self.now == self.position {
            self.state = Some(machine.clone());
        }
        false
    }
    fn hart(&mut self, hart: u8, pc: u64) {
        Observer::<C>::hart(self.step(), hart, pc);
    }
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        Observer::<C>::fetch(self.step(), pc, raw, len);
    }
    fn register(&mut self, index: u8, value: u64) {
        Observer::<C>::register(self.step(), index, value);
    }
    fn access(&mut self, access: Access) {
        Observer::<C>::access(self.step(), access);
    }
    fn control(&mut self, index: u16, value: u64) {
        Observer::<C>::control(self.step(), index, value);
    }
    fn trap(&mut self, trap: Trap, to: u64) {
        Observer::<C>::trap(self.step(), trap, to);
    }
}

/// Everything about one position.
fn moment<C: Computer>(recording: &Recording<C>, position: u64) -> Option<Moment<C>> {
    let (start, end) = (recording.start(), recording.end());
    let from = position.saturating_sub(1).max(start);
    let mut around = Around {
        position,
        now: from,
        state: None,
        last: Step::default(),
        next: Step::default(),
    };
    let machine = recording.replay(from, position.checked_add(1)?.min(end), &mut around)?;
    // What arrives at the last position arrives after the observer was asked.
    let mut machine = if position == end {
        machine
    } else {
        around.state?
    };
    let edited = recording
        .events()
        .iter()
        .any(|e| e.0 == position && matches!(e.1, Event::Edit(_)));
    let kept = recording.output_at(position)?;
    let dropped = recording.printed() - recording.output().len() as u64;
    Some(Moment {
        hart: None,
        state: Snapshot::of(&mut machine),
        console: Console::resume(kept, dropped + kept.len() as u64),
        last: (position > start && !edited).then_some(around.last),
        next: (position < end).then_some(around.next),
    })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "there is one hart")]
mod tests {
    use super::*;
    use lemu::history::Breakpoints;
    use lemu::riscv::Machine;

    type Past = super::Past<Machine>;
    type Moment = super::Moment<Machine>;
    type Answer = super::Answer<Machine>;
    use lemu::{Program, history::Execution, riscv::Input};
    use std::{
        sync::mpsc::{Receiver, channel},
        time::Duration,
    };

    /// A register of the only hart.
    fn register(index: u8) -> Location {
        Location::Register { hart: 0, index }
    }

    const BASE: u64 = 0x8000_0000;
    const PROGRAM: [u32; 6] = [
        0x1000_02b7, // lui t0, 0x10000
        0x0002_a503, // lw a0, 0(t0)
        0x00a2_8023, // sb a0, 0(t0)
        0x0010_0313, // li t1, 1
        0x0013_0313, // addi t1, t1, 1
        0xffdf_f06f, // j .-4
    ];

    /// Reads and prints an a, then counts.
    fn recorded(steps: u64) -> Execution<Machine> {
        let image: Vec<u8> = PROGRAM.iter().flat_map(|i| i.to_le_bytes()).collect();
        let program = Program::flat("test", &image, BASE).unwrap();
        let mut run = Execution::new(program.machine().unwrap());
        assert!(run.provide(Input::Answer(97)));
        run.run(steps);
        run
    }

    fn past() -> (Past, Receiver<()>) {
        let (notify, changed) = channel();
        let past = Past::start(Arc::default(), move || {
            notify.send(()).ok();
        });
        (past.unwrap(), changed)
    }

    fn answer_to(past: &(Past, Receiver<()>), ticket: u64) -> Answer {
        loop {
            if let Some((of, answer)) = past.0.answer()
                && of == ticket
            {
                return answer;
            }
            past.1.recv_timeout(Duration::from_secs(120)).unwrap();
        }
    }

    fn ask(past: &(Past, Receiver<()>), run: &Execution<Machine>, question: Question) -> Moment {
        let (ticket, _) = past.0.ask(run.recording(), question);
        match answer_to(past, ticket) {
            Answer::Moment(moment) => *moment,
            Answer::Nothing => panic!("nothing found"),
        }
    }

    #[test]
    fn a_moment_knows_what_led_there_and_what_follows() {
        let run = recorded(100);
        let past = past();
        let start = ask(&past, &run, Question::At(0));
        assert!(start.last.is_none());
        assert_eq!(start.next.unwrap().registers, [(5, 0x1000_0000)]);

        let read = ask(&past, &run, Question::At(2));
        assert_eq!((read.state.position(), read.state.register(10)), (2, 97));
        let (last, next) = (read.last.unwrap(), read.next.unwrap());
        assert_eq!((last.pc, last.next), (BASE + 4, BASE + 8));
        assert_eq!(last.registers, [(10, 97)]);
        assert_eq!((next.pc, next.next), (BASE + 8, BASE + 12));
        assert_eq!(next.accesses[0].value, 97);
        assert_eq!(read.console.printed(), 0);
        assert_eq!(ask(&past, &run, Question::At(3)).console.tail(9), "a");

        let end = ask(&past, &run, Question::At(100));
        assert!(end.next.is_none());
        assert!(*end.state == *run.machine());
    }

    #[test]
    fn a_change_is_made_where_it_lasts() {
        let run = recorded(100);
        let past = past();
        let change = |position, index| {
            let edit = Edit::Register {
                hart: 0,
                index,
                value: 7,
            };
            let moment = ask(&past, &run, Question::At(position));
            moment.change(register(index), 7, edit)
        };
        let edited = |register| {
            Change::Edit(Edit::Register {
                hart: 0,
                index: register,
                value: 7,
            })
        };
        // The step from 1 reads a0, the one from 3 sets t1.
        assert_eq!(change(1, 10), (1, Change::Answer(7)));
        assert_eq!(change(2, 10), (1, Change::Answer(7)));
        assert_eq!(change(3, 10), (3, edited(10)));
        assert_eq!(change(3, 6), (4, edited(6)));
        assert_eq!(change(6, 6), (7, edited(6)));
        assert_eq!(change(5, 6), (5, edited(6)));
    }

    #[test]
    fn a_register_is_also_written_through_the_one_it_is_part_of() {
        const PROGRAM: [u32; 4] = [
            0x0000_62b7, // lui t0, 6
            0x3002_a073, // csrs mstatus, t0
            0x1ab5_f553, // fdiv.d fa0, fa1, fa1
            0x0000_006f, // j .
        ];
        const FFLAGS: Location = Location::Control {
            hart: 0,
            index: 0x001,
        };
        const SSTATUS: Location = Location::Control {
            hart: 0,
            index: 0x100,
        };
        let image: Vec<u8> = PROGRAM.iter().flat_map(|i| i.to_le_bytes()).collect();
        let program = Program::flat("test", &image, BASE).unwrap();
        let board = lemu::riscv::Board::find("virt").unwrap();
        let mut run = Execution::new(program.machine_with(board.config()).unwrap());
        run.run(10);
        let past = past();
        for (location, step) in [(SSTATUS, 1), (FFLAGS, 2)] {
            let Location::Control {
                hart: 0,
                index: number,
            } = location
            else {
                unreachable!()
            };
            let edit = Edit::Control {
                hart: 0,
                index: number,
                value: 1,
            };
            let before = ask(&past, &run, Question::At(step));
            assert!(writes(
                before.next.as_ref().unwrap(),
                location,
                &*before.state
            ));
            // Made before the step, it would be lost.
            let change = before.change(location, 1, edit.clone());
            assert_eq!(change, (step + 1, Change::Edit(edit)));
        }
    }

    #[test]
    fn an_edit_belongs_to_its_position() {
        let mut run = recorded(50);
        run.edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 1000,
        })
        .unwrap();
        run.run(10);
        let past = past();
        let edited = ask(&past, &run, Question::At(50));
        assert_eq!(edited.state.register(6), 1000);
        assert!(edited.last.is_none() && edited.next.is_some());
        let write = Question::LastWrite(register(6), 50);
        assert_eq!(ask(&past, &run, write).state.position(), 50);
    }

    #[test]
    fn searches_stop_before_the_step_they_found() {
        let run = recorded(100);
        let past = past();
        let places = Breakpoints {
            code: [BASE + 16].into(),
            ..Breakpoints::default()
        };
        let hit = ask(&past, &run, Question::LastHit(places.clone().into(), 100));
        assert_eq!((hit.state.position(), hit.state.pc()), (98, BASE + 16));
        let before = ask(&past, &run, Question::LastHit(places.clone().into(), 98));
        assert_eq!(before.state.position(), 96);
        let after = ask(&past, &run, Question::NextHit(places.into(), 96));
        assert_eq!(after.state.position(), 98);
        let write = Question::LastWrite(register(10), 100);
        assert_eq!(ask(&past, &run, write).state.position(), 1);
        let next = |from| Question::NextWrite(register(6), from);
        assert_eq!(ask(&past, &run, next(3)).state.position(), 4);
        assert_eq!(ask(&past, &run, next(4)).state.position(), 6);
        for never in [
            Question::LastWrite(register(20), 100),
            Question::NextWrite(register(5), 0),
            Question::NextWrite(register(6), 100),
        ] {
            let (ticket, _) = past.0.ask(run.recording(), never);
            assert!(matches!(answer_to(&past, ticket), Answer::Nothing));
        }
    }

    #[test]
    fn calls_are_passed_in_both_directions() {
        // Calls a function that counts to 1000, twice in a row.
        let program: [u32; 8] = [
            0x0100_00ef, // jal ra, .+16
            0x00c0_00ef, // jal ra, .+12
            0x0010_0393, // li t2, 1
            0x0000_006f, // j .
            0x3e80_0313, // li t1, 1000
            0xfff3_0313, // addi t1, t1, -1
            0xfe03_1ee3, // bnez t1, .-4
            0x0000_8067, // ret
        ];
        let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
        let program = Program::flat("test", &image, BASE).unwrap();
        let mut run = Execution::new(program.machine().unwrap());
        run.run(5000);
        let past = past();
        let call = 2 + 2 * 1000 + 1;
        let at = |question| ask(&past, &run, question).state.position();
        assert_eq!(at(Question::Move(0, Move::Over, 0)), call);
        assert_eq!(at(Question::Move(0, Move::Over, 3)), 4);
        assert_eq!(at(Question::Move(0, Move::Out, 3)), call);
        assert_eq!(at(Question::MoveBack(0, Move::Over, 2 * call)), call);
        assert_eq!(at(Question::MoveBack(0, Move::Over, call)), 0);
        assert_eq!(at(Question::MoveBack(0, Move::Out, call + 500)), call);
        // It never leaves the outermost function.
        assert_eq!(at(Question::Move(0, Move::Out, 2 * call)), 5000);
    }

    #[test]
    fn a_survey_is_made_around_a_position_and_gives_way_to_questions() {
        let run = recorded(3_000_000);
        let past = past();
        let surveyed = |position| loop {
            let survey = past.0.survey();
            if let Some(survey) = survey.filter(|s| s.covers(1, run.recording(), position)) {
                break survey;
            }
            past.1.recv_timeout(Duration::from_secs(120)).unwrap();
        };
        past.0.order(1, run.recording(), 3_000_000);
        let end = surveyed(3_000_000);
        assert!(!end.covers(2, run.recording(), 3_000_000));
        assert!(!end.covers(1, run.recording(), 10));
        assert_eq!(end.trace.end() - end.trace.begin(), SURVEYED);

        past.0.order(1, run.recording(), 10);
        assert_eq!(ask(&past, &run, Question::At(7)).state.position(), 7);
        assert_eq!(surveyed(10).trace.begin(), 0);
    }

    #[test]
    fn a_new_question_ends_a_long_search() {
        let run = recorded(300_000_000);
        let past = past();
        let never = Question::LastWrite(register(20), run.position());
        let (_, search) = past.0.ask(run.recording(), never);
        // Wait until it is at work.
        while search.position() == 0 {
            std::thread::yield_now();
        }
        let asked = std::time::Instant::now();
        let moment = ask(&past, &run, Question::At(5));
        assert!(search.is_cancelled());
        assert_eq!(moment.state.position(), 5);
        assert!(asked.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn edits_are_writes_in_both_directions() {
        let mut run = recorded(40);
        run.edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 1000,
        })
        .unwrap();
        run.run(3);
        run.edit(Edit::Register {
            hart: 0,
            index: 20,
            value: 7,
        })
        .unwrap();
        run.run(5);
        let past = past();
        let at = |question| ask(&past, &run, question).state.position();
        let (t1, s4) = (register(6), register(20));
        // The step from every even position from 4 on writes t1.
        assert_eq!(at(Question::NextWrite(t1, 38)), 40);
        assert_eq!(at(Question::NextWrite(t1, 40)), 42);
        assert_eq!(at(Question::NextWrite(s4, 0)), 43);
        assert_eq!(at(Question::LastWrite(t1, 41)), 40);
        assert_eq!(at(Question::LastWrite(s4, 48)), 43);
        // Past an edit to what was there before it, right behind and far.
        assert!(is_edited(run.recording(), t1, 40) && !is_edited(run.recording(), s4, 40));
        assert_eq!(at(Question::WriteBeforeEdit(t1, 40)), 38);
        assert_eq!(at(Question::WriteBeforeEdit(t1, 39)), 38);
        let (ticket, _) = past.0.ask(run.recording(), Question::NextWrite(s4, 43));
        assert!(matches!(answer_to(&past, ticket), Answer::Nothing));
        // The last step of the recording is found, too.
        let run = recorded(41);
        assert_eq!(
            ask(&past, &run, Question::NextWrite(t1, 38))
                .state
                .position(),
            40
        );
    }

    #[deny(clippy::disallowed_methods)]
    mod several_harts {
        use super::*;

        /// Harts that count in t1 for themselves, and in a1 in a function that they
        /// call each time.
        const CALLERS: [u32; 6] = [
            0xf140_2573, // csrr a0, mhartid
            0x0013_0313, // addi t1, t1, 1
            0x0080_00ef, // jal ra, .+8
            0xff9f_f06f, // j .-8
            0x0015_8593, // addi a1, a1, 1
            0x0000_8067, // ret
        ];
        const CALL: u64 = BASE + 8;
        const RETURN: u64 = BASE + 20;

        /// So many steps of three harts, whose turns end everywhere in the loop, and
        /// what each of them did.
        fn three_harts(steps: u64) -> (Execution<Machine>, Vec<Step>) {
            let bytes: Vec<u8> = CALLERS.iter().flat_map(|i| i.to_le_bytes()).collect();
            let program = Program::flat("test", &bytes, BASE).unwrap();
            let config = lemu::riscv::Config {
                harts: 3,
                turns: lemu::Turns {
                    mean: 4,
                    seed: Some(1),
                },
                ..Default::default()
            };
            let mut run = Execution::new(program.machine_with(config).unwrap());
            run.run(steps);
            let mut machine = run.recording().at(0).unwrap();
            let done = (0..steps).map(|_| Step::take(&mut machine).unwrap());
            (run, done.collect())
        }

        #[test]
        fn the_steps_around_a_place_are_those_of_the_harts_that_made_them() {
            let (run, steps) = three_harts(60);
            assert!((0..3).all(|hart| steps.iter().any(|step| step.hart == hart)));
            for position in 0..=60 {
                let moment = moment(run.recording(), position).unwrap();
                let at = position as usize;
                let last = at.checked_sub(1).map(|before| steps[before].clone());
                assert_eq!(moment.last, last, "before {position}");
                assert_eq!(moment.next, steps.get(at).cloned(), "after {position}");
            }
        }

        #[test]
        fn one_hart_is_moved_while_the_others_take_their_turns() {
            let (run, steps) = three_harts(200);
            let symbols = Arc::default();
            let asked = |question| match answer(run.recording(), &question, &symbols) {
                Answer::Moment(moment) => Some((moment.state.position(), moment.hart.unwrap())),
                Answer::Nothing => None,
            };
            for (hart, position) in (0..3).flat_map(|hart| (0..=200).map(move |p| (hart, p))) {
                let what = format!("hart {hart} from {position}");
                // The same, from a look at every step.
                let own = |from: u64| {
                    let numbered = (0..).zip(&steps).skip(from as usize);
                    numbered.filter(|(_, step)| step.hart == hart)
                };
                let next = own(position).next();
                let after = |step: Option<(u64, &Step)>| step.map(|(at, _)| (at + 1, hart));
                assert_eq!(
                    asked(Question::Move(hart, Move::Step, position)),
                    after(next),
                    "{what}"
                );

                let returned = |from| own(from).find(|(_, step)| step.pc == RETURN);
                let over = match next {
                    Some((at, step)) if step.pc == CALL => after(returned(at)),
                    next => after(next),
                };
                // A call that goes on is shown where the record ends.
                let end = next.map(|_| 200);
                let found = asked(Question::Move(hart, Move::Over, position));
                assert_eq!(
                    found.map(|found| found.0),
                    over.map(|o| o.0).or(end),
                    "{what}"
                );
                // Which hart a call that goes on will return on is not known yet.
                assert_eq!(found, over.or(end.map(|end| (end, hart))), "{what}");
                let inside = next.is_some_and(|(_, step)| step.pc > BASE + 12);
                let out = after(returned(position)).filter(|_| inside);
                let found = asked(Question::Move(hart, Move::Out, position));
                assert_eq!(found, out.or(end.map(|end| (end, hart))), "{what}");

                let before = || own(0).take_while(|(at, _)| *at < position);
                let back = before().last().map(|(at, _)| (at, hart));
                assert_eq!(
                    asked(Question::MoveBack(hart, Move::Step, position)),
                    back,
                    "{what}"
                );
                let call = before().filter(|(_, step)| step.pc == CALL).last();
                let over_back = match before().last() {
                    Some((_, step)) if step.pc == RETURN => call.map(|(at, _)| (at, hart)),
                    _ => back,
                };
                if position > 0 {
                    // The start, if there is no such step.
                    let found = asked(Question::MoveBack(hart, Move::Over, position));
                    assert_eq!(found, over_back.or(Some((0, hart))), "{what}");
                }
            }
        }

        #[test]
        fn a_survey_knows_whose_turn_it_was() {
            let (run, steps) = three_harts(300);
            let past = past();
            past.0.order(0, run.recording(), 300);
            past.1.recv_timeout(Duration::from_secs(120)).unwrap();
            let survey = past.0.survey().unwrap();
            let turns = Turns::new(0, steps.iter().map(|step| step.hart));
            assert_eq!(survey.turns, turns);
        }

        #[test]
        fn the_step_of_a_hart_that_is_woken_is_its_own() {
            // Each hart lets its software interrupts wake it, sleeps, and counts.
            let code = [
                0x0080_0293_u32, // li t0, 8
                0x3042_9073,     // csrw mie, t0
                0x1050_0073,     // wfi
                0x0013_0313,     // addi t1, t1, 1
                0xffdf_f06f,     // j .-4
            ];
            let bytes: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
            let program = Program::flat("test", &bytes, BASE).unwrap();
            for hart in 0..3 {
                let config = lemu::riscv::Config {
                    harts: 3,
                    ..Default::default()
                };
                let mut run = Execution::new(program.machine_with(config).unwrap());
                run.run(1000);
                assert!((0..3).all(|hart| run.machine().is_asleep(hart)));
                let asleep = run.position();
                assert!(run.send(Input::Interrupt { hart, cause: 3 }));
                run.run(10);
                for position in [asleep, asleep + 1] {
                    let moment = moment(run.recording(), position).unwrap();
                    let step = match position == asleep {
                        true => moment.next.unwrap(),
                        false => moment.last.unwrap(),
                    };
                    let counted = (step.hart, step.pc, step.next);
                    assert_eq!(counted, (hart, BASE + 12, BASE + 16), "at {position}");
                }
            }
        }
    }
}
