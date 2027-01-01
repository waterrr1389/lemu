//! The window on gpui's test platform, which needs no display.

use super::*;
use core::prelude::v1::test;
use gpui::TestAppContext;
use layout::Group;
use lemu::{
    Computer,
    history::Event,
    riscv::{Board, Input, Machine},
};
use lemu_studio::engine::{examples::EXAMPLES, session::Cause};
use std::time::{Duration, Instant};

type Studio = super::Studio<Machine>;
type Workspace = super::Workspace<Machine>;
type Prepared = super::Prepared<Machine>;

/// Counts in t1 forever.
const COUNT: [u32; 2] = [0x0013_0313, 0xffdf_f06f];
const T1: Location = Location::Register { hart: 0, index: 6 };

struct Rig<'a> {
    window: WindowHandle<Studio>,
    cx: &'a mut TestAppContext,
}

/// Opens the counter on a board and has it run some steps.
fn rig<'a>(cx: &'a mut TestAppContext, board: &str, steps: u64) -> Rig<'a> {
    let source = Source {
        name: "test".into(),
        bytes: COUNT.iter().flat_map(|i| i.to_le_bytes()).collect(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 1,
    };
    let mut rig = open(cx, source, board);
    if steps > 0 {
        rig.with(|studio, _| studio.workspace().send(Command::Step(steps)));
        rig.until(|w| w.frame.state.position() == steps && !w.is_running());
    }
    rig
}

fn open<'a>(cx: &'a mut TestAppContext, source: Source, board: &str) -> Rig<'a> {
    cx.executor().allow_parking();
    let window = cx.add_window(|window, cx| Studio::new(Files::default(), window, cx));
    let prepared = Prepared::new(source, Board::find(board), &Repeating::default()).unwrap();
    let mut rig = Rig { window, cx };
    rig.with(|studio, cx| studio.workspace = Some(Workspace::new(prepared, cx).unwrap()));
    rig
}

/// Types keys into the window, as a person would.
fn press(rig: &mut Rig, keys: &str) {
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_keystrokes(keys);
}

fn click(rig: &mut Rig, name: &'static str) {
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let at = window.debug_bounds(name).unwrap().center();
    window.simulate_click(at, Modifiers::default());
}

/// Characters that arrived on the console of a run.
fn typed(w: &Workspace, run: usize) -> String {
    let events = w.frame.runs[run].recording.events().iter();
    let bytes = events.filter_map(|(_, event)| match event {
        Event::Input(Input::Serial(byte)) => Some(char::from(*byte)),
        _ => None,
    });
    bytes.collect()
}

impl Studio {
    fn workspace(&mut self) -> &mut Workspace {
        self.workspace.as_mut().unwrap()
    }
}

impl Drop for Rig<'_> {
    /// Closes the program. A test ends when there is nothing left to do, and a
    /// running machine always has news.
    fn drop(&mut self) {
        let close = |studio: &mut Studio, _: &mut Window, _: &mut Context<Studio>| {
            studio.workspace = None;
        };
        self.window.update(self.cx, close).ok();
    }
}

impl Rig<'_> {
    fn with<R>(&mut self, f: impl FnOnce(&mut Studio, &mut Context<Studio>) -> R) -> R {
        let window = self.window;
        window.update(self.cx, |s, _, cx| f(s, cx)).unwrap()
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

    /// Keys that arrived in a run.
    fn keys(&mut self, run: usize) -> Vec<(u8, bool)> {
        self.with(|studio, _| {
            let events = studio.workspace().frame.runs[run].recording.events();
            let keys = events.iter().filter_map(|(_, event)| match event {
                Event::Input(Input::Key { code, down }) => Some((*code, *down)),
                _ => None,
            });
            keys.collect()
        })
    }
}

#[gpui::test]
fn a_drag_through_a_long_past_is_followed(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 100_000_000);
    let began = Instant::now();
    let mut seen = std::collections::BTreeSet::new();
    let mut moves = 0;
    // Faster than states of the past can be had.
    while began.elapsed() < Duration::from_secs(2) {
        moves += 1;
        rig.with(|studio, cx| {
            let position = 5_000_000 + moves * 700_001 % 90_000_000;
            studio.workspace().look_at(position);
            studio.refresh(cx);
            let w = studio.workspace();
            assert_eq!(w.wanted(), position);
            if w.is_past() {
                seen.insert(w.state().position());
            }
        });
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(seen.len() >= 5, "{moves} moves, {} pictures", seen.len());
    rig.until(|w| !w.is_asking());
    let last = 5_000_000 + moves * 700_001 % 90_000_000;
    rig.until(|w| w.state().position() == last);
}

#[gpui::test]
fn a_late_answer_never_leads_back_into_the_past(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 20_000_000);
    for i in 0..300_u64 {
        rig.with(|studio, _| studio.workspace().look_at(1 + i * 31_013 % 19_000_000));
        std::thread::sleep(Duration::from_micros(i * 7 % 3000));
        rig.act(Action::BackToNow);
        for _ in 0..3 {
            std::thread::sleep(Duration::from_micros(500));
            rig.with(|studio, cx| {
                studio.refresh(cx);
                assert!(!studio.workspace().is_past());
            });
        }
    }
}

#[gpui::test]
fn the_past_of_a_running_machine_can_be_searched(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 0);
    rig.with(|studio, _| studio.workspace().selection = Some(T1));
    rig.act(Action::Run);
    rig.until(|w| w.end() > 1000);
    for action in [Action::LastWrite, Action::StepBack] {
        // Between two times that the recording is handed out.
        std::thread::sleep(Duration::from_millis(100));
        rig.until(|w| w.frame.state.position() > w.end() + 1000);
        rig.act(action);
        rig.until(|w| !w.is_asking());
        rig.with(|studio, _| {
            assert_eq!(studio.message, None);
            assert!(studio.workspace().is_past());
        });
        // The present waits while nobody looks at it.
        rig.until(|w| !w.wants_to_run());
        rig.act(Action::BackToNow);
        rig.act(Action::Run);
    }
}

#[gpui::test]
fn keys_go_up_in_the_run_they_went_down_in(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 1000);
    rig.with(|studio, _| studio.workspace().branch(500, None, false));
    rig.until(|w| w.frame.run == 1);
    let a = machine_key("a").unwrap();
    rig.with(|studio, _| {
        studio.typing = Typing::Screen;
        studio.press_key("a", true);
    });
    rig.act(Action::NextRun);
    rig.until(|w| w.frame.run == 0);
    // Letting go of it later is of no interest to the other run.
    rig.with(|studio, _| {
        studio.press_key("a", false);
        studio.workspace().send(Command::Rename(0, "done".into()));
    });
    rig.until(|w| w.frame.runs[0].name == "done");
    assert_eq!(rig.keys(1), [(a, true), (a, false)]);
    assert_eq!(rig.keys(0), []);
}

#[gpui::test]
fn nobody_types_into_a_present_that_is_not_shown(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 1000);
    rig.with(|studio, _| studio.typing = Typing::Screen);
    rig.act(Action::StepBack);
    rig.until(Workspace::is_past);
    rig.with(|studio, _| {
        assert_eq!(studio.typing, Typing::Commands);
        studio.press_key("a", true);
        studio.workspace().send(Command::Rename(0, "done".into()));
    });
    rig.until(|w| w.frame.runs[0].name == "done");
    assert_eq!(rig.keys(0), []);
}

#[gpui::test]
fn any_run_without_branches_can_be_discarded(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 1000);
    assert!(!rig.with(|studio, _| studio.can(Action::DiscardRun)));
    rig.with(|studio, _| studio.workspace().branch(500, None, false));
    rig.until(|w| w.frame.run == 1);
    rig.act(Action::NextRun);
    rig.until(|w| w.frame.run == 0);
    assert!(!rig.with(|studio, _| studio.can(Action::DiscardRun)));
    rig.act(Action::NextRun);
    rig.until(|w| w.frame.run == 1);
    // A run that starts anew is no branch any more.
    rig.act(Action::Reset);
    rig.until(|w| w.frame.state.position() == 0);
    rig.act(Action::DiscardRun);
    rig.until(|w| w.frame.run == 0 && w.frame.runs.len() == 1);
}

