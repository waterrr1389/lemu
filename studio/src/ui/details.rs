//! The selected value, and where the machine stops.

use super::{widgets::*, *};
use rvbranch::riscv::{Device, float};
use rvbranch_studio::engine::session::Run;

#[derive(Default)]
pub struct DetailsView {
    scroll: ScrollHandle,
    /// Whether to scroll to the comparison, once it is there.
    reveals_comparison: Cell<bool>,
    /// Whether every hop of an origin is listed.
    pub whole_origin: bool,
}

impl DetailsView {
    pub fn show_comparison(&self) {
        self.reveals_comparison.set(true);
    }
}

impl Studio {
    pub(super) fn details(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = div()
            .id("details")
            .debug_selector(|| "details".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.details.scroll)
            .pb_3();
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return panel;
        };
        let runs = (w.frame.runs.len() > 1).then(|| self.runs(w, cx));
        let mut parts = vec![self.value(w, cx)];
        parts.extend(self.interrupt_field());
        parts.extend(self.origin(w, cx));
        parts.extend(self.calls(w, cx));
        parts.extend(runs);
        if let Some(comparison) = self.comparison(w, cx) {
            if self.details.reveals_comparison.take() {
                self.details.scroll.scroll_to_top_of_item(parts.len());
            }
            parts.push(comparison);
        }
        parts.push(self.stops(w, cx));
        parts.push(self.about(w));
        panel.children(parts)
    }

    fn value(&self, w: &View, cx: &mut Context<Self>) -> Div {
        let section = column().child(header("Value"));
        let Some(location) = w.selection else {
            return section.child(
                text("Select a register or a word in memory.", FAINT)
                    .px_3()
                    .pb_2(),
            );
        };
        let detail = match location {
            Location::Register(r) if w.is_float(location) => {
                format!("floating point register {}", r - w.isa.first_float)
            }
            Location::Register(r) => format!("register {r}"),
            Location::Control(number) => format!("control register {number:#x}"),
            Location::Memory { addr, size } => format!("{size} bytes at 0x{}", w.address(addr)),
        };
        let editing = self
            .field
            .as_ref()
            .filter(|field| field.purpose == Purpose::Change(location));
        let widths = (editing.is_some() && w.is_float(location))
            .then(|| text("1.5 is a double, 1.5f a single.", FAINT));
        section
            .child(
                column()
                    .px_3()
                    .pb_2()
                    .child(
                        row()
                            .gap_2()
                            .child(
                                mono(w.name(location), ACCENT)
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate(),
                            )
                            .child(text(detail, FAINT).flex_shrink_0().text_size(px(11.5))),
                    )
                    .children(w.value(location).map(|v| value_lines(w, v, location)))
                    .children(w.value_to_come(location).map(|value| {
                        text(format!("becomes {}", w.shown(location, value)), CHANGED).truncate()
                    })),
            )
            .child(match editing {
                Some(input) if w.value_to_come(location).is_some() => typed(
                    input,
                    "Enter runs a branch in which it becomes this, Shift Enter leaves it paused.",
                ),
                Some(input) if w.is_past() => typed(
                    input,
                    "Enter runs a branch from here with this value, Shift Enter leaves it paused.",
                ),
                Some(input) => typed(input, "Enter changes the machine now."),
                None => {
                    let watched = matches!(location, Location::Memory { addr, size }
                    if w.frame.stops.places.watches.iter().any(|watch| {
                        (watch.addr, watch.size) == (addr, u64::from(size))
                    }));
                    row()
                        .px_3()
                        .pb_2()
                        .gap_1()
                        .child(self.button(Action::LastWrite, "Last write", cx))
                        .when(w.is_past(), |s| {
                            s.child(self.button(Action::NextWrite, "Next", cx))
                        })
                        .when(self.can(Action::Change), |s| {
                            s.child(self.button(Action::Change, "Change…", cx))
                        })
                        .when(self.can(Action::Watch), |s| {
                            s.child(self.button(
                                Action::Watch,
                                if watched { "Do not watch" } else { "Watch" },
                                cx,
                            ))
                        })
                }
            })
            .children(widths.map(|widths| widths.px_3().pb_2().text_size(px(11.5))))
    }

    fn interrupt_field(&self) -> Option<Div> {
        let field = self.field.as_ref()?;
        (field.purpose == Purpose::Interrupt).then(|| {
            column()
                .child(header("Interrupt"))
                .child(typed(field, "Its cause: 3 software, 7 timer, 11 external."))
        })
    }

    /// Every run, with branches below the run they came from.
    fn runs(&self, w: &View, cx: &mut Context<Self>) -> Div {
        let mut list = column().px_3();
        let runs = &w.frame.runs;
        let children = |parent: Option<usize>| {
            let of = move |r: &&Run| r.parent.map(|(id, _)| id) == parent;
            runs.iter().filter(of).collect::<Vec<_>>()
        };
        let mut open: Vec<(&Run, usize)> = children(None).into_iter().map(|r| (r, 0)).collect();
        open.reverse();
        while let Some((run, depth)) = open.pop() {
            open.extend(
                children(Some(run.id))
                    .into_iter()
                    .rev()
                    .map(|r| (r, depth + 1)),
            );
            let id = run.id;
            let present = id == w.frame.run;
            let detail = match run.change.as_ref().zip(run.parent) {
                Some((change, (_, at))) => format!("{} at {}", w.describe(change), count(at)),
                None => run
                    .parent
                    .map_or(String::new(), |(_, at)| format!("from {}", count(at))),
            };
            list = list.child(
                row()
                    .id(("run", id))
                    .h(px(22.))
                    .px_1()
                    .mx(px(-4.))
                    .pl(px(4. + 14. * depth as f32))
                    .gap_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(present, |s| s.bg(rgb(RAISED)))
                    .hover(|s| s.bg(rgb(HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(w) = &mut this.workspace {
                            w.leave_run(Command::Switch(id));
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(7.))
                            .flex_shrink_0()
                            .rounded_sm()
                            .bg(run_color(id)),
                    )
                    .child(
                        text(run.name.clone(), if present { TEXT } else { MUTED }).flex_shrink_0(),
                    )
                    .child(text(detail, FAINT).flex_1().min_w_0().truncate()),
            );
            if run.parent.is_some()
                && let Some(later) = self.later_input(run, present, cx)
            {
                let indent = 4. + 14. * depth as f32 + 15.;
                list = list.child(later.pl(px(indent)).pb_1());
            }
        }
        let renaming = self.field.as_ref().filter(|f| f.purpose == Purpose::Rename);
        section("Runs")
            .child(list)
            .children(renaming.map(|field| typed(field, "Enter keeps the name.").pt_1()))
            .child(
                row()
                    .px_3()
                    .pt_1()
                    .pb_2()
                    .gap_1()
                    .child(self.button(Action::RenameRun, "Rename", cx))
                    .when(self.can(Action::DiscardRun), |s| {
                        s.child(self.button(Action::DiscardRun, "Discard", cx))
                    }),
            )
    }

    /// What becomes of the input that came later in the run before the branch.
    fn later_input(&self, run: &Run, present: bool, cx: &mut Context<Self>) -> Option<Div> {
        let line = |label: String, choice: Option<(Action, &'static str)>| {
            let choice = choice.filter(|_| present);
            row()
                .flex_wrap()
                .gap_1()
                .text_size(px(11.5))
                .child(text(label, FAINT))
                .children(choice.map(|(action, label)| {
                    link(("later-input", action as usize), label)
                        .px_1()
                        .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
                }))
        };
        let coming = match run.coming {
            0 => None,
            1 => Some(("1 later input will still arrive".into(), "Drop it")),
            n => Some((
                format!("{} later inputs will still arrive", count(n as u64)),
                "Drop them",
            )),
        };
        let coming = coming.map(|(label, drop)| line(label, Some((Action::DropInputs, drop))));
        let dropped = run.dropped.map(|ahead| {
            let keep = (ahead > 0).then_some((Action::KeepInputs, "Keep it"));
            line("later input dropped".into(), keep)
        });
        let any = coming.is_some() || dropped.is_some();
        any.then(|| column().children(dropped).children(coming))
    }

    fn stops(&self, w: &View, cx: &mut Context<Self>) -> Div {
        let stops = &w.frame.stops;
        let mut list = column().px_3();
        for &addr in &stops.places.code {
            let owners = stops.owners.get(&addr);
            let owners: Vec<Option<&String>> = match owners {
                Some(owners) => owners.iter().map(Some).collect(),
                None => vec![None],
            };
            for (i, owner) in owners.into_iter().enumerate() {
                let label = match owner {
                    Some(owner) => {
                        let mut programs = w.symbols.programs().iter();
                        let program = programs.find(|program| program.name() == owner);
                        let name = program.and_then(|p| p.symbols().label(addr));
                        let name = name.unwrap_or_else(|| format!("0x{}", w.address(addr)));
                        format!("{owner}: {name}")
                    }
                    None => w.label(addr),
                };
                let owner = owner.cloned();
                let id = addr.wrapping_mul(8).wrapping_add(i as u64);
                list = list.child(
                    stop_row(("breakpoint", id), label)
                        .on_click(cx.listener(move |this, _, _, cx| this.show_code(addr, cx)))
                        .child(remove(("remove-breakpoint", id)).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(w) = &mut this.workspace {
                                    w.change_stops(|s| s.toggle(addr, owner.as_deref()));
                                }
                                cx.notify();
                            },
                        ))),
                );
            }
        }
        for watch in &stops.places.watches {
            let (addr, size) = (watch.addr, watch.size);
            list = list.child(
                stop_row(("watch", addr), format!("write to {}", w.label(addr)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let size = size.min(8) as u8;
                        this.select(Location::Memory { addr, size }, cx);
                    }))
                    .child(remove(("remove-watch", addr)).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(w) = &mut this.workspace {
                                w.toggle_watch(addr, size);
                            }
                            cx.notify();
                        },
                    ))),
            );
        }
        section("Stops at").child(list).when(stops.is_empty(), |s| {
            s.child(
                row()
                    .px_3()
                    .gap_2()
                    .child(key_hint(actions::shortcut(Action::Breakpoint)))
                    .child(text("sets a breakpoint", FAINT)),
            )
        })
    }

    fn about(&self, w: &View) -> Div {
        let mut lines = column().px_3().gap(px(2.));
        if let Some(about) = w.source.about {
            lines = lines.child(text(about, MUTED).pb_2());
        }
        lines = lines.child(text(format!("{}, {}", w.isa.name, w.board.name), MUTED));
        let readable = |size: u64| match size {
            s if s % (1 << 20) == 0 => format!("{} MiB", s >> 20),
            s => format!("{} KiB", s >> 10),
        };
        for range in w.state().memory() {
            let size = readable(range.end - range.start);
            lines = lines.child(
                row()
                    .gap_2()
                    .child(mono(format!("0x{}", w.address(range.start)), FAINT))
                    .child(text(size, FAINT)),
            );
        }
        let disk = w.state().devices().find_map(|(_, device)| match device {
            Device::Disk(disk) => Some(disk.size()),
            _ => None,
        });
        let disk = disk.map(|size| match size {
            Some(size) => format!("disk of {}", readable(size)),
            None => "no disk in it".into(),
        });
        let names = w.source.names.iter().map(|file| {
            let label = format!("names from {}", file.name);
            text(label, FAINT).truncate()
        });
        let disk = disk.map(|disk| text(disk, FAINT));
        section("Machine").child(lines.children(disk).children(names))
    }
}

