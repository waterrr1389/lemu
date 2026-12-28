//! The window: a workbench for one machine, and views that follow it.

mod actions;
pub mod assets;
mod code;
mod compare;
mod console;
mod details;
mod frame;
mod layout;
mod memory;
mod names;
mod origin;
mod palette;
mod screen;
mod state;
#[cfg(test)]
mod tests;
mod text_input;
pub mod theme;
mod timeline;
mod toolbar;
mod viewport;
mod welcome;
mod widgets;
mod workspace;

use actions::Action;
use gpui::{prelude::*, *};
use layout::{Layout, Panel, Split};
use lemu::{
    AccessKind, Computer, Location, Machine, Program, Step, Symbols, Wait,
    history::{Accesses, Edit, Execution, Progress, Watch},
    riscv::Board,
};
use lemu_studio::engine::{
    keys::{machine_key, terminal_bytes},
    listing::Listing,
    machine::{Line, board_with, has_keyboard, line},
    pace::Speed,
    past::Question,
    session::{Change, Command, Status},
};
use names::{NameFile, Names, SMALL, View};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use text_input::{TextInput, float_text, parse_float, parse_value};
// Named, so that it is this one and not that of gpui.
use theme::rgb;
use theme::*;
pub use workspace::Files;
use workspace::{Otherwise, Prepared, Source, Workspace};

/// Where the keyboard goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typing {
    Commands,
    Console,
    Screen,
}

/// A value being typed, and what it is for.
struct Field {
    purpose: Purpose,
    input: TextInput,
    problem: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    Change(Location),
    Interrupt,
    Rename,
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Machine,
    Speed,
}

struct Drag {
    split: Split,
    from: Point<Pixels>,
    size: f32,
}

pub struct Studio {
    workspace: Option<Workspace>,
    /// The file being opened.
    opening: Option<SharedString>,
    /// Number of files opened; only the latest one is installed.
    opened: usize,
    layout: Layout,
    drag: Option<Drag>,
    time_drag: Option<timeline::Drag>,
    /// Pointer over the timeline.
    hover: Option<Point<Pixels>>,
    typing: Typing,
    /// Whether the past was shown when the machine was last heard of.
    in_past: bool,
    details: details::DetailsView,
    field: Option<Field>,
    palette: Option<palette::Palette>,
    menu: Option<Menu>,
    help: bool,
    /// The screen fills the window.
    large_screen: bool,
    message: Option<SharedString>,
    /// Why the first screen is still there although something was to be opened.
    failed: Option<SharedString>,
    title: String,
    focus: FocusHandle,
}

/// Said when a past position cannot be shown.
const LOST: &str = "That position has not been recorded.";
const CALLED_LONG_AGO: &str = "That call began more than two million steps before.";

impl Studio {
    pub fn new(files: Files, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // A key released in another window is never reported here.
        cx.observe_window_activation(window, |studio, window, cx| {
            if !window.is_window_active() {
                studio.release_keys();
                cx.notify();
            }
        })
        .detach();
        let mut studio = Self {
            workspace: None,
            opening: None,
            opened: 0,
            layout: Layout::default(),
            drag: None,
            time_drag: None,
            hover: None,
            typing: Typing::Commands,
            in_past: false,
            details: Default::default(),
            field: None,
            palette: None,
            menu: None,
            help: false,
            large_screen: false,
            message: None,
            failed: None,
            title: String::new(),
            focus,
        };
        if !files.opened.is_empty() {
            studio.open(files, cx);
        }
        studio
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(w) = &mut self.workspace else { return };
        let (changed, message) = w.refresh(self.time_drag.is_some());
        w.order_comparison(cx);
        if let Some(message) = message {
            self.message = Some(message.into());
        }
        let past = w.is_past();
        if !past && w.has_ended() && self.typing != Typing::Commands {
            self.stop_typing(cx);
        }
        if past {
            self.release_keys();
            // Whoever goes to the past wants to move in it. Clicking a place to
            // type at takes the keyboard again, and then leads nowhere.
            if !self.in_past {
                self.typing = Typing::Commands;
            }
        }
        self.in_past = past;
        if changed {
            cx.notify();
        }
    }

    // Opening

