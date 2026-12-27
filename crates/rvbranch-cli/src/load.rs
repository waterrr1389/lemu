//! From files and options to a machine that is ready to run.

use crate::number;
use clap::Args;
use rvbranch::{
    Machine, Program, elf,
    riscv::{Board, Xlen},
};
use std::path::PathBuf;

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
    /// Run a flat image as a 64-bit program; ELF files say it themselves
    #[arg(long)]
    pub rv64: bool,
    /// The string that an AM program receives as its arguments
    #[arg(long, value_name = "TEXT")]
    pub args: Option<String>,
}

fn board(name: &str) -> Result<&'static Board, String> {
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

/// Names a board that has a device at an address, for an error message.
pub fn board_with(addr: u64) -> Option<&'static str> {
    let has = |board: &&Board| {
        let devices = board.config().devices;
        devices
            .iter()
            .any(|&(start, size, _)| (start..start + size).contains(&addr))
    };
    Some(Board::ALL.iter().find(has)?.name)
}

/// AM's build leaves this text in a program, in a field of 64 bytes, and
/// replaces it by the arguments when the program is run.
const ARGS_FIELD: &[u8] = b"The insert-arg rule in Makefile will insert mainargs here.\0";
const ARGS_SIZE: usize = 64;

/// Fills the arguments in. Without any, the program gets an empty string.
fn set_args(program: &mut Program, args: Option<&str>) -> Result<(), String> {
    let field = program.segments.iter_mut().find_map(|segment| {
        let mut windows = segment.data.windows(ARGS_FIELD.len());
        let at = windows.position(|window| window == ARGS_FIELD)?;
        segment.data.get_mut(at..at + ARGS_SIZE)
    });
    match (field, args) {
        (Some(field), args) => {
            let args = args.unwrap_or("").as_bytes();
            if args.len() >= ARGS_SIZE {
                let most = ARGS_SIZE - 1;
                return Err(format!("--args: an AM program takes at most {most} bytes"));
            }
            field.fill(0);
            field[..args.len()].copy_from_slice(args);
            Ok(())
        }
        (None, Some(_)) => Err(format!(
            "--args: {} is not an AM program that still takes arguments",
            program.name
        )),
        (None, None) => Ok(()),
    }
}

pub fn load(options: &Options) -> Result<(Program, Machine), String> {
    let path = options.program.display();
    let file = std::fs::read(&options.program).map_err(|e| format!("{path}: {e}"))?;
    let name = options.program.file_name().unwrap_or_default();
    let mut program =
        Program::load(&name.to_string_lossy(), &file).map_err(|e| format!("{path}: {e}"))?;
    set_args(&mut program, options.args.as_deref())?;
    let mut config = match options.machine {
        Some(board) => program.adapt(board.config()),
        None => program.config(),
    };
    if options.rv64 && elf::is_elf(&file) {
        return Err("--rv64 is for flat images; an ELF file says its width itself".into());
    }
    if options.rv64 {
        config.xlen = Xlen::Rv64;
    }
    if let Some(size) = options.memory {
        config.ram[0].1 = size;
    }
    let machine = program
        .machine_with(config)
        .map_err(|e| format!("{path}: {e}"))?;
    Ok((program, machine))
}
