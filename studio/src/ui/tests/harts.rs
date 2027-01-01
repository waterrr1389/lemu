//! Machines with several harts.

use super::*;
use core::prelude::v1::test;

/// Hart 0 counts in t1, hart 1 counts in t1 and stores it, hart 2 sleeps for good.
const THREE: [u32; 12] = [
    0xf140_2573, // csrr a0, mhartid
    0x0005_0e63, // beqz a0, .+28
    0xfff5_0513, // addi a0, a0, -1
    0x0005_1e63, // bnez a0, .+28
    0x0000_0297, // auipc t0, 0
    0x0013_0313, // addi t1, t1, 1
    0x1062_a023, // sw t1, 256(t0)
    0xff9f_f06f, // j .-8
    0x0013_0313, // addi t1, t1, 1
    0xffdf_f06f, // j .-4
    0x1050_0073, // wfi
    0xffdf_f06f, // j .-4
];
const ORIGIN: u64 = 0x8000_0000;
const STORE: u64 = ORIGIN + 24;
/// The instruction after the one that hart 2 sleeps in.
const SLEEP: u64 = ORIGIN + 44;
const COUNTED: Location = Location::Memory {
    addr: ORIGIN + 16 + 256,
    size: 4,
};

const fn t1(hart: u8) -> Location {
    Location::Register { hart, index: 6 }
}

/// Three harts that have made some steps.
fn three<'a>(cx: &'a mut TestAppContext, steps: u64) -> Rig<'a> {
    three_on(cx, "basic", steps)
}

fn three_on<'a>(cx: &'a mut TestAppContext, board: &str, steps: u64) -> Rig<'a> {
    let source = Source {
        name: "three".into(),
        bytes: THREE.iter().flat_map(|i| i.to_le_bytes()).collect(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 3,
    };
    let mut rig = open(cx, source, board);
    rig.with(|studio, _| {
        let w = studio.workspace();
        w.send(Command::Speed(Speed::Unlimited));
        w.send(Command::Step(steps));
    });
    rig.until(|w| w.frame.state.position() == steps && !w.is_running());
    rig
}

/// Does something that asks the past, and waits for the answer.
fn ask(rig: &mut Rig, action: Action) -> u64 {
    rig.act(action);
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| studio.workspace().state().position())
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn what_is_shown_is_that_of_the_hart_that_was_chosen(cx: &mut TestAppContext) {
    let mut rig = three(cx, 10_000);
    rig.with(|studio, cx| {
        assert_eq!(studio.workspace().hart(), 0);
        studio.select(t1(0), cx);
    });
    for hart in [2, 1, 0] {
        click(&mut rig, ["hart-0", "hart-1", "hart-2"][usize::from(hart)]);
        rig.with(|studio, _| {
            let w = studio.workspace().view();
            assert_eq!(w.hart(), hart);
            assert_eq!(w.selection, Some(t1(hart)));
            assert_eq!(w.on_hart().pc(), w.state().pc_of(hart));
            for other in 0..3 {
                let name = match other == hart {
                    true => "t1".to_owned(),
                    false => format!("hart {other} t1"),
                };
                assert_eq!(w.name(t1(other)), name);
            }
        });
    }
    // A value of another hart leads to that one.
    rig.with(|studio, cx| {
        studio.select(t1(1), cx);
        assert_eq!(studio.workspace().hart(), 1);
        studio.select(COUNTED, cx);
        assert_eq!(studio.workspace().hart(), 1);
    });
    for (keys, hart) in [("tab", 2), ("tab", 0), ("shift-tab", 2), ("shift-tab", 1)] {
        press(&mut rig, keys);
        rig.with(|studio, _| {
            assert_eq!(studio.workspace().hart(), hart);
            assert_eq!(studio.workspace().selection, Some(COUNTED));
        });
    }
    // The others are in the margin, where they stand.
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("at-0").is_some() && window.debug_bounds("at-2").is_some());
    assert!(window.debug_bounds("at-1").is_none());
}

