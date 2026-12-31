use super::*;
use lemu::riscv::{Input, Machine};
use lemu::{
    Program,
    history::{Accesses, Breakpoints, Watch},
    riscv::{Board, Config, RAM_BASE},
};

type Session = super::Session<Machine>;
type Frame = super::Frame<Machine>;
type Command = super::Command<Machine>;

const PORT: u32 = 0x1000_02b7; // lui t0, 0x10000
const LOOP: u32 = 0x0000_006f; // j .
const EBREAK: u32 = 0x0010_0073;

/// Counts in t1 forever: `addi t1, t1, 1` and a jump back to it.
const COUNT: [u32; 2] = [0x0013_0313, 0xffdf_f06f];
/// Prints x forever.
const CHATTER: [u32; 4] = [PORT, 0x0780_0313, 0x0062_8023, 0xffdf_f06f];
/// Reads a number and ends with it.
const ASK: [u32; 3] = [PORT, 0x0002_a503, EBREAK];

/// The machine whose port and EBREAK the programs above rely on.
fn basic() -> Config {
    Board::find("basic").unwrap().config()
}

struct Rig {
    session: Session,
    changed: Receiver<()>,
}

fn rig(config: Config, program: &[u32]) -> Rig {
    let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    let program = Program::flat("test", &image, RAM_BASE).unwrap();
    let machine = program.machine_with(config).unwrap();
    let (notify, changed) = channel();
    let session = Session::start(Execution::new(machine), program.symbols, move || {
        notify.send(()).ok();
    });
    Rig {
        session: session.unwrap(),
        changed,
    }
}

