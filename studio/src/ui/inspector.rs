//! Why a value is what it is, and how two runs differ.

use super::{toolbar::outcome_text, widgets::*, *};
use rvbranch_studio::engine::{Hop, MemDiff, Via, Write};

impl Studio {
    pub(super) fn inspector(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = div()
            .id("inspector")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_3();
        let Some(location) = self.selection else {
            if self.example {
                return panel.child(header("Example")).child(
                    column()
                        .px_3()
                        .gap_2()
                        .child(text(
                            "A sensor monitor reads twelve rounds of samples. In Run 2 one frame announces a sample too many. The monitor carries on, but its last check fails.",
                            MUTED,
                        ))
                        .child(text(
                            "To see why, click the wrong limit under the final values below. The value is a timestamp. Follow its address to see how it got there.",
                            MUTED,
                        ))
                        .child(text(
                            "Your own program: drop an ELF or a flat binary on this window.",
                            FAINT,
                        )),
                );
            }
            return panel.child(header("Inspect")).child(
                column()
                    .px_3()
                    .gap_2()
                    .child(text(
                        "Select a register or a word in memory to see where its value came from.",
                        MUTED,
                    ))
                    .child(text(
                        "You can then change it and let the program run on from here in a copy.",
                        FAINT,
                    )),
            );
        };
        let trace = self.trace();
        let value = trace.value(location, self.pos);
        let writes = &self.runs[self.active].times;
        let nth = writes.partition_point(|&p| p <= self.pos);
        let detail = match location {
            Location::Reg(r) => format!("register {r}"),
            Location::Mem { addr, size } => format!("{size} bytes at 0x{}", self.hex(addr)),
        };
        panel
            .child(
                header("Inspect").child(div().flex_1()).child(
                    text(
                        match writes.len() {
                            0 => "never written".to_string(),
                            n => format!("write {} of {}", count(nth), count(n)),
                        },
                        FAINT,
                    )
                    .text_size(px(11.5)),
                ),
            )
            .child(
                column()
                    .px_3()
                    .pb_2()
                    .child(
                        row()
                            .gap_2()
                            .child(
                                mono(self.location_name(location), ACCENT)
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate(),
                            )
                            .child(text(detail, FAINT).flex_shrink_0().text_size(px(11.5))),
                    )
                    .children(value.map(|v| self.value_lines(v, location))),
            )
            .child(match &self.editing {
                Some(input) => column()
                    .px_3()
                    .pb_3()
                    .gap_1()
                    .child(field(input, "new value"))
                    .children(
                        self.message
                            .clone()
                            .map(|m| text(m, CHANGED).text_size(px(11.5))),
                    )
                    .child(
                        text(
                            format!(
                                "Enter runs a copy from step {}. {} stays as it is.",
                                count(self.pos),
                                self.runs[self.active].name
                            ),
                            FAINT,
                        )
                        .text_size(px(11.5)),
                    )
                    .into_any_element(),
                None => row()
                    .px_3()
                    .pb_3()
                    .gap_1()
                    .child(
                        button("previous-write", "Last write")
                            .tooltip(tip("Go to the write before this point", "Enter"))
                            .on_click(cx.listener(|this, _, _, cx| this.go_to_cause(cx))),
                    )
                    .child(
                        button("next-write", "Next write")
                            .tooltip(tip("Go to the next write", "]"))
                            .on_click(cx.listener(|this, _, _, cx| this.go_to_write(true, cx))),
                    )
                    .child(div().flex_1())
                    .when(self.can_change() && location != Location::Reg(0), |s| {
                        s.child(
                            button("edit", "Change…")
                                .tooltip(tip("Fork here with another value", "E"))
                                .on_click(cx.listener(|this, _, _, cx| this.begin_edit(cx))),
                        )
                    })
                    .into_any_element(),
            })
            .child(self.causes(cx))
    }

    fn value_lines(&self, value: u64, location: Location) -> impl IntoElement {
        let bytes = match location {
            Location::Reg(_) => self.program.target.word,
            Location::Mem { size, .. } => size,
        };
        let bits = u32::from(bytes) * 8;
        let signed = (value << (64 - bits)) as i64 >> (64 - bits);
        let address = self.program.memory.contains(&value);
        let mut also = vec![];
        if !address {
            also.push(signed.to_string());
        }
        if signed < 0 && !address {
            also.push(format!("{value} unsigned"));
        }
        if let Some(c) = u8::try_from(value)
            .ok()
            .filter(|c| c.is_ascii_graphic() || *c == b' ')
        {
            also.push(format!("{:?}", char::from(c)));
        }
        if let Some(name) = self.program.symbols.label(value) {
            also.push(name);
        }
        row()
            .items_baseline()
            .gap_2()
            .pt_1()
            .child(
                mono(format!("0x{value:0w$x}", w = usize::from(bytes) * 2), TEXT)
                    .text_size(px(17.))
                    .line_height(px(24.)),
            )
            .child(mono(also.join("  "), MUTED).truncate())
    }

