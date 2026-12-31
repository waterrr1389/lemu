//! Time runs left to right in steps. A run is a bar from where it began to
//! where it is now, coloured by the function it was in; what came from outside
//! is marked on it. Folded away, this is one line at the lower edge of the
//! window for the present run. Opened, it is the history: every run with its
//! branches below it, a band for each hart of the present run that shows its turns,
//! the calls of one hart laid out by depth as far as they have been surveyed, and what there is to say about the present run.
//! The history can also have a window of its own; the main window keeps the
//! line meanwhile.

use super::{
    float::Away,
    viewport::{Viewport, tick},
    widgets::*,
    workbench::{DraggedHistory, Ghost},
    *,
};
use layout::Split;
use lemu::history::{Event, Frame, Trace};
use lemu_studio::engine::{
    past::Survey,
    session::{Run, RunId},
};
use std::collections::HashMap;

/// Width of the names of runs.
const GUTTER: f32 = 132.;
const RIGHT: f32 = 14.;
const RULER: f32 = 22.;
const ROW: f32 = 26.;
const BAR: f32 = 14.;
/// Height of a call, and what it has at most where there is room for more.
const CALL: f32 = 14.;
const LANE: f32 = 22.;
/// Height of the band of a hart.
const BAND: f32 = 14.;
/// Height of the line of time while the history is folded away.
const CLOSED: f32 = 28.;
/// Room that calls get at least, where there are any.
const CALLS: f32 = 56.;
/// Height that an open history has at least.
const OPEN: f32 = 112.;
/// Height of the history where nobody has chosen one, if it has that much to
/// show.
const HISTORY: f32 = 232.;
/// Width of what the history says about the present run.
const PANE: f32 = 300.;
/// Height that the history leaves to everything above it.
pub const REST: f32 = 200.;
/// Pixels after a sample that it speaks for.
const SPEAKS: f32 = 3.;
/// Marks attract the playhead within this distance.
const SNAP: f32 = 5.;
/// The wheel zooms around an edge of time within this distance.
const EDGE: f32 = 32.;
/// A stretch chosen on the ruler is shown if it is at least this wide; a
/// shorter one was meant as a press.
const STRETCH: f32 = 4.;

pub fn plot_width(width: f32) -> f32 {
    (width - RIGHT).max(1.)
}

/// Where time is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Time {
    /// Below the code: the line, or the history when it is open there.
    Main,
    /// The history in a window of its own.
    Own,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Drag {
    Playhead,
    Pan {
        x: f32,
    },
    /// A stretch of time chosen on the ruler, between two positions.
    Range {
        from: f64,
        to: f64,
    },
}

/// How the room for time is divided.
#[derive(Clone, Copy)]
struct Rows {
    /// Height of the ruler. Folded away, there is none.
    ruler: f32,
    /// Height of the row of a run.
    row: f32,
    /// The first run in sight, in the order of the tree, and how many are.
    first: usize,
    shown: usize,
    /// How many harts have a band below the runs. A single one has none.
    bands: u8,
    /// Room for calls below that, and the height of each of them.
    calls: f32,
    lane: f32,
    /// The height that the history has at least, for what it says beside time.
    least: f32,
}

impl Rows {
    fn open(&self) -> bool {
        self.ruler > 0.
    }

    fn height(&self) -> f32 {
        match self.open() {
            true => {
                let filled = self.calls_top() + 6. + self.calls;
                filled.max(self.least)
            }
            false => CLOSED,
        }
    }

    /// Where the bands of the harts begin, and the calls below them.
    fn bands_top(&self) -> f32 {
        self.ruler + self.row * self.shown as f32
    }

    fn calls_top(&self) -> f32 {
        self.bands_top() + BAND * f32::from(self.bands)
    }

    /// The hart whose band is at a height.
    fn hart_at(&self, y: f32) -> Option<u8> {
        let band = ((y - self.bands_top()) / BAND).floor();
        (0. ..f32::from(self.bands))
            .contains(&band)
            .then_some(band as u8)
    }

    /// Where a flag for a position stands.
    fn flag(&self) -> f32 {
        match self.open() {
            true => 2.,
            false => (CLOSED - 17.) / 2.,
        }
    }
}

/// Runs in the order of their tree, each before its branches, with how many
/// runs it is away from one that is no branch.
pub(super) fn tree<C: Shown>(runs: &[Run<C>]) -> Vec<(&Run<C>, usize)> {
    let children = |parent: Option<RunId>| {
        let of = move |run: &&Run<C>| run.parent.map(|(id, _)| id) == parent;
        runs.iter().filter(of).collect::<Vec<_>>()
    };
    let mut open: Vec<_> = children(None).into_iter().map(|run| (run, 0)).collect();
    open.reverse();
    let mut order = vec![];
    while let Some((run, depth)) = open.pop() {
        let branches = children(Some(run.id)).into_iter().rev();
        open.extend(branches.map(|branch| (branch, depth + 1)));
        order.push((run, depth));
    }
    order
}

/// How a run came about: what was tried, and where.
fn beginning<C: Shown>(w: &View<C>, run: &Run<C>) -> String {
    match (&run.change, run.parent) {
        (Some(change), Some((_, at))) => format!("{} at {}", w.describe(change), count(at)),
        (_, Some((_, at))) => format!("from {}", count(at)),
        _ => String::new(),
    }
}

/// How a run ended, if it has.
fn ending<C: Shown>(run: &Run<C>) -> Option<(Tone, String)> {
    match &run.status {
        Status::Halted(0) => Some((OK, "exit 0".into())),
        Status::Halted(code) => Some((ERROR, format!("exit {}", *code as i32))),
        Status::Fault { .. } => Some((ERROR, "fault".into())),
        _ => None,
    }
}

/// All the paint closure needs, detached from the view.
struct Scene<C: Shown> {
    runs: Vec<Run<C>>,
    /// The present run, which need not be in sight.
    run: Run<C>,
    present: RunId,
    /// Present position, which the recording may lag behind.
    now: u64,
    past: Option<u64>,
    view: Viewport,
    tints: Rc<HashMap<u64, Tint>>,
    symbols: Arc<lemu::Symbols>,
    names: Rc<Names>,
    /// The hart whose calls are shown.
    hart: u8,
    /// Calls that are laid out.
    survey: Option<Arc<Survey<C>>>,
    rows: Rows,
    /// Steps that write the selected location.
    writes: Vec<u64>,
    /// Where the pointer is over the plot, and what is there.
    hover: Option<(f32, f32, u64, String)>,
    /// The stretch of time being chosen on the ruler.
    range: Option<(f64, f64)>,
}

impl<C: Shown> Studio<C> {
    pub(super) fn timeline_height(&self, time: Time) -> f32 {
        self.rows(time).height()
    }

