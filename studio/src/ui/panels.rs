//! Code, registers and memory at the playhead.

use super::{toolbar::outcome_text, widgets::*, *};
use rvbranch_studio::engine::Outcome;

pub const CODE_ROW: f32 = 20.;
pub const MEMORY_ROW: f32 = 19.;

impl Studio {
    /// Effect of the instruction that led to the playhead.
    fn changes(&self) -> (Option<u8>, Option<(u64, u8)>) {
        let edited = match self.trace().edit() {
            Some((at, Edit::Reg(r, _))) if at == self.pos => return (Some(r), None),
            Some((at, Edit::Mem { addr, size, .. })) if at == self.pos => Some((addr, size)),
            _ => None,
        };
        if edited.is_some() || self.pos == 0 {
            return (None, edited);
        }
        let step = self.trace().step(self.pos - 1);
        let stored = step
            .mem
            .filter(|m| m.kind == AccessKind::Store)
            .map(|m| (m.addr, m.size));
        (step.reg.map(|(r, _)| r), stored)
    }

    pub(super) fn code_panel(&self, encoded: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.listing.clone();
        let list = uniform_list(
            "code",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| match &rows[i] {
                        Row::Function(name) => row()
                            .h(px(CODE_ROW))
                            .px_3()
                            .child(mono(name.clone(), TEXT).font_weight(FontWeight::MEDIUM))
                            .into_any_element(),
                        Row::Instruction(addr) => {
                            this.code_row(*addr, encoded, cx).into_any_element()
                        }
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.code_scroll)
        .flex_1();
        let frame = (self.trace().len() > 0)
            .then(|| self.trace().frame_at(self.pos.saturating_sub(1)).1.func)
            .map(|f| self.trace().function_name(f));
        column()
            .flex_1()
            .min_w_0()
            .child(header("Code").children(frame.map(|name| mono(name, FAINT).truncate())))
            .child(list)
            .children(self.stop_note())
    }

    /// Why nothing follows the last instruction of a run that did not exit.
    fn stop_note(&self) -> Option<impl IntoElement + use<>> {
        let trace = self.trace();
        if self.pos < trace.len() || matches!(trace.outcome(), Outcome::Exited(_)) {
            return None;
        }
        let (color, message) = outcome_text(trace.outcome());
        let place = match trace.outcome() {
            Outcome::Fault { pc, .. } => {
                format!("The instruction at 0x{} did not run", self.hex(*pc))
            }
            _ => format!("Recording ended after {}", steps(trace.len())),
        };
        Some(
            column()
                .flex_shrink_0()
                .m_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(rgb(RAISED))
                .child(text(message, color).font_weight(FontWeight::MEDIUM))
                .child(text(place, MUTED)),
        )
    }

    fn code_row(&self, addr: u64, encoded: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let trace = self.trace();
        let last = self.pos.checked_sub(1).map(|i| trace.step(i));
        let current = last.is_some_and(|s| s.pc == addr);
        let faulted = self.pos == trace.len()
            && matches!(trace.outcome(), Outcome::Fault { pc, .. } if *pc == addr);
        let next = !faulted && self.pos < trace.len() && self.state().pc() == addr;
        let visits = trace.visits(addr).len();

        let mut bytes = [0; 4];
        self.state().read(addr, &mut bytes[..2]);
        let len = usize::from(self.program.target.instruction_len(&bytes)).min(4);
        self.state().read(addr, &mut bytes[..len]);
        let word = u32::from_le_bytes(bytes);
        let asm = self
            .program
            .target
            .disassemble(word, addr, &self.program.symbols);
        let dim = visits == 0 && !faulted;

        let marker = if faulted {
            text("✕", ERROR)
        } else if current {
            text("▶", CHANGED).text_size(px(8.))
        } else if next {
            text("▷", FAINT).text_size(px(8.))
        } else {
            div()
        };
        row()
            .id(("code", addr))
            .h(px(CODE_ROW))
            .w_full()
            .px_3()
            .font_family(MONO)
            .text_size(px(12.))
            .when(current, |s| s.bg(rgb(CHANGED_BG)))
            .when(faulted, |s| s.bg(rgb(0x321c1c)))
            .when(visits > 0, |s| {
                s.cursor_pointer()
                    .when(!current, |s| s.hover(|s| s.bg(rgb(HOVER))))
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to_code(addr, cx)))
            })
            .border_l_2()
            .border_color(if current {
                rgb(CHANGED)
            } else {
                transparent_black().into()
            })
            .child(marker.w(px(14.)).flex_shrink_0())
            .child(
                text(self.hex(addr), if current { CHANGED } else { FAINT })
                    .flex_shrink_0()
                    .mr_4(),
            )
            .when(encoded, |s| {
                let raw = format!("{word:0w$x}", w = len * 2);
                s.child(text(raw, GHOST).w(px(76.)).flex_shrink_0())
            })
            .child(
                text(asm.mnemonic, if dim { FAINT } else { 0xa9b4f7 })
                    .w(px(58.))
                    .flex_shrink_0(),
            )
            .child(
                text(asm.operands, if dim { FAINT } else { TEXT })
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .children(
                last.filter(|_| current)
                    .and_then(|step| self.effect(&step, cx)),
            )
            .when(visits > 1 && !current, |s| {
                s.child(text(format!("×{}", count(visits)), 0x565b66).pl_2())
            })
    }