    /// Has files chosen, and passes them on.
    fn choose_files(
        &mut self,
        prompt: &'static str,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = paths.await;
            this.update(cx, |this, cx| match chosen {
                Ok(Ok(Some(paths))) => then(this, paths, cx),
                Ok(Err(e)) => {
                    eprintln!("Cannot show a file dialog: {e:#}");
                    this.say(
                        "No file dialog is available here. Name the files on the command line.",
                        cx,
                    );
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let then = |this: &mut Self, paths, cx: &mut Context<Self>| {
            this.open(Files::from(paths), cx);
        };
        self.choose_files("Open", then, cx);
    }

    fn choose_names(&mut self, user: bool, cx: &mut Context<Self>) {
        let then = move |this: &mut Self, paths: Vec<PathBuf>, cx: &mut Context<Self>| {
            let names = paths.into_iter().map(|path| (path, user)).collect();
            this.add_names(names, cx);
        };
        self.choose_files("Add names", then, cx);
    }

    /// Reads further names in the background and gives them to what is open.
    fn add_names(&mut self, paths: Vec<(PathBuf, bool)>, cx: &mut Context<Self>) {
        let Some(w) = &self.workspace else { return };
        let mut symbols = Symbols::clone(&w.symbols);
        let state = w.state().clone();
        let ticket = self.opened;
        self.opening = Some("Reading names".into());
        let work = cx.background_spawn(async move {
            let mut files = vec![];
            for (path, user) in paths {
                let file = NameFile::read(&path, user)?;
                file.add_to(&mut symbols)?;
                files.push(file);
            }
            let listing = Listing::new(&state, &symbols);
            Ok::<_, String>((files, Arc::new(symbols), listing))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                // Something else may have been opened meanwhile.
                if ticket != this.opened {
                    return;
                }
                this.opening = None;
                match (result, &mut this.workspace) {
                    (Ok((files, symbols, listing)), Some(w)) => {
                        w.take_names(files, symbols, listing);
                    }
                    (Err(problem), _) => this.message = Some(problem.into()),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens a program, which may come with its disk.
    fn open(&mut self, files: Files, cx: &mut Context<Self>) {
        let names = files.opened.iter().filter_map(|path| path.file_name());
        let names: Vec<_> = names.map(|name| name.to_string_lossy()).collect();
        let name = names.join(" and ");
        self.prepare(name, move || Prepared::new(files.read()?, None), cx);
    }

    fn open_source(
        &mut self,
        source: Source,
        board: Option<&'static Board>,
        cx: &mut Context<Self>,
    ) {
        let name = source.name.clone();
        self.prepare(name, move || Prepared::new(source, board), cx);
    }

    /// Loads in the background and then replaces what is open. A program that
    /// cannot be loaded replaces nothing.
    fn prepare(
        &mut self,
        name: String,
        load: impl FnOnce() -> Result<Prepared, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.opening = Some(format!("Opening {name}").into());
        self.message = None;
        self.failed = None;
        self.menu = None;
        self.opened += 1;
        let ticket = self.opened;
        let work = cx.background_executor().spawn(async move { load() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if ticket != this.opened {
                    return;
                }
                this.opening = None;
                match result.and_then(|prepared| Workspace::new(prepared, cx)) {
                    Ok(workspace) => {
                        this.workspace = Some(workspace);
                        this.typing = Typing::Commands;
                        this.field = None;
                        this.palette = None;
                        this.large_screen = false;
                    }
                    Err(problem) if this.workspace.is_none() => this.failed = Some(problem.into()),
                    Err(problem) => this.message = Some(problem.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn say(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.message = Some(message.into());
        cx.notify();
    }

    // Actions

    fn can(&self, action: Action) -> bool {
        use Action::*;
        // The theme in use is not on offer.
        match action {
            DarkTheme => return theme::current() != Theme::Dark,
            LightTheme => return theme::current() != Theme::Light,
            _ => {}
        }
        let Some(w) = &self.workspace else {
            return matches!(action, Open | Palette | Help | Quit);
        };
        let past = w.is_past();
        let ended = !past && matches!(w.frame.status, Status::Halted(_));
        match action {
            Run | Step | StepOver | StepOut | RunToCursor => !ended,
            StepBack | ToStart => w.wanted() > w.run().recording.start(),
            OverBack | OutBack => w.wanted() > w.run().recording.start(),
            RunBack => w.wanted() > 0 && !w.frame.stops.is_empty(),
            LastWrite | NextWrite => w.selection.is_some(),
            BackToNow => past || w.is_asking(),
            Branch => past || w.frame.generation > 0,
            NextRun | PreviousRun | Compare => w.frame.runs.len() > 1,
            DiscardRun => w.other_run().is_some() && !w.has_branches(),
            DropInputs => w.run().coming > 0,
            KeepInputs => w.run().dropped.is_some_and(|ahead| ahead > 0),
            Reset => w.frame.generation > 0,
            Watch => matches!(w.selection, Some(Location::Memory { .. })),
            ClearStops => !w.frame.stops.is_empty(),
            Change => w.selection.is_some_and(|s| s != Location::Register(0)),
            SetPc => w.cursor.is_some() && !past,
            SendInterrupt => !past,
            ClearSelection => w.selection.is_some() || w.cursor.is_some() || self.message.is_some(),
            TypeToConsole => w.takes_text() && !past,
            TypeToScreen => w.screen.is_present() && has_keyboard(&w.frame.state) && !past,
            LargeScreen | ToggleScreen => w.screen.is_present(),
            _ => true,
        }
    }

    /// Changes the colours of the window at once.
    fn choose_theme(&mut self, theme: Theme) {
        if let Err(error) = theme::choose(theme) {
            self.message = Some(format!("The theme will not be remembered: {error}").into());
        }
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        use Action::*;
        self.palette = None;
        self.menu = None;
        if action != ClearSelection {
            self.message = None;
        }
        cx.notify();
        match action {
            Open => return self.choose_file(cx),
            AddNames | AddProgramNames if self.workspace.is_some() => {
                return self.choose_names(action == AddProgramNames, cx);
            }
            Palette => return self.open_palette(true, cx),
            GoTo if self.workspace.is_some() => return self.open_palette(false, cx),
            Help => {
                self.help = true;
                return;
            }
            Quit => return cx.quit(),
            DarkTheme => return self.choose_theme(Theme::Dark),
            LightTheme => return self.choose_theme(Theme::Light),
            _ => {}
        }
        if !self.can(action) {
            if let Some(reason) = self.why_not(action) {
                self.message = Some(reason.into());
            }
            return;
        }
        let Some(w) = &mut self.workspace else { return };
        let past = w.is_past();
        match action {
            // In the past, running and stepping follow the record. At its end
            // they go on in the present.
            Run if past => {
                let places = w.frame.stops.clone();
                if places.is_empty() {
                    w.back_to_now();
                    w.send(Command::Run);
                } else {
                    w.ask(
                        Question::NextHit(places, w.wanted()),
                        Otherwise::Go(Command::Run),
                    );
                }
            }
            Run => w.send(if w.wants_to_run() {
                Command::Pause
            } else {
                Command::Run
            }),
            Step if past || w.wanted() < w.state().position() => w.look_at(w.wanted() + 1),
            Step => w.send(Command::Step(1)),
            StepOver | StepOut if past => {
                let question = match action {
                    StepOver => Question::Over(w.wanted()),
                    _ => Question::Out(w.wanted()),
                };
                w.ask(question, Otherwise::Say(LOST.into()));
            }
            StepOver => w.send(Command::StepOver),
            StepOut => w.send(Command::StepOut),
            RunToCursor if past => {
                let target = w.target();
                w.ask(
                    Question::NextHit(target.clone(), w.wanted()),
                    Otherwise::Go(Command::RunTo(target)),
                );
            }
            RunToCursor => w.send(Command::RunTo(w.target())),
            StepBack => w.look_at(w.recorded().saturating_sub(1)),
            ToStart => w.look_at(w.run().recording.start()),
            BackToNow => w.back_to_now(),
            RunBack => {
                let places = w.frame.stops.clone();
                w.ask(
                    Question::LastHit(places, w.recorded()),
                    Otherwise::Say("Nothing stopped here before this point.".into()),
                );
            }
            LastWrite => {
                if let Some(location) = w.selection {
                    w.go_to_write(location, w.wanted(), false);
                }
            }
            NextWrite => {
                if let Some(location) = w.selection {
                    w.go_to_write(location, w.wanted(), true);
                }
            }
            OverBack => {
                let question = Question::OverBack(w.recorded());
                w.ask(question, Otherwise::Say(CALLED_LONG_AGO.into()));
            }
            OutBack => {
                let question = Question::OutBack(w.recorded());
                w.ask(question, Otherwise::Say(CALLED_LONG_AGO.into()));
            }
            Branch => w.branch(w.wanted(), None, false),
            NextRun | PreviousRun => w.switch_run(action == NextRun),
            RenameRun => {
                self.field = Some(Field {
                    purpose: Purpose::Rename,
                    input: TextInput::selected(w.run().name.clone()),
                    problem: None,
                });
                self.layout.show(Panel::Details);
            }
            DiscardRun => {
                if let Some(other) = w.other_run() {
                    let id = w.frame.run;
                    w.leave_run(Command::Switch(other));
                    w.send(Command::Discard(id));
                }
            }
            Compare => {
                self.layout.show(Panel::Details);
                self.details.show_comparison();
            }
            DropInputs => w.send(Command::DropInputs),
            KeepInputs => w.send(Command::KeepInputs),
            ZoomIn => w.zoom(0.5),
            ZoomOut => w.zoom(2.),
            ZoomAll => w.show_all(),
            Reset => {
                w.back_to_now();
                w.leave_run(Command::Reset);
                w.cursor = None;
            }
            Breakpoint => {
                let line = w.line();
                w.toggle_breakpoint(line);
            }
            Watch => {
                if let Some(Location::Memory { addr, size }) = w.selection {
                    w.toggle_watch(addr, u64::from(size));
                }
            }
            ClearStops => w.change_stops(|stops| *stops = Default::default()),
            Change => {
                if let Some(location) = w.selection {
                    let value = w.value(location).unwrap_or(0);
                    self.field = Some(Field {
                        purpose: Purpose::Change(location),
                        input: TextInput::selected(match w.is_float(location) {
                            true => float_text(value),
                            false => format!("{value:#x}"),
                        }),
                        problem: None,
                    });
                    self.layout.show(Panel::Details);
                }
            }
            SetPc => {
                w.send(Command::Edit(Edit::Pc(w.line())));
                w.cursor = None;
            }
            SendInterrupt => {
                self.field = Some(Field {
                    purpose: Purpose::Interrupt,
                    input: TextInput::selected("11".into()),
                    problem: None,
                });
                self.layout.show(Panel::Details);
            }
            ShowPc => {
                w.cursor = None;
                w.follow_pc();
            }
            ClearSelection => {
                // One thing at a time, the most recent first.
                if self.message.take().is_none()
                    && w.cursor.take().is_none()
                    && w.selection.take().is_none()
                {
                    w.back_to_now();
                }
            }
            CursorUp | CursorDown => w.move_cursor(action == CursorDown),
            TypeToConsole => {
                self.layout.show(Panel::Console);
                self.typing = Typing::Console;
            }
            TypeToScreen => {
                w.screen.ask_for();
                self.layout.show(Panel::Screen);
                self.typing = Typing::Screen;
            }
            LargeScreen => {
                w.screen.ask_for();
                self.large_screen ^= true;
                if self.large_screen && has_keyboard(&w.frame.state) {
                    self.typing = Typing::Screen;
                }
            }
            ChooseMachine => self.menu = Some(Menu::Machine),
            ChooseSpeed => self.menu = Some(Menu::Speed),
            Welcome => self.close(),
            ToggleRegisters => self.layout.toggle(Panel::Registers),
            ToggleMemory => self.layout.toggle(Panel::Memory),
            ToggleConsole => self.layout.toggle(Panel::Console),
            ToggleDetails => self.layout.toggle(Panel::Details),
            ToggleScreen if !w.screen.is_used() => {
                w.screen.ask_for();
                self.layout.show(Panel::Screen);
            }
            ToggleScreen => self.layout.toggle(Panel::Screen),
            ToggleTimeline => self.layout.toggle(Panel::Timeline),
            ResetLayout => self.layout = Layout::default(),
            Open | AddNames | AddProgramNames | Palette | GoTo | Help | Quit => {}
            DarkTheme | LightTheme => {}
        }
    }

    fn why_not(&self, action: Action) -> Option<&'static str> {
        use Action::*;
        self.workspace.as_ref()?;
        Some(match action {
            Run | Step | StepOver | StepOut | RunToCursor => {
                "The program has ended. Reset the machine to run it again."
            }
            Watch => "Select a word in memory to watch.",
            Change => "Select a register or a word in memory to change.",
            SetPc => "Select a line of code first.",
            TypeToConsole => "This machine has no console to type to.",
            TypeToScreen | LargeScreen | ToggleScreen => "This machine has no screen.",
            LastWrite | NextWrite => "Select a register or a word in memory first.",
            DiscardRun => "This is the only run, or others are branches of it.",
            Compare => "There is only one run. Branch off first.",
            DropInputs => "No input is still to come.",
            KeepInputs => "No dropped input is still ahead.",
            RunBack => "Set a breakpoint or a watch to run back to.",
            _ => return None,
        })
    }

    /// Leaves the program and offers others.
    fn close(&mut self) {
        self.workspace = None;
        self.typing = Typing::Commands;
        self.field = None;
        self.large_screen = false;
    }

    fn show_code(&mut self, addr: u64, cx: &mut Context<Self>) {
        if let Some(w) = &mut self.workspace {
            w.cursor = Some(addr);
            w.show_code(addr);
            if w.listing.find(addr).is_none() {
                self.message = Some("There is no code at this address now.".into());
            }
        }
        cx.notify();
    }

    fn select(&mut self, location: Location, cx: &mut Context<Self>) {
        self.field = None;
        self.typing = Typing::Commands;
        if let Some(w) = &mut self.workspace {
            w.selection = Some(location);
            if let Location::Memory { addr, .. } = location {
                w.reveal_memory(addr);
            }
        }
        cx.notify();
    }

    fn set_speed(&mut self, speed: Speed, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(w) = &self.workspace {
            w.send(Command::Speed(speed));
        }
        cx.notify();
    }

    // Keyboard

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        if self.palette.is_some() {
            return self.palette_key(event, cx);
        }
        if self.field.is_some() {
            return self.field_key(event, cx);
        }
        if self.help || self.menu.is_some() {
            self.help = false;
            self.menu = None;
            return cx.notify();
        }
        if self.typing != Typing::Commands && key == "escape" && keystroke.modifiers.shift {
            self.stop_typing(cx);
            return;
        }
        let past = self.workspace.as_ref().is_some_and(Workspace::is_past);
        if past && self.typing != Typing::Commands {
            // What is meant for the machine must not become a command.
            if key == "escape" {
                return self.stop_typing(cx);
            }
            return self.say(
                "Nothing was typed: this is the past. Go back to now, or branch here.",
                cx,
            );
        }
        match self.typing {
            Typing::Console => return self.console_key(event, cx),
            Typing::Screen => {
                if !event.is_held {
                    self.press_key(key, true);
                }
                return;
            }
            Typing::Commands => {}
        }
        // A program that asks for a number gets what looks like one.
        let numeric = matches!(key.as_bytes(), [b'0'..=b'9' | b'-']);
        if numeric && !keystroke.modifiers.modified() {
            let asks = |w: &Workspace| w.waits_for_number() && !w.is_past();
            if self.workspace.as_ref().is_some_and(asks) {
                self.act(Action::TypeToConsole, cx);
                return self.console_key(event, cx);
            }
        }
        if let Some(action) = actions::action_for(keystroke) {
            self.act(action, cx);
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent) {
        self.press_key(&event.keystroke.key, false);
    }

    /// Modifiers are ordinary keys of the machine.
    fn modifiers(&mut self, event: &ModifiersChangedEvent) {
        let now = event.modifiers;
        for (key, down) in [
            ("shift", now.shift),
            ("control", now.control),
            ("alt", now.alt),
        ] {
            let held = |w: &Workspace| machine_key(key).is_some_and(|code| w.held.contains(&code));
            if self.workspace.as_ref().is_some_and(held) != down {
                self.press_key(key, down);
            }
        }
    }

    /// Presses a key of the machine while the screen has the keyboard, or
    /// releases one that is held.
    fn press_key(&mut self, key: &str, down: bool) {
        let (Some(w), Some(code)) = (&mut self.workspace, machine_key(key)) else {
            return;
        };
        // Keys would go to a present that is not shown.
        let has_keyboard = self.typing == Typing::Screen && !w.is_past();
        let changes = if down {
            has_keyboard && w.held.insert(code)
        } else {
            w.held.remove(&code)
        };
        if changes {
            w.press(code, down);
        }
    }

    fn release_keys(&mut self) {
        if let Some(w) = &mut self.workspace {
            w.release_keys();
        }
    }

    fn stop_typing(&mut self, cx: &mut Context<Self>) {
        self.release_keys();
        self.typing = Typing::Commands;
        self.large_screen = false;
        cx.notify();
    }

    fn field_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(field) = &mut self.field else { return };
        match event.keystroke.key.as_str() {
            "escape" => self.field = None,
            "enter" => {
                // Shift keeps a branch paused at its beginning.
                let problem = self.commit_field(!event.keystroke.modifiers.shift);
                match (problem, &mut self.field) {
                    (Err(problem), Some(field)) => field.problem = Some(problem),
                    _ => self.field = None,
                }
            }
            _ => {
                field.input.key(event, cx);
                field.problem = None;
            }
        }
        cx.notify();
    }

    fn commit_field(&mut self, start: bool) -> Result<(), String> {
        let (Some(field), Some(w)) = (&self.field, &mut self.workspace) else {
            return Ok(());
        };
        let text = field.input.text();
        match field.purpose {
            Purpose::Change(location) => {
                let value = match w.is_float(location) {
                    true => parse_float(text)?,
                    false => parse_value(text, w.bits(location))?,
                };
                if w.value_to_come(location).or(w.value(location)) == Some(value) {
                    return Err("That is the value it has.".into());
                }
                w.change(location, value, start);
            }
            Purpose::Interrupt => {
                let cause = u8::try_from(parse_value(text, 8)?).map_err(|e| e.to_string())?;
                w.send(Command::Send(lemu::Input::Interrupt(cause)));
            }
            Purpose::Rename => {
                let name = text.trim();
                if name.is_empty() {
                    return Err("A run needs a name.".into());
                }
                w.send(Command::Rename(w.frame.run, name.into()));
            }
        }
        Ok(())
    }

    // Panels

    fn split_handle(&self, split: Split, cx: &mut Context<Self>) -> Stateful<Div> {
        let vertical = matches!(split, Split::State | Split::Details);
        let handle = div()
            .id(("split", split as usize))
            .debug_selector(|| format!("{split:?}"))
            .absolute()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        this.layout.resize(split, Layout::default().wanted(split));
                        cx.notify();
                    }
                    this.drag = Some(Drag {
                        split,
                        from: e.position,
                        size: this.layout.wanted(split),
                    });
                    cx.notify();
                }),
            );
        let active = self.drag.as_ref().is_some_and(|d| d.split == split);
        let line = div().bg(rgb(if active { ACCENT } else { LINE }));
        // The line is thin, the part that can be grabbed is not.
        if vertical {
            handle
                .left(px(-3.))
                .top_0()
                .h_full()
                .w(px(7.))
                .cursor(CursorStyle::ResizeLeftRight)
                .child(line.ml(px(3.)).w(px(1.)).h_full())
        } else {
            handle
                .left_0()
                .top(px(-3.))
                .w_full()
                .h(px(7.))
                .cursor(CursorStyle::ResizeUpDown)
                .child(line.mt(px(3.)).h(px(1.)).w_full())
        }
    }

    fn dragged(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return cx.notify();
        }
        let by = event.position - drag.from;
        let change = match drag.split {
            Split::State | Split::Details => -f32::from(by.x),
            Split::Console => -f32::from(by.y),
            Split::Registers | Split::Screen | Split::Calls => f32::from(by.y),
        };
        self.layout.resize(drag.split, drag.size + change);
        cx.notify();
    }

    fn bench(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let shows_time = self.workspace.is_some() && self.layout.shows(Panel::Timeline);
        let timeline = if shows_time {
            self.timeline_height()
        } else {
            0.
        };
        let bars = toolbar::HEIGHT + toolbar::STATUS_HEIGHT + timeline;
        let area = window.viewport_size();
        let (width, height) = (f32::from(area.width), f32::from(area.height) - bars);
        let Some(w) = &mut self.workspace else {
            return self.welcome(cx);
        };
        let screen = w.update_screen(window);
        if self.large_screen && screen {
            return div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(self.screen_panel(true, cx));
        }
        let sizes = self.layout.sizes(width, height, screen);
        let mut main = widgets::column().flex_1().min_w_0();
        if sizes.screen > 0. {
            main = main.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .h(px(sizes.screen))
                    .child(self.screen_panel(false, cx)),
            );
        }
        main = main.child(
            widgets::column()
                .relative()
                .flex_1()
                .child(self.code_panel(width - sizes.state - sizes.details, cx))
                .when(sizes.screen > 0., |s| {
                    s.child(self.split_handle(Split::Screen, cx))
                }),
        );
        let mut upper = div().flex().flex_1().min_h_0().child(main);
        if sizes.state > 0. {
            upper = upper.child(
                div()
                    .relative()
                    .flex()
                    .flex_shrink_0()
                    .w(px(sizes.state))
                    .child(self.state_column(sizes.registers, cx))
                    .child(self.split_handle(Split::State, cx)),
            );
        }
        if sizes.details > 0. {
            upper = upper.child(
                div()
                    .relative()
                    .flex()
                    .flex_shrink_0()
                    .w(px(sizes.details))
                    .child(self.details(cx))
                    .child(self.split_handle(Split::Details, cx)),
            );
        }
        let bench = widgets::column().flex_1().child(upper);
        if sizes.console > 0. {
            bench.child(
                div()
                    .relative()
                    .flex()
                    .flex_shrink_0()
                    .h(px(sizes.console))
                    .child(self.console_panel(cx))
                    .child(self.split_handle(Split::Console, cx)),
            )
        } else {
            bench
        }
    }
}

/// Follows the pointer wherever it is, not only over what lets it through.
fn follow_drag(cx: &mut Context<Studio>) -> impl IntoElement + use<> {
    let studio = cx.weak_entity();
    let listen = move |_, (), window: &mut Window, _: &mut App| {
        window.on_mouse_event({
            let studio = studio.clone();
            move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    studio.update(cx, |this, cx| this.dragged(event, cx)).ok();
                }
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let end = |this: &mut Studio, cx: &mut Context<Studio>| {
                    this.drag = None;
                    cx.notify();
                };
                studio.update(cx, end).ok();
            }
        });
    };
    canvas(|_, _, _| (), listen).absolute()
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.workspace {
            Some(w) => format!("{} - LeMU Studio", w.source.name),
            None => "LeMU Studio".into(),
        };
        if self.title != title {
            window.set_window_title(&title);
            self.title = title;
        }
        let (_, bottom) = frame::rounded_corners(window);
        let bench = self.bench(window, cx);
        let time = self.layout.shows(Panel::Timeline) && !self.large_screen;
        let time = time.then(|| self.timeline(cx)).flatten();
        let resize = (time.is_some() && self.has_calls()).then(|| {
            let bottom = toolbar::HEIGHT + self.timeline_height();
            self.split_handle(Split::Calls, cx).top(px(bottom - 4.))
        });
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
            .on_key_up(cx.listener(|this, event, _, _| this.key_up(event)))
            .on_modifiers_changed(cx.listener(|this, event, _, _| this.modifiers(event)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.open(Files::from(paths.paths().to_vec()), cx);
            }))
            .child(self.toolbar(window, cx))
            .children(time)
            .child(bench)
            .children(resize)
            .children(self.drag.is_some().then(|| follow_drag(cx)))
            .child(
                self.status_bar(cx)
                    .when(bottom, |s| s.rounded_b(frame::RADIUS)),
            )
            .child(self.name_watcher(cx))
            .children(self.menu_overlay(cx))
            .children(self.palette_overlay(cx))
            .children(self.help.then(|| self.help_overlay(cx)));
        frame::frame(content, window)
    }
}