impl Rig {
    /// Waits for a frame that satisfies `condition`.
    fn until(&self, condition: impl Fn(&Frame) -> bool) -> Arc<Frame> {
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

    fn status(&self, status: Status) -> Arc<Frame> {
        self.until(|frame| frame.status == status)
    }

    fn send(&self, commands: impl IntoIterator<Item = Command>) {
        commands.into_iter().for_each(|c| self.session.send(c));
    }
}

#[test]
fn nothing_runs_until_it_is_asked_to() {
    let rig = rig(basic(), &COUNT);
    std::thread::sleep(Duration::from_millis(30));
    let frame = rig.session.frame();
    assert_eq!(frame.status, Status::Paused(Cause::Start));
    assert_eq!((frame.state.position(), frame.state.pc()), (0, RAM_BASE));
}

#[test]
fn an_endless_program_is_watched_and_paused_at_once() {
    let rig = rig(basic(), &COUNT);
    rig.send([Command::Run]);
    let first = rig.until(|f| f.state.position() > 1000);
    let later = rig.until(|f| f.state.position() > first.state.position() && f.rate > 0.);
    assert_eq!(later.status, Status::Running);

    let asked = Instant::now();
    rig.send([Command::Pause]);
    let paused = rig.status(Status::Paused(Cause::Asked));
    assert!(asked.elapsed() < Duration::from_millis(100));
    std::thread::sleep(Duration::from_millis(30));
    let frame = rig.session.frame();
    assert_eq!(frame.state.position(), paused.state.position());
    // What was shown is one instant, not a mixture.
    let counted = frame.state.register(6);
    assert_eq!(counted, frame.state.position().div_ceil(2) & 0xffff_ffff);
}

#[test]
fn endless_printing_keeps_only_the_end() {
    let rig = rig(basic(), &CHATTER);
    rig.send([Command::Run]);
    let frame = rig.until(|f| f.console.is_cut());
    assert_eq!(frame.console.tail(4), "xxxx");
    rig.send([Command::Pause]);
    rig.status(Status::Paused(Cause::Asked));
}

#[test]
fn a_waiting_program_goes_on_when_the_number_arrives() {
    let rig = rig(basic(), &ASK);
    let wait = Wait::Answer {
        addr: 0x1000_0000,
        size: 4,
    };
    rig.send([Command::Run]);
    rig.status(Status::Waiting {
        wait,
        resumes: true,
    });
    rig.send([Command::Send(Input::Answer(42))]);
    rig.status(Status::Halted(42));

    // After stepping there, an answer leaves the next move to the person.
    rig.send([Command::Reset, Command::Step(1)]);
    rig.until(|f| f.state.position() == 1);
    rig.send([Command::Step(1)]);
    rig.status(Status::Waiting {
        wait,
        resumes: false,
    });
    rig.send([Command::Send(Input::Answer(7))]);
    let ready = rig.status(Status::Paused(Cause::Asked));
    assert_eq!(ready.state.position(), 1);
    rig.send([Command::Step(1)]);
    assert_eq!(rig.until(|f| f.state.position() == 2).state.register(10), 7);
}

#[test]
fn an_ended_program_is_run_again_only_after_a_reset() {
    let rig = rig(basic(), &[EBREAK]);
    rig.send([Command::Run]);
    rig.status(Status::Halted(0));
    rig.send([Command::Run]);
    rig.until(|f| f.refusal.is_some());
    rig.send([Command::Reset]);
    let frame = rig.status(Status::Paused(Cause::Start));
    assert_eq!((frame.state.position(), &frame.refusal), (0, &None));
}

#[test]
fn breakpoints_stop_every_time_and_are_left_again() {
    let rig = rig(basic(), &COUNT);
    let stops = Breakpoints {
        code: [RAM_BASE].into(),
        ..Breakpoints::default()
    };
    // The machine already stands there, so the first stop is the next visit.
    rig.send([Command::Stops(stops.into()), Command::Run]);
    let met = Status::Paused(Cause::Breakpoint);
    assert_eq!(rig.status(met.clone()).state.position(), 2);
    rig.send([Command::Run]);
    let frame = rig.until(|f| f.state.position() == 4);
    assert_eq!(frame.status, met);
}

#[test]
fn a_store_to_a_watched_address_stops_after_it() {
    let program = [
        0x8000_12b7, // lui t0, 0x80001
        0x0070_0313, // li t1, 7
        0x0062_a223, // sw t1, 4(t0)
        LOOP,
    ];
    let rig = rig(basic(), &program);
    let watch = |addr, size| Watch {
        addr,
        size,
        accesses: Accesses::Writes,
    };
    let stops = Breakpoints {
        watches: vec![watch(0x8000_1000, 4), watch(0x8000_1006, 1)],
        ..Breakpoints::default()
    };
    rig.send([Command::Stops(stops.into()), Command::Run]);
    let frame = rig.until(|f| matches!(f.status, Status::Paused(Cause::Watched(..))));
    let Status::Paused(Cause::Watched(access, _)) = frame.status else {
        unreachable!()
    };
    assert_eq!((access.addr, access.value), (0x8000_1004, 7));
    assert_eq!(frame.state.position(), 3);
}

#[test]
fn running_to_an_address_and_changing_the_present() {
    let rig = rig(basic(), &[COUNT[0], LOOP]);
    let mut target = Stops::default();
    target.toggle(RAM_BASE + 4, None);
    rig.send([Command::RunTo(target)]);
    let frame = rig.status(Status::Paused(Cause::Asked));
    assert_eq!(frame.state.pc(), RAM_BASE + 4);
    rig.send([
        Command::Edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 99,
        }),
        Command::Edit(Edit::Memory {
            addr: RAM_BASE + 4,
            bytes: EBREAK.to_le_bytes().into(),
        }),
        Command::Edit(Edit::Register {
            hart: 0,
            index: 10,
            value: 5,
        }),
        Command::Run,
    ]);
    assert_eq!(rig.status(Status::Halted(5)).state.register(6), 99);
    rig.send([Command::Edit(Edit::Memory {
        addr: 0x10,
        bytes: vec![1],
    })]);
    rig.until(|f| f.refusal.is_some());
    // Reset undoes edits: they belong to the run, not to the program.
    rig.send([Command::Reset, Command::Run]);
    rig.until(|f| f.state.position() > 1000 && f.state.register(6) == 1);
}

#[test]
fn a_slow_speed_is_kept_and_can_be_raised_midway() {
    let rig = rig(basic(), &COUNT);
    rig.send([Command::Speed(Speed::Steps(50.)), Command::Run]);
    std::thread::sleep(Duration::from_millis(200));
    let position = rig.session.frame().state.position();
    assert!((1..=20).contains(&position), "{position}");
    rig.send([Command::Speed(Speed::Unlimited)]);
    rig.until(|f| f.state.position() > 100_000);
}

