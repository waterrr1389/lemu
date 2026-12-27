//! Time runs left to right in instructions. Each run is a block of lanes:
//! calls, written addresses, input and output, and the selected location.
//! The active run is drawn in full, the others compactly on the same axis.

use super::{
    toolbar::outcome_text,
    viewport::tick,
    widgets::{count, steps},
    *,
};
use rvbranch_studio::engine::{Access, Frame};

const GUTTER: f32 = 132.;
const RIGHT: f32 = 14.;
const OVERVIEW: f32 = 26.;
const RULER: f32 = 22.;
const MARKERS: f32 = 18.;
const TOP: f32 = OVERVIEW + RULER + MARKERS;
/// Call rows shown before deeper calls are only counted.
const FULL_ROWS: usize = 7;
const COMPACT_ROWS: usize = 5;
/// Stores are binned into this many address rows.
const WRITE_ROWS: u32 = 14;
const WRITE_ROW: f32 = 2.5;
/// Calls narrower than this are drawn in groups.
const SMALL: f32 = 3.;
/// Markers attract the playhead within this distance.
const SNAP: f32 = 5.;

pub fn plot_width(width: f32) -> f32 {
    (width - GUTTER - RIGHT).max(1.)
}

/// Vertical layout of one run, relative to the first block.
#[derive(Clone)]
struct Block {
    run: usize,
    top: f32,
    height: f32,
    row: f32,
    rows: usize,
    calls: f32,
    writes: Option<(f32, f32)>,
    io: Option<(f32, f32)>,
    selected: Option<(f32, f32)>,
}

struct Marker {
    pos: usize,
    label: SharedString,
    color: Rgba,
    dashed: bool,
}

/// All the paint closure needs, detached from the view.
struct Scene {
    runs: Vec<Lane>,
    blocks: Vec<Block>,
    markers: Vec<Marker>,
    view: Viewport,
    active: usize,
    pos: usize,
    longest: usize,
    scroll: f32,
    hover: Option<(Point<Pixels>, usize, usize)>,
    selection: Option<(Location, SharedString)>,
    tints: Rc<HashMap<u64, Tint>>,
}

struct Lane {
    name: SharedString,
    trace: Arc<Trace>,
    writes: Rc<Vec<usize>>,
    /// Steps shared with the parent run.
    shared: usize,
}

impl Studio {
    fn blocks(&self) -> Vec<Block> {
        let mut top = 0.;
        let selected = self.selection.is_some();
        (0..self.runs.len())
            .map(|run| {
                let trace = &self.runs[run].trace;
                let full = run == self.active;
                let cap = if full { FULL_ROWS } else { COMPACT_ROWS };
                // One row below the deepest call holds the instructions.
                let rows = (trace.max_depth() + 1).min(cap) + usize::from(full);
                let row = if full { 19. } else { 6. };
                let mut y = top + if full { 6. } else { 8. };
                let calls = y;
                // Lanes start clear of the run's name and result in the gutter.
                y = (y + rows as f32 * row + 5.).max(top + if full { 39. } else { 25. });
                let mut lane = |present: bool, height: f32| {
                    present.then(|| {
                        let at = (y, height);
                        y += height + 5.;
                        at
                    })
                };
                let selected = lane(selected, if full { 18. } else { 13. });
                let writes = lane(
                    full && !trace.stores().is_empty(),
                    WRITE_ROWS as f32 * WRITE_ROW,
                );
                let has_io = !trace.inputs().is_empty() || !trace.outputs().is_empty();
                let io = lane(full && has_io, 10.);
                let height = (y + 1. - top).max(if full { 48. } else { 32. });
                let block = Block {
                    run,
                    top,
                    height,
                    row,
                    rows,
                    calls,
                    writes,
                    io,
                    selected,
                };
                top += height + 1.;
                block
            })
            .collect()
    }

    fn markers(&self, comparison: Option<&(usize, usize, Rc<Comparison>)>) -> Vec<Marker> {
        let mut markers = vec![];
        for (i, run) in self.runs.iter().enumerate() {
            if let Some((pos, edit)) = run.trace.edit() {
                let value = match edit {
                    Edit::Reg(_, v) | Edit::Input(v) | Edit::Mem { value: v, .. } => v,
                };
                let what = match edit {
                    Edit::Input(_) => "input".to_string(),
                    Edit::Reg(r, _) => self.location_name(Location::Reg(r)),
                    Edit::Mem { addr, size, .. } => {
                        self.location_name(Location::Mem { addr, size })
                    }
                };
                markers.push(Marker {
                    pos: match edit {
                        Edit::Input(_) => pos + 1,
                        _ => pos,
                    },
                    label: format!("{}: {what} = {}", run.name, short(value)).into(),
                    color: run_color(i),
                    dashed: false,
                });
            }
        }
        if let Some(step) = comparison.and_then(|(_, _, c)| c.split) {
            markers.push(Marker {
                pos: step + 1,
                label: "Paths split".into(),
                color: rgb(TEXT),
                dashed: true,
            });
        }
        markers.sort_by_key(|m| m.pos);
        markers
    }