#[gpui::test]
fn a_refused_input_is_told(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    rig.with(|studio, _| studio.workspace().press(1, true));
    rig.until(|w| w.frame.refusal.is_some());
}

#[gpui::test]
fn asking_again_at_an_edit_goes_past_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 1000);
    rig.with(|studio, _| {
        let w = studio.workspace();
        w.selection = Some(T1);
        w.send(Command::Edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 7,
        }));
        w.send(Command::Step(10));
    });
    rig.until(|w| w.frame.state.position() == 1010);
    // The last write, the edit, and what wrote the value before it.
    for position in [1008, 1006, 1004, 1002, 1000, 998] {
        rig.act(Action::LastWrite);
        rig.until(|w| !w.is_asking());
        rig.with(|studio, _| assert_eq!(studio.workspace().state().position(), position));
    }
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn borders_between_panels_can_be_dragged(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    for (split, name, by, wider) in [
        (Split::Side, "Side", point(px(-60.), px(0.)), 60.),
        (Split::State, "State", point(px(0.), px(30.)), 30.),
        (Split::Dock, "Dock", point(px(0.), px(-50.)), 50.),
    ] {
        let shown = |studio: &mut Studio| match split {
            Split::Side => studio.shown.side,
            Split::State => studio.shown.state,
            _ => studio.shown.dock,
        };
        rig.with(|_, cx| cx.notify());
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let from = window.debug_bounds(name).unwrap().center();
        let before = rig.with(|studio, _| shown(studio));
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        let held = MouseButton::Left;
        window.simulate_mouse_down(from, held, Modifiers::default());
        window.simulate_mouse_move(
            from + point(by.x / 2., by.y / 2.),
            held,
            Modifiers::default(),
        );
        window.simulate_mouse_move(from + by, held, Modifiers::default());
        window.simulate_mouse_up(from + by, held, Modifiers::default());
        // Nothing follows the pointer any more.
        window.simulate_mouse_move(from, None, Modifiers::default());
        window.run_until_parked();
        let after = rig.with(|studio, _| shown(studio));
        assert_eq!(after - before, wider, "{split:?}");
    }
}