    fn rows(&self, time: Time) -> Rows {
        let closed = Rows {
            ruler: 0.,
            row: CLOSED,
            first: 0,
            shown: 1,
            bands: 0,
            calls: 0.,
            lane: CALL,
            least: 0.,
        };
        let Some(w) = &self.workspace else {
            return closed;
        };
        let order = tree(&w.frame.runs);
        let present = |(run, _): &(&Run<C>, usize)| run.id == w.frame.run;
        let at = order.iter().position(present).unwrap_or(0);
        let open = match time {
            Time::Main => self.layout.history_open && !self.layout.history_floats(),
            Time::Own => true,
        };
        if !open {
            return Rows {
                first: at,
                ..closed
            };
        }
        // A height that somebody chose, or that the history is given, is the
        // height it has. Otherwise it is no higher than what it shows.
        let (wanted, fits) = match time {
            Time::Own => (self.own_history, false),
            Time::Main if self.layout.history_large() => (self.history_room, false),
            Time::Main => match self.layout.history() {
                Some(chosen) => (chosen.min(self.history_limit), false),
                None => (HISTORY.min(self.history_limit), true),
            },
        };
        let room = wanted - RULER - 6.;
        let deepest = w.any_survey().map_or(0, |survey| survey.trace.max_depth());
        let least = if deepest > 0 { CALLS } else { 0. };
        // Which hart did what comes before what it called, but not before what
        // the run is.
        let harts = w.state().harts();
        let bands = match harts > 1 && room >= ROW + BAND * f32::from(harts) {
            true => harts,
            false => 0,
        };
        let banded = BAND * f32::from(bands);
        let shown = (((room - least - banded) / ROW) as usize).clamp(1, order.len());
        let lanes = (deepest + 1) as f32;
        let calls = match deepest {
            // Programs without calls get no empty room for them.
            0 => 0.,
            _ if bands > 0 && room - ROW * shown as f32 - banded < CALLS => {
                let left = room - ROW * shown as f32 - banded;
                if left < CALL { 0. } else { left }
            }
            // The deepest call is as much as anybody can want to see. Where
            // there is more room, calls are higher and easier to read.
            _ => {
                let most = (lanes * if fits { CALL } else { LANE }).max(CALLS);
                (room - ROW * shown as f32 - banded).clamp(CALLS, most)
            }
        };
        let lane = (calls / lanes).clamp(CALL, LANE);
        // Rows stay where they were scrolled to, but the present comes into
        // sight when it is another run or when there is room for another
        // number of rows.
        let mut first = w.history_top.get().min(order.len() - shown);
        let drawn = Some((w.frame.run, shown));
        if w.history_run.replace(drawn) != drawn {
            first = first.clamp((at + 1).saturating_sub(shown), at);
        }
        w.history_top.set(first);
        Rows {
            ruler: RULER,
            row: ROW,
            first,
            shown,
            bands,
            calls,
            lane,
            // How runs differ takes the height that was asked for. One run
            // alone has less to say, unless the height was chosen.
            least: match (fits, order.len()) {
                (true, 1) => OPEN.min(wanted),
                _ => wanted,
            },
        }
    }

    /// The window of the history: a line that moves it, and the history.
    pub(super) fn history_window(&self, round: bool, cx: &mut Context<Self>) -> Div {
        let press = |_: &MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        let strip = row()
            .h(px(workbench::TABS))
            .flex_shrink_0()
            .pl_3()
            .pr(px(6.))
            .bg(rgb(PANEL))
            .when(round, |s| s.rounded_t(frame::RADIUS))
            .border_b_1()
            .border_color(rgb(LINE))
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .child(text("History", TEXT).font_weight(FontWeight::MEDIUM))
            .child(div().flex_1())
            .child(
                small_tool("dock-history", "dock")
                    .debug_selector(|| "dock-history".into())
                    .tooltip(tip("Put the history back into the main window", ""))
                    .on_mouse_down(MouseButton::Left, press)
                    .on_click(cx.listener(|this, _, _, cx| this.dock(Away::History, cx))),
            );
        // No background of its own: square, it would show past the round
        // corners of the window, whose page already has the colour.
        column()
            .size_full()
            .child(strip)
            .children(self.timeline(Time::Own, cx))
    }

