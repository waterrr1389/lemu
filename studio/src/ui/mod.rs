//! The window: one playhead over recorded runs, and views that follow it.

pub mod assets;
mod frame;
mod inspector;
mod palette;
mod panels;
mod text_input;
pub mod theme;
mod timeline;
mod toolbar;
mod viewport;
mod widgets;

use gpui::{prelude::*, *};
use rvbranch_studio::engine::{
    AccessKind, Comparison, Edit, Hop, Location, Outcome, Program, State, Trace, compare, demo,
    demo_fork,
};
use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use text_input::TextInput;
use theme::*;
use viewport::Viewport;

/// Below this width the inspector shares a column with registers and memory.
const WIDE: f32 = 1200.;
/// From here on the listing also shows the encoded instructions.
const SPACIOUS: f32 = 1360.;
const VIEW_ANIMATION: Duration = Duration::from_millis(150);

pub struct Run {
    pub name: SharedString,
    pub trace: Arc<Trace>,
    /// The run this one was forked from.
    pub parent: Option<usize>,
    /// Steps after which the selected location has a new value, from the step
    /// or from an edit, for the timeline.
    pub writes: Rc<Vec<usize>>,
    /// Positions at which it got a value, from a step or an edit.
    pub times: Rc<Vec<usize>>,
}

impl Run {
    fn follow(&mut self, selection: Option<Location>) {
        let writes = selection.map_or(vec![], |s| self.trace.writes(s));
        let touches = |edit: &Edit| match (*edit, selection) {
            (Edit::Reg(r, _), Some(Location::Reg(selected))) => r == selected,
            (Edit::Mem { addr, size, .. }, Some(Location::Mem { addr: at, size: n })) => {
                addr < at + u64::from(n) && at < addr + u64::from(size)
            }
            _ => false,
        };
        let mut times: Vec<_> = writes.iter().map(|&step| step + 1).collect();
        for (pos, edit) in self.trace.edits() {
            if touches(edit)
                && let Err(at) = times.binary_search(pos)
            {
                times.insert(at, *pos);
            }
        }
        let mut steps: Vec<_> = times.iter().map(|pos| pos.saturating_sub(1)).collect();
        steps.dedup();
        self.writes = Rc::new(steps);
        self.times = Rc::new(times);
    }
}

/// A row of the listing.
pub enum Row {
    Function(SharedString),
    Instruction(u64),
}

/// A place the user can come back to after following a cause.
#[derive(Clone, PartialEq)]
struct Place {
    run: usize,
    pos: usize,
    selection: Option<Location>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    State,
    Inspect,
    Compare,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Playhead { run: usize },
    Overview { grab: f32 },
    Pan { x: f32 },
}

pub struct Studio {
    program: Arc<Program>,
    runs: Vec<Run>,
    active: usize,
    pos: usize,
    selection: Option<Location>,
    /// The built-in example introduces itself.
    example: bool,
    /// Name last given to the window.
    title: String,

    view: Viewport,
    animation: Option<(Viewport, Viewport, Instant)>,
    /// Window bounds of the timeline, written while painting.
    timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    lanes_scroll: f32,
    /// Run last scrolled into view.
    shown_run: usize,
    hover: Option<Point<Pixels>>,
    drag: Option<Drag>,

    listing: Rc<Vec<Row>>,
    /// Index in the listing by instruction address.
    rows: HashMap<u64, usize>,
    /// Colours of each function by its entry address.
    tints: Rc<HashMap<u64, Tint>>,
    code_scroll: UniformListScrollHandle,
    memory_top: u64,
    memory_bounds: Rc<Cell<Bounds<Pixels>>>,
    show_output: bool,
    tab: Tab,

    back: Vec<Place>,
    ahead: Vec<Place>,
    compared: Option<(usize, usize, Rc<Comparison>)>,
    /// Causes of the selected value, for the place they were computed at.
    origin: Option<(Place, Rc<Vec<Hop>>)>,
    /// New value being typed for the selected location.
    editing: Option<TextInput>,
    palette: Option<palette::Palette>,
    help: bool,
    /// The file being recorded.
    busy: Option<SharedString>,
    /// Forks still running.
    forking: usize,
    /// Number of files opened; only the latest one is installed.
    opened: usize,
    message: Option<SharedString>,
    focus: FocusHandle,
}

