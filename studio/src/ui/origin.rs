//! Where a value came from, and the calls around the place looked at.

use super::{widgets::*, *};
use lemu::{
    history::{Hop, Trace, Via},
    riscv,
};

/// Hops shown at first: the newest ones, and the one where the value was made.
const HOPS: usize = 3;

/// Calls listed before the rest is only counted.
const CALLS: usize = 12;

impl Studio {
    /// The chain of copies behind the selected value, newest first.
    pub(super) fn origin(&self, w: &View, cx: &mut Context<Self>) -> Option<Div> {
        let location = w.selection?;
        let survey = w.survey()?;
        let trace = &survey.trace;
        let here = w.state().position();
        // On the way to an instruction that is about to write the value, that
        // new value is the one somebody wants explained.
        let to_come = w.value_to_come(location).is_some();
        let hops = trace.origin(location, here + u64::from(to_come));
        let last = hops.len().checked_sub(1)?;
        // Leaving out a single hop would save nothing.
        let long = hops.len() > HOPS + 1;
        let hidden = match long && !self.details.whole_origin {
            true => HOPS - 1..last,
            false => 0..0,
        };
        let mut chain = column().px_3();
        for (i, hop) in hops.iter().enumerate() {
            if i == hidden.start && !hidden.is_empty() {
                let label = format!("{} more steps between", hidden.len());
                chain = chain.child(self.origin_switch(label, cx).ml(px(16.)).mb_2());
            }
            if !hidden.contains(&i) {
                chain = chain.child(self.hop(w, trace, (i, i == last), hop, cx));
            }
        }
        if long && hidden.is_empty() {
            chain = chain.child(self.origin_switch("Show less".into(), cx).mb_2());
        }
        Some(section("Where it came from").child(chain))
    }

    fn origin_switch(&self, label: String, cx: &mut Context<Self>) -> Div {
        let switch = link("whole-origin", label).on_click(cx.listener(|this, _, _, cx| {
            this.details.whole_origin ^= true;
            cx.notify();
        }));
        row().child(switch)
    }

