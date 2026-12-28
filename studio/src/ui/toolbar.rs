//! Driving the machine, and saying what it is doing.

use super::{widgets::*, *};
use lemu_studio::engine::session::Cause;

pub const HEIGHT: f32 = 42.;
pub const STATUS_HEIGHT: f32 = 27.;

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
    fn activity(&self, w: &View) -> (Tone, String) {
        match &w.frame.status {
            Status::Running => (OK, "Running".into()),
            Status::Paused(Cause::Start) => (MUTED, "Ready to start".into()),
            Status::Paused(Cause::Asked) => (MUTED, "Paused".into()),
            Status::Paused(Cause::Breakpoint) => (CHANGED, "At a breakpoint".into()),
            Status::Paused(Cause::Watched(access)) => (
                CHANGED,
                format!("{} = {}", w.label(access.addr), w.readable(access.value)),
            ),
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

    pub(super) fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_frame = frame::is_ours(window);
        // Room for the buttons macOS draws over the toolbar.
        let native_buttons = cfg!(target_os = "macos") && !window.is_fullscreen();
        let left = row()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(self.tool(Action::Open, "open", cx))
            .map(|s| match (&self.opening, &self.workspace) {
                (Some(opening), _) => s.child(text(opening.clone(), ACCENT).truncate()),
                (None, None) => {
                    s.child(div().font_weight(FontWeight::SEMIBOLD).child("LeMU Studio"))
                }
                (None, Some(w)) => s
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(w.source.name.clone()),
                    )
                    // A narrow window has no room for what the menu of all
                    // commands reaches as well.
                    .when(window.viewport_size().width > px(960.), |s| {
                        s.child(self.menu_button(
                            Action::ChooseMachine,
                            format!("{} {}", w.isa.name, w.board.name),
                            cx,
                        ))
                    }),
            });
        let right = row()
            .flex_1()
            .justify_end()
            .gap_1()
            .children(
                self.workspace
                    .as_ref()
                    .map(|w| self.menu_button(Action::ChooseSpeed, speed_name(w.frame.speed), cx)),
            )
            .child(self.tool(Action::Palette, "search", cx))
            .child(self.tool(Action::Help, "help", cx))
            .when(client_frame, |s| {
                s.child(tool("minimize", "minimize", true).on_click(|_, w, _| w.minimize_window()))
                    .child(tool("maximize", "maximize", true).on_click(|_, w, _| w.zoom_window()))
                    // Panels in windows of their own do not outlive this one.
                    .child(tool("close", "close", true).on_click(|_, _, cx| cx.quit()))
            });
        row()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .px_3()
            .gap_1()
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
            .children(
                self.workspace
                    .as_ref()
                    .map(|w| self.controls(&w.view(), cx)),
            )
            .child(right)
    }

    fn controls(&self, w: &View, cx: &mut Context<Self>) -> Div {
        let running = w.wants_to_run();
        let (tone, activity) = self.activity(w);
        let past = w.is_past();
        let steps = count(w.state().position());
        row()
            .flex_shrink_0()
            .gap_1()
            .child(self.tool(Action::Reset, "reset", cx))
            .child(self.tool(Action::RunBack, "run-back", cx))
            .child(self.tool(Action::StepBack, "back", cx))
            .child(
                self.tool(
                    Action::Run,
                    if running && !past { "pause" } else { "run" },
                    cx,
                )
                .w(px(34.))
                .when(self.can(Action::Run), |s| s.bg(rgb(RAISED))),
            )
            .child(self.tool(Action::Step, "step", cx))
            .child(self.tool(Action::StepOver, "over", cx))
            .child(self.tool(Action::StepOut, "out", cx))
            .child(if past {
                // Whoever sees this drives nothing: the present is elsewhere.
                row()
                    .ml_2()
                    .h(px(26.))
                    .pl_3()
                    .pr(px(3.))
                    .gap_3()
                    .rounded_md()
                    .bg(rgb(CHANGED_BG))
                    .child(text(format!("Looking at step {steps}"), CHANGED).whitespace_nowrap())
                    .child(
                        self.button(Action::BackToNow, "Back to now", cx)
                            .h(px(20.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    )
            } else {
                row()
                    .ml_2()
                    .gap_2()
                    .child(div().size(px(7.)).rounded_full().bg(rgb(tone)))
                    .child(
                        text(activity, if tone == MUTED { TEXT } else { tone })
                            .min_w(px(112.))
                            .max_w(px(190.))
                            .truncate(),
                    )
                    .child(
                        text(format!("step {steps}"), FAINT)
                            .min_w(px(110.))
                            .whitespace_nowrap(),
                    )
            })
    }

    /// Stands where the keyboard would go to the machine: what is shown is the
    /// past, and that cannot be typed to.
    pub(super) fn past_choices(&self, place: Typing, cx: &mut Context<Self>) -> Div {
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
        row()
            .gap_2()
            .child(match tried {
                true => text("The past cannot be typed to.", CHANGED),
                false => text("To type here:", FAINT),
            })
            .child(choice(Action::BackToNow, "Back to now", cx))
            .child(choice(Action::Branch, "Branch here", cx))
    }

    fn menu_button(
        &self,
        action: Action,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let entry = actions::entry(action);
        row()
            .id(entry.title)
            .h(px(24.))
            .px_2()
            .gap_1()
            .flex_shrink_0()
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(MUTED))
            .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(tip(entry.title, actions::shortcut(action)))
            .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
            .child(label.into())
    }

    pub(super) fn menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (menu, w) = (self.menu?, self.workspace.as_ref()?);
        // The window of a panel is narrower than the menus are in the main one.
        let room = f32::from(frame::content_size(window).width);
        let mut list = column()
            .id("menu")
            .absolute()
            .top(px(HEIGHT - 4.))
            .p_1()
            .rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .occlude();
        match menu {
            Menu::Speed => {
                list = list.right(px(90_f32.min(room - 230.).max(0.))).w(px(230.));
                for (i, (name, speed)) in SPEEDS.into_iter().enumerate() {
                    let on = w.frame.speed == speed;
                    list = list.child(menu_row(("speed", i), on).child(name).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.set_speed(speed, cx);
                        }),
                    ));
                }
                // The clock has already gone on to the end of the sleep.
                let early = "Real time: a key may end a program's sleep early, \
                             so that it answers at once.";
                list = list.child(text(early, FAINT).px_2().py_1().text_size(px(11.5)));
            }
            Menu::Machine => {
                let width = 420_f32.min(room);
                list = list.left(px(60_f32.min(room - width))).w(px(width));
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
                list = list.child(
                    text("Another machine starts the program again.", FAINT)
                        .px_2()
                        .py_1()
                        .text_size(px(11.5)),
                );
            }
        }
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
                .child(list),
        )
    }

    pub(super) fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let bar = row()
            .h(px(STATUS_HEIGHT))
            .flex_shrink_0()
            .px_3()
            .gap_4()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_size(px(11.5));
        let message = self.message.clone();
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return bar.children(message.map(|m| text(m, CHANGED)));
        };
        if let Some(at) = w.searching() {
            return bar
                .child(text(format!("Searching, at step {}", count(at)), CHANGED))
                .child(key_hint(actions::shortcut(Action::BackToNow)))
                .child(text("gives up", FAINT));
        }
        let left = match (message, &w.frame.refusal, &w.frame.status) {
            (Some(message), ..) => text(message, CHANGED),
            (None, Some(refusal), _) => text(refusal.clone(), CHANGED),
            (None, None, Status::Fault { reason, missing }) if !w.is_past() => {
                let other = missing.and_then(|addr| board_with(addr, w.board));
                row()
                    .gap_2()
                    .child(text(reason.clone(), ERROR))
                    .children(other.map(|board| {
                        link(
                            "other-machine",
                            format!("{} has it. Start there", board.name),
                        )
                        .px_1()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(w) = &this.workspace {
                                this.open_source(w.source.clone(), Some(board), cx);
                            }
                        }))
                    }))
            }
            (None, None, Status::Running) if w.frame.rate > 0. && !w.is_past() => {
                text(rate(w.frame.rate), MUTED)
            }
            _ if w.is_past() => {
                let (_, activity) = self.activity(w);
                let now = count(w.frame.state.position());
                text(format!("The present, at step {now}: {activity}"), FAINT)
            }
            _ => div(),
        };
        let hint = |action: Action, label: &'static str| {
            row()
                .gap_1()
                .flex_shrink_0()
                .child(key_hint(actions::shortcut(action)))
                .child(text(label, FAINT))
        };
        bar.child(left.flex_1().min_w_0().truncate())
            .child(hint(Action::Run, "run or pause"))
            .child(hint(Action::Step, "step"))
            .child(hint(Action::StepBack, "step back"))
            .child(hint(Action::Palette, "all commands"))
    }

    pub(super) fn help_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut groups: Vec<(&str, Div)> = vec![];
        for entry in actions::ENTRIES {
            if groups.last().is_none_or(|(name, _)| *name != entry.group) {
                let title = div()
                    .pb_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(entry.group);
                groups.push((
                    entry.group,
                    column().flex_shrink_0().gap(px(3.)).child(title),
                ));
            }
            let Some((name, group)) = groups.pop() else {
                continue;
            };
            let mut keys = row().w(px(130.)).flex_shrink_0().gap_1();
            for key in entry.keys.iter().take(2) {
                keys = keys.child(key_hint(actions::pretty(key)));
            }
            let line = row().child(keys).child(text(entry.title, MUTED));
            groups.push((name, group.child(line)));
        }
        let half = groups.len().div_ceil(2);
        let mut sides = row().items_start().gap_8();
        let mut rest = groups.into_iter().map(|(_, group)| group);
        for _ in 0..2 {
            sides = sides.child(column().gap_4().children(rest.by_ref().take(half)));
        }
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
            .on_click(cx.listener(|this, _, _, cx| {
                this.help = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("help")
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .shadow_lg()
                    .child(sides),
            )
    }
}
