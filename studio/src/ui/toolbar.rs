//! Driving the machine, and saying what it is doing.

use super::{widgets::*, *};
use layout::Group;
use lemu::riscv::Device;
use lemu_studio::engine::session::Cause;

pub const HEIGHT: f32 = 36.;
pub const STATUS_HEIGHT: f32 = 22.;
/// From this width on there is room for more than the least.
const WIDE: f32 = 1100.;

/// The width that decides what the toolbar has room for. Window buttons take
/// some of it on one side, and the other side gets as much.
fn room(window: &Window) -> f32 {
    let buttons = match frame::is_ours(window) {
        true => 200.,
        false if cfg!(target_os = "macos") => 100.,
        false => 0.,
    };
    f32::from(frame::content_size(window).width) - buttons
}

/// Speeds on offer. Watching takes the slow ones.
const SPEEDS: [(&str, Speed); 7] = [
    ("As fast as possible", Speed::Unlimited),
    ("Real time", Speed::Real(1.)),
    ("A tenth of real time", Speed::Real(0.1)),
    ("1,000 steps a second", Speed::Steps(1000.)),
    ("100 steps a second", Speed::Steps(100.)),
    ("10 steps a second", Speed::Steps(10.)),
    ("1 step a second", Speed::Steps(1.)),
];

fn speed_name(speed: Speed) -> SharedString {
    let known = SPEEDS.iter().find(|(_, s)| *s == speed);
    match (known, speed) {
        (Some((name, _)), _) => (*name).into(),
        (None, Speed::Unlimited) => "As fast as possible".into(),
        (None, Speed::Real(factor)) => format!("{factor} × real time").into(),
        (None, Speed::Steps(rate)) => format!("{rate} steps a second").into(),
    }
}

