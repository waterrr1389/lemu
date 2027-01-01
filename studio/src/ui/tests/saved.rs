//! Opening runs that `lemu run --save` wrote.

use super::*;
use core::prelude::v1::test;
use lemu::{Saved, history::Execution};

/// Each hart counts in t1; hart 1 begins with what is in memory after the code.
const CODE: [u32; 6] = [
    0xf140_2573, // csrr a0, mhartid
    0x0000_0297, // auipc t0, 0
    0x0142_a303, // lw t1, 20(t0), the word after the code
    0x0013_0313, // addi t1, t1, 1
    0xffdf_f06f, // j .-4
    0,
];
const WORD: u64 = 0x8000_0000 + 24;

fn source(harts: u8) -> lemu::Source {
    lemu::Source {
        name: "count".into(),
        file: CODE.iter().flat_map(|word| word.to_le_bytes()).collect(),
        board: "virt".into(),
        rv64: true,
        memory: Some(64 << 20),
        disk: None,
        initrd: None,
        arguments: None,
        harts,
        turns: lemu::Turns {
            mean: 50,
            seed: Some(7),
        },
    }
}

/// So many steps, with an argument at the beginning and a key in the middle.
fn run(harts: u8, steps: u64) -> Execution<Machine> {
    let mut run = Execution::new(source(harts).machine().unwrap().1);
    let bytes = 1000_u32.to_le_bytes().into();
    run.edit(Edit::Memory { addr: WORD, bytes }).unwrap();
    run.run(steps / 2);
    assert!(run.send(Input::Serial(b'x')));
    run.run(steps - steps / 2);
    run
}

pub(super) struct Folder(PathBuf);

