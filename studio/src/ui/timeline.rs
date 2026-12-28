//! Time runs left to right in steps. Each run is a bar from where it began to
//! where it is now, coloured by the function it was in; what came from outside
//! is marked on it. Below, the calls of the present run are laid out by depth,
//! as far as they have been surveyed.

use super::{
    viewport::{Viewport, tick},
    widgets::count,
    *,
};
use lemu::history::{Event, Frame, Trace};
use lemu_studio::engine::{
    past::Survey,
    session::{Run, RunId},
};
use std::collections::HashMap;

const GUTTER: f32 = 132.;
const RIGHT: f32 = 14.;
const RULER: f32 = 22.;
const ROW: f32 = 26.;
const BAR: f32 = 14.;
/// Height of a call.
const CALL: f32 = 14.;
/// Runs shown before the others have to be scrolled to.
const ROWS: usize = 5;
/// Pixels after a sample that it speaks for.
const SPEAKS: f32 = 3.;
/// Marks attract the playhead within this distance.
const SNAP: f32 = 5.;

pub fn plot_width(width: f32) -> f32 {
    (width - GUTTER - RIGHT).max(1.)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Drag {
    Playhead,
    Pan { x: f32 },
}

/// All the paint closure needs, detached from the view.
struct Scene {
    runs: Vec<Run>,
    present: RunId,
    /// Present position, which the recording may lag behind.
    now: u64,
    past: Option<u64>,
    view: Viewport,
    tints: Rc<HashMap<u64, Tint>>,
    symbols: Arc<lemu::Symbols>,
    names: Rc<Names>,
    /// Calls that are laid out, and the room for them.
    survey: Option<Arc<Survey>>,
    calls: f32,
    /// Steps that write the selected location.
    writes: Vec<u64>,
    hover: Option<(f32, u64, String)>,
}

impl Studio {
    pub(super) fn timeline_height(&self) -> f32 {
        let runs = self.workspace.as_ref().map_or(0, |w| w.frame.runs.len());
        RULER + ROW * runs.clamp(1, ROWS) as f32 + 6. + self.calls_height()
    }

    /// Programs without calls get no empty room for them.
    pub(super) fn has_calls(&self) -> bool {
        let survey = self.workspace.as_ref().and_then(Workspace::any_survey);
        survey.is_some_and(|survey| survey.trace.max_depth() > 0)
    }

    fn calls_height(&self) -> f32 {
        if self.has_calls() {
            self.layout.wanted(Split::Calls)
        } else {
            0.
        }
    }

    pub(super) fn timeline(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let w = &self.workspace.as_ref()?.view();
        // The present run is always among those that fit.
        let runs = &w.frame.runs;
        let at = runs.iter().position(|r| r.id == w.frame.run).unwrap_or(0);
        let first = (at + 1).saturating_sub(ROWS);
        let shown: Vec<_> = runs.iter().skip(first).take(ROWS).cloned().collect();
        let hover = self
            .hover
            .filter(|_| self.time_drag.is_none())
            .and_then(|at| {
                let x = self.plot_x(w, at);
                let position = self.position_at(w, x)?;
                if let Some(call) = self.call_under(w, at, position) {
                    return Some((x, position, call));
                }
                // Between two samples, nobody knows without looking.
                let points = w.run().samples.points();
                let known = points.binary_search_by_key(&position, |point| point.0);
                let place = known.map_or(String::new(), |i| w.label_at(position, points[i].1));
                Some((x, position, place))
            });
        let scene = Scene {
            runs: shown,
            present: w.frame.run,
            now: w.frame.state.position(),
            past: w.is_past().then(|| w.state().position()),
            view: w.view,
            tints: w.tints.clone(),
            symbols: w.symbols.clone(),
            names: w.names.clone(),
            writes: match (w.any_survey(), w.selection) {
                (Some(survey), Some(location)) => survey.trace.writes(location),
                _ => vec![],
            },
            survey: w.any_survey().cloned(),
            calls: self.calls_height(),
            hover,
        };
        let bounds = w.timeline_bounds.clone();
        let studio = cx.weak_entity();
        Some(
            div()
                .id("timeline")
                .h(px(self.timeline_height()))
                .flex_shrink_0()
                .w_full()
                .border_b_1()
                .border_color(rgb(LINE))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::press_time))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|this, e: &MouseDownEvent, _, _| {
                        this.time_drag = Some(Drag::Pan {
                            x: f32::from(e.position.x),
                        });
                    }),
                )
                .on_scroll(cx.listener(Self::wheel))
                .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                    if !inside {
                        this.hover = None;
                        cx.notify();
                    }
                }))
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    this.hover = Some(e.position);
                    cx.notify();
                }))
                .child(
                    canvas(
                        move |b, _, _| bounds.set(b),
                        move |b, (), window, cx| {
                            // Drags continue when the pointer leaves the timeline.
                            window.on_mouse_event({
                                let studio = studio.clone();
                                move |e: &MouseMoveEvent, phase, _, cx| {
                                    if phase == DispatchPhase::Capture {
                                        studio.update(cx, |this, cx| this.drag_time(e, cx)).ok();
                                    }
                                }
                            });
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    studio
                                        .update(cx, |this, cx| {
                                            if this.time_drag.take().is_some() {
                                                cx.notify();
                                            }
                                        })
                                        .ok();
                                }
                            });
                            scene.paint(b, window, cx);
                        },
                    )
                    .size_full(),
                ),
        )
    }

    /// The call under the pointer, by name and length.
    fn call_under(&self, w: &View, at: Point<Pixels>, position: u64) -> Option<String> {
        let trace = &w.any_survey()?.trace;
        let rows = w.frame.runs.len().clamp(1, ROWS);
        let top = f32::from(w.timeline_bounds.get().origin.y) + RULER + ROW * rows as f32;
        let y = f32::from(at.y) - top;
        if !(0. ..self.calls_height()).contains(&y)
            || !(trace.begin()..trace.end()).contains(&position)
        {
            return None;
        }
        let depth = outermost(trace, w.view) + (y / CALL) as usize;
        let stack = trace.call_stack(position);
        let frame = stack.get(depth)?;
        let steps = count(frame.end - frame.start);
        let name = w.names.function(w.run().life, frame.entered(), frame.func);
        let name = name.unwrap_or_else(|| trace.function_name(frame.func));
        Some(format!("{name}, {steps} steps"))
    }

    fn plot_x(&self, w: &Workspace, at: Point<Pixels>) -> f32 {
        f32::from(at.x - w.timeline_bounds.get().origin.x) - GUTTER
    }

    fn position_at(&self, w: &Workspace, x: f32) -> Option<u64> {
        let width = plot_width(f32::from(w.timeline_bounds.get().size.width));
        let at = w.view.at(x, width);
        (0. ..=width)
            .contains(&x)
            .then_some(at.max(0.).round() as u64)
            .filter(|&at| at <= w.longest())
    }

    /// The position to show for a pointer, drawn to marks close to it.
    fn scrub(&self, w: &Workspace, x: f32) -> u64 {
        let width = plot_width(f32::from(w.timeline_bounds.get().size.width));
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

    fn press_time(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.stop_typing(cx);
        self.message = None;
        let Some(w) = &mut self.workspace else { return };
        let y = f32::from(e.position.y - w.timeline_bounds.get().origin.y) - RULER;
        let x = f32::from(e.position.x - w.timeline_bounds.get().origin.x) - GUTTER;
        if y >= 0. {
            let runs = &w.frame.runs;
            let at = runs.iter().position(|r| r.id == w.frame.run).unwrap_or(0);
            let first = (at + 1).saturating_sub(ROWS);
            let row = (y / ROW) as usize;
            let under = runs.iter().skip(first).take(ROWS).nth(row).map(|r| r.id);
            if let Some(id) = under.filter(|&id| id != w.frame.run) {
                // One press chooses the run, the next one a place in it.
                w.leave_run(Command::Switch(id));
                return;
            }
        }
        if x < 0. {
            return;
        }
        self.time_drag = Some(Drag::Playhead);
        self.seek(x, cx);
    }

    fn seek(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return;
        };
        let position = self.scrub(w, x);
        if let Some(w) = &mut self.workspace
            && position != w.wanted()
        {
            w.look_at(position);
            cx.notify();
        }
    }

    fn drag_time(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.time_drag else { return };
        if e.pressed_button.is_none() {
            self.time_drag = None;
            return cx.notify();
        }
        let Some(w) = &mut self.workspace else { return };
        let width = plot_width(f32::from(w.timeline_bounds.get().size.width));
        match drag {
            Drag::Playhead => {
                let x = f32::from(e.position.x - w.timeline_bounds.get().origin.x) - GUTTER;
                // Dragging past an edge scrolls time under the pointer.
                let over = if x < 0. { x } else { (x - width).max(0.) };
                if over != 0. && !w.shows_all {
                    w.set_view(w.view.panned(over * 0.15, width, w.longest()));
                }
                self.seek(x, cx);
            }
            Drag::Pan { x: from } => {
                let x = f32::from(e.position.x);
                w.set_view(w.view.panned(from - x, width, w.longest()));
                self.time_drag = Some(Drag::Pan { x });
                cx.notify();
            }
        }
    }

    fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = &mut self.workspace else { return };
        let delta = e.delta.pixel_delta(px(40.));
        let (mut dx, mut dy) = (f32::from(delta.x), f32::from(delta.y));
        if e.modifiers.shift && dx == 0. {
            (dx, dy) = (dy, 0.);
        }
        let x = f32::from(e.position.x - w.timeline_bounds.get().origin.x) - GUTTER;
        let (width, longest) = (
            plot_width(f32::from(w.timeline_bounds.get().size.width)),
            w.longest(),
        );
        // One axis at a time: trackpads rarely move along just one.
        w.set_view(if dx.abs() > dy.abs() {
            w.view.panned(-dx, width, longest)
        } else {
            let factor = (-f64::from(dy) * 0.006).exp();
            w.view.zoomed(factor, x.clamp(0., width), width, longest)
        });
        cx.notify();
    }
}

