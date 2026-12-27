//! What to do before a program is open.

use super::{widgets::*, *};
use rvbranch_studio::engine::examples::EXAMPLES;

impl Studio {
    pub(super) fn welcome(&self, cx: &mut Context<Self>) -> Div {
        let mut list = column().pt_2();
        for (i, example) in EXAMPLES.iter().enumerate() {
            list = list.child(
                row()
                    .id(("example", i))
                    .items_start()
                    .py_2()
                    .px_3()
                    .mx(px(-12.))
                    .gap_4()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(RAISED)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let source = Source {
                            name: example.name.into(),
                            bytes: example.file.into(),
                            disk: example.disk.map(Into::into),
                            answers: (example.answers)(),
                            about: Some(example.about),
                            names: vec![],
                        };
                        this.open_source(source, Board::find(example.board), cx);
                    }))
                    .child(
                        div()
                            .w(px(130.))
                            .flex_shrink_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(example.title),
                    )
                    .child(text(example.about, MUTED).flex_1().min_w_0()),
            );
        }
        column().flex_1().items_center().justify_center().child(
            column()
                .w(px(600.))
                .max_w_full()
                .px_6()
                .gap_1()
                .child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(28.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Start a computer"),
                )
                .child(text(
                    "Drop a RISC-V program on this window: an ELF file or a flat image. \
                     An operating system can bring its disk along.",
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
                .child(
                    text("Or try one of these", FAINT)
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(LINE)),
                )
                .child(list),
        )
    }
}
