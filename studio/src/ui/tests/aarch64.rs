//! Programs for AArch64 in the window. They are opened as the command line
//! opens them: in a window that begins with a machine of the other kind.

use super::*;
use core::prelude::v1::test;
use lemu::{
    Idle, Inspect, Saved, SavedInput,
    aarch64::{self, Machine},
    history::Execution,
    riscv,
};
use lemu_studio::engine::stops::Stops;

type Studio = crate::ui::Studio<Machine>;
type Workspace = crate::ui::Workspace<Machine>;

const PROGRAMS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../crates/lemu/tests/aarch64-programs"
);
const XV6: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../crates/lemu/tests/aarch64-xv6"
);
/// A program for RISC-V.
const OTHER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/demo/breakout.elf");
const X0: Location = Location::Register { hart: 0, index: 0 };

struct Rig<'a> {
    window: AnyWindowHandle,
    cx: &'a mut TestAppContext,
}

/// A window as the program makes it at its start, which opens the files.
fn window(cx: &mut TestAppContext, files: Files) -> AnyWindowHandle {
    cx.executor().allow_parking();
    let opening = cx.update(|cx| {
        let bounds = Bounds::maximized(None, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| first(files, None, window, cx))
    });
    cx.foreground_executor().block_test(opening).unwrap().into()
}

/// Opens files, and waits until the window shows their machine.
fn open<'a>(cx: &'a mut TestAppContext, files: Files) -> Rig<'a> {
    let window = window(cx, files);
    let mut rig = Rig { window, cx };
    rig.wait_for(Rig::is_open);
    rig
}

fn calls<'a>(cx: &'a mut TestAppContext) -> Rig<'a> {
    open(
        cx,
        Files::from(vec![format!("{PROGRAMS}/calls.elf").into()]),
    )
}

/// What `calls.elf` is made from, as the library takes it.
fn calls_source() -> lemu::Source {
    lemu::Source {
        name: "calls.elf".into(),
        file: std::fs::read(format!("{PROGRAMS}/calls.elf")).unwrap(),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: None,
        initrd: None,
        arguments: None,
        harts: 1,
        turns: lemu::Turns::default(),
    }
}

impl Studio {
    fn workspace(&mut self) -> &mut Workspace {
        self.workspace.as_mut().unwrap()
    }
}

impl Drop for Rig<'_> {
    /// Closes the program, as the rig of the other tests does.
    fn drop(&mut self) {
        let close = |root: AnyView, _: &mut Window, cx: &mut App| {
            if let Ok(studio) = root.downcast::<Studio>() {
                studio.update(cx, |studio, _| studio.workspace = None);
            }
        };
        self.window.update(self.cx, close).ok();
    }
}

impl Rig<'_> {
    /// Whether the window has been handed to a Studio for AArch64 that has a
    /// program open.
    fn is_open(&mut self) -> bool {
        let open = |root: AnyView, _: &mut Window, cx: &mut App| {
            let studio = root.downcast::<Studio>().ok();
            studio.is_some_and(|studio| studio.read(cx).workspace.is_some())
        };
        self.window.update(self.cx, open).unwrap()
    }

    /// Lets what goes on in the background go on until `condition` holds.
    fn wait_for(&mut self, condition: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !condition(self) {
            assert!(Instant::now() < deadline);
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut Studio, &mut Context<Studio>) -> R) -> R {
        let with = |root: AnyView, _: &mut Window, cx: &mut App| {
            let studio = root.downcast::<Studio>().ok();
            studio.expect("a Studio for AArch64").update(cx, f)
        };
        self.window.update(self.cx, with).unwrap()
    }

    fn act(&mut self, action: Action) {
        self.with(|studio, cx| studio.act(action, cx));
    }

    /// Takes over what the threads have to show until `condition` holds.
    fn until(&mut self, condition: impl Fn(&Workspace) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !self.with(|studio, cx| {
            studio.refresh(cx);
            condition(studio.workspace())
        }) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    fn press(&mut self, keys: &str) {
        let mut window = gpui::VisualTestContext::from_window(self.window, self.cx);
        window.simulate_keystrokes(keys);
    }

    /// Whether something with this name was drawn.
    fn shows(&mut self, name: &'static str) -> bool {
        let mut window = gpui::VisualTestContext::from_window(self.window, self.cx);
        window.run_until_parked();
        window.debug_bounds(name).is_some()
    }

    /// Runs to the next time that the program is at `name`.
    fn run_to(&mut self, name: &str) {
        let from = self.with(|studio, _| {
            let w = studio.workspace();
            let at = addr(w, name);
            w.change_stops(|stops| {
                *stops = Stops::default();
                stops.toggle(at, None);
            });
            w.frame.state.position()
        });
        self.act(Action::Run);
        self.until(|w| {
            let stopped = w.frame.status == Status::Paused(Cause::Breakpoint);
            stopped && w.frame.state.position() > from
        });
    }

    /// Runs to the third call of `add`, which gets 10 where 9 is right. Gives
    /// back the position.
    fn run_to_the_mistake(&mut self) -> u64 {
        for _ in 0..3 {
            self.run_to("add");
        }
        self.with(|studio, _| {
            let w = studio.workspace();
            assert_eq!(w.on_hart().pc(), addr(w, "add"));
            assert_eq!(w.value(X0), Some(10));
            w.change_stops(|stops| *stops = Stops::default());
            w.state().position()
        })
    }

    /// Waits for the past position that was asked for.
    fn until_past(&mut self) {
        self.until(|w| w.is_past() && !w.is_asking());
    }
}