fn stop_row(id: (&'static str, u64), label: String) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(22.))
        .px_1()
        .mx(px(-4.))
        .gap_2()
        .rounded_sm()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .child(
            div()
                .size(px(7.))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgb(ERROR)),
        )
        .child(mono(label, TEXT).flex_1().min_w_0().truncate())
}

fn remove(id: (&'static str, u64)) -> Stateful<Div> {
    row()
        .id(id)
        .size(px(18.))
        .justify_center()
        .rounded_sm()
        .hover(|s| s.bg(rgb(RAISED)))
        .child(icon("close", FAINT).size(px(12.)))
}

fn typed(input: &Field, help: &'static str) -> Div {
    column()
        .px_3()
        .pb_2()
        .gap_1()
        .child(field(&input.input, "new value", true))
        .child(match &input.problem {
            Some(problem) => text(problem.clone(), CHANGED).text_size(px(11.5)),
            None => text(help, FAINT).text_size(px(11.5)),
        })
}

fn value_lines(w: &View, value: u64, location: Location) -> Div {
    let bits = w.bits(location);
    let signed = (value << (64 - bits)) as i64 >> (64 - bits);
    let name = w.scope.label(value).filter(|_| value >= SMALL);
    let mut also = vec![];
    if w.is_float(location) {
        // Both are too long for one line.
        return column()
            .pt_1()
            .child(
                mono(float::text(value), TEXT)
                    .text_size(px(17.))
                    .line_height(px(24.)),
            )
            .child(mono(format!("0x{value:016x}"), MUTED));
    }
    if name.is_none() {
        also.push(signed.to_string());
        if signed < 0 {
            also.push(format!("{value} unsigned"));
        }
    }
    if let Some(c) = u8::try_from(value)
        .ok()
        .filter(|c| c.is_ascii_graphic() || *c == b' ')
    {
        also.push(format!("{:?}", char::from(c)));
    }
    also.extend(name);
    row()
        .items_baseline()
        .gap_2()
        .pt_1()
        .child(
            mono(format!("0x{value:0w$x}", w = bits as usize / 4), TEXT)
                .text_size(px(17.))
                .line_height(px(24.)),
        )
        .child(mono(also.join("  "), MUTED).truncate())
}