#[test]
fn a_machine_with_a_screen_starts_in_real_time() {
    let rig = rig(Config::nemu(), &COUNT);
    let began = Instant::now();
    rig.send([Command::Run]);
    let frame = rig.until(|f| f.state.position() >= 10_000_000);
    // 100 million steps are one second of this machine.
    let guest = frame.state.position() as f64 / 1e8;
    assert!(began.elapsed().as_secs_f64() > guest * 0.8);
}

#[test]
fn dropping_a_session_ends_its_thread() {
    for running in [false, true] {
        let rig = rig(basic(), &CHATTER);
        if running {
            rig.send([Command::Run]);
            rig.until(|f| f.state.position() > 1000);
        }
        drop(rig.session);
        // The thread owns the other end, so this fails once it is gone.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(
            rig.changed.recv_timeout(Duration::from_millis(50)),
            Err(RecvTimeoutError::Disconnected)
        ) {
            assert!(Instant::now() < deadline);
        }
    }
}

#[test]
fn what_a_machine_cannot_receive_is_refused() {
    let key = Input::Key {
        code: 1,
        down: true,
    };
    for input in [
        Input::Serial(b'a'),
        key,
        Input::Interrupt { hart: 0, cause: 5 },
    ] {
        let rig = rig(basic(), &COUNT);
        rig.send([Command::Send(input)]);
        rig.until(|f| f.refusal.is_some());
    }
}

#[test]
fn an_ended_program_stays_ended_unless_it_is_moved() {
    let rig = rig(basic(), &[EBREAK, LOOP]);
    rig.send([Command::Run]);
    rig.status(Status::Halted(0));
    rig.send([Command::Edit(Edit::Register {
        hart: 0,
        index: 10,
        value: 3,
    })]);
    let frame = rig.until(|f| f.state.register(10) == 3);
    assert_eq!(frame.status, Status::Halted(0));
    rig.send([Command::Edit(Edit::Pc {
        hart: 0,
        value: RAM_BASE + 4,
    })]);
    rig.status(Status::Paused(Cause::Asked));
    rig.send([Command::Run]);
    rig.until(|f| f.status == Status::Running && f.state.position() > 1000);
}

#[test]
fn a_machine_that_sleeps_keeps_real_time_too() {
    // Sleeps for a tenth of a second and counts in t1, forever.
    let program = [
        0x0200_42b7, // lui t0, 0x2004
        0x0010_03b7, // lui t2, 0x100
        0xfff0_0513, // li a0, -1
        0x3045_1073, // csrw mie, a0
        0x0000_0e13, // li t3, 0
        0x007e_0e33, // loop: add t3, t3, t2
        0x01c2_a023, // sw t3, 0(t0)
        0x0002_a223, // sw zero, 4(t0)
        0x1050_0073, // wfi
        0x0013_0313, // addi t1, t1, 1
        0xfedf_f06f, // j loop
    ];
    let rig = rig(basic(), &program);
    rig.send([Command::Speed(Speed::Real(1.)), Command::Run]);
    let first = rig.until(|f| f.state.register(6) >= 1);
    let since = Instant::now();
    let later = rig.until(|f| f.state.register(6) >= first.state.register(6) + 3);
    // 0x100000 ticks of 100 ns each time.
    let slept = later.state.register(6) - first.state.register(6);
    let wanted = slept as f64 * 0.1048;
    let took = since.elapsed().as_secs_f64();
    assert!(took > wanted - 0.06, "{slept} sleeps in {took} s");
    assert_eq!(later.status, Status::Running);
}