    /// What the mouse does with time where the pointer is on it in the main
    /// window, if it is.
    pub(super) fn time_hints(&self) -> Option<Vec<(String, &'static str)>> {
        let (Time::Main, at) = self.hover? else {
            return None;
        };
        let w = self.workspace.as_ref()?;
        let top = w.timeline_bounds[Time::Main as usize].get().origin.y;
        let rows = self.rows(Time::Main);
        let y = f32::from(at.y - top) - rows.ruler;
        let order = tree(&w.frame.runs);
        let row = (y.max(0.) / rows.row) as usize;
        let under = order.iter().skip(rows.first).take(rows.shown).nth(row);
        let other = rows.open() && under.is_some_and(|(run, _)| run.id != w.frame.run);
        let press = match rows.hart_at(y + rows.ruler) {
            Some(hart) if hart != w.hart() => "go there and look at this hart",
            _ if other => "make this run the present",
            _ => "go there",
        };
        let words: &[(&str, &'static str)] = match rows.open() && y < 0. {
            true => &[
                ("Drag", "show a stretch"),
                ("Click", "go there"),
                ("Double-click", "show all"),
            ],
            false => &[
                ("Click", press),
                ("Wheel", "zoom here"),
                (ZOOM_PLAYHEAD, "zoom around the playhead"),
            ],
        };
        Some(
            words
                .iter()
                .map(|(how, what)| (how.to_string(), *what))
                .collect(),
        )
    }

    /// What can be done with the history, from its title or its pane.
    fn history_menu(&self, time: Time) -> Vec<(SharedString, Do)> {
        match time {
            Time::Own => vec![("Put it back into the main window".into(), Do::DockHistory)],
            Time::Main => vec![
                ("Move to a window of its own".into(), Do::FloatHistory),
                (
                    match self.layout.history_large() {
                        true => "Give it its place back".into(),
                        false => "Give it the window".into(),
                    },
                    Do::LargeHistory,
                ),
                (
                    "Fold the history away".into(),
                    Do::Act(Action::ToggleTimeline),
                ),
            ],
        }
    }

    pub(super) fn timeline(&self, time: Time, cx: &mut Context<Self>) -> Option<Div> {
        let w = &self.workspace.as_ref()?.view();
        let rows = self.rows(time);
        let order = tree(&w.frame.runs);
        let shown: Vec<_> = order.iter().skip(rows.first).take(rows.shown).collect();
        let hover = self
            .hover
            .filter(|(at, _)| *at == time && self.time_drag.is_none())
            .and_then(|(_, at)| {
                let x = self.plot_x(w, time, at);
                let position = self.position_at(w, time, x)?;
                let y = f32::from(at.y - w.timeline_bounds[time as usize].get().origin.y);
                if let Some(call) = self.call_under(w, time, at, position) {
                    return Some((x, y, position, call));
                }
                if let Some(hart) = rows.hart_at(y) {
                    return Some((x, y, position, turn_at(w, hart, position)));
                }
                // Between two samples, nobody knows without looking.
                let points = w.run().samples.points();
                let known = points.binary_search_by_key(&position, |point| point.0);
                let place = known.map_or(String::new(), |i| w.label_at(position, points[i].1));
                Some((x, y, position, place))
            });
        let scene = Scene {
            runs: shown.iter().map(|(run, _)| (*run).clone()).collect(),
            present: w.frame.run,
            now: w.frame.state.position(),
            past: w.is_past().then(|| w.state().position()),
            view: w.view,
            tints: w.tints.clone(),
            symbols: w.symbols.clone(),
            names: w.names.clone(),
            hart: w.hart(),
            writes: match (w.any_survey(), w.selection) {
                (Some(survey), Some(location)) => survey.trace.writes(location),
                _ => vec![],
            },
            survey: w.any_survey().cloned(),
            rows,
            hover,
            run: w.run().clone(),
            range: match self.time_drag {
                Some((at, Drag::Range { from, to })) if at == time => Some((from, to)),
                _ => None,
            },
        };
        let bounds = w.timeline_bounds[time as usize].clone();
        let studio = cx.weak_entity();
        let name = match time {
            Time::Main => "timeline",
            Time::Own => "own-timeline",
        };
        let plot = div()
            .id(name)
            .debug_selector(move || name.into())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e, window, cx| this.press_time(time, e, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, e: &MouseDownEvent, _, _| {
                    let x = f32::from(e.position.x);
                    this.time_drag = Some((time, Drag::Pan { x }));
                }),
            )
            .on_scroll(cx.listener(move |this, e, _, cx| this.wheel(time, e, cx)))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if !inside && this.hover.is_some_and(|(at, _)| at == time) {
                    this.hover = None;
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                this.hover = Some((time, e.position));
                cx.notify();
            }))
            .relative()
            // The ruler is dragged along to choose a stretch of time.
            .when(rows.open(), |s| {
                s.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(px(RULER))
                        .cursor(CursorStyle::ResizeLeftRight),
                )
            })
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    move |b, (), window, cx| {
                        // Drags continue when the pointer leaves the timeline.
                        window.on_mouse_event({
                            let studio = studio.clone();
                            move |e: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    let drag = |this: &mut Self, cx: &mut Context<Self>| {
                                        this.drag_time(time, e, cx);
                                    };
                                    studio.update(cx, drag).ok();
                                }
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                studio
                                    .update(cx, |this, cx| this.end_time_drag(time, cx))
                                    .ok();
                            }
                        });
                        scene.paint(b, window, cx);
                    },
                )
                .size_full(),
            );
        let mut names = column().w(px(GUTTER)).flex_shrink_0().h_full();
        if rows.open() {
            names = names.child(self.history_title(time, cx));
        }
        for (run, depth) in &shown {
            names = names.child(self.run_name(w, run, *depth, rows, cx));
        }
        for hart in 0..rows.bands {
            names = names.child(self.hart_name(w, hart, cx));
        }
        if rows.calls >= CALL {
            let whose = match w.has_harts() {
                true => format!("Calls of hart {}", w.hart()),
                false => "Calls".into(),
            };
            let calls = text(whose, FAINT).text_size(px(11.5));
            names = names.child(row().h(px(rows.lane)).pl(px(26.)).child(calls));
        }
        // More runs than rows: the wheel moves through them.
        if rows.open() && order.len() > rows.shown {
            let hidden = order.len() - rows.shown;
            names = names.on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                let Some(w) = &this.workspace else { return };
                let by = f32::from(e.delta.pixel_delta(px(ROW)).y);
                let top = w.history_top.get();
                let top = match by {
                    by if by < 0. => (top + 1).min(hidden),
                    by if by > 0. => top.saturating_sub(1),
                    _ => top,
                };
                w.history_top.set(top);
                cx.notify();
            }));
        }
        let rest = match rows.open() {
            true => self.history_pane(w, time, cx),
            false => self.time_tail(w, time, cx).h_full().px_1(),
        };
        let resizable = time == Time::Main && rows.open() && !self.layout.history_large();
        Some(
            div()
                .relative()
                .flex()
                .flex_shrink_0()
                .w_full()
                .h(px(rows.height()))
                .when(time == Time::Main, |s| s.border_t_1())
                .border_color(rgb(LINE))
                .child(names)
                .child(plot)
                .child(rest)
                .when(resizable, |s| {
                    s.child(self.split_handle(Split::History, cx))
                }),
        )
    }

    /// The row above the names of the runs, level with the ruler, with the
    /// menu of the history. In the main window it names the history and is
    /// dragged out of the window like a tab; in its own window the strip
    /// above already names it.
    fn history_title(&self, time: Time, cx: &mut Context<Self>) -> Stateful<Div> {
        let studio = cx.weak_entity();
        let main = time == Time::Main;
        // As a tab names a panel, with dots that say that it can be dragged.
        row()
            .id(("history-title", time as usize))
            .debug_selector(|| "history-title".into())
            .h(px(RULER))
            .flex_shrink_0()
            .pl(px(6.))
            .pr_3()
            .gap(px(6.))
            .when(main, |s| {
                s.child(grip())
                    .child(text("History", TEXT).font_weight(FontWeight::MEDIUM))
                    .cursor_grab()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        this.point_at(workbench::Pointing::HistoryTitle, *inside, cx);
                    }))
                    .on_drag(DraggedHistory, move |_, grab, window, cx| {
                        let begin = |this: &mut Studio<C>, cx: &mut Context<Studio<C>>| {
                            this.history_drag = true;
                            cx.notify();
                        };
                        studio.update(cx, begin).ok();
                        cx.new(|_| Ghost::new("History", grab, window))
                    })
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_menu(e.position, this.history_menu(time), cx);
                }),
            )
    }

    /// The name of a run beside its bar. In the history it makes the run the
    /// present; folded away, it opens the history.
    fn run_name(
        &self,
        w: &View<C>,
        run: &Run<C>,
        depth: usize,
        rows: Rows,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = run.id;
        let present = id == w.frame.run;
        let open = rows.open();
        let several = w.frame.runs.len() > 1;
        let others = (!open && several).then(|| {
            let more = w.frame.runs.len() - 1;
            text(format!("+{more}"), FAINT)
                .text_size(px(11.))
                .flex_shrink_0()
        });
        let hint = tip(
            actions::entry(Action::ToggleTimeline).title,
            actions::shortcut(Action::ToggleTimeline),
        );
        row()
            .id(("run-name", id))
            .debug_selector(move || format!("run-{id}"))
            .relative()
            .h(px(rows.row))
            .flex_shrink_0()
            // Branches stand further in than what they came from.
            .pl(px(12. + 10. * depth.min(4) as f32))
            .pr_2()
            .gap(px(7.))
            .cursor_pointer()
            .when(open && present && several, |s| {
                s.bg(rgb(SELECTED)).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .bg(run_color(id)),
                )
            })
            .hover(|s| s.bg(rgb(HOVER)))
            // In the history, a name says what its run tried. Nothing is said
            // over the menu of the row, which stands in the same place.
            .when(self.context.is_none(), |s| {
                let how = beginning(w, run);
                match open {
                    false => s.tooltip(hint),
                    true if !how.is_empty() => s.tooltip(tip(how, String::new())),
                    true => s,
                }
            })
            .child(
                div()
                    .size(px(7.))
                    .flex_shrink_0()
                    .rounded(px(2.))
                    .bg(run_color(id)),
            )
            .child(
                text(run.name.clone(), if present { TEXT } else { MUTED })
                    .font_weight(FontWeight::MEDIUM)
                    .truncate(),
            )
            .children(
                ending(run).map(|(tone, end)| text(end, tone).text_size(px(11.)).flex_shrink_0()),
            )
            .children(others)
            .on_click(cx.listener(move |this, _, _, cx| {
                match &mut this.workspace {
                    _ if !open => this.act(Action::ToggleTimeline, cx),
                    Some(w) if id != w.frame.run => w.leave_run(Command::Switch(id)),
                    _ => {}
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let act = |action: Action| {
                        let title = actions::entry(action).title;
                        (title.into(), Do::Act(action))
                    };
                    let items = match present {
                        false => vec![("Make this run the present".into(), Do::Switch(id))],
                        true => {
                            use Action::*;
                            let possible = [RenameRun, Branch, Compare, DiscardRun];
                            let possible = possible.into_iter().filter(|action| this.can(*action));
                            possible.map(act).collect()
                        }
                    };
                    this.open_menu(e.position, items, cx);
                }),
            )
    }

    /// The name of a hart beside its band, with the function that it is in.
    fn hart_name(&self, w: &View<C>, hart: u8, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = hart == w.hart();
        let place = code::place_of(w, hart).map(str::to_owned);
        row()
            .id(("band", usize::from(hart)))
            .debug_selector(move || format!("band-{hart}"))
            .h(px(BAND))
            .flex_shrink_0()
            .pl(px(26.))
            .pr_2()
            .gap(px(6.))
            .cursor_pointer()
            .text_size(px(10.5))
            .line_height(px(BAND))
            .hover(|s| s.bg(rgb(HOVER)))
            .child(text(format!("Hart {hart}"), if on { TEXT } else { MUTED }).flex_shrink_0())
            .children(place.map(|place| text(place, FAINT).min_w_0().truncate()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(w) = &mut this.workspace {
                    w.look_at_hart(hart);
                }
                cx.notify();
            }))
    }

    /// Where time is, and what leads elsewhere in it.
    fn time_tail(&self, w: &View<C>, time: Time, cx: &mut Context<Self>) -> Div {
        // In the main window, a button folds or opens the history, or brings
        // the window of the history to the front.
        let open = self.layout.history_open && !self.layout.history_floats();
        let large = self.layout.history_large();
        let (at, now) = (w.state().position(), w.frame.state.position());
        let go = actions::entry(Action::GoToStep);
        let fold = actions::entry(Action::ToggleTimeline);
        row()
            .flex_shrink_0()
            .gap_1()
            .child(
                row()
                    .id("go-to-step")
                    .debug_selector(|| "go-to-step".into())
                    .h(px(20.))
                    .px(px(6.))
                    .gap_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .hover(|s| s.bg(rgb(RAISED)))
                    .tooltip(tip(go.title, actions::shortcut(Action::GoToStep)))
                    .on_click(cx.listener(|this, _, _, cx| this.act(Action::GoToStep, cx)))
                    .when(w.is_past(), |s| {
                        s.child(text(count(at), CHANGED)).child(text("of", FAINT))
                    })
                    .child(text(count(now), MUTED)),
            )
            .child(self.tool(Action::Branch, "branch", cx).size(px(22.)))
            .when(time == Time::Main && open, |s| {
                s.child(
                    small_tool("large-history", if large { "restore" } else { "maximize" })
                        .debug_selector(|| "large-history".into())
                        .tooltip(tip(
                            match large {
                                true => "Give the panels their place back",
                                false => "Give the history the window",
                            },
                            "",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.layout.maximize_history();
                            this.keep_layout();
                            cx.notify();
                        })),
                )
            })
            .when(time == Time::Main, |s| {
                s.child(
                    small_tool("history", if open { "down" } else { "up" })
                        .debug_selector(|| "history".into())
                        .tooltip(tip(fold.title, actions::shortcut(Action::ToggleTimeline)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.act(Action::ToggleTimeline, cx);
                        })),
                )
            })
    }

    /// What the history says about the present run: how it came about, what
    /// can be done with it, and how it differs from another one.
    fn history_pane(&self, w: &View<C>, time: Time, cx: &mut Context<Self>) -> Div {
        let run = w.run();
        let how = beginning(w, run);
        let name = row()
            .gap_2()
            .child(
                div()
                    .size(px(7.))
                    .flex_shrink_0()
                    .rounded(px(2.))
                    .bg(run_color(run.id)),
            )
            .child(
                text(run.name.clone(), TEXT)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_shrink_0(),
            )
            .child(text(how, FAINT).flex_1().min_w_0().truncate());
        let later = run.parent.and_then(|_| self.later_input(run, cx));
        let can = |action: Action| self.can(action);
        let buttons = row()
            .pt_1()
            .gap_1()
            .flex_wrap()
            .child(self.button(Action::RenameRun, "Rename", cx))
            .when(can(Action::Compare), |s| {
                s.child(self.button(Action::Compare, "Compare", cx))
            })
            .when(can(Action::DiscardRun), |s| {
                s.child(self.button(Action::DiscardRun, "Discard", cx))
            });
        let about = column()
            .px_3()
            .pb_2()
            .gap_1()
            .child(name)
            .children(later)
            .child(buttons);
        let mut parts = vec![about];
        if let Some(comparison) = self.comparison(w, cx) {
            if self.details.reveals_comparison.take() {
                self.details.pane.scroll_to_top_of_item(parts.len());
            }
            parts.push(comparison);
        }
        column()
            .w(px(PANE))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .h(px(RULER + 4.))
                    .flex_shrink_0()
                    .pl_3()
                    .pr_1()
                    .child(text("This run", MUTED).font_weight(FontWeight::MEDIUM))
                    .child(div().flex_1())
                    .child(self.time_tail(w, time, cx)),
            )
            .child(
                column()
                    .relative()
                    .flex_1()
                    .child(
                        div()
                            .id("history-pane")
                            .debug_selector(|| "history-pane".into())
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.details.pane)
                            .children(parts),
                    )
                    .child(scrollbar(
                        "history",
                        self.details.pane.clone(),
                        self.grip.clone(),
                    )),
            )
    }

    /// The call under the pointer, by name and length.
    fn call_under(
        &self,
        w: &View<C>,
        time: Time,
        at: Point<Pixels>,
        position: u64,
    ) -> Option<String> {
        let trace = &w.any_survey()?.trace;
        let rows = self.rows(time);
        let origin = w.timeline_bounds[time as usize].get().origin;
        let top = f32::from(origin.y) + rows.calls_top();
        let y = f32::from(at.y) - top;
        if !(0. ..rows.calls).contains(&y) || !(trace.begin()..trace.end()).contains(&position) {
            return None;
        }
        let depth = outermost(trace, w.hart(), w.view) + (y / rows.lane) as usize;
        let stack = trace.call_stack_of(w.hart(), position);
        let frame = stack.get(depth)?;
        let steps = count(frame.end - frame.start);
        let name = w.names.function(w.run().life, w.hart(), frame);
        let name = name.unwrap_or_else(|| trace.function_name(frame.func));
        Some(format!("{name}, {steps} steps"))
    }

    fn plot_x(&self, w: &Workspace<C>, time: Time, at: Point<Pixels>) -> f32 {
        f32::from(at.x - w.timeline_bounds[time as usize].get().origin.x)
    }

    fn position_at(&self, w: &Workspace<C>, time: Time, x: f32) -> Option<u64> {
        let width = plot_width(f32::from(w.timeline_bounds[time as usize].get().size.width));
        let at = w.view.at(x, width);
        (0. ..=width)
            .contains(&x)
            .then_some(at.max(0.).round() as u64)
            .filter(|&at| at <= w.longest())
    }

    /// The position to show for a pointer, drawn to marks close to it.
    fn scrub(&self, w: &Workspace<C>, time: Time, x: f32) -> u64 {
        let width = plot_width(f32::from(w.timeline_bounds[time as usize].get().size.width));
        let at = w.view.at(x.clamp(0., width), width).max(0.).round() as u64;
        let run = w.run();
        if w.view.step_width(width) < SNAP {
            let events = run.recording.events().iter().map(|e| e.0);
            let forks = w.frame.runs.iter().filter_map(|r| Some(r.parent?.1));
            let marks = events.chain(forks).chain([w.end(), run.recording.start()]);
            let near = marks
                .map(|mark| (mark, (w.view.x(mark as f64, width) - x).abs()))
                .filter(|(_, distance)| *distance <= SNAP)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((mark, _)) = near {
                return mark;
            }
        }
        at
    }

    fn press_time(
        &mut self,
        time: Time,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The keyboard stays in the window that was pressed in.
        if time == Time::Main {
            self.focus.focus(window, cx);
        }
        self.release_keys();
        self.typing = Typing::Commands;
        self.message = None;
        let rows = self.rows(time);
        let Some(w) = &mut self.workspace else { return };
        let bounds = w.timeline_bounds[time as usize].get();
        let origin = bounds.origin;
        let y = f32::from(e.position.y - origin.y) - rows.ruler;
        // On the ruler, a press goes to its place when it is let go, a drag
        // chooses a stretch of time to show, and pressing twice shows all.
        if rows.open() && y < 0. {
            if e.click_count == 2 {
                w.show_all();
                self.time_drag = None;
            } else {
                let width = plot_width(f32::from(bounds.size.width));
                let at = ruler_position(w, f32::from(e.position.x - origin.x), width);
                let range = Drag::Range { from: at, to: at };
                self.time_drag = Some((time, range));
            }
            return cx.notify();
        }
        if rows.open() && y >= 0. {
            let order = tree(&w.frame.runs);
            let row = (y / rows.row) as usize;
            let under = order.iter().skip(rows.first).take(rows.shown).nth(row);
            let under = under.map(|(run, _)| run.id);
            if let Some(id) = under.filter(|&id| id != w.frame.run) {
                // One press chooses the run, the next one a place in it.
                w.leave_run(Command::Switch(id));
                return;
            }
        }
        if let Some(hart) = rows.hart_at(y + rows.ruler) {
            w.look_at_hart(hart);
        }
        w.leave_mark();
        self.time_drag = Some((time, Drag::Playhead));
        self.seek(time, f32::from(e.position.x - origin.x), cx);
    }

    fn seek(&mut self, time: Time, x: f32, cx: &mut Context<Self>) {
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return;
        };
        let position = self.scrub(w, time, x);
        if let Some(w) = &mut self.workspace
            && position != w.wanted()
        {
            w.look_at(position);
            cx.notify();
        }
    }

    fn drag_time(&mut self, time: Time, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((at, drag)) = self.time_drag else {
            return;
        };
        if at != time {
            return;
        }
        if e.pressed_button.is_none() {
            self.time_drag = None;
            return cx.notify();
        }
        let Some(w) = &mut self.workspace else { return };
        let bounds = w.timeline_bounds[time as usize].get();
        let width = plot_width(f32::from(bounds.size.width));
        match drag {
            Drag::Range { from, .. } => {
                let x = f32::from(e.position.x - bounds.origin.x);
                let to = ruler_position(w, x, width);
                self.time_drag = Some((time, Drag::Range { from, to }));
                cx.notify();
            }
            Drag::Playhead => {
                let x = f32::from(e.position.x - bounds.origin.x);
                // Dragging past an edge scrolls time under the pointer.
                let over = if x < 0. { x } else { (x - width).max(0.) };
                if over != 0. && !w.shows_all {
                    w.set_view(w.view.panned(over * 0.15, width, w.longest()));
                }
                self.seek(time, x, cx);
            }
            Drag::Pan { x: from } => {
                let x = f32::from(e.position.x);
                w.set_view(w.view.panned(from - x, width, w.longest()));
                self.time_drag = Some((time, Drag::Pan { x }));
                cx.notify();
            }
        }
    }

    /// Lets go of what was dragged on time. A stretch of time chosen on the
    /// ruler is shown; one too short to be a stretch was a press there.
    fn end_time_drag(&mut self, time: Time, cx: &mut Context<Self>) {
        let Some((at, drag)) = self.time_drag.filter(|(at, _)| *at == time) else {
            return;
        };
        self.time_drag = None;
        cx.notify();
        let Drag::Range { from, to } = drag else {
            return;
        };
        let Some(w) = &mut self.workspace else { return };
        let width = plot_width(f32::from(w.timeline_bounds[at as usize].get().size.width));
        let (a, b) = (w.view.x(from, width), w.view.x(to, width));
        if (a - b).abs() >= STRETCH {
            w.set_view(Viewport::between(from, to, w.longest()));
        } else {
            w.leave_mark();
            self.seek(time, a, cx);
        }
    }

    fn wheel(&mut self, time: Time, e: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(w) = &mut self.workspace else { return };
        let delta = e.delta.pixel_delta(px(40.));
        let (mut dx, mut dy) = (f32::from(delta.x), f32::from(delta.y));
        if e.modifiers.shift && dx == 0. {
            (dx, dy) = (dy, 0.);
        }
        let bounds = w.timeline_bounds[time as usize].get();
        let x = f32::from(e.position.x - bounds.origin.x);
        let (width, longest) = (plot_width(f32::from(bounds.size.width)), w.longest());
        // One axis at a time: trackpads rarely move along just one.
        w.set_view(if dx.abs() > dy.abs() {
            w.view.panned(-dx, width, longest)
        } else {
            let factor = (-f64::from(dy) * 0.006).exp();
            // With the key that commands take, around the playhead wherever
            // the pointer is: a place is pressed once, then zoomed into.
            // Otherwise around the pointer, and the beginning and the present,
            // where time is zoomed into most, draw it to them.
            let x = match secondary(e.modifiers) {
                true => w.playhead_x(width),
                false => {
                    let edges = [0, w.frame.state.position()];
                    w.view.anchor(x.clamp(0., width), width, &edges, EDGE)
                }
            };
            w.view.zoomed(factor, x, width, longest)
        });
        cx.notify();
    }
}

