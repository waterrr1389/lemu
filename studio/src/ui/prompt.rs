//! A value being typed: asked for in the middle of the window, wherever the
//! thing it is for is shown, and whether or not that is in sight.

use super::{widgets::*, *};

impl Studio {
    /// What is being asked for, and what Enter will do with it.
    fn prompt_words(&self, field: &Field) -> (String, Vec<&'static str>) {
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return (String::new(), vec![]);
        };
        match field.purpose {
            Purpose::Change(location) => {
                let mut help = vec![if w.value_to_come(location).is_some() {
                    "Enter runs a branch in which it becomes this, Shift Enter leaves it paused."
                } else if w.is_past() {
                    "Enter runs a branch from here with this value, Shift Enter leaves it paused."
                } else {
                    "Enter changes the machine now."
                }];
                if w.is_float(location) {
                    help.push("1.5 is a double, 1.5f a single.");
                }
                (format!("Change {}", w.name(location)), help)
            }
            Purpose::Interrupt => (
                "Send an interrupt".into(),
                vec!["Its cause: 3 software, 7 timer, 11 external."],
            ),
            Purpose::Step => {
                let (from, to) = (w.run().recording.start(), w.end());
                let range = format!("Go to a step from {} to {}", count(from), count(to));
                (
                    range,
                    vec!["Enter shows the machine as it was after so many steps."],
                )
            }
            Purpose::Confirm => {
                let title = match &self.pending {
                    Some(Pending::Open(files)) => format!("Open {}?", files.title().0),
                    Some(Pending::Source(source, Some(board))) => {
                        format!("Start {} on {}?", source.name, board.name)
                    }
                    Some(Pending::Source(source, None)) => format!("Open {}?", source.name),
                    Some(Pending::Quit) => "Quit LeMU Studio?".into(),
                    Some(Pending::Close) | None => "Close this program?".into(),
                };
                let lost = match w.frame.runs.len() {
                    1 => "What was typed or changed in this run is forgotten.".to_string(),
                    runs => format!(
                        "The {runs} runs and what was typed or changed in them are forgotten."
                    ),
                };
                (
                    format!("{title} {lost}"),
                    vec!["Enter goes on, Esc leaves everything as it is."],
                )
            }
            Purpose::Rename => (
                format!("Rename {}", w.run().name),
                vec!["Enter keeps the name."],
            ),
        }
    }

    pub(super) fn prompt_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let field = self.field.as_ref()?;
        let (title, help) = self.prompt_words(field);
        let below = match &field.problem {
            Some(problem) => column().child(text(problem.clone(), CHANGED)),
            None => column().children(help.into_iter().map(|line| text(line, FAINT))),
        };
        Some(
            div()
                .id("prompt-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(48.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.field = None;
                    this.pending = None;
                    cx.notify();
                }))
                .child(
                    column()
                        .id("prompt")
                        .debug_selector(|| "prompt".into())
                        .w(px(460.))
                        // The window of a panel may be narrower.
                        .max_w_full()
                        .p_2()
                        .gap(px(6.))
                        .rounded_lg()
                        .bg(rgb(PANEL))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .shadow_lg()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            text(title, MUTED)
                                .px_1()
                                .font_weight(FontWeight::MEDIUM)
                                // A question is read whole, a title can be cut.
                                .map(|s| match field.purpose {
                                    Purpose::Confirm => s.text_color(rgb(TEXT)),
                                    _ => s.truncate(),
                                }),
                        )
                        .children(
                            (field.purpose != Purpose::Confirm)
                                .then(|| widgets::field(&field.input, "new value", true)),
                        )
                        .child(below.px_1().text_size(px(11.5)))
                        // A question can be answered without the keyboard.
                        .children((field.purpose == Purpose::Confirm).then(|| {
                            let answer = |name: &'static str, words: &'static str, yes: bool| {
                                widgets::button(name, words)
                                    .debug_selector(move || name.into())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.answer(yes, cx);
                                    }))
                            };
                            // The button says what it does.
                            let go_on = match &self.pending {
                                Some(Pending::Quit) => "Quit",
                                Some(Pending::Open(_) | Pending::Source(_, None)) => "Open",
                                Some(Pending::Source(_, Some(_))) => "Start",
                                Some(Pending::Close) | None => "Close",
                            };
                            row()
                                .px_1()
                                .gap_2()
                                .justify_end()
                                .child(answer("confirm-no", "Cancel", false))
                                .child(answer("confirm-yes", go_on, true))
                        })),
                ),
        )
    }
}
