//! An open program: its machine, and how it is being looked at.

use super::{screen::ScreenView, text_input::TextInput, viewport::Viewport, *};
use lemu::{
    Computer, InstructionSet, Isa, OnHart, Saved, Snapshot, Symbols, aarch64, history::Event, riscv,
};
use lemu_studio::engine::{
    harts::Move,
    listing::Listing,
    machine::Kind,
    past::{Answer, Moment, Past, Question, Survey, is_edited, writes},
    session::{Cause, Change, Command, Frame, Run, RunId, Session, Status},
    stops::Stops,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::{
    collections::{BTreeSet, HashMap},
    time::{Duration, Instant},
};

/// How many harts a machine can have.
pub const HARTS: std::ops::RangeInclusive<u8> = 1..=8;

/// Where a program and what goes with it come from.
#[derive(Clone)]
pub struct Source {
    pub name: String,
    /// A program, or a saved run, which has its program and what goes with it in it.
    pub bytes: Arc<[u8]>,
    /// What the disk of the machine contains at the start.
    pub disk: Option<Arc<[u8]>>,
    /// The RAM disk that a kernel finds in memory.
    pub initrd: Option<Arc<[u8]>>,
    /// The command line of a kernel.
    pub append: Option<String>,
    /// Answers the program will ask for, if they are known in advance.
    pub answers: Vec<u64>,
    pub about: Option<&'static str>,
    /// Files with further names.
    pub names: Vec<NameFile>,
    /// How many harts the machine has.
    pub harts: u8,
}

/// Everything that takes time to prepare, done before it is shown.
pub struct Prepared<C: Kind> {
    pub source: Source,
    pub board: &'static C::Board,
    pub program: Program,
    pub execution: Execution<C>,
    /// Where a reset leads, if that is not `execution` itself.
    pub origin: Option<Execution<C>>,
    /// The position to look at, and the hart that goes on there, if it is in the past.
    pub shown: Option<(u64, u8)>,
    /// What happened in a saved run, and what will still arrive.
    pub saved: Vec<(u64, Event<C::Input>)>,
    pub listing: Listing,
}

/// What was prepared, for the kind of machine that the program is written for.
pub enum Loaded {
    Riscv(Box<Prepared<riscv::Machine>>),
    Aarch64(Box<Prepared<aarch64::Machine>>),
}

impl Loaded {
    /// Prepares a program or a saved run. This is where the kind of machine is
    /// chosen: by the instruction set of the program. A `board` is one of that
    /// instruction set, by its name.
    pub fn new(
        source: Source,
        board: Option<&'static str>,
        repeating: &Repeating,
    ) -> Result<Self, String> {
        let named = |e: String| format!("{}: {e}", source.name);
        let program = match Saved::is_saved(&source.bytes) {
            true => {
                let saved = Saved::from_bytes(&source.bytes).map_err(named)?;
                Program::load(&saved.source.name, &saved.source.file)
            }
            false => Program::load(&source.name, &source.bytes),
        };
        Ok(match program.map_err(named)?.instruction_set() {
            InstructionSet::Riscv(_) => Self::Riscv(Self::of(source, board, repeating)?.into()),
            InstructionSet::Aarch64 => Self::Aarch64(Self::of(source, board, repeating)?.into()),
        })
    }

    fn of<C: Kind>(
        source: Source,
        board: Option<&'static str>,
        repeating: &Repeating,
    ) -> Result<Prepared<C>, String> {
        let found = board.map(|name| {
            let board = C::board(name);
            board.ok_or_else(|| format!("{}: there is no machine called {name}", source.name))
        });
        Prepared::new(source, found.transpose()?, repeating)
    }
}

/// A kind of machine that a window shows.
pub trait Shown: Kind {
    /// What was prepared, if it is for this kind of machine.
    fn own(loaded: Loaded) -> Result<Prepared<Self>, Loaded>;
}

impl Shown for riscv::Machine {
    fn own(loaded: Loaded) -> Result<Prepared<Self>, Loaded> {
        match loaded {
            Loaded::Riscv(prepared) => Ok(*prepared),
            other => Err(other),
        }
    }
}

impl Shown for aarch64::Machine {
    fn own(loaded: Loaded) -> Result<Prepared<Self>, Loaded> {
        match loaded {
            Loaded::Aarch64(prepared) => Ok(*prepared),
            other => Err(other),
        }
    }
}

/// How far a saved run is executed again. Whoever waits for that can give it up.
#[derive(Default)]
pub struct Repeating {
    pub done: AtomicU64,
    /// Zero until it is known.
    pub end: AtomicU64,
    given_up: AtomicBool,
}

impl Repeating {
    pub fn give_up(&self) {
        self.given_up.store(true, Relaxed);
    }
}

/// What to open.
#[derive(Clone, Default, PartialEq)]
pub struct Files {
    /// A program, which may come with a disk, and a kernel image also with a RAM
    /// disk. Files that are chosen together arrive in any order, so the program has
    /// to be recognizable then.
    pub opened: Vec<PathBuf>,
    /// A RAM disk that somebody called one, whatever is in it.
    pub initrd: Option<PathBuf>,
    /// The command line of a kernel.
    pub append: Option<String>,
    /// Files with further names, and whether they run in processes.
    pub names: Vec<(PathBuf, bool)>,
    /// How many harts the machine gets, if somebody said so.
    pub harts: Option<u8>,
}

impl From<Vec<PathBuf>> for Files {
    fn from(opened: Vec<PathBuf>) -> Self {
        Self {
            opened,
            ..Self::default()
        }
    }
}

impl Files {
    /// Understands the arguments of the program.
    pub fn from_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Self, String> {
        let mut files = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let user = match arg.to_str() {
                Some("--symbols") => false,
                Some("--user-symbols") => true,
                Some("--initrd") => {
                    let path = args.next().ok_or("A file has to follow --initrd")?;
                    files.initrd = Some(path.into());
                    continue;
                }
                Some("--append") => {
                    let text = args.next().and_then(|text| text.into_string().ok());
                    files.append = Some(text.ok_or("A text has to follow --append")?);
                    continue;
                }
                Some("--harts") => {
                    let number = args.next();
                    let number = number.as_ref().and_then(|number| number.to_str());
                    let harts = number.and_then(|number| number.parse().ok());
                    let harts = harts.filter(|harts| HARTS.contains(harts));
                    files.harts = Some(harts.ok_or("--harts takes a number from 1 to 8")?);
                    continue;
                }
                Some(option) if option.starts_with("--") => {
                    return Err(format!("There is no option {option}"));
                }
                _ => {
                    files.opened.push(arg.into());
                    continue;
                }
            };
            let path = args.next().ok_or("A file has to follow the option")?;
            files.names.push((path.into(), user));
        }
        if files.opened.is_empty() && !files.names.is_empty() {
            return Err("Names belong to a program, which is missing".into());
        }
        if files.opened.is_empty() && files.harts.is_some() {
            return Err("--harts is about a machine for a program, which is missing".into());
        }
        if files.opened.is_empty() && (files.initrd.is_some() || files.append.is_some()) {
            return Err("--initrd and --append are for a program, which is missing".into());
        }
        Ok(files)
    }

    /// The same files, named from the root, so that they are found again from
    /// wherever Studio is started the next time.
    pub fn absolute(self) -> Self {
        let absolute = |path: PathBuf| std::path::absolute(&path).unwrap_or(path);
        Self {
            opened: self.opened.into_iter().map(absolute).collect(),
            initrd: self.initrd.map(absolute),
            append: self.append,
            names: self
                .names
                .into_iter()
                .map(|(path, user)| (absolute(path), user))
                .collect(),
            harts: self.harts,
        }
    }

    /// As one line of text: each file with a letter for what it is, the command line
    /// and the number of harts.
    pub fn to_line(&self) -> Option<String> {
        let opened = self.opened.iter().map(|path| ('o', path));
        let names = self.names.iter();
        let names = names.map(|(path, user)| (if *user { 'u' } else { 'k' }, path));
        let initrd = self.initrd.iter().map(|path| ('i', path));
        let mut fields = vec![];
        for (kind, path) in opened.chain(initrd).chain(names) {
            // A name that would read as two cannot be kept.
            let path = path.to_str().filter(|path| !path.contains(['\t', '\n']))?;
            fields.push(format!("{kind}{path}"));
        }
        if let Some(append) = &self.append {
            if append.contains(['\t', '\n', '\r']) {
                return None;
            }
            fields.push(format!("a{append}"));
        }
        fields.extend(self.harts.map(|harts| format!("h{harts}")));
        Some(fields.join("\t"))
    }

    pub fn from_line(line: &str) -> Option<Self> {
        let mut files = Self::default();
        for field in line.split('\t') {
            let mut letters = field.chars();
            let kind = letters.next()?;
            let rest = letters.as_str();
            let path = PathBuf::from(rest);
            match kind {
                'h' => {
                    let harts = rest.parse().ok();
                    files.harts = Some(harts.filter(|harts| HARTS.contains(harts))?);
                }
                'o' => files.opened.push(path),
                'i' => files.initrd = Some(path),
                'a' => files.append = Some(rest.into()),
                'k' | 'u' => files.names.push((path, kind == 'u')),
                _ => return None,
            }
        }
        (!files.opened.is_empty()).then_some(files)
    }

    /// The names of the files, and the folder of the first.
    pub fn title(&self) -> (String, String) {
        let files = self.opened.iter().chain(&self.initrd);
        let names = files.filter_map(|path| path.file_name());
        let names: Vec<_> = names.map(|name| name.to_string_lossy()).collect();
        let folder = self.opened.first().and_then(|path| path.parent());
        let folder = folder.map_or(String::new(), |folder| folder.display().to_string());
        let harts = self.harts.filter(|&harts| harts > 1);
        let harts = harts.map_or(String::new(), |harts| format!(" with {harts} harts"));
        (names.join(" and ") + &harts, folder)
    }

    pub fn read(&self) -> Result<Source, String> {
        let alone = self.opened.len() == 1
            && self.harts.is_none()
            && self.initrd.is_none()
            && self.append.is_none();
        let mut files = Vec::new();
        for path in &self.opened {
            let (path, bytes) = contents(path)?;
            if Saved::is_saved(&bytes) && !alone {
                return Err(format!(
                    "{} is a saved run, which has its program, disks, command line and harts in it. \
                     Open it alone",
                    file_name(path)
                ));
            }
            files.push((path, bytes));
        }
        let given = self.initrd.as_deref().map(contents).transpose()?;
        let Together {
            program: (path, bytes),
            disk,
            initrd,
        } = match files.iter().any(|(_, bytes)| Program::is_kernel(bytes)) {
            true => Together::with_kernel(files, given)?,
            false => Together::with_elf(files, given)?,
        };
        let names = self.names.iter();
        let names = names.map(|(path, user)| NameFile::read(path, *user));
        Ok(Source {
            name: file_name(path),
            bytes: bytes.into(),
            disk: disk.map(|(_, bytes)| bytes.into()),
            initrd: initrd.map(|(_, bytes)| bytes.into()),
            append: self.append.clone(),
            answers: vec![],
            about: None,
            names: names.collect::<Result<_, _>>()?,
            harts: self.harts.unwrap_or(1),
        })
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

type Contents<'a> = (&'a Path, Vec<u8>);

fn contents(path: &Path) -> Result<Contents<'_>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, bytes))
}