/// The first depth worth showing. Calls that fill nearly the whole view say
/// little about it.
fn outermost<C: Shown>(trace: &Trace<C>, hart: u8, view: Viewport) -> usize {
    let clip = |at: f64| (at.max(0.) as u64).clamp(trace.begin(), trace.end());
    let (from, to) = (clip(view.start), clip(view.end()));
    let fills = |frame: &&Frame| {
        let shared = frame.end.min(to).saturating_sub(frame.start.max(from));
        shared * 20 >= (to - from) * 19
    };
    let around = trace.call_stack_of(hart, from + (to - from) / 2);
    let through = around.iter().take_while(fills).count();
    // The innermost of them stays, to tell what all this is a part of.
    through.saturating_sub(1)
}

/// What a hart did at a position, as far as that is known without a search.
fn turn_at<C: Shown>(w: &View<C>, hart: u8, position: u64) -> String {
    let survey = w.any_survey().filter(|survey| {
        let trace = &survey.trace;
        (trace.begin()..trace.end()).contains(&position)
    });
    let Some(survey) = survey else {
        return format!("hart {hart}");
    };
    let stack = survey.trace.call_stack_of(hart, position);
    let name = stack.last().map(|call| {
        let known = w.names.function(survey.life, hart, call);
        known.unwrap_or_else(|| survey.trace.function_name(call.func))
    });
    let place = name.map_or(String::new(), |name| format!(" in {name}"));
    match survey.turns.next(hart, position) == Some(position) {
        true => format!("hart {hart}{place}"),
        false => format!("hart {hart} waits{place}"),
    }
}

