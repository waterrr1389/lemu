//! The engine with programs for AArch64: what runs, looks back and branches
//! for one kind of machine does so for the other.

use super::{
    harts::Move,
    listing::Listing,
    machine::{Kind, line},
    pace::Speed,
    past::{Answer, Moment, Past, Question},
    session::{Cause, Change, Command, Frame, Session, Status},
    stops::Stops,
};
use lemu::{
    Computer, Idle, Inspect, Location, OnHart, Program, Source, Turns,
    aarch64::{Board, Input, Machine},
    history::{Edit, Execution},
};
use std::{
    sync::{
        Arc,
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};

const CALLS: &[u8] = include_bytes!("../../../crates/lemu/tests/aarch64-programs/calls.elf");
const KERNEL: &[u8] = include_bytes!("../../../crates/lemu/tests/aarch64-xv6/kernel");
const DISK: &[u8] = include_bytes!("../../../crates/lemu/tests/aarch64-xv6/fs.img");
const X0: Location = Location::Register { hart: 0, index: 0 };

struct Rig {
    session: Session<Machine>,
    changed: Receiver<()>,
    program: Program,
    /// The program before it ran.
    execution: Execution<Machine>,
}

fn rig(name: &str, file: &[u8], disk: Option<&[u8]>, harts: u8) -> Rig {
    let source = Source {
        name: name.into(),
        file: file.to_vec(),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: disk.map(<[u8]>::to_vec),
        initrd: None,
        arguments: None,
        harts,
        turns: Turns::default(),
    };
    let (program, machine) = source.machine::<Machine>().unwrap();
    let execution = Execution::new(machine);
    let (notify, changed) = channel();
    let session = Session::start(execution.clone(), program.symbols.clone(), move || {
        notify.send(()).ok();
    });
    Rig {
        session: session.unwrap(),
        changed,
        program,
        execution,
    }
}

fn calls() -> Rig {
    rig("calls.elf", CALLS, None, 1)
}

impl Rig {
    /// Waits for a frame that satisfies `condition`.
    fn until(&self, condition: impl Fn(&Frame<Machine>) -> bool) -> Arc<Frame<Machine>> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let frame = self.session.frame();
            if condition(&frame) {
                return frame;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "still {:?}", frame.status);
            self.changed.recv_timeout(left).ok();
        }
    }

    fn send(&self, commands: impl IntoIterator<Item = Command<Machine>>) {
        commands.into_iter().for_each(|c| self.session.send(c));
    }

    fn addr(&self, name: &str) -> u64 {
        self.program.symbols.find(name).unwrap().addr
    }

    /// Whether `pc` is in the function with this name.
    fn is_in(&self, name: &str, pc: u64) -> bool {
        let function = self.program.symbols.function_at(pc);
        function.is_some_and(|function| function.name == name)
    }

    /// Runs to the next time that the program is at `name`.
    fn run_to(&self, name: &str) -> Arc<Frame<Machine>> {
        let mut stops = Stops::default();
        stops.toggle(self.addr(name), None);
        let from = self.session.frame().state.position();
        self.send([Command::Stops(stops), Command::Run]);
        self.until(|f| f.status == Status::Paused(Cause::Breakpoint) && f.state.position() > from)
    }

    /// Runs to the third call of `add`, which gets 10 where 9 is right.
    fn run_to_the_mistake(&self) -> Arc<Frame<Machine>> {
        for _ in 0..2 {
            self.run_to("add");
        }
        let frame = self.run_to("add");
        assert_eq!(frame.state.pc(), self.addr("add"));
        assert_eq!(frame.state.register(0), 10);
        frame
    }
}

fn ask(
    past: &(Past<Machine>, Receiver<()>),
    frame: &Frame<Machine>,
    q: Question,
) -> Moment<Machine> {
    let recording = &frame
        .runs
        .iter()
        .find(|r| r.id == frame.run)
        .unwrap()
        .recording;
    let (ticket, _) = past.0.ask(recording, q);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match past.0.answer() {
            Some((answered, Answer::Moment(moment))) if answered == ticket => return *moment,
            Some((answered, Answer::Nothing)) if answered == ticket => panic!("nothing was found"),
            _ => {}
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero());
        past.1.recv_timeout(left).ok();
    }
}

