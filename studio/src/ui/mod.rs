//! The window: a workbench for one machine, and views that follow it.

mod actions;
pub mod assets;
mod code;
mod compare;
mod console;
mod details;
mod float;
mod frame;
mod layout;
mod memory;
mod names;
mod origin;
mod palette;
mod prompt;
mod screen;
mod settings;
mod state;
#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "there is one hart")]
mod tests;
mod text_input;
pub mod theme;
mod timeline;
mod toolbar;
mod viewport;
mod welcome;
mod widgets;
mod workbench;
mod workspace;

use actions::Action;
use gpui::{prelude::*, *};
use layout::{Layout, Panel, Split};
use lemu::{
    AccessKind, Location, OnHart, Program, Step, Symbols, Wait,
    history::{Accesses, Edit, Execution, Progress, Watch},
    riscv,
};
use lemu_studio::engine::examples::EXAMPLES;
use lemu_studio::engine::{
    harts::Move,
    keys::{machine_key, terminal_bytes},
    listing::Listing,
    machine::{Line, line},
    pace::Speed,
    past::Question,
    session::{Change, Command, Status},
};
use names::{NameFile, Names, SMALL, View};
pub use settings::folder as settings_folder;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use text_input::{TextInput, float_text, parse_float, parse_value};
use widgets::Grip;
use workbench::{Do, follow_drag};
// Named, so that it is this one and not that of gpui.
use theme::rgb;
use theme::*;
pub use widgets::learn_pointer;
pub use workspace::Files;
use workspace::{Loaded, Otherwise, Prepared, Repeating, Shown, Source, Workspace};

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
    /// A position in time to go to.
    Step,
    /// Whether to go on with what forgets the runs of the program.
    Confirm,
}

/// Files that are offered again at most.
const RECENT: usize = 8;

/// What was opened before, as it is written down now.
fn read_recent(folder: &Path) -> Option<Vec<Files>> {
    let text = settings::read(folder, "recent")?;
    let files = text.lines().filter_map(Files::from_line);
    Some(files.take(RECENT).collect())
}

/// What goes from one Studio to the one that takes its window.
struct Kept {
    layout: Layout,
    recent: Vec<Files>,
    settings: Option<PathBuf>,
}