impl Folder {
    pub(super) fn new(name: &str) -> Self {
        let name = format!("lemu-studio-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    pub(super) fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn empty<'a>(cx: &'a mut TestAppContext) -> Rig<'a> {
    cx.executor().allow_parking();
    let window = cx.add_window(|window, cx| Studio::new(Files::default(), window, cx));
    Rig { window, cx }
}

fn wait(rig: &mut Rig, condition: impl Fn(&Studio) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !rig.with(|studio, _| condition(studio)) {
        assert!(Instant::now() < deadline);
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn open_file(rig: &mut Rig, path: &Path) {
    rig.with(|studio, cx| studio.open(Files::from(vec![path.into()]), cx));
    wait(rig, |studio| studio.opening.is_none());
    rig.with(|studio, _| assert_eq!((&studio.failed, &studio.message), (&None, &None)));
}

#[gpui::test]
fn a_saved_run_is_opened_where_it_was_saved(cx: &mut TestAppContext) {
    let folder = Folder::new("opened");
    let mut rig = empty(cx);
    for (harts, position) in [(1, 700), (4, 700), (4, 1000)] {
        let run = run(harts, 1000);
        let saved = Saved::new(source(harts), &run, position);
        let path = folder.file("run.lemu", &saved.to_bytes());
        open_file(&mut rig, &path);
        rig.until(|w| w.state().position() == position && !w.is_asking());
        let expected = run.recording().at(position).unwrap();
        rig.with(|studio, _| {
            let w = studio.workspace();
            assert_eq!((w.board.name, w.source.harts), ("virt", harts));
            assert_eq!(w.state().harts(), harts);
            assert_eq!(w.is_past(), position < 1000);
            assert!(*w.state() == expected);
            assert_eq!(w.hart(), expected.hart());
            assert!(**w.frame.state == *run.machine());
            assert_eq!(w.run().recording.events(), run.recording().events());
            assert_eq!(w.frame.status, Status::Paused(Cause::Asked));
            assert!(!w.run().samples.points().is_empty());
            // The file has all of it.
            assert!(!w.has_work());
        });
        // It runs on, and that is no loss either.
        rig.act(Action::BackToNow);
        rig.with(|studio, _| studio.workspace().send(Command::Step(500)));
        rig.until(|w| w.frame.state.position() == 1500 && !w.is_running());
        let mut on = run.machine().clone();
        on.run(500);
        rig.with(|studio, _| {
            assert!(**studio.workspace().frame.state == on);
            assert!(!studio.workspace().has_work());
            studio.workspace().send(Command::Send(Input::Serial(b'y')));
        });
        rig.until(|w| w.has_work());
        rig.with(|studio, _| studio.workspace = None);
    }
}

#[gpui::test]
fn a_reset_starts_the_program_of_a_saved_run_again(cx: &mut TestAppContext) {
    let folder = Folder::new("reset");
    let mut rig = empty(cx);
    let saved = Saved::new(source(4), &run(4, 1000), 1000);
    open_file(&mut rig, &folder.file("run.lemu", &saved.to_bytes()));
    rig.act(Action::Reset);
    rig.until(|w| w.frame.status == Status::Paused(Cause::Start));
    // With its argument, which came first, but without the key.
    let mut machine = run(4, 1000).recording().at(0).unwrap();
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.run().recording.events().len(), 1);
        assert!(**w.frame.state == machine);
        assert!(!w.has_work());
        w.send(Command::Step(300));
    });
    rig.until(|w| w.frame.state.position() == 300);
    // The harts take the same turns.
    machine.run(300);
    rig.with(|studio, _| assert!(**studio.workspace().frame.state == machine));
}

#[gpui::test]
fn the_program_of_a_saved_run_begins_anew_on_another_machine(cx: &mut TestAppContext) {
    let folder = Folder::new("machine");
    let mut rig = empty(cx);
    let mut old = Execution::new(source(4).machine::<Machine>().unwrap().1);
    // Hart 3 will not be there.
    let register = Edit::Register {
        hart: 3,
        index: 6,
        value: 5,
    };
    old.edit(register).unwrap();
    let argument = Edit::Memory {
        addr: WORD,
        bytes: 1000_u32.to_le_bytes().into(),
    };
    old.edit(argument.clone()).unwrap();
    old.run(1000);
    let saved = folder.file("run.lemu", &Saved::new(source(4), &old, 1000).to_bytes());
    for board in ["virt", "basic"] {
        open_file(&mut rig, &saved);
        rig.with(|studio, cx| {
            let mut source = studio.workspace().source.clone();
            source.harts = 2;
            studio.open_source(source, Board::find(board), cx);
        });
        wait(&mut rig, |studio| studio.opening.is_none());
        let same = board == "virt";
        let new = lemu::Source {
            board: board.into(),
            memory: source(2).memory.filter(|_| same),
            ..source(2)
        };
        let mut new = Execution::new(new.machine().unwrap().1);
        if same {
            new.edit(argument.clone()).unwrap();
        }
        rig.with(|studio, _| {
            assert_eq!(studio.message, None);
            assert!(**studio.workspace().frame.state == *new.machine());
            assert!(!studio.workspace().has_work());
        });
    }
}

#[gpui::test]
fn a_saved_run_that_ended_has_its_end_and_its_output(cx: &mut TestAppContext) {
    let folder = Folder::new("ended");
    let mut rig = empty(cx);
    let example = EXAMPLES.iter().find(|e| e.name == "monitor.elf").unwrap();
    let source = lemu::Source {
        name: example.name.into(),
        file: example.file.into(),
        board: example.board.into(),
        ..source(1)
    };
    let source = lemu::Source {
        rv64: false,
        memory: None,
        turns: Default::default(),
        ..source
    };
    let mut run = Execution::new(source.machine::<Machine>().unwrap().1);
    for answer in (example.answers)() {
        assert!(run.provide(Input::Answer(answer)));
    }
    let lemu::Stop::Halted(code) = run.run(1_000_000) else {
        panic!("it ends");
    };
    let saved = Saved::new(source, &run, run.position());
    open_file(&mut rig, &folder.file("end.lemu", &saved.to_bytes()));
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.frame.status, Status::Halted(code));
        assert!(!w.has_work());
        assert_eq!(w.run().recording.output(), run.recording().output());
        assert!(!run.recording().output().is_empty());
        assert!(!studio.can(Action::Run) && studio.can(Action::StepBack));
    });
}