fn past(rig: &Rig) -> (Past<Machine>, Receiver<()>) {
    let (notify, answered) = channel();
    let past = Past::start(rig.program.symbols.clone(), move || {
        notify.send(()).ok();
    });
    (past.unwrap(), answered)
}

#[test]
fn the_boards_are_those_of_the_instruction_set() {
    let names: Vec<_> = Machine::boards().iter().map(Machine::board_name).collect();
    assert_eq!(names, ["virt", "virt-gicv3"]);
    let virt = Machine::board("virt").unwrap();
    assert_eq!(virt.about, Board::find("virt").unwrap().about);
    assert!(Machine::takes_disk(virt));
    assert!(Machine::board("nemu").is_none() && Machine::board("basic").is_none());
    let rig = calls();
    let state = &rig.session.frame().state;
    assert_eq!(state.isa().name, "AArch64");
    assert!(!state.has_keyboard() && state.has_serial());
    assert!(Machine::INTERRUPT.contains("SPI"));
}

#[test]
fn a_program_runs_to_its_end_and_prints() {
    let rig = calls();
    assert_eq!(rig.session.frame().status, Status::Paused(Cause::Start));
    rig.send([Command::Run]);
    let frame = rig.until(|f| f.status == Status::Halted(31));
    assert_eq!(frame.console.tail(100), "1 5 15 31\n");
    // It has ended for whoever takes it over as it is, too.
    let mut ended = rig.execution.clone();
    ended.run(u64::MAX);
    let symbols = rig.program.symbols.clone();
    let taken = Session::resume(ended, rig.execution.clone(), symbols, || {}).unwrap();
    assert_eq!(taken.frame().status, Status::Halted(31));
    assert_eq!(taken.frame().console.tail(100), "1 5 15 31\n");
    taken.send(Command::Reset);
    taken.send(Command::Step(1));
    let deadline = Instant::now() + Duration::from_secs(120);
    while taken.frame().state.position() != 1 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_step_back_shows_what_was_before() {
    let rig = calls();
    let frame = rig.run_to_the_mistake();
    let position = frame.state.position();
    let past = past(&rig);
    let before = ask(&past, &frame, Question::At(position - 1));
    let mut again = rig.execution.clone();
    again.run(position - 1);
    assert_eq!(before.state.position(), position - 1);
    // What a machine has printed and nobody has taken is a part of it.
    let mut shown = Machine::clone(&before.state);
    shown.take_output();
    again.take_output();
    assert!(shown == *again.machine());
    let registers = |machine: &Machine| (0..32).map(|i| machine.register(i)).collect::<Vec<_>>();
    assert_eq!(registers(&before.state), registers(again.machine()));
    assert_ne!(before.state.pc(), frame.state.pc());
    // The step from there is the call, shown in its parts.
    let label = |to| rig.program.symbols.label(to);
    let call = line(OnHart::next(&*before.state), before.state.pc(), label).unwrap();
    assert_eq!((call.len, call.asm.mnemonic.as_str()), (4, "bl"));
    assert_eq!(call.asm.operands, "add");
    assert_eq!(call.asm.target, Some(rig.addr("add")));
    assert!(rig.is_in("handle_exception", before.state.pc()));
    let listing = Listing::new(OnHart::next(&*before.state), &rig.program.symbols);
    assert!(listing.find(before.state.pc()).is_some());
    assert!(listing.find(rig.addr("add")).is_some());
}

#[test]
fn the_last_write_of_a_register_is_found() {
    let rig = calls();
    let frame = rig.run_to_the_mistake();
    let past = past(&rig);
    let wrote = ask(
        &past,
        &frame,
        Question::LastWrite(X0, frame.state.position()),
    );
    assert!(rig.is_in("handle_exception", wrote.state.pc()));
    assert_eq!(wrote.hart, Some(0));
    let step = wrote.next.unwrap();
    assert_eq!(step.registers, [(0, 10)]);
    let label = |to| rig.program.symbols.label(to);
    let load = line(OnHart::next(&*wrote.state), step.pc, label).unwrap();
    assert_eq!(load.asm.to_string(), "ldr x0, [x0]");
}

#[test]
fn another_value_in_the_past_gives_another_future() {
    let rig = calls();
    let frame = rig.run_to_the_mistake();
    let edit = Edit::Register {
        hart: 0,
        index: 0,
        value: 9,
    };
    rig.send([Command::Stops(Stops::default())]);
    rig.send([Command::Branch {
        run: frame.run,
        position: frame.state.position(),
        change: Some(Change::Edit(edit)),
        start: true,
    }]);
    let other = rig.until(|f| f.run != frame.run && f.status == Status::Halted(30));
    assert_eq!(other.console.tail(100), "1 5 14 30\n");
    assert_eq!(other.runs.len(), 2);
    // The first run is as it was, and goes on to its own end.
    rig.send([Command::Switch(frame.run)]);
    let first = rig.until(|f| f.run == frame.run);
    assert_eq!(first.state.position(), frame.state.position());
    assert_eq!(first.state.register(0), 10);
    rig.send([Command::Run]);
    let first = rig.until(|f| f.run == frame.run && f.status == Status::Halted(31));
    assert_eq!(first.console.tail(100), "1 5 15 31\n");
}

#[test]
fn the_level_of_a_hart_has_its_name() {
    let rig = calls();
    let frame = rig.run_to("process");
    assert_eq!(frame.state.level_of(0), 0);
    assert_eq!(Machine::level_name(frame.state.level_of(0)), "EL0");
    let frame = rig.run_to("add");
    assert!(rig.is_in("add", frame.state.pc()));
    assert_eq!(Machine::level_name(frame.state.level_of(0)), "EL1");
}

#[test]
fn what_the_board_cannot_take_is_refused() {
    let key = Input::Key {
        code: 1,
        down: true,
    };
    for input in [key, Input::Interrupt { spi: 64 }, Input::Answer(1)] {
        let rig = calls();
        rig.send([Command::Send(input)]);
        rig.until(|f| f.refusal.is_some());
    }
    let rig = calls();
    rig.send([Command::Send(Input::Interrupt { spi: 1 })]);
    let frame = rig.until(|f| f.generation > 0);
    assert_eq!(frame.refusal, None);
}

#[test]
fn a_step_back_crosses_from_one_hart_to_the_other() {
    let rig = rig("kernel", KERNEL, Some(DISK), 2);
    let frame = rig.session.frame();
    assert_eq!(frame.state.harts(), 2);
    // The other hart is off until the first one starts it, which takes long.
    assert_eq!(frame.state.idle_of(1), Some(Idle::Off));
    rig.send([Command::Speed(Speed::Unlimited), Command::Run]);
    rig.until(|f| f.state.idle_of(1) != Some(Idle::Off));
    rig.send([Command::Pause]);
    rig.until(|f| f.status == Status::Paused(Cause::Asked));
    rig.send([Command::Move(1, Move::Step)]);
    let frame = rig.until(|f| f.status == Status::Paused(Cause::Asked) && f.ended_with.0 == 1);
    assert_eq!(frame.ended_with, (1, 1));
    let position = frame.state.position();
    let past = past(&rig);
    // The last step was one of hart 1.
    let here = ask(&past, &frame, Question::At(position - 1));
    assert_eq!(here.state.hart(), 1);
    assert_eq!(here.next.as_ref().unwrap().hart, 1);
    // Hart 0 is found where it was before its last step, which is further back:
    // the steps in between were those of hart 1.
    let own = ask(&past, &frame, Question::MoveBack(0, Move::Step, position));
    assert!(own.state.position() < position - 1);
    assert_eq!(own.next.as_ref().unwrap().hart, 0);
    assert_eq!(own.state.hart(), 0);
    let after = ask(&past, &frame, Question::At(own.state.position() + 1));
    assert_eq!(after.state.hart(), 1);
}