    pub(super) fn timeline(
        &mut self,
        window: &mut Window,
        comparison: Option<&(usize, usize, Rc<Comparison>)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let blocks = self.blocks();
        let lanes = blocks.last().map_or(0., |b| b.top + b.height);
        // The panels below always keep about half of the window.
        let available = (f32::from(window.viewport_size().height) * 0.45 - TOP).max(80.);
        let shown = lanes.min(available);
        // A run that was just chosen or created must not stay out of sight.
        if self.shown_run != self.active {
            self.shown_run = self.active;
            let block = &blocks[self.active];
            self.lanes_scroll = self
                .lanes_scroll
                .max(block.top + block.height - shown)
                .min(block.top);
        }
        self.lanes_scroll = self.lanes_scroll.clamp(0., lanes - shown);

        let hover = self
            .hover
            .filter(|_| self.drag.is_none() && self.palette.is_none() && !self.help)
            .and_then(|at| {
                let (run, pos) = self.position_under(at)?;
                Some((at, run, pos))
            });
        let scene = Scene {
            runs: self
                .runs
                .iter()
                .map(|r| Lane {
                    name: r.name.clone(),
                    trace: r.trace.clone(),
                    writes: r.writes.clone(),
                    shared: match r.trace.edit() {
                        Some((pos, Edit::Input(_))) => pos + 1,
                        Some((pos, _)) => pos,
                        None => 0,
                    },
                })
                .collect(),
            markers: self.markers(comparison),
            blocks,
            view: self.view,
            active: self.active,
            pos: self.pos,
            longest: self.longest(),
            scroll: self.lanes_scroll,
            hover,
            tints: self.tints.clone(),
            selection: self.selection.map(|s| (s, self.location_name(s).into())),
        };
        let bounds = self.timeline_bounds.clone();
        let studio = cx.weak_entity();
        div()
            .id("timeline")
            .h(px(TOP + shown))
            .flex_shrink_0()
            .w_full()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, e: &MouseDownEvent, _, _| {
                    this.view = this.target_view();
                    this.animation = None;
                    this.drag = Some(Drag::Pan {
                        x: f32::from(e.position.x),
                    });
                }),
            )
            .on_scroll(cx.listener(Self::wheel))
            .on_pinch(cx.listener(|this, e: &PinchEvent, _, cx| {
                let x = this.plot_x(e.position);
                let (width, longest) = (this.plot_width(), this.longest());
                this.animation = None;
                this.view =
                    this.view
                        .zoomed(1. / f64::from(1. + e.delta).max(0.2), x, width, longest);
                cx.notify();
            }))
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
                                    studio.update(cx, |this, cx| this.dragged(e, cx)).ok();
                                }
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                studio
                                    .update(cx, |this, cx| {
                                        if this.drag.take().is_some() {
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
            )
    }

    // Pointer

    fn plot_x(&self, at: Point<Pixels>) -> f32 {
        f32::from(at.x - self.timeline_bounds.get().origin.x) - GUTTER
    }

    /// Block under a window position; between the ruler and the first block
    /// there is none.
    fn block_under(&self, at: Point<Pixels>) -> Option<Block> {
        let y = f32::from(at.y - self.timeline_bounds.get().origin.y) - TOP;
        if y < 0. {
            return None;
        }
        let y = y + self.lanes_scroll;
        self.blocks()
            .into_iter()
            .find(|b| y >= b.top && y < b.top + b.height)
    }

    fn position_under(&self, at: Point<Pixels>) -> Option<(usize, usize)> {
        let x = self.plot_x(at);
        if !(0. ..=self.plot_width()).contains(&x) {
            return None;
        }
        let run = self.block_under(at)?.run;
        let inside = self.view.at(x, self.plot_width()) <= self.runs[run].trace.len() as f64;
        inside.then(|| (run, self.scrub_position(x, run)))
    }

    fn scrub_position(&self, x: f32, run: usize) -> usize {
        let width = self.plot_width();
        let len = self.runs[run].trace.len();
        let at = self.view.at(x.clamp(0., width), width).max(0.);
        let step = self.view.step_width(width);
        if step < SNAP {
            let comparison = self
                .compared
                .as_ref()
                .filter(|c| self.runs.len() > 1 && (c.0 == run || c.1 == run));
            let near = self
                .markers(comparison)
                .iter()
                .map(|m| m.pos)
                .chain([0, len])
                .map(|pos| (pos, (self.view.x(pos as f64, width) - x).abs()))
                .filter(|(_, distance)| *distance <= SNAP)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((pos, _)) = near {
                return pos.min(len);
            }
        }
        // When steps are wide enough to point at, pick the one under the
        // pointer and show the state after it.
        let pos = if step >= 4. {
            at.floor() + 1.
        } else {
            at.round()
        };
        (pos as usize).min(len)
    }

    fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.view = self.target_view();
        self.animation = None;
        let y = f32::from(e.position.y - self.timeline_bounds.get().origin.y);
        let x = self.plot_x(e.position);
        let width = self.plot_width();
        if y < OVERVIEW {
            if x < 0. {
                return;
            }
            let all = Viewport::all(self.longest());
            let (from, to) = (all.x(self.view.start, width), all.x(self.view.end(), width));
            let grab = if (from..=to).contains(&x) {
                x - from
            } else {
                (to - from) / 2.
            };
            self.drag = Some(Drag::Overview { grab });
            return self.drag_overview(x, grab, cx);
        }
        let block = self.block_under(e.position);
        let run = block.as_ref().map_or(self.active, |b| b.run);
        if x < 0. {
            if let Some(block) = block {
                self.activate(block.run);
                self.step_to(self.pos, cx);
            }
            return;
        }
        if e.click_count == 2
            && let Some(block) = &block
            && let Some((from, to)) = self.frame_under(block, e.position)
        {
            self.look_at(Viewport::around(from, to, self.longest()));
            return cx.notify();
        }
        let pos = self.scrub_position(x, run);
        self.activate(run);
        self.seek(pos, cx);
        self.drag = Some(Drag::Playhead { run });
    }

    fn frame_under(&self, block: &Block, at: Point<Pixels>) -> Option<(usize, usize)> {
        let trace = &self.runs[block.run].trace;
        let y = f32::from(at.y - self.timeline_bounds.get().origin.y) - TOP + self.lanes_scroll;
        let p = self.view.at(self.plot_x(at), self.plot_width()) as usize;
        if y < block.calls || p >= trace.len() {
            return None;
        }
        let depth = ((y - block.calls) / block.row) as usize;
        // Below the deepest call the innermost one is meant.
        let (deepest, frame) = trace.frame_at(p);
        if depth >= deepest {
            return Some((frame.start, frame.end));
        }
        let frames = trace.frames(depth);
        let i = frames.partition_point(|f| f.end <= p);
        frames.get(i).map(|f| (f.start, f.end))
    }

    fn dragged(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        if e.pressed_button.is_none() {
            self.drag = None;
            return cx.notify();
        }
        let x = self.plot_x(e.position);
        match drag {
            Drag::Playhead { run } => {
                // Dragging past an edge scrolls time under the pointer.
                let width = self.plot_width();
                let over = if x < 0. { x } else { (x - width).max(0.) };
                if over != 0. {
                    self.view = self.view.panned(over * 0.15, width, self.longest());
                }
                let pos = self.scrub_position(x, run);
                if pos != self.pos {
                    self.seek(pos, cx);
                } else if over != 0. {
                    cx.notify();
                }
            }
            Drag::Overview { grab } => self.drag_overview(x, grab, cx),
            Drag::Pan { x: from } => {
                let x = f32::from(e.position.x);
                self.view = self
                    .view
                    .panned(from - x, self.plot_width(), self.longest());
                self.drag = Some(Drag::Pan { x });
                cx.notify();
            }
        }
    }

    fn drag_overview(&mut self, x: f32, grab: f32, cx: &mut Context<Self>) {
        let all = Viewport::all(self.longest());
        self.view.start = all.at(x - grab, self.plot_width());
        self.view = self.view.clamped(self.longest());
        cx.notify();
    }

    fn wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = e.delta.pixel_delta(px(40.));
        let (mut dx, mut dy) = (f32::from(delta.x), f32::from(delta.y));
        let x = self.plot_x(e.position);
        if x < 0. {
            self.lanes_scroll = (self.lanes_scroll - dy).max(0.);
            return cx.notify();
        }
        if e.modifiers.shift && dx == 0. {
            (dx, dy) = (dy, 0.);
        }
        let (width, longest) = (self.plot_width(), self.longest());
        let mut target = self.target_view();
        // One axis at a time: trackpads rarely move along just one.
        if dx.abs() > dy.abs() {
            target = target.panned(-dx, width, longest);
        } else {
            target = target.zoomed((-f64::from(dy) * 0.006).exp(), x, width, longest);
        }
        if e.delta.precise() {
            self.view = target;
            self.animation = None;
        } else {
            self.look_at(target);
        }
        cx.notify();
    }
}