/// What each file is of those that are opened together.
struct Together<'a> {
    program: Contents<'a>,
    disk: Option<Contents<'a>>,
    initrd: Option<Contents<'a>>,
}

impl<'a> Together<'a> {
    /// Without a kernel image, a second file is the disk, whatever it begins with.
    fn with_elf(
        mut files: Vec<Contents<'a>>,
        initrd: Option<Contents<'a>>,
    ) -> Result<Self, String> {
        files.sort_by_key(|(_, bytes)| !Program::is_elf(bytes));
        let elves = files.iter().filter(|(_, b)| Program::is_elf(b)).count();
        let mut files = files.into_iter();
        let (Some(program), disk, None) = (files.next(), files.next(), files.next()) else {
            return Err("Open one program, alone or with its disk".into());
        };
        if disk.is_some() && elves != 1 {
            return Err(
                "Of a program and its disk, exactly one has to be an ELF file or a kernel image"
                    .into(),
            );
        }
        Ok(Self {
            program,
            disk,
            initrd,
        })
    }

    /// `initrd` is a file that somebody called the RAM disk.
    fn with_kernel(
        files: Vec<Contents<'a>>,
        mut initrd: Option<Contents<'a>>,
    ) -> Result<Self, String> {
        const TAKES: &str = "A kernel image opens alone, or with one RAM disk and one disk";
        let (mut kernel, mut disk) = (None, None);
        for file in files {
            let (path, bytes) = &file;
            if Program::is_elf(bytes) {
                return Err(format!(
                    "{TAKES}. For the names in {}, use --symbols or --user-symbols",
                    file_name(path)
                ));
            }
            let (place, what) = if Program::is_kernel(bytes) {
                (&mut kernel, "kernel image")
            } else if is_ram_disk(bytes) {
                (&mut initrd, "RAM disk")
            } else {
                (&mut disk, "disk")
            };
            if let Some((_, second)) = place.replace(file).zip(place.as_ref()) {
                let second = file_name(second.0);
                return Err(format!("{TAKES}. {second} would be a second {what}"));
            }
        }
        Ok(Self {
            program: kernel.ok_or(TAKES)?,
            disk,
            initrd,
        })
    }
}

