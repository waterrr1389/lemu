//! Go to a step, a symbol or an address by typing it.

use super::{widgets::*, *};

const SHOWN: usize = 9;

#[derive(Default)]
pub struct Palette {
    input: TextInput,
    choice: usize,
}

struct Target {
    label: String,
    detail: String,
    go: Go,
}

#[derive(Clone, Copy)]
enum Go {
    Position(usize),
    Memory(u64, u8),
}

impl Studio {
    pub(super) fn open_palette(&mut self, cx: &mut Context<Self>) {
        self.palette = Some(Palette::default());
        self.message = None;
        cx.notify();
    }

    /// Next execution of `addr` after the playhead, else the first one.
    fn next_visit(&self, addr: u64) -> Option<usize> {
        let visits = self.trace().visits(addr);
        let after = visits.partition_point(|&s| s as usize <= self.pos);
        visits
            .get(after)
            .or(visits.first())
            .map(|&s| s as usize + 1)
    }

    fn targets(&self, query: &str) -> Vec<Target> {
        let query = query.trim();
        let mut targets = vec![];
        let digits = query.trim_start_matches('#').replace([',', '_'], "");
        if let Ok(pos) = digits.parse::<usize>() {
            let pos = pos.min(self.trace().len());
            targets.push(Target {
                label: format!("Step {}", count(pos)),
                detail: self.runs[self.active].name.to_string(),
                go: Go::Position(pos),
            });
        }
        let hex = query.strip_prefix("0x").unwrap_or(query);
        if (query.starts_with("0x") || hex.len() >= 6)
            && let Ok(addr) = u64::from_str_radix(hex, 16)
        {
            if let Some(pos) = self.next_visit(addr) {
                targets.push(Target {
                    label: format!("Code at 0x{}", self.hex(addr)),
                    detail: format!("step {}", count(pos)),
                    go: Go::Position(pos),
                });
            }
            if self.program.memory.contains(&addr) {
                targets.push(Target {
                    label: format!("Memory at 0x{}", self.hex(addr & !3)),
                    detail: self.program.symbols.label(addr).unwrap_or_default(),
                    go: Go::Memory(addr & !3, 4),
                });
            }
        }
        let query = query.to_lowercase();
        let mut named = vec![];
        for symbol in self.program.symbols.objects() {
            let name = symbol.name.to_lowercase();
            if let Some(at) = name.find(&query) {
                let size = symbol.size.clamp(1, 4) as u8;
                named.push((
                    at,
                    Target {
                        label: symbol.name.clone(),
                        detail: format!("memory, {} bytes", symbol.size),
                        go: Go::Memory(symbol.addr, if size == 3 { 2 } else { size }),
                    },
                ));
            }
        }
        for item in self.listing.iter().zip(self.listing.iter().skip(1)) {
            let (Row::Function(name), Row::Instruction(addr)) = item else {
                continue;
            };
            if let (Some(at), Some(pos)) =
                (name.to_lowercase().find(&query), self.next_visit(*addr))
            {
                let calls = self.trace().visits(*addr).len();
                named.push((
                    at,
                    Target {
                        label: name.to_string(),
                        detail: match calls {
                            1 => "called once".into(),
                            n => format!("called {} times", count(n)),
                        },
                        go: Go::Position(pos),
                    },
                ));
            }
        }
        named.sort_by_key(|(at, _)| *at);
        targets.extend(named.into_iter().map(|(_, target)| target));
        targets.truncate(SHOWN);
        targets
    }

    pub(super) fn palette_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        let targets = self.targets(palette.input.text());
        match event.keystroke.key.as_str() {
            "escape" => return cx.notify(),
            "enter" => {
                if let Some(target) = targets.get(palette.choice) {
                    return self.go(target.go, cx);
                }
            }
            "down" => palette.choice = (palette.choice + 1).min(targets.len().saturating_sub(1)),
            "up" => palette.choice = palette.choice.saturating_sub(1),
            _ => {
                palette.input.key(event, cx);
                palette.choice = 0;
            }
        }
        self.palette = Some(palette);
        cx.notify();
    }

    fn go(&mut self, go: Go, cx: &mut Context<Self>) {
        self.palette = None;
        match go {
            Go::Position(pos) => self.jump(self.active, pos, None, cx),
            Go::Memory(addr, size) => {
                self.select(Location::Mem { addr, size });
                cx.notify();
            }
        }
    }

    pub(super) fn palette_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let palette = self.palette.as_ref()?;
        let targets = self.targets(palette.input.text());
        let mut list = column().pt_1();
        for (i, target) in targets.iter().enumerate() {
            let go = target.go;
            list = list.child(
                row()
                    .id(("target", i))
                    .h(px(26.))
                    .px_2()
                    .gap_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(i == palette.choice, |s| s.bg(rgb(ACCENT_BG)))
                    .hover(|s| s.bg(rgb(ACCENT_BG)))
                    .on_click(cx.listener(move |this, _, _, cx| this.go(go, cx)))
                    .child(mono(target.label.clone(), TEXT).truncate())
                    .child(div().flex_1())
                    .child(text(target.detail.clone(), FAINT).flex_shrink_0()),
            );
        }
        if targets.is_empty() {
            list = list.child(text("Nothing here matches", FAINT).px_2().py_1());
        }
        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(48.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.palette = None;
                    cx.notify();
                }))
                .child(
                    column()
                        .id("palette")
                        .w(px(420.))
                        .p_2()
                        .rounded_lg()
                        .bg(rgb(PANEL))
                        .border_1()
                        .border_color(rgb(0x363a43))
                        .shadow_lg()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(field(&palette.input, "Step, symbol or 0x address"))
                        .child(list),
                ),
        )
    }
}