#[test]
fn a_program_and_its_disk_are_told_apart() {
    let dir = std::env::temp_dir().join(format!("lemu-studio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let xv6 = EXAMPLES.iter().find(|e| e.disk.is_some()).unwrap();
    let kernel = file("kernel", xv6.file);
    let disk = file("fs.img", &[7; 1024]);
    let other = file("other.img", &[7; 1024]);
    for paths in [
        [kernel.clone(), disk.clone()],
        [disk.clone(), kernel.clone()],
    ] {
        let source = Files::from(paths.to_vec()).read().unwrap();
        assert_eq!(source.name, "kernel");
        assert_eq!(source.disk.as_deref(), Some(&[7; 1024][..]));
        let prepared = Prepared::new(source.clone(), None, &Repeating::default()).unwrap();
        assert_eq!(prepared.board.name, "virt");
        assert!(Prepared::new(source, Board::find("basic"), &Repeating::default()).is_err());
    }
    assert!(
        Files::from(vec![kernel.clone()])
            .read()
            .unwrap()
            .disk
            .is_none()
    );
    assert!(
        Files::from([kernel.clone(), kernel.clone()].to_vec())
            .read()
            .is_err()
    );
    assert!(
        Files::from([disk.clone(), other.clone()].to_vec())
            .read()
            .is_err()
    );
    assert!(Files::from([kernel, disk, other].to_vec()).read().is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_sleeping_machine_is_found_where_it_is_paused(cx: &mut TestAppContext) {
    let breakout = EXAMPLES.iter().find(|e| e.name == "breakout.elf").unwrap();
    let source = Source {
        name: breakout.name.into(),
        bytes: breakout.file.into(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 1,
    };
    let mut rig = open(cx, source, breakout.board);
    // So slow that it stands still after the head start that every machine has.
    let slow = Speed::Real(1e-7);
    rig.with(|studio, _| studio.workspace().send(Command::Speed(slow)));
    rig.with(|studio, _| studio.workspace().send(Command::Run));
    let last = std::cell::Cell::new((0, Instant::now()));
    rig.until(|w| {
        let position = w.frame.state.position();
        if position != last.get().0 {
            last.set((position, Instant::now()));
        }
        position > 0 && last.get().1.elapsed() > Duration::from_millis(200)
    });
    rig.with(|studio, _| studio.workspace().send(Command::Pause));
    rig.until(|w| !w.is_running());
    rig.cx.run_until_parked();
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.frame.state.position(), last.get().0);
        let row = w.listing.find(w.state().pc()).unwrap() as f32;
        let list = w.code_scroll.0.borrow();
        let top = f32::from(-list.base_handle.offset().y) / code::ROW;
        let rows = f32::from(list.last_item_size.unwrap().item.height) / code::ROW;
        assert!(
            (top..top + rows).contains(&row),
            "{row} not in {top}+{rows}"
        );
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn keys_do_nothing_after_a_click_into_the_console_of_the_past(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 1000);
    for (panel, tab, choice) in [
        ("console", Panel::Console, Action::BackToNow),
        ("screen", Panel::Screen, Action::BackToNow),
        ("console", Panel::Console, Action::Branch),
    ] {
        rig.with(|studio, cx| {
            // They share a place, so one of them is in sight at a time.
            studio.show_panel(tab, cx);
            studio.workspace().look_at(500);
            cx.notify();
        });
        rig.until(|w| w.is_past() && !w.is_asking());
        click(&mut rig, panel);
        press(&mut rig, "x b space left enter ctrl-r 1");
        rig.until(|_| true);
        rig.with(|studio, _| {
            let said = studio.message.take().unwrap();
            assert!(said.contains("Back to now") || said.contains("back to now"));
            assert!(studio.palette.is_none());
            let w = studio.workspace();
            assert_eq!(w.state().position(), 500);
            assert_eq!(w.frame.state.position(), 1000);
            assert!(w.is_past() && !w.is_asking());
            assert!(w.frame.stops.is_empty());
            assert_eq!(typed(w, 0), "");
        });
        rig.act(choice);
        rig.until(|w| !w.is_past());
    }
    // The keyboard still belongs to the console, which is that of the branch.
    press(&mut rig, "h i");
    rig.until(|w| typed(w, 1) == "hi");
    rig.with(|studio, _| {
        assert_eq!(typed(studio.workspace(), 0), "");
        // Nobody has read it, which can be seen.
        assert_eq!(*studio.workspace().console.unread(), ["hi"]);
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn escape_gives_the_keys_of_the_past_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 1000);
    rig.with(|studio, _| studio.workspace().look_at(500));
    rig.until(|w| w.is_past() && !w.is_asking());
    click(&mut rig, "console");
    press(&mut rig, "right escape right");
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| assert_eq!(studio.workspace().state().position(), 501));
}

#[gpui::test]
fn a_branch_to_type_in_gets_nothing_from_the_old_future(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 1000);
    rig.act(Action::TypeToConsole);
    press(&mut rig, "l s enter");
    rig.until(|w| typed(w, 0) == "ls\n");
    rig.with(|studio, _| studio.workspace().send(Command::Step(10)));
    rig.until(|w| w.frame.state.position() == 1010);

    rig.with(|studio, _| studio.workspace().look_at(500));
    rig.until(|w| w.is_past() && !w.is_asking());
    rig.act(Action::Branch);
    rig.until(|w| w.frame.run == 1);
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().run().dropped, Some(3));
        assert!(!studio.can(Action::DropInputs));
    });
    // Both ways, as often as somebody likes.
    rig.act(Action::KeepInputs);
    rig.until(|w| w.run().coming == 3);
    rig.act(Action::DropInputs);
    rig.until(|w| w.run().coming == 0 && w.run().dropped == Some(3));

    rig.act(Action::TypeToConsole);
    press(&mut rig, "p s");
    rig.with(|studio, _| studio.workspace().send(Command::Step(1000)));
    rig.until(|w| w.frame.state.position() == 1500);
    rig.with(|studio, _| {
        assert_eq!(typed(studio.workspace(), 1), "ps");
        assert_eq!(studio.workspace().run().dropped, Some(0));
        assert!(!studio.can(Action::KeepInputs));
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_comparison_is_found_and_brought_into_view(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 1000);
    assert!(!rig.with(|studio, _| studio.can(Action::Compare)));
    for run in 1..40 {
        rig.with(|studio, _| studio.workspace().branch(500, None, false));
        rig.until(|w| w.frame.run == run);
    }
    // What the history says about the present run, and the comparison in it.
    let seen = |rig: &mut Rig| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let pane = window.debug_bounds("history-pane")?;
        let part = window.debug_bounds("comparison")?;
        Some(part.top() >= pane.top() && part.top() < pane.bottom())
    };
    assert_eq!(seen(&mut rig), None);
    rig.act(Action::Palette);
    press(&mut rig, "c o m p a r e enter");
    rig.with(|_, cx| cx.notify());
    assert_eq!(seen(&mut rig), Some(true));
    // There are more runs than rows: the present one is among those in sight.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    assert!(window.debug_bounds("run-39").is_some());
    assert!(window.debug_bounds("run-0").is_none());
}

#[test]
fn arguments_name_a_program_and_further_names() {
    let read = |args: &[&str]| Files::from_args(args.iter().map(Into::into));
    let files = read(&["a.elf", "--symbols", "k", "d.img", "--user-symbols", "u"]).unwrap();
    assert_eq!(files.opened, [Path::new("a.elf"), Path::new("d.img")]);
    assert_eq!(files.names, [("k".into(), false), ("u".into(), true)]);
    assert!(read(&["a.elf", "--symbol", "k"]).is_err());
    assert!(read(&["a.elf", "--symbols"]).is_err());
    assert!(read(&["--symbols", "k"]).is_err());
    assert!(read(&[]).unwrap().opened.is_empty());
    assert_eq!(files.harts, None);
    let files = read(&["--harts", "4", "a.elf"]).unwrap();
    assert_eq!((files.opened.len(), files.harts), (1, Some(4)));
    for wrong in ["0", "9", "-1", "x"] {
        assert!(read(&["a.elf", "--harts", wrong]).is_err());
    }
    assert!(read(&["a.elf", "--harts"]).is_err());
    assert!(read(&["--harts", "4"]).is_err());
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_file_that_cannot_be_opened_is_told_until_another_is(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let missing = Files::from(vec!["/nonexistent/program".into()]);
    let window = cx.add_window(|window, cx| Studio::new(missing, window, cx));
    let mut rig = Rig { window, cx };
    rig.cx.run_until_parked();
    press(&mut rig, "x space escape");
    let mut shown = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    shown.run_until_parked();
    assert!(shown.debug_bounds("failed").is_some());
    rig.with(|studio, cx| {
        let example = &EXAMPLES[0];
        let source = Source {
            name: example.name.into(),
            bytes: example.file.into(),
            disk: None,
            initrd: None,
            append: None,
            answers: vec![],
            about: None,
            names: vec![],
            harts: 1,
        };
        studio.open_source(source, None, cx);
        assert_eq!(studio.failed, None);
    });
    rig.cx.run_until_parked();
    rig.with(|studio, _| assert!(studio.workspace.is_some()));
}

/// One of the examples, stripped of its names, as something that is loaded.
fn nameless(name: &str) -> (Source, NameFile) {
    let example = EXAMPLES.iter().find(|e| e.name == name).unwrap();
    let program = Program::load(name, example.file).unwrap();
    let mut image = vec![];
    for segment in &program.segments {
        image.resize((segment.addr - 0x8000_0000) as usize, 0);
        image.extend_from_slice(&segment.data);
    }
    let source = Source {
        name: "image".into(),
        bytes: image.into(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 1,
    };
    let names = NameFile {
        name: name.into(),
        bytes: example.file.into(),
        user: true,
    };
    (source, names)
}

fn give_names(rig: &mut Rig, files: Vec<NameFile>) {
    rig.with(|studio, _| {
        let w = studio.workspace();
        let mut symbols = Symbols::clone(&w.symbols);
        for file in &files {
            file.add_to(&mut symbols).unwrap();
        }
        let listing = Listing::new(w.on_hart(), &symbols);
        w.take_names(files, Arc::new(symbols), listing);
    });
}

#[gpui::test]
fn names_count_where_their_program_runs(cx: &mut TestAppContext) {
    let (source, calculator) = nameless("calculator.elf");
    let (_, breakout) = nameless("breakout.elf");
    let elf = Program::load("calculator", &calculator.bytes).unwrap();
    let main = elf.symbols.find("main").unwrap().addr;
    let mut rig = open(cx, source, "nemu");
    let label = |rig: &mut Rig| rig.with(|s, _| s.workspace().view().label(main));
    assert_eq!(label(&mut rig), format!("{main:#x}"));
    give_names(&mut rig, vec![breakout, calculator]);
    assert_eq!(label(&mut rig), "main");

    // A breakpoint of the program that is not here does not stop it.
    rig.with(|studio, _| {
        let w = studio.workspace();
        w.change_stops(|stops| stops.toggle(main, Some("breakout.elf")));
        w.send(Command::Run);
    });
    rig.until(|w| matches!(w.frame.status, Status::Waiting { .. }) || w.end() > 10_000);
    rig.act(Action::Reset);
    rig.until(|w| w.frame.state.position() == 0);
    // Nor does running to a line of it.
    rig.with(|studio, _| {
        let w = studio.workspace();
        w.send(Command::RunTo(w.frame.stops.clone()));
    });
    rig.until(|w| matches!(w.frame.status, Status::Waiting { .. }) || w.end() > 10_000);
    rig.act(Action::Reset);
    rig.until(|w| w.frame.state.position() == 0);
    // The line belongs to the program that is here.
    rig.with(|studio, _| studio.workspace().cursor = Some(main));
    rig.act(Action::RunToCursor);
    rig.until(|w| w.frame.status == Status::Paused(Cause::Asked) && w.state().pc() == main);
    rig.act(Action::Reset);
    rig.until(|w| w.frame.state.position() == 0);
    rig.with(|studio, _| {
        let w = studio.workspace();
        // It is added to the program that is here, whose code this is.
        w.toggle_breakpoint(main);
        assert_eq!(w.frame.stops.owners[&main].len(), 2);
        w.send(Command::Run);
    });
    rig.until(|w| w.frame.status == Status::Paused(Cause::Breakpoint));
    rig.with(|studio, _| assert_eq!(studio.workspace().state().pc(), main));

    // The past makes the same difference.
    let there = rig.with(|studio, _| studio.workspace().state().position());
    rig.with(|studio, _| studio.workspace().send(Command::Step(100)));
    rig.until(|w| w.state().position() == there + 100);
    rig.act(Action::RunBack);
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.state().position(), there);
        w.back_to_now();
        w.toggle_breakpoint(main);
    });
    rig.act(Action::RunBack);
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| assert!(!studio.workspace().is_past()));
}

#[gpui::test]
fn another_position_is_named_in_its_own_state(cx: &mut TestAppContext) {
    let (source, calculator) = nameless("calculator.elf");
    let elf = Program::load("calculator", &calculator.bytes).unwrap();
    let main = elf.symbols.find("main").unwrap().addr;
    let mut rig = open(cx, source, "nemu");
    give_names(&mut rig, vec![calculator]);
    rig.with(|studio, _| studio.workspace().send(Command::Step(10)));
    rig.until(|w| w.state().position() == 10);
    // Another program takes its place, as when a process is replaced.
    let edit = Edit::Memory {
        addr: main,
        bytes: vec![0; 64],
    };
    rig.with(|studio, _| studio.workspace().send(Command::Edit(edit)));
    rig.until(|w| w.view().label(main) != "main");
    rig.with(|studio, cx| {
        let view = studio.workspace().view();
        assert_eq!(view.label(main), format!("{main:#x}"));
        // Asked for now, known later.
        assert_eq!(view.label_at(5, main), format!("{main:#x}"));
        drop(view);
        studio.order_names(cx);
    });
    rig.cx.run_until_parked();
    rig.with(|studio, _| assert_eq!(studio.workspace().view().label_at(5, main), "main"));
}