/// Whether a file begins as the archives do that Linux takes for a RAM disk. The page
/// has the same list, in `web/main.js`.
fn is_ram_disk(file: &[u8]) -> bool {
    const FIRST: [&[u8]; 6] = [
        b"070701", // cpio
        b"070702",
        b"\x1f\x8b",         // gzip
        b"\xfd7zXZ\0",       // xz
        b"\x28\xb5\x2f\xfd", // zstd
        b"\x02\x21\x4c\x18", // lz4
    ];
    FIRST.iter().any(|first| file.starts_with(first))
}

impl<C: Kind> Prepared<C> {
    /// Makes a machine for a program, or repeats a saved run. With a `board`, the
    /// program of a saved run begins anew on a machine with that one, and with the
    /// harts of the source. On the same board it keeps its arguments.
    pub fn new(
        source: Source,
        board: Option<&'static C::Board>,
        repeating: &Repeating,
    ) -> Result<Self, String> {
        if !Saved::is_saved(&source.bytes) {
            return Self::program(source, board);
        }
        let named = |e: String| format!("{}: {e}", source.name);
        let saved = Saved::from_bytes(&source.bytes).map_err(named)?;
        match board {
            None => Self::saved(source, saved, repeating),
            Some(board) => {
                let from = &saved.source;
                let same = from.board == C::board_name(board);
                let from = lemu::Source {
                    board: C::board_name(board).into(),
                    // How much memory was chosen for a machine is about that one.
                    memory: from.memory.filter(|_| same),
                    harts: source.harts,
                    ..saved.source.clone()
                };
                let (program, machine) = from.machine().map_err(named)?;
                let mut new = Self::new_machine(source, board, program, machine)?;
                // Registers may be those of a hart that is not there any more.
                let arguments = first_edits(&saved.events)
                    .filter(|edit| same && matches!(edit, Edit::Memory { .. }));
                for edit in arguments {
                    new.execution.edit(edit.clone())?;
                    new.saved.push((0, Event::Edit(edit.clone())));
                }
                Ok(new)
            }
        }
    }

    fn saved(mut source: Source, saved: Saved, repeating: &Repeating) -> Result<Self, String> {
        /// Takes some tenths of a second.
        const PART: u64 = 20_000_000;
        let named = |e: String| format!("{}: {e}", source.name);
        repeating.end.store(saved.end, Relaxed);
        let mut opening = saved.opening::<C>(u64::MAX).map_err(named)?;
        while !opening.run(PART).map_err(named)? {
            repeating.done.store(saved.end - opening.left(), Relaxed);
            if repeating.given_up.load(Relaxed) {
                return Err("The saved run was not opened to its end".into());
            }
        }
        let (mut program, execution) = opening.finish().map_err(named)?;
        let mut origin = Execution::new(saved.source.machine().map_err(named)?.1);
        for edit in first_edits(&saved.events) {
            origin.edit(edit.clone()).map_err(named)?;
        }
        let board = C::board(&saved.source.board).expect("it made a machine");
        for file in &source.names {
            file.add_to(Arc::make_mut(&mut program.symbols))?;
        }
        let listing = Listing::new(OnHart::next(execution.machine()), &program.symbols);
        // The window would wait for this.
        let past = (saved.position < execution.position())
            .then(|| execution.recording().at(saved.position))
            .flatten();
        let shown = past.map(|state| (saved.position, state.hart()));
        source.harts = saved.source.harts;
        let mut events = execution.recording().events().to_vec();
        let scheduled = execution.scheduled().cloned();
        events.extend(scheduled.map(|(position, input)| (position, Event::Input(input))));
        Ok(Self {
            source,
            board,
            program,
            execution,
            origin: Some(origin),
            shown,
            saved: events,
            listing,
        })
    }

    fn program(source: Source, board: Option<&'static C::Board>) -> Result<Self, String> {
        let named = |e: String| format!("{}: {e}", source.name);
        let program = Program::load(&source.name, &source.bytes).map_err(named)?;
        let board = board.unwrap_or_else(|| C::board_for(&program, source.disk.is_some()));
        if source.disk.is_some() && !C::takes_disk(board) {
            return Err(format!(
                "The machine {} has no place for a disk",
                C::board_name(board)
            ));
        }
        let from = lemu::Source {
            name: source.name.clone(),
            file: source.bytes.to_vec(),
            board: C::board_name(board).into(),
            rv64: false,
            memory: None,
            disk: source.disk.as_ref().map(|disk| disk.to_vec()),
            initrd: source.initrd.as_ref().map(|initrd| initrd.to_vec()),
            arguments: source.append.clone(),
            harts: source.harts,
            turns: Default::default(),
        };
        let machine = C::boot(&program, &from).map_err(named)?;
        Self::new_machine(source, board, program, machine)
    }

    fn new_machine(
        source: Source,
        board: &'static C::Board,
        mut program: Program,
        machine: C,
    ) -> Result<Self, String> {
        for file in &source.names {
            file.add_to(Arc::make_mut(&mut program.symbols))?;
        }
        let listing = Listing::new(OnHart::next(&machine), &program.symbols);
        let mut execution = Execution::new(machine);
        for &answer in &source.answers {
            // On a machine that asks for no numbers there are none to give.
            if !execution.provide(C::answer(answer)) {
                break;
            }
        }
        Ok(Self {
            source,
            board,
            program,
            execution,
            origin: None,
            shown: None,
            saved: vec![],
            listing,
        })
    }
}

pub struct Workspace<C: Shown> {
    pub source: Source,
    pub board: &'static C::Board,
    /// Every name that is known, also from other files than the program.
    pub symbols: Arc<Symbols>,
    pub names: Rc<Names>,
    pub session: Session<C>,
    pub frame: Arc<Frame<C>>,
    /// The state when the machine last stood still, and the one before that:
    /// what differs between them is what the last move did.
    settled: (u64, Arc<Snapshot<C>>),
    before: Option<Arc<Snapshot<C>>>,
    pub isa: &'static Isa,
    /// As in [`Prepared`].
    saved: Vec<(u64, Event<C::Input>)>,
    /// The hart whose registers, code, names and calls are shown.
    hart: u8,