    /// The chain of copies behind the value, newest first.
    fn causes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hops = self.origin.as_ref().map_or(&[][..], |(_, hops)| hops);
        let last = hops.len().saturating_sub(1);
        let mut chain = column().px_3();
        for (i, hop) in hops.iter().enumerate() {
            chain = chain.child(self.hop(i, hop, i == last, cx));
        }
        column()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(header("Where it came from"))
            .child(chain)
    }

    fn hop(&self, i: usize, hop: &Hop, last: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let trace = self.trace();
        let (dot, mut lines): (u32, Vec<AnyElement>) = (
            match hop.via {
                Via::Input { .. } => INPUT,
                Via::Edited => CHANGED,
                Via::Computed { .. } => ACCENT,
                _ => FAINT,
            },
            vec![],
        );
        let name = self.location_name(hop.loc);
        let what = |s: String| text(s, MUTED).truncate().into_any_element();
        let (loc, active) = (hop.loc, self.active);
        // Initial values and edits, also of a part, have no instruction.
        let step = match trace.last_write(hop.loc, hop.pos) {
            Write::Step(step) => Some(step),
            _ => None,
        };
        let title =
            row()
                .gap_2()
                .child(mono(format!("{name} = {}", self.readable(hop.value)), TEXT).truncate())
                .child(div().flex_1())
                .when(!matches!(hop.via, Via::Initial), |s| {
                    let pos = hop.pos;
                    let here = pos == self.pos && self.selection == Some(loc);
                    s.child(if here {
                        text("here", CHANGED).into_any_element()
                    } else {
                        link(("hop", i), count(pos))
                            .px_1()
                            .flex_shrink_0()
                            .tooltip(tip("Go there", ""))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.jump(active, pos, Some(loc), cx)
                            }))
                            .into_any_element()
                    })
                });
        lines.push(title.into_any_element());
        if let Some(step) = step {
            let s = trace.step(step);
            let asm = self
                .program
                .target
                .disassemble(s.inst, s.pc, &self.program.symbols);
            let place = self
                .program
                .symbols
                .label(s.pc)
                .unwrap_or_else(|| format!("0x{}", self.hex(s.pc)));
            lines.push(
                mono(format!("{} {}", asm.mnemonic, asm.operands), MUTED)
                    .text_size(px(11.5))
                    .truncate()
                    .into_any_element(),
            );
            lines.push(
                text(format!("in {place}"), FAINT)
                    .text_size(px(11.5))
                    .truncate()
                    .into_any_element(),
            );
        }
        // A stray write is explained by its address, not by its value.
        let stored = step.filter(|&s| {
            let access = trace.step(s).mem;
            access.is_some_and(|m| m.kind == AccessKind::Store)
        });
        if let Some(step) = stored
            && let Some((loc, value)) = trace.sources(step).first().copied()
        {
            let label = format!("{} = {}", self.location_name(loc), self.readable(value));
            lines.push(
                row()
                    .gap_1()
                    .child(
                        text("address from", FAINT)
                            .text_size(px(11.5))
                            .flex_shrink_0(),
                    )
                    .child(self.trace_link(("address", i), label, loc, step, cx))
                    .into_any_element(),
            );
        }
        match &hop.via {
            // The library follows a limited number of copies at once.
            Via::Copy if last => lines.push(
                self.trace_link(
                    ("further", i),
                    "Follow further back".into(),
                    loc,
                    hop.pos,
                    cx,
                )
                .into_any_element(),
            ),
            Via::Copy => {}
            Via::Input { index } => lines.push(
                text(format!("Read from input, value no. {}", index + 1), INPUT).into_any_element(),
            ),
            Via::Constant => lines.push(what("A constant in the program".into())),
            Via::Initial => lines.push(what("Never written before this point".into())),
            Via::Edited => lines.push(
                text(
                    match self.runs.iter().find(|r| {
                        let edit = r.trace.edit().filter(|e| e.0 == hop.pos);
                        edit.is_some_and(|e| trace.edits().contains(&e))
                    }) {
                        Some(run) => format!("Set by you when {} was forked", run.name),
                        None => "Set by you".into(),
                    },
                    CHANGED,
                )
                .into_any_element(),
            ),
            Via::Computed { at, sources } => {
                let mut list = row().flex_wrap().gap_1().pt_1();
                list = list.child(text("from", FAINT));
                for (k, (loc, value)) in sources.iter().enumerate() {
                    let label = format!("{} = {}", self.location_name(*loc), self.readable(*value));
                    list = list.child(self.trace_link(("source", i * 8 + k), label, *loc, *at, cx));
                }
                lines.push(list.into_any_element());
            }
        }
        // A rail joins the hops into one path.
        div()
            .flex()
            .child(
                column()
                    .w(px(16.))
                    .flex_shrink_0()
                    .child(div().mt(px(6.)).size(px(7.)).rounded_full().bg(rgb(dot)))
                    .when(!last, |s| {
                        s.child(
                            div()
                                .ml(px(3.))
                                .mt(px(2.))
                                .w(px(1.))
                                .flex_1()
                                .bg(rgb(0x33363e)),
                        )
                    }),
            )
            .child(column().flex_1().min_w_0().pb_2().children(lines))
    }

    /// Continues the search with another value as it was at `pos`.
    fn trace_link(
        &self,
        id: (&'static str, usize),
        label: String,
        loc: Location,
        pos: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let run = self.active;
        link(id, label)
            .px_1()
            .truncate()
            .font_family(MONO)
            .text_size(px(11.5))
            .tooltip(tip("Trace this value", ""))
            .on_click(cx.listener(move |this, _, _, cx| this.jump(run, pos, Some(loc), cx)))
    }

    pub(super) fn compare_panel(
        &self,
        comparison: Option<&(usize, usize, Rc<Comparison>)>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let panel = div()
            .id("compare")
            .flex_1()
            // The chain of causes needs the room more once there is one.
            .when(self.selection.is_some(), |s| s.flex_grow(0.55))
            .min_h_0()
            .overflow_y_scroll()
            .border_t_1()
            .border_color(rgb(LINE))
            .pb_3();
        let Some((a, b, c)) = comparison else {
            return panel.child(header("Compare")).child(
                column()
                    .px_3()
                    .gap_2()
                    .child(text(
                        "There is one run. Change a value anywhere before its end to get a second one.",
                        MUTED,
                    ))
                    .child(text("The original run is never modified.", FAINT)),
            );
        };
        let (a, b) = (*a, *b);
        let active = self.active;
        let (first, second) = (&self.runs[a], &self.runs[b]);
        let name = |run: usize| {
            row()
                .gap(px(6.))
                .child(div().size(px(7.)).rounded_sm().bg(run_color(run)))
                .child(self.runs[run].name.clone())
        };
        let line = |label: &'static str| {
            row()
                .items_start()
                .gap_2()
                .child(text(label, FAINT).w(px(78.)).flex_shrink_0())
        };
        let mut body = column().px_3().gap(px(3.));
        body = body.child(
            line("Same until").child(
                link("fork", format!("step {}", count(c.shared)))
                    .px_1()
                    .on_click({
                        let pos = c.shared;
                        cx.listener(move |this, _, _, cx| this.jump(active, pos, None, cx))
                    }),
            ),
        );
        body = body.child(match c.split {
            Some(step) => {
                let s = first.trace.step(step);
                let asm = self
                    .program
                    .target
                    .disassemble(s.inst, s.pc, &self.program.symbols);
                let place = self
                    .program
                    .symbols
                    .label(s.pc)
                    .unwrap_or_else(|| format!("0x{}", self.hex(s.pc)));
                line("Paths split").child(
                    column()
                        .min_w_0()
                        .child(
                            row().child(
                                link("split", format!("step {}", count(step + 1)))
                                    .px_1()
                                    .tooltip(tip("The branch that went two ways", "D"))
                                    .on_click(cx.listener(|this, _, _, cx| this.go_to_split(cx))),
                            ),
                        )
                        .child(
                            mono(format!("{} {}", asm.mnemonic, asm.operands), MUTED)
                                .px_1()
                                .truncate(),
                        )
                        .child(text(format!("in {place}"), FAINT).px_1().truncate()),
                )
            }
            None => line("Paths").child(text(
                if first.trace.len() == second.trace.len() {
                    "The same instructions to the end".to_string()
                } else {
                    let (short, long) = if first.trace.len() < second.trace.len() {
                        (first, second)
                    } else {
                        (second, first)
                    };
                    format!("Same, but {} stops earlier than {}", short.name, long.name)
                },
                MUTED,
            )),
        });
        for (label, run) in [("Ends", first), ("", second)] {
            let (tone, end) = outcome_text(run.trace.outcome());
            body = body.child(
                line(label).child(
                    row()
                        .min_w_0()
                        .gap_2()
                        .px_1()
                        .child(text(run.name.clone(), MUTED).flex_shrink_0())
                        .child(text(end, tone).truncate())
                        .child(text(steps(run.trace.len()), FAINT).flex_shrink_0()),
                ),
            );
        }

        // Named data first: that is what the program is about. Stack residue
        // and registers follow.
        let (stack, data): (Vec<&MemDiff>, Vec<&MemDiff>) =
            c.memory.iter().partition(|d| self.trace().is_stack(d.addr));
        let mut table = column().px_3();
        let mut id = 0usize;
        let mut difference = |table: Div, loc: Location, va: u64, vb: u64| {
            id += 1;
            let label = self.location_name(loc);
            // Each value leads to its own run, so each has its own target.
            let cell = |side: &'static str, run: usize, value: u64, cx: &mut Context<Self>| {
                div()
                    .id((side, id))
                    .w(px(84.))
                    .flex_none()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x31353e)))
                    .tooltip(tip(
                        format!("Go to its last write in {}", self.runs[run].name),
                        "",
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| this.explain_end(run, loc, cx)))
                    .child(
                        mono(self.readable(value), TEXT)
                            .text_color(run_color(run))
                            .text_right()
                            .truncate(),
                    )
            };
            table.child(
                row()
                    .id(("difference", id))
                    .h(px(20.))
                    .px_1()
                    .mx(px(-4.))
                    .rounded_sm()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .child(
                        mono(label, MUTED)
                            .id(("name", id))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .cursor_pointer()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.explain_end(b, loc, cx)),
                            ),
                    )
                    .child(cell("first", a, va, cx))
                    .child(cell("second", b, vb, cx)),
            )
        };
        const SHOWN: usize = 40;
        for d in data.iter().take(SHOWN) {
            let loc = Location::Mem {
                addr: d.addr,
                size: d.size,
            };
            table = difference(table, loc, d.a, d.b);
        }
        for (r, va, vb) in &c.regs {
            table = difference(table, Location::Reg(*r), *va, *vb);
        }
        let mut notes = vec![];
        if data.len() > SHOWN {
            notes.push(format!("{} more words of data", count(data.len() - SHOWN)));
        }
        if !stack.is_empty() {
            let words = if stack.len() == 1 { "word" } else { "words" };
            notes.push(format!("{} {words} of old stack", count(stack.len())));
        }
        let nothing = c.regs.is_empty() && c.memory.is_empty();
        panel
            .child(
                header("Compare")
                    .child(div().flex_1())
                    .child(name(a))
                    .child(name(b))
                    .when(self.can_discard(active), |s| {
                        s.child(
                            tool("discard", "close", true)
                                .size(px(20.))
                                .tooltip(tip(format!("Discard {}", self.runs[active].name), ""))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.discard(this.active, cx);
                                })),
                        )
                    }),
            )
            .child(body)
            .child(row().px_3().pt_3().pb_1().child(text(
                if nothing {
                    "Final registers and memory are equal"
                } else {
                    "Final values that differ"
                },
                MUTED,
            )))
            .child(table)
            .child(
                row()
                    .flex_wrap()
                    .px_3()
                    .pt_1()
                    .gap_1()
                    .text_size(px(11.5))
                    .when(!notes.is_empty(), |s| {
                        s.child(text(format!("Also {}", notes.join(", ")), FAINT))
                    })
                    .when(c.output_differs, |s| {
                        s.child(
                            link("output-differs", "Printed output differs")
                                .px_1()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_output = true;
                                    this.tab = Tab::State;
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }

    /// From a different result to the instruction that produced it.
    fn explain_end(&mut self, run: usize, location: Location, cx: &mut Context<Self>) {
        let trace = self.runs[run].trace.clone();
        let pos = match trace.last_write(location, trace.len()) {
            rvbranch_studio::engine::Write::Step(step) => step + 1,
            rvbranch_studio::engine::Write::Edit(pos) => pos,
            rvbranch_studio::engine::Write::Initial => trace.len(),
        };
        self.jump(run, pos, Some(location), cx);
    }
}
