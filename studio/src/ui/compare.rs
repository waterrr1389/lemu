//! What became different in another run.

use super::{widgets::*, *};
use lemu::history::{Comparison, Recording, compare};
use lemu_studio::engine::session::{Run, RunId};

/// Differences listed before the rest is only counted.
const LISTED: usize = 10;
/// Words of memory that are read for the list.
const READ: usize = 64;

/// Tells two histories apart from every other two: the life, end and number of
/// events of both.
type Key = [(u64, u64, usize); 2];

/// A comparison of the present run with another, made in the background.
#[derive(Default)]
pub struct Comparing {
    /// Chosen by somebody. Otherwise it is the run that the present came from.
    other: Option<RunId>,
    key: Option<Key>,
    progress: Arc<Progress>,
    done: Option<Rc<Compared>>,
    task: Option<Task<()>>,
}

struct Compared {
    result: Comparison,
    /// Differing values at the ends, of the present run first.
    values: Vec<(Location, u64, u64)>,
    /// Differing words of memory beyond those.
    more: u64,
}

fn compared<C: Shown>(a: &Recording<C>, b: &Recording<C>) -> Option<Compared> {
    let result = compare(a, b)?;
    let (x, y) = (a.at(a.end())?, b.at(b.end())?);
    let size = x.isa().word;
    let end = &result.end;
    let registers = end.harts.iter().flat_map(|differs| {
        let location = |index| Location::Register {
            hart: differs.hart,
            index,
        };
        let registers = differs.registers.iter();
        registers.map(move |&(index, x, y)| (location(index), x, y))
    });
    let mut values: Vec<_> = registers.collect();
    let word = |machine: &C, addr| {
        let mut bytes = [0; 8];
        let there = machine.read(addr, &mut bytes[..usize::from(size)]);
        there.then_some(u64::from_le_bytes(bytes))
    };
    let words = end.memory.iter().cloned();
    let words = words.flat_map(|range| range.step_by(size.into()));
    let read = words.take(READ).filter_map(|addr| {
        let location = Location::Memory { addr, size };
        Some((location, word(&x, addr)?, word(&y, addr)?))
    });
    values.extend(read);
    let bytes: u64 = end.memory.iter().map(|r| r.end - r.start).sum();
    let more = (bytes / u64::from(size)).saturating_sub(READ as u64);
    Some(Compared {
        result,
        values,
        more,
    })
}

impl<C: Shown> Workspace<C> {
    /// The run to compare the present one with.
    fn compared_with(&self) -> Option<&Run<C>> {
        let present = self.run();
        let runs = || self.frame.runs.iter().filter(|r| r.id != present.id);
        let wanted = |id| runs().find(|r| r.id == id);
        let chosen = self.comparing.other.and_then(wanted);
        let parent = || wanted(present.parent?.0);
        chosen.or_else(parent).or_else(|| runs().next())
    }

    /// Compares again if one of the two runs is not what it was.
    pub fn order_comparison(&mut self, cx: &mut Context<Studio<C>>) {
        let sides = self.compared_with().map(|other| {
            [self.run(), other].map(|run| {
                let recording = &run.recording;
                let key = (run.life, recording.end(), recording.events().len());
                (key, recording.clone())
            })
        });
        let sides = sides.filter(|_| self.frame.status != Status::Running);
        let key = sides.as_ref().map(|[a, b]| [a.0, b.0]);
        if key == self.comparing.key {
            return;
        }
        self.comparing.progress.cancel();
        self.comparing.key = key;
        self.comparing.done = None;
        self.comparing.task = sides.map(|[(_, a), (_, b)]| {
            let progress = Arc::new(Progress::default());
            self.comparing.progress = progress.clone();
            let (a, b) = (a.with_progress(progress.clone()), b.with_progress(progress));
            let result = cx.background_spawn(async move { compared(&a, &b) });
            cx.spawn(async move |studio, cx| {
                let result = result.await;
                let update = |studio: &mut Studio<C>, cx: &mut Context<Studio<C>>| {
                    if let Some(w) = &mut studio.workspace
                        && w.comparing.key == key
                    {
                        w.comparing.done = result.map(Rc::new);
                        cx.notify();
                    }
                };
                studio.update(cx, update).ok();
            })
        });
    }
}