#[gpui::test]
fn a_key_that_is_typed_somewhere_does_not_change_the_hart(cx: &mut TestAppContext) {
    let mut rig = three_on(cx, "virt", 1000);
    assert!(rig.with(|studio, _| studio.can(Action::TypeToConsole)));
    // A field, the commands, a menu, the keys, and the console.
    for open in [
        Action::GoToStep,
        Action::Palette,
        Action::ChooseMachine,
        Action::Help,
        Action::TypeToConsole,
    ] {
        for key in ["tab", "shift-tab", "ctrl-right", "ctrl-left"] {
            rig.act(open);
            press(&mut rig, key);
            rig.with(|studio, cx| {
                assert_eq!(studio.workspace().hart(), 0, "{key} with {open:?}");
                assert!(!studio.workspace().is_asking(), "{key} with {open:?}");
                studio.field = None;
                studio.palette = None;
                studio.menu = None;
                studio.help = false;
                studio.stop_typing(cx);
            });
        }
    }
    rig.until(|w| !w.is_running());
    rig.with(|studio, _| assert_eq!(studio.workspace().state().position(), 1000));
    press(&mut rig, "tab");
    rig.with(|studio, _| assert_eq!(studio.workspace().hart(), 1));
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn one_hart_has_no_buttons_and_no_others(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 10);
    let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
    window.run_until_parked();
    assert!(window.debug_bounds("hart-0").is_none());
    for key in ["tab", "shift-tab", "ctrl-right", "ctrl-left"] {
        rig.with(|studio, _| studio.message = None);
        press(&mut rig, key);
        rig.with(|studio, _| {
            assert!(studio.message.is_some());
            assert_eq!(studio.workspace().state().position(), 10);
        });
    }
}

#[gpui::test]
fn the_arrows_move_the_hart_that_is_looked_at(cx: &mut TestAppContext) {
    let mut rig = three(cx, 9000);
    // Which hart made each step.
    let harts: Vec<u8> = rig.with(|studio, _| {
        let recording = studio.workspace().run().recording.clone();
        let mut machine = recording.at(0).unwrap();
        let steps = (0..9000).map(|_| Step::take(&mut machine).unwrap().hart);
        steps.collect()
    });
    let next = |hart, from: u64| (from..9000).find(|&at| harts[at as usize] == hart);
    let last = |hart, from: u64| (0..from).rev().find(|&at| harts[at as usize] == hart);
    // From shortly before the ends of some turns, over them and back.
    let ends = (1000..9000).filter(|&at: &usize| harts[at] != harts[at - 1]);
    let starts: Vec<u64> = ends.take(6).map(|end| end as u64 - 3).collect();
    assert_eq!(starts.len(), 6);
    for (i, start) in starts.into_iter().enumerate() {
        let hart = (i % 2) as u8;
        rig.with(|studio, _| {
            studio.workspace().look_at_hart(hart);
            studio.workspace().look_at(start);
        });
        // With the steps around known, and without.
        rig.until(|w| !w.is_asking() && (i < 3 || w.survey().is_some()));
        let mut at = start;
        for _ in 0..8 {
            at = next(hart, at).unwrap() + 1;
            assert_eq!(ask(&mut rig, Action::Step), at);
        }
        for _ in 0..12 {
            at = last(hart, at).unwrap();
            assert_eq!(ask(&mut rig, Action::StepBack), at);
        }
        assert_eq!(ask(&mut rig, Action::StepAny), at + 1);
        assert_eq!(ask(&mut rig, Action::StepAnyBack), at);
        rig.with(|studio, _| assert_eq!(studio.workspace().hart(), hart));
        rig.act(Action::BackToNow);
    }
    // The present: the one that is not next waits for its turn.
    let next = rig.with(|studio, _| studio.workspace().state().hart());
    let other = 1 - next;
    rig.with(|studio, _| studio.workspace().look_at_hart(other));
    rig.act(Action::Step);
    rig.until(|w| w.frame.state.position() > 9001 && !w.is_running());
    rig.with(|studio, _| assert_eq!(studio.workspace().hart(), other));
}

#[gpui::test]
fn a_step_past_the_end_of_the_record_is_made_in_the_present(cx: &mut TestAppContext) {
    let mut rig = three(cx, 3000);
    // From the last step of the hart that is not next, there is none to follow.
    let other = rig.with(|studio, _| 1 - studio.workspace().state().hart());
    rig.with(|studio, _| {
        studio.workspace().look_at_hart(other);
        studio.workspace().look_at(2999);
    });
    rig.until(|w| !w.is_asking());
    rig.act(Action::Step);
    rig.until(|w| !w.is_past() && w.frame.state.position() > 3000 && !w.is_running());
    rig.with(|studio, _| assert_eq!(studio.workspace().hart(), other));
}

