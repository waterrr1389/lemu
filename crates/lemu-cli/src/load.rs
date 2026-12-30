//! From files and options to a machine that is ready to run.

use crate::{
    exit,
    number::{self, grouped},
    terminal,
};
use clap::Args;
use lemu::{
    Boot, Computer, Edit, Execution, Inspect, InstructionSet, OnHart, Opening, Program, Saved,
    Source, Symbols,
    riscv::{
        self, Board, Exception, Turns, Xlen,
        inst::{Inst, Op, System},
    },
};
use std::{
    io::{self, IsTerminal},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

#[derive(Args)]
#[group(skip)]
pub struct Options {
    /// The program: a RISC-V ELF file, or a flat image for the start of RAM
    pub program: PathBuf,
    /// The devices and memory around the processor, instead of what the program
    /// seems to be built for
    #[arg(short, long, value_name = "NAME", value_parser = board)]
    pub machine: Option<&'static Board>,
    /// Size of the RAM, such as 32M or 1G
    #[arg(long, value_name = "SIZE", value_parser = number::size)]
    pub memory: Option<u64>,
    /// The contents of the machine's disk; the file itself is never changed
    #[arg(long, value_name = "FILE")]
    pub disk: Option<PathBuf>,
    /// Names from another ELF file that hold everywhere, such as those of the
    /// kernel in the image. With an offset, its code runs that much further on
    /// than it was linked for
    #[arg(long, value_name = "FILE[@OFFSET]", value_parser = symbol_file)]
    pub symbols: Vec<SymbolFile>,
    /// Names from an ELF file that runs in processes. They count only where
    /// the memory of the process holds the code of the file
    #[arg(long, value_name = "FILE[@OFFSET]", value_parser = symbol_file)]
    pub user_symbols: Vec<SymbolFile>,
    /// Run a flat image as a 64-bit program; ELF files say it themselves
    #[arg(long)]
    pub rv64: bool,
    /// The string that an AM program receives as its arguments
    #[arg(long, value_name = "TEXT")]
    pub args: Option<String>,
}

/// How many harts a machine has, and how they take turns.
#[derive(Args)]
#[group(skip)]
pub struct Harts {
    /// How many harts the machine has, from 1 to 8. They take turns of random
    /// lengths
    #[arg(long, value_name = "COUNT", default_value_t = 1, hide_default_value = true,
        value_parser = clap::value_parser!(u8).range(1..=8))]
    harts: u8,
    /// Steps of a turn on average, instead of 300. Shorter turns show mistakes of
    /// programs whose harts depend on each other more often, and run slower
    #[arg(long, value_name = "STEPS", value_parser = clap::value_parser!(u32).range(1..))]
    turns: Option<u32>,
    /// Another order of the harts for each number. The same one gives the same run,
    /// as long as the input is the same and arrives at the same time, as from a file
    #[arg(long, value_name = "NUMBER")]
    seed: Option<u64>,
}

impl Harts {
    /// The number of harts and their turns, if the options fit together.
    pub fn get(&self) -> Result<(u8, Turns), String> {
        Ok((self.harts, turns(self.harts, self.turns, self.seed)?))
    }
}

/// Turns with this mean and seed, or the usual ones. One hart takes none.
pub fn turns(harts: u8, mean: Option<u32>, seed: Option<u64>) -> Result<Turns, String> {
    if harts < 2 && (mean.is_some() || seed.is_some()) {
        return Err("--turns and --seed need --harts with at least 2 harts".into());
    }
    let usual = Turns::default();
    Ok(Turns {
        mean: mean.unwrap_or(usual.mean),
        seed: seed.or(usual.seed),
    })
}

/// An ELF file that names addresses, and what to add to them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolFile {
    pub path: PathBuf,
    pub offset: u64,
}

fn symbol_file(text: &str) -> Result<SymbolFile, String> {
    // The name of a file may have an `@`, too.
    let split = text.rsplit_once('@');
    let split = split.and_then(|(path, offset)| Some((path, number::offset(offset).ok()?)));
    let (path, offset) = split.unwrap_or((text, 0));
    Ok(SymbolFile {
        path: path.into(),
        offset,
    })
}

