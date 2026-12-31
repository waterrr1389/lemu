//! Memory as words of bytes, with the names of what is there.

use super::{widgets::*, *};

pub const ROW: f32 = 19.;

impl<C: Shown> Studio<C> {
    pub(super) fn memory_panel(&self, cx: &mut Context<Self>) -> Div {
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return column();
        };
        let bounds = w.memory_bounds.clone();
        let studio = cx.weak_entity();
        column().flex_1().pt_1().overflow_hidden().child(
            column()
                .id("memory")
                .relative()
                .flex_1()
                .overflow_hidden()
                .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                    let dy = f32::from(e.delta.pixel_delta(px(ROW * 3.)).y);
                    let rows = (dy / ROW).round() as i64;
                    if let Some(w) = &mut this.workspace {
                        w.scroll_memory(w.memory_top.saturating_add_signed(-rows * 16));
                    }
                    cx.notify();
                }))
                .child(
                    canvas(
                        move |b, _, cx| {
                            // Another height has room for other rows.
                            if bounds.replace(b).size.height != b.size.height {
                                cx.defer(move |cx| {
                                    studio.update(cx, |_, cx| cx.notify()).ok();
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .children(self.memory_lines(w, cx)),
        )
    }

    /// The object that the first row is a part of.
    pub(super) fn memory_hint(&self) -> Vec<Div> {
        let w = self.workspace.as_ref().map(Workspace::view);
        let place = w
            .as_ref()
            .and_then(|w| w.scope.object_at(w.seen_at(w.memory_top)));
        place
            .map(|s| mono(s.name.clone(), FAINT))
            .into_iter()
            .collect()
    }

    fn memory_lines(&self, w: &View<C>, cx: &mut Context<Self>) -> Vec<Div> {
        // The first frame has no measured height yet; extra rows are clipped.
        let rows = match w.memory_rows() {
            1 => 24,
            n => n as u64 + 1,
        };
        let lines = (0..rows).map_while(|i| w.memory_top.checked_add(i * 16));
        lines
            .take_while(|&addr| w.state().read(addr, &mut [0]))
            .enumerate()
            .map(|(i, addr)| self.memory_line(w, addr, i == 0, cx))
            .collect()
    }

    fn memory_line(&self, w: &View<C>, addr: u64, first: bool, cx: &mut Context<Self>) -> Div {
        let mut data = [0; 16];
        w.state().read(addr, &mut data);
        let selected = match w.selection {
            Some(Location::Memory { addr, size }) => addr..addr + u64::from(size),
            _ => 0..0,
        };
        let watches = &w.frame.stops.places.watches;
        let mut line = row()
            .h(px(ROW))
            .flex_shrink_0()
            .px_3()
            .font_family(MONO)
            .text_size(px(12.))
            .child(text(w.address(addr), FAINT).mr_3().flex_shrink_0());
        for at in (addr..addr + 16).step_by(4) {
            let location = Location::Memory { addr: at, size: 4 };
            let changed = w.has_changed(location);
            let is_watched = watches
                .iter()
                .any(|watch| watch.addr < at + 4 && at < watch.addr + watch.size);
            let mut cells = row()
                .id(("word", at))
                .flex_shrink_0()
                .px(px(3.))
                .mr(px(3.))
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(HOVER)))
                .when(is_watched, |s| s.border_b_1().border_color(rgb(ERROR)))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.select(location, cx);
                    if event.click_count() == 2 {
                        this.act(Action::Change, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.value_menu(location, event.position, cx);
                    }),
                );
            for byte in at..at + 4 {
                let value = data[(byte - addr) as usize];
                let is_selected = selected.contains(&byte);
                let color = match (changed, value) {
                    (true, _) => CHANGED,
                    (_, 0) if is_selected => FAINT,
                    (_, 0) => GHOST,
                    _ => TEXT,
                };
                cells = cells.child(
                    text(format!("{value:02x}"), color)
                        .px(px(1.))
                        // Not told by its colour alone.
                        .when(changed, |s| s.font_weight(FontWeight::MEDIUM))
                        .when(is_selected, |s| s.bg(rgb(ACCENT_BG))),
                );
            }
            line = line.child(cells);
        }
        let printable = |b: &u8| {
            if (0x20..0x7f).contains(b) {
                char::from(*b)
            } else {
                '·'
            }
        };
        let symbols = &w.symbols;
        // Objects begin at other places than lines do.
        let words = (addr..addr + 16).step_by(4).map(|at| w.seen_at(at));
        let seen = words
            .into_iter()
            .find(|seen| !(addr..addr + 16).contains(seen));
        let addr = seen.map_or(addr, |seen| seen & !15);
        let mut names: Vec<_> = symbols
            .objects()
            .filter(|s| (addr..addr + 16).contains(&s.addr))
            .map(|s| s.name.clone())
            .collect();
        // A long object names its first visible row too.
        if first && names.is_empty() && w.scope.object_at(addr).is_some() {
            names.extend(w.scope.label(addr));
        }
        let note = if names.is_empty() {
            // Dots alone would say nothing.
            let text = data.iter().map(printable).collect::<String>();
            let text = if text.trim_matches('·').is_empty() {
                String::new()
            } else {
                text
            };
            self::text(text, FAINT).text_size(px(11.))
        } else {
            text(names.join(" "), MUTED).text_size(px(11.))
        };
        line.child(
            note.flex_1()
                .min_w_0()
                .pl_1()
                .overflow_hidden()
                .whitespace_nowrap(),
        )
    }
}
