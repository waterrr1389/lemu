//! Measures how fast a flat image runs: `speed image [rv64]`.
use rvbranch::{
    Computer, Config, Machine,
    riscv::{Ebreak, Xlen},
};

fn main() {
    let mut args = std::env::args().skip(1);
    let image = std::fs::read(args.next().expect("an image")).expect("a readable image");
    let xlen = if args.next().is_some() {
        Xlen::Rv64
    } else {
        Xlen::Rv32
    };
    let mut machine = Machine::new(Config {
        xlen,
        ebreak: Ebreak::Halt,
        ..Config::default()
    })
    .unwrap();
    assert!(machine.write(0x8000_0000, &image));
    let start = std::time::Instant::now();
    let stop = machine.run(u64::MAX);
    let seconds = start.elapsed().as_secs_f64();
    let steps = machine.position();
    println!(
        "{stop:?} after {steps} steps, {:.0} MIPS",
        steps as f64 / seconds / 1e6
    );
}