/// What a new window shows: nothing, or the files as soon as they are read.
/// With a `folder`, it takes up the layout of the last session and keeps
/// later ones there. A window begins with one kind of machine and changes
/// to the other when a program asks for it.
pub fn first(
    files: Files,
    folder: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Studio<riscv::Machine>> {
    let studio = cx.new(|cx| {
        let mut studio = Studio::new(files, window, cx);
        if let Some(folder) = folder {
            studio.remember_in(folder);
        }
        studio
    });
    Studio::guard(&studio, window, cx);
    studio
}

/// What forgets the runs of the program that is open.
enum Pending {
    Close,
    Quit,
    Open(Files),
    /// With the name of a board for the instruction set of the program.
    Source(Source, Option<&'static str>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Menu {
    Machine,
    Speed,
}

struct Drag {
    split: Split,
    from: Point<Pixels>,
    size: f32,
}

pub struct Studio<C: Shown> {
    workspace: Option<Workspace<C>>,
    /// The main window, which this is the root of.
    window: AnyWindowHandle,
    /// The file being opened.
    opening: Option<SharedString>,
    /// How far the saved run is that is being opened.
    repeating: Arc<Repeating>,
    /// Number of files opened; only the latest one is installed.
    opened: usize,
    layout: Layout,
    drag: Option<Drag>,
    /// What is dragged on time, in which window.
    time_drag: Option<(timeline::Time, timeline::Drag)>,
    /// Pointer over time, in which window.
    hover: Option<(timeline::Time, Point<Pixels>)>,
    typing: Typing,
    /// Whether the past was shown when the machine was last heard of.
    in_past: bool,
    details: details::DetailsView,
    field: Option<Field>,
    palette: Option<palette::Palette>,
    menu: Option<Menu>,
    /// What can be done with the thing that was clicked with the other button.
    context: Option<workbench::ContextMenu>,
    /// What has a window of its own.
    floats: Vec<(float::Away, AnyWindowHandle)>,
    /// The tab that is being dragged.
    tab_drag: Option<Panel>,
    /// Whether the history is being dragged out of the window.
    history_drag: bool,
    /// What part of the main window takes the pointer.
    reach: Rc<frame::Reach>,
    /// What the pointer is on, for the status bar to say what the mouse does
    /// with it.
    pointing: Option<workbench::Pointing>,
    /// The window that was used last, where questions are asked. None is the
    /// main one.
    at: Option<WindowId>,
    /// The height that the history can have at most in the window as it is,
    /// and all the height between the bars, which it has when it is large.
    history_limit: f32,
    history_room: f32,
    /// The height that the history has in a window of its own.
    own_history: f32,
    /// The bar that is being dragged of those beside what scrolls.
    grip: Grip,
    /// What waits for an answer to whether the runs may be forgotten.
    pending: Option<Pending>,
    /// What was opened before, the latest first.
    recent: Vec<Files>,
    /// The line that the keyboard has chosen where nothing is open: one of
    /// what was opened before, then of the examples.
    choice: Option<usize>,
    /// How far the list of keys is scrolled.
    keys_scroll: ScrollHandle,
    /// The sizes that the panels were last drawn in.
    shown: layout::Sizes,
    /// How far the page of what can be opened is scrolled, and whether the
    /// chosen line is still to be brought into sight.
    page: ScrollHandle,
    reveals_choice: Rc<Cell<bool>>,
    /// How far each panel is scrolled that keeps no account of it elsewhere.
    scrolls: [ScrollHandle; 9],
    /// Whether the window is drawn again and again because a search goes on.
    search_watched: bool,
    help: bool,
    /// The folder that keeps the layout between sessions. Without one,
    /// nothing is kept.
    settings: Option<PathBuf>,
    message: Option<SharedString>,
    /// Why the first screen is still there although something was to be opened.
    failed: Option<SharedString>,
    title: String,
    focus: FocusHandle,
}

/// Said when a past position cannot be shown.
const LOST: &str = "That position has not been recorded.";
const CALLED_LONG_AGO: &str = "That call began more than two million steps before.";

impl<C: Shown> Studio<C> {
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
            window: window.window_handle(),
            opening: None,
            repeating: Arc::default(),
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
            context: None,
            floats: vec![],
            tab_drag: None,
            history_drag: false,
            reach: Rc::default(),
            pointing: None,
            at: None,
            search_watched: false,
            grip: Grip::default(),
            pending: None,
            recent: vec![],
            choice: None,
            page: ScrollHandle::new(),
            keys_scroll: ScrollHandle::new(),
            shown: layout::Sizes::default(),
            reveals_choice: Rc::default(),
            scrolls: Default::default(),
            history_limit: f32::MAX,
            history_room: f32::MAX,
            own_history: 0.,
            help: false,
            settings: None,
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

    /// Takes up the layout of the last session, and keeps later ones there.
    pub fn remember_in(&mut self, folder: PathBuf) {
        if let Some(text) = settings::read(&folder, "layout") {
            self.layout = Layout::from_text(&text);
        }
        self.recent = read_recent(&folder).unwrap_or_default();
        self.settings = Some(folder);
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
            // The present waits meanwhile: nobody watches it, and what it
            // would do unseen is a surprise on the way back. Asked for until
            // it is reported: a run may have begun just before.
            if let Some(w) = &self.workspace
                && w.wants_to_run()
            {
                w.send(Command::Pause);
            }
        }
        self.in_past = past;
        if changed {
            cx.notify();
        }
    }

    /// Has the window say how far a search has come. The search itself
    /// reports only where it ends.
    fn watch_search(&mut self, cx: &mut Context<Self>) {
        let asking = |this: &Self| this.workspace.as_ref().is_some_and(Workspace::is_asking);
        if self.search_watched || !asking(self) {
            return;
        }
        self.search_watched = true;
        cx.spawn(async move |this, cx| {
            loop {
                let pause = std::time::Duration::from_millis(100);
                cx.background_executor().timer(pause).await;
                let go_on = |this: &mut Self, cx: &mut Context<Self>| {
                    cx.notify();
                    this.search_watched = asking(this);
                    this.search_watched
                };
                if !this.update(cx, go_on).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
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
        let (state, hart) = (w.state().clone(), w.on_hart().hart());
        let ticket = self.opened;
        self.opening = Some("Reading names".into());
        let work = cx.background_spawn(async move {
            let mut files = vec![];
            for (path, user) in paths {
                let file = NameFile::read(&path, user)?;
                file.add_to(&mut symbols)?;
                files.push(file);
            }
            let listing = Listing::new(OnHart::new(&state, hart), &symbols);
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
        self.guarded(Pending::Open(files.absolute()), cx);
    }

    fn open_source(
        &mut self,
        source: Source,
        board: Option<&'static C::Board>,
        cx: &mut Context<Self>,
    ) {
        let board = board.map(|board| C::board_name(board));
        self.guarded(Pending::Source(source, board), cx);
    }

    /// Does what forgets the runs of the open program, after asking if they
    /// hold something that running the program again would not bring back.
    fn guarded(&mut self, what: Pending, cx: &mut Context<Self>) {
        if !self.workspace.as_ref().is_some_and(Workspace::has_work) {
            return self.carry_out(what, cx);
        }
        self.pending = Some(what);
        // Nothing stands over the question that the keyboard answers.
        self.palette = None;
        self.menu = None;
        self.context = None;
        self.help = false;
        self.field = Some(Field {
            purpose: Purpose::Confirm,
            input: TextInput::selected(String::new()),
            problem: None,
        });
        cx.notify();
    }

    fn carry_out(&mut self, what: Pending, cx: &mut Context<Self>) {
        match what {
            Pending::Close => self.close(),
            Pending::Quit => cx.quit(),
            Pending::Open(files) => {
                let (name, _) = files.title();
                let kept = files.clone();
                let load = move |repeating: &Repeating| Loaded::new(files.read()?, None, repeating);
                self.prepare(name, Some(kept), load, cx);
            }
            Pending::Source(source, board) => {
                let name = source.name.clone();
                let load = move |repeating: &Repeating| Loaded::new(source, board, repeating);
                self.prepare(name, None, load, cx);
            }
        }
        cx.notify();
    }

    /// Puts files first among those that were opened before, and writes the
    /// list down.
    fn note_recent(&mut self, files: Files) {
        // Another Studio may have added to it.
        if let Some(kept) = self.settings.as_deref().and_then(read_recent) {
            self.recent = kept;
        }
        // Files that are chosen together arrive in any order.
        let same = |known: &Files| {
            known.opened.len() == files.opened.len()
                && known.opened.iter().all(|path| files.opened.contains(path))
        };
        self.recent.retain(|known| !same(known));
        self.recent.insert(0, files);
        self.recent.truncate(RECENT);
        if let Some(folder) = &self.settings {
            let lines: Vec<_> = self.recent.iter().filter_map(Files::to_line).collect();
            settings::write(folder, "recent", &lines.join("\n"));
        }
    }

    /// Ends the question whether the runs may be forgotten.
    fn answer(&mut self, yes: bool, cx: &mut Context<Self>) {
        self.field = None;
        if let Some(what) = self.pending.take().filter(|_| yes) {
            self.carry_out(what, cx);
        }
        cx.notify();
    }

    /// Ends Studio when its main window is to be closed, and asks there first
    /// if that forgets something.
    pub fn leave(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.at = Some(window.window_handle().window_id());
        self.guarded(Pending::Quit, cx);
    }

    /// Opens the line that the keyboard chose where nothing is open.
    fn open_choice(&mut self, choice: usize, cx: &mut Context<Self>) {
        if let Some(files) = self.recent.get(choice) {
            return self.open(files.clone(), cx);
        }
        let Some(example) = EXAMPLES.get(choice - self.recent.len()) else {
            return;
        };
        let source = Source {
            name: example.name.into(),
            bytes: example.file.into(),
            disk: example.disk.map(Into::into),
            initrd: None,
            append: None,
            answers: (example.answers)(),
            about: Some(example.about),
            names: vec![],
            harts: 1,
        };
        self.guarded(Pending::Source(source, Some(example.board)), cx);
    }

    /// Loads in the background and then replaces what is open. A program that
    /// cannot be loaded replaces nothing.
    fn prepare(
        &mut self,
        name: String,
        files: Option<Files>,
        load: impl FnOnce(&Repeating) -> Result<Loaded, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.opening = Some(format!("Opening {name}").into());
        self.message = None;
        self.failed = None;
        self.menu = None;
        self.opened += 1;
        let ticket = self.opened;
        // Nobody waits any longer for what was being opened before.
        self.repeating.give_up();
        self.repeating = Arc::default();
        let repeating = self.repeating.clone();
        let work = cx
            .background_executor()
            .spawn(async move { load(&repeating) });
        self.watch_opening(cx);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if ticket != this.opened {
                    return;
                }
                this.opening = None;
                match result.map(C::own) {
                    Ok(Ok(prepared)) => this.install(prepared, files, cx),
                    Ok(Err(other)) => this.hand_over(other, files, cx),
                    Err(problem) => this.regret(problem),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows what was prepared in place of what is open.
    fn install(&mut self, prepared: Prepared<C>, files: Option<Files>, cx: &mut Context<Self>) {
        match Workspace::new(prepared, cx) {
            Ok(workspace) => {
                self.workspace = Some(workspace);
                self.choice = None;
                self.pending = None;
                // Only what could be opened is offered again.
                if let Some(files) = files {
                    self.note_recent(files);
                }
                self.typing = Typing::Commands;
                self.field = None;
                self.palette = None;
                self.context = None;
                self.layout.restore();
            }
            Err(problem) => self.regret(problem),
        }
    }

    /// Says why nothing was opened.
    fn regret(&mut self, problem: String) {
        match self.workspace {
            None => self.failed = Some(problem.into()),
            Some(_) => self.message = Some(problem.into()),
        }
    }

    /// Leaves the window to a Studio for the other kind of machine, which shows
    /// what was prepared. Panels in windows of their own come back first: they
    /// show what this one has open.
    fn hand_over(&mut self, loaded: Loaded, files: Option<Files>, cx: &mut Context<Self>) {
        self.dock_all(cx);
        // This one may be drawn once more, as it was; only one of the two
        // writes the settings.
        let kept = Kept {
            layout: self.layout.clone(),
            recent: self.recent.clone(),
            settings: self.settings.take(),
        };
        let window = self.window;
        // Not while this one is at work: it ends when the window lets go of it.
        cx.defer(move |cx| {
            let succeed = |_, window: &mut Window, cx: &mut App| match loaded {
                Loaded::Riscv(prepared) => Studio::succeed(*prepared, kept, files, window, cx),
                Loaded::Aarch64(prepared) => Studio::succeed(*prepared, kept, files, window, cx),
            };
            window.update(cx, succeed).ok();
        });
    }

    /// Becomes what the window shows, with what the Studio before it kept.
    fn succeed(
        prepared: Prepared<C>,
        kept: Kept,
        files: Option<Files>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let studio = window.replace_root(cx, |window, cx| {
            let mut studio = Self::new(Files::default(), window, cx);
            studio.layout = kept.layout;
            studio.recent = kept.recent;
            studio.settings = kept.settings;
            studio.install(prepared, files, cx);
            studio
        });
        Self::guard(&studio, window, cx);
    }

    /// Has the main window ask this Studio before it closes. Panels in windows
    /// of their own do not outlive it, and it stays while Studio asks whether
    /// it may go.
    fn guard(studio: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let owner = studio.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            owner
                .update(cx, |studio, cx| studio.leave(window, cx))
                .is_err()
        });
    }

    /// What is being opened, and how far a saved run is.
    fn opening_words(&self) -> Option<SharedString> {
        let opening = self.opening.clone()?;
        let [done, end] = [&self.repeating.done, &self.repeating.end]
            .map(|number| number.load(std::sync::atomic::Ordering::Relaxed));
        // Most are opened before anybody could read it.
        if done == 0 {
            return Some(opening);
        }
        let percent = (u128::from(done) * 100 / u128::from(end.max(1))) as u64;
        Some(format!("{opening}: {percent} % of {} steps", widgets::count(end)).into())
    }

    /// Has the window say how far the opening is, as long as it lasts.
    fn watch_opening(&self, cx: &mut Context<Self>) {
        let ticket = self.opened;
        cx.spawn(async move |this, cx| {
            loop {
                let pause = std::time::Duration::from_millis(200);
                cx.background_executor().timer(pause).await;
                let go_on = |this: &mut Self, cx: &mut Context<Self>| {
                    cx.notify();
                    this.opened == ticket && this.opening.is_some()
                };
                if !this.update(cx, go_on).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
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
            StepAny | StepAnyBack | NextHart | PreviousHart if !w.has_harts() => false,
            Run | Step | StepOver | StepOut | StepAny | RunToCursor => !ended,
            StepBack | StepAnyBack | ToStart => w.wanted() > w.run().recording.start(),
            OverBack | OutBack => w.wanted() > w.run().recording.start(),
            RunBack => w.wanted() > 0 && !w.frame.stops.is_empty(),
            LastWrite | NextWrite => w.selection.is_some(),
            BackToNow => past || w.is_asking(),
            JumpBack | JumpForward => w.can_jump(action == JumpBack),
            Copy => w.cursor.is_some() || w.selection.is_some(),
            Branch => past || w.frame.generation > 0,
            NextRun | PreviousRun | Compare => w.frame.runs.len() > 1,
            DiscardRun => w.other_run().is_some() && !w.has_branches(),
            DropInputs => w.run().coming > 0,
            KeepInputs => w.run().dropped.is_some_and(|ahead| ahead > 0),
            Reset => w.frame.generation > 0,
            Watch => matches!(w.selection, Some(Location::Memory { .. })),
            ClearStops => !w.frame.stops.is_empty(),
            Change => w.selection.is_some_and(|s| !w.is_fixed(s)),
            SetPc => w.cursor.is_some() && !past,
            SendInterrupt => !past,
            // With nothing to clear, it leads back to now.
            ClearSelection => {
                w.selection.is_some() || w.cursor.is_some() || self.message.is_some() || past
            }
            TypeToConsole => w.takes_text() && !past,
            TypeToScreen => w.screen.is_present() && w.frame.state.has_keyboard() && !past,
            LargeScreen | ToggleScreen => w.screen.is_present(),
            ToggleFloat => self.layout.has(Panel::Float),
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
        self.context = None;
        // What was pointed at may be gone, and nothing says that it left.
        self.pointing = None;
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
                self.keys_scroll.set_offset(Point::default());
                self.help = true;
                return;
            }
            Quit => return self.guarded(Pending::Quit, cx),
            DarkTheme => return self.choose_theme(Theme::Dark),
            LightTheme => return self.choose_theme(Theme::Light),
            _ => {}
        }
        if !self.can(action) {
            // Whoever is there already needs no answer, and it would stand in
            // the place of what stopped the machine.
            let reason = self.why_not(action).filter(|_| action != BackToNow);
            if let Some(reason) = reason {
                self.message = Some(reason.into());
            }
            return;
        }
        let layout = self.layout.clone();
        let Some(w) = &mut self.workspace else { return };
        let past = w.is_past();
        // What leads far away in time leaves a way back. From the past,
        // running does too: it may go as far as the present.
        let far = matches!(
            action,
            RunBack | LastWrite | NextWrite | ToStart | BackToNow
        );
        if far || past && matches!(action, Run | RunToCursor) {
            w.leave_mark();
        }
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
            Step => w.move_on(Move::Step),
            StepOver => w.move_on(Move::Over),
            StepOut => w.move_on(Move::Out),
            StepAny if past || w.wanted() < w.state().position() => w.look_at(w.wanted() + 1),
            StepAny => w.send(Command::Step(1)),
            RunToCursor if past => {
                let target = w.target();
                w.ask(
                    Question::NextHit(target.clone(), w.wanted()),
                    Otherwise::Go(Command::RunTo(target)),
                );
            }
            RunToCursor => w.send(Command::RunTo(w.target())),
            StepBack => w.move_back(Move::Step),
            StepAnyBack => w.look_at(w.recorded().saturating_sub(1)),
            ToStart => w.look_at(w.run().recording.start()),
            BackToNow => w.back_to_now(),
            JumpBack | JumpForward => w.jump(action == JumpBack),
            GoToStep => {
                self.field = Some(Field {
                    purpose: Purpose::Step,
                    input: TextInput::selected(w.wanted().to_string()),
                    problem: None,
                });
            }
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
            OverBack => w.move_back(Move::Over),
            OutBack => w.move_back(Move::Out),
            Branch => w.branch(w.wanted(), None, false),
            NextRun | PreviousRun => w.switch_run(action == NextRun),
            RenameRun => {
                self.field = Some(Field {
                    purpose: Purpose::Rename,
                    input: TextInput::selected(w.run().name.clone()),
                    problem: None,
                });
            }
            DiscardRun => {
                if let Some(other) = w.other_run() {
                    let id = w.frame.run;
                    w.leave_run(Command::Switch(other));
                    w.send(Command::Discard(id));
                }
            }
            Compare => {
                self.layout.history_open = true;
                self.raise(float::Away::History, cx);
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
                        input: TextInput::selected(match w.is_number(location) {
                            true => float_text::<C>(value),
                            false => format!("{value:#x}"),
                        }),
                        problem: None,
                    });
                }
            }
            SetPc => {
                w.send(Command::Edit(Edit::Pc {
                    hart: w.on_hart().hart(),
                    value: w.line(),
                }));
                w.cursor = None;
            }
            SendInterrupt => {
                self.field = Some(Field {
                    purpose: Purpose::Interrupt,
                    input: TextInput::selected(C::USUAL_INTERRUPT.to_string()),
                    problem: None,
                });
            }
            NextHart | PreviousHart => {
                let harts = w.state().harts();
                let by = if action == NextHart { 1 } else { harts - 1 };
                w.look_at_hart((w.hart() + by) % harts);
            }
            ShowPc => {
                self.layout.restore();
                w.cursor = None;
                w.follow_pc();
            }
            ClearSelection => {
                // One thing at a time, the most recent first.
                let cleared = self.message.take().is_some()
                    || match w.line_is_newer {
                        true => w.cursor.take().is_some() || w.selection.take().is_some(),
                        false => w.selection.take().is_some() || w.cursor.take().is_some(),
                    };
                if !cleared {
                    w.leave_mark();
                    w.back_to_now();
                }
            }
            CursorUp | CursorDown => w.move_cursor(action == CursorDown),
            PageUp | PageDown => w.move_page(action == PageDown),
            Copy => {
                if let Some(text) = code::selected_text(&w.view()) {
                    self.copy(text, cx);
                }
            }
            TypeToConsole => {
                self.show(Panel::Console, cx);
                self.typing = Typing::Console;
            }
            TypeToScreen => {
                w.screen.ask_for();
                self.show(Panel::Screen, cx);
                self.typing = Typing::Screen;
            }
            // It has a window to itself already.
            LargeScreen if self.layout.floats(Panel::Screen) => self.show(Panel::Screen, cx),
            LargeScreen => self.maximize(Panel::Screen),
            ChooseMachine => self.menu = Some(Menu::Machine),
            ChooseSpeed => self.menu = Some(Menu::Speed),
            Welcome => self.guarded(Pending::Close, cx),
            ToggleRegisters => self.toggle(Panel::Registers, cx),
            ToggleFloat => self.toggle(Panel::Float, cx),
            ToggleControl => self.toggle(Panel::Control, cx),
            ToggleMemory => self.toggle(Panel::Memory, cx),
            ToggleConsole => self.toggle(Panel::Console, cx),
            ToggleValue => self.toggle(Panel::Value, cx),
            ToggleCalls => self.toggle(Panel::Calls, cx),
            ToggleStops => self.toggle(Panel::Stops, cx),
            ToggleScreen => {
                w.screen.ask_for();
                self.toggle(Panel::Screen, cx);
            }
            // In a window of its own, it is brought to the front instead.
            ToggleTimeline if self.layout.history_floats() => {
                self.raise(float::Away::History, cx);
            }
            ToggleTimeline => self.layout.toggle_history(),
            ToggleDock => self.layout.toggle_group(layout::Group::Dock),
            ToggleSide => self.layout.toggle_side(),
            ResetLayout => {
                self.dock_all(cx);
                self.layout = Layout::default();
            }
            Open | AddNames | AddProgramNames | Palette | GoTo | Help | Quit => {}
            DarkTheme | LightTheme => {}
        }
        if self.layout != layout {
            self.keep_layout();
        }
    }

    /// Why an action cannot be done now, for those that can be at other
    /// times.
    fn why_not(&self, action: Action) -> Option<&'static str> {
        use Action::*;
        let w = self.workspace.as_ref()?;
        Some(match action {
            StepAny | StepAnyBack | NextHart | PreviousHart if !w.has_harts() => {
                "This machine has one hart. The menu of the machine offers more."
            }
            Run | Step | StepOver | StepOut | StepAny | RunToCursor => {
                "The program has ended. Reset the machine to run it again."
            }
            RunBack if w.frame.stops.is_empty() => "Set a breakpoint or a watch to run back to.",
            RunBack | StepBack | StepAnyBack | OverBack | OutBack | ToStart => {
                "Nothing before this is recorded."
            }
            BackToNow => "This is now.",
            Reset => "The machine has not run yet.",
            Branch => "Nothing has happened yet that a branch could differ from.",
            NextRun | PreviousRun => "There is only one run. Branch off first.",
            Watch => "Select a word in memory to watch.",
            ClearStops => "There are no breakpoints or watches.",
            Change if w.selection.is_some() => "The register zero is always zero.",
            Change => "Select a register or a word in memory to change.",
            SetPc if w.cursor.is_none() => "Select a line of code first.",
            TypeToConsole if !w.takes_text() => {
                "This machine has no serial line, and asks for no number now."
            }
            TypeToScreen | LargeScreen | ToggleScreen if !w.screen.is_present() => {
                "This machine has no screen."
            }
            TypeToScreen if !w.frame.state.has_keyboard() => "This machine has no keyboard.",
            // What is left is done to the machine, and that is in the present.
            SetPc | TypeToConsole | TypeToScreen | SendInterrupt => {
                "That is not done to the past. Go back to now, or branch here."
            }
            ToggleFloat => "This machine has no floating point registers.",
            LastWrite | NextWrite => "Select a register or a word in memory first.",
            DiscardRun => "This is the only run, or others are branches of it.",
            Compare => "There is only one run. Branch off first.",
            DropInputs => "No input is still to come.",
            KeepInputs => "No dropped input is still ahead.",
            JumpBack => "No place in time was left with a jump.",
            Copy => "Select a line of code or a value first.",
            JumpForward => "There is no jump back to undo.",
            _ => return None,
        })
    }

    /// Brings a panel into sight wherever it is: in its group, or in a window
    /// of its own, which comes to the front.
    fn show(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.layout.show(panel);
        self.raise(float::Away::Panel(panel), cx);
    }

    fn toggle(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.layout.toggle(panel);
        self.raise(float::Away::Panel(panel), cx);
    }

    /// Leaves the program and offers others.
    fn close(&mut self) {
        self.workspace = None;
        self.typing = Typing::Commands;
        self.field = None;
        self.context = None;
        self.layout.restore();
    }

    /// Puts a text where it can be pasted from, and says so.
    pub(super) fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        // A long one is told by the beginning of its first line with words.
        let first = text.lines().map(str::trim).find(|line| !line.is_empty());
        let told: String = first.unwrap_or_default().chars().take(60).collect();
        let more = if told.len() < text.trim().len() {
            "…"
        } else {
            ""
        };
        self.message = Some(format!("Copied {told}{more}").into());
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.notify();
    }

    pub(super) fn show_code(&mut self, addr: u64, cx: &mut Context<Self>) {
        self.layout.restore();
        if let Some(w) = &mut self.workspace {
            w.cursor = Some(addr);
            w.line_is_newer = true;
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
            w.choose(location);
            if let Location::Memory { addr, .. } = location {
                w.reveal_memory(addr);
                self.show(Panel::Memory, cx);
            }
        }
        cx.notify();
    }

    /// Selects a value and opens its menu: what its keys would do, and what
    /// can be copied of it.
    pub(super) fn value_menu(
        &mut self,
        location: Location,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.select(location, cx);
        let Some(w) = &self.workspace.as_ref().map(Workspace::view) else {
            return;
        };
        use Action::*;
        let watches = &w.frame.stops.places.watches;
        let watched = matches!(location, Location::Memory { addr, size }
            if watches.iter().any(|watch| (watch.addr, watch.size) == (addr, u64::from(size))));
        let offered = [
            (LastWrite, "Go to its last write"),
            (NextWrite, "Go to its next write"),
            (Change, "Change it…"),
            match watched {
                true => (Watch, "Do not stop when it is written"),
                false => (Watch, "Stop when it is written"),
            },
        ];
        // Nothing is written after the present.
        let offered = offered
            .into_iter()
            .filter(|(action, _)| self.can(*action) && (*action != NextWrite || w.is_past()));
        let mut items: Vec<_> = offered
            .map(|(action, title)| (title.into(), Do::Act(action)))
            .collect();
        if let Some(value) = w.value(location) {
            let digits = w.digits(location, value);
            items.push(("Copy its value".into(), Do::Copy(digits.into())));
            if !w.is_float(location) && w.listing.find(value).is_some() {
                let title = format!("Show the code at {}", w.label(value));
                items.push((title.into(), Do::Code(value)));
            }
        }
        let name = w.name(location);
        items.push(("Copy its name".into(), Do::Copy(name.into())));
        self.open_menu(at, items, cx);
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
        // A list of keys longer than the window is read to its end.
        if self.help && !keystroke.modifiers.modified() && self.keys_scroll.max_offset().y > px(0.)
        {
            let page = self.keys_scroll.bounds().size.height - px(40.);
            let by = match key {
                "down" | "j" => Some(px(42.)),
                "up" | "k" => Some(px(-42.)),
                "pagedown" => Some(page),
                "pageup" => Some(-page),
                _ => None,
            };
            if let Some(by) = by {
                // Drawing keeps it within what there is.
                let offset = self.keys_scroll.offset();
                self.keys_scroll.set_offset(offset - point(px(0.), by));
                return cx.notify();
            }
        }
        if self.help || self.menu.is_some() || self.context.is_some() {
            self.help = false;
            self.menu = None;
            self.context = None;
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
            let asks = |w: &Workspace<C>| w.waits_for_number() && !w.is_past();
            if self.workspace.as_ref().is_some_and(asks) {
                self.act(Action::TypeToConsole, cx);
                return self.console_key(event, cx);
            }
        }
        // Where nothing is open, the keyboard chooses among what can be.
        if self.workspace.is_none() && !keystroke.modifiers.modified() {
            let lines = self.recent.len() + EXAMPLES.len();
            let choice = match (key, self.choice) {
                ("down" | "j", None) => Some(0),
                ("down" | "j", Some(at)) => Some((at + 1) % lines),
                ("up" | "k", None) => Some(lines - 1),
                ("up" | "k", Some(at)) => Some((at + lines - 1) % lines),
                ("enter", Some(at)) => return self.open_choice(at, cx),
                _ => None,
            };
            if choice.is_some() {
                self.choice = choice;
                self.reveals_choice.set(true);
                return cx.notify();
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
            let held =
                |w: &Workspace<C>| machine_key(key).is_some_and(|code| w.held.contains(&code));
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
        // A screen that had the window gives it back with the keyboard.
        if self.layout.maximized() == Some(Panel::Screen) {
            self.layout.maximize(Panel::Screen);
        }
        cx.notify();
    }

    fn field_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(field) = &mut self.field else { return };
        if field.purpose == Purpose::Confirm {
            return match event.keystroke.key.as_str() {
                "escape" => self.answer(false, cx),
                // Not the key that is still down from choosing the command.
                "enter" if !event.is_held => self.answer(true, cx),
                // There is nothing to type where the answer is yes or no.
                _ => {}
            };
        }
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
                let value = match w.is_number(location) {
                    true => parse_float(text)?,
                    false => parse_value(text, w.bits(location))?,
                };
                if w.value_to_come(location).or(w.value(location)) == Some(value) {
                    return Err("That is the value it has.".into());
                }
                w.change(location, value, start);
            }
            Purpose::Interrupt => {
                let number = u8::try_from(parse_value(text, 8)?).map_err(|e| e.to_string())?;
                w.send(Command::Send(C::interrupt(w.hart(), number)));
            }
            Purpose::Step => {
                let digits = text.chars().filter(|c| !matches!(c, ',' | '_' | ' '));
                let position = digits.collect::<String>().parse::<u64>();
                let position = position.map_err(|_| "A number of steps, such as 1,200.")?;
                // The record of a running machine ends a little before it.
                let (from, to) = (w.run().recording.start(), w.end());
                if !(from..=to).contains(&position) {
                    let (from, to) = (widgets::count(from), widgets::count(to));
                    return Err(format!("This run is recorded from step {from} to {to}."));
                }
                w.leave_mark();
                w.look_at(position);
            }
            // Answered by the key, before anything is read.
            Purpose::Confirm => {}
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
}

impl<C: Shown> Studio<C> {
    /// The ground of a window, with what all text in it has in common, and
    /// the keyboard.
    fn page(&self, focus: &FocusHandle, cx: &mut Context<Self>) -> Div {
        let here = |this: &mut Self, window: &Window, cx: &mut Context<Self>| {
            let now = Some(window.window_handle().window_id());
            // What is asked moves along, so both windows are drawn again.
            if this.at != now {
                this.at = now;
                cx.notify();
            }
        };
        widgets::column()
            .relative()
            .size_full()
            .bg(rgb(PANEL))
            .text_color(rgb(TEXT))
            .text_size(px(12.5))
            .line_height(px(18.))
            .font_family(SANS)
            .track_focus(focus)
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| here(this, window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                here(this, window, cx);
                // A tab that is being dragged goes back to where it was.
                let dragging = this.tab_drag.is_some() || this.history_drag;
                if dragging && event.keystroke.key == "escape" {
                    this.tab_drag = None;
                    this.history_drag = false;
                    cx.stop_active_drag(window);
                    return cx.notify();
                }
                // So does a stretch of time that is being chosen.
                let range = matches!(this.time_drag, Some((_, timeline::Drag::Range { .. })));
                if range && event.keystroke.key == "escape" {
                    this.time_drag = None;
                    return cx.notify();
                }
                this.key(event, cx);
            }))
            .on_key_up(cx.listener(|this, event, _, _| this.key_up(event)))
            .on_modifiers_changed(cx.listener(|this, event, _, _| this.modifiers(event)))
    }

    /// What is asked in the middle of a window, above everything else in it.
    fn overlays(&self, main: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        // Children are placed in their parent, so this one has the whole window.
        div()
            .absolute()
            .inset_0()
            .children(self.menu_overlay(main, cx))
            .children(self.palette_overlay(window, cx))
            .children(self.prompt_overlay(cx))
            .children(self.context_overlay(window, cx))
            .children(self.help.then(|| self.help_overlay(window, cx)))
    }
}