    fn hop(
        &self,
        w: &View,
        trace: &Trace<Machine>,
        (i, last): (usize, bool),
        hop: &Hop,
        cx: &mut Context<Self>,
    ) -> Div {
        let small = |content: String, color| text(content, color).text_size(px(11.5)).truncate();
        let dot = match hop.via {
            Via::Input { .. } => INPUT,
            Via::Edited => CHANGED,
            Via::Computed { .. } => ACCENT,
            _ => FAINT,
        };
        let step = hop.step;
        let there = match hop.via {
            Via::Edited => Some(hop.position),
            _ => step,
        };
        let life = w.run().life;
        let done = step.and_then(|step| trace.step(step));
        let at = step.unwrap_or(hop.position);
        let title = format!(
            "{} = {}",
            w.name_in(at, done.as_ref(), hop.location),
            w.shown_at(life, at, hop.location, hop.value)
        );
        let title = row()
            .gap_2()
            .child(mono(title, TEXT).truncate())
            .child(div().flex_1())
            .children(there.map(|position| {
                if position == w.state().position() {
                    return text("here", CHANGED).into_any_element();
                }
                let step = format!("step {}", count(position));
                self.place(("hop", i), step, hop.location, position, cx)
                    .flex_shrink_0()
                    .into_any_element()
            }));
        let mut lines = column().flex_1().min_w_0().pb_2().child(title);

        if let Some(step) = step
            && let Some(done) = &done
        {
            if let Some((raw, _)) = done.inst {
                let label = |to| w.names.label(life, step, to);
                let asm = riscv::disassemble(raw, done.pc, w.state().xlen(), label);
                let code = format!("{} {}", asm.mnemonic, asm.operands);
                lines = lines.child(mono(code, MUTED).text_size(px(11.5)).truncate());
            }
            lines = lines.child(small(format!("in {}", w.label_at(step, done.pc)), FAINT));
            // A stray write is explained by its address, not by its value.
            let stores = done.accesses.iter().any(|a| a.kind == AccessKind::Store);
            if stores
                && matches!(hop.location, Location::Memory { .. })
                && let Some(&(from, value)) = trace.sources(step).first()
            {
                let name = w.name_in(step, Some(done), from);
                let label = format!("{name} = {}", w.shown_at(life, step, from, value));
                lines = lines.child(
                    row()
                        .gap_1()
                        .child(small("address from".into(), FAINT).flex_shrink_0())
                        .child(self.place(("address", i), label, from, step, cx)),
                );
            }
        }
        let lines =
            match &hop.via {
                Via::Copy if last => {
                    let label = "Follow further back".to_owned();
                    lines.child(self.place(("further", i), label, hop.location, hop.position, cx))
                }
                Via::Copy => lines,
                Via::Input { .. } => lines.child(small("Read from outside".into(), INPUT)),
                Via::Device => lines.child(small("Read from a device".into(), MUTED)),
                Via::Constant => lines.child(small("A constant in the program".into(), MUTED)),
                Via::Initial => lines.child(small("There from the start".into(), MUTED)),
                Via::Machine => {
                    let trapped = done.as_ref().is_some_and(|done| done.trap.is_some());
                    let how = match step {
                        _ if trapped => "Written on the way into the trap",
                        Some(_) => "Changed by the machine itself",
                        None => "Counted by the machine itself",
                    };
                    lines.child(small(how.into(), MUTED))
                }
                Via::Edited => {
                    let (location, position) = (hop.location, hop.position);
                    let here = position == w.state().position();
                    lines
                        .child(small("Set by you".into(), CHANGED))
                        .when(here, |s| {
                            s.child(link(("before", i), "What wrote it before").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(w) = &mut this.workspace {
                                        w.leave_mark();
                                        w.selection = Some(location);
                                        w.line_is_newer = false;
                                        w.go_to_write(location, position, false);
                                    }
                                    cx.notify();
                                }),
                            ))
                        })
                }
                Via::Earlier => {
                    let (location, position) = (hop.location, hop.position);
                    lines.child(
                        link(("earlier", i), "Written earlier. Search for it").on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(w) = &mut this.workspace {
                                    w.leave_mark();
                                    w.selection = Some(location);
                                    w.line_is_newer = false;
                                    w.go_to_write(location, position, false);
                                }
                                cx.notify();
                            }),
                        ),
                    )
                }
                Via::Computed { at, sources } => {
                    let links = sources.iter().enumerate().map(|(k, &(from, value))| {
                        let name = w.name_in(*at, done.as_ref(), from);
                        let label = format!("{name} = {}", w.shown_at(life, *at, from, value));
                        // An instruction reads at most a handful of values.
                        self.place(("source", i * 16 + k), label, from, *at, cx)
                    });
                    lines.child(
                        row()
                            .flex_wrap()
                            .gap_1()
                            .child(small("made from".into(), FAINT))
                            .children(links),
                    )
                }
            };
        // A rail joins the hops into one path.
        div()
            .flex()
            .child(
                column()
                    .w(px(16.))
                    .flex_shrink_0()
                    .child(div().mt(px(6.)).size(px(7.)).rounded_full().bg(rgb(dot)))
                    .when(!last, |s| {
                        s.child(div().ml(px(3.)).mt(px(2.)).w(px(1.)).flex_1().bg(rgb(LINE)))
                    }),
            )
            .child(lines)
    }

    /// Leads to a position, with a location selected there.
    fn place(
        &self,
        id: (&'static str, usize),
        label: String,
        location: Location,
        position: u64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        link(id, label)
            .px_1()
            .truncate()
            .font_family(MONO)
            .text_size(px(11.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(w) = &mut this.workspace {
                    w.leave_mark();
                    w.selection = Some(location);
                    w.line_is_newer = false;
                    w.look_at(position);
                }
                cx.notify();
            }))
    }

    /// The functions that are being executed, innermost first.
    pub(super) fn calls_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = div()
            .id("calls")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scrolls[Panel::Calls as usize])
            .py_2();
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return panel;
        };
        let nothing = |why: &'static str| text(why, FAINT).px_3();
        let Some(survey) = w.survey() else {
            return panel.child(nothing(match w.is_running() {
                true => "Once the machine stands still.",
                false => "Looking at the steps that led here…",
            }));
        };
        let trace = &survey.trace;
        let stack = trace.call_stack(w.state().position());
        if stack.is_empty() {
            return panel.child(nothing("No function has been called yet."));
        }
        let shown = stack.iter().rev().take(CALLS).enumerate();
        let rows = shown.map(|(i, frame)| {
            let known = w.names.function(w.run().life, frame.entered(), frame.func);
            let name = known.unwrap_or_else(|| trace.function_name(frame.func));
            let call = frame.call.filter(|&call| call >= trace.begin());
            row()
                .id(("call", i))
                .h(px(20.))
                .px_1()
                .mx(px(-4.))
                .gap_2()
                .rounded_sm()
                .child(
                    mono(name, if i == 0 { TEXT } else { MUTED })
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .when(frame.trap, |s| s.child(text("trap", INPUT)))
                .children(call.map(|at| text(count(at), FAINT).text_size(px(11.5))))
                .when_some(call, |s, at| {
                    s.cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)))
                        .tooltip(tip("Go to where it was entered", ""))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(w) = &mut this.workspace {
                                w.leave_mark();
                                w.look_at(at);
                            }
                            cx.notify();
                        }))
                })
        });
        let more = stack.len().saturating_sub(CALLS);
        let rest = match (more, stack[0].partial) {
            (0, false) => None,
            (0, true) => Some("called earlier than Studio has looked".to_owned()),
            (n, _) => Some(format!("and {} more", count(n as u64))),
        };
        panel.child(
            column()
                .px_3()
                .children(rows)
                .children(rest.map(|rest| text(rest, FAINT).text_size(px(11.5)))),
        )
    }
}