/// The first depth worth showing. Calls that fill nearly the whole view say
/// little about it.
fn outermost(trace: &Trace<Machine>, view: Viewport) -> usize {
    let clip = |at: f64| (at.max(0.) as u64).clamp(trace.begin(), trace.end());
    let (from, to) = (clip(view.start), clip(view.end()));
    let fills = |frame: &&Frame| {
        let shared = frame.end.min(to).saturating_sub(frame.start.max(from));
        shared * 20 >= (to - from) * 19
    };
    let around = trace.call_stack(from + (to - from) / 2);
    let through = around.iter().take_while(fills).count();
    // The innermost of them stays, to tell what all this is a part of.
    through.saturating_sub(1)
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

impl Scene {
    fn paint(self, area: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let width = plot_width(f32::from(area.size.width));
        let height = f32::from(area.size.height);
        let mut pen = Pen {
            window,
            cx,
            x: f32::from(area.origin.x) + GUTTER,
            y: f32::from(area.origin.y),
        };
        self.paint_ruler(&mut pen, width, height);
        for (i, run) in self.runs.iter().enumerate() {
            self.paint_name(run, RULER + i as f32 * ROW, &mut pen);
        }
        if self.calls >= CALL {
            let y = RULER + self.runs.len() as f32 * ROW;
            pen.text("Calls", 26. - GUTTER, y, CALL, label(rgb(FAINT), 11.5, 80.));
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
                self.paint_run(run, RULER + i as f32 * ROW, &mut pen, width);
            }
            let top = RULER + self.runs.len() as f32 * ROW;
            if let Some(survey) = &self.survey {
                self.paint_calls(survey, top, &mut pen, width);
            }
        });
        self.paint_playhead(&mut pen, width, height);
        self.paint_hover(&mut pen, width, height);
    }

    fn end(&self, run: &Run) -> u64 {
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
            pen.text(
                &short_count(at),
                x + 5.,
                0.,
                RULER,
                label(rgb(FAINT), 11., 90.),
            );
            at += every;
        }
    }

    fn paint_name(&self, run: &Run, y: f32, pen: &mut Pen) {
        let present = run.id == self.present;
        if present && self.runs.len() > 1 {
            pen.fill(-GUTTER, y, GUTTER, ROW, rgb(SELECTED));
            pen.fill(-GUTTER, y, 2., ROW, run_color(run.id));
        }
        pen.rounded(12. - GUTTER, y + 9.5, 7., 7., 2., run_color(run.id));
        let color = if present { TEXT } else { MUTED };
        let style = label(rgb(color), 12.5, GUTTER - 72.).medium();
        let used = pen.text(&run.name, 26. - GUTTER, y + 4., 18., style);
        let (tone, end) = match &run.status {
            Status::Halted(0) => (OK, "exit 0".to_string()),
            Status::Halted(code) => (ERROR, format!("exit {}", *code as i32)),
            Status::Fault { .. } => (ERROR, "fault".into()),
            _ => return,
        };
        let x = 34. - GUTTER + used;
        pen.text(&end, x, y + 5., 16., label(rgb(tone), 11., -x - 6.));
    }

    fn paint_run(&self, run: &Run, y: f32, pen: &mut Pen, width: f32) {
        let present = run.id == self.present;
        let top = y + (ROW - BAR) / 2.;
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
        let mut i = points.partition_point(|(at, _)| (*at as f64) < self.view.start);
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
            pen.fill(fork - 0.5, y + 2., 1.5, ROW - 4., run_color(run.id));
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

    fn paint_calls(&self, survey: &Survey, top: f32, pen: &mut Pen, width: f32) {
        let trace = &survey.trace;
        let first = outermost(trace, self.view);
        let lanes = (self.calls / CALL) as usize;
        let x = |at: u64| self.view.x(at as f64, width).clamp(0., width);
        if x(trace.end()) - x(trace.begin()) < 24. {
            if lanes > 0 {
                let hint = "Zoom in on the playhead to see them";
                pen.text(hint, 4., top, CALL, label(rgb(FAINT), 11.5, width));
            }
            return;
        }
        let view = (self.view.start.max(0.) as u64, self.view.end() as u64);
        for lane in 0..lanes {
            let y = top + lane as f32 * CALL;
            let mut drawn = f32::MIN;
            for frame in trace.frames(first + lane) {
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
                pen.fill(from, y, extent, CALL - 1., tint.fill());
                let room = to.min(width) - from.max(0.) - 8.;
                if room > 30. {
                    let style = label(tint.text(), 10.5, room);
                    let known = self
                        .names
                        .function(survey.life, frame.entered(), frame.func);
                    let name = known.unwrap_or_else(|| trace.function_name(frame.func));
                    pen.text(&name, from.max(0.) + 4., y, CALL - 1., style);
                }
            }
        }
    }

    /// The present is a line at the end of its run. The past is a flag wherever
    /// it is looked at, in the colour of the past.
    fn paint_playhead(&self, pen: &mut Pen, width: f32, height: f32) {
        let now = self.view.x(self.now as f64, width);
        if (0. ..=width + 1.).contains(&now) {
            let color = if self.past.is_some() { FAINT } else { TEXT };
            pen.fill(now - 0.5, RULER - 4., 1.5, height - RULER + 4., rgb(color));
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
            pen.rounded(at, 2., w + 14., 17., 4., rgb(CHANGED_BG));
            pen.text(&text, at + 6., 2., 17., label(rgb(CHANGED), 11., w + 10.));
            return;
        }
        pen.fill(x - 0.5, RULER - 4., 1.5, height - RULER + 4., rgb(CHANGED));
        let at = (x - w / 2.).clamp(-w / 2., width + RIGHT - w);
        pen.rounded(at, 2., w, 17., 4., rgb(CHANGED));
        pen.text(
            &text,
            at + 6.,
            2.,
            17.,
            label(rgb(ON_CHANGED), 11., w).medium(),
        );
    }

    fn paint_hover(&self, pen: &mut Pen, width: f32, height: f32) {
        let Some((x, position, place)) = &self.hover else {
            return;
        };
        pen.fill(*x, RULER, 1., height - RULER, shade(TEXT, 0x48));
        let text = format!("{}   {place}", count(*position));
        let text = text.trim_end();
        let w = text.chars().count() as f32 * 6.6 + 14.;
        // Beside the flag of the playhead, not on it.
        let flag = self.past.map(|past| self.view.x(past as f64, width));
        let clear = match flag {
            Some(flag) if (flag - x).abs() < 60. => 60.,
            _ => 8.,
        };
        let at = if x + w + clear > width {
            x - w - clear
        } else {
            x + clear
        };
        pen.window.paint_layer(|_| ());
        pen.rounded(at, 2., w, 18., 4., rgb(RAISED));
        pen.text(text, at + 7., 2., 18., label(rgb(MUTED), 11., w));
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
    use super::short_count;

    #[test]
    fn long_positions_are_short_on_the_ruler() {
        assert_eq!(short_count(1500), "1,500");
        assert_eq!(short_count(2_500_000), "2.5 M");
        assert_eq!(short_count(1_234_567), "1,234,567");
        assert_eq!(short_count(12_000_000_000), "12 G");
    }
}