/// Drawing in coordinates relative to a corner.
struct Pen<'a> {
    window: &'a mut Window,
    cx: &'a mut App,
    x: f32,
    y: f32,
}

impl Pen<'_> {
    fn bounds(&self, x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        bounds(point(px(self.x + x), px(self.y + y)), size(px(w), px(h)))
    }

    fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, color: impl Into<Hsla>) {
        let area = self.bounds(x, y, w, h);
        self.window.paint_quad(fill(area, color.into()));
    }

    fn rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: impl Into<Hsla>) {
        let area = self.bounds(x, y, w, h);
        self.window
            .paint_quad(fill(area, color.into()).corner_radii(px(r)));
    }

    /// Draws text centred on a line of height `h`, shortened to `max`.
    /// Returns the width used.
    fn text(&mut self, content: &str, x: f32, y: f32, h: f32, style: Label) -> f32 {
        let shape = |window: &Window, content: &str| {
            let run = TextRun {
                len: content.len(),
                font: Font {
                    weight: style.weight,
                    ..font(SANS)
                },
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(content.to_owned().into(), px(style.size), &[run], None)
        };
        let mut line = shape(self.window, content);
        if f32::from(line.width()) > style.max {
            let fits = line.closest_index_for_x(px(style.max - style.size * 0.8));
            if fits < 5 {
                return 0.;
            }
            let mut end = fits;
            while !content.is_char_boundary(end) {
                end -= 1;
            }
            line = shape(self.window, &format!("{}…", &content[..end]));
        }
        let origin = point(px(self.x + x), px(self.y + y));
        line.paint(origin, px(h), TextAlign::Left, None, self.window, self.cx)
            .ok();
        f32::from(line.width())
    }
}