#[gpui::test]
fn what_stops_the_machine_shows_its_hart(cx: &mut TestAppContext) {
    let mut rig = three(cx, 3000);
    let places = |code: &[u64]| {
        let mut stops = lemu_studio::engine::stops::Stops::default();
        stops.places.code = code.iter().copied().collect();
        stops
    };
    let stop = |rig: &mut Rig, words: &str| {
        let count = rig.with(|studio, _| studio.workspace().frame.ended_with.0);
        rig.act(Action::Run);
        rig.until(|w| w.frame.ended_with.0 > count);
        rig.with(|studio, _| {
            let view = studio.workspace.as_ref().unwrap().view();
            let said = studio.status_words(&view).1;
            assert!(said.starts_with(words), "{said}");
        });
    };
    rig.with(|studio, _| studio.workspace().look_at_hart(2));
    rig.with(|studio, _| studio.workspace().change_stops(|s| *s = places(&[STORE])));
    stop(&mut rig, "Hart 1 at a breakpoint");
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().hart(), 1);
        assert_eq!(studio.workspace().on_hart().pc(), STORE);
        studio.workspace().change_stops(|s| *s = Default::default());
        studio.workspace().look_at_hart(0);
        studio.workspace().toggle_watch(ORIGIN + 16 + 256, 4);
    });
    stop(&mut rig, "Hart 1: ");
    rig.with(|studio, _| assert_eq!(studio.workspace().hart(), 1));
    // The past: whoever made the step, unless it is only a place in time.
    rig.with(|studio, _| {
        let w = studio.workspace();
        w.look_at_hart(0);
        w.selection = Some(COUNTED);
    });
    ask(&mut rig, Action::LastWrite);
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!((w.hart(), w.on_hart().pc()), (1, STORE));
        w.look_at_hart(2);
        w.look_at(1234);
    });
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().hart(), 2);
        studio
            .workspace()
            .change_stops(|s| *s = places(&[ORIGIN + 32]));
    });
    ask(&mut rig, Action::RunBack);
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!((w.hart(), w.on_hart().pc()), (0, ORIGIN + 32));
    });
}

#[gpui::test]
fn a_hart_that_makes_no_step_is_told(cx: &mut TestAppContext) {
    let mut rig = three(cx, 3000);
    rig.with(|studio, _| {
        let w = studio.workspace();
        w.look_at_hart(2);
        assert_eq!(w.on_hart().pc(), SLEEP);
    });
    rig.act(Action::Step);
    rig.until(|w| w.frame.status == Status::Paused(Cause::Idle(2)));
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().hart(), 2);
        let view = studio.workspace.as_ref().unwrap().view();
        let said = studio.status_words(&view).1;
        assert_eq!(said, "Hart 2 sleeps or gets no turn");
    });
    // It slept for longer than is searched.
    rig.act(Action::StepBack);
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| {
        let message = studio.message.clone().unwrap();
        assert!(message.starts_with("Hart 2 made no step"), "{message}");
        assert!(!studio.workspace().is_past());
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn the_menu_of_the_machine_offers_more_harts(cx: &mut TestAppContext) {
    let mut rig = rig(cx, "basic", 0);
    for (name, harts) in [("harts-4", 4), ("harts-1", 1)] {
        rig.act(Action::ChooseMachine);
        click(&mut rig, name);
        let deadline = Instant::now() + Duration::from_secs(120);
        while rig.with(|studio, _| studio.workspace().state().harts()) != harts {
            assert!(Instant::now() < deadline);
            rig.cx.run_until_parked();
        }
        rig.with(|studio, _| {
            assert_eq!(studio.workspace().board.name, "basic");
            assert_eq!(studio.workspace().state().position(), 0);
        });
    }
}

#[test]
fn the_number_of_harts_is_kept_with_the_files() {
    let files = Files {
        opened: vec!["/a/kernel".into(), "/a/fs.img".into()],
        harts: Some(4),
        ..Files::default()
    };
    assert!(Files::from_line(&files.to_line().unwrap()) == Some(files.clone()));
    assert_eq!(files.title().0, "kernel and fs.img with 4 harts");
    assert!(files.clone().absolute() == files);
    for wrong in ["o/a\th", "o/a\th0", "o/a\th9", "h4"] {
        assert!(Files::from_line(wrong).is_none(), "{wrong}");
    }
}

#[gpui::test]
fn a_register_that_a_link_names_is_the_one_of_its_hart(cx: &mut TestAppContext) {
    let mut rig = three(cx, 3000);
    // As the links of an origin do.
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.hart(), 0);
        w.choose(t1(1));
        w.look_at(1000);
    });
    rig.until(|w| !w.is_asking());
    rig.with(|studio, _| {
        assert_eq!(studio.workspace().hart(), 1);
        assert_eq!(studio.workspace().selection, Some(t1(1)));
    });
}

