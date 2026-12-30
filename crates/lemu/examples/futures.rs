//! Many futures of one instant. A small system waits for a command, and the
//! same machine gets a different one 12 times: names from 1 to 12 letters for
//! one of its tasks. Which of them does it survive?
//!
//! `cargo run --example futures`

use lemu::{Computer, Program, Stop, riscv::Input};

/// Its source is `web/programs/system-nemu.c`.
const SYSTEM: &[u8] = include_bytes!("../../../web/programs/system-nemu.elf");

fn main() -> Result<(), String> {
    let program = Program::load("system-nemu.elf", SYSTEM)?;
    let mut machine = program.machine()?;

    // Let it start. From then on it never changes: the snapshot is a value.
    assert_eq!(machine.run(1_000_000), Stop::Limit);
    let instant = machine.snapshot();

    let mut survived = vec![];
    for letters in 1..=12 {
        // A fork shares memory with the snapshot until one of them writes.
        let mut future = instant.fork();
        let name = &"abcdefghijkl"[..letters];
        for byte in format!("rename 1 {name}\n").bytes() {
            assert!(future.send(Input::Serial(byte)), "it has a serial line");
        }
        match future.run(2_000_000) {
            Stop::Limit => {
                survived.push(letters);
                println!("{letters:>2} letters: still running");
            }
            stop => {
                let after = future.position() - instant.position();
                println!("{letters:>2} letters: {stop:?} after {after} steps");
            }
        }
    }
    // The field has room for seven letters and a zero.
    assert_eq!(survived, [1, 2, 3, 4, 5, 6, 7]);
    Ok(())
}