#[derive(Clone, Copy)]
struct Label {
    color: Hsla,
    size: f32,
    max: f32,
    weight: FontWeight,
}

fn label(color: impl Into<Hsla>, size: f32, max: f32) -> Label {
    Label {
        color: color.into(),
        size,
        max,
        weight: FontWeight::NORMAL,
    }
}

impl Label {
    fn medium(self) -> Self {
        Self {
            weight: FontWeight::MEDIUM,
            ..self
        }
    }
}

impl<C: Shown> Scene<C> {
    fn paint(self, area: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let width = plot_width(f32::from(area.size.width));
        let height = f32::from(area.size.height);
        let rows = self.rows;
        let mut pen = Pen {
            window,
            cx,
            x: f32::from(area.origin.x),
            y: f32::from(area.origin.y),
        };
        if rows.open() {
            self.paint_ruler(&mut pen, width, height);
        }
        let plot = ContentMask {
            bounds: pen.bounds(0., 0., width + RIGHT, height),
        };
        let (x, y) = (pen.x, pen.y);
        pen.window.with_content_mask(Some(plot), |window| {
            let mut pen = Pen {
                window,
                cx: pen.cx,
                x,
                y,
            };
            for (i, run) in self.runs.iter().enumerate() {
                self.paint_run(run, rows.ruler + i as f32 * rows.row, &mut pen, width);
            }
            self.paint_bands(&mut pen, width);
            if let Some(survey) = &self.survey {
                self.paint_calls(survey, rows.calls_top(), &mut pen, width);
            }
        });
        self.paint_playhead(&mut pen, width, height);
        self.paint_range(&mut pen, width, height);
        self.paint_hover(&mut pen, width, height);
    }

    /// The stretch of time being chosen, and where it begins and ends. It
    /// stands over the flag of the playhead while it is dragged.
    fn paint_range(&self, pen: &mut Pen, width: f32, height: f32) {
        let Some((from, to)) = self.range else { return };
        let (low, high) = (from.min(to), from.max(to));
        let a = self.view.x(low, width).max(0.);
        let b = self.view.x(high, width).min(width);
        if b - a < STRETCH {
            return;
        }
        pen.window.paint_layer(|_| ());
        pen.fill(a, 0., b - a, height, shade(ACCENT, 0x22));
        pen.fill(a, 0., 1., height, rgb(ACCENT));
        pen.fill(b - 1., 0., 1., height, rgb(ACCENT));
        let (low, high) = (low.round() as u64, high.round() as u64);
        let text = format!("{} – {}", count(low), count(high));
        let w = text.chars().count() as f32 * 6.6 + 12.;
        let at = ((a + b - w) / 2.).clamp(0., (width + RIGHT - w).max(0.));
        let y = self.rows.flag();
        pen.rounded(at, y, w, 17., 4., rgb(ACCENT_BG));
        pen.text(&text, at + 6., y, 17., label(rgb(ACCENT), 11., w).medium());
    }

    fn end(&self, run: &Run<C>) -> u64 {
        let recorded = run.recording.end();
        if run.id == self.present {
            recorded.max(self.now)
        } else {
            recorded
        }
    }

    fn paint_ruler(&self, pen: &mut Pen, width: f32, height: f32) {
        let every = tick(self.view.span, width);
        let mut at = (self.view.start / every as f64).ceil() as u64 * every;
        while at as f64 <= self.view.end() {
            let x = self.view.x(at as f64, width);
            pen.fill(x, 0., 1., 5., rgb(LINE));
            pen.fill(x, RULER, 1., height - RULER, shade(TEXT, 0x10));
            // A number cut off at the edge would read as another one, so
            // one that has no room is left out. No figure is wider than this.
            let number = short_count(at);
            if x + 5. + 7. * number.len() as f32 <= width + RIGHT {
                pen.text(&number, x + 5., 0., RULER, label(rgb(FAINT), 11., 90.));
            }
            at += every;
        }
    }

