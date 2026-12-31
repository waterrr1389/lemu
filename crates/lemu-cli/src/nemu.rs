//! `lemu nemu`: the command line of NEMU, for scripts that call it.

use crate::{
    debug,
    load::Loaded,
    number::grouped,
    run::{self, ConsoleOptions, Run},
};
use clap::Args;
use lemu::{
    Execution, Observer, OnHart, Program, Source, Turns,
    riscv::{Board, Machine, Xlen, disassemble},
};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

/// Run a program the way NEMU is called, so that AM's Makefiles can use it
///
/// Takes NEMU's options and reports the end as NEMU does. The exit code is 0
/// if the program ended with 0, and 1 otherwise.
#[derive(Args)]
#[command(
    after_help = "The directories workbench/nemu and workbench/npc of the source stand in for
NEMU and NPC in an ysyx or ICS workbench:
  make ARCH=riscv32-nemu run NEMU_HOME=/path/to/lemu/workbench/nemu
See workbench/README.md."
)]
pub struct Options {
    /// The program as a flat image, or as an ELF file
    #[arg(value_name = "IMAGE")]
    image: PathBuf,
    /// Run to the end; without this, the debugger opens
    #[arg(short, long)]
    batch: bool,
    /// Write the first instructions that are executed to this file, in batch mode
    #[arg(short, long, value_name = "FILE")]
    log: Option<PathBuf>,
    /// Take the symbols from this ELF file
    #[arg(short, long, value_name = "FILE")]
    elf: Option<PathBuf>,
    /// The devices and memory: nemu or npc, instead of what the program is for
    #[arg(short, long, value_name = "NAME", value_parser = board)]
    machine: Option<&'static Board>,
    #[command(flatten)]
    console: ConsoleOptions,
}

fn board(name: &str) -> Result<&'static Board, String> {
    Board::find(name).ok_or_else(|| {
        let names: Vec<_> = Board::ALL.iter().map(|board| board.name).collect();
        format!("there are {}", names.join(", "))
    })
}

/// Instructions in the log, NEMU's preset for its trace.
const LOGGED: u64 = 10_000;

pub fn run(options: &Options) -> Result<ExitCode, String> {
    let mut loaded = load(options)?;
    if !options.batch {
        if !options.console.is_empty() {
            return Err(
                "--limit, --input, --screen, --screenshot and --realtime need --batch; \
                        the debugger has commands for the same"
                    .into(),
            );
        }
        return debug::open(loaded);
    }
    let started = Instant::now();
    let Loaded { program, run, .. } = &mut loaded;
    run::forget_snapshots(run);
    let ended = run::follow(run, &options.console, |run| {
        let Some(path) = &options.log else {
            return Ok(());
        };
        let limit = options.console.limit.unwrap_or(u64::MAX).min(LOGGED);
        log(path, program, run, limit).map_err(|e| format!("{}: {e}", path.display()))
    })?;
    let result = match ended.halted {
        Some(0) => "\x1b[1;32mHIT GOOD TRAP\x1b[0m",
        Some(_) => "\x1b[1;31mHIT BAD TRAP\x1b[0m",
        None => "\x1b[1;31mABORT\x1b[0m",
    };
    let position = run.position();
    let micros = started.elapsed().as_micros().max(1) as u64;
    println!(
        "nemu: {result} at pc = {:#010x}",
        OnHart::next(run.machine()).pc()
    );
    if ended.halted != Some(0) {
        println!("nemu: {}", ended.reason);
    }
    println!("host time spent = {} us", grouped(micros));
    println!("total guest instructions = {}", grouped(position));
    println!(
        "simulation frequency = {} inst/s",
        grouped(position * 1_000_000 / micros)
    );
    Ok(ExitCode::from(u8::from(ended.halted != Some(0))))
}

fn read(path: &Path) -> Result<(String, Vec<u8>, Program), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let file = std::fs::read(path).map_err(|e| e.to_string());
    file.and_then(|file| {
        let program = Program::load(&name, &file)?;
        Ok((name.into(), file, program))
    })
    .map_err(|e| format!("{}: {e}", path.display()))
}

fn load(options: &Options) -> Result<Loaded<Machine>, String> {
    // The image runs, because AM puts the arguments only there; what a flat
    // image does not tell comes from the ELF file it was made from.
    let (name, file, image) = read(&options.image)?;
    let elf = options.elf.as_deref().map(read).transpose()?;
    let told = elf.map_or(image, |elf| elf.2);
    let board = match options.machine {
        Some(board) => board.name,
        None if told.board().name == "basic" => "nemu",
        None => told.board().name,
    };
    let source = Source {
        name,
        file,
        board: board.into(),
        rv64: told.config().xlen == Xlen::Rv64,
        memory: None,
        disk: None,
        initrd: None,
        arguments: None,
        harts: 1,
        turns: Turns::default(),
    };
    let (mut program, machine) = source.machine()?;
    program.symbols = told.symbols;
    Ok(Loaded {
        source,
        program,
        run: Execution::new(machine),
        position: 0,
    })
}

/// Runs the first steps and writes them down in NEMU's format.
fn log(path: &Path, program: &Program, run: &mut Run<Machine>, limit: u64) -> std::io::Result<()> {
    struct Log<'a> {
        file: BufWriter<File>,
        program: &'a Program,
        xlen: Xlen,
        result: std::io::Result<()>,
    }
    impl Observer<Machine> for Log<'_> {
        fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
            let bytes = &raw.to_be_bytes()[4 - usize::from(len)..];
            let bytes: String = bytes.iter().map(|byte| format!(" {byte:02x}")).collect();
            let name = |addr| Some(self.program.symbols.label(addr)?.to_string());
            let asm = disassemble(raw, pc, self.xlen, name);
            let line = writeln!(self.file, "{pc:#010x}:{bytes:<12} {asm}");
            if self.result.is_ok() {
                self.result = line;
            }
        }
    }
    let mut log = Log {
        file: BufWriter::new(File::create(path)?),
        program,
        xlen: run.machine().xlen(),
        result: Ok(()),
    };
    // An end within these steps is found again by the run that follows.
    let _ = run.run_with(limit, &mut log);
    log.result?;
    log.file.flush()
}