#[gpui::test]
fn code_is_shown_of_a_hart_that_stops_again_without_a_step(cx: &mut TestAppContext) {
    // Hart 1 asks for a number, and the others count.
    let code = [
        0xf140_2573_u32, // csrr a0, mhartid
        0xfff5_0513,     // addi a0, a0, -1
        0x0005_1863,     // bnez a0, .+16
        0x1000_02b7,     // lui t0, 0x10000
        0x0002_a503,     // lw a0, 0(t0)
        0xffdf_f06f,     // j .-4
        0x0013_0313,     // addi t1, t1, 1
        0xffdf_f06f,     // j .-4
    ];
    let source = Source {
        name: "asks".into(),
        bytes: code.iter().flat_map(|i| i.to_le_bytes()).collect(),
        disk: None,
        initrd: None,
        append: None,
        answers: vec![],
        about: None,
        names: vec![],
        harts: 3,
    };
    let mut rig = open(cx, source, "basic");
    rig.act(Action::Run);
    rig.until(|w| matches!(w.frame.status, Status::Waiting { .. }));
    rig.act(Action::Run);
    rig.until(|w| matches!(w.frame.status, Status::Waiting { resumes: false, .. }));
    let count = rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.hart(), 1);
        w.look_at_hart(0);
        // Whatever is shown now, it is not where hart 1 stands.
        w.listing = Rc::default();
        w.frame.ended_with.0
    });
    rig.act(Action::Run);
    rig.until(|w| w.frame.ended_with.0 > count);
    rig.with(|studio, _| {
        let w = studio.workspace();
        assert_eq!(w.hart(), 1);
        assert!(w.listing.find(w.on_hart().pc()).is_some());
    });
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI knows places only with debug assertions"
)]
fn a_press_on_the_band_of_a_hart_goes_there_and_looks_at_it(cx: &mut TestAppContext) {
    let mut rig = three(cx, 10_000);
    rig.act(Action::ToggleTimeline);
    rig.until(|w| w.survey().is_some());
    let places = |rig: &mut Rig| {
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        window.run_until_parked();
        let mut band = |name| window.debug_bounds(name);
        let bands = [band("band-0"), band("band-1"), band("band-2")];
        (
            window.debug_bounds("timeline").unwrap(),
            bands.map(Option::unwrap),
        )
    };
    let (plot, bands) = places(&mut rig);
    for hart in [2, 1, 0] {
        let y = bands[usize::from(hart)].center().y;
        let at = |share: f32| point(plot.left() + plot.size.width * share, y);
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        let held = MouseButton::Left;
        window.simulate_mouse_down(at(0.5), held, Modifiers::default());
        rig.until(|w| w.is_past() && !w.is_asking());
        let shown = |studio: &mut Studio| {
            let w = studio.workspace();
            (w.hart(), w.state().position())
        };
        let (looked_at, position) = rig.with(|studio, _| shown(studio));
        assert_eq!(looked_at, hart);
        assert!((4500..5500).contains(&position), "{position}");
        // A drag over the bands of others stays with this one.
        let mut window = gpui::VisualTestContext::from_window(rig.window.into(), rig.cx);
        let other = point(at(0.25).x, bands[usize::from((hart + 1) % 3)].center().y);
        window.simulate_mouse_move(other, held, Modifiers::default());
        window.simulate_mouse_up(other, held, Modifiers::default());
        rig.until(|w| !w.is_asking());
        let (looked_at, position) = rig.with(|studio, _| shown(studio));
        assert_eq!(looked_at, hart);
        assert!((2000..3000).contains(&position), "{position}");
    }
    // The name of a band chooses its hart and stays at the position.
    click(&mut rig, "band-1");
    rig.with(|studio, _| assert_eq!(studio.workspace().hart(), 1));
}

#[gpui::test]
fn the_history_leaves_room_for_the_bands_of_its_harts(cx: &mut TestAppContext) {
    let height = |rig: &mut Rig| {
        rig.act(Action::ToggleTimeline);
        rig.until(|w| w.survey().is_some());
        rig.with(|studio, _| studio.timeline_height(timeline::Time::Main))
    };
    let mut rig = three(cx, 1000);
    assert_eq!(height(&mut rig), 112.);
    rig.with(|studio, _| {
        let w = studio.workspace.as_ref().unwrap().view();
        // Hart 2 sleeps, and the others count.
        let harts: Vec<_> = w
            .run()
            .samples
            .points()
            .iter()
            .map(|point| point.2)
            .collect();
        let mut machine = w.run().recording.at(0).unwrap();
        let steps = (0..harts.len()).map(|_| Step::take(&mut machine).unwrap().hart);
        assert!(harts.iter().copied().eq(steps));
    });
}
