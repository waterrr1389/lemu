//! Registers, control registers, and below them memory.

use super::{widgets::*, workspace::StateTab, *};
use lemu::riscv::float;

impl Studio {
    pub(super) fn state_column(&self, registers: f32, cx: &mut Context<Self>) -> Div {
        let mut side = column().size_full();
        if registers > 0. {
            let memory = self.layout.shows(Panel::Memory);
            side = side.child(
                column()
                    .map(|s| {
                        if memory {
                            s.h(px(registers))
                        } else {
                            s.flex_1()
                        }
                    })
                    .flex_shrink_0()
                    .child(self.state_tabs(cx))
                    .child(self.state_content(cx)),
            );
        }
        if self.layout.shows(Panel::Memory) {
            side = side.child(
                column()
                    .relative()
                    .flex_1()
                    .child(self.memory_panel(cx))
                    .when(registers > 0., |s| {
                        s.child(self.split_handle(Split::Registers, cx))
                    }),
            );
        }
        side
    }

    fn state_tabs(&self, cx: &mut Context<Self>) -> Div {
        let mut bar = row().h(px(30.)).flex_shrink_0().px_3().gap_3();
        let now = self.workspace.as_ref().map(|w| w.tab);
        let isa = self.workspace.as_ref().map(|w| &w.isa);
        let has_float = isa.is_some_and(|isa| usize::from(isa.first_float) < isa.registers.len());
        for (label, tab) in [
            ("Registers", StateTab::Registers),
            ("Float", StateTab::Float),
            ("Control", StateTab::Control),
        ] {
            if tab == StateTab::Float && !has_float {
                continue;
            }
            bar = bar.child(choice(label, label, now == Some(tab)).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(w) = &mut this.workspace {
                        w.tab = tab;
                    }
                    cx.notify();
                },
            )));
        }
        bar
    }

    fn state_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div().id("state").flex_1().min_h_0().overflow_y_scroll();
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return content;
        };
        let (cells, name) = match w.tab {
            StateTab::Float => {
                let names = w.isa.registers.iter().zip(0..);
                let cells = names.filter(|(_, i)| w.isa.is_float(*i));
                let cells = cells.map(|(name, i)| (name.to_string(), Location::Register(i)));
                (cells.collect(), 44.)
            }
            StateTab::Registers => {
                let names = w.isa.registers.iter().zip(0..);
                let names = names.filter(|(_, i)| !w.isa.is_float(*i));
                let cells: Vec<_> = names
                    .map(|(name, i)| (name.to_string(), Location::Register(i)))
                    .chain([("pc".to_string(), PC)])
                    .collect();
                (cells, 44.)
            }
            StateTab::Control => {
                // Hundreds of counters that count nothing would hide the rest.
                let controls = w.state().controls().into_iter();
                let value = |number| w.state().control(number).unwrap_or(0);
                let numbered = |name: &str| name.contains(|c: char| c.is_ascii_digit());
                let telling = controls.filter(|(n, name)| value(*n) != 0 || !numbered(name));
                let cells = telling.map(|(number, name)| (name, Location::Control(number)));
                (cells.collect(), 96.)
            }
        };
        let half = cells.len().div_ceil(2);
        let mut columns = row().items_start().px(px(6.)).gap(px(6.));
        for side in cells.chunks(half.max(1)) {
            let mut list = column().flex_1().min_w_0();
            for (label, location) in side {
                list = list.child(self.register(w, label, *location, name, cx));
            }
            columns = columns.child(list);
        }
        content.child(columns)
    }

    fn register(
        &self,
        w: &View,
        label: &str,
        location: Location,
        name: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_pc = location == PC;
        let value = if is_pc {
            w.state().pc()
        } else {
            w.value(location).unwrap_or(0)
        };
        let changed = !is_pc && w.has_changed(location);
        let selected = w.selection == Some(location);
        let color = match (changed, value) {
            (true, _) => CHANGED,
            (_, 0) if selected => FAINT,
            (_, 0) => GHOST,
            _ => TEXT,
        };
        // Not told by its colour alone.
        let weight = match changed {
            true => FontWeight::MEDIUM,
            false => FontWeight::NORMAL,
        };
        row()
            .id(SharedString::from(format!("register-{label}")))
            .h(px(19.))
            .px(px(6.))
            .rounded_sm()
            .font_family(MONO)
            .text_size(px(12.))
            .when(selected, |s| s.bg(rgb(ACCENT_BG)))
            .when(!is_pc, |s| {
                s.cursor_pointer()
                    .when(!selected, |s| s.hover(|s| s.bg(rgb(HOVER))))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.select(location, cx);
                        if event.click_count() == 2 {
                            this.act(Action::Change, cx);
                        }
                    }))
            })
            .child(
                text(label.to_owned(), MUTED)
                    .w(px(name))
                    .flex_shrink_0()
                    .truncate(),
            )
            .child(
                match w.is_float(location) {
                    // The number says more than its bits, which selecting it shows.
                    true => text(float::text(value), color).min_w_0().truncate(),
                    false => text(w.hex(value), color).flex_shrink_0(),
                }
                .font_weight(weight),
            )
            .child(
                text(
                    match is_pc {
                        true => w.scope.label(value).unwrap_or_default(),
                        false if w.is_float(location) => String::new(),
                        false => w.annotation(value),
                    },
                    FAINT,
                )
                .flex_1()
                .min_w_0()
                .pl_2()
                .text_right()
                .truncate(),
            )
    }
}

/// Stands for the program counter, which is shown among the registers but
/// changed by continuing elsewhere.
pub const PC: Location = Location::Register(u8::MAX);