fn addr(w: &Workspace, name: &str) -> u64 {
    w.symbols.find(name).unwrap().addr
}

/// The function that the hart looked at is in.
fn function(w: &Workspace) -> String {
    let function = w.symbols.function_at(w.on_hart().pc());
    function.map_or(String::new(), |function| function.name.clone())
}

fn registers(machine: &Machine) -> Vec<u64> {
    (0..32).map(|index| machine.register_of(0, index)).collect()
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_machine_is_one_for_its_instruction_set(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.machine_name(), "AArch64 virt");
        assert_eq!(w.source.harts, 1);
    });
    rig.act(Action::ChooseMachine);
    let own: Vec<_> = aarch64::Board::ALL.iter().map(|board| board.name).collect();
    for name in &own {
        assert!(rig.shows(format!("board-{name}").leak()), "{name}");
    }
    // Both instruction sets have a board with the same name.
    let others = riscv::Board::ALL.iter().map(|board| board.name);
    for name in others.filter(|name| !own.contains(name)) {
        assert!(!rig.shows(format!("board-{name}").leak()), "{name}");
    }
    // The one in the menu starts the program again on a machine of its kind.
    rig.with(|studio, cx| {
        let source = studio.workspace().source.clone();
        studio.workspace = None;
        studio.open_source(source, aarch64::Board::find("virt"), cx);
    });
    rig.wait_for(Rig::is_open);
    rig.with(|studio, _| assert_eq!(studio.workspace().machine_name(), "AArch64 virt"));
}

#[gpui::test]
fn a_window_goes_from_one_kind_of_machine_to_the_other_and_back(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    let other = Files::from(vec![OTHER.into()]);
    rig.with(|studio, cx| {
        assert_eq!(studio.recent.len(), 1);
        studio.open(other.clone(), cx);
    });
    // The Studio that the window began with is of the same kind as the one it
    // comes back to. What was opened before goes along.
    let window: WindowHandle<super::Studio> = rig.window.downcast().unwrap();
    let back = |rig: &mut Rig| {
        let read = |studio: &mut super::Studio, _: &mut Window, _: &mut Context<_>| {
            let name = studio.workspace.as_ref().map(|w| w.source.name.clone());
            (name, studio.recent.clone())
        };
        window.update(rig.cx, read).ok()
    };
    rig.wait_for(|rig| back(rig).is_some_and(|(name, _)| name.is_some()));
    let (name, recent) = back(&mut rig).unwrap();
    assert_eq!(name.as_deref(), Some("breakout.elf"));
    assert_eq!(recent.len(), 2);
    assert!(recent[0] == other);
    // And once more to the other kind.
    let calls = Files::from(vec![format!("{PROGRAMS}/calls.elf").into()]);
    window
        .update(rig.cx, |studio, _, cx| studio.open(calls, cx))
        .unwrap();
    rig.wait_for(Rig::is_open);
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().machine_name(), "AArch64 virt");
        assert_eq!(studio.recent.len(), 2);
    });
}

#[gpui::test]
fn names_come_from_further_files(cx: &mut TestAppContext) {
    let calls = format!("{PROGRAMS}/calls.elf");
    let further = format!("{PROGRAMS}/exceptions.elf");
    // A name that only the other file has.
    let only = "causes";
    for option in ["--symbols", "--user-symbols"] {
        let files = Files::from_args([&*calls, option, &*further].map(Into::into)).unwrap();
        let mut rig = open(cx, files);
        rig.with(|studio, _| {
            let w = studio.workspace();
            assert_eq!(w.source.names.len(), 1);
            let programs = w.symbols.programs();
            let found = match programs.first() {
                Some(program) => program.symbols().find(only).is_some(),
                None => w.symbols.find(only).is_some(),
            };
            assert_eq!(
                (programs.len(), found),
                (usize::from(option != "--symbols"), true)
            );
        });
    }
}