impl Studio {
    pub fn new(
        program: Arc<Program>,
        runs: Vec<Trace>,
        example: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut studio = Self {
            program,
            runs: vec![],
            active: 0,
            pos: 0,
            selection: None,
            example,
            title: String::new(),
            view: Viewport::all(1),
            animation: None,
            timeline_bounds: Rc::default(),
            lanes_scroll: 0.,
            shown_run: 0,
            hover: None,
            drag: None,
            listing: Rc::default(),
            rows: HashMap::new(),
            tints: Rc::default(),
            code_scroll: UniformListScrollHandle::new(),
            memory_top: 0,
            memory_bounds: Rc::default(),
            show_output: false,
            tab: Tab::State,
            back: vec![],
            ahead: vec![],
            compared: None,
            origin: None,
            editing: None,
            palette: None,
            help: false,
            busy: None,
            forking: 0,
            opened: 0,
            message: None,
            focus,
        };
        studio.install(studio.program.clone(), runs);
        studio
    }

    /// Replaces everything with a freshly recorded program. The first trace
    /// is the original; the others were forked from it.
    fn install(&mut self, program: Arc<Program>, traces: Vec<Trace>) {
        self.runs.clear();
        for (i, trace) in traces.into_iter().enumerate() {
            self.runs.push(Run {
                name: format!("Run {}", i + 1).into(),
                trace: Arc::new(trace),
                parent: (i > 0).then_some(0),
                writes: Rc::default(),
                times: Rc::default(),
            });
        }
        self.list_code(&program);
        self.memory_top = program
            .symbols
            .objects()
            .next()
            .map(|s| s.addr)
            .or_else(|| {
                let trace = &self.runs[0].trace;
                let &first = trace.stores().first()?;
                Some(trace.step(first as usize).mem?.addr)
            })
            .unwrap_or(program.memory.start)
            & !15;
        self.program = program;
        self.scroll_memory_to(self.memory_top);
        self.active = 0;
        self.selection = None;
        self.back.clear();
        self.ahead.clear();
        self.compared = None;
        self.origin = None;
        self.editing = None;
        self.drag = None;
        self.hover = None;
        self.lanes_scroll = 0.;
        self.view = Viewport::all(self.longest());
        self.animation = None;
        self.pos = 0;
        self.show_position();
    }

    /// Lists the program's code and whatever else any run executed.
    fn list_code(&mut self, program: &Program) {
        self.listing = Rc::new(listing(program, &self.runs));
        self.rows = self
            .listing
            .iter()
            .enumerate()
            .filter_map(|(i, row)| match row {
                Row::Instruction(addr) => Some((*addr, i)),
                Row::Function(_) => None,
            })
            .collect();
        let entries = self.listing.windows(2).filter_map(|pair| match pair {
            [Row::Function(_), Row::Instruction(addr)] => Some(*addr),
            _ => None,
        });
        self.tints = Rc::new(entries.zip((0..).map(function_tint)).collect());
    }

    fn trace(&self) -> &Arc<Trace> {
        &self.runs[self.active].trace
    }