    fn paint_run(&self, run: &Run<C>, y: f32, pen: &mut Pen, width: f32) {
        let present = run.id == self.present;
        let top = y + (self.rows.row - BAR) / 2.;
        let from = self.view.x(run.recording.start() as f64, width).max(-2.);
        let end = self.view.x(self.end(run) as f64, width).min(width + RIGHT);
        if end <= from {
            return;
        }
        pen.rounded(from, top, end - from, BAR, 2., neutral_tint().fill());

        let points = run.samples.points();
        // How far a sample speaks for the steps after it: up to the next one,
        // but only a little if nobody knows what was in between.
        let reach = |i: usize| {
            let Some(next) = points.get(i + 1) else {
                return end.min(self.view.x(points[i].0 as f64, width) + SPEAKS);
            };
            let to = self.view.x(next.0 as f64, width);
            if next.0 == points[i].0 + 1 {
                to
            } else {
                to.min(self.view.x(points[i].0 as f64, width) + SPEAKS)
            }
        };
        // What a branch shares with its parent recedes: it is the same past.
        let fork = run.parent.map(|(_, at)| self.view.x(at as f64, width));
        let shared = fork.filter(|&fork| fork > from);
        let mut names = vec![];
        // One bar for as long as samples stay in one function.
        let mut i = points.partition_point(|(at, ..)| (*at as f64) < self.view.start);
        i = i.saturating_sub(1);
        while i < points.len() && (points[i].0 as f64) < self.view.end() {
            let function = |pc| self.symbols.function_at(pc).map(|f| f.addr);
            let this = function(points[i].1);
            let mut next = i + 1;
            let x = self.view.x(points[i].0 as f64, width).max(from);
            // One pixel shows one function.
            while next < points.len() {
                let there = self.view.x(points[next].0 as f64, width);
                let goes_on = function(points[next].1) == this && there <= reach(next - 1) + 0.01;
                if !goes_on && there >= x + 1. {
                    break;
                }
                next += 1;
            }
            let to = reach(next - 1);
            if let Some(tint) = this.and_then(|function| self.tints.get(&function)) {
                let strength = if present { 1. } else { 0.5 };
                pen.fill(
                    x,
                    top,
                    (to.min(end) - x).max(0.5),
                    BAR,
                    alpha(tint.fill(), strength),
                );
                // A name is written on one ground: the bar or what covers it.
                let (color, to) = match shared {
                    Some(fork) if x < fork => (rgb(FAINT).into(), to.min(fork)),
                    _ => (tint.text(), to),
                };
                let room = to.min(width) - x.max(0.) - 8.;
                if present
                    && room > 36.
                    && let Some(function) = self.symbols.function_at(points[i].1)
                {
                    let style = label(color, 10.5, room);
                    names.push((&function.name, x.max(0.) + 4., style));
                }
            }
            i = next;
        }
        if let Some(fork) = shared {
            pen.fill(from, top, fork - from, BAR, shade(PANEL, VEIL));
        }
        // Names come last, so that nothing covers them.
        for (name, x, style) in names {
            pen.text(name, x, top, BAR, style);
        }
        if let Some(fork) = fork {
            pen.fill(
                fork - 0.5,
                y + 2.,
                1.5,
                self.rows.row - 4.,
                run_color(run.id),
            );
        }

        // What came from outside, at most one mark for each pixel.
        let mut last = f32::MIN;
        for (at, event) in run.recording.events() {
            let x = self.view.x(*at as f64, width);
            if x < last + 1. || !(-1. ..=width).contains(&x) {
                continue;
            }
            last = x;
            let color = match event {
                Event::Input(_) => INPUT,
                Event::Edit(_) => CHANGED,
            };
            pen.fill(x, top + BAR, 1.5, 4., rgb(color));
        }

        if present {
            let mut last = f32::MIN;
            for &step in &self.writes {
                let x = self.view.x(step as f64, width);
                if x >= last + 1. && (-1. ..=width).contains(&x) {
                    last = x;
                    pen.fill(x, top - 4., 1.5, 4., rgb(ACCENT));
                }
            }
        }

        let tone = match &run.status {
            Status::Halted(0) => Some(OK),
            Status::Halted(_) | Status::Fault { .. } => Some(ERROR),
            _ => None,
        };
        if let Some(tone) = tone {
            pen.fill(end, top - 2., 2., BAR + 4., rgb(tone));
        }
    }

    /// The turns of each hart: all of them where the steps were surveyed, and
    /// elsewhere those that a sample met.
    fn paint_bands(&self, pen: &mut Pen, width: f32) {
        if self.rows.bands == 0 {
            return;
        }
        let run = &self.run;
        let bands = usize::from(self.rows.bands);
        let top = |hart: u8| self.rows.bands_top() + BAND * f32::from(hart) + 2.;
        let tone = |hart: u8| if hart == self.hart { ACCENT } else { MUTED };
        let x = |at: u64| self.view.x(at as f64, width).clamp(-1., width + RIGHT);
        let (from, to) = (x(run.recording.start()), x(self.end(run)));
        for hart in 0..self.rows.bands {
            pen.fill(from, top(hart) + BAND / 2. - 3., to - from, 1., rgb(LINE));
        }
        let known = self.survey.as_ref().map(|survey| &survey.trace);
        let known = known.map_or(0..0, |trace| trace.begin()..trace.end());
        // At most one mark for each pixel.
        let mut drawn = vec![f32::MIN; bands];
        let (first, last) = (
            self.view.start.max(0.) as u64,
            self.view.end().ceil() as u64,
        );
        let points = run.samples.points();
        let begin = points.partition_point(|point| point.0 < first);
        for &(at, _, hart) in points[begin..].iter().take_while(|point| point.0 <= last) {
            let drawn = &mut drawn[usize::from(hart)];
            if !known.contains(&at) && x(at) >= *drawn + 1. {
                pen.fill(x(at), top(hart), 1., BAND - 4., shade(tone(hart), 0x90));
                *drawn = x(at);
            }
        }
        let mut drawn = vec![f32::MIN; bands];
        let turns = self
            .survey
            .iter()
            .flat_map(|survey| survey.turns.between(first, last));
        for (start, end, hart) in turns {
            let drawn = &mut drawn[usize::from(hart)];
            let to = x(end).max(x(start) + 1.);
            let from = x(start).max(*drawn);
            if to > from {
                pen.fill(from, top(hart), to - from, BAND - 4., rgb(tone(hart)));
                *drawn = to;
            }
        }
    }

