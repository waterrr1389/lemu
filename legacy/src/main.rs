use rvbranch::{BASE, Error, Machine};
use std::{
    env, fs,
    io::{self, Write},
    process::ExitCode,
};

const LIMIT: u64 = 100_000_000;

/// Runs a guest to its halt, printing its console output.
fn run(file: &[u8]) -> Result<u64, String> {
    let mut vm = Machine::load(file)?;
    let mut console = io::stdout().lock();
    while !vm.halted() {
        if vm.steps() == LIMIT {
            return Err(format!("no halt within {LIMIT} instructions"));
        }
        vm.step()
            .map_err(|e| format!("{e}, pc={:#010x}", vm.pc()))?;
        if let Some(byte) = vm.output() {
            console.write_all(&[byte]).map_err(|e| e.to_string())?;
        }
    }
    match vm.registers()[10] {
        0 => Ok(vm.steps()),
        code => Err(format!("a0={code}")),
    }
}

fn demo() -> Result<(), Error> {
    let program: [u32; 7] = [
        0x100002b7, // lui t0, 0x10000
        0x80001337, // lui t1, 0x80001
        0x0002a503, // lw a0, 0(t0)
        0x00050663, // beq a0, zero, +12
        0x00700513, // li a0, 7
        0x00a32023, // sw a0, 0(t1)
        0x00100073, // ebreak
    ];
    let image: Vec<_> = program.into_iter().flat_map(u32::to_le_bytes).collect();
    let mut original = Machine::from_image(&image)?;
    let log = original.record(32, || 0)?;
    let (position, _) = log.inputs()[0];
    let checkpoint = log.replay(position)?.snapshot();
    let mut alternative = checkpoint.fork();
    let branch = alternative.record(32, || 1)?;
    println!("Fork before input at pc={:#010x}", checkpoint.fork().pc());
    for (input, vm) in [(0, &original), (1, &alternative)] {
        println!(
            "input={input}: a0={}, steps={}",
            vm.registers()[10],
            vm.steps()
        );
    }
    let diff = original.memory_diff(&alternative);
    for (addr, before, after) in &diff {
        println!("RAM {addr:#010x}: {before} -> {after}");
    }
    assert_eq!(diff, [(BASE + 4096, 0, 7)]);
    assert!(original.halted() && alternative.halted());
    assert!(original == log.replay(log.steps())?);
    assert!(alternative == branch.replay(branch.steps())?);
    println!("Both recordings replayed exactly.");
    Ok(())
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_none() {
        return match demo() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e:?}");
                ExitCode::FAILURE
            }
        };
    }
    let mut status = ExitCode::SUCCESS;
    for path in args {
        let name = path.to_string_lossy();
        let result = fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| run(&bytes));
        match result {
            Ok(n) => println!("PASS {name} ({n} steps)"),
            Err(e) => {
                eprintln!("FAIL {name}: {e}");
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}