#[test]
fn a_branch_becomes_the_present_and_its_parent_stays() {
    let rig = rig(basic(), &COUNT);
    rig.send([Command::Step(1000)]);
    let parent = rig.until(|f| f.state.position() == 1000);
    rig.send([Command::Branch {
        run: parent.run,
        position: 500,
        change: Some(Change::Edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 0,
        })),
        start: false,
    }]);
    let branch = rig.until(|f| f.run != parent.run);
    assert_eq!(
        (branch.state.position(), branch.state.register(6)),
        (500, 0)
    );
    assert_eq!(branch.status, Status::Paused(Cause::Asked));
    let runs: Vec<_> = branch.runs.iter().map(|r| (r.id, r.parent)).collect();
    assert_eq!(runs, [(0, None), (1, Some((0, 500)))]);
    assert_eq!(branch.runs[0].recording.end(), 1000);

    // Both can go on, and neither notices the other.
    rig.send([Command::Step(500)]);
    let end = rig.until(|f| f.state.position() == 1000);
    assert_eq!(end.state.register(6), 250);
    rig.send([Command::Switch(0), Command::Step(10)]);
    let back = rig.until(|f| f.run == 0 && f.state.position() == 1010);
    assert_eq!(back.state.register(6), 505);

    // A parent stays as long as it has branches, and so does the present.
    rig.send([Command::Discard(0)]);
    rig.until(|f| f.refusal.is_some());
    rig.send([Command::Rename(1, "zero".into())]);
    assert_eq!(rig.until(|f| f.runs[1].name == "zero").runs.len(), 2);
    rig.send([Command::Discard(1)]);
    rig.until(|f| f.runs.len() == 1);
}

#[test]
fn a_branch_with_another_answer_runs_at_once() {
    let rig = rig(basic(), &ASK);
    rig.send([Command::Run]);
    rig.until(|f| matches!(f.status, Status::Waiting { .. }));
    rig.send([Command::Send(Input::Answer(1))]);
    rig.status(Status::Halted(1));
    rig.send([Command::Branch {
        run: 0,
        position: 1,
        change: Some(Change::Answer(2)),
        start: true,
    }]);
    let frame = rig.status(Status::Halted(2));
    assert_eq!(frame.runs[0].status, Status::Halted(1));
    // Without a change it asks again, unless the old answer is wanted.
    rig.send([Command::Branch {
        run: 0,
        position: 0,
        change: None,
        start: true,
    }]);
    let waits = |f: &Frame| f.run == 2 && matches!(f.status, Status::Waiting { .. });
    assert_eq!(rig.until(waits).runs[2].dropped, Some(1));
    rig.send([
        Command::Branch {
            run: 0,
            position: 0,
            change: None,
            start: false,
        },
        Command::KeepInputs,
        Command::Run,
    ]);
    rig.until(|f| f.run == 3 && f.status == Status::Halted(1));
}

/// Inputs that arrived in a run, by position.
fn inputs(frame: &Frame, run: usize) -> Vec<(u64, Input)> {
    let events = frame.runs[run].recording.events().iter();
    let inputs = events.filter_map(|(at, event)| match event {
        Event::Input(input) => Some((*at, *input)),
        _ => None,
    });
    inputs.collect()
}

fn branch(position: u64, change: Option<Change>) -> Command {
    Command::Branch {
        run: 0,
        position,
        change,
        start: false,
    }
}

#[test]
fn typing_in_a_branch_is_not_mixed_with_what_was_typed_later() {
    let rig = rig(Config::nemu(), &COUNT);
    let (a, b, z) = (
        Input::Serial(b'a'),
        Input::Serial(b'b'),
        Input::Serial(b'z'),
    );
    rig.send([Command::Step(100)]);
    rig.until(|f| f.state.position() == 100);
    rig.send([
        Command::Send(a),
        Command::Send(Input::Interrupt { hart: 0, cause: 11 }),
    ]);
    rig.until(|f| inputs(f, 0).len() == 2);
    let interrupt = inputs(&rig.session.frame(), 0)[1];
    rig.send([Command::Step(100)]);
    rig.until(|f| f.state.position() == 200);
    rig.send([Command::Send(b), Command::Step(100)]);
    rig.until(|f| f.state.position() == 300);

    // Made to do something else in.
    rig.send([branch(50, None), Command::Step(250)]);
    let explored = rig.until(|f| f.run == 1 && f.state.position() == 300);
    assert_eq!(inputs(&explored, 1), [interrupt]);
    assert_eq!(explored.runs[1].dropped, Some(0));

    // Made to see what one change does, until somebody types.
    let edit = Change::Edit(Edit::Register {
        hart: 0,
        index: 6,
        value: 0,
    });
    rig.send([branch(150, Some(edit))]);
    let changed = rig.until(|f| f.run == 2);
    assert_eq!((changed.runs[2].coming, changed.runs[2].dropped), (1, None));
    rig.send([Command::Send(z)]);
    let typed = rig.until(|f| f.runs[2].coming == 0);
    assert_eq!(typed.runs[2].dropped, Some(1));
    rig.send([Command::KeepInputs]);
    let kept = rig.until(|f| f.runs[2].coming == 1);
    assert_eq!(kept.runs[2].dropped, None);
    rig.send([Command::Step(100)]);
    let end = rig.until(|f| f.run == 2 && f.state.position() == 250);
    let expected = [(100, a), interrupt, (150, z), (200, b)];
    assert_eq!(inputs(&end, 2), expected);
}

