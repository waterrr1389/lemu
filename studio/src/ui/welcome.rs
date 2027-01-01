//! What to do before a program is open.

use super::{widgets::*, *};
use lemu_studio::engine::examples::EXAMPLES;

/// Scrolls as little as it takes to see all of what this is laid over, once
/// each time that is wanted.
fn in_sight(handle: ScrollHandle, wanted: Rc<Cell<bool>>) -> impl IntoElement {
    let reveal = move |area: Bounds<Pixels>, window: &mut Window, _: &mut App| {
        if !wanted.take() {
            return;
        }
        let seen = handle.bounds();
        let by = if area.top() < seen.top() {
            seen.top() - area.top()
        } else if area.bottom() > seen.bottom() {
            seen.bottom() - area.bottom()
        } else {
            return;
        };
        handle.set_offset(handle.offset() + point(px(0.), by));
        window.on_next_frame(|window, _| window.refresh());
    };
    canvas(reveal, |_, _, _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

impl<C: Shown> Studio<C> {
    pub(super) fn welcome(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        // One line of what can be opened. The keyboard chooses among them in
        // the order they stand in.
        let line = |at: usize, title: String, about: Div, cx: &mut Context<Self>| {
            row()
                .id(("choice", at))
                .debug_selector(move || format!("choice-{at}"))
                .relative()
                .items_start()
                .py_2()
                .px_3()
                .mx(px(-12.))
                .gap_4()
                .rounded_md()
                .cursor_pointer()
                // What Enter opens is told from what the pointer is over.
                .map(|s| match self.choice == Some(at) {
                    true => s
                        .bg(rgb(ACCENT_BG))
                        .child(in_sight(self.page.clone(), self.reveals_choice.clone())),
                    false => s.hover(|s| s.bg(rgb(HOVER))),
                })
                .on_click(cx.listener(move |this, _, _, cx| this.open_choice(at, cx)))
                .child(
                    div()
                        .w(px(130.))
                        .flex_shrink_0()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(title),
                )
                .child(about.flex_1().min_w_0())
        };
        let heading = |words: &'static str| {
            text(words, FAINT)
                .pt_3()
                .border_t_1()
                .border_color(rgb(LINE))
        };
        let recent = &self.recent;
        let mut before = column().pt_2().pb_1();
        for (at, files) in recent.iter().enumerate() {
            let (names, folder) = files.title();
            let whole = tip(format!("{names} in {folder}"), "");
            // The end of a long path says more than its beginning.
            let folder = text(folder, MUTED)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start();
            let line = line(at, names, folder, cx);
            before = before.child(line.items_center().py_1().tooltip(whole));
        }
        let mut examples = column().pt_2();
        for (i, example) in EXAMPLES.iter().enumerate() {
            let about = text(example.about, MUTED);
            examples = examples.child(line(recent.len() + i, example.title.into(), about, cx));
        }
        let keys = row()
            .pt_3()
            .gap_1()
            .text_size(px(11.5))
            .child(key_hint("↑"))
            .child(key_hint("↓"))
            .child(text("choose", FAINT).pr_2())
            .child(key_hint("Enter"))
            .child(text("open", FAINT));
        column()
            .id("welcome")
            .flex_1()
            .min_h_0()
            .items_center()
            .overflow_y_scroll()
            .track_scroll(&self.page)
            .child(
                column()
                    .w(px(600.))
                    .max_w_full()
                    .flex_shrink_0()
                    // In the middle of a high window, at the top of a low one.
                    .my_auto()
                    .px_6()
                    .py_4()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Start a computer"),
                    )
                    .child(text(
                        "Drop a program for RISC-V or AArch64 on this window: an ELF file, \
                         the kernel image of a Linux for AArch64, or a flat image for RISC-V. \
                         An operating system can bring its disk along, \
                         and a kernel image its RAM disk as well. \
                         A run saved with `lemu run --save` opens as well.",
                        MUTED,
                    ))
                    .child(
                        row()
                            .py_3()
                            .gap_2()
                            .child(self.button(Action::Open, "Open a program…", cx))
                            .child(key_hint(actions::shortcut(Action::Open))),
                    )
                    .children(
                        self.failed
                            .clone()
                            .map(|why| text(why, ERROR).debug_selector(|| "failed".into()).pb_3()),
                    )
                    .when(!recent.is_empty(), |s| {
                        s.child(heading("Opened before")).child(before)
                    })
                    .child(heading("Or try one of these"))
                    .child(examples)
                    .child(keys),
            )
    }
}