impl Studio {
    /// A button for an action, with its name and key as a hint.
    pub(super) fn tool(
        &self,
        action: Action,
        icon: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let entry = actions::entry(action);
        tool(entry.title, icon, self.can(action))
            .tooltip(tip(entry.title, actions::shortcut(action)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.act(action, cx);
            }))
    }

    pub(super) fn button(
        &self,
        action: Action,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let entry = actions::entry(action);
        button(entry.title, label)
            .tooltip(tip(entry.title, actions::shortcut(action)))
            .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
    }

    /// What the machine is doing, in words.
    pub(super) fn status_words(&self, w: &View) -> (Tone, String) {
        // Whoever stops the machine stays next.
        let next = w.frame.state.hart();
        match &w.frame.status {
            Status::Paused(Cause::Breakpoint) if w.has_harts() => {
                (CHANGED, format!("Hart {next} at a breakpoint"))
            }
            Status::Paused(Cause::Watched(access, hart)) if w.has_harts() => (
                CHANGED,
                format!(
                    "Hart {hart}: {} = {}",
                    w.label(access.addr),
                    w.readable(access.value)
                ),
            ),
            Status::Waiting { wait, .. } if w.has_harts() => (
                INPUT,
                match wait {
                    Wait::Answer { .. } => format!("Hart {next} waits for a number"),
                    Wait::Interrupt => "All harts asleep until an interrupt".into(),
                },
            ),
            Status::Fault { .. } if w.has_harts() => (ERROR, format!("Hart {next} cannot go on")),
            Status::Running => (OK, "Running".into()),
            Status::Paused(Cause::Start) => (MUTED, "Ready to start".into()),
            Status::Paused(Cause::Asked) => (MUTED, "Paused".into()),
            Status::Paused(Cause::Breakpoint) => (CHANGED, "At a breakpoint".into()),
            Status::Paused(Cause::Watched(access, _)) => (
                CHANGED,
                format!("{} = {}", w.label(access.addr), w.readable(access.value)),
            ),
            Status::Paused(Cause::Idle(hart)) => {
                (MUTED, format!("Hart {hart} sleeps or gets no turn"))
            }
            Status::Waiting { wait, .. } => (
                INPUT,
                match wait {
                    Wait::Answer { .. } => "Waiting for a number".into(),
                    Wait::Interrupt => "Asleep until an interrupt".into(),
                },
            ),
            Status::Halted(0) => (OK, "Ended, exit 0".into()),
            Status::Halted(code) => (ERROR, format!("Ended, exit {}", *code as i32)),
            Status::Fault { .. } => (ERROR, "Cannot go on".into()),
        }
    }

    /// Whether what is asked is asked in this window.
    pub(super) fn asked_here(&self, window: &Window) -> bool {
        self.at
            .is_none_or(|at| at == window.window_handle().window_id())
    }

    pub(super) fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_frame = frame::is_ours(window);
        // Room for the buttons macOS draws over the toolbar.
        let native_buttons = cfg!(target_os = "macos") && !window.is_fullscreen();
        let width = room(window);
        let view = self.workspace.as_ref().map(Workspace::view);
        // Both sides get the same room, whatever they hold, so that what
        // drives the machine stays where it is.
        let side = || row().flex_1().flex_basis(px(0.)).min_w_0().h_full();
        let left = side().gap_1().child(self.tool(Action::Open, "open", cx));
        let name = |name: SharedString| {
            div()
                .px_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name)
        };
        let left = match (&self.opening, &self.workspace) {
            (Some(opening), _) => left.child(text(opening.clone(), ACCENT).px_1().truncate()),
            (None, None) => left.child(name("LeMU Studio".into())),
            (None, Some(w)) => {
                let harts = match w.source.harts {
                    1 => String::new(),
                    harts => format!(", {harts} harts"),
                };
                let machine = format!("{} {}{harts}", w.isa.name, w.board.name);
                left.child(name(w.source.name.clone().into()))
                    .child(self.menu_button(Menu::Machine, machine, window, cx))
            }
        };
        let right = side()
            .gap_1()
            .child(match &view {
                Some(w) => self.activity(w, width, cx),
                None => div().flex_1(),
            })
            // A narrow window leaves these to their keys and the commands.
            .when(view.is_some() && width >= 960., |s| {
                let dock = self.layout.is_open(Group::Dock);
                let side = self.layout.is_open(Group::State) || self.layout.is_open(Group::Inspect);
                s.child(self.tool(
                    Action::ToggleDock,
                    if dock {
                        "panel-bottom-on"
                    } else {
                        "panel-bottom"
                    },
                    cx,
                ))
                .child(self.tool(
                    Action::ToggleSide,
                    if side { "panel-side-on" } else { "panel-side" },
                    cx,
                ))
            })
            .child(self.tool(Action::Palette, "search", cx))
            // The narrowest window leaves it to its keys.
            .when(width >= 700., |s| {
                s.child(self.tool(Action::Help, "help", cx))
            })
            .when(client_frame, |s| {
                s.child(tool("minimize", "minimize", true).on_click(|_, w, _| w.minimize_window()))
                    .child(tool("maximize", "maximize", true).on_click(|_, w, _| w.zoom_window()))
                    // Panels in windows of their own do not outlive this one.
                    .child(
                        tool("close", "close", true).on_click(
                            cx.listener(|this, _, _, cx| this.guarded(Pending::Quit, cx)),
                        ),
                    )
            });
        row()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .when(native_buttons, |s| s.pl(px(82.)))
            .when(client_frame || cfg!(target_os = "macos"), |s| {
                s.on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
            })
            .child(left)
            .children(view.as_ref().map(|w| self.transport(w, cx)))
            .child(right)
    }

    /// What drives the machine: back in time to the left of the button that
    /// runs, forward to the right, each kind of step as far from it as the
    /// other.
    fn transport(&self, w: &View, cx: &mut Context<Self>) -> Div {
        let running = w.wants_to_run() && !w.is_past();
        row()
            .debug_selector(|| "transport".into())
            .flex_shrink_0()
            .gap(px(2.))
            .child(self.tool(Action::Reset, "reset", cx))
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(LINE)))
            .child(self.tool(Action::OutBack, "out-back", cx))
            .child(self.tool(Action::OverBack, "over-back", cx))
            .child(self.tool(Action::StepBack, "back", cx))
            .child(self.tool(Action::RunBack, "run-back", cx))
            .child(
                self.tool(Action::Run, if running { "pause" } else { "run" }, cx)
                    .w(px(34.))
                    .when(self.can(Action::Run), |s| s.bg(rgb(RAISED))),
            )
            .child(self.tool(Action::Step, "step", cx))
            .child(self.tool(Action::StepOver, "over", cx))
            .child(self.tool(Action::StepOut, "out", cx))
    }

    /// What the machine is doing and where it is, or that the past is shown.
    fn activity(&self, w: &View, width: f32, cx: &mut Context<Self>) -> Div {
        let wide = width >= WIDE;
        let steps = count(w.state().position());
        if w.is_past() {
            // A narrow window has the step in the line at its lower edge, and
            // the narrowest only the way back: words cut short say nothing.
            let words = match width {
                WIDE.. => Some(format!("Looking at step {steps}")),
                680.0.. => Some("The past".to_string()),
                _ => None,
            };
            // Whoever sees this drives nothing: the present is elsewhere.
            let past = row()
                .min_w_0()
                .h(px(24.))
                .pl_2()
                .pr(px(2.))
                .gap_2()
                .rounded_md()
                .bg(rgb(CHANGED_BG))
                .children(words.map(|words| text(words, CHANGED).truncate()))
                .child(
                    self.button(Action::BackToNow, "Back to now", cx)
                        .h(px(20.))
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                );
            return row().flex_1().min_w_0().pl_1().child(past);
        }
        let (tone, words) = self.status_words(w);
        row()
            .flex_1()
            .min_w_0()
            .pl_2()
            .gap_2()
            .child(
                div()
                    .size(px(7.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(tone)),
            )
            .child(
                text(words, if tone == MUTED { TEXT } else { tone })
                    // The number of steps stands still under the usual words.
                    .when(wide, |s| s.min_w(px(104.)))
                    .truncate(),
            )
            .when(wide, |s| {
                s.child(
                    text(format!("step {steps}"), FAINT)
                        .flex_shrink_0()
                        .whitespace_nowrap(),
                )
            })
    }

    /// Stands where the keyboard would go to the machine: what is shown is the
    /// past, and that cannot be typed to.
    pub(super) fn past_choices(&self, place: Typing, cx: &mut Context<Self>) -> Vec<Div> {
        let id = match place {
            Typing::Screen => "screen-past",
            _ => "console-past",
        };
        let choice = |action, label: &'static str, cx: &mut Context<Self>| {
            link((id, action as usize), label)
                .px_1()
                .tooltip(tip(actions::entry(action).title, actions::shortcut(action)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.act(action, cx);
                    this.typing = place;
                }))
        };
        let tried = self.typing == place;
        // What stays where there is little room comes first: the toolbar has
        // a way back to now as well.
        vec![
            row().child(choice(Action::Branch, "Branch here", cx)),
            row().child(choice(Action::BackToNow, "Back to now", cx)),
            match tried {
                true => text("The past cannot be typed to.", CHANGED),
                false => text("To type here:", FAINT),
            },
        ]
    }

    /// A button that opens a menu against itself.
    fn menu_button(
        &self,
        menu: Menu,
        label: impl Into<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (action, below) = match menu {
            Menu::Machine => (Action::ChooseMachine, true),
            // It is at the lower edge of the window.
            Menu::Speed => (Action::ChooseSpeed, false),
        };
        let entry = actions::entry(action);
        let open = self.menu == Some(menu) && self.asked_here(window);
        let list = self.workspace.as_ref().filter(|_| open);
        let list = list.map(|w| popover(self.menu_list(menu, w, cx), below, !below));
        row()
            .id(entry.title)
            .debug_selector(move || format!("{menu:?}"))
            .relative()
            .h(px(if below { 24. } else { 18. }))
            .pl_2()
            .pr_1()
            .gap(px(2.))
            .flex_shrink_0()
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(if open { TEXT } else { MUTED }))
            .when(open, |s| s.bg(rgb(RAISED)))
            .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Not over the menu that it would name.
            .when(!open, |s| {
                s.tooltip(tip(entry.title, actions::shortcut(action)))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
            .child(label.into())
            .child(icon("down", MUTED).size(px(12.)))
            .children(list)
    }

    /// The choices of a menu.
    fn menu_list(&self, menu: Menu, w: &Workspace, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = column()
            .id("menu")
            .debug_selector(|| "menu".into())
            .p_1()
            .rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .occlude()
            // Whatever the text around its button is like.
            .text_color(rgb(TEXT))
            .text_size(px(12.5))
            .line_height(px(18.))
            .cursor_default()
            // A press in it is not one on what is below it.
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        let note = |words: &'static str| text(words, FAINT).px_2().py_1().text_size(px(11.5));
        match menu {
            Menu::Speed => {
                list = list.w(px(230.));
                for (i, (name, speed)) in SPEEDS.into_iter().enumerate() {
                    let on = w.frame.speed == speed;
                    list = list.child(menu_row(("speed", i), on).child(name).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.set_speed(speed, cx);
                        }),
                    ));
                }
                // The clock has already gone on to the end of the sleep.
                list.child(note(
                    "Real time: a key may end a program's sleep early, so that it answers at once.",
                ))
            }
            Menu::Machine => {
                list = list.w(px(420.));
                for (i, board) in Board::ALL.iter().enumerate() {
                    let on = w.board.name == board.name;
                    list = list.child(
                        menu_row(("board", i), on)
                            .h_auto()
                            .py_1()
                            .items_start()
                            .child(div().w(px(56.)).flex_shrink_0().child(board.name))
                            .child(text(board.about, MUTED).flex_1().min_w_0())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(w) = &this.workspace {
                                    this.open_source(w.source.clone(), Some(board), cx);
                                }
                            })),
                    );
                }
                let mut harts = row()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .child(text("Harts", MUTED).pr_1());
                for number in workspace::HARTS {
                    let on = w.source.harts == number;
                    harts = harts.child(
                        choice(("harts", usize::from(number)), number, on)
                            .debug_selector(move || format!("harts-{number}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(w) = &this.workspace {
                                    let (mut source, board) = (w.source.clone(), w.board);
                                    source.harts = number;
                                    this.open_source(source, Some(board), cx);
                                }
                            })),
                    );
                }
                list.child(harts)
                    .child(note("Another machine starts the program again."))
                    .child(div().my_1().h(px(1.)).bg(rgb(LINE)))
                    .child(self.machine(&w.view()))
            }
        }
    }

    /// What the machine at hand is made of.
    fn machine(&self, w: &View) -> Div {
        let readable = |size: u64| match size {
            s if s % (1 << 20) == 0 => format!("{} MiB", s >> 20),
            s => format!("{} KiB", s >> 10),
        };
        let mut lines = column()
            .px_2()
            .py_1()
            .gap(px(2.))
            .child(text(format!("{}, {}", w.isa.name, w.board.name), MUTED));
        for range in w.state().memory() {
            let size = readable(range.end - range.start);
            lines = lines.child(
                row()
                    .gap_2()
                    .child(mono(format!("0x{}", w.address(range.start)), FAINT))
                    .child(text(size, FAINT)),
            );
        }
        let disk = w.state().devices().find_map(|(_, device)| match device {
            Device::Disk(disk) => Some(disk.size()),
            _ => None,
        });
        let disk = disk.map(|size| match size {
            Some(size) => format!("disk of {}", readable(size)),
            None => "no disk in it".into(),
        });
        let names = w.source.names.iter().map(|file| {
            let label = format!("names from {}", file.name);
            text(label, FAINT).truncate()
        });
        lines
            .children(disk.map(|disk| text(disk, FAINT)))
            .children(names)
    }

    /// What closes a menu at a press beside it. The window of a panel has no
    /// button for the menu to open from, so there it holds the menu as well.
    pub(super) fn menu_overlay(
        &self,
        main: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (menu, w) = (self.menu?, self.workspace.as_ref()?);
        // All of it can be reached, however small that window is.
        let list = (!main).then(|| {
            div().absolute().inset_2().flex().items_start().child(
                self.menu_list(menu, w, cx)
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll(),
            )
        });
        Some(
            div()
                .id("menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .children(list),
        )
    }

    /// What the mouse does with what the pointer is on, the most useful
    /// first, if it does something.
    fn mouse_hints(&self) -> Option<Vec<(String, &'static str)>> {
        use workbench::Pointing;
        let words: &[(&str, &'static str)] = match self.pointing {
            Some(Pointing::Split(Split::History)) => {
                &[("Drag", "resize"), ("Double-click", "fit what it shows")]
            }
            Some(Pointing::Split(_)) => {
                &[("Drag", "resize"), ("Double-click", "follow the window")]
            }
            Some(Pointing::Tab) => &[
                ("Drag", "move, or out of the window"),
                ("Double-click", "give it the window"),
                ("Right-click", "more"),
            ],
            Some(Pointing::HistoryTitle) => &[
                ("Drag", "out, into a window of its own"),
                ("Right-click", "more"),
            ],
            None => return self.time_hints(),
        };
        Some(
            words
                .iter()
                .map(|(how, what)| (how.to_string(), *what))
                .collect(),
        )
    }

    /// Keys worth knowing for what is at hand, the most useful first. What
    /// the pointer is on comes first: that is where the hand is.
    pub(super) fn hints(&self, w: &View) -> Vec<(String, &'static str)> {
        use Action::*;
        if let Some(hints) = self.mouse_hints() {
            return hints;
        }
        if self.typing != Typing::Commands {
            return vec![(actions::pretty("shift-escape"), "keys back to commands")];
        }
        let list: &[(Action, &'static str)] = if w.is_past() {
            &[(BackToNow, "back to now"), (Branch, "branch from here")]
        } else if w.wants_to_run() {
            &[(Run, "pause")]
        } else if w.selection.is_some() {
            &[
                (LastWrite, "last write"),
                (Change, "change"),
                (ClearSelection, "clear"),
            ]
        } else if matches!(w.frame.status, Status::Halted(_)) {
            &[(Reset, "start again"), (StepBack, "step back")]
        } else {
            &[(Run, "run"), (Step, "step"), (StepBack, "step back")]
        };
        let hint = |(action, label): &(Action, &'static str)| (actions::shortcut(*action), *label);
        // Only what would do something now.
        let possible = list.iter().filter(|(action, _)| self.can(*action));
        possible.map(hint).collect()
    }

    pub(super) fn status_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let bar = row()
            .h(px(STATUS_HEIGHT))
            .flex_shrink_0()
            .pl_3()
            .pr_2()
            .gap_3()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_size(px(11.5))
            .line_height(px(16.));
        let message = self.message.clone();
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return bar.children(message.map(|m| text(m, CHANGED)));
        };
        let width = f32::from(frame::content_size(window).width);
        let past = w.is_past();
        let says = self.message.is_some()
            || w.frame.refusal.is_some()
            || past
            || matches!(w.frame.status, Status::Fault { .. })
            || w.searching().is_some();
        let left = match (message, &w.frame.refusal, &w.frame.status) {
            _ if w.searching().is_some() => {
                let at = w.searching().unwrap_or_default();
                row()
                    .gap_2()
                    .child(text(format!("Searching, at step {}", count(at)), CHANGED))
                    .child(key_hint(actions::shortcut(Action::BackToNow)))
                    .child(text("gives up", FAINT))
            }
            (Some(message), ..) => text(message, CHANGED),
            (None, Some(refusal), _) => text(refusal.clone(), CHANGED),
            (None, None, Status::Fault { reason, missing }) if !past => {
                let other = missing.and_then(|addr| board_with(addr, w.board));
                row()
                    .gap_2()
                    // The words give way, never what can be done about them.
                    .child(text(reason.clone(), ERROR).min_w_0().truncate())
                    .children(other.map(|board| {
                        link(
                            "other-machine",
                            format!("{} has it. Start there", board.name),
                        )
                        .debug_selector(|| "other-machine".into())
                        .px_1()
                        .flex_shrink_0()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(w) = &this.workspace {
                                this.open_source(w.source.clone(), Some(board), cx);
                            }
                        }))
                    }))
            }
            _ if past => {
                // What stopped the machine is said here as it is in the present.
                let activity = match &w.frame.status {
                    Status::Fault { reason, .. } => reason.to_string(),
                    _ => self.status_words(w).1,
                };
                let now = count(w.frame.state.position());
                text(format!("The present, at step {now}: {activity}"), FAINT)
            }
            _ => div(),
        };
        let hint = |(key, label): (String, &'static str)| {
            row()
                .gap_1()
                .flex_shrink_0()
                .child(key_hint(key))
                .child(text(label, FAINT))
        };
        // What is said goes before keys worth knowing.
        let keys = match width {
            w if w >= WIDE => 3,
            w if w >= 900. && !says => 1,
            _ => 0,
        };
        let all = (actions::shortcut(Action::Palette), "all commands");
        let all = (width >= WIDE || !says).then_some(all);
        let hints = self.hints(w).into_iter().take(keys).chain(all);
        let running = matches!(w.frame.status, Status::Running) && w.frame.rate > 0. && !past;
        let mode = match w.on_hart().privilege() {
            0 => "User mode",
            1 => "Supervisor mode",
            _ => "Machine mode",
        };
        let mode = match w.has_harts() {
            true => format!("Hart {}, {}", w.hart(), mode.to_lowercase()),
            false => mode.to_owned(),
        };
        bar.child(
            left.flex_1()
                .min_w_0()
                .truncate()
                .debug_selector(|| "status-words".into()),
        )
        .children(hints.map(hint))
        .child(div().w(px(1.)).h(px(12.)).flex_shrink_0().bg(rgb(LINE)))
        // The toolbar of a narrow window has no room for it.
        .when(room(window) < WIDE, |s| {
            let steps = count(w.state().position());
            s.child(text(format!("step {steps}"), MUTED).flex_shrink_0())
        })
        .when(running, |s| {
            s.child(text(rate(w.frame.rate), MUTED).flex_shrink_0())
        })
        .child(self.menu_button(Menu::Speed, speed_name(w.frame.speed), window, cx))
        .child(text(mode, MUTED).flex_shrink_0())
    }

    pub(super) fn help_overlay(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Each group with the number of lines it takes, its title and the
        // room below it included.
        let mut groups: Vec<(&str, usize, Div)> = vec![];
        for entry in actions::ENTRIES {
            if groups.last().is_none_or(|(name, ..)| *name != entry.group) {
                let title = div()
                    .pb_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(entry.group);
                let group = column().flex_shrink_0().gap(px(3.)).child(title);
                groups.push((entry.group, 2, group));
            }
            let Some((name, lines, group)) = groups.pop() else {
                continue;
            };
            let mut keys = row().w(px(130.)).flex_shrink_0().gap_1();
            for key in entry.keys.iter().take(2) {
                keys = keys.child(key_hint(actions::pretty(key)));
            }
            // In the narrow window of a panel, what a key does takes lines.
            let line = row().child(keys).child(text(entry.title, MUTED).min_w_0());
            groups.push((name, lines + 1, group.child(line)));
        }
        // As many columns as there is room for, about equally long: a group
        // stands in the column that most of it falls into.
        let columns = match f32::from(frame::content_size(window).width) {
            1320.0.. => 3,
            900.0.. => 2,
            _ => 1,
        };
        let all: usize = groups.iter().map(|(_, lines, _)| lines).sum();
        let mut sides: Vec<Vec<Div>> = (0..columns).map(|_| vec![]).collect();
        let (mut at, mut before) = (0, 0);
        for (_, lines, group) in groups {
            while at + 1 < columns && (2 * before + lines) * columns > 2 * all * (at + 1) {
                at += 1;
            }
            sides[at].push(group);
            before += lines;
        }
        let sides = sides
            .into_iter()
            .map(|side| column().min_w_0().gap_4().children(side));
        let (top, bottom) = frame::rounded_corners(window);
        div()
            .id("help-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .bg(scrim())
            // The veil ends where a round window does.
            .when(top, |s| s.rounded_t(frame::RADIUS))
            .when(bottom, |s| s.rounded_b(frame::RADIUS))
            .on_click(cx.listener(|this, _, _, cx| {
                this.help = false;
                cx.notify();
            }))
            .child(
                column()
                    .relative()
                    .max_w_full()
                    .max_h_full()
                    .rounded_lg()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .shadow_lg()
                    .child(
                        div()
                            .id("help")
                            .debug_selector(|| "help".into())
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.keys_scroll)
                            .p_5()
                            .child(row().items_start().gap_8().children(sides)),
                    )
                    // A window lower than the list shows that there is more.
                    .child(scrollbar(
                        "keys",
                        self.keys_scroll.clone(),
                        self.grip.clone(),
                    )),
            )
    }
}