    fn paint_calls(&self, survey: &Survey<C>, top: f32, pen: &mut Pen, width: f32) {
        let trace = &survey.trace;
        let first = outermost(trace, self.hart, self.view);
        let lane = self.rows.lane;
        let lanes = (self.rows.calls / lane) as usize;
        // Higher calls have room for larger names.
        let size = (lane - 3.5).clamp(10.5, 12.);
        let x = |at: u64| self.view.x(at as f64, width).clamp(0., width);
        if x(trace.end()) - x(trace.begin()) < 24. {
            if lanes > 0 {
                let hint = "Zoom in on the playhead to see them";
                pen.text(hint, 4., top, CALL, label(rgb(FAINT), 11.5, width));
            }
            return;
        }
        let view = (self.view.start.max(0.) as u64, self.view.end() as u64);
        for depth in 0..lanes {
            let y = top + depth as f32 * lane;
            let mut drawn = f32::MIN;
            for frame in trace.frames(self.hart, first + depth) {
                if frame.end <= view.0 {
                    continue;
                }
                if frame.start > view.1 {
                    break;
                }
                let from = self.view.x(frame.start as f64, width).max(-2.);
                let to = self.view.x(frame.end as f64, width).min(width + RIGHT);
                // Calls too short to tell apart are drawn as one.
                if to < drawn + 1. {
                    continue;
                }
                let from = from.max(drawn);
                drawn = to.max(from + 1.);
                let tint = self.tints.get(&frame.func).copied();
                let tint = tint.unwrap_or_else(neutral_tint);
                // The gap keeps successive calls of one function apart.
                let extent = (drawn - from - 0.5).max(0.5);
                pen.fill(from, y, extent, lane - 1., tint.fill());
                let room = to.min(width) - from.max(0.) - 8.;
                if room > 30. {
                    let style = label(tint.text(), size, room);
                    let known = self.names.function(survey.life, self.hart, &frame);
                    let name = known.unwrap_or_else(|| trace.function_name(frame.func));
                    pen.text(&name, from.max(0.) + 4., y, lane - 1., style);
                }
            }
        }
    }

    /// The present is a line at the end of its run. The past is a flag wherever
    /// it is looked at, in the colour of the past.
    fn paint_playhead(&self, pen: &mut Pen, width: f32, height: f32) {
        let top = (self.rows.ruler - 4.).max(0.);
        let flag = self.rows.flag();
        let now = self.view.x(self.now as f64, width);
        if (0. ..=width + 1.).contains(&now) {
            let color = if self.past.is_some() { FAINT } else { TEXT };
            pen.fill(now - 0.5, top, 1.5, height - top, rgb(color));
        }
        let Some(position) = self.past else { return };
        let x = self.view.x(position as f64, width);
        let text = count(position);
        let w = text.len() as f32 * 6.6 + 12.;
        if !(-1. ..=width + 1.).contains(&x) {
            // Out of view: tell the direction in which it can be found.
            let (at, text) = if x < 0. {
                (0., format!("‹ {text}"))
            } else {
                (width - w - 12., format!("{text} ›"))
            };
            pen.rounded(at, flag, w + 14., 17., 4., rgb(CHANGED_BG));
            pen.text(&text, at + 6., flag, 17., label(rgb(CHANGED), 11., w + 10.));
            return;
        }
        pen.fill(x - 0.5, top, 1.5, height - top, rgb(CHANGED));
        // With a ruler the flag stands on it. Without one it would cover the
        // run where it is looked at, and the number is beside the bar anyway.
        if !self.rows.open() {
            return;
        }
        let at = (x - w / 2.).clamp(-w / 2., width + RIGHT - w);
        pen.rounded(at, flag, w, 17., 4., rgb(CHANGED));
        pen.text(
            &text,
            at + 6.,
            flag,
            17.,
            label(rgb(ON_CHANGED), 11., w).medium(),
        );
    }

    fn paint_hover(&self, pen: &mut Pen, width: f32, height: f32) {
        let Some((x, pointer, position, place)) = &self.hover else {
            return;
        };
        let top = self.rows.ruler;
        pen.fill(*x, top, 1., height - top, shade(TEXT, 0x48));
        let text = format!("{}   {place}", count(*position));
        let text = text.trim_end();
        let w = text.chars().count() as f32 * 6.6 + 14.;
        // Beside the flag of the playhead, not on it.
        let flag = self.past.map(|past| self.view.x(past as f64, width));
        let clear = match flag {
            Some(flag) if (flag - x).abs() < 60. => 60.,
            _ => 8.,
        };
        let y = self.rows.flag();
        let at = beside_pointer(*x, *pointer, y, w, clear, width, pointer_height());
        pen.window.paint_layer(|_| ());
        pen.rounded(at, y, w, 18., 4., rgb(RAISED));
        pen.text(text, at + 7., y, 18., label(rgb(MUTED), 11., w));
    }
}

/// The wheel with the key that commands take.
const ZOOM_PLAYHEAD: &str = match cfg!(target_os = "macos") {
    true => "⌘ Wheel",
    false => "Ctrl Wheel",
};

/// Whether the key that commands take is held: Command on macOS, Control
/// elsewhere.
pub(super) fn secondary(modifiers: Modifiers) -> bool {
    match cfg!(target_os = "macos") {
        true => modifiers.platform,
        false => modifiers.control,
    }
}

/// The position on the ruler under `x`, which stays in the plot. The
/// beginning and the present attract it, as they are where a stretch of time
/// is most often chosen from.
fn ruler_position<C: Shown>(w: &Workspace<C>, x: f32, width: f32) -> f64 {
    let edges = [0, w.frame.state.position()];
    let x = w.view.anchor(x.clamp(0., width), width, &edges, SNAP * 2.);
    w.view.at(x, width).max(0.)
}

/// Where words `w` wide stand on a line at `y`, `clear` beside a pointer at
/// `x` and `pointer`. The arrow of the pointer reaches down and to the right
/// of its tip, `arrow` high: where the words would stand under it, they go to
/// its left, or far enough to the right where the left has no room.
fn beside_pointer(x: f32, pointer: f32, y: f32, w: f32, clear: f32, width: f32, arrow: f32) -> f32 {
    let covered = pointer < y + 18. && y < pointer + arrow;
    let right = match covered {
        true => x - w - clear < 0.,
        false => x + w + clear <= width,
    };
    match (right, covered) {
        (false, _) => x - w - clear,
        (true, false) => x + clear,
        (true, true) => x + clear.max(arrow * 0.6),
    }
}

/// Positions on the ruler: 1,500 or 250 M.
fn short_count(n: u64) -> String {
    match n {
        n if n >= 1_000_000_000 && n.is_multiple_of(10_000_000) => {
            format!("{} G", n as f64 / 1e9)
        }
        n if n >= 1_000_000 && n.is_multiple_of(10_000) => format!("{} M", n as f64 / 1e6),
        n => count(n),
    }
}

#[cfg(test)]
mod tests {
    use super::{beside_pointer, short_count};

    #[test]
    fn words_beside_the_pointer_are_not_under_its_arrow() {
        let (w, clear, width, arrow) = (100., 8., 800., 36.);
        // Pointed at below the words: they stay to its right.
        assert_eq!(beside_pointer(300., 60., 2., w, clear, width, arrow), 308.);
        // On the line of the words: to its left, out of the arrow.
        let at = beside_pointer(300., 10., 2., w, clear, width, arrow);
        assert!(at + w <= 300.);
        // Without room on the left, past the arrow on the right.
        let at = beside_pointer(50., 10., 2., w, clear, width, arrow);
        assert!(at >= 50. + arrow * 0.6);
        // At the right edge, to the left whatever the height.
        assert!(beside_pointer(750., 60., 2., w, clear, width, arrow) + w <= 750.);
    }

    #[test]
    fn long_positions_are_short_on_the_ruler() {
        assert_eq!(short_count(1500), "1,500");
        assert_eq!(short_count(2_500_000), "2.5 M");
        assert_eq!(short_count(1_234_567), "1,234,567");
        assert_eq!(short_count(12_000_000_000), "12 G");
    }
}