    /// What the highlighted instruction did, next to it.
    fn effect(
        &self,
        step: &rvbranch_studio::engine::Step,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let edited = match self.trace().edit() {
            Some((at, Edit::Reg(r, value))) if at == self.pos => Some((Location::Reg(r), value)),
            Some((at, Edit::Mem { addr, size, value })) if at == self.pos => {
                Some((Location::Mem { addr, size }, value))
            }
            _ => None,
        };
        let (location, label) = match (step.mem, step.reg) {
            // What the user changed here matters more than the instruction.
            _ if edited.is_some() => {
                let (location, value) = edited?;
                let name = self.location_name(location);
                (
                    Some(location),
                    format!("you set {name} = {}", self.readable(value)),
                )
            }
            (Some(access), _) if access.kind == AccessKind::Store => (
                Some(Location::Mem {
                    addr: access.addr,
                    size: access.size,
                }),
                timeline::describe_access(&access, &self.program),
            ),
            (Some(access), None) => (None, timeline::describe_access(&access, &self.program)),
            (access, Some((r, value))) => {
                let name = self.program.target.registers[r as usize];
                let from = match access {
                    Some(a) if a.kind == AccessKind::Input => "  from input".to_string(),
                    _ => String::new(),
                };
                (
                    Some(Location::Reg(r)),
                    format!("{name} = {}{from}", self.readable(value)),
                )
            }
            _ => return None,
        };
        let label = div()
            .id("effect")
            .max_w(px(230.))
            .truncate()
            .pl_3()
            .text_color(rgb(CHANGED))
            .child(label);
        Some(match location {
            Some(location) => label
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(TEXT)))
                .tooltip(tip("Inspect this value", ""))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.select(location);
                    cx.notify();
                }))
                .into_any_element(),
            None => label.into_any_element(),
        })
    }

    /// Small values in decimal, addresses by name, the rest in hexadecimal.
    pub(super) fn readable(&self, value: u64) -> String {
        if value < 100_000 {
            value.to_string()
        } else if let Some(name) = self.program.symbols.label(value) {
            name
        } else {
            format!("{value:#x}")
        }
    }

    /// Goes to the latest execution of `addr` up to now, else the first one.
    fn go_to_code(&mut self, addr: u64, cx: &mut Context<Self>) {
        let visits = self.trace().visits(addr);
        let before = visits.partition_point(|&s| (s as usize) < self.pos);
        if let Some(&step) = visits.get(before.saturating_sub(1)) {
            self.jump(self.active, step as usize + 1, None, cx);
        }
    }

    pub(super) fn state_column(&self, cx: &mut Context<Self>) -> Div {
        column()
            .border_l_1()
            .border_color(rgb(LINE))
            .child(self.registers(cx))
            .child(self.memory(cx))
    }

    fn registers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let names = self.program.target.registers;
        let half = names.len().div_ceil(2);
        let (changed, _) = self.changes();
        let mut columns = row().items_start().px(px(6.)).gap(px(6.));
        for side in 0..2 {
            let mut list = column().flex_1();
            for r in (side * half)..((side + 1) * half).min(names.len()) {
                let r = r as u8;
                let value = self.state().reg(r);
                let selected = self.selection == Some(Location::Reg(r));
                let changed = changed == Some(r);
                let color = match (changed, value) {
                    (true, _) => CHANGED,
                    (_, 0) => GHOST,
                    _ => TEXT,
                };
                list = list.child(
                    row()
                        .id(("reg", r as usize))
                        .h(px(19.))
                        .px(px(6.))
                        .rounded_sm()
                        .cursor_pointer()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .when(changed, |s| s.bg(rgb(CHANGED_BG)))
                        .when(selected, |s| s.bg(rgb(ACCENT_BG)))
                        .when(!selected && !changed, |s| s.hover(|s| s.bg(rgb(HOVER))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(Location::Reg(r));
                            cx.notify();
                        }))
                        .child(text(names[r as usize], MUTED).w(px(40.)).flex_shrink_0())
                        .child(text(self.hex(value), color))
                        .child(
                            text(self.annotation(value), FAINT)
                                .flex_1()
                                .min_w_0()
                                .pl_2()
                                .text_right()
                                .truncate(),
                        ),
                );
            }
            columns = columns.child(list);
        }
        column()
            .flex_shrink_0()
            .child(header("Registers"))
            .child(columns)
    }

    /// What a register value means, when that is not obvious from the digits.
    fn annotation(&self, value: u64) -> String {
        let bits = u32::from(self.program.target.word) * 8;
        let signed = (value << (64 - bits)) as i64 >> (64 - bits);
        if (10..100_000).contains(&value) || (-100_000..0).contains(&signed) {
            signed.to_string()
        } else {
            self.program.symbols.label(value).unwrap_or_default()
        }
    }

    fn memory(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_output = !self.trace().outputs().is_empty();
        let choice = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .cursor_pointer()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if on { TEXT } else { FAINT }))
                .hover(|s| s.text_color(rgb(TEXT)))
                .child(label)
        };
        let access = self
            .pos
            .checked_sub(1)
            .and_then(|i| self.trace().step(i).mem)
            .filter(|m| matches!(m.kind, AccessKind::Load | AccessKind::Store));
        let mut head = row()
            .h(px(30.))
            .flex_shrink_0()
            .px_3()
            .gap_3()
            .mt_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                choice("memory-tab", "Memory", !self.show_output || !has_output).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.show_output = false;
                        cx.notify();
                    }),
                ),
            );
        if has_output {
            head = head.child(choice("output-tab", "Output", self.show_output).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_output = true;
                    cx.notify();
                }),
            ));
        }
        let output = self.show_output && has_output;
        if !output && let Some(access) = access {
            let verb = if access.kind == AccessKind::Store {
                "wrote"
            } else {
                "read"
            };
            let name = self.location_name(Location::Mem {
                addr: access.addr,
                size: access.size,
            });
            head = head.child(div().flex_1()).child(
                link("access", format!("{verb} {name}"))
                    .px_1()
                    .font_family(MONO)
                    .text_size(px(11.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(Location::Mem {
                            addr: access.addr,
                            size: access.size,
                        });
                        cx.notify();
                    })),
            );
        }
        let bounds = self.memory_bounds.clone();
        column()
            .flex_1()
            .overflow_hidden()
            .child(head)
            .child(if output {
                self.output().into_any_element()
            } else {
                column()
                    .id("memory")
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                        let dy = f32::from(e.delta.pixel_delta(px(MEMORY_ROW * 3.)).y);
                        let rows = (dy / MEMORY_ROW).round() as i64;
                        let top = this.memory_top.saturating_add_signed(-rows * 16);
                        this.scroll_memory_to(top);
                        cx.notify();
                    }))
                    .child(
                        canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .children(self.memory_lines(cx))
                    .into_any_element()
            })
    }

    fn memory_lines(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let (_, stored) = self.changes();
        let selected = match self.selection {
            Some(Location::Mem { addr, size }) => Some((addr, size)),
            _ => None,
        };
        let covers = |range: Option<(u64, u8)>, addr: u64| {
            range.is_some_and(|(at, size)| (at..at + u64::from(size)).contains(&addr))
        };
        // The first frame has no measured height yet; extra rows are clipped.
        let rows = match self.memory_rows() {
            1 => 24,
            n => n + 1,
        };
        let mut lines = vec![];
        for i in 0..rows as u64 {
            let addr = self.memory_top + i * 16;
            if addr >= self.program.memory.end {
                break;
            }
            let mut data = [0; 16];
            self.state().read(addr, &mut data);
            let mut line = row()
                .h(px(MEMORY_ROW))
                .flex_shrink_0()
                .px_3()
                .font_family(MONO)
                .text_size(px(12.))
                .child(text(self.hex(addr), FAINT).mr_3().flex_shrink_0());
            for word in 0..4 {
                let at = addr + word * 4;
                let mut cells = row()
                    .id(("word", at))
                    .px(px(3.))
                    .mr(px(3.))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(Location::Mem { addr: at, size: 4 });
                        cx.notify();
                    }));
                for byte in at..at + 4 {
                    let value = data[(byte - addr) as usize];
                    let written = covers(stored, byte);
                    let color = match (written, value) {
                        (true, _) => CHANGED,
                        (_, 0) => GHOST,
                        _ => 0xc3c7cf,
                    };
                    cells = cells.child(
                        text(format!("{value:02x}"), color)
                            .px(px(1.))
                            .when(written, |s| s.bg(rgb(CHANGED_BG)))
                            .when(covers(selected, byte), |s| s.bg(rgb(ACCENT_BG))),
                    );
                }
                line = line.child(cells);
            }
            let object = self
                .program
                .symbols
                .objects()
                .filter(|s| (addr..addr + 16).contains(&s.addr))
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let object = Some(object).filter(|names| !names.is_empty()).or_else(|| {
                // A long object names its first visible row too.
                (i == 0)
                    .then(|| self.program.symbols.object_at(addr))
                    .flatten()
                    .and_then(|_| self.program.symbols.label(addr))
            });
            lines.push(
                line.child(
                    text(object.unwrap_or_default(), MUTED)
                        .text_size(px(11.))
                        .flex_1()
                        .min_w_0()
                        .pl_1()
                        .truncate(),
                ),
            );
        }
        lines
    }

    /// Console text: what was printed so far, then what is still to come. A
    /// line that came out differently in the other run is shown next to it.
    fn output(&self) -> impl IntoElement + use<> {
        let trace = self.trace();
        let all = trace.output(trace.len());
        let shown = trace.output(self.pos).len();
        let other = self.counterpart().map(|run| {
            let trace = &self.runs[run].trace;
            (run, trace.output(trace.len()))
        });
        let mut others = other.iter().flat_map(|(_, text)| text.lines());
        let mut lines = column();
        let mut at = 0;
        for line in all.split_inclusive('\n') {
            let mut split = shown.saturating_sub(at).min(line.len());
            while !line.is_char_boundary(split) {
                split -= 1;
            }
            let (past, future) = line.split_at(split);
            let different = others.next().filter(|o| *o != line.trim_end_matches('\n'));
            let mut shown = row()
                .h(px(18.))
                .child(mono(past.trim_end_matches('\n').to_owned(), TEXT))
                .child(mono(future.trim_end_matches('\n').to_owned(), 0x565b66));
            if let (Some(text), Some((run, _))) = (different, &other) {
                shown = shown.child(
                    mono(text.to_owned(), TEXT)
                        .text_color(run_color(*run))
                        .pl_4()
                        .truncate(),
                );
            }
            lines = lines.child(shown);
            at += line.len();
        }
        if let Some((run, _)) = &other {
            // Lines only the other run printed.
            for text in others {
                lines = lines.child(
                    mono(text.to_owned(), TEXT)
                        .text_color(run_color(*run))
                        .h(px(18.)),
                );
            }
        }
        div()
            .id("output")
            .flex_1()
            .min_h_0()
            .px_3()
            .overflow_y_scroll()
            .child(lines)
    }

    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut bar = row()
            .h(px(32.))
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(rgb(LINE));
        for (id, label, tab) in [
            ("tab-state", "State", Tab::State),
            ("tab-inspect", "Inspect", Tab::Inspect),
            ("tab-compare", "Compare", Tab::Compare),
        ] {
            let on = self.tab == tab;
            bar = bar.child(
                div()
                    .id(id)
                    .px_2()
                    .py(px(2.))
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(rgb(if on { TEXT } else { MUTED }))
                    .when(on, |s| s.bg(rgb(RAISED)))
                    .hover(|s| s.text_color(rgb(TEXT)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    })),
            );
        }
        bar
    }
}