impl SymbolFile {
    /// What the program of this file is called.
    pub fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into()
    }

    /// Adds the names. Those of a program for `user` mode count only in its
    /// processes.
    pub fn add_to(&self, symbols: &mut Symbols, user: bool) -> Result<(), String> {
        let explain = |e: &dyn std::fmt::Display| format!("{}: {e}", self.path.display());
        let file = std::fs::read(&self.path).map_err(|e| explain(&e))?;
        let added = if user {
            symbols.add_program(&self.name(), &file, self.offset)
        } else {
            symbols.add(&file, self.offset)
        };
        added.map_err(|e| explain(&e))
    }
}

pub fn board(name: &str) -> Result<&'static Board, String> {
    Board::find(name).ok_or_else(|| {
        let names: Vec<_> = Board::ALL.iter().map(|board| board.name).collect();
        format!("there are {}", names.join(", "))
    })
}

/// Every board with what it has, for the help text.
pub fn boards() -> String {
    let lines = Board::ALL
        .iter()
        .map(|board| format!("  {:<8}{}\n", board.name, board.about));
    format!("Machines:\n{}", lines.collect::<String>())
}

/// A kind of machine that the commands serve. Next to what the library tells
/// about any machine, this is what only they know about each kind.
pub trait Target: Inspect + Boot {
    /// What may help after a fault that no handler took.
    fn hint(trap: &Self::Trap, machine: OnHart<Self>) -> Option<Hint>;
    /// An execution and a position in it, to be kept in a file. `run` must
    /// have started with a new machine of `source`.
    fn saved(source: Source, run: &Execution<Self>, position: u64) -> Saved;
}

/// Advice for somebody whose program could not go on.
pub enum Hint {
    /// Another board has what the program did not find.
    Board {
        name: &'static str,
        has: &'static str,
    },
    /// Something that the program has to do first.
    Program(&'static str),
}

impl Target for riscv::Machine {
    fn hint(trap: &Exception, machine: OnHart<Self>) -> Option<Hint> {
        let board = board_for(trap, machine).map(|(name, has)| Hint::Board { name, has });
        board.or_else(|| float_is_off(trap, machine).then_some(Hint::Program(FLOAT_IS_OFF)))
    }