#[gpui::test]
fn a_step_back_from_the_end_shows_what_was_before(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    rig.act(Action::Run);
    rig.until(|w| w.frame.status == Status::Halted(31));
    let end = rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.frame.console.tail(100), "1 5 15 31\n");
        w.frame.state.position()
    });
    rig.act(Action::StepBack);
    rig.until_past();
    // The same program in the library, one step before its end.
    let mut before = Execution::new(calls_source().machine::<Machine>().unwrap().1);
    before.run(end - 1);
    let before = before.machine();
    assert_eq!(before.position(), end - 1);
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.state().position(), end - 1);
        assert_eq!(w.on_hart().pc(), before.pc_of(0));
        assert_eq!(registers(w.state()), registers(before));
        // The present is where it was.
        assert_eq!(w.frame.state.position(), end);
    });
}

#[gpui::test]
fn a_wrong_value_is_followed_to_where_it_was_made(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    rig.run_to_the_mistake();
    // One step before, the next instruction is the call.
    rig.act(Action::StepBack);
    rig.until_past();
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(function(w), "handle_exception");
        let line = w.view().line_at(w.on_hart().pc()).unwrap();
        assert_eq!((&*line.asm.mnemonic, &*line.asm.operands), ("bl", "add"));
        assert_eq!(line.asm.target, Some(addr(w, "add")));
    });
    rig.act(Action::BackToNow);
    rig.until(|w| !w.is_past());
    rig.with(|studio, _| studio.workspace().choose(X0));
    rig.act(Action::LastWrite);
    rig.until_past();
    // What the instruction there writes is known once the steps around it are.
    rig.until(|w| w.value_to_come(X0) == Some(10));
    rig.with(|studio, _| assert_eq!(function(studio.workspace()), "handle_exception"));
}

#[gpui::test]
fn another_value_in_the_past_gives_another_future(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    let call = rig.run_to_the_mistake();
    rig.act(Action::Run);
    rig.until(|w| w.frame.status == Status::Halted(31));
    rig.with(|studio, _| studio.workspace().look_at(call));
    rig.until(|w| w.is_past() && !w.is_asking() && w.state().position() == call);
    // No register of this machine is always zero.
    rig.with(|studio, _| {
        studio.workspace().choose(X0);
        assert!(studio.can(Action::Change));
    });
    rig.act(Action::Change);
    rig.press("9 enter");
    rig.until(|w| w.frame.runs.len() == 2 && w.frame.status == Status::Halted(30));
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.frame.console.tail(100), "1 5 14 30\n");
        // The first run is as it was.
        assert_eq!(w.frame.runs[0].recording.events().len(), 0);
    });
    rig.act(Action::PreviousRun);
    rig.until(|w| w.frame.run == 0 && w.frame.status == Status::Halted(31));
    rig.with(|studio, _| assert_eq!(studio.workspace().frame.console.tail(100), "1 5 15 31\n"));
}

#[gpui::test]
fn only_a_register_that_is_always_zero_cannot_be_changed(cx: &mut TestAppContext) {
    let mut rig = super::rig(cx, "virt", 0);
    rig.with(|studio, _| {
        studio.workspace().choose(X0);
        assert!(!studio.can(Action::Change));
        let why = studio.why_not(Action::Change);
        assert_eq!(why, Some("The register zero is always zero."));
        studio.workspace().choose(T1);
        assert!(studio.can(Action::Change));
    });
}

#[gpui::test]
fn a_saved_run_is_opened_where_it_was_saved(cx: &mut TestAppContext) {
    let source = calls_source();
    let mut run = Execution::new(source.machine::<Machine>().unwrap().1);
    run.run(u64::MAX);
    let position = run.position() / 2;
    let saved = Saved::new(source, &run, position);
    let name = format!("lemu-studio-aarch64-{}.lemu", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, saved.to_bytes()).unwrap();
    let mut rig = open(cx, Files::from(vec![path.clone()]));
    std::fs::remove_file(&path).unwrap();
    rig.until(|w| w.state().position() == position && !w.is_asking());
    let expected = run.recording().at(position).unwrap();
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.machine_name(), "AArch64 virt");
        assert!(w.is_past());
        assert_eq!(w.on_hart().pc(), expected.pc_of(0));
        assert_eq!(registers(w.state()), registers(&expected));
        // The present is the end of the run.
        assert_eq!(w.frame.state.position(), run.position());
        assert_eq!(w.frame.status, Status::Halted(31));
        assert_eq!(w.frame.console.tail(100), "1 5 15 31\n");
        // The file has all of it.
        assert!(!w.has_work());
    });
}