    fn state(&self) -> State<'_> {
        self.trace().state(self.pos)
    }

    fn longest(&self) -> usize {
        self.runs.iter().map(|r| r.trace.len()).max().unwrap_or(0)
    }

    fn plot_width(&self) -> f32 {
        timeline::plot_width(f32::from(self.timeline_bounds.get().size.width))
    }

    // Time

    /// Refreshes everything that depends on the playhead.
    fn show_position(&mut self) {
        self.show_code(match self.pos.checked_sub(1) {
            Some(step) => self.trace().step(step).pc,
            None => self.state().pc(),
        });
    }

    fn show_code(&self, pc: u64) {
        let Some(&row) = self.rows.get(&pc) else {
            return;
        };
        let (top, height) = {
            let list = self.code_scroll.0.borrow();
            let height = list.last_item_size.map_or(px(0.), |s| s.item.height);
            (-list.base_handle.offset().y, height)
        };
        let top = f32::from(top) / panels::CODE_ROW;
        let rows = f32::from(height) / panels::CODE_ROW;
        // Keep a little context around the instruction. Stepping scrolls line
        // by line, a jump puts the target in the upper third.
        let (margin, at) = (3., row as f32);
        let place = |at: f32| {
            self.code_scroll
                .scroll_to_item_strict(at.max(0.) as usize, ScrollStrategy::Top)
        };
        if at < top - 4. || at > top + rows + 4. {
            place((at - rows / 3.).floor());
        } else if at < top + margin {
            place(at - margin);
        } else if at + 1. > top + rows - margin {
            place((at + 1. + margin - rows).ceil());
        }
    }

    /// Moves the playhead within the active run.
    fn seek(&mut self, pos: usize, cx: &mut Context<Self>) {
        self.pos = pos.min(self.trace().len());
        self.editing = None;
        self.message = None;
        self.show_position();
        cx.notify();
    }

    /// Like `seek`, scrolling the timeline when the playhead leaves it.
    fn step_to(&mut self, pos: usize, cx: &mut Context<Self>) {
        self.seek(pos, cx);
        self.view = self.target_view();
        self.animation = None;
        self.view = self.view.revealing(self.pos, self.longest());
    }

    /// Moves far away and remembers where the user came from.
    fn jump(
        &mut self,
        run: usize,
        pos: usize,
        selection: Option<Location>,
        cx: &mut Context<Self>,
    ) {
        let here = self.place();
        self.activate(run);
        if let Some(selection) = selection {
            self.select(selection);
        }
        self.seek(pos, cx);
        self.look_at(self.target_view().revealing(self.pos, self.longest()));
        if self.place() != here {
            self.back.push(here);
            self.ahead.clear();
        }
    }

    fn place(&self) -> Place {
        Place {
            run: self.active,
            pos: self.pos,
            selection: self.selection,
        }
    }

    fn return_to(&mut self, back: bool, cx: &mut Context<Self>) {
        let from = if back {
            &mut self.back
        } else {
            &mut self.ahead
        };
        let Some(place) = from.pop() else { return };
        let here = self.place();
        if back {
            &mut self.ahead
        } else {
            &mut self.back
        }
        .push(here);
        self.activate(place.run);
        self.set_selection(place.selection);
        self.seek(place.pos, cx);
        self.look_at(self.target_view().revealing(self.pos, self.longest()));
    }

    fn activate(&mut self, run: usize) {
        if run != self.active {
            self.active = run;
            self.pos = self.pos.min(self.trace().len());
            self.editing = None;
        }
    }

    fn switch_run(&mut self, forward: bool, cx: &mut Context<Self>) {
        let n = self.runs.len();
        self.activate((self.active + if forward { 1 } else { n - 1 }) % n);
        self.step_to(self.pos, cx);
    }

    // Timeline view

    fn target_view(&self) -> Viewport {
        self.animation.map_or(self.view, |(_, to, _)| to)
    }

    fn look_at(&mut self, target: Viewport) {
        self.animation = (target != self.view).then(|| (self.view, target, Instant::now()));
    }

    fn animate(&mut self, window: &Window) {
        if let Some((from, to, since)) = self.animation {
            let t = since.elapsed().as_secs_f64() / VIEW_ANIMATION.as_secs_f64();
            if t >= 1. {
                self.view = to;
                self.animation = None;
            } else {
                self.view = from.between(to, 1. - (1. - t).powi(3));
                window.request_animation_frame();
            }
        }
    }

    fn zoom_at_playhead(&mut self, factor: f64, cx: &mut Context<Self>) {
        let view = self.target_view();
        let width = self.plot_width();
        let x = view.x(self.pos as f64, width);
        let x = if (0. ..=width).contains(&x) {
            x
        } else {
            width / 2.
        };
        self.look_at(view.zoomed(factor, x, width, self.longest()));
        cx.notify();
    }

    fn zoom_to_function(&mut self, cx: &mut Context<Self>) {
        let (_, frame) = self.trace().frame_at(self.pos.saturating_sub(1));
        self.look_at(Viewport::around(frame.start, frame.end, self.longest()));
        cx.notify();
    }

    fn zoom_out_fully(&mut self, cx: &mut Context<Self>) {
        self.look_at(Viewport::all(self.longest()));
        cx.notify();
    }

    // Selection and causes

    /// A search through the history, so it is repeated only after a move.
    fn update_origin(&mut self) {
        let place = self.place();
        let Some(location) = self.selection else {
            self.origin = None;
            return;
        };
        if self.origin.as_ref().is_none_or(|(at, _)| *at != place) {
            let hops = self.trace().origin(location, self.pos);
            self.origin = Some((place, Rc::new(hops)));
        }
    }

    fn select(&mut self, location: Location) {
        self.set_selection(Some(location));
        self.tab = Tab::Inspect;
    }

    fn set_selection(&mut self, selection: Option<Location>) {
        if selection == self.selection {
            return;
        }
        self.selection = selection;
        self.editing = None;
        for run in &mut self.runs {
            run.follow(selection);
        }
        if let Some(Location::Mem { addr, .. }) = selection {
            self.reveal_memory(addr);
        }
    }

    fn reveal_memory(&mut self, addr: u64) {
        self.show_output = false;
        let visible = self.memory_rows() as u64 * 16;
        if addr < self.memory_top || addr >= self.memory_top + visible {
            self.scroll_memory_to((addr & !15).saturating_sub(32));
        }
    }

    fn scroll_memory_to(&mut self, top: u64) {
        let range = &self.program.memory;
        let last = range.end - (self.memory_rows() as u64 * 16).min(range.end - range.start);
        self.memory_top = (top & !15).clamp(range.start, last);
    }

    fn memory_rows(&self) -> usize {
        let height = f32::from(self.memory_bounds.get().size.height);
        ((height / panels::MEMORY_ROW) as usize).max(1)
    }

    /// Nearest write to the selection before or after the playhead.
    fn go_to_write(&mut self, forward: bool, cx: &mut Context<Self>) {
        let times = &self.runs[self.active].times;
        let pos = if forward {
            times.get(times.partition_point(|&p| p <= self.pos))
        } else {
            let before = times.partition_point(|&p| p < self.pos);
            before.checked_sub(1).map(|i| &times[i])
        };
        match pos {
            Some(&pos) => self.jump(self.active, pos, None, cx),
            None => {
                self.message = Some(match self.selection {
                    None => "Select a register or a memory word first.".into(),
                    Some(s) => format!(
                        "{} is not written {} this point in {}.",
                        self.location_name(s),
                        if forward { "after" } else { "before" },
                        self.runs[self.active].name
                    )
                    .into(),
                });
                cx.notify();
            }
        }
    }

    fn location_name(&self, location: Location) -> String {
        match location {
            Location::Reg(r) => self.program.target.registers[r as usize].into(),
            Location::Mem { addr, .. } => self
                .program
                .symbols
                .label(addr)
                .unwrap_or_else(|| format!("0x{}", self.hex(addr))),
        }
    }

    /// Fixed-width hexadecimal for a machine word.
    fn hex(&self, value: u64) -> String {
        format!(
            "{value:0w$x}",
            w = usize::from(self.program.target.word) * 2
        )
    }

    // Runs

    fn begin_edit(&mut self, cx: &mut Context<Self>) {
        let Some(location) = self.selection else {
            self.message = Some("Select a register or a memory word to change.".into());
            return cx.notify();
        };
        if !self.can_change() {
            self.message = Some("This run has ended here. Step back to change something.".into());
            return cx.notify();
        }
        if location == Location::Reg(0) {
            self.message = Some("The zero register cannot be changed.".into());
            return cx.notify();
        }
        let value = self.trace().value(location, self.pos).unwrap_or(0);
        self.editing = Some(TextInput::selected(format!("{value:#x}")));
        self.tab = Tab::Inspect;
        cx.notify();
    }

    /// A faulting instruction may still run in a changed state.
    fn can_change(&self) -> bool {
        self.pos < self.trace().len() || matches!(self.trace().outcome(), Outcome::Fault { .. })
    }

    /// The edit that gives `location` a new value here. Changing the result
    /// of an input read changes the input itself, so the log stays honest.
    fn edit_for(&self, location: Location, value: u64) -> (usize, Edit) {
        if let (Location::Reg(r), Some(at)) = (location, self.pos.checked_sub(1)) {
            let step = self.trace().step(at);
            let reads_input = step.mem.is_some_and(|m| m.kind == AccessKind::Input);
            // Going back to the read would undo what was changed after it.
            let changed = self.trace().edits().iter().any(|e| e.0 == self.pos);
            if reads_input && !changed && step.reg.is_some_and(|(rd, _)| rd == r) {
                return (at, Edit::Input(value));
            }
        }
        let edit = match location {
            Location::Reg(r) => Edit::Reg(r, value),
            Location::Mem { addr, size } => Edit::Mem { addr, size, value },
        };
        (self.pos, edit)
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(location), Some(input)) = (self.selection, &self.editing) else {
            return;
        };
        let bits = match location {
            Location::Reg(_) => u32::from(self.program.target.word) * 8,
            Location::Mem { size, .. } => u32::from(size) * 8,
        };
        let value = match parse_value(input.text(), bits) {
            Ok(value) => value,
            Err(message) => {
                self.message = Some(message.into());
                return cx.notify();
            }
        };
        if self.trace().value(location, self.pos) == Some(value) {
            self.message = Some("That is already the value here.".into());
            return cx.notify();
        }
        let (at, edit) = self.edit_for(location, value);
        let pos = self.pos;
        let trace = self.trace().clone();
        let parent = trace.clone();
        self.editing = None;
        self.message = None;
        self.forking += 1;
        cx.notify();
        let program = self.program.clone();
        let work = cx
            .background_executor()
            .spawn(async move { trace.fork(at, edit) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.forking -= 1;
                // Another program may have been opened meanwhile.
                if !Arc::ptr_eq(&program, &this.program) {
                    return cx.notify();
                }
                // Runs may have been discarded meanwhile, this one included.
                let parent = this
                    .runs
                    .iter()
                    .position(|r| Arc::ptr_eq(&r.trace, &parent));
                let Some(parent) = parent else {
                    return cx.notify();
                };
                match result {
                    Ok(trace) => this.add_run(trace, parent, pos, cx),
                    Err(message) => this.message = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_run(&mut self, trace: Trace, parent: usize, pos: usize, cx: &mut Context<Self>) {
        let number = self
            .runs
            .iter()
            .filter_map(|r| r.name.strip_prefix("Run ")?.parse::<usize>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let mut run = Run {
            name: format!("Run {number}").into(),
            trace: Arc::new(trace),
            parent: Some(parent),
            writes: Rc::default(),
            times: Rc::default(),
        };
        run.follow(self.selection);
        self.runs.push(run);
        self.list_code(&self.program.clone());
        self.jump(self.runs.len() - 1, pos, None, cx);
    }

    fn can_discard(&self, run: usize) -> bool {
        self.runs[run].parent.is_some() && !self.runs.iter().any(|r| r.parent == Some(run))
    }

    fn discard(&mut self, run: usize, cx: &mut Context<Self>) {
        if !self.can_discard(run) {
            return;
        }
        let parent = self.runs[run].parent.unwrap_or(0);
        if self.active == run {
            self.activate(parent);
        }
        self.runs.remove(run);
        let shift = |i: usize| if i > run { i - 1 } else { i };
        self.active = shift(self.active);
        for run in &mut self.runs {
            run.parent = run.parent.map(shift);
        }
        self.back.retain(|p| p.run != run);
        self.ahead.retain(|p| p.run != run);
        for place in self.back.iter_mut().chain(&mut self.ahead) {
            place.run = shift(place.run);
        }
        self.compared = None;
        self.origin = None;
        self.step_to(self.pos, cx);
    }

    /// The run the active one is measured against: its parent, or for an
    /// original the latest fork.
    fn counterpart(&self) -> Option<usize> {
        self.runs[self.active].parent.or_else(|| {
            self.runs
                .iter()
                .rposition(|r| r.parent == Some(self.active))
        })
    }

    fn comparison(&mut self) -> Option<(usize, usize, Rc<Comparison>)> {
        let other = self.counterpart()?;
        // Parent first, whichever is active.
        let (a, b) = (self.active.min(other), self.active.max(other));
        if self.compared.as_ref().map(|c| (c.0, c.1)) != Some((a, b)) {
            let result = compare(&self.runs[a].trace, &self.runs[b].trace);
            self.compared = Some((a, b, Rc::new(result)));
        }
        self.compared.clone()
    }

    // Files

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = paths.await;
            this.update(cx, |this, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.open(path, cx);
                    }
                }
                Ok(Err(e)) => {
                    eprintln!("Cannot show a file dialog: {e:#}");
                    this.message = Some(
                        "No file dialog is available here. Drop a file on the window instead."
                            .into(),
                    );
                    cx.notify();
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.busy = Some(format!("Recording {name}").into());
        self.message = None;
        self.opened += 1;
        let ticket = self.opened;
        cx.notify();
        let work = cx.background_executor().spawn(async move { load(&path) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if ticket != this.opened {
                    return;
                }
                this.busy = None;
                match result {
                    Ok((program, traces)) => {
                        this.example = false;
                        this.install(program, traces);
                    }
                    Err(message) => this.message = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // Keyboard

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.secondary(cx);
        if self.palette.is_some() {
            return self.palette_key(event, cx);
        }
        if let Some(input) = &mut self.editing {
            match key {
                "enter" => return self.commit_edit(cx),
                "escape" => {
                    self.editing = None;
                    self.message = None;
                }
                _ => {
                    input.key(event, cx);
                    self.message = None;
                }
            }
            return cx.notify();
        }
        if self.help {
            self.help = false;
            return cx.notify();
        }
        let len = self.trace().len();
        match key {
            "q" if command => cx.quit(),
            "o" if command => self.choose_file(cx),
            "g" | "p" | "k" if command => self.open_palette(cx),
            _ if command => {}
            "left" | "right" if modifiers.alt => self.go_to_write(key == "right", cx),
            "left" | "right" if modifiers.shift => {
                let pos = self.trace().step_over(self.pos, key == "right");
                self.step_to(pos, cx);
            }
            "up" | "down" if modifiers.shift => {
                let pos = self.trace().step_out(self.pos, key == "down");
                self.jump(self.active, pos, None, cx);
            }
            "left" | "h" => self.step_to(self.pos.saturating_sub(1), cx),
            "right" | "l" => self.step_to(self.pos + 1, cx),
            "up" | "down" => self.switch_run(key == "down", cx),
            "b" => self.switch_run(true, cx),
            "home" => self.jump(self.active, 0, None, cx),
            "end" => self.jump(self.active, len, None, cx),
            "[" => self.go_to_write(false, cx),
            "]" => self.go_to_write(true, cx),
            "enter" | "w" => self.go_to_cause(cx),
            "backspace" => self.return_to(!modifiers.shift, cx),
            "e" => self.begin_edit(cx),
            "d" => self.go_to_split(cx),
            "g" | "/" => self.open_palette(cx),
            "f" => self.zoom_out_fully(cx),
            "z" => self.zoom_to_function(cx),
            "=" | "+" => self.zoom_at_playhead(0.5, cx),
            "-" => self.zoom_at_playhead(2., cx),
            "?" => {
                self.help = true;
                cx.notify();
            }
            "escape" => {
                self.message = None;
                self.set_selection(None);
                cx.notify();
            }
            _ => {}
        }
    }

    /// Where the selected value was written, or the write before that when
    /// the playhead is already there.
    fn go_to_cause(&mut self, cx: &mut Context<Self>) {
        self.go_to_write(false, cx);
    }

    fn go_to_split(&mut self, cx: &mut Context<Self>) {
        match self.comparison() {
            Some((_, _, c)) => match c.split {
                Some(step) => self.jump(self.active, step + 1, None, cx),
                None => {
                    self.message = Some("Both runs take the same path.".into());
                    cx.notify();
                }
            },
            None => {
                self.message = Some("There is only one run. Press E to fork it.".into());
                cx.notify();
            }
        }
    }
}

/// Reads and records a program; without a path, the built-in example.
pub fn load(path: &std::path::Path) -> Result<(Arc<Program>, Vec<Trace>), String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let program = Program::load(&name, &bytes).map_err(|e| format!("{name}: {e}"))?;
    let program = Arc::new(program);
    let trace = Trace::record(program.clone());
    Ok((program, vec![trace]))
}

pub fn load_demo() -> (Arc<Program>, Vec<Trace>) {
    let program = Arc::new(demo());
    let original = Trace::record(program.clone());
    let (pos, edit) = demo_fork(&original);
    let fork = original.fork(pos, edit).expect("the example forks");
    (program, vec![original, fork])
}

/// Accepts what people type: hexadecimal, signed or unsigned decimal.
fn parse_value(text: &str, bits: u32) -> Result<u64, String> {
    let text = text.trim().replace('_', "").to_lowercase();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.as_str()),
    };
    let magnitude = match digits.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => digits.parse(),
    }
    .map_err(|_| "Type a number such as 42, -1 or 0x2a.".to_string())?;
    let mask = u64::MAX >> (64 - bits);
    let fits = if negative {
        magnitude <= 1 << (bits - 1)
    } else {
        magnitude <= mask
    };
    if !fits {
        return Err(format!("The value does not fit in {bits} bits."));
    }
    Ok(if negative {
        magnitude.wrapping_neg() & mask
    } else {
        magnitude
    })
}

/// Every address that is code by declaration or was executed anyway.
fn listing(program: &Program, runs: &[Run]) -> Vec<Row> {
    let trace = &runs[0].trace;
    let start = trace.state(0);
    let mut addrs = BTreeSet::new();
    for range in &program.code {
        let mut addr = range.start;
        while addr < range.end {
            addrs.insert(addr);
            let mut bytes = [0; 4];
            start.read(addr, &mut bytes[..2]);
            addr += u64::from(program.target.instruction_len(&bytes)).max(1);
        }
    }
    let outside = |pc: u64| !program.code.iter().any(|r| r.contains(&pc));
    addrs.extend(
        runs.iter()
            .flat_map(|r| (0..r.trace.len()).map(|i| r.trace.step(i).pc))
            .filter(|&pc| outside(pc)),
    );
    let entries = |trace: &Arc<Trace>| -> Vec<u64> {
        (0..=trace.max_depth())
            .flat_map(|depth| trace.frames(depth).iter().map(|f| f.func))
            .collect()
    };
    let functions: BTreeSet<u64> = runs
        .iter()
        .flat_map(|r| entries(&r.trace))
        .chain(program.symbols.functions().map(|s| s.addr))
        .collect();
    let mut rows = Vec::with_capacity(addrs.len() + functions.len());
    for addr in addrs {
        if functions.contains(&addr) {
            // Only a run that entered an unnamed function has a name for it.
            let known = |r: &&Run| !r.trace.visits(addr).is_empty();
            let named = runs.iter().find(known).map_or(trace, |r| &r.trace);
            rows.push(Row::Function(named.function_name(addr).into()));
        }
        rows.push(Row::Instruction(addr));
    }
    rows
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.animate(window);
        if self.title != self.program.name {
            self.title = self.program.name.clone();
            window.set_window_title(&format!("{} - RVBranch Studio", self.title));
        }
        self.view = self.view.clamped(self.longest());
        let width = f32::from(window.viewport_size().width);
        let wide = width >= WIDE;
        let comparison = self.comparison();
        self.update_origin();
        let mut columns = div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.code_panel(width >= SPACIOUS, cx));
        if wide {
            columns = columns
                .child(
                    self.state_column(cx)
                        .flex_none()
                        .w(px(if width >= SPACIOUS { 512. } else { 472. })),
                )
                .child(
                    widgets::column()
                        .w(px(320.))
                        .flex_shrink_0()
                        .border_l_1()
                        .border_color(rgb(LINE))
                        .child(self.inspector(cx))
                        .child(self.compare_panel(comparison.as_ref(), cx)),
                );
        } else {
            let content = match self.tab {
                Tab::State => self.state_column(cx).flex_1().into_any_element(),
                Tab::Inspect => self.inspector(cx).into_any_element(),
                Tab::Compare => self
                    .compare_panel(comparison.as_ref(), cx)
                    .into_any_element(),
            };
            columns = columns.child(
                widgets::column()
                    .w(px(440.))
                    .flex_shrink_0()
                    .border_l_1()
                    .border_color(rgb(LINE))
                    .child(self.tabs(cx))
                    .child(content),
            );
        }
        let (_, bottom) = frame::rounded_corners(window);
        let content = widgets::column()
            .relative()
            .size_full()
            .bg(rgb(PANEL))
            .text_color(rgb(TEXT))
            .text_size(px(12.5))
            .line_height(px(18.))
            .font_family(SANS)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    this.open(path.clone(), cx);
                }
            }))
            .child(self.toolbar(window, cx))
            .child(self.timeline(window, comparison.as_ref(), cx))
            .child(columns)
            .child(
                self.status_bar()
                    .when(bottom, |s| s.rounded_b(frame::RADIUS)),
            )
            .children(self.palette_overlay(cx))
            .children(self.help.then(|| self.help_overlay(cx)));
        frame::frame(content, window)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_value;

    #[test]
    fn values_are_checked_against_the_location_width() {
        assert_eq!(parse_value("0x2A", 32), Ok(42));
        assert_eq!(parse_value(" -1 ", 32), Ok(0xffff_ffff));
        assert_eq!(parse_value("-1", 64), Ok(u64::MAX));
        assert_eq!(parse_value("-128", 8), Ok(0x80));
        assert_eq!(parse_value("0xffff_ffff", 32), Ok(0xffff_ffff));
        for (text, bits) in [("", 32), ("0x", 32), ("ten", 32), ("256", 8), ("-129", 8)] {
            assert!(parse_value(text, bits).is_err(), "{text}");
        }
    }
}