    fn saved(source: Source, run: &Execution<Self>, position: u64) -> Saved {
        Saved::new(source, run, position)
    }
}

/// Names a board that has what a program did not find, and says what that is.
fn board_for(
    trap: &Exception,
    machine: OnHart<riscv::Machine>,
) -> Option<(&'static str, &'static str)> {
    match trap.0.cause {
        2 if needs_supervisor(trap.0.value as u32, machine.xlen()) => {
            let has = |board: &&Board| board.config().supervisor;
            return Some((Board::ALL.iter().find(has)?.name, "supervisor mode"));
        }
        5 | 7 => {}
        _ => return None,
    }
    let addr = trap.0.value;
    let has = |board: &&Board| {
        let devices = board.config().devices;
        devices
            .iter()
            .any(|&(start, size, _)| (start..start + size).contains(&addr))
    };
    Some((Board::ALL.iter().find(has)?.name, "a device there"))
}

/// Whether an instruction failed because the program has not turned floating
/// point on.
fn float_is_off(trap: &Exception, machine: OnHart<riscv::Machine>) -> bool {
    const FS: u64 = 3 << 13;
    let raw = trap.0.value as u32;
    let uses = || {
        let inst = Inst::decode(raw, machine.xlen())?;
        Some(match inst.op {
            Op::FloatLoad(_) | Op::FloatStore(_) | Op::Float(..) => true,
            // The flags and the rounding mode are the control registers from 1 to 3.
            Op::Csr(_) | Op::CsrImm(_) => (1..=3).contains(&inst.imm),
            _ => false,
        })
    };
    let off = machine
        .control(0x300)
        .is_some_and(|mstatus| mstatus & FS == 0);
    let has = machine
        .isa()
        .is_float(machine.isa().registers.len() as u8 - 1);
    trap.0.cause == 2 && has && off && uses() == Some(true)
}

/// What to do then.
const FLOAT_IS_OFF: &str = "floating point is off until the program sets FS in mstatus, as with `csrs mstatus, t0` \
     and 0x2000 in t0";

/// Whether an instruction exists only on a hart with supervisor mode.
fn needs_supervisor(raw: u32, xlen: Xlen) -> bool {
    Inst::decode(raw, xlen).is_some_and(|inst| match inst.op {
        Op::System(System::Sret | System::SfenceVma) => true,
        // The registers of supervisor mode, medeleg and mideleg.
        Op::Csr(_) | Op::CsrImm(_) => matches!(inst.imm, 0x100..=0x1ff | 0x302 | 0x303),
        _ => false,
    })
}

/// AM's build leaves this text in a program, in a field of 64 bytes, and
/// replaces it by the arguments when the program is run.
const ARGS_FIELD: &[u8] = b"The insert-arg rule in Makefile will insert mainargs here.\0";
const ARGS_SIZE: usize = 64;

/// The edit that fills the arguments in. Without any, the program gets an empty
/// string.
fn set_args(program: &Program, args: Option<&str>) -> Result<Option<Edit>, String> {
    let field = program.segments.iter().find_map(|segment| {
        let mut windows = segment.data.windows(ARGS_FIELD.len());
        let at = windows.position(|window| window == ARGS_FIELD)?;
        (segment.data.len() >= at + ARGS_SIZE).then_some(segment.addr + at as u64)
    });
    match (field, args) {
        (Some(addr), args) => {
            let mut bytes = args.unwrap_or("").as_bytes().to_vec();
            if bytes.len() >= ARGS_SIZE {
                let most = ARGS_SIZE - 1;
                return Err(format!("--args: an AM program takes at most {most} bytes"));
            }
            bytes.resize(ARGS_SIZE, 0);
            Ok(Some(Edit::Memory { addr, bytes }))
        }
        (None, Some(_)) => Err(format!(
            "--args: {} is not an AM program that still takes arguments",
            program.name
        )),
        (None, None) => Ok(None),
    }
}

/// A machine about to run a program, or in the middle of a saved execution.
pub struct Loaded<C: Computer> {
    pub source: Source,
    pub program: Program,
    pub run: Execution<C>,
    /// The position somebody wanted to look at.
    pub position: u64,
}

/// What was loaded, with the kind of machine that its instruction set asks
/// for. Everything after this is written for any kind.
pub enum Any {
    Riscv(Loaded<riscv::Machine>),
}

impl Any {
    fn program(&mut self) -> &mut Program {
        match self {
            Self::Riscv(loaded) => &mut loaded.program,
        }
    }
}

/// Repeats a saved execution, which takes as long as it did the first time. A file
/// may come from anybody and ask for hours, so this tells how far it is, and Ctrl+C
/// ends the process. With `interrupted`, it ends with an error instead when that
/// becomes true.
fn open(
    saved: &Saved,
    interrupted: Option<&AtomicBool>,
) -> Result<(Program, Execution<riscv::Machine>), String> {
    let mut opening = saved.opening(u64::MAX)?;
    let pressed = interrupted.is_none().then(terminal::interruption);
    let interrupted = interrupted.or(pressed.as_deref()).expect("one of them");
    let on_terminal = io::stderr().is_terminal();
    let (started, mut shown) = (Instant::now(), None);
    let done = |opening: &Opening<_>| saved.end - opening.left();
    // Some tenths of a second.
    const PART: u64 = 20_000_000;
    let mut ended = Ok(false);
    while ended == Ok(false) && !interrupted.load(Relaxed) {
        ended = opening.run(PART);
        let elapsed = started.elapsed();
        if on_terminal && ended == Ok(false) && elapsed.as_secs() > shown.unwrap_or(0) {
            shown = Some(elapsed.as_secs());
            let line = progress(done(&opening), saved.end, elapsed);
            eprint!("\r{line}\x1b[K");
        }
    }
    if shown.is_some() {
        eprint!("\r\x1b[K");
    }
    if ended? {
        return opening.finish();
    }
    let (at, end) = (grouped(done(&opening)), grouped(saved.end));
    let message = format!("interrupted while repeating the saved run, at step {at} of {end}");
    if pressed.is_some() {
        eprintln!("lemu: {message}");
        std::process::exit(exit::INTERRUPTED.into());
    }
    Err(message)
}

/// How far a repetition is, and how long it will take if it goes on like this. It has
/// to fit into one line of a terminal, or it could not be written over.
fn progress(done: u64, end: u64, elapsed: Duration) -> String {
    let left = elapsed.as_secs_f64() * (end - done) as f64 / done.max(1) as f64;
    let left = left.ceil() as u64;
    let time = match (left / 3600, left / 60 % 60, left % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    };
    let percent = (u128::from(done) * 100 / u128::from(end.max(1))) as u64;
    let end = grouped(end);
    format!("lemu: repeating {end} steps: {percent} %, {time} left")
}

/// A new machine has so many harts, which take turns like this. A long opening is given up when `interrupted` becomes
/// true; without that, Ctrl+C ends the process.
pub fn load(
    options: &Options,
    harts: (u8, Turns),
    interrupted: Option<&AtomicBool>,
) -> Result<Any, String> {
    let path = options.program.display();
    let file = std::fs::read(&options.program).map_err(|e| format!("{path}: {e}"))?;
    let disk = options.disk.as_ref();
    let disk = disk.map(|path| std::fs::read(path).map_err(|e| format!("{}: {e}", path.display())));
    let name = options.program.file_name().unwrap_or_default();
    let mut loaded = read(
        &name.to_string_lossy(),
        file,
        disk.transpose()?,
        options,
        harts,
        interrupted,
    )
    .map_err(|e| format!("{path}: {e}"))?;
    let files = options.symbols.iter().map(|file| (file, false));
    for (file, user) in files.chain(options.user_symbols.iter().map(|file| (file, true))) {
        file.add_to(Arc::make_mut(&mut loaded.program().symbols), user)?;
    }
    Ok(loaded)
}

fn read(
    name: &str,
    file: Vec<u8>,
    disk: Option<Vec<u8>>,
    options: &Options,
    (harts, turns): (u8, Turns),
    interrupted: Option<&AtomicBool>,
) -> Result<Any, String> {
    if Saved::is_saved(&file) {
        let saved = Saved::from_bytes(&file)?;
        if options.machine.is_some()
            || options.memory.is_some()
            || options.args.is_some()
            || disk.is_some()
            || harts > 1
        {
            return Err("a saved execution has its machine and arguments already".into());
        }
        // Its format has no other instruction set yet.
        let (program, run) = open(&saved, interrupted)?;
        return Ok(Any::Riscv(Loaded {
            source: saved.source,
            program,
            run,
            position: saved.position,
        }));
    }
    if options.rv64 && Program::is_elf(&file) {
        return Err("--rv64 is for flat images; an ELF file says its width itself".into());
    }
    let program = Program::load(name, &file)?;
    let has_disk = disk.is_some();
    let source = |board: &Board| Source {
        name: name.into(),
        file,
        board: board.name.into(),
        rv64: options.rv64,
        memory: options.memory,
        disk,
        harts,
        turns,
    };
    // The one place that chooses the kind of machine.
    match program.instruction_set() {
        InstructionSet::Riscv(_) => {
            let board = match options.machine {
                Some(board) => board,
                // Only one machine has a disk.
                None if has_disk => board("virt")?,
                None => program.board(),
            };
            made(source(board), options).map(Any::Riscv)
        }
        InstructionSet::Aarch64 => Err("this command runs RISC-V programs only".into()),
    }
}

/// A new machine of the kind that the caller chose, about to run its program.
fn made<C: Target>(source: Source, options: &Options) -> Result<Loaded<C>, String> {
    let (program, machine) = source.machine::<C>()?;
    let mut run = Execution::new(machine);
    if let Some(edit) = set_args(&program, options.args.as_deref())? {
        run.edit(edit)?;
    }
    Ok(Loaded {
        source,
        program,
        position: run.position(),
        run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_tells_the_time_that_is_left() {
        let after = |done, seconds| progress(done, 1_000_000, Duration::from_secs(seconds));
        assert_eq!(
            after(250_000, 10),
            "lemu: repeating 1,000,000 steps: 25 %, 30 s left"
        );
        assert!(after(500_000, 100).ends_with(", 1 min 40 s left"));
        assert!(after(1000, 10).ends_with(", 2 h 46 min left"));
        let longest = progress(1, u64::MAX / 1000, Duration::from_millis(1));
        assert!(longest.len() < 80, "{longest}");
    }
}
