//! Where do two runs part? The same program gets the same input twice, except
//! for one number. The comparison names the first step that did something else
//! and the last one before they go different ways.
//!
//! `cargo run --example compare_runs`

use lemu::{
    Execution, Program, Recording, Stop, compare,
    riscv::{Input, Machine},
};

/// Its source is `studio/demo/monitor.c`.
const MONITOR: &[u8] = include_bytes!("../../../studio/demo/monitor.elf");

/// Runs the monitor on one frame with `count` valid samples; 11 empty frames
/// follow. The frame has room for eight samples, and so has the program.
fn run(program: &Program, count: u64) -> Result<(u64, Execution<Machine>), String> {
    let mut run = Execution::new(program.machine()?);
    for value in [70, count, 41, 38, 44, 40, 39, 43, 45, 42, 1250] {
        assert!(run.provide(Input::Answer(value)), "it reads numbers");
    }
    loop {
        match run.run(1_000_000) {
            Stop::Waiting(_) => assert!(run.send(Input::Answer(0))),
            Stop::Halted(code) => return Ok((code, run)),
            stop => return Err(format!("stopped with {stop:?}")),
        }
    }
}

fn main() -> Result<(), String> {
    let program = Program::load("monitor.elf", MONITOR)?;
    let (right, good) = run(&program, 8)?;
    let (wrong, bad) = run(&program, 9)?;
    // Both end well. That does not mean that both are right.
    println!("8 samples: exit code {right}; 9 samples: exit code {wrong}");

    let place = |recording: &Recording<Machine>, position| {
        let machine = recording.at(position).ok_or("it is in both")?;
        Ok::<_, String>(program.symbols.label(machine.pc()).unwrap_or_default())
    };
    let found = compare(good.recording(), bad.recording()).ok_or("nothing in common")?;
    let diverged = found.diverged.ok_or("they did the same")?;
    let split = found.split.ok_or("they went the same way")?;
    println!(
        "step {diverged} does something else: {}",
        place(good.recording(), diverged)?
    );
    println!(
        "after step {split} they go different ways: {}",
        place(good.recording(), split)?
    );
    println!(
        "at the end, {} ranges of memory differ:",
        found.end.memory.len()
    );
    for range in &found.end.memory {
        let name = program.symbols.label(range.start).unwrap_or_default();
        println!("  {range:x?} {name}");
    }
    assert!(place(good.recording(), diverged)?.starts_with("read_input"));
    Ok(())
}
