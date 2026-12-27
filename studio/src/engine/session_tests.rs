use super::*;
use rvbranch::{
    Computer, Config, Machine,
    riscv::{Ebreak, RAM_BASE},
};

const PORT: u32 = 0x1000_02b7; // lui t0, 0x10000
const LOOP: u32 = 0x0000_006f; // j .
const EBREAK: u32 = 0x0010_0073;

/// Counts in t1 forever: `addi t1, t1, 1` and a jump back to it.
const COUNT: [u32; 2] = [0x0013_0313, 0xffdf_f06f];
/// Prints x forever.
const CHATTER: [u32; 4] = [PORT, 0x0780_0313, 0x0062_8023, 0xffdf_f06f];
/// Reads a number and ends with it.
const ASK: [u32; 3] = [PORT, 0x0002_a503, EBREAK];

/// Programs end with EBREAK.
fn config() -> Config {
    Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    }
}

struct Rig {
    session: Session,
    changed: Receiver<()>,
}

fn rig(config: Config, program: &[u32]) -> Rig {
    let mut machine = Machine::new(config).unwrap();
    let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &image));
    let (notify, changed) = channel();
    let session = Session::start(machine, move || {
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
        let deadline = Instant::now() + Duration::from_secs(10);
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
    let rig = rig(config(), &COUNT);
    std::thread::sleep(Duration::from_millis(30));
    let frame = rig.session.frame();
    assert_eq!(frame.status, Status::Paused(Cause::Start));
    assert_eq!((frame.state.position(), frame.state.pc()), (0, RAM_BASE));
}

#[test]
fn an_endless_program_is_watched_and_paused_at_once() {
    let rig = rig(config(), &COUNT);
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
    let rig = rig(config(), &CHATTER);
    rig.send([Command::Run]);
    let frame = rig.until(|f| f.console.is_cut());
    assert_eq!(frame.console.tail(4), "xxxx");
    rig.send([Command::Pause]);
    rig.status(Status::Paused(Cause::Asked));
}

#[test]
fn a_waiting_program_goes_on_when_the_number_arrives() {
    let rig = rig(config(), &ASK);
    let wait = Wait::Answer {
        addr: 0x1000_0000,
        size: 4,
    };
    rig.send([Command::Run]);
    rig.status(Status::Waiting {
        wait,
        resumes: true,
    });
    rig.send([Command::Send(Stimulus::Answer(42))]);
    rig.status(Status::Halted(42));

    // After stepping there, an answer leaves the next move to the person.
    rig.send([Command::Reset, Command::Step(1)]);
    rig.until(|f| f.state.position() == 1);
    rig.send([Command::Step(1)]);
    rig.status(Status::Waiting {
        wait,
        resumes: false,
    });
    rig.send([Command::Send(Stimulus::Answer(7))]);
    let ready = rig.status(Status::Paused(Cause::Asked));
    assert_eq!(ready.state.position(), 1);
    rig.send([Command::Step(1)]);
    assert_eq!(rig.until(|f| f.state.position() == 2).state.register(10), 7);
}

#[test]
fn an_ended_program_is_run_again_only_after_a_reset() {
    let rig = rig(config(), &[EBREAK]);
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
    let rig = rig(config(), &COUNT);
    let stops = Stops {
        breakpoints: [RAM_BASE].into(),
        ..Stops::default()
    };
    // The machine already stands there, so the first stop is the next visit.
    rig.send([Command::Stops(stops), Command::Run]);
    let met = Status::Paused(Cause::Breakpoint(RAM_BASE));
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
    let rig = rig(config(), &program);
    let stops = Stops {
        watched: vec![0x8000_1000..0x8000_1004, 0x8000_1006..0x8000_1007],
        ..Stops::default()
    };
    rig.send([Command::Stops(stops), Command::Run]);
    let frame = rig.until(|f| matches!(f.status, Status::Paused(Cause::Watched(_))));
    let Status::Paused(Cause::Watched(access)) = frame.status else {
        unreachable!()
    };
    assert_eq!((access.addr, access.value), (0x8000_1004, 7));
    assert_eq!(frame.state.position(), 3);
}

#[test]
fn running_to_an_address_and_changing_the_present() {
    let rig = rig(config(), &[COUNT[0], LOOP]);
    rig.send([Command::RunTo(RAM_BASE + 4)]);
    let frame = rig.status(Status::Paused(Cause::Asked));
    assert_eq!(frame.state.pc(), RAM_BASE + 4);
    rig.send([
        Command::Edit(Edit::Register(6, 99)),
        Command::Edit(Edit::Memory(RAM_BASE + 4, EBREAK.to_le_bytes().into())),
        Command::Edit(Edit::Register(10, 5)),
        Command::Run,
    ]);
    assert_eq!(rig.status(Status::Halted(5)).state.register(6), 99);
    rig.send([Command::Edit(Edit::Memory(0x10, vec![1]))]);
    rig.until(|f| f.refusal.is_some());
    // Reset undoes edits: they belong to the run, not to the program.
    rig.send([Command::Reset, Command::Run]);
    rig.until(|f| f.state.position() > 1000 && f.state.register(6) == 1);
}

#[test]
fn a_slow_speed_is_kept_and_can_be_raised_midway() {
    let rig = rig(config(), &COUNT);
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
        let rig = rig(config(), &CHATTER);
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