#[test]
fn a_key_that_is_down_goes_up_in_a_branch() {
    let rig = rig(Config::nemu(), &COUNT);
    let key = |code, down| Input::Key { code, down };
    let mut at = 0;
    for (code, down) in [(1, true), (1, false), (1, true), (1, false)] {
        at += 100;
        rig.send([Command::Step(100)]);
        rig.until(|f| f.state.position() == at);
        rig.send([Command::Send(key(code, down))]);
    }
    rig.until(|f| inputs(f, 0).len() == 4);
    // The key was held here. Letting go of it is all that is left.
    rig.send([branch(150, None)]);
    let frame = rig.until(|f| f.run == 1);
    assert_eq!((frame.runs[1].coming, frame.runs[1].dropped), (1, Some(2)));
    // Whoever presses a key has the keyboard, and does not hold the other.
    rig.send([Command::Send(key(2, true))]);
    let frame = rig.until(|f| inputs(f, 1).len() == 3);
    let expected = [
        (100, key(1, true)),
        (150, key(1, false)),
        (150, key(2, true)),
    ];
    assert_eq!(inputs(&frame, 1), expected);
    assert_eq!(frame.runs[1].coming, 0);
}

#[test]
fn answers_that_came_with_a_program_stay_in_its_branches() {
    let image: Vec<u8> = ASK.iter().flat_map(|i| i.to_le_bytes()).collect();
    let program = Program::flat("test", &image, RAM_BASE).unwrap();
    let mut execution = Execution::new(program.machine_with(basic()).unwrap());
    assert!(execution.provide(Input::Answer(7)));
    let (notify, changed) = channel();
    let session = Session::start(execution, program.symbols, move || {
        notify.send(()).ok();
    });
    let rig = Rig {
        session: session.unwrap(),
        changed,
    };
    rig.send([Command::Run]);
    rig.status(Status::Halted(7));
    rig.send([branch(0, None), Command::Run]);
    let frame = rig.until(|f| f.run == 1 && f.status == Status::Halted(7));
    assert_eq!(frame.runs[1].dropped, None);
}

#[test]
fn a_machine_whose_thread_died_does_not_look_alive() {
    let program = Program::flat("test", &0x0000_006f_u32.to_le_bytes(), RAM_BASE).unwrap();
    let machine = program.machine_with(basic()).unwrap();
    let session = Session::start(Execution::new(machine), program.symbols, || {
        panic!("on purpose")
    })
    .unwrap();
    session.send(Command::Run);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !matches!(session.frame().status, Status::Fault { .. }) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    session.send(Command::Pause);
}

/// Calls a function that counts to 1000 and then ends.
const CALL: [u32; 7] = [
    0x00c0_00ef, // jal ra, .+12
    0x0070_0513, // li a0, 7
    EBREAK,
    0x3e80_0313, // li t1, 1000
    0xfff3_0313, // addi t1, t1, -1
    0xfe03_1ee3, // bnez t1, .-4
    0x0000_8067, // ret
];

#[test]
fn calls_are_stepped_over_and_out_of() {
    let rig = rig(basic(), &CALL);
    rig.send([Command::Move(0, Move::Over)]);
    let over = rig.until(|f| f.state.position() > 0 && f.status == Status::Paused(Cause::Asked));
    assert_eq!((over.state.pc(), over.state.register(6)), (RAM_BASE + 4, 0));

    rig.send([Command::Reset, Command::Step(3)]);
    rig.until(|f| f.state.position() == 3);
    rig.send([Command::Move(0, Move::Out)]);
    rig.until(|f| f.state.pc() == RAM_BASE + 4 && f.status == Status::Paused(Cause::Asked));

    // What stops a run stops this, too.
    let inside = Breakpoints {
        code: [RAM_BASE + 24].into(),
        ..Breakpoints::default()
    };
    rig.send([
        Command::Reset,
        Command::Stops(inside.into()),
        Command::Move(0, Move::Over),
    ]);
    let hit = rig.status(Status::Paused(Cause::Breakpoint));
    assert_eq!(hit.state.pc(), RAM_BASE + 24);
}

