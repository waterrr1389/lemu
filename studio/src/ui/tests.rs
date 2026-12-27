//! The window on gpui's test platform, which needs no display.

use super::*;
use core::prelude::v1::test;
use gpui::TestAppContext;
use rvbranch::{Input, history::Event};
use std::time::{Duration, Instant};

/// Counts in t1 forever.
const COUNT: [u32; 2] = [0x0013_0313, 0xffdf_f06f];
const T1: Location = Location::Register(6);

struct Rig<'a> {
    window: WindowHandle<Studio>,
    cx: &'a mut TestAppContext,
}

/// Opens the counter on a board and has it run some steps.
fn rig<'a>(cx: &'a mut TestAppContext, board: &str, steps: u64) -> Rig<'a> {
    cx.executor().allow_parking();
    let window = cx.add_window(|window, cx| Studio::new(None, window, cx));
    let source = Source {
        name: "test".into(),
        bytes: COUNT.iter().flat_map(|i| i.to_le_bytes()).collect(),
        answers: vec![],
        about: None,
    };
    let prepared = Prepared::new(source, Board::find(board)).unwrap();
    let mut rig = Rig { window, cx };
    rig.with(|studio, cx| studio.workspace = Some(Workspace::new(prepared, cx).unwrap()));
    if steps > 0 {
        rig.with(|studio, _| studio.workspace().send(Command::Step(steps)));
        rig.until(|w| w.frame.state.position() == steps && !w.is_running());
    }
    rig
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
        let deadline = Instant::now() + Duration::from_secs(20);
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
    let mut rig = rig(cx, "basic", 400_000_000);
    let began = Instant::now();
    let mut seen = std::collections::BTreeSet::new();
    let mut moves = 0;
    // Faster than states of the past can be had.
    while began.elapsed() < Duration::from_secs(2) {
        moves += 1;
        rig.with(|studio, cx| {
            let position = 5_000_000 + moves * 700_001 % 390_000_000;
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
    let last = 5_000_000 + moves * 700_001 % 390_000_000;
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
        rig.act(Action::BackToNow);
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
        w.send(Command::Edit(Edit::Register(6, 7)));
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
fn borders_between_panels_can_be_dragged(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    for (split, name, by, wider) in [
        (Split::Details, "Details", point(px(-60.), px(0.)), 60.),
        (Split::State, "State", point(px(-40.), px(0.)), 40.),
        (Split::Registers, "Registers", point(px(0.), px(30.)), 30.),
        (Split::Console, "Console", point(px(0.), px(-50.)), 50.),
    ] {
        let before = rig.with(|studio, _| studio.layout.wanted(split));
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let from = window.debug_bounds(name).unwrap().center();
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
        let after = rig.with(|studio, _| studio.layout.wanted(split));
        assert_eq!(after - before, wider, "{split:?}");
    }
}