impl Drop for Comparing {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

impl<C: Shown> Studio<C> {
    pub(super) fn comparison(&self, w: &View<C>, cx: &mut Context<Self>) -> Option<Div> {
        let (present, other) = (w.run(), w.compared_with()?);
        let name = |run: &Run<C>| {
            row()
                .gap(px(6.))
                .child(
                    div()
                        .size(px(7.))
                        .flex_shrink_0()
                        .rounded_sm()
                        .bg(run_color(run.id)),
                )
                .child(text(run.name.clone(), TEXT).truncate())
        };
        let others = w.frame.runs.iter().filter(|r| r.id != present.id);
        let ids: Vec<_> = others.map(|r| r.id).collect();
        let next = ids.iter().position(|&id| id == other.id).unwrap_or(0) + 1;
        let next = ids[next % ids.len()];
        let title = row()
            .px_3()
            .pb_1()
            .gap_2()
            .child(name(present))
            .child(text("and", FAINT))
            .child(name(other))
            .when(ids.len() > 1, |s| {
                s.child(link("other-run", "Another").on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(w) = &mut this.workspace {
                            w.comparing.other = Some(next);
                            w.order_comparison(cx);
                        }
                        cx.notify();
                    },
                )))
            });
        let section = section("Compared")
            .debug_selector(|| "comparison".into())
            .child(title);
        let Some(done) = &w.comparing.done else {
            let why = match &w.frame.status {
                Status::Running => "Once the machine stands still.",
                _ => "Comparing…",
            };
            return Some(section.child(text(why, FAINT).px_3().pb_2()));
        };

        let result = &done.result;
        let line = |label: &'static str| {
            row()
                .items_start()
                .gap_2()
                .child(text(label, FAINT).w(px(78.)).flex_shrink_0())
        };
        let step = |id: &'static str, at: u64, cx: &mut Context<Self>| {
            link(id, count(at))
                .px_1()
                // Its digits stand in the column of the other values.
                .ml(px(-4.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(w) = &mut this.workspace {
                        w.leave_mark();
                        w.look_at(at);
                    }
                    cx.notify();
                }))
        };
        let mut lines = column().px_3().pb_2().gap(px(2.));
        if result.end.equal && result.diverged.is_none() {
            return Some(section.child(lines.child(text("They did the same.", MUTED))));
        }
        if let Some(at) = result.shared {
            lines = lines.child(line("Same until").child(step("shared", at, cx)));
        }
        if let Some(at) = result.diverged {
            lines = lines.child(line("Differ from").child(step("diverged", at, cx)));
        }
        lines = lines.child(match result.split {
            Some(at) => line("Paths part").child(step("split", at, cx)),
            None => line("Paths part").child(text("never", MUTED)),
        });
        lines = lines.child(line("Printed").child(text(
            if result.output {
                "other text"
            } else {
                "the same"
            },
            MUTED,
        )));

        // What a program keeps matters more than what a call left behind.
        let rank = |location: &Location| match *location {
            Location::Memory { addr, .. } => {
                let stack = w.any_survey().is_some_and(|s| s.trace.is_stack(addr));
                if stack { 2 } else { 0 }
            }
            _ => 1,
        };
        let mut all = done.values.clone();
        all.sort_by_key(|(location, ..)| rank(location));
        let rest = all.len().saturating_sub(LISTED) as u64 + done.more;
        let values = all.iter().take(LISTED).enumerate().map(|(i, value)| {
            let (location, a, b) = *value;
            let shown = |value, run: &Run<C>| {
                let end = run.recording.end();
                mono(w.shown_at(run.life, end, location, value), TEXT)
                    .text_color(run_color(run.id))
                    .flex_1()
                    .min_w_0()
                    .truncate()
            };
            row()
                .id(("difference", i))
                .h(px(20.))
                .px_1()
                .mx(px(-4.))
                .gap_2()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(w) = &mut this.workspace
                        && w.is_past()
                    {
                        w.leave_mark();
                        w.back_to_now();
                    }
                    this.select(location, cx);
                }))
                .child(
                    mono(w.name(location), MUTED)
                        .w(px(104.))
                        .flex_shrink_0()
                        .truncate(),
                )
                .child(shown(a, present))
                .child(shown(b, other))
        });
        let any = !all.is_empty();
        lines = lines
            .when(any, |s| s.child(text("At their ends", FAINT).pt_1()))
            .children(values)
            .when(rest > 0, |s| {
                s.child(text(format!("and {} more", count(rest)), FAINT))
            });
        Some(section.child(lines))
    }
}