#[gpui::test]
fn what_is_no_whole_run_is_told_and_replaces_nothing(cx: &mut TestAppContext) {
    let folder = Folder::new("damaged");
    let mut rig = empty(cx);
    let bytes = Saved::new(source(2), &run(2, 1000), 0).to_bytes();
    let good = folder.file("good.lemu", &bytes);
    open_file(&mut rig, &good);
    let mut other = bytes.clone();
    *other.last_mut().unwrap() ^= 1;
    for (name, bytes) in [
        ("short.lemu", &bytes[..bytes.len() / 2]),
        ("other.lemu", &other),
    ] {
        let path = folder.file(name, bytes);
        rig.with(|studio, cx| studio.open(Files::from(vec![path]), cx));
        wait(&mut rig, |studio| studio.opening.is_none());
        rig.with(|studio, _| {
            let message = studio.message.take().unwrap();
            assert!(message.starts_with(name), "{message}");
            assert_eq!(studio.workspace().source.name, "good.lemu");
        });
    }
    // It has everything in it, so nothing goes with it.
    let program = folder.file("program.elf", EXAMPLES[0].file);
    let together = Files::from(vec![program, good.clone()]).read();
    assert!(together.err().unwrap().contains("Open it alone"));
    let harts = Files {
        harts: Some(2),
        ..Files::from(vec![good])
    };
    assert!(harts.read().err().unwrap().contains("Open it alone"));
}

#[gpui::test]
fn opening_something_else_ends_a_long_opening(cx: &mut TestAppContext) {
    let folder = Folder::new("long");
    let mut rig = empty(cx);
    let run = run(2, 1000);
    // As a file that asks for days.
    let mut long = Saved::new(source(2), &run, 0);
    long.end = 1 << 50;
    let long = folder.file("long.lemu", &long.to_bytes());
    let short = folder.file("short.lemu", &Saved::new(source(2), &run, 0).to_bytes());
    rig.with(|studio, cx| studio.open(Files::from(vec![long]), cx));
    // On a thread of its own, since the test would run it to its end.
    let repeating = rig.with(|studio, _| studio.repeating.clone());
    let given_up = std::thread::spawn({
        let bytes = std::fs::read(folder.0.join("long.lemu")).unwrap();
        move || {
            let source = Source {
                name: "long.lemu".into(),
                bytes: bytes.into(),
                disk: None,
                initrd: None,
                append: None,
                answers: vec![],
                about: None,
                names: vec![],
                harts: 1,
            };
            Prepared::new(source, None, &repeating).err().unwrap()
        }
    });
    wait_for_progress(&mut rig);
    rig.with(|studio, cx| studio.open(Files::from(vec![short]), cx));
    assert!(given_up.join().unwrap().contains("not opened to its end"));
    wait(&mut rig, |studio| studio.opening.is_none());
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().source.name, "short.lemu");
        assert_eq!(studio.message, None);
    });
}

fn wait_for_progress(rig: &mut Rig) {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let words = rig.with(|studio, _| studio.opening_words().unwrap());
        if words.contains("% of 1,125,899,906,842,624 steps") {
            return;
        }
        assert!(Instant::now() < deadline, "{words}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[gpui::test]
fn the_history_of_a_saved_run_stays_when_it_runs_on(cx: &mut TestAppContext) {
    let folder = Folder::new("samples");
    let mut rig = empty(cx);
    let steps = 60_000_000;
    let saved = Saved::new(source(1), &run(1, steps), steps);
    open_file(&mut rig, &folder.file("run.lemu", &saved.to_bytes()));
    let before = |w: &Workspace| {
        let points = w.run().samples.points();
        points.iter().filter(|point| point.0 < steps).count()
    };
    let opened = rig.with(|studio, _| {
        let w = studio.workspace();
        w.send(Command::Speed(Speed::Unlimited));
        w.send(Command::Step(3_000_000));
        before(w)
    });
    assert!(opened > 5, "{opened}");
    rig.until(|w| w.frame.state.position() == steps + 3_000_000 && !w.is_running());
    rig.with(|studio, _| assert_eq!(before(studio.workspace()), opened));
}

#[gpui::test]
fn a_reset_adds_nothing_to_a_saved_run_that_began_with_a_key(cx: &mut TestAppContext) {
    let folder = Folder::new("key");
    let mut rig = empty(cx);
    let mut run = Execution::new(source(1).machine::<Machine>().unwrap().1);
    assert!(run.send(Input::Serial(b'a')));
    let bytes = 1000_u32.to_le_bytes().into();
    run.edit(Edit::Memory { addr: WORD, bytes }).unwrap();
    run.run(100);
    let saved = Saved::new(source(1), &run, 100);
    open_file(&mut rig, &folder.file("run.lemu", &saved.to_bytes()));
    rig.act(Action::Reset);
    rig.until(|w| w.frame.status == Status::Paused(Cause::Start));
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().run().recording.events().len(), 1);
        assert!(!studio.workspace().has_work());
    });
}
