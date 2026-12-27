//! Measures how fast a program runs without anybody looking:
//! `speed program [steps]`. Host cycles per step, as `perf stat -e
//! cycles:u,instructions:u` gives them, are the number to compare.
use rvbranch::{Computer, Program};

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().expect("a program");
    let steps = args
        .next()
        .map_or(1_000_000_000, |n| n.parse().expect("a number"));
    let program = Program::load(&name, &std::fs::read(&name).unwrap()).unwrap();
    let config = program.adapt(program.board().config());
    let mut machine = program.machine_with(config).unwrap();
    let start = std::time::Instant::now();
    let stop = machine.run(steps);
    let seconds = start.elapsed().as_secs_f64();
    let steps = machine.position();
    println!(
        "{stop:?} after {steps} steps, {:.0} MIPS",
        steps as f64 / seconds / 1e6
    );
}
