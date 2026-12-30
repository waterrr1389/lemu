//! An observer that counts: in which function does a program spend its steps,
//! and how often is it interrupted? A run without an observer does not pay for
//! any of this.
//!
//! `cargo run --example count`

use lemu::{Computer, Observer, Program, Stop, Symbols, Trap, riscv::Machine};
use std::collections::BTreeMap;

/// Its source is `studio/demo/race.c`.
const RACE: &[u8] = include_bytes!("../../../studio/demo/race.elf");

struct Profile<'a> {
    symbols: &'a Symbols,
    steps: BTreeMap<&'a str, u64>,
    interrupts: u64,
}

impl Observer<Machine> for Profile<'_> {
    fn fetch(&mut self, pc: u64, _raw: u32, _len: u8) {
        let function = self.symbols.function_at(pc);
        let name = function.map_or("elsewhere", |function| &function.name);
        *self.steps.entry(name).or_default() += 1;
    }
    fn trap(&mut self, trap: Trap, _to: u64) {
        self.interrupts += u64::from(trap.interrupt);
    }
}

fn main() -> Result<(), String> {
    let program = Program::load("race.elf", RACE)?;
    let mut machine = program.machine()?;
    let mut profile = Profile {
        symbols: &program.symbols,
        steps: BTreeMap::new(),
        interrupts: 0,
    };
    let stop = machine.run_with(1_000_000, &mut profile);
    assert!(matches!(stop, Stop::Halted(_)), "{stop:?}");

    let mut steps: Vec<_> = profile.steps.into_iter().collect();
    steps.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    for (name, count) in &steps {
        println!("{count:>7} steps in {name}");
    }
    println!("{:>7} interrupts", profile.interrupts);
    assert!(profile.interrupts > 0);
    Ok(())
}