impl<C: Shown> Drop for Studio<C> {
    fn drop(&mut self) {
        self.repeating.give_up();
    }
}

impl<C: Shown> Render for Studio<C> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.workspace {
            Some(w) => format!("{} - LeMU Studio", w.source.name),
            None => "LeMU Studio".into(),
        };
        if self.title != title {
            window.set_window_title(&title);
            self.title = title;
        }
        self.watch_search(cx);
        let (_, bottom) = frame::rounded_corners(window);
        let bench = self.bench(window, cx);
        let time = self.timeline(timeline::Time::Main, cx);
        let focus = self.focus.clone();
        let asked_here = self.asked_here(window);
        let content = self
            .page(&focus, cx)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                // What it may ask is asked where the files were dropped.
                this.at = Some(window.window_handle().window_id());
                this.open(Files::from(paths.paths().to_vec()), cx);
            }))
            .child(self.toolbar(window, cx))
            .child(bench)
            .children(time)
            .children(self.drag.is_some().then(|| follow_drag(cx)))
            .child(self.tab_watcher(cx))
            .child(
                self.status_bar(window, cx)
                    .when(bottom, |s| s.rounded_b(frame::RADIUS)),
            )
            .child(self.name_watcher(cx))
            .children(asked_here.then(|| self.overlays(true, window, cx)));
        frame::frame(content, window, &self.reach)
    }
}
