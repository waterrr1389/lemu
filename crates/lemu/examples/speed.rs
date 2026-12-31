//! Measures how fast a program runs without anybody looking:
//! `speed program [steps]`. Host cycles per step, as `perf stat -e
//! cycles:u,instructions:u` gives them, are the number to compare. A program for
//! AArch64 runs on the board `virt`.
use lemu::{Computer, InstructionSet, Program, aarch64};

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().expect("a program");
    let steps = args
        .next()
        .map_or(1_000_000_000, |n| n.parse().expect("a number"));
    let program = Program::load(&name, &std::fs::read(&name).unwrap()).unwrap();
    match program.instruction_set() {
        InstructionSet::Riscv(_) => {
            let config = program.adapt(program.board().config());
            measure(program.machine_with(config).unwrap(), steps);
        }
        InstructionSet::Aarch64 => {
            let config = aarch64::Config::virt();
            let machine = aarch64::Machine::with_program(config, &program);
            measure(machine.unwrap(), steps);
        }
    }
}

fn measure(mut machine: impl Computer, steps: u64) {
    let start = std::time::Instant::now();
    let stop = machine.run_with(steps, &mut ());
    let seconds = start.elapsed().as_secs_f64();
    let steps = machine.position();
    println!(
        "{stop:?} after {steps} steps, {:.0} MIPS",
        steps as f64 / seconds / 1e6
    );
}