#[gpui::test]
fn floating_point_registers_are_numbers(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "virt", 10);
    rig.with(|studio, _| {
        let w = studio.workspace();
        let fa0 = w.isa.registers.iter().position(|name| *name == "fa0");
        w.selection = Some(Location::Register {
            hart: 0,
            index: fa0.unwrap() as u8,
        });
    });
    rig.act(Action::Change);
    press(&mut rig, "1 . 5 f enter");
    let bits = 0xffff_ffff_3fc0_0000;
    rig.until(|w| w.value(w.selection.unwrap()) == Some(bits));
    rig.with(|studio, _| {
        let view = studio.workspace().view();
        let fa0 = view.selection.unwrap();
        assert_eq!((view.shown(fa0, bits), view.bits(fa0)), ("1.5f".into(), 64));
        assert!(!view.is_float(state::PC));
        let edit = Change::Edit(Edit::Register {
            hart: 0,
            index: 10,
            value: 7,
        });
        assert_eq!(view.describe(&edit), "a0 = 7");
    });
}

#[gpui::test]
fn the_window_dives_to_lemu_and_comes_up_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    let dry = theme::rgb(BG);
    press(&mut rig, "ctrl-p l e m u enter");
    rig.with(|studio, _| assert!(studio.palette.is_none()));
    assert!(theme::is_deep() && theme::rgb(BG) != dry);
    press(&mut rig, "ctrl-p l e m u enter");
    assert!(!theme::is_deep() && theme::rgb(BG) == dry);
}