    past: Past<C>,
    /// The past state being looked at. Without one, the present is shown.
    moment: Option<Moment<C>>,
    /// The question that has not been answered yet.
    asked: Option<Asked<C>>,
    /// What the steps around some place did, not always the one looked at.
    survey: Option<Arc<Survey<C>>>,
    /// Life, position and number of events that a survey was ordered for last.
    ordered: Option<(u64, u64, usize)>,
    pub comparing: compare::Comparing,
    pub view: Viewport,
    /// Whether the timeline keeps showing everything while it grows.
    pub shows_all: bool,
    /// Where time was drawn last, in the main window and in one of its own.
    pub timeline_bounds: [Rc<Cell<Bounds<Pixels>>>; 2],
    /// The first run in sight in the history, in the order of its tree.
    pub history_top: Cell<usize>,
    /// The run that was the present when the history was drawn last, and how
    /// many rows there were.
    pub history_run: Cell<Option<(RunId, usize)>>,
    /// Positions that somebody left with a jump, to come back to, and those
    /// come back from. They are in the life of one run.
    jumps: [Vec<u64>; 2],
    jumps_in: (RunId, u64),

    pub listing: Rc<Listing>,
    /// Colours of each function by its entry address.
    pub tints: Rc<HashMap<u64, Tint>>,
    pub code_scroll: UniformListScrollHandle,
    /// The selected line of code.
    pub cursor: Option<u64>,
    pub selection: Option<Location>,
    /// Whether the line of code was selected after the value.
    pub line_is_newer: bool,
    pub memory_top: u64,
    pub memory_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub console: console::ConsoleView,
    /// A number being typed for a program that waits for one.
    pub answer: TextInput,
    pub screen: ScreenView,
    /// Keys of the machine that are held down.
    pub held: BTreeSet<u8>,
    _wakeup: Task<()>,
}

struct Asked<C: Kind> {
    ticket: u64,
    /// The position that will be shown, if that is known already.
    position: Option<u64>,
    progress: Arc<Progress>,
    since: Instant,
    /// What to do if there is nothing of the kind.
    otherwise: Otherwise<C>,
}

/// What to do when a search in the past finds nothing.
#[derive(Clone)]
pub enum Otherwise<C: Kind> {
    Say(String),
    /// Goes on in the present.
    Go(Command<C>),
}