/// Small numbers in decimal, large ones in hexadecimal.
fn short(value: u64) -> String {
    if value < 100_000 {
        value.to_string()
    } else {
        format!("{value:#x}")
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
                    ..font(style.family)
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
    family: &'static str,
    weight: FontWeight,
}

fn label(color: impl Into<Hsla>, size: f32, max: f32) -> Label {
    Label {
        color: color.into(),
        size,
        max,
        family: SANS,
        weight: FontWeight::NORMAL,
    }
}

impl Label {
    fn mono(self) -> Self {
        Self {
            family: MONO,
            ..self
        }
    }
    fn medium(self) -> Self {
        Self {
            weight: FontWeight::MEDIUM,
            ..self
        }
    }
}

/// Merges sorted steps into bars of at least a pixel, skipping whole pixels
/// by binary search so that cost follows the width, not the recording.
fn bars(steps: &[usize], view: &Viewport, width: f32, mut draw: impl FnMut(f32, f32)) {
    let mut i = steps.partition_point(|&s| ((s + 1) as f64) < view.start);
    let step = view.step_width(width).max(1.5);
    while i < steps.len() && (steps[i] as f64) < view.end() {
        let x = view.x(steps[i] as f64, width);
        draw(x, step);
        let next = view.at(x.floor() + 1., width);
        i += 1;
        i += steps[i..].partition_point(|&s| (s as f64) < next);
    }
}

impl Scene {
    fn paint(self, area: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let width = plot_width(f32::from(area.size.width));
        let height = f32::from(area.size.height);
        let (left, top) = (f32::from(area.origin.x), f32::from(area.origin.y));
        let mut pen = Pen {
            window,
            cx,
            x: left + GUTTER,
            y: top,
        };
        self.paint_overview(&mut pen, width);
        self.paint_ruler(&mut pen, width, height);

        let lanes = ContentMask {
            bounds: bounds(
                point(area.origin.x, area.origin.y + px(TOP)),
                size(area.size.width, area.size.height - px(TOP)),
            ),
        };
        pen.window.with_content_mask(Some(lanes), |window| {
            let mut pen = Pen {
                window,
                cx: pen.cx,
                x: left,
                y: top + TOP - self.scroll,
            };
            for block in &self.blocks {
                self.paint_gutter(block, &mut pen);
            }
        });
        let plot = ContentMask {
            bounds: bounds(
                point(px(left + GUTTER), px(top + TOP)),
                size(px(width + RIGHT), px((height - TOP).max(0.))),
            ),
        };
        pen.window.with_content_mask(Some(plot), |window| {
            let mut pen = Pen {
                window,
                cx: pen.cx,
                x: left + GUTTER,
                y: top + TOP - self.scroll,
            };
            for block in &self.blocks {
                self.paint_block(block, &mut pen, width);
            }
        });
        self.paint_markers(&mut pen, width, height);
        self.paint_playhead(&mut pen, width, height);
        self.paint_hover(&mut pen, width, height);
    }

    fn paint_overview(&self, pen: &mut Pen, width: f32) {
        let all = Viewport::all(self.longest);
        pen.fill(-GUTTER, 0., width + GUTTER + RIGHT, OVERVIEW, rgb(BG));
        pen.text(
            &steps(self.longest),
            12. - GUTTER,
            0.,
            OVERVIEW,
            label(rgb(FAINT), 11., GUTTER - 20.),
        );
        // Bars thin out so that any number of runs fits the strip.
        let pitch = (16. / self.runs.len() as f32).min(6.);
        let bar = (pitch - 2.).max(1.);
        let mut y = (OVERVIEW - pitch * self.runs.len() as f32) / 2. + 1.;
        for (i, run) in self.runs.iter().enumerate() {
            let from = all.x(run.shared as f64, width);
            let to = all.x(run.trace.len() as f64, width).max(from + 2.);
            if run.shared > 0 {
                pen.fill(from - 1., y - pitch, 1., pitch + bar, run_color(i));
            }
            pen.rounded(from, y, to - from, bar, 1., alpha(run_color(i), 0.75));
            y += pitch;
        }
        let from = all.x(self.view.start, width);
        let to = all.x(self.view.end(), width).max(from + 3.);
        if self.view.span < all.span * 0.999 {
            pen.fill(0., 0., from, OVERVIEW, shade(BG, 0xa0));
            pen.fill(to, 0., width - to, OVERVIEW, shade(BG, 0xa0));
            let window = pen.bounds(from, 1., to - from, OVERVIEW - 2.);
            pen.window.paint_quad(quad(
                window,
                px(3.),
                shade(0xffffff, 0x0c),
                px(1.),
                shade(0xffffff, 0x38),
                BorderStyle::Solid,
            ));
        }
        let x = all.x(self.pos as f64, width);
        pen.fill(x - 0.5, 0., 1., OVERVIEW, rgb(TEXT));
    }

    fn paint_ruler(&self, pen: &mut Pen, width: f32, height: f32) {
        pen.fill(-GUTTER, OVERVIEW, width + GUTTER + RIGHT, 1., rgb(LINE));
        let every = tick(self.view.span, width);
        let mut at = (self.view.start / every as f64).ceil() as usize * every;
        while (at as f64) <= self.view.end().min(self.longest as f64) {
            let x = self.view.x(at as f64, width);
            pen.fill(x, OVERVIEW + 1., 1., 5., rgb(0x3a3d45));
            pen.fill(x, TOP, 1., height - TOP, shade(0xffffff, 0x07));
            pen.text(
                &count(at),
                x + 5.,
                OVERVIEW,
                RULER,
                label(rgb(FAINT), 11., 90.),
            );
            at += every;
        }
    }

    fn paint_gutter(&self, block: &Block, pen: &mut Pen) {
        let active = block.run == self.active;
        let run = &self.runs[block.run];
        if block.run > 0 {
            pen.fill(0., block.top - 1., 10_000., 1., rgb(LINE));
        }
        if active {
            pen.fill(0., block.top, GUTTER, block.height, shade(0xffffff, 0x06));
            pen.fill(0., block.top, 2., block.height, run_color(block.run));
        }
        let color = if active { TEXT } else { MUTED };
        pen.rounded(12., block.top + 12., 7., 7., 2., run_color(block.run));
        let name = label(rgb(color), 12.5, GUTTER - 34.).medium();
        let used = pen.text(&run.name, 26., block.top + 6., 18., name);
        let (tone, end) = outcome_text(run.trace.outcome());
        // Compact runs have room for one line only.
        let (x, y) = if active {
            (26., 23.)
        } else {
            (34. + used, 7.5)
        };
        pen.text(
            &end,
            x,
            block.top + y,
            15.,
            label(alpha(rgb(tone), 0.9), 11., GUTTER - x - 8.),
        );
        let deeper = (run.trace.max_depth() + 1).saturating_sub(FULL_ROWS);
        if active && deeper > 0 && block.rows > 3 {
            pen.text(
                &format!("{deeper} deeper levels"),
                26.,
                block.top + 39.,
                15.,
                label(rgb(FAINT), 11., GUTTER - 34.),
            );
        }
        let mut name = |lane: Option<(f32, f32)>, text: &str, color: u32| {
            if let Some((y, h)) = lane {
                pen.text(text, 26., y, h, label(rgb(color), 11., GUTTER - 34.));
            }
        };
        name(block.writes, "Memory writes", FAINT);
        name(block.io, "Input, output", FAINT);
        if let Some((_, selected)) = &self.selection {
            name(block.selected, selected, ACCENT);
        }
    }

    fn paint_block(&self, block: &Block, pen: &mut Pen, width: f32) {
        let run = &self.runs[block.run];
        let trace = &run.trace;
        let full = block.run == self.active;
        let view = &self.view;
        self.paint_calls(block, pen, width);
        if let Some((y, _)) = block.writes {
            paint_writes(trace, view, pen, y, width, block.run);
        }
        if let Some((y, h)) = block.io {
            bars(trace.outputs(), view, width, |x, w| {
                pen.fill(x, y + h * 0.5, w.min(8.), h * 0.5, rgb(FAINT));
            });
            bars(trace.inputs(), view, width, |x, w| {
                pen.fill(x, y, w.min(8.), h, rgb(INPUT));
            });
        }
        if let Some(lane) = block.selected {
            self.paint_selected(run, lane, pen, width);
        }

        // Steps shared with the parent recede: they are the same history.
        let start = view.x(0., width);
        let fork = view.x(run.shared as f64, width);
        if run.shared > 0 && fork > 0. {
            let from = start.max(0.);
            pen.fill(
                from,
                block.top,
                fork - from,
                block.height,
                shade(PANEL, if full { 0x78 } else { 0xa6 }),
            );
        }
        let end = view.x(trace.len() as f64, width);
        if (-1. ..width + RIGHT).contains(&end) {
            let (tone, text) = outcome_text(trace.outcome());
            let height = block.rows as f32 * block.row;
            pen.fill(end, block.calls, 2., height, rgb(tone));
            if full || height > 12. {
                pen.text(
                    &text,
                    end + 7.,
                    block.calls + (height - 15.).min(1.),
                    15.,
                    label(rgb(tone), 11., (width + RIGHT - end - 9.).max(0.)),
                );
            }
        }
    }

    fn paint_calls(&self, block: &Block, pen: &mut Pen, width: f32) {
        let trace = &self.runs[block.run].trace;
        let full = block.run == self.active;
        let view = &self.view;
        let cap = if full { FULL_ROWS } else { COMPACT_ROWS };
        let at_playhead = full
            .then(|| self.pos.checked_sub(1))
            .flatten()
            .filter(|&s| s < trace.len())
            .map(|s| trace.frame_at(s));
        for depth in 0..(trace.max_depth() + 1).min(cap) {
            let frames = trace.frames(depth);
            let y = block.calls + depth as f32 * block.row;
            let mut i = frames.partition_point(|f| (f.end as f64) <= view.start);
            while i < frames.len() && (frames[i].start as f64) < view.end() {
                let frame = &frames[i];
                let from = view.x(frame.start as f64, width);
                let to = view.x(frame.end as f64, width);
                if to - from < SMALL {
                    i = self.paint_small_calls(frames, i, (y, block.row - 1.), pen, width);
                    continue;
                }
                let (left, right) = (from.max(-4.), to.min(width + RIGHT + 4.));
                let current = at_playhead
                    .as_ref()
                    .is_some_and(|(d, f)| *d == depth && f.start == frame.start);
                let enclosing = (frame.end - frame.start) as f64 > trace.len() as f64 * 0.85;
                let tint = if enclosing {
                    neutral_tint()
                } else {
                    self.tint(frame.func)
                };
                let color = if current { tint.current } else { tint.fill };
                pen.rounded(left, y, right - left - 1., block.row - 1., 2., color);
                if full {
                    // Long calls keep their name in sight.
                    let x = left.max(0.) + 5.;
                    let room = right.min(width + RIGHT) - x - 2.;
                    if room > 18. {
                        let name = trace.function_name(frame.func);
                        pen.text(&name, x, y, block.row - 1., label(tint.text, 11., room));
                    }
                }
                i += 1;
            }
        }
        let step = view.step_width(width);
        if full && step >= 5. {
            self.paint_instructions(block, pen, width, step);
        }
    }

    fn tint(&self, func: u64) -> Tint {
        self.tints.get(&func).copied().unwrap_or_else(neutral_tint)
    }

    /// Draws neighbouring calls that are too small to tell apart as one calm
    /// block, in the colour of their function if it is the same one. Returns
    /// the index of the first call after them.
    fn paint_small_calls(
        &self,
        frames: &[Frame],
        mut i: usize,
        (y, height): (f32, f32),
        pen: &mut Pen,
        width: f32,
    ) -> usize {
        let span = |f: &Frame| {
            let from = self.view.x(f.start as f64, width);
            (from, self.view.x(f.end as f64, width).max(from + 1.))
        };
        let func = frames[i].func;
        let (from, mut to) = span(&frames[i]);
        let mut same = true;
        loop {
            // Whatever ends in the pixels already covered changes nothing.
            let covered = self.view.at(to, width);
            i += 1;
            i += frames[i..].partition_point(|f| (f.end as f64) < covered);
            let Some(next) = frames.get(i) else { break };
            let (start, end) = span(next);
            if start - to > 2. || end - start >= SMALL || start > width + RIGHT {
                break;
            }
            same &= next.func == func;
            to = to.max(end);
        }
        let tint = if same {
            self.tint(func)
        } else {
            neutral_tint()
        };
        pen.fill(from, y, to - from, height, alpha(tint.fill, 0.85));
        i
    }

    /// Individual instructions, one row below the call that executed them.
    fn paint_instructions(&self, block: &Block, pen: &mut Pen, width: f32, step: f32) {
        let trace = &self.runs[block.run].trace;
        let program = trace.program();
        let first = self.view.start.max(0.) as usize;
        let last = (self.view.end().ceil() as usize).min(trace.len());
        for i in first..last {
            let (depth, _) = trace.frame_at(i);
            let row = (depth + 1).min(block.rows - 1);
            let y = block.calls + row as f32 * block.row;
            let x = self.view.x(i as f64, width);
            let current = i + 1 == self.pos;
            let color = if current {
                shade(CHANGED, 0x38)
            } else {
                shade(0xffffff, 0x0d)
            };
            pen.rounded(x, y, step - 1., block.row - 1., 2., color);
            if step >= 34. {
                let instruction = trace.step(i);
                let asm =
                    program
                        .target
                        .disassemble(instruction.inst, instruction.pc, &program.symbols);
                let full = format!("{} {}", asm.mnemonic, asm.operands);
                let text = if step >= 150. { &full } else { &asm.mnemonic };
                pen.text(
                    text,
                    x + 5.,
                    y,
                    block.row - 1.,
                    label(rgb(if current { CHANGED } else { MUTED }), 10.5, step - 7.).mono(),
                );
            }
        }
    }

    /// Writes to the selected location. A value holds from one write to the
    /// next, so quiet stretches are long boxes rather than nothing.
    fn paint_selected(&self, run: &Lane, (y, h): (f32, f32), pen: &mut Pen, width: f32) {
        let Some((location, _)) = &self.selection else {
            return;
        };
        let view = &self.view;
        let end = view.x(run.trace.len() as f64, width).min(width + RIGHT);
        let start = view.x(0., width).max(0.);
        if end <= start {
            return;
        }
        pen.fill(start, y + h - 1., end - start, 1., shade(ACCENT, 0x50));
        let mut previous = start;
        // Text for the value that held up to `x` since the last bar.
        let value = |pen: &mut Pen, from: f32, to: f32| {
            if to - from > 26. {
                let middle = view.at((from + to) / 2., width).max(0.) as usize;
                let at = middle.min(run.trace.len());
                if let Some(v) = run.trace.value(*location, at) {
                    pen.text(
                        &short(v),
                        from + 5.,
                        y,
                        h - 1.,
                        label(rgb(MUTED), 10.5, to - from - 8.).mono(),
                    );
                }
            }
        };
        bars(&run.writes, view, width, |x, w| {
            // The new value exists from the end of the writing step.
            let written = x + view.step_width(width);
            value(pen, previous, x);
            pen.fill(x, y, w.min(4.), h, rgb(ACCENT));
            previous = written.max(x + w.min(4.)).max(start);
        });
        value(pen, previous, end);
    }

    fn paint_markers(&self, pen: &mut Pen, width: f32, height: f32) {
        let mut free = 0.;
        for marker in &self.markers {
            let x = self.view.x(marker.pos as f64, width);
            if !(-0.5..=width).contains(&x) {
                continue;
            }
            let top = OVERVIEW + RULER;
            if marker.dashed {
                let mut y = TOP;
                while y < height {
                    pen.fill(x - 0.5, y, 1., 3., alpha(marker.color, 0.45));
                    y += 6.;
                }
            } else {
                pen.fill(
                    x - 0.5,
                    top + 4.,
                    1.,
                    height - top - 4.,
                    alpha(marker.color, 0.6),
                );
            }
            // Labels give way to each other; the line itself stays.
            if x >= free {
                pen.rounded(x - 3., top + 5., 6., 6., 3., marker.color);
                let used = pen.text(
                    &marker.label,
                    x + 8.,
                    top,
                    MARKERS - 2.,
                    label(alpha(marker.color, 0.95), 11., (width - x).max(0.)),
                );
                free = x + used + 20.;
            }
        }
    }

    fn paint_playhead(&self, pen: &mut Pen, width: f32, height: f32) {
        let x = self.view.x(self.pos as f64, width);
        if !(-1. ..=width + 1.).contains(&x) {
            // Out of view: tell the direction in which it can be found.
            let (at, text) = if x < 0. {
                (0., format!("‹ {}", count(self.pos)))
            } else {
                let text = format!("{} ›", count(self.pos));
                (width - text.len() as f32 * 6.2 - 8., text)
            };
            let w = text.chars().count() as f32 * 6.6 + 12.;
            pen.rounded(at, OVERVIEW + 3., w, 17., 4., rgb(RAISED));
            pen.text(
                &text,
                at + 6.,
                OVERVIEW + 3.,
                17.,
                label(rgb(MUTED), 11., w),
            );
            return;
        }
        let top = OVERVIEW + RULER - 2.;
        pen.fill(x - 0.5, top, 1., height - top, rgb(TEXT));
        let text = count(self.pos);
        let w = text.len() as f32 * 6.6 + 12.;
        let at = (x - w / 2.).clamp(-w / 2., width + RIGHT - w);
        pen.rounded(at, OVERVIEW + 3., w, 17., 4., rgb(TEXT));
        pen.text(
            &text,
            at + 6.,
            OVERVIEW + 3.,
            17.,
            label(rgb(BG), 11., w).medium(),
        );
    }

    fn paint_hover(&self, pen: &mut Pen, width: f32, height: f32) {
        let Some((at, run, pos)) = self.hover else {
            return;
        };
        let x = f32::from(at.x) - pen.x;
        let y = f32::from(at.y) - pen.y;
        pen.fill(x, TOP, 1., height - TOP, shade(0xffffff, 0x2c));
        let Some(step) = pos.checked_sub(1) else {
            return;
        };
        let trace = &self.runs[run].trace;
        if step >= trace.len() {
            return;
        }
        let program = trace.program();
        let instruction = trace.step(step);
        let asm = program
            .target
            .disassemble(instruction.inst, instruction.pc, &program.symbols);
        let (_, frame) = trace.frame_at(step);
        let title = format!("{}   {}", count(pos), trace.function_name(frame.func));
        let code = format!("{} {}", asm.mnemonic, asm.operands);
        let access = instruction.mem.map(|m| describe_access(&m, program));
        let lines = [Some(title), Some(code), access];
        let wide = lines
            .iter()
            .flatten()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(0) as f32
            * 6.9
            + 20.;
        let tall = lines.iter().flatten().count() as f32 * 17. + 10.;
        let left = if x + 14. + wide > width + RIGHT {
            x - 14. - wide
        } else {
            x + 14.
        };
        let top = (y + 16.).min(height - tall - 4.).max(2.);
        // Above every lane, whatever was painted before.
        pen.window.paint_layer(|_| ());
        let area = pen.bounds(left, top, wide, tall);
        pen.window.paint_quad(quad(
            area,
            px(5.),
            rgb(RAISED),
            px(1.),
            rgb(0x363a43),
            BorderStyle::Solid,
        ));
        for (i, (line, color)) in lines.iter().flatten().zip([TEXT, MUTED, MUTED]).enumerate() {
            pen.text(
                line,
                left + 10.,
                top + 5. + i as f32 * 17.,
                17.,
                if i == 0 {
                    label(rgb(color), 11.5, wide).medium()
                } else {
                    label(rgb(color), 11., wide).mono()
                },
            );
        }
    }
}

/// Written addresses over time. Addresses are ranked, so distant regions sit
/// next to each other and loops over arrays show as slopes.
fn paint_writes(trace: &Trace, view: &Viewport, pen: &mut Pen, y: f32, width: f32, run: usize) {
    let stores = trace.stores();
    let rows = trace.store_rows().max(1);
    let from = stores.partition_point(|&s| ((s as usize + 1) as f64) < view.start);
    let to = stores.partition_point(|&s| (s as f64) < view.end());
    let step = view.step_width(width).clamp(1.5, 24.);
    let color = alpha(run_color(run), 0.8);
    // One pending bar per address row, extended while stores stay adjacent.
    let mut open: [Option<(f32, f32)>; WRITE_ROWS as usize] = [None; WRITE_ROWS as usize];
    let mut flush = |row: usize, (a, b): (f32, f32)| {
        // Low addresses at the bottom, like an axis.
        let line = (WRITE_ROWS as usize - 1 - row) as f32 * WRITE_ROW;
        pen.fill(a, y + line, b - a, WRITE_ROW, color);
    };
    for (k, &step_index) in (from..to).zip(&stores[from..to]) {
        let x = view.x(step_index as f64, width);
        let row =
            (u64::from(trace.store_row(k)) * u64::from(WRITE_ROWS) / u64::from(rows)) as usize;
        match &mut open[row] {
            Some((_, end)) if x <= *end + 0.5 => *end = x + step,
            slot => {
                if let Some(done) = slot.replace((x, x + step)) {
                    flush(row, done);
                }
            }
        }
    }
    for (row, slot) in open.iter().enumerate() {
        if let Some(bar) = slot {
            flush(row, *bar);
        }
    }
}

pub fn describe_access(access: &Access, program: &Program) -> String {
    let place = program
        .symbols
        .label(access.addr)
        .unwrap_or_else(|| format!("{:#x}", access.addr));
    match access.kind {
        AccessKind::Store => format!("{place} = {}", short(access.value)),
        AccessKind::Load => format!("read {} from {place}", short(access.value)),
        AccessKind::Input => format!("input {}", short(access.value)),
        AccessKind::Output => match char::from_u32(access.value as u32) {
            Some(c) => format!("output {c:?}"),
            None => format!("output {}", access.value),
        },
    }
}
