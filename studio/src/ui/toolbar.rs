use super::{widgets::*, *};
use rvbranch_studio::engine::Outcome;

/// Shown in key hints; the same physical role on both platforms.
pub const COMMAND: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

impl Studio {
    pub(super) fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let len = self.trace().len();
        let (pos, active) = (self.pos, self.active);
        let function = if len == 0 {
            String::new()
        } else {
            let pc = if pos > 0 {
                self.trace().step(pos - 1).pc
            } else {
                self.state().pc()
            };
            self.program.symbols.label(pc).unwrap_or_else(|| {
                self.trace()
                    .function_name(self.trace().frame_at(pos.saturating_sub(1)).1.func)
            })
        };
        let client_frame = frame::is_ours(window);
        // Room for the buttons macOS draws over the toolbar.
        let native_buttons = cfg!(target_os = "macos") && !window.is_fullscreen();
        row()
            .h(px(42.))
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
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        tool("open", "open", true)
                            .tooltip(tip("Open a program", format!("{COMMAND}O")))
                            .on_click(cx.listener(|this, _, _, cx| this.choose_file(cx))),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.program.name.clone()),
                    )
                    .child(text(self.program.target.name, FAINT).flex_shrink_0())
                    .children(
                        self.busy
                            .clone()
                            .or_else(|| (self.forking > 0).then(|| "Running the fork".into()))
                            .map(|busy| text(busy, ACCENT).truncate()),
                    ),
            )
            .child(
                tool("start", "start", pos > 0)
                    .tooltip(tip("Start", "Home"))
                    .on_click(cx.listener(move |this, _, _, cx| this.jump(active, 0, None, cx))),
            )
            .child(
                tool("back", "back", pos > 0)
                    .tooltip(tip("One instruction back", "←"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step_to(this.pos.saturating_sub(1), cx);
                    })),
            )
            .child(
                row()
                    .id("position")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .h(px(26.))
                    .px_3()
                    .gap_2()
                    .rounded_md()
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(LINE))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(RAISED)))
                    .tooltip(tip("Go to a step, symbol or address", "G"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_palette(cx)))
                    .child(
                        div()
                            .min_w(px(58.))
                            .text_right()
                            .font_weight(FontWeight::MEDIUM)
                            .child(count(pos)),
                    )
                    .child(text(format!("of {}", count(len)), FAINT))
                    .child(mono(function, MUTED).w(px(150.)).truncate()),
            )
            .child(
                tool("forward", "forward", pos < len)
                    .tooltip(tip("One instruction forward", "→"))
                    .on_click(cx.listener(|this, _, _, cx| this.step_to(this.pos + 1, cx))),
            )
            .child(
                tool("end", "end", pos < len)
                    .tooltip(tip("End", "End"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.jump(active, this.trace().len(), None, cx);
                    })),
            )
            .child(
                row()
                    .flex_1()
                    .justify_end()
                    .gap_1()
                    .child(
                        tool("return", "undo", !self.back.is_empty())
                            .tooltip(tip("Back to where you were", "Backspace"))
                            .on_click(cx.listener(|this, _, _, cx| this.return_to(true, cx))),
                    )
                    .child(
                        tool("fit", "fit", true)
                            .tooltip(tip("Show the whole run", "F"))
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_out_fully(cx))),
                    )
                    .child(
                        tool("search", "search", true)
                            .tooltip(tip("Go to a step, symbol or address", "G"))
                            .on_click(cx.listener(|this, _, _, cx| this.open_palette(cx))),
                    )
                    .child(
                        tool("help", "help", true)
                            .tooltip(tip("Keyboard and mouse", "?"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.help = true;
                                cx.notify();
                            })),
                    )
                    .when(client_frame, |s| {
                        s.child(
                            tool("minimize", "minimize", true)
                                .on_click(|_, w, _| w.minimize_window()),
                        )
                        .child(
                            tool("maximize", "maximize", true).on_click(|_, w, _| w.zoom_window()),
                        )
                        .child(tool("close", "close", true).on_click(|_, w, _| w.remove_window()))
                    }),
            )
    }

    pub(super) fn status_bar(&self) -> Div {
        let run = &self.runs[self.active];
        let (color, end) = outcome_text(run.trace.outcome());
        // The field being edited shows its own message.
        let message = self.message.as_ref().filter(|_| self.editing.is_none());
        let left = if let Some(message) = message {
            text(message.clone(), CHANGED)
        } else if self.pos == run.trace.len() {
            text(format!("{}: {end}", run.name), color)
        } else {
            text(
                format!(
                    "{}  ·  {} to its end",
                    run.name,
                    steps(run.trace.len() - self.pos)
                ),
                MUTED,
            )
        };
        let hint = |key: &'static str, label: &'static str| {
            row().gap_1().child(key_hint(key)).child(text(label, FAINT))
        };
        row()
            .h(px(27.))
            .flex_shrink_0()
            .px_3()
            .gap_4()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_size(px(11.5))
            .child(left.flex_1().min_w_0().truncate())
            .child(hint("← →", "step"))
            .child(hint("Shift ← →", "step over"))
            .child(hint("Enter", "last write"))
            .child(hint("E", "change and fork"))
            .child(hint("?", "all keys"))
    }

    pub(super) fn help_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let groups: [(&str, &[(&str, &str)]); 4] = [
            (
                "Move in time",
                &[
                    ("← →", "One instruction"),
                    ("Shift ← →", "Step over calls"),
                    ("Shift ↑ ↓", "To the caller, before or after this call"),
                    ("Home End", "First and last step"),
                    ("G", "Go to a step, symbol or address"),
                    ("Backspace", "Back to where you were"),
                ],
            ),
            (
                "Find the cause",
                &[
                    ("Click", "Select a register or memory word"),
                    ("Enter", "Its last write before this point"),
                    ("[  ]", "Previous and next write"),
                    ("Esc", "Clear the selection"),
                ],
            ),
            (
                "Runs",
                &[
                    ("E", "Change the selected value and fork"),
                    ("↑ ↓", "Switch run at the same step"),
                    ("D", "Where the two paths split"),
                ],
            ),
            (
                "Timeline",
                &[
                    ("Drag", "Move the playhead"),
                    ("Scroll", "Zoom at the pointer"),
                    ("Shift scroll", "Move sideways, or middle-drag"),
                    ("Double-click", "Zoom to a call"),
                    ("Z  F", "Zoom to this function, or to everything"),
                    ("+  −", "Zoom at the playhead"),
                ],
            ),
        ];
        let mut sheet = column()
            .id("help")
            .max_h_full()
            .overflow_y_scroll()
            .w(px(430.))
            .p_5()
            .gap_4()
            .rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(0x33363e))
            .shadow_lg();
        for (title, keys) in groups {
            let mut group = column()
                .gap(px(3.))
                .child(div().pb_1().font_weight(FontWeight::SEMIBOLD).child(title));
            for (key, action) in keys {
                group = group.child(
                    row()
                        .child(div().w(px(120.)).child(row().child(key_hint(*key))))
                        .child(text(*action, MUTED)),
                );
            }
            sheet = sheet.child(group);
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
            .bg(shade(0, 0x90))
            .on_click(cx.listener(|this, _, _, cx| {
                this.help = false;
                cx.notify();
            }))
            .child(sheet)
    }
}

pub fn outcome_text(outcome: &Outcome) -> (u32, String) {
    match outcome {
        Outcome::Exited(0) => (OK, "exit 0".into()),
        Outcome::Exited(code) => (ERROR, format!("exit {}", *code as i32)),
        Outcome::Limit => (CHANGED, "step limit reached".into()),
        Outcome::Fault { message, .. } => (ERROR, format!("fault: {message}")),
    }
}
