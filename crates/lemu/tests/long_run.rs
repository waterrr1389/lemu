//! A kernel that dies long after the mistake: find the culprit backwards, undo
//! it, and run on.

use lemu::{
    Computer, Edit, Execution, Location, Program, Stop, WrittenBy,
    riscv::{Config, Ebreak, RAM_BASE},
};
use std::time::Instant;

/// Fills a buffer of 1 MiB again and again, interrupted by a timer. In one
/// round it writes over a pointer that is used only at the very end. `a0` counts
/// the rounds down and `a1` is the round with the mistake.
const KERNEL: [u32; 41] = [
    0x0000_0297, // auipc t0, 0x0
    0x0802_8293, // addi t0, t0, 0x80
    0x3052_9073, // csrw mtvec, t0
    0x8000_1437, // lui s0, 0x80001
    0x0000_0917, // auipc s2, 0x0
    0x06c9_0913, // addi s2, s2, 0x6c
    0x0124_2023, // sw s2, 0x0(s0)
    0x8010_09b7, // lui s3, 0x80100
    0x0010_0a37, // lui s4, 0x100
    0x0000_0a93, // li s5, 0x0
    0x0200_4b37, // lui s6, 0x2004
    0x0200_cbb7, // lui s7, 0x200c
    0xff8b_a283, // lw t0, -0x8(s7)
    0x3e82_8293, // addi t0, t0, 0x3e8
    0x005b_2023, // sw t0, 0x0(s6)
    0x000b_2223, // sw zero, 0x4(s6)
    0x0800_0293, // li t0, 0x80
    0x3042_9073, // csrw mie, t0
    0x3004_6073, // csrsi mstatus, 0x8
    0x0159_82b3, // loop: add t0, s3, s5
    0x00a2_a023, // sw a0, 0x0(t0)
    0x044a_8a93, // addi s5, s5, 0x44
    0x014a_e463, // bltu s5, s4, +8
    0x414a_8ab3, // sub s5, s5, s4
    0x00b5_1463, // bne a0, a1, +8
    0x00a4_2023, // stray: sw a0, 0x0(s0)
    0xfff5_0513, // addi a0, a0, -0x1
    0xfe05_10e3, // bnez a0, loop
    0x0004_2283, // lw t0, 0x0(s0)
    0x0002_a503, // lw a0, 0x0(t0)
    0x0010_0073, // ebreak
    0x0000_002a, // value: 42
    0x3420_2f73, // handler: csrr t5, mcause
    0x000f_5c63, // bgez t5, panic
    0x001c_0c13, // addi s8, s8, 0x1
    0xff8b_af03, // lw t5, -0x8(s7)
    0x3e8f_0f13, // addi t5, t5, 0x3e8
    0x01eb_2023, // sw t5, 0x0(s6)
    0x3020_0073, // mret
    0x0010_0513, // panic: li a0, 0x1
    0x0010_0073, // ebreak
];
const POINTER: Location = Location::Memory {
    addr: 0x8000_1000,
    size: 4,
};
const STRAY: u64 = RAM_BASE + 0x64;
const PANIC: u64 = RAM_BASE + 0x9c;
const STEPS_PER_ROUND: u64 = 7;

/// The most memory this process ever used, where the system tells.
fn peak_memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    line.unwrap_or("unknown").trim().into()
}

fn culprit_is_found_after(steps: u64) {
    let image: Vec<u8> = KERNEL.iter().flat_map(|i| i.to_le_bytes()).collect();
    let config = Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    };
    let machine = Program::load("kernel", &image).unwrap();
    let mut machine = machine.machine_with(config).unwrap();
    let rounds = steps / STEPS_PER_ROUND;
    machine.set_register(10, rounds);
    machine.set_register(11, rounds / 2);

    let clock = Instant::now();
    let mut plain = machine.clone();
    assert_eq!(plain.run(u64::MAX), Stop::Halted(1));
    println!("without a recording: {:?}", clock.elapsed());

    let clock = Instant::now();
    let mut run = Execution::new(machine);
    let stop = run.run_until(u64::MAX, |m| m.pc() == PANIC);
    assert_eq!(stop, Stop::Met);
    let end = run.position();
    assert!(end >= steps);
    println!(
        "panic after {end} steps: {:?}, {}",
        clock.elapsed(),
        peak_memory()
    );

    let clock = Instant::now();
    let past = run.recording();
    let Some(WrittenBy::Step(culprit)) = past.last_write(POINTER, end) else {
        panic!("somebody wrote it");
    };
    println!("last write at {culprit}: {:?}", clock.elapsed());
    assert_eq!(past.at(culprit).unwrap().pc(), STRAY);

    let clock = Instant::now();
    let before = past.at(end - 1).unwrap();
    assert_eq!(before.position(), end - 1);
    println!("one step back: {:?}", clock.elapsed());

    let clock = Instant::now();
    let mut repaired = run.fork_at(culprit).unwrap();
    println!("fork there: {:?}", clock.elapsed());
    repaired
        .edit(Edit::Pc {
            hart: 0,
            value: STRAY + 4,
        })
        .unwrap();
    assert_eq!(repaired.run(u64::MAX), Stop::Halted(42));
    println!(
        "repaired and run to its end: {:?}, {}",
        clock.elapsed(),
        peak_memory()
    );
    assert_eq!(run.machine().pc(), PANIC);
}

#[test]
fn the_culprit_is_found_long_after_the_mistake() {
    culprit_is_found_after(3_000_000);
}

/// Prints what it takes:
/// `cargo test --release --test long_run -- --ignored --nocapture`.
#[test]
#[ignore = "takes a minute even in a release build"]
fn the_culprit_is_found_after_two_billion_steps() {
    culprit_is_found_after(2_000_000_000);
}
