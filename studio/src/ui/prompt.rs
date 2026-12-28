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
                                .truncate(),
                        )
                        .child(widgets::field(&field.input, "new value", true))
                        .child(below.px_1().text_size(px(11.5))),
                ),
        )
    }
}
