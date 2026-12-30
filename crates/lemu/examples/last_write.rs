//! Who broke this pointer? A small system panics because a pointer in one of
//! its tasks is garbage. The run remembers its past, so the last write to the
//! pointer is one question away, and so is a future without it.
//!
//! `cargo run --example last_write`

use lemu::{Edit, Execution, Location, Program, Step, Stop, WrittenBy, riscv::Input};

/// Its source is `web/programs/system-nemu.c`.
const SYSTEM: &[u8] = include_bytes!("../../../web/programs/system-nemu.elf");
/// Bytes of a `struct task`, and where `next` is in it.
const TASK: u64 = 0x1014;
const NEXT: u64 = 8;

fn main() -> Result<(), String> {
    let program = Program::load("system-nemu.elf", SYSTEM)?;
    let mut run = Execution::new(program.machine()?);
    run.run(1_000_000);
    for byte in b"rename 1 primefinder\n" {
        assert!(run.send(Input::Serial(*byte)), "it has a serial line");
    }
    assert_eq!(run.run(1_000_000), Stop::Halted(1));
    let output = String::from_utf8_lossy(run.recording().output()).into_owned();
    println!("{}", output.lines().last().unwrap_or_default());

    let tasks = program.symbols.find("tasks").ok_or("no such symbol")?.addr;
    let addr = tasks + TASK + NEXT;
    let pointer = Location::Memory { addr, size: 4 };
    let Some(WrittenBy::Step(culprit)) = run.recording().last_write(pointer, run.position()) else {
        return Err("no instruction wrote the pointer".into());
    };

    // The machine just before that step, and what the step did.
    let mut before = run.recording().at(culprit).ok_or("it is in the past")?;
    let step = Step::take(&mut before).map_err(|stop| format!("{stop:?}"))?;
    let place = program.symbols.label(step.pc).unwrap_or_default();
    println!("step {culprit}, in {place}, wrote {:x?}", step.accesses);
    assert!(place.starts_with("rename"));

    // Go back there, put the pointer right, and let the system live on.
    let mut repaired = run.fork_at(culprit + 1).ok_or("it is in the past")?;
    let next = u32::try_from(tasks + 2 * TASK).map_err(|e| e.to_string())?;
    repaired.edit(Edit::Memory {
        addr,
        bytes: next.to_le_bytes().into(),
    })?;
    assert_eq!(repaired.run(1_000_000), Stop::Limit);
    println!("with the pointer put right, it runs on");
    Ok(())
}