#[test]
fn a_run_that_is_left_shows_its_whole_past() {
    let rig = rig(basic(), &COUNT);
    rig.send([Command::Run]);
    let now = rig.until(|f| f.state.position() > 1000).state.position();
    let key = Input::Interrupt { hart: 0, cause: 11 };
    rig.send([
        Command::Send(key),
        Command::Branch {
            run: 0,
            position: now,
            change: None,
            start: false,
        },
    ]);
    let shown = rig.until(|f| f.run == 1).runs[0].recording.clone();
    rig.send([Command::Switch(0)]);
    let back = rig.until(|f| f.run == 0);
    assert_eq!(shown.end(), back.state.position());
    assert_eq!(
        shown.events().last(),
        Some(&(shown.end(), lemu::history::Event::Input(key)))
    );
}

#[test]
fn choosing_the_present_run_leaves_it_running() {
    let rig = rig(basic(), &COUNT);
    rig.send([
        Command::Run,
        Command::Switch(0),
        Command::Rename(0, "a".into()),
    ]);
    let frame = rig.until(|f| f.runs[0].name == "a" && f.state.position() > 0);
    assert_eq!(frame.status, Status::Running);
}

#[test]
fn branches_of_a_reset_run_stand_alone() {
    let rig = rig(basic(), &COUNT);
    rig.send([Command::Step(1000)]);
    rig.until(|f| f.state.position() == 1000);
    let branch = Command::Branch {
        run: 0,
        position: 500,
        change: None,
        start: false,
    };
    rig.send([branch, Command::Switch(0), Command::Reset]);
    let reset = rig.until(|f| f.run == 0 && f.state.position() == 0);
    assert_eq!(reset.runs[1].parent, None);
    assert_eq!(reset.runs[1].recording.end(), 500);
    rig.send([Command::Switch(1), Command::Discard(0)]);
    rig.until(|f| f.runs.len() == 1 && f.run == 1);
}

#[test]
fn stops_and_steps_survive_what_arrives_between_slices() {
    // Calls a function that counts down for 16 million steps.
    let program = [
        0x0080_00ef, // jal ra, .+8
        LOOP,
        0x0080_0337, // lui t1, 0x800
        0xfff3_0313, // addi t1, t1, -1
        0xfe03_1ee3, // bnez t1, .-4
        0x0000_8067, // ret
    ];
    for (code, end) in [(RAM_BASE + 4, 1 << 24), (RAM_BASE + 20, (1 << 24) - 1)] {
        let rig = rig(basic(), &program);
        let stops = || {
            Command::Stops(
                Breakpoints {
                    code: [code].into(),
                    ..Breakpoints::default()
                }
                .into(),
            )
        };
        rig.send([stops(), Command::Move(0, Move::Over)]);
        let ended = |f: &Frame| f.state.position() > 0 && f.status != Status::Running;
        while !ended(&rig.session.frame()) {
            rig.send([
                stops(),
                Command::Edit(Edit::Register {
                    hart: 0,
                    index: 20,
                    value: 1,
                }),
            ]);
            std::thread::sleep(Duration::from_micros(200));
        }
        let frame = rig.session.frame();
        assert_eq!((frame.state.pc(), frame.state.position()), (code, end + 3));
    }
}

#[test]
fn input_reaches_a_machine_that_is_ahead_of_the_clock() {
    let rig = rig(Config::nemu(), &COUNT);
    // After its head start it would wait for hours.
    rig.send([Command::Speed(Speed::Real(1e-7)), Command::Run]);
    let mut stands = rig.until(|f| f.state.position() > 0).state.position();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let now = rig.session.frame().state.position();
        if now == stands {
            break;
        }
        stands = now;
    }
    rig.send([Command::Send(Input::Serial(b'a'))]);
    rig.until(|f| f.state.position() > stands);
}

#[deny(clippy::disallowed_methods)]
mod several_harts {
    use super::*;

