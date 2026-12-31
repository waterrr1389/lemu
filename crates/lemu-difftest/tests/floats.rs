//! A simulator may have changed how its thread computes, for example with
//! `fesetround`, or because it was built with `-ffast-math`. What a machine
//! computes there has to be the same.
#![cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]

use lemu::{
    Computer, Inspect, Stop,
    riscv::{Config, Machine, RAM_BASE, Xlen},
};
use std::{arch::asm, hint::black_box};

/// The control register for floating point, with all exceptions masked.
#[cfg(target_arch = "x86_64")]
mod host {
    pub const DEFAULT: u64 = 0x1f80;
    pub const CHANGED: [(&str, u64); 5] = [
        ("down", 0x3f80),
        ("up", 0x5f80),
        ("toward zero", 0x7f80),
        ("subnormal results are zero", 0x9f80),
        ("subnormal operands are zero", 0x1fc0),
    ];
}
#[cfg(target_arch = "aarch64")]
mod host {
    pub const DEFAULT: u64 = 0;
    pub const CHANGED: [(&str, u64); 4] = [
        ("up", 1 << 22),
        ("down", 2 << 22),
        ("toward zero", 3 << 22),
        ("subnormal numbers are zero", 1 << 24),
    ];
}

/// Changes how this thread computes.
fn set(control: u64) {
    // SAFETY: The caller goes back to the default before anything but a machine
    // computes, and a machine is what has to cope with this.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        asm!("ldmxcsr [{}]", in(reg) &(control as u32), options(nostack, readonly));
        #[cfg(target_arch = "aarch64")]
        asm!("msr fpcr, {}", in(reg) control, options(nostack, nomem));
    }
}

/// The encodings for a double and for a single.
const fn both(double: u32) -> [u32; 2] {
    [double, double & !(1 << 25)]
}

/// Every instruction that computes, with fa1, fa2 and fa3 or a1 as operands, of
/// a double and of a single, and fa0 or a0 as the result.
const INSTRUCTIONS: [(&str, [u32; 2]); 14] = [
    ("fadd", both(0x02c5_f553)),
    ("fsub", both(0x0ac5_f553)),
    ("fmul", both(0x12c5_f553)),
    ("fdiv", both(0x1ac5_f553)),
    ("fsqrt", both(0x5a05_f553)),
    ("fmadd", both(0x6ac5_f543)),
    ("fmsub", both(0x6ac5_f547)),
    ("fnmsub", both(0x6ac5_f54b)),
    ("fnmadd", both(0x6ac5_f54f)),
    ("fcvt.w", both(0xc205_9553)),
    ("fcvt.l", both(0xc225_9553)),
    ("fcvt from w", both(0xd205_f553)),
    ("fcvt from l", both(0xd225_f553)),
    // fcvt.s.d and fcvt.d.s
    ("fcvt to the other format", [0x4015_f553, 0x4205_8553]),
];

/// Results and flags of all instructions, for all operands.
fn compute(machine: &Machine) -> Vec<(String, u64, u64)> {
    let mut results = vec![];
    for (name, encodings) in INSTRUCTIONS {
        for (single, inst) in [false, true].into_iter().zip(encodings) {
            // The least number, one next to the normal ones, some whose results
            // are inexact, and some whose products are subnormal.
            let numbers: [f64; 8] = [
                f64::from_bits(1),
                f64::MIN_POSITIVE / 2.0,
                f64::MIN_POSITIVE,
                1.0,
                -1.0 / 3.0,
                0.1,
                1e-160,
                -1e200,
            ];
            let bits = numbers.map(f64::to_bits);
            let singles: [f32; 8] = [
                f32::from_bits(1),
                f32::MIN_POSITIVE / 2.0,
                f32::MIN_POSITIVE,
                1.0,
                -1.0 / 3.0,
                0.1,
                1e-22,
                -1e30,
            ];
            let boxed = singles.map(|x| u64::from(x.to_bits()) | 0xffff_ffff << 32);
            let values = if single { boxed } else { bits };
            for a in values {
                for b in values {
                    // With and without the flag for inexact results raised.
                    for raised in [0, 1] {
                        let mut machine = machine.clone();
                        assert!(machine.write(RAM_BASE + 24, &inst.to_le_bytes()));
                        for (register, value) in [(5, 1 << 13), (6, raised), (11, a), (12, b)] {
                            machine.set_register(register, value);
                        }
                        assert_eq!(machine.run(8), Stop::Limit);
                        // None was an illegal one.
                        assert_eq!(machine.pc(), RAM_BASE + 32, "{name}");
                        let result = machine.register(10) ^ machine.register(13);
                        let what = format!("{name} single {single} {a:#x} {b:#x} {raised}");
                        results.push((what, result, machine.control(1).unwrap()));
                    }
                }
            }
        }
    }
    results
}

#[test]
fn a_machine_computes_the_same_however_the_thread_does() {
    let mut machine = Machine::new(Config {
        xlen: Xlen::Rv64,
        float: true,
        ..Config::default()
    })
    .unwrap();
    let code = [
        0x3002_a073u32, // csrs mstatus, t0
        0x0013_1073,    // csrw fflags, t1
        0xf205_85d3,    // fmv.d.x fa1, a1
        0xf206_0653,    // fmv.d.x fa2, a2
        0xf206_06d3,    // fmv.d.x fa3, a2
        0x0000_0513,    // li a0, 0
        0,              // the instruction
        0xe205_06d3,    // fmv.x.d a3, fa0
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|inst| inst.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &bytes));

    let expected = compute(&machine);
    for (how, control) in host::CHANGED {
        set(control);
        let least = black_box(f64::MIN_POSITIVE);
        let probe = [
            black_box(1.0) + black_box(1e-20),
            black_box(1.0) - black_box(1e-20),
            least / black_box(2.5),
            black_box(f64::from_bits(1)) * black_box(1e300),
        ]
        .map(f64::to_bits);
        let results = compute(&machine);
        let texts = [1, 1 | 0xffff_ffff << 32].map(Machine::float_text);
        set(host::DEFAULT);
        let default = [1.0, 1.0, f64::MIN_POSITIVE / 2.5, f64::from_bits(1) * 1e300];
        assert_ne!(probe, default.map(f64::to_bits), "{how} has no effect");
        assert_eq!(texts, ["5e-324", "1e-45f"], "{how}");
        for (expected, result) in expected.iter().zip(&results) {
            assert_eq!(result, expected, "{how}");
        }
    }
}