#[gpui::test]
fn an_interrupt_is_asked_for_by_its_number_among_the_shared_ones(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    rig.act(Action::SendInterrupt);
    rig.with(|studio, _| {
        let field = studio.field.as_ref().unwrap();
        assert_eq!(field.input.text(), "1");
        let (_, help) = studio.prompt_words(field);
        assert!(help.iter().any(|line| line.contains("SPI")), "{help:?}");
        assert!(help.iter().all(|line| !line.contains("external")));
    });
    rig.press("6 3 enter");
    let arrived = |w: &Workspace| {
        let mut events = w.run().recording.events().iter();
        events.any(|(_, event)| match event {
            Event::Input(input) => {
                matches!((*input).into(), SavedInput::Interrupt { number: 63, .. })
            }
            Event::Edit(_) => false,
        })
    };
    rig.until(arrived);
    rig.with(|studio, _| assert_eq!(studio.workspace().frame.refusal, None));
    // There is none with a higher number, and the machine says so.
    rig.act(Action::SendInterrupt);
    rig.press("6 4 enter");
    rig.until(|w| w.frame.refusal.is_some());
}

#[gpui::test]
fn what_is_typed_and_not_read_can_be_seen(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    // The program never reads its serial line.
    rig.act(Action::TypeToConsole);
    rig.press("h i");
    rig.until(|w| *w.console.unread() == ["hi"]);
}

#[gpui::test]
fn the_level_is_told_as_the_instruction_set_names_it(cx: &mut TestAppContext) {
    let mut rig = calls(cx);
    rig.run_to("process");
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(function(w), "process");
        assert_eq!(w.level_words(), "EL0");
    });
    rig.run_to("add");
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(function(w), "add");
        assert_eq!(w.level_words(), "EL1");
    });
}

#[gpui::test]
fn names_for_another_instruction_set_are_refused(cx: &mut TestAppContext) {
    let calls = format!("{PROGRAMS}/calls.elf");
    // What the library says to that.
    let mut symbols = Program::load("calls.elf", &std::fs::read(&calls).unwrap()).unwrap();
    let symbols = Arc::make_mut(&mut symbols.symbols);
    let refusal = symbols.add(&std::fs::read(OTHER).unwrap(), 0).unwrap_err();
    for option in ["--symbols", "--user-symbols"] {
        let files = Files::from_args([&*calls, option, OTHER].map(Into::into)).unwrap();
        // Nothing was opened, so the window stays with the Studio it began with.
        let window: WindowHandle<super::Studio> = window(cx, files).downcast().unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let read = |studio: &mut super::Studio, _: &mut Window, _: &mut Context<_>| {
                let nothing = studio.workspace.is_none();
                (studio.opening.is_none() && nothing).then(|| studio.failed.clone())
            };
            if let Some(failed) = window.update(cx, read).unwrap() {
                let expected = format!("breakout.elf: {refusal}");
                assert_eq!(failed.as_deref(), Some(&*expected));
                break;
            }
            assert!(Instant::now() < deadline);
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_step_back_crosses_from_one_hart_to_the_other(cx: &mut TestAppContext) {
    let files = Files {
        opened: vec![
            format!("{XV6}/kernel").into(),
            format!("{XV6}/fs.img").into(),
        ],
        names: vec![],
        harts: Some(2),
    };
    let mut rig = open(cx, files);
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(
            (w.machine_name().as_str(), w.source.harts),
            ("AArch64 virt", 2)
        );
        assert_eq!(w.state().harts(), 2);
        // The other hart is off until the first one starts it, which takes long.
        assert_eq!(w.state().idle_of(1), Some(Idle::Off));
        w.send(Command::Speed(Speed::Unlimited));
    });
    rig.act(Action::Run);
    rig.until(|w| w.frame.state.idle_of(1) != Some(Idle::Off));
    rig.act(Action::Run);
    rig.until(|w| w.frame.status == Status::Paused(Cause::Asked));
    // A step of hart 1.
    let moves = rig.with(|studio, _| {
        studio.workspace().look_at_hart(1);
        studio.workspace().frame.ended_with.0
    });
    rig.act(Action::Step);
    rig.until(|w| w.frame.ended_with.0 != moves && !w.is_running());
    let now = rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!((w.frame.ended_with.1, w.hart()), (1, 1));
        w.frame.state.position()
    });
    assert!(rig.shows("hart-0") && rig.shows("hart-1"));
    // Hart 0 is found where it was before its last step, which is further back:
    // the steps in between were those of hart 1.
    rig.with(|studio, _| studio.workspace().look_at_hart(0));
    rig.act(Action::StepBack);
    rig.until_past();
    let own = rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!((w.hart(), w.state().hart()), (0, 0));
        w.state().position()
    });
    assert!(own < now - 1);
    rig.with(|studio, _| studio.workspace().look_at(own + 1));
    rig.until(|w| w.is_past() && !w.is_asking() && w.state().position() == own + 1);
    rig.with(|studio, _| assert_eq!(studio.workspace().state().hart(), 1));
}