    /// Hart 0 counts in t1, hart 1 counts in memory, and hart 2 sleeps for good.
    const THREE: [u32; 11] = [
        0xf140_2573, // csrr a0, mhartid
        0x0005_0c63, // beqz a0, .+24
        0xfff5_0513, // addi a0, a0, -1
        0x0005_1c63, // bnez a0, .+24
        0x0000_0297, // auipc t0, 0
        0x1062_a023, // sw t1, 256(t0)
        0xff9f_f06f, // j .-8, not reached by hart 0
        0x0013_0313, // addi t1, t1, 1
        0xffdf_f06f, // j .-4
        0x1050_0073, // wfi
        0xffdf_f06f, // j .-4
    ];

    fn three() -> Rig {
        rig(
            Config {
                harts: 3,
                ..basic()
            },
            &THREE,
        )
    }

    #[test]
    fn a_hart_is_moved_and_the_others_take_their_turns() {
        let rig = three();
        let before = rig.session.frame().ended_with.0;
        rig.send([Command::Move(1, Move::Step)]);
        let frame = rig.until(|f| f.ended_with.0 > before);
        assert_eq!(frame.status, Status::Paused(Cause::Asked));
        assert_eq!(frame.ended_with.1, 1);
        // Hart 0 had its turn before, and hart 1 has made its first step.
        assert!(frame.state.position() > 1);
        assert_eq!(frame.state.pc_of(1), RAM_BASE + 4);
        rig.send([Command::Move(0, Move::Step)]);
        let next = rig.until(|f| f.ended_with.0 > frame.ended_with.0);
        assert_eq!(next.ended_with.1, 0);
        assert!(next.state.position() > frame.state.position() + 1);
    }

    #[test]
    fn a_hart_that_sleeps_is_given_up() {
        let rig = three();
        rig.send([Command::Speed(Speed::Unlimited), Command::Step(3000)]);
        let frame = rig.until(|f| f.state.position() == 3000 && f.state.is_asleep(2));
        rig.send([Command::Move(2, Move::Step)]);
        let given_up = rig.status(Status::Paused(Cause::Idle(2)));
        assert_eq!(given_up.state.position(), 3000 + PATIENCE);
        // Whoever asked still looks at that hart.
        assert_eq!(given_up.ended_with, frame.ended_with);
    }

    #[test]
    fn a_stop_names_the_hart_that_caused_it() {
        let rig = three();
        let stored = RAM_BASE + 16;
        let mut count = rig.session.frame().ended_with.0;
        for (code, hart) in [(stored, 1), (RAM_BASE + 28, 0), (RAM_BASE + 36, 2)] {
            let places = Breakpoints {
                code: [code].into(),
                ..Breakpoints::default()
            };
            rig.send([Command::Reset, Command::Stops(places.into()), Command::Run]);
            let frame = rig.until(|f| f.ended_with.0 > count);
            assert_eq!(frame.status, Status::Paused(Cause::Breakpoint));
            assert_eq!(frame.ended_with.1, hart);
            assert_eq!(frame.state.pc_of(hart), code);
            count = frame.ended_with.0;
        }
        // A turn may end right after the store that is watched.
        let watch = Watch {
            addr: stored + 256,
            size: 4,
            accesses: Accesses::Writes,
        };
        let places = Breakpoints {
            watches: vec![watch],
            ..Breakpoints::default()
        };
        rig.send([Command::Reset, Command::Stops(places.into())]);
        let mut others = 0;
        for _ in 0..200 {
            rig.send([Command::Run]);
            let frame = rig.until(|f| f.ended_with.0 > count);
            assert!(matches!(frame.status, Status::Paused(Cause::Watched(..))));
            assert_eq!(frame.ended_with.1, 1);
            others += u32::from(frame.state.hart() != 1);
            count = frame.ended_with.0;
        }
        assert!(others > 0, "the last step of a turn was never the store");
    }

    #[test]
    fn a_step_does_not_wait_for_the_turns_of_others() {
        let rig = three();
        let before = rig.session.frame().ended_with.0;
        // The first turn has some 300 steps, which would take half a minute.
        rig.send([
            Command::Speed(Speed::Steps(10.)),
            Command::Move(1, Move::Step),
        ]);
        let asked = Instant::now();
        rig.until(|f| f.ended_with.0 > before);
        assert!(asked.elapsed() < Duration::from_secs(5));
    }
}