#[gpui::test]
fn a_theme_is_chosen_among_the_commands(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    assert_eq!(theme::current(), Theme::Dark);
    let dark = theme::rgb(BG);
    // The theme in use is not on offer.
    assert!(!rig.with(|studio, _| studio.can(Action::DarkTheme)));
    press(&mut rig, "ctrl-p l i g h t enter");
    assert_eq!(theme::current(), Theme::Light);
    assert!(theme::rgb(BG) != dark);
    rig.with(|studio, _| {
        assert_eq!(studio.message, None);
        assert!(studio.can(Action::DarkTheme) && !studio.can(Action::LightTheme));
    });
    // Whoever chooses one while under water comes up in it.
    press(&mut rig, "ctrl-p l e m u enter");
    assert_eq!(theme::current(), Theme::Deep);
    press(&mut rig, "ctrl-p d a r k enter");
    assert_eq!(theme::current(), Theme::Dark);
    assert!(theme::rgb(BG) == dark);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_takes_the_keys_is_in_sight(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    // Too narrow for the column beside the code, where values used to be typed.
    let window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_resize(size(px(520.), px(560.)));
    for action in [Action::Change, Action::SendInterrupt, Action::RenameRun] {
        rig.with(|studio, _| studio.workspace().selection = Some(T1));
        rig.act(action);
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        assert!(window.debug_bounds("prompt").is_some(), "{action:?}");
        press(&mut rig, "escape");
        rig.with(|studio, _| assert!(studio.field.is_none()));
    }
    // A console that is covered by another tab gets no keys either.
    let window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_resize(size(px(1400.), px(900.)));
    rig.act(Action::TypeToConsole);
    click(&mut rig, "tab-Memory");
    let window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    rig.with(|studio, _| assert_eq!(studio.typing, Typing::Commands));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_menu_of_a_tab_moves_its_panel(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let tab = window.debug_bounds("tab-Control").unwrap().center();
    window.simulate_mouse_down(tab, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(tab, MouseButton::Right, Modifiers::default());
    // All of the menu is in the window, where it can be reached.
    let area = Bounds::new(
        Point::default(),
        window.update(|window, _| window.viewport_size()),
    );
    let first = window.debug_bounds("context-0").unwrap();
    assert!(area.contains(&first.origin) && area.contains(&first.bottom_right()));
    // Its first line names the first of the other groups.
    click(&mut rig, "context-0");
    rig.with(|studio, _| {
        assert!(studio.context.is_none());
        assert_eq!(studio.layout.group_of(Panel::Control), Group::Dock);
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_panel_has_a_window_of_its_own_until_that_is_closed(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let main = rig.window;
    let float = |studio: &mut Studio, window: &mut Window, cx: &mut Context<Studio>| {
        studio.float(
            float::Away::Panel(Panel::Control),
            point(px(40.), px(40.)),
            window,
            cx,
        );
    };
    main.update(rig.cx, float).unwrap();
    rig.cx.run_until_parked();
    let own = rig.with(|studio, _| {
        assert!(studio.layout.floats(Panel::Control));
        assert!(
            studio
                .layout
                .tabs(Group::State)
                .all(|tab| tab != Panel::Control)
        );
        assert_eq!(studio.floats.len(), 1);
        studio.floats[0].1
    });
    assert_eq!(rig.cx.windows().len(), 2);
    let mut window = gpui::VisualTestContext::from_window(own, rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("tab-Control").is_some());
    // The panel is back where it was once nobody looks at it there.
    // The menu of its tab goes with the window, and questions are asked in
    // the main one again.
    let inside = window.debug_bounds("tab-Control").unwrap().center();
    window.simulate_mouse_down(inside, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(inside, MouseButton::Right, Modifiers::default());
    assert!(window.debug_bounds("context-0").is_some());
    assert!(window.simulate_close());
    rig.with(|studio, _| {
        assert_eq!(studio.at, None);
        assert!(studio.context.is_none());
        assert!(studio.floats.is_empty());
        assert!(!studio.layout.floats(Panel::Control));
        assert!(studio.layout.shows(Panel::Control));
    });
    // The other way: it is put back, and its window goes. The window above
    // is still counted: the test platform leaves closing to the test.
    let before = rig.cx.windows().len();
    main.update(rig.cx, float).unwrap();
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.windows().len(), before + 1);
    rig.with(|studio, cx| studio.dock(float::Away::Panel(Panel::Control), cx));
    rig.cx.run_until_parked();
    rig.with(|studio, _| assert!(studio.floats.is_empty()));
    assert_eq!(rig.cx.windows().len(), before);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_dragged_tab_joins_a_group_or_leaves_the_window(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    // Folded, so that only a band at the edge stands for it.
    rig.with(|studio, cx| {
        studio.layout.toggle_group(Group::State);
        cx.notify();
    });
    let drag = |rig: &mut Rig, to: Point<Pixels>| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let (held, none) = (MouseButton::Left, Modifiers::default());
        let from = window.debug_bounds("tab-Memory").unwrap().center();
        window.simulate_mouse_down(from, held, none);
        window.simulate_mouse_move(from + point(px(20.), px(0.)), held, none);
        window.simulate_mouse_move(to, held, none);
        window.simulate_mouse_up(to, held, none);
        window.run_until_parked();
    };
    // The band of the folded group is at the upper end of the column.
    let size = rig
        .window
        .update(rig.cx, |_, window, _| window.viewport_size())
        .unwrap();
    drag(&mut rig, point(size.width - px(40.), px(80.)));
    rig.with(|studio, _| {
        assert_eq!(studio.layout.group_of(Panel::Memory), Group::State);
        assert_eq!(studio.tab_drag, None);
    });
    drag(&mut rig, point(px(-50.), px(300.)));
    rig.with(|studio, _| assert!(studio.layout.floats(Panel::Memory)));
    assert_eq!(rig.cx.windows().len(), 2);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_dragged_tab_shows_only_in_the_window_it_comes_from(cx: &mut TestAppContext) {
    let rig = rig(cx, "nemu", 10);
    let float = |studio: &mut Studio, window: &mut Window, cx: &mut Context<Studio>| {
        let at = point(px(40.), px(40.));
        studio.float(float::Away::Panel(Panel::Control), at, window, cx);
    };
    rig.window.update(rig.cx, float).unwrap();
    rig.cx.run_until_parked();
    let main = rig.window.window_id();
    let other = rig.cx.windows().into_iter().find(|w| w.window_id() != main);
    let mut other = gpui::VisualTestContext::from_window(other.unwrap(), rig.cx);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    let (held, none) = (MouseButton::Left, Modifiers::default());
    let from = window.debug_bounds("tab-Memory").unwrap().center();
    window.simulate_mouse_down(from, held, none);
    window.simulate_mouse_move(from + point(px(20.), px(0.)), held, none);
    window.run_until_parked();
    assert!(window.debug_bounds("ghost").is_some());
    assert!(other.debug_bounds("ghost").is_none());
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_dragged_tab_stays_whole_in_the_window_and_says_what_letting_go_does(cx: &mut TestAppContext) {
    let rig = rig(cx, "nemu", 10);
    let size = rig
        .window
        .update(rig.cx, |_, window, _| window.viewport_size())
        .unwrap();
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let (held, none) = (MouseButton::Left, Modifiers::default());
    let area = Bounds::new(Point::default(), size);
    let from = window.debug_bounds("tab-Memory").unwrap().center();
    window.simulate_mouse_down(from, held, none);
    window.simulate_mouse_move(from + point(px(20.), px(0.)), held, none);
    window.run_until_parked();
    let inside = window.debug_bounds("ghost").unwrap();
    assert!(window.debug_bounds("ghost-out").is_none());
    // Past the left and the lower edge, it waits whole in the corner.
    window.simulate_mouse_move(point(px(-50.), area.bottom() + px(30.)), held, none);
    window.run_until_parked();
    let out = window.debug_bounds("ghost").unwrap();
    assert!(window.debug_bounds("ghost-out").is_some());
    assert!(out.left() >= area.left() && out.bottom() <= area.bottom());
    assert!(out.size.width > inside.size.width);
    // And past the right edge, all of it is still in the window.
    window.simulate_mouse_move(point(area.right() + px(80.), px(200.)), held, none);
    window.run_until_parked();
    let out = window.debug_bounds("ghost").unwrap();
    assert!(out.right() <= area.right(), "{out:?} in {area:?}");
    window.simulate_mouse_up(point(area.right() + px(80.), px(200.)), held, none);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_drives_the_machine_stays_where_it_is(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let place = |rig: &mut Rig| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let width = window.update(|window, _| window.viewport_size()).width;
        (window.debug_bounds("transport").unwrap(), width)
    };
    let (paused, width) = place(&mut rig);
    assert!((paused.center().x - width / 2.).abs() <= px(1.));
    // Other words beside it, and a button, when the past is shown.
    rig.act(Action::StepBack);
    rig.until(|w| w.is_past());
    assert_eq!(place(&mut rig).0, paused);
    // The same in the narrowest window, which has room for less.
    let window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_resize(size(px(820.), px(560.)));
    let (narrow, width) = place(&mut rig);
    assert!((narrow.center().x - width / 2.).abs() <= px(1.));
    assert_eq!(narrow.size, paused.size);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_menu_opens_against_its_button(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let mut open = |action: Action, button: &'static str| {
        rig.act(action);
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let area = Bounds::new(
            Point::default(),
            window.update(|window, _| window.viewport_size()),
        );
        let menu = window.debug_bounds("menu").unwrap();
        assert!(area.contains(&menu.origin) && area.contains(&menu.bottom_right()));
        (window.debug_bounds(button).unwrap(), menu)
    };
    // Below the name of the machine, their left edges in line.
    let (button, menu) = open(Action::ChooseMachine, "Machine");
    assert_eq!(menu.left(), button.left());
    assert!(menu.top() >= button.bottom());
    // Above the speed at the lower edge, their right edges in line.
    let (button, menu) = open(Action::ChooseSpeed, "Speed");
    assert_eq!(menu.right(), button.right());
    assert!(menu.bottom() <= button.top());
    // A choice in it is taken, and closes it.
    click(&mut rig, "menu");
    rig.with(|studio, _| assert!(studio.menu.is_none()));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_helps_after_a_fault_stays_in_a_narrow_window(cx: &mut TestAppContext) {
    // Stores to the screen of another machine: lui t0, 0xa0000; sw zero, 72(t0).
    let source = Source {
        name: "test".into(),
        bytes: [0xa000_02b7_u32, 0x0402_a423]
            .iter()
            .flat_map(|i| i.to_le_bytes())
            .collect(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 1,
    };
    let mut rig = open(cx, source, "basic");
    rig.with(|studio, _| studio.workspace().send(Command::Run));
    rig.until(|w| matches!(w.frame.status, Status::Fault { .. }));
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_resize(size(px(820.), px(560.)));
    window.run_until_parked();
    // The words about the fault give way to the link, which nothing covers.
    let link = window.debug_bounds("other-machine").unwrap();
    let words = window.debug_bounds("status-words").unwrap();
    assert!(words.left() <= link.left() && link.right() <= words.right());
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn time_is_one_line_until_the_history_is_opened(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let places = |rig: &mut Rig| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let time = window.debug_bounds("timeline").unwrap();
        (time.size.height, window.debug_bounds("history-pane"))
    };
    let (line, pane) = places(&mut rig);
    assert!(line <= px(28.) && pane.is_none());
    click(&mut rig, "history");
    let (open, pane) = places(&mut rig);
    assert!(open > line && pane.is_some());
    // A branch has a row of its own there, and a press on the row of the run
    // it came from makes that one the present again.
    rig.with(|studio, _| studio.workspace().branch(5, None, false));
    rig.until(|w| w.frame.run == 1);
    click(&mut rig, "run-0");
    rig.until(|w| w.frame.run == 0);
    click(&mut rig, "history");
    assert_eq!(places(&mut rig).0, line);
}

#[gpui::test]
fn a_step_is_gone_to_by_its_number_and_come_back_from(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 100);
    let go = |rig: &mut Rig, keys: &str, to: u64| {
        rig.act(Action::GoToStep);
        press(rig, keys);
        rig.until(|w| !w.is_asking() && w.state().position() == to);
    };
    go(&mut rig, "4 0 enter", 40);
    // A search that finds nothing is no place to come back to.
    rig.with(|studio, _| {
        studio.workspace().selection = Some(Location::Register { hart: 0, index: 20 })
    });
    rig.act(Action::LastWrite);
    rig.until(|w| !w.is_asking());
    rig.act(Action::JumpBack);
    rig.until(|w| !w.is_asking() && !w.is_past());
    rig.with(|studio, _| studio.workspace().selection = None);
    go(&mut rig, "4 0 enter", 40);
    go(&mut rig, "7 0 enter", 70);
    // A step that the run does not have is not gone to.
    rig.act(Action::GoToStep);
    press(&mut rig, "5 0 0 enter");
    rig.with(|studio, _| {
        let field = studio.field.as_ref().unwrap();
        assert!(field.problem.is_some());
        studio.field = None;
        assert_eq!(studio.workspace().state().position(), 70);
    });
    // Back the way that led here, and forward again.
    let jump = |rig: &mut Rig, action: Action, to: u64| {
        assert!(rig.with(|studio, _| studio.can(action)));
        rig.act(action);
        rig.until(|w| !w.is_asking() && w.state().position() == to);
    };
    jump(&mut rig, Action::JumpBack, 40);
    jump(&mut rig, Action::JumpBack, 100);
    rig.with(|studio, _| {
        assert!(!studio.workspace().is_past());
        assert!(!studio.can(Action::JumpBack));
    });
    jump(&mut rig, Action::JumpForward, 40);
    jump(&mut rig, Action::JumpForward, 70);
    // With nothing selected, Esc leads back to now.
    press(&mut rig, "escape");
    rig.with(|studio, _| assert!(!studio.workspace().is_past()));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_is_selected_can_be_copied(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let copied = |rig: &mut Rig| rig.cx.read_from_clipboard().and_then(|item| item.text());
    assert!(!rig.with(|studio, _| studio.can(Action::Copy)));
    // A line of code, as it is written in the listing.
    rig.act(Action::CursorDown);
    rig.act(Action::Copy);
    assert_eq!(
        copied(&mut rig).unwrap(),
        "80000004: ffdff06f  j 0x80000000"
    );
    rig.with(|studio, _| assert!(studio.message.as_ref().unwrap().starts_with("Copied")));
    // A value, from the menu that the other button opens on it.
    // The line stays selected, but the value was selected after it.
    {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let at = window.debug_bounds("register-t1").unwrap().center();
        window.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        window.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    }
    rig.with(|studio, _| assert_eq!(studio.workspace().selection, Some(T1)));
    // Its last write, changing it, then what can be copied of it.
    click(&mut rig, "context-2");
    assert_eq!(copied(&mut rig).unwrap(), "5");
    rig.act(Action::Copy);
    assert_eq!(copied(&mut rig).unwrap(), "5");
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_bar_stands_beside_code_that_is_longer_than_its_room(cx: &mut TestAppContext) {
    let example = &EXAMPLES[0];
    let source = Source {
        name: example.name.into(),
        bytes: example.file.into(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 1,
    };
    let mut rig = open(cx, source, "nemu");
    let scrolled = |rig: &mut Rig| {
        rig.with(|studio, _| {
            let list = studio.workspace().code_scroll.0.borrow();
            list.base_handle.offset().y
        })
    };
    rig.with(|_, cx| cx.notify());
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let bar = window.debug_bounds("bar-code").unwrap();
    assert_eq!(scrolled(&mut rig), px(0.));
    // A press near its lower end shows the end of the code.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    let at = point(bar.center().x, bar.bottom() - px(4.));
    window.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    let end = scrolled(&mut rig);
    assert!(end < px(-100.), "{end:?}");
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn no_bar_is_in_the_way_where_nothing_scrolls(cx: &mut TestAppContext) {
    // The two lines of the counter fit.
    let mut rig = rig(cx, "nemu", 0);
    rig.with(|_, cx| cx.notify());
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let at = window.debug_bounds("bar-code").unwrap().center();
    window.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    rig.with(|studio, _| assert_eq!(studio.grip.get(), None));
}

#[test]
fn files_are_kept_as_a_line_of_text() {
    let files = Files {
        opened: vec!["/a/kernel.elf".into(), "/a/disk with space.img".into()],
        names: vec![("/a/k.elf".into(), false), ("/a/sh".into(), true)],
        ..Files::default()
    };
    let line = files.to_line().unwrap();
    assert!(Files::from_line(&line) == Some(files));
    // A name that would read as two is not kept, and nonsense is not read.
    assert!(Files::from(vec!["/a\tb".into()]).to_line().is_none());
    assert!(Files::from_line("x/a.elf").is_none());
    assert!(Files::from_line("k/a/names").is_none());
}

#[gpui::test]
fn what_was_opened_is_offered_again(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = std::env::temp_dir().join(format!("lemu-recent-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let program = folder.join("count.bin");
    let bytes: Vec<u8> = COUNT.iter().flat_map(|i| i.to_le_bytes()).collect();
    std::fs::write(&program, bytes).unwrap();
    let window = cx.add_window(|window, cx| Studio::new(Files::default(), window, cx));
    let mut rig = Rig { window, cx };
    let opened = |rig: &mut Rig| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !rig.with(|studio, _| studio.workspace.is_some()) {
            assert!(Instant::now() < deadline);
            rig.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    rig.with(|studio, cx| {
        studio.remember_in(folder.join("settings"));
        // One that cannot be opened is not offered again.
        studio.open(Files::from(vec![folder.join("missing")]), cx);
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    while !rig.with(|studio, _| studio.failed.is_some()) {
        assert!(Instant::now() < deadline);
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(1));
    }
    rig.with(|studio, cx| studio.open(Files::from(vec![program.clone()]), cx));
    opened(&mut rig);
    rig.with(|studio, cx| {
        assert!(studio.recent == [Files::from(vec![program.clone()])]);
        studio.act(Action::Welcome, cx);
        assert!(studio.workspace.is_none());
    });
    let kept = std::fs::read_to_string(folder.join("settings").join("recent")).unwrap();
    assert_eq!(kept, format!("o{}", program.display()));
    // The keyboard chooses it, as the first of what can be opened.
    press(&mut rig, "down enter");
    opened(&mut rig);
    rig.with(|studio, _| assert_eq!(studio.workspace().source.name, "count.bin"));
    std::fs::remove_dir_all(&folder).ok();
}

#[gpui::test]
fn closing_asks_if_the_runs_hold_what_running_again_does_not_bring(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    // A change is not made again by running the program.
    rig.with(|studio, _| studio.workspace().change(T1, 77, false));
    rig.until(|w| w.has_work());
    rig.act(Action::Welcome);
    press(&mut rig, "x escape");
    rig.with(|studio, _| assert!(studio.workspace.is_some() && studio.field.is_none()));
    rig.act(Action::Welcome);
    press(&mut rig, "enter");
    rig.with(|studio, _| assert!(studio.workspace.is_none()));
}

#[gpui::test]
fn closing_does_not_ask_when_nothing_would_be_lost(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    rig.act(Action::Welcome);
    rig.with(|studio, _| assert!(studio.workspace.is_none() && studio.field.is_none()));
}

/// The first example, which has names and more code than a window shows.
fn long_program<'a>(cx: &'a mut TestAppContext) -> Rig<'a> {
    let example = &EXAMPLES[0];
    let source = Source {
        name: example.name.into(),
        bytes: example.file.into(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 1,
    };
    open(cx, source, "nemu")
}

#[gpui::test]
fn a_page_of_code_begins_where_the_one_before_ended(cx: &mut TestAppContext) {
    let mut rig = long_program(cx);
    // Where the selected line stands below the first that is in sight.
    let place = |rig: &mut Rig| {
        rig.with(|_, cx| cx.notify());
        rig.cx.run_until_parked();
        rig.with(|studio, _| {
            let w = studio.workspace();
            let top = -w.code_scroll.0.borrow().base_handle.offset().y;
            let row = w.listing.find(w.line()).unwrap();
            (row, row as f32 - f32::from(top) / code::ROW)
        })
    };
    let (first, at) = place(&mut rig);
    let mut before = first;
    for _ in 0..3 {
        rig.act(Action::PageDown);
        let (row, now) = place(&mut rig);
        // The code moved as far as the line did: nothing was passed unseen.
        assert!(row > before + 4, "{row} after {before}");
        assert_eq!(now, at);
        before = row;
    }
    for _ in 0..3 {
        rig.act(Action::PageUp);
    }
    assert_eq!(place(&mut rig), (first, at));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn an_address_is_copied_as_a_number(cx: &mut TestAppContext) {
    let mut rig = long_program(cx);
    let entry = rig.with(|studio, _| {
        let w = studio.workspace();
        let entry = w.state().pc();
        w.change(T1, entry, false);
        entry
    });
    rig.until(|w| w.value(T1) == Some(entry));
    let number = format!("{entry:#x}");
    // It is shown by its name, which could not be typed where a value is.
    rig.with(|studio, _| assert_ne!(studio.workspace().view().shown(T1, entry), number));
    rig.with(|_, cx| cx.notify());
    {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let at = window.debug_bounds("register-t1").unwrap().center();
        window.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        window.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    }
    click(&mut rig, "context-2");
    let copied = |rig: &mut Rig| rig.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied(&mut rig).unwrap(), number);
    rig.cx
        .write_to_clipboard(ClipboardItem::new_string(String::new()));
    rig.act(Action::Copy);
    assert_eq!(copied(&mut rig).unwrap(), number);
}

#[gpui::test]
fn what_was_copied_is_told_in_one_line(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 0);
    rig.with(|studio, cx| {
        studio.copy("\n  \nfirst line\nsecond line\n".into(), cx);
        assert_eq!(studio.message.as_deref(), Some("Copied first line…"));
        studio.copy("whole".into(), cx);
        assert_eq!(studio.message.as_deref(), Some("Copied whole"));
        // A console that printed nothing has nothing to scroll by.
        assert!(studio.workspace().console.scrolled().is_none());
    });
}

#[gpui::test]
fn running_on_from_the_past_leaves_a_way_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 100);
    rig.act(Action::StepBack);
    rig.until(|w| !w.is_asking() && w.state().position() == 99);
    rig.with(|studio, _| assert!(!studio.can(Action::JumpBack)));
    rig.act(Action::Run);
    rig.until(|w| !w.is_past() && w.is_running());
    rig.act(Action::Run);
    rig.until(|w| !w.is_running());
    assert!(rig.with(|studio, _| studio.can(Action::JumpBack)));
    rig.act(Action::JumpBack);
    rig.until(|w| !w.is_asking() && w.state().position() == 99);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_menu_stays_in_a_window_that_is_lower_than_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    let low = px(120.);
    let window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_resize(size(px(900.), low));
    rig.with(|studio, cx| studio.value_menu(T1, point(px(40.), px(100.)), cx));
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let menu = window.debug_bounds("context-menu").unwrap();
    assert!(menu.top() >= px(0.) && menu.bottom() <= low, "{menu:?}");
    // Its rows are as high as in a window with room for them.
    let row = window.debug_bounds("context-0").unwrap();
    assert_eq!(row.size.height, px(26.));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_forgets_the_runs_is_answered_with_the_pointer_too(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    rig.with(|studio, _| studio.workspace().change(T1, 77, false));
    rig.until(|w| w.has_work());
    // Leaving Studio forgets as much as closing the program.
    rig.act(Action::Quit);
    rig.with(|studio, _| assert!(studio.field.is_some() && studio.workspace.is_some()));
    click(&mut rig, "confirm-no");
    rig.with(|studio, _| {
        assert!(studio.field.is_none() && studio.pending.is_none());
        assert!(studio.workspace.is_some());
        // The question is not hidden behind what was open before it.
        studio.help = true;
    });
    rig.act(Action::Welcome);
    rig.with(|studio, _| assert!(!studio.help));
    click(&mut rig, "confirm-yes");
    rig.with(|studio, _| assert!(studio.workspace.is_none() && studio.pending.is_none()));
}

#[gpui::test]
fn what_comes_with_an_example_is_no_work_but_what_is_added_is(cx: &mut TestAppContext) {
    let example = EXAMPLES.iter().find(|example| example.title == "Overflow");
    let example = example.unwrap();
    let source = Source {
        name: example.name.into(),
        bytes: example.file.into(),
        disk: None,
        initrd: None,
        append: None,
        answers: (example.answers)(),
        about: None,
        names: vec![],
        harts: 1,
    };
    let mut rig = open(cx, source, example.board);
    rig.act(Action::Run);
    rig.until(|w| matches!(w.frame.status, Status::Halted(_)));
    rig.with(|studio, _| assert!(!studio.workspace().has_work()));
    // An interrupt that somebody sent is not sent again by itself.
    rig.act(Action::Reset);
    rig.until(|w| w.frame.state.position() == 0);
    rig.with(|studio, _| assert!(!studio.workspace().has_work()));
    rig.act(Action::SendInterrupt);
    press(&mut rig, "enter");
    rig.until(|w| w.has_work());
}

#[gpui::test]
fn escape_clears_what_was_selected_last(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    rig.act(Action::CursorDown);
    rig.with(|studio, cx| studio.select(T1, cx));
    press(&mut rig, "escape");
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert!(w.selection.is_none() && w.cursor.is_some());
    });
    rig.with(|studio, cx| studio.select(T1, cx));
    rig.act(Action::CursorUp);
    press(&mut rig, "escape");
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert!(w.selection.is_some() && w.cursor.is_none());
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_cannot_be_done_now_is_found_with_its_reason(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    rig.act(Action::Palette);
    press(&mut rig, "b r e a k p o i n t");
    // The panel of them and toggling one can be had, and come first.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("found-3").is_some());
    assert!(window.debug_bounds("refused").is_none());
    press(&mut rig, "down");
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("refused").is_none());
    press(&mut rig, "down");
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("refused").is_some());
    press(&mut rig, "enter");
    rig.with(|studio, _| {
        assert!(studio.palette.is_none());
        assert!(studio.workspace().frame.stops.is_empty());
        let said = studio.message.as_deref();
        assert_eq!(said, Some("There are no breakpoints or watches."));
    });
    // What has no reason, like the theme that is in use, is not listed.
    rig.act(Action::Palette);
    press(&mut rig, "t h e m e");
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("found-0").is_some());
    assert!(window.debug_bounds("found-1").is_none());
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_keys_fit_a_large_window_and_scroll_in_a_small_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 0);
    let shown = |rig: &mut Rig, width: f32, height: f32| {
        let window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.simulate_resize(size(px(width), px(height)));
        rig.with(|studio, cx| {
            studio.help = true;
            cx.notify();
        });
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let keys = window.debug_bounds("help").unwrap();
        assert!(
            keys.top() >= px(0.) && keys.bottom() <= px(height),
            "{keys:?}"
        );
        assert!(
            keys.left() >= px(0.) && keys.right() <= px(width),
            "{keys:?}"
        );
        rig.with(|studio, _| studio.keys_scroll.max_offset().y)
    };
    assert_eq!(shown(&mut rig, 1440., 900.), px(0.));
    assert!(shown(&mut rig, 820., 560.) > px(0.));
    assert!(shown(&mut rig, 1280., 720.) > px(0.));
    // What does not fit is read by the keyboard, which closes the list
    // with any other key.
    press(&mut rig, "pagedown");
    rig.with(|studio, cx| {
        assert!(studio.help);
        cx.notify();
    });
    rig.cx.run_until_parked();
    rig.with(|studio, _| assert!(studio.keys_scroll.offset().y < px(0.)));
    press(&mut rig, "q");
    rig.with(|studio, _| assert!(!studio.help));
    // It opens at its beginning.
    rig.act(Action::Help);
    rig.with(|studio, _| assert_eq!(studio.keys_scroll.offset().y, px(0.)));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_names_of_a_program_do_not_bury_a_command_that_waits(cx: &mut TestAppContext) {
    let mut rig = long_program(cx);
    rig.act(Action::Palette);
    // A letter that is in many names, and in commands that need a past.
    press(&mut rig, "a");
    let mut told = false;
    for _ in 0..11 {
        press(&mut rig, "down");
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        told |= window.debug_bounds("refused").is_some();
    }
    assert!(told);
}

#[gpui::test]
fn who_is_at_now_is_not_told_so_over_what_stopped_the_machine(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 10);
    rig.act(Action::BackToNow);
    rig.with(|studio, _| assert_eq!(studio.message, None));
    // Other keys that do nothing say why.
    rig.act(Action::JumpForward);
    rig.with(|studio, _| {
        assert_eq!(
            studio.message.as_deref(),
            Some("There is no jump back to undo.")
        );
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn commands_that_wait_leave_room_for_those_that_do_not(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "nemu", 0);
    rig.act(Action::Palette);
    // A letter that is in most commands, many of which need a past.
    press(&mut rig, "s");
    for _ in 0..5 {
        press(&mut rig, "down");
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        assert!(window.debug_bounds("refused").is_none());
    }
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_border_pressed_twice_follows_the_window_again(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    let size = rig.with(|studio, cx| {
        let size = studio.layout.clone();
        studio.layout.resize(Split::Side, 300.);
        cx.notify();
        size
    });
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let at = window.debug_bounds("Side").unwrap().center();
    window.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    // A hand is not quite still.
    let near = at + point(px(-1.), px(0.));
    window.simulate_mouse_move(near, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(near, MouseButton::Left, Modifiers::default());
    rig.with(|studio, _| assert!(studio.layout == size));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_history_is_as_high_as_it_is_dragged(cx: &mut TestAppContext) {
    // One run and no calls: on its own the history is low.
    let mut rig = rig(cx, "basic", 10);
    rig.act(Action::ToggleTimeline);
    let height = |rig: &mut Rig| {
        rig.with(|_, cx| cx.notify());
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        window.debug_bounds("timeline").unwrap().size.height
    };
    let fits = height(&mut rig);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    let (held, none) = (MouseButton::Left, Modifiers::default());
    let from = window.debug_bounds("History").unwrap().center();
    let to = from - point(px(0.), px(150.));
    window.simulate_mouse_down(from, held, none);
    window.simulate_mouse_move(from - point(px(0.), px(75.)), held, none);
    window.simulate_mouse_move(to, held, none);
    window.simulate_mouse_up(to, held, none);
    window.simulate_mouse_move(from, None, none);
    assert_eq!(height(&mut rig), fits + px(150.));
    // Pressed twice, the border gives the history its own height again.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let at = window.debug_bounds("History").unwrap().center();
    window.simulate_event(MouseDownEvent {
        button: held,
        position: at,
        modifiers: none,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_mouse_up(at, held, none);
    assert_eq!(height(&mut rig), fits);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_history_can_have_the_window_and_give_it_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    rig.act(Action::ToggleTimeline);
    let places = |rig: &mut Rig| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let time = window.debug_bounds("timeline").unwrap().size.height;
        (time, window.debug_bounds("Dock").is_some())
    };
    let (below, dock) = places(&mut rig);
    assert!(dock);
    click(&mut rig, "large-history");
    let (large, dock) = places(&mut rig);
    // All between the bars, but the line above it.
    let room = rig.with(|studio, _| px(studio.history_room - 1.));
    assert!(large == room && !dock, "{large:?} {room:?} {dock}");
    click(&mut rig, "large-history");
    assert_eq!(places(&mut rig), (below, true));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_history_has_a_window_of_its_own_until_it_is_put_back(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 1000);
    rig.act(Action::ToggleTimeline);
    let main = rig.window;
    let before = rig.cx.windows().len();
    let float = |studio: &mut Studio, window: &mut Window, cx: &mut Context<Studio>| {
        studio.float(float::Away::History, point(px(40.), px(40.)), window, cx);
    };
    main.update(rig.cx, float).unwrap();
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.windows().len(), before + 1);
    let own = rig.with(|studio, _| {
        assert!(studio.layout.history_floats());
        studio.floats[0].1
    });
    // The main window keeps the line, and asking for the history there
    // leaves it where it is.
    rig.act(Action::ToggleTimeline);
    let mut window = gpui::VisualTestContext::from_window(main.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("timeline").unwrap().size.height <= px(28.));
    assert!(window.debug_bounds("history-pane").is_none());
    // In its own window, a press on time goes there.
    let mut window = gpui::VisualTestContext::from_window(own, rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("history-pane").is_some());
    let plot = window.debug_bounds("own-timeline").unwrap();
    let at = point(plot.left() + plot.size.width / 4., plot.top() + px(40.));
    window.simulate_click(at, Modifiers::default());
    rig.until(|w| w.is_past() && w.wanted() < 500);
    // Put back, it is open below the code, and its window goes.
    click_in(&mut rig, own, "dock-history");
    rig.cx.run_until_parked();
    rig.with(|studio, _| {
        assert!(studio.floats.is_empty() && !studio.layout.history_floats());
        assert!(studio.layout.history_open);
    });
    assert_eq!(rig.cx.windows().len(), before);
    let mut window = gpui::VisualTestContext::from_window(main.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("history-pane").is_some());
}

fn click_in(rig: &mut Rig, window: AnyWindowHandle, name: &'static str) {
    let mut window = gpui::VisualTestContext::from_window(window, rig.cx);
    window.run_until_parked();
    let at = window.debug_bounds(name).unwrap().center();
    window.simulate_click(at, Modifiers::default());
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_stretch_dragged_on_the_ruler_fills_the_view(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 100_000);
    rig.act(Action::ToggleTimeline);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let plot = window.debug_bounds("timeline").unwrap();
    let (held, none) = (MouseButton::Left, Modifiers::default());
    let on_ruler = |share: f32| point(plot.left() + plot.size.width * share, plot.top() + px(8.));
    let before = rig.with(|studio, _| studio.workspace().view);
    let width = f32::from(plot.size.width) - 14.;
    let at = |share: f32| before.at(f32::from(plot.size.width) * share, width);
    // From a little right of the beginning, which it is drawn to, to a third.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    let (from, to) = (on_ruler(0.004), on_ruler(0.3));
    window.simulate_mouse_down(from, held, none);
    window.simulate_mouse_move(on_ruler(0.15), held, none);
    window.simulate_mouse_move(to, held, none);
    window.simulate_mouse_up(to, held, none);
    window.run_until_parked();
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.view.start, 0.);
        assert!((w.view.end() - at(0.3)).abs() < 1., "{:?}", w.view);
        assert!(!w.is_past());
    });
    // A press without a drag goes to its place.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_click(on_ruler(0.5), none);
    rig.until(|w| w.is_past());
    // Pressed twice, it shows all of time again.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_event(MouseDownEvent {
        button: held,
        position: on_ruler(0.5),
        modifiers: none,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_mouse_up(on_ruler(0.5), held, none);
    rig.with(|studio, _| assert!(studio.workspace().shows_all));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_wheel_with_ctrl_zooms_around_the_playhead(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 100_000);
    rig.act(Action::ToggleTimeline);
    rig.with(|studio, _| studio.workspace().look_at(30_000));
    rig.until(|w| w.is_past() && w.state().position() == 30_000);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let plot = window.debug_bounds("timeline").unwrap();
    let width = f32::from(plot.size.width) - 14.;
    let before = rig.with(|studio, _| studio.workspace().view);
    // Far from the playhead, which stays where it is.
    let wheel = |modifiers| ScrollEvent {
        position: point(plot.left() + plot.size.width * 0.8, plot.top() + px(40.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(100.))),
        modifiers,
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    };
    let ctrl = Modifiers {
        control: !cfg!(target_os = "macos"),
        platform: cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_event(wheel(ctrl));
    let after = rig.with(|studio, _| studio.workspace().view);
    assert!(after.span < before.span * 0.9, "{before:?} {after:?}");
    let playhead = |view: viewport::Viewport| view.x(30_000., width);
    assert!((playhead(after) - playhead(before)).abs() < 0.5);
    // Without it, around the pointer: the playhead moves away from it.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.simulate_event(wheel(Modifiers::default()));
    let last = rig.with(|studio, _| studio.workspace().view);
    assert!(playhead(last) < playhead(after) - 1.);
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_status_bar_says_what_the_mouse_does_where_it_is(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 1000);
    rig.act(Action::ToggleTimeline);
    let says = |rig: &mut Rig, at: Point<Pixels>| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.simulate_mouse_move(at, None, Modifiers::default());
        window.run_until_parked();
        rig.with(|studio, _| {
            let w = studio.workspace.as_ref().unwrap().view();
            let hints = studio.hints(&w);
            hints.into_iter().map(|(_, what)| what).collect::<Vec<_>>()
        })
    };
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let mut place = |name| window.debug_bounds(name).unwrap();
    let (side, tab, title, plot, keys) = (
        place("Side").center(),
        place("tab-Memory").center(),
        place("history-title").center(),
        place("timeline"),
        place("transport").center(),
    );
    let ruler = point(plot.center().x, plot.top() + px(8.));
    let below = point(plot.center().x, plot.top() + px(40.));
    assert!(says(&mut rig, side).contains(&"resize"));
    assert!(says(&mut rig, tab).contains(&"give it the window"));
    assert!(says(&mut rig, title).contains(&"out, into a window of its own"));
    assert!(says(&mut rig, ruler).contains(&"show a stretch"));
    assert!(says(&mut rig, below).contains(&"zoom around the playhead"));
    // Elsewhere, the keys.
    assert!(says(&mut rig, keys).contains(&"step"));
    // Over the row of another run, a press makes that run the present.
    rig.with(|studio, _| studio.workspace().branch(500, None, false));
    rig.until(|w| w.frame.run == 1 && w.frame.runs.len() == 2);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    let (plot, first, second) = (
        window.debug_bounds("timeline").unwrap(),
        window.debug_bounds("run-0").unwrap(),
        window.debug_bounds("run-1").unwrap(),
    );
    // Over the plot, at the height of each run's row; run 1 is the present.
    let row = |name: Bounds<Pixels>| point(plot.center().x, name.center().y);
    let (other, present) = (row(first), row(second));
    assert!(says(&mut rig, other).contains(&"make this run the present"));
    assert!(says(&mut rig, present).contains(&"go there"));
}

#[deny(clippy::disallowed_methods)]
mod aarch64;

#[deny(clippy::disallowed_methods)]
mod harts;

#[deny(clippy::disallowed_methods)]
mod saved;