impl<C: Shown> Workspace<C> {
    pub fn new(prepared: Prepared<C>, cx: &mut Context<Studio<C>>) -> Result<Self, String> {
        let Prepared {
            source,
            board,
            program,
            execution,
            origin,
            shown,
            saved,
            listing,
        } = prepared;
        let origin = origin.unwrap_or_else(|| execution.clone());
        // One waiting notice is enough, however many frames it stands for.
        let (notify, changed) = async_channel::bounded(1);
        let notify_past = notify.clone();
        let session = Session::resume(execution, origin, program.symbols.clone(), move || {
            notify.try_send(()).ok();
        })
        .map_err(|e| format!("no thread for the machine: {e}"))?;
        let past = Past::start(program.symbols.clone(), move || {
            notify_past.try_send(()).ok();
        })
        .map_err(|e| format!("no thread for the past: {e}"))?;
        let wakeup = cx.spawn(async move |studio, cx| {
            while changed.recv().await.is_ok() {
                if studio.update(cx, |studio, cx| studio.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let frame = session.frame();
        let memory_top = program
            .symbols
            .objects()
            .map(|object| object.addr)
            // Those of a kernel may be somewhere else until it runs.
            .find(|&addr| frame.state.read(addr, &mut [0]))
            .unwrap_or(program.entry);
        let symbols = program.symbols.clone();
        let mut workspace = Self {
            source,
            board,
            tints: Rc::new(tints(&symbols)),
            names: Rc::new(Names::new(symbols.clone())),
            symbols,
            session,
            settled: (frame.generation, frame.state.clone()),
            before: None,
            isa: frame.state.isa(),
            saved,
            hart: shown.map_or(frame.state.hart(), |shown| shown.1),
            past,
            moment: None,
            asked: None,
            survey: None,
            ordered: None,
            comparing: Default::default(),
            view: Viewport::all(0),
            shows_all: true,
            timeline_bounds: Default::default(),
            history_top: Cell::new(0),
            history_run: Cell::new(None),
            jumps: Default::default(),
            jumps_in: (0, 0),
            frame,
            listing: Rc::new(listing),
            code_scroll: UniformListScrollHandle::new(),
            cursor: None,
            selection: None,
            line_is_newer: false,
            memory_top: memory_top & !15,
            memory_bounds: Rc::default(),
            console: Default::default(),
            answer: TextInput::default(),
            screen: ScreenView::default(),
            held: BTreeSet::new(),
            _wakeup: wakeup,
        };
        workspace.follow_pc();
        workspace.follow_console();
        if let Some((position, _)) = shown {
            workspace.look_at(position);
        }
        Ok(workspace)
    }

    /// This, with the names that count in the state shown.
    pub fn view(&self) -> View<'_, C> {
        View::new(self)
    }

    /// Takes other names, and the listing that shows them.
    pub fn take_names(&mut self, files: Vec<NameFile>, symbols: Arc<Symbols>, listing: Listing) {
        self.source.names.extend(files);
        self.send(Command::Symbols(symbols.clone()));
        self.tints = Rc::new(tints(&symbols));
        self.names = Rc::new(Names::new(symbols.clone()));
        self.listing = Rc::new(listing);
        self.stop_searching();
        self.past.rename(symbols.clone());
        self.symbols = symbols;
        self.survey = None;
        self.ordered = None;
        self.follow_pc();
        self.order_survey();
    }

    pub fn send(&self, command: Command<C>) {
        self.session.send(command);
    }

    /// Sends a command after which another machine may be the present. Keys that
    /// are held go up in the one that has them, and a search in its past ends.
    pub fn leave_run(&mut self, command: Command<C>) {
        self.stop_searching();
        self.release_keys();
        self.send(command);
    }

    pub fn release_keys(&mut self) {
        for code in std::mem::take(&mut self.held) {
            self.press(code, false);
        }
    }

    /// The state being looked at, past or present.
    pub fn state(&self) -> &C {
        match &self.moment {
            Some(moment) => &moment.state,
            None => &self.frame.state,
        }
    }

    /// The state, as the hart sees it that is looked at.
    pub fn on_hart(&self) -> OnHart<'_, C> {
        OnHart::new(self.state(), self.hart)
    }

    /// The instruction set and the board, as the machine is called.
    pub fn machine_name(&self) -> String {
        format!("{} {}", self.isa.name, C::board_name(self.board))
    }

    /// The level of privilege that the hart looked at is in, as a line of its
    /// own says it.
    pub fn level_words(&self) -> String {
        let level = C::level_name(self.state().level_of(self.hart));
        if self.has_harts() {
            return format!("Hart {}, {level}", self.hart);
        }
        let mut letters = level.chars();
        let first = letters.next().map(|first| first.to_ascii_uppercase());
        first.into_iter().chain(letters).collect()
    }

    /// Whether a location keeps its value whatever is written to it.
    pub fn is_fixed(&self, location: Location) -> bool {
        matches!(location, Location::Register { index, .. }
            if self.state().zero_register() == Some(index))
    }

    /// The hart that is looked at. It need not make the next step.
    pub fn hart(&self) -> u8 {
        self.hart
    }

    /// Whether the hart that is looked at makes the next step.
    pub fn is_next(&self) -> bool {
        self.state().hart() == self.hart
    }

    pub fn has_harts(&self) -> bool {
        self.state().harts() > 1
    }

    /// Looks at a hart where it is now. A selected register becomes the one of
    /// that hart.
    pub fn look_at_hart(&mut self, hart: u8) {
        self.turn_to(hart);
        self.follow_pc();
    }

    /// Selects a location. A register is shown with the others of its hart.
    pub fn choose(&mut self, location: Location) {
        if let Location::Register { hart, .. } | Location::Control { hart, .. } = location
            && hart != self.hart
        {
            self.look_at_hart(hart);
        }
        self.selection = Some(location);
        self.line_is_newer = false;
    }

    fn turn_to(&mut self, hart: u8) {
        self.hart = hart;
        if let Some(
            Location::Register { hart: selected, .. } | Location::Control { hart: selected, .. },
        ) = &mut self.selection
        {
            *selected = hart;
        }
    }

    /// Moves the hart that is looked at, while the others take their turns. In
    /// the past this follows the record, and at its end it goes on in the present.
    pub fn move_on(&mut self, how: Move) {
        let (hart, from) = (self.hart, self.wanted());
        if !self.is_past() && from >= self.state().position() {
            return self.send(match how {
                Move::Step if !self.has_harts() => Command::Step(1),
                _ => Command::Move(hart, how),
            });
        }
        if how == Move::Step
            && let Some(step) = self.own_step(from, false)
        {
            return self.look_at(step + 1);
        }
        let otherwise = Otherwise::Go(Command::Move(hart, how));
        self.ask(Question::Move(hart, how, from), otherwise);
    }

    /// Goes back to where the hart that is looked at was before it moved here.
    pub fn move_back(&mut self, how: Move) {
        let (hart, from) = (self.hart, self.recorded());
        if how == Move::Step
            && let Some(step) = self.own_step(from, true)
        {
            return self.look_at(step);
        }
        let otherwise = Otherwise::Say(match how {
            Move::Step => format!("Hart {hart} made no step in the two million before this."),
            Move::Over | Move::Out => CALLED_LONG_AGO.into(),
        });
        self.ask(Question::MoveBack(hart, how, from), otherwise);
    }

    /// The next step of the hart that is looked at, or the last one before `from`,
    /// if that is known without a search.
    fn own_step(&self, from: u64, back: bool) -> Option<u64> {
        if !self.has_harts() {
            return if back {
                from.checked_sub(1)
            } else {
                Some(from)
            };
        }
        let run = self.run();
        let survey = self.survey.as_ref();
        let survey = survey.filter(|survey| survey.covers(run.life, &run.recording, from))?;
        match back {
            true => survey.turns.last(self.hart, from),
            false => survey.turns.next(self.hart, from),
        }
    }

    pub fn moment(&self) -> Option<&Moment<C>> {
        self.moment.as_ref()
    }

    pub fn is_past(&self) -> bool {
        self.moment.is_some()
    }

    /// Whether the machine shown is on the move.
    pub fn is_running(&self) -> bool {
        !self.is_past() && self.frame.status == Status::Running
    }

    /// The run that is the present.
    pub fn run(&self) -> &Run<C> {
        let run = self.frame.runs.iter().find(|r| r.id == self.frame.run);
        run.expect("the present is one of the runs")
    }

    /// The run to go to when this one is discarded: the one it came from, or any.
    pub fn other_run(&self) -> Option<RunId> {
        let others = self.frame.runs.iter().map(|r| r.id);
        let parent = self.run().parent.map(|(parent, _)| parent);
        parent.or_else(|| others.into_iter().find(|&id| id != self.frame.run))
    }

    pub fn has_branches(&self) -> bool {
        let parents = self.frame.runs.iter().filter_map(|r| r.parent);
        parents
            .into_iter()
            .any(|(parent, _)| parent == self.frame.run)
    }

    /// Where the past ends. While the machine runs this is a little behind it.
    pub fn end(&self) -> u64 {
        self.run().recording.end()
    }

    /// The last position of any run.
    pub fn longest(&self) -> u64 {
        let ends = self.frame.runs.iter().map(|r| r.recording.end());
        ends.max().unwrap_or(0).max(self.frame.state.position())
    }

    // The past

    /// Places left behind in another run, or in another life of this one, lead
    /// nowhere.
    fn own_jumps(&mut self) -> &mut [Vec<u64>; 2] {
        let run = (self.frame.run, self.run().life);
        if self.jumps_in != run {
            self.jumps_in = run;
            self.jumps = Default::default();
        }
        &mut self.jumps
    }

    /// Notes the position shown before going far from it, so that there is a
    /// way back. Single steps are not noted: they have their own way back.
    pub fn leave_mark(&mut self) {
        let here = self.wanted();
        let [back, forward] = self.own_jumps();
        if back.last() != Some(&here) {
            back.push(here);
        }
        forward.clear();
    }

    pub fn can_jump(&self, back: bool) -> bool {
        let own = self.jumps_in == (self.frame.run, self.run().life);
        let here = self.wanted();
        own && self.jumps[usize::from(!back)].iter().any(|&at| at != here)
    }

    /// Goes to the position that was left last, or back from there.
    pub fn jump(&mut self, back: bool) {
        let here = self.wanted();
        let jumps = self.own_jumps();
        let from = &mut jumps[usize::from(!back)];
        // A search that found nothing leaves a mark where it began.
        while from.last() == Some(&here) {
            from.pop();
        }
        let Some(position) = from.pop() else { return };
        jumps[usize::from(back)].push(here);
        self.look_at(position);
    }

    /// The position shown, or about to be.
    pub fn wanted(&self) -> u64 {
        let asked = self.asked.as_ref().and_then(|asked| asked.position);
        asked.unwrap_or(self.state().position())
    }

    /// Where a question about what came before begins. The recording of a
    /// running machine ends a little before the position shown.
    pub fn recorded(&self) -> u64 {
        self.wanted().min(self.end())
    }

    /// Shows a past position, or the present if it is not in the past.
    pub fn look_at(&mut self, position: u64) {
        if position >= self.end() {
            return self.back_to_now();
        }
        self.ask(Question::At(position), Otherwise::Say(LOST.into()));
    }

    pub fn ask(&mut self, question: Question, otherwise: Otherwise<C>) {
        let recording = &self.run().recording;
        let (ticket, progress) = self.past.ask(recording, question.clone());
        self.asked = Some(Asked {
            ticket,
            position: match question {
                Question::At(position) => Some(position),
                _ => None,
            },
            progress,
            since: Instant::now(),
            otherwise,
        });
    }

    /// Goes to the step that writes a location, before or after a position.
    pub fn go_to_write(&mut self, location: Location, from: u64, forward: bool) {
        let name = self.view().name(location);
        if !forward {
            // The recording of a running machine ends before what is shown.
            let from = from.min(self.end());
            let otherwise = Otherwise::Say(format!("{name} is not written before this point."));
            // Whoever stands at an edit has seen it and wants to go on.
            let edited =
                from == self.state().position() && is_edited(&self.run().recording, location, from);
            let question = match edited {
                true => Question::WriteBeforeEdit(location, from),
                false => Question::LastWrite(location, from),
            };
            return self.ask(question, otherwise);
        }
        let otherwise = Otherwise::Say(format!("{name} is not written after the next step."));
        self.ask(Question::NextWrite(location, from), otherwise);
    }

    /// Goes to the run in the next row of the history, or the one before.
    pub fn switch_run(&mut self, forward: bool) {
        let runs = timeline::tree(&self.frame.runs);
        let present = |(run, _): &(&Run<C>, usize)| run.id == self.frame.run;
        let at = runs.iter().position(present).unwrap_or(0);
        let step = if forward { 1 } else { runs.len() - 1 };
        let id = runs[(at + step) % runs.len()].0.id;
        self.leave_run(Command::Switch(id));
    }

    /// Scales time around the position shown.
    pub fn zoom(&mut self, factor: f64) {
        let shown = self.timeline_bounds[timeline::Time::Main as usize].get();
        let width = timeline::plot_width(f32::from(shown.size.width));
        let x = self.playhead_x(width);
        self.set_view(self.view.zoomed(factor, x, width, self.longest()));
    }

    /// Where time is zoomed around the position shown, in a plot `width`
    /// wide: there, or in the middle while it is out of sight.
    pub fn playhead_x(&self, width: f32) -> f32 {
        let x = self.view.x(self.wanted() as f64, width);
        if (0. ..=width).contains(&x) {
            x
        } else {
            width / 2.
        }
    }

    pub fn show_all(&mut self) {
        self.set_view(Viewport::all(self.longest()));
    }

    pub fn set_view(&mut self, view: Viewport) {
        self.view = view.clamped(self.longest());
        self.shows_all = self.view == Viewport::all(self.longest());
    }

    /// Prepares the picture of the screen. True if the machine has one.
    pub fn update_screen(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let state = match &self.moment {
            Some(moment) => &*moment.state,
            None => &self.frame.state,
        };
        // Past states have no number, but positions of one run differ.
        let key = (
            self.frame.generation * u64::from(self.moment.is_none()),
            state.position(),
        );
        self.screen.update(key, state, window, cx)
    }

    /// A search that takes long enough to say so, and where it has come to.
    pub fn searching(&self) -> Option<u64> {
        let asked = self.asked.as_ref()?;
        let long = asked.since.elapsed() > Duration::from_millis(150);
        (long && asked.position.is_none()).then(|| asked.progress.position())
    }

    pub fn is_asking(&self) -> bool {
        self.asked.is_some()
    }

    pub fn back_to_now(&mut self) {
        self.past.cancel();
        self.asked = None;
        if self.moment.take().is_some() {
            self.follow_console();
            self.follow_pc();
        }
        self.order_survey();
    }

    pub fn stop_searching(&mut self) {
        self.past.cancel();
        self.asked = None;
    }

    /// What is known about the steps around the state shown. Nothing while the
    /// machine runs or the survey is still to come.
    pub fn survey(&self) -> Option<&Survey<C>> {
        let survey = self.survey.as_deref()?;
        let run = self.run();
        let position = self.state().position();
        let there = !self.is_running() && survey.covers(run.life, &run.recording, position);
        there.then_some(survey)
    }

    /// The last survey of the present run, wherever it was made.
    pub fn any_survey(&self) -> Option<&Arc<Survey<C>>> {
        let life = self.run().life;
        self.survey.as_ref().filter(|survey| survey.life == life)
    }

    /// Has the steps around the state shown looked at.
    fn order_survey(&mut self) {
        if self.is_running() || self.asked.is_some() {
            return;
        }
        let run = self.run();
        let order = (
            run.life,
            self.state().position(),
            run.recording.events().len(),
        );
        if self.survey().is_none() && self.ordered != Some(order) {
            self.past.order(order.0, &run.recording, order.1);
            self.ordered = Some(order);
        }
    }

    /// The value that the next instruction gives a location, if that is known.
    pub fn value_to_come(&self, location: Location) -> Option<u64> {
        let next = self.moment.as_ref()?.next.as_ref()?;
        if !writes(next, location, self.state()) {
            return None;
        }
        let after = self.state().position() + 1;
        self.survey()?.trace.value(location, after)
    }

    /// Takes over an answer about the past. Gives back what to say.
    fn hear(&mut self) -> (bool, Option<String>) {
        let Some((ticket, answer)) = self.past.answer() else {
            return (false, None);
        };
        let Some(asked) = self.asked.take_if(|asked| asked.ticket == ticket) else {
            // During a drag, a place it went past is better than none until the
            // pointer rests.
            let dragged = self.asked.as_ref().is_some_and(|a| a.position.is_some());
            return match answer {
                Answer::Moment(moment)
                    if dragged && moment.state.position() < self.frame.state.position() =>
                {
                    self.show_moment(*moment);
                    (true, None)
                }
                _ => (false, None),
            };
        };
        match (answer, asked.otherwise) {
            // The end of the past is the present.
            (Answer::Moment(moment), _)
                if self.frame.status != Status::Running
                    && moment.state.position() >= self.frame.state.position() =>
            {
                self.back_to_now();
                if let Some(hart) = moment.hart.filter(|&hart| hart != self.hart) {
                    self.look_at_hart(hart);
                }
                (true, None)
            }
            (Answer::Moment(moment), _) => {
                self.turn_to(moment.hart.unwrap_or(self.hart));
                self.show_moment(*moment);
                if !self.shows_all {
                    let position = self.state().position();
                    self.set_view(self.view.revealing(position, self.longest()));
                }
                (true, None)
            }
            (Answer::Nothing, Otherwise::Say(message)) => (true, Some(message)),
            (Answer::Nothing, Otherwise::Go(command)) => {
                self.back_to_now();
                self.send(command);
                (true, None)
            }
        }
    }

    fn show_moment(&mut self, moment: Moment<C>) {
        self.console.follow(&moment.console, &*moment.state);
        self.moment = Some(moment);
        self.follow_pc();
    }

    // The present

    /// Whether single instructions are worth showing: standing still, or slow
    /// enough to follow.
    pub fn is_readable(&self) -> bool {
        !self.is_running() || matches!(self.frame.speed, Speed::Steps(rate) if rate <= 100.)
    }

    /// Takes over what the machine and the past have to show. Tells whether
    /// anything changed, and what to say. With `holds_time`, the timeline keeps
    /// its scale, because somebody is dragging on it.
    pub fn refresh(&mut self, holds_time: bool) -> (bool, Option<String>) {
        let (mut heard, message) = self.hear();
        let survey = self.past.survey();
        if survey.as_ref().map(Arc::as_ptr) != self.survey.as_ref().map(Arc::as_ptr) {
            self.survey = survey;
            heard = true;
        }
        let frame = self.session.frame();
        if Arc::ptr_eq(&frame, &self.frame) {
            self.order_survey();
            return (heard, message);
        }
        if frame.run != self.frame.run {
            // The past of another run is not what somebody looked at.
            self.moment = None;
            self.stop_searching();
        }
        // A machine that slept has not moved when it is paused, but nobody
        // followed it there.
        let behind = frame.generation != self.frame.generation || !self.is_readable();
        // What a movement ended with is what somebody wants to see, unless they
        // look at the past.
        let ended = frame.ended_with.0 != self.frame.ended_with.0;
        let hart = (ended && !self.is_past()).then_some(frame.ended_with.1);
        let behind = behind || hart.is_some_and(|hart| hart != self.hart);
        self.frame = frame;
        self.turn_to(hart.unwrap_or(self.hart));
        if self.frame.status != Status::Running && self.settled.0 != self.frame.generation {
            let new = (self.frame.generation, self.frame.state.clone());
            let (_, old) = std::mem::replace(&mut self.settled, new);
            // Nothing has changed yet after a reset.
            self.before = (self.frame.status != Status::Paused(Cause::Start)).then_some(old);
        }
        if self.shows_all && !holds_time {
            self.view = Viewport::all(self.longest());
        }
        if !self.is_past() {
            self.console
                .follow(&self.frame.console, &**self.frame.state);
            if behind && self.is_readable() {
                self.follow_pc();
            }
        }
        self.order_survey();
        (true, message)
    }

    /// Whether the last move gave the location another value.
    pub fn has_changed(&self, location: Location) -> bool {
        if let Some(moment) = &self.moment {
            return moment
                .last
                .as_ref()
                .is_some_and(|step| writes(step, location, &*moment.state));
        }
        match &self.before {
            Some(before) if !self.is_running() => {
                value_in::<C>(before, location) != self.value(location)
            }
            _ => false,
        }
    }

    pub fn value(&self, location: Location) -> Option<u64> {
        value_in(self.state(), location)
    }

    pub fn is_float(&self, location: Location) -> bool {
        // The program counter is shown as a register that no machine has.
        let exists = |index| usize::from(index) < self.isa.registers.len();
        matches!(location, Location::Register { index, .. }
            if exists(index) && self.isa.is_float(index))
    }

    /// Whether this is a register that holds a number of floating point, and not bits
    /// that can be anything.
    pub fn is_number(&self, location: Location) -> bool {
        C::FLOATS_ARE_NUMBERS && self.is_float(location)
    }

    pub fn bits(&self, location: Location) -> u32 {
        8 * u32::from(match location {
            Location::Memory { size, .. } => size,
            // However wide the others are.
            _ if self.is_float(location) => 8,
            _ => self.isa.word,
        })
    }

    /// Shows what was printed by the time that is looked at.
    pub fn follow_console(&mut self) {
        let (console, state) = match &self.moment {
            Some(moment) => (&moment.console, &*moment.state),
            None => (&self.frame.console, &**self.frame.state),
        };
        self.console.follow(console, state);
    }

    pub fn has_ended(&self) -> bool {
        matches!(self.frame.status, Status::Halted(_) | Status::Fault { .. })
    }

    /// Shows the next instruction.
    pub fn follow_pc(&mut self) {
        let pc = self.on_hart().pc();
        self.show_code(pc);
    }

    pub fn show_code(&mut self, addr: u64) {
        let mut listing = std::mem::take(&mut self.listing);
        let (state, symbols) = (self.on_hart(), &self.symbols);
        let function = state.scope(symbols).function_at(addr).map(|f| f.addr);
        for start in function.into_iter().chain([addr]) {
            if !listing.fits(start, state, symbols) {
                Rc::make_mut(&mut listing).include(start, state, symbols);
            }
        }
        self.listing = listing;
        if let Some(row) = self.listing.find(addr) {
            code::reveal(&self.code_scroll, row);
        }
    }

    pub fn move_cursor(&mut self, down: bool) {
        let from = self.cursor.unwrap_or(self.on_hart().pc());
        let rows = self.listing.rows();
        let Some(mut at) = self.listing.find(from) else {
            return;
        };
        loop {
            let next = if down {
                Some(at + 1)
            } else {
                at.checked_sub(1)
            };
            let Some(row) = next.and_then(|next| rows.get(next)) else {
                return;
            };
            at = if down { at + 1 } else { at - 1 };
            if row.is_instruction {
                self.cursor = Some(row.addr);
                self.line_is_newer = true;
                return code::reveal(&self.code_scroll, at);
            }
        }
    }

    /// Whether closing the program forgets something that cannot be had
    /// again by running it: a branch, a change, or what somebody typed.
    pub fn has_work(&self) -> bool {
        let runs = &self.frame.runs;
        let made = |run: &Run<C>| {
            // What is in the file of a saved run comes back with it.
            let events = run.recording.events();
            // Not always in the same order: an answer is kept until it is asked for, and
            // a reset repeats only the edits at the beginning.
            let mut saved: Vec<_> = self.saved.iter().collect();
            let mut is_saved = |event| {
                let at = saved.iter().position(|saved| comes(saved, event));
                at.map(|at| saved.remove(at)).is_some()
            };
            if events.iter().all(&mut is_saved) {
                return false;
            }
            // What comes with an example is typed again by itself.
            let mut given = self.source.answers.iter();
            events.iter().any(|(_, event)| match event {
                Event::Input(input) if C::is_answer(input) => {
                    given.next().map(|&value| C::answer(value)).as_ref() != Some(input)
                }
                Event::Input(_) | Event::Edit(_) => true,
            })
        };
        runs.len() > 1 || runs.iter().any(made)
    }

    /// Moves the cursor and the code by as many rows as are in sight.
    pub fn move_page(&mut self, down: bool) {
        let (top, rows) = {
            let list = self.code_scroll.0.borrow();
            let height = list.last_item_size.map_or(px(0.), |size| size.item.height);
            let top = -list.base_handle.offset().y;
            (f32::from(top) / code::ROW, f32::from(height) / code::ROW)
        };
        // Two rows stay, to tell where this was.
        let page = (rows as usize).saturating_sub(2).max(1);
        let Some(from) = self.listing.find(self.line()) else {
            return;
        };
        let mut to = from;
        while to.abs_diff(from) < page {
            self.move_cursor(down);
            let next = self.listing.find(self.line()).unwrap_or(to);
            if next == to {
                break;
            }
            to = next;
        }
        // A cursor that was out of sight is only brought into it.
        let from = from as f32;
        if from >= top && from + 1. <= top + rows {
            let first = (top + to as f32 - from).max(0.).round() as usize;
            self.code_scroll
                .scroll_to_item_strict(first, ScrollStrategy::Top);
        }
    }

    /// The line that commands about code mean.
    pub fn line(&self) -> u64 {
        self.cursor.unwrap_or(self.on_hart().pc())
    }

    pub fn change_stops(&mut self, change: impl FnOnce(&mut Stops)) {
        let mut stops = self.frame.stops.clone();
        change(&mut stops);
        self.send(Command::Stops(stops.clone()));
        // Shown at once; the machine may be busy with a slice.
        Arc::make_mut(&mut self.frame).stops = stops;
    }

    pub fn toggle_watch(&mut self, addr: u64, size: u64) {
        let watch = Watch {
            addr,
            size,
            accesses: Accesses::Writes,
        };
        self.change_stops(
            |stops| match stops.places.watches.iter().position(|w| *w == watch) {
                Some(at) => drop(stops.places.watches.remove(at)),
                None => stops.places.watches.push(watch),
            },
        );
    }

    /// Adds or removes a breakpoint. In a program with names of its own it
    /// counts in the processes of that program.
    pub fn toggle_breakpoint(&mut self, addr: u64) {
        let owner = self.owner(addr);
        self.change_stops(|stops| stops.toggle(addr, owner.as_deref()));
    }

    /// The selected line as a place to run to, in the program that it shows.
    pub fn target(&self) -> Stops {
        let line = self.line();
        let mut target = Stops::default();
        target.toggle(line, self.owner(line).as_deref());
        target
    }

    /// The program with names of its own that has code at `addr` here.
    fn owner(&self, addr: u64) -> Option<String> {
        let view = self.view();
        let mut programs = view.scope.programs();
        let owner = programs.find(|program| program.symbols().code_at(addr).is_some());
        owner.map(|program| program.name().to_owned())
    }

    /// Whether the machine runs, or would if it did not have to wait.
    pub fn wants_to_run(&self) -> bool {
        matches!(
            self.frame.status,
            Status::Running | Status::Waiting { resumes: true, .. }
        )
    }

    pub fn waits_for_number(&self) -> bool {
        let status = &self.frame.status;
        matches!(
            status,
            Status::Waiting {
                wait: Wait::Answer { .. },
                ..
            }
        )
    }

    /// Whether anything typed on the console would arrive.
    pub fn takes_text(&self) -> bool {
        self.frame.state.has_serial() || self.waits_for_number()
    }

    pub fn press(&self, code: u8, down: bool) {
        self.send(Command::Send(C::key(code, down)));
    }

    /// Gives a location another value: in the present by changing the machine,
    /// in the past by making a branch. Where the next instruction writes to it,
    /// this replaces what it writes.
    pub fn change(&mut self, location: Location, value: u64, start: bool) {
        let edit = match location {
            Location::Register { hart, index } => Edit::Register { hart, index, value },
            Location::Control {
                hart,
                index: number,
            } => Edit::Control {
                hart,
                index: number,
                value,
            },
            Location::Memory { addr, size } => Edit::Memory {
                addr,
                bytes: value.to_le_bytes()[..usize::from(size)].into(),
            },
        };
        let Some(moment) = &self.moment else {
            return self.send(Command::Edit(edit));
        };
        let (position, change) = moment.change(location, value, edit);
        self.branch(position, Some(change), start);
    }

    pub fn branch(&mut self, position: u64, change: Option<Change>, start: bool) {
        self.leave_run(Command::Branch {
            run: self.frame.run,
            position,
            change,
            start,
        });
    }

    /// An address as wide as those of a small machine. Most of a large one's
    /// address space is empty, and so would be the front of each address.
    pub fn address(&self, addr: u64) -> String {
        format!("{addr:08x}")
    }

    /// Fixed-width hexadecimal for a machine word.
    pub fn hex(&self, value: u64) -> String {
        format!("{value:0w$x}", w = usize::from(self.isa.word) * 2)
    }

    pub fn memory_rows(&self) -> usize {
        let height = f32::from(self.memory_bounds.get().size.height);
        ((height / memory::ROW) as usize).max(1)
    }

    /// Scrolls to an address, or as near as there is memory.
    pub fn scroll_memory(&mut self, top: u64) {
        let ranges: Vec<_> = self.state().memory().collect();
        let page = self.memory_rows() as u64 * 16;
        let distance = |r: &std::ops::Range<u64>| {
            r.start
                .saturating_sub(top)
                .max(top.saturating_sub(r.end - 1))
        };
        if let Some(range) = ranges.iter().min_by_key(|r| distance(r)) {
            let last = range.end.saturating_sub(page).max(range.start);
            self.memory_top = (top & !15).clamp(range.start, last);
        }
    }

    pub fn reveal_memory(&mut self, addr: u64) {
        let page = self.memory_rows() as u64 * 16;
        if !(self.memory_top..self.memory_top + page).contains(&addr) {
            self.scroll_memory((addr & !15).saturating_sub(32));
        }
    }
}

/// What was changed before the first step, such as the arguments of the program, which
/// belong to its beginning.
fn first_edits<I>(events: &[(u64, Event<I>)]) -> impl Iterator<Item = &Edit> {
    let first = events.iter().take_while(|(at, _)| *at == 0);
    first.filter_map(|(_, event)| match event {
        Event::Edit(edit) => Some(edit),
        Event::Input(_) => None,
    })
}

/// Whether an event is the one of a saved run. An answer that is kept until somebody
/// asks for it has no position yet.
fn comes<I: PartialEq>(saved: &(u64, Event<I>), event: &(u64, Event<I>)) -> bool {
    saved.1 == event.1 && (saved.0 == event.0 || saved.0 == u64::MAX)
}

fn tints(symbols: &Symbols) -> HashMap<u64, Tint> {
    let programs = symbols.programs().iter().map(|p| p.symbols());
    let functions = programs.chain([symbols]).flat_map(Symbols::functions);
    let entries = functions.map(|function| function.addr);
    entries.zip((0..).map(function_tint)).collect()
}

fn value_in<C: Computer>(state: &C, location: Location) -> Option<u64> {
    match location {
        Location::Register { hart, index } => Some(state.register_of(hart, index)),
        Location::Control {
            hart,
            index: number,
        } => state.control_of(hart, number),
        Location::Memory { addr, size } => {
            let mut bytes = [0; 8];
            state
                .read(addr, &mut bytes[..usize::from(size)])
                .then(|| u64::from_le_bytes(bytes))
        }
    }
}
