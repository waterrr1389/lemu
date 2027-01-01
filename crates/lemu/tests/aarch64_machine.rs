//! What the AArch64 machine does where the comparison with QEMU cannot judge it,
//! and what each kind of exception leaves behind. Expected values come from the
//! Arm Architecture Reference Manual (DDI 0487) and its pseudocode.

use lemu::{
    Computer, Derivation, Execution, Location, Step, Stop, Trace, Trap, Via, WrittenBy,
    aarch64::{Config, Exception, Machine, RAM_BASE},
};
use std::sync::Arc;

const RAM_SIZE: u64 = 0x1_0000;
const CODE: u64 = RAM_BASE + 0x1000;
const VECTORS: u64 = RAM_BASE + 0x2000;
const DATA: u64 = RAM_BASE + 0x4000;

const ERET: u32 = 0xd69f_03e0;
const NOP: u32 = 0xd503_201f;

// Bits of SCTLR_EL1.
const A: u64 = 1 << 1;
const SA: u64 = 1 << 3;
const SA0: u64 = 1 << 4;
const DZE: u64 = 1 << 14;

/// What `CPACR_EL1` has in FPEN, for EL0 and EL1.
const FPEN: u64 = 0b11 << 20;
/// `ESR_EL1` after the trap of floating point and vectors: class 0x07, and any condition.
const NO_VECTORS: u64 = 0x1fe0_0000;

/// The flags N and C, to see that they stay.
const FLAGS: u64 = 0b1010 << 28;
const MASKS: u64 = 0xf << 6;

/// Where the processor is: its level, and whether it uses `SP_EL1`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    El0 = 0b0000,
    El1t = 0b0100,
    El1h = 0b0101,
}
use Mode::{El0, El1h, El1t};

/// Registers by name.
trait Named {
    fn number(&self, name: &str) -> u16;
    fn get(&self, name: &str) -> u64;
    fn set(&mut self, name: &str, value: u64);
}

impl Named for Machine {
    fn number(&self, name: &str) -> u16 {
        let controls = self.controls();
        controls.iter().find(|control| control.1 == name).unwrap().0
    }
    fn get(&self, name: &str) -> u64 {
        self.control(self.number(name)).unwrap()
    }
    fn set(&mut self, name: &str, value: u64) {
        assert!(self.set_control(self.number(name), value));
    }
}

/// A machine that is about to execute these instructions, with [`FLAGS`] and no
/// interrupt masked. `x0` and `x1` point to memory, and so do the stack pointers.
fn machine(mode: Mode, program: &[u32]) -> Machine {
    let mut machine = Machine::new(Config {
        ram: vec![(RAM_BASE, RAM_SIZE)],
        ..Config::default()
    })
    .unwrap();
    let image: Vec<u8> = program.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    assert!(machine.write(CODE, &image));
    machine.set("vbar_el1", VECTORS);
    machine.set("sp_el0", DATA + 0x100);
    machine.set("sp_el1", DATA + 0x200);
    machine.set("nzcv", FLAGS);
    machine.set("daif", 0);
    machine.set("currentel", if mode == El0 { 0 } else { 1 << 2 });
    machine.set("spsel", mode as u64 & 1);
    machine.set_register(0, DATA);
    machine.set_register(1, DATA + 0x80);
    machine.set_pc(CODE);
    machine
}

/// Takes one step, which has to be an exception, and returns `ESR_EL1`.
fn syndrome(machine: &mut Machine) -> u64 {
    machine.set("esr_el1", 0xffff_ffff);
    machine.step().unwrap();
    let handler = machine.pc();
    assert!(
        (VECTORS..VECTORS + 0x800).contains(&handler),
        "{handler:#x}"
    );
    machine.get("esr_el1")
}

/// Whether an instruction is UNDEFINED at EL1.
fn is_undefined(raw: u32) -> bool {
    let mut machine = machine(El1h, &[raw]);
    machine.step().unwrap();
    machine.pc() == VECTORS + 0x200 && machine.get("esr_el1") == 1 << 25
}

#[test]
fn an_exception_tells_its_handler_what_happened() {
    const NOWHERE: u64 = 0x1000_0000;
    const TOO_LONG: u64 = 1 << 40;
    // The mode, the instruction, x0, ESR_EL1, and FAR_EL1 if it is defined. The
    // handler returns to the instruction unless it is a system call.
    let rows: &[(Mode, u32, u64, u64, Option<u64>)] = &[
        // EC 0x00: UNDEFINED.
        (El1h, 0x0000_0000, 0, 0x0200_0000, None), // udf #0
        (El0, 0xd538_4000, 0, 0x0200_0000, None),  // mrs x0, spsr_el1
        (El0, ERET, 0, 0x0200_0000, None),         // eret
        (El1h, 0xd400_0002, 0, 0x0200_0000, None), // hvc #0
        (El1h, 0xd400_0003, 0, 0x0200_0000, None), // smc #0
        (El1h, 0xd440_0000, 0, 0x0200_0000, None), // hlt #0
        (El1h, 0xd50c_7800, DATA, 0x0200_0000, None), // at s1e2r, x0
        // 0x15: SVC.
        (El1h, 0xd402_4681, 0, 0x5600_1234, None), // svc #0x1234
        (El0, 0xd41f_ffe1, 0, 0x5600_ffff, None),  // svc #0xffff
        // 0x18: a system register or operation that EL0 may not use now.
        (El0, 0xd53b_4220, 0, 0x6232_d005, None), // mrs x0, daif
        (El0, 0xd51b_4223, 0, 0x6232_d064, None), // msr daif, x3
        (El0, 0xd503_42df, 0, 0x620c_d3e4, None), // msr daifset, #2
        (El0, 0xd53b_0020, 0, 0x6232_c001, None), // mrs x0, ctr_el0
        (El0, 0xd50b_7420, DATA, 0x6212_dc08, None), // dc zva, x0
        (El0, 0xd50b_7e20, DATA, 0x6212_dc1c, None), // dc civac, x0
        // 0x24 at EL0 and 0x25 at EL1: data aborts. Nothing is there, the address
        // is too long for a physical one, or it is not aligned.
        (El0, 0xf940_0001, NOWHERE, 0x9200_0010, Some(NOWHERE)), // ldr x1, [x0]
        (El1h, 0xf940_0001, NOWHERE, 0x9600_0010, Some(NOWHERE)), // ldr x1, [x0]
        (El1h, 0xf900_0001, NOWHERE, 0x9600_0050, Some(NOWHERE)), // str x1, [x0]
        (El1h, 0xf940_0001, TOO_LONG, 0x9600_0000, Some(TOO_LONG)), // ldr x1, [x0]
        (El1h, 0xf900_0001, TOO_LONG, 0x9600_0040, Some(TOO_LONG)), // str x1, [x0]
        (El1h, 0xb940_0001, DATA + 2, 0x9600_0021, Some(DATA + 2)), // ldr w1, [x0]
        (El0, 0xb900_0001, DATA + 2, 0x9200_0061, Some(DATA + 2)), // str w1, [x0]
        (El1h, 0xf821_0002, DATA + 4, 0x9600_0021, Some(DATA + 4)), // ldadd x1, x2, [x0]
        (El1h, 0xc802_7c01, DATA + 4, 0x9600_0061, Some(DATA + 4)), // stxr w2, x1, [x0]
        (El1h, 0xc85f_7c01, DATA + 4, 0x9600_0021, Some(DATA + 4)), // ldxr x1, [x0]
        (El1h, 0xd50b_7e20, TOO_LONG, 0x9600_0140, Some(TOO_LONG)), // dc civac, x0
        // 0x3c: BRK.
        (El1h, 0xd420_0840, 0, 0xf200_0042, None), // brk #0x42
    ];
    for &(mode, raw, x0, esr, far) in rows {
        let mut machine = machine(mode, &[raw]);
        machine.set_register(0, x0);
        machine.set("far_el1", 0x1234);
        let handler = match mode {
            El1t => VECTORS,
            El1h => VECTORS + 0x200,
            El0 => VECTORS + 0x400,
        };
        assert_eq!(syndrome(&mut machine), esr, "{raw:#x} at {mode:?}");
        let is_call = esr >> 26 == 0x15;
        let expected = [
            (machine.pc(), handler),
            (machine.get("far_el1"), far.unwrap_or(0x1234)),
            (machine.get("elr_el1"), CODE + if is_call { 4 } else { 0 }),
            (machine.get("spsr_el1"), FLAGS | mode as u64),
            // EL1 with its own stack pointer and everything masked. The flags stay.
            (machine.get("currentel"), 1 << 2),
            (machine.get("spsel"), 1),
            (machine.register(31), DATA + 0x200),
            (machine.get("daif"), MASKS),
            (machine.get("nzcv"), FLAGS),
        ];
        for (i, (found, expected)) in expected.into_iter().enumerate() {
            assert_eq!(found, expected, "{raw:#x} at {mode:?}, value {i}");
        }
    }
}

#[test]
fn instructions_cannot_be_fetched_from_everywhere() {
    // Classes 0x20 at EL0, 0x21 at EL1, and 0x22 for a misaligned address, which
    // comes first.
    for (mode, target, esr) in [
        (El0, 0x1000_0000, 0x8200_0010),
        (El1h, 0x1000_0000, 0x8600_0010),
        (El1t, 1 << 40, 0x8600_0000),
        (El1h, DATA + 2, 0x8a00_0000),
        (El0, 1 << 40 | 1, 0x8a00_0000),
        // In the first page, after code has been executed elsewhere.
        (El1h, 0x001, 0x8a00_0000),
    ] {
        let mut machine = machine(mode, &[0xd61f_0000]); // br x0
        machine.set_register(0, target);
        machine.step().unwrap();
        assert_eq!(machine.pc(), target);
        assert_eq!(syndrome(&mut machine), esr, "{target:#x}");
        assert_eq!(machine.get("far_el1"), target);
        assert_eq!(machine.get("elr_el1"), target);
    }
}

#[test]
fn el0_may_do_what_its_own_bit_of_sctlr_allows() {
    const UMA: u64 = 1 << 9;
    const UCT: u64 = 1 << 15;
    const UCI: u64 = 1 << 26;
    const ALL: u64 = UMA | DZE | UCT | UCI;
    for (raw, bit) in [
        (0xd53b_4222u32, UMA), // mrs x2, daif
        (0xd51b_4222, UMA),    // msr daif, x2
        (0xd503_42df, UMA),    // msr daifset, #2
        (0xd50b_7420, DZE),    // dc zva, x0
        (0xd53b_0022, UCT),    // mrs x2, ctr_el0
        (0xd50b_7520, UCI),    // ic ivau, x0
        (0xd50b_7a20, UCI),    // dc cvac, x0
        (0xd50b_7b20, UCI),    // dc cvau, x0
        (0xd50b_7e20, UCI),    // dc civac, x0
    ] {
        for (sctlr, allowed) in [(bit, true), (ALL & !bit, false)] {
            let mut machine = machine(El0, &[raw]);
            machine.set("sctlr_el1", sctlr);
            machine.step().unwrap();
            // EC 0x18 is the trap. `DC ZVA` that is allowed has an alignment fault.
            let trapped = machine.exception_level() == 1 && machine.get("esr_el1") >> 26 == 0x18;
            assert_eq!(trapped, !allowed, "{raw:#x} with {sctlr:#x}");
        }
    }
}

#[test]
fn floating_point_and_vectors_are_trapped_as_fpen_says() {
    let rows = [
        0x3dc0_0020_u32, // ldr q0, [x1]
        0x3d00_0020,     // str b0, [x1]
        0x6d40_0420,     // ldp d0, d1, [x1]
        0xd53b_4400,     // mrs x0, fpcr
        0xd51b_4420,     // msr fpsr, x0
        0x1e62_2820,     // fadd d0, d1, d2
        0x1e22_2020,     // fcmp s1, s2
        0x1e26_0020,     // fmov w0, s1
        0x1e6e_1000,     // fmov d0, #1.0
        0x4e22_8420,     // add v0.16b, v1.16b, v2.16b
        0x5e22_0c20,     // sqadd b0, b1, b2
        0x0e02_0020,     // tbl v0.8b, {v1.16b}, v2.8b
        0x6f00_e420,     // movi v0.2d, #0xff
        0x0e12_3c20,     // umov w0, v1.h[4]
        0x4e13_1c20,     // mov v0.b[9], w1
        0x0e31_b820,     // addv b0, v1.8b
        0x0e22_0020,     // saddl v0.8h, v1.8b, v2.8b
        0x5e62_d020,     // sqdmull s0, h1, h2
        0x4f0f_0420,     // sshr v0.16b, v1.16b, #1
        0x5f0f_9420,     // sqshrn b0, h1, #1
        0x0f52_8820,     // mul v0.4h, v1.4h, v2.h[5]
        0x5f72_c820,     // sqdmulh h0, h1, v2.h[7]
        0x4e22_d420,     // fadd v0.4s, v1.4s, v2.4s
        0x7ee2_d420,     // fabd d0, d1, d2
        0x6ea1_f820,     // fsqrt v0.4s, v1.4s
        0x5ea1_d820,     // frecpe s0, s1
        0x6e30_f820,     // fmaxv s0, v1.4s
        0x7e30_d820,     // faddp s0, v1.2s
        0x4fa2_1820,     // fmla v0.4s, v1.4s, v2.s[3]
        0x5fa2_1820,     // fmla s0, s1, v2.s[3]
        0x4f20_fc20,     // fcvtzs v0.4s, v1.4s, #32
        0x5f40_e420,     // scvtf d0, d1, #64
        0x6f03_f600,     // fmov v0.2d, #1.0
    ];
    for (mode, fpen, allowed) in [
        (El0, 0b00, false),
        (El0, 0b01, false),
        (El0, 0b10, false),
        (El0, 0b11, true),
        (El1h, 0b00, false),
        (El1h, 0b01, true),
        (El1h, 0b10, false),
        (El1h, 0b11, true),
    ] {
        for raw in rows {
            let mut machine = machine(mode, &[raw]);
            machine.set("cpacr_el1", fpen << 20);
            for register in 32..96 {
                machine.set_register(register, 0x0101_0101_0101_0101 * u64::from(register));
            }
            let what = format!("{raw:#x} at {mode:?} with {fpen:#b}");
            let before = machine.clone();
            if allowed {
                machine.step().unwrap();
                assert_eq!(machine.pc(), CODE + 4, "{what}");
                continue;
            }
            assert_eq!(syndrome(&mut machine), NO_VECTORS, "{what}");
            assert_eq!(machine.get("elr_el1"), CODE, "{what}");
            for register in (0..31).chain(32..96) {
                let values = (machine.register(register), before.register(register));
                assert_eq!(values.0, values.1, "register {register} after {what}");
            }
            for name in ["fpcr", "fpsr"] {
                assert_eq!(machine.get(name), before.get(name), "{what}");
            }
            assert_eq!(machine.differing(&before), [], "{what}");
        }
    }
    let trap = Trap {
        interrupt: false,
        cause: NO_VECTORS,
        value: 0,
    };
    assert!(Exception(trap).to_string().contains("CPACR_EL1"));
}

#[test]
fn an_undefined_instruction_comes_before_the_trap_and_the_stack_pointer_after_it() {
    for (raw, fpen, expected) in [
        (0xad40_0020_u32, 0, 0x0200_0000), // ldp q0, q0, [x1]
        (0x3ce2_0820, 0, 0x0200_0000),     // ldr q0, [x1, x2] with a reserved extension
        (0x3dc0_03e0, 0, NO_VECTORS),      // ldr q0, [sp]
        (0x3dc0_03e0, FPEN, 0x9a00_0000),
        (0x0c40_8c20, 0, 0x0200_0000), // ld2 {v0.1d-v1.1d}, [x1], which is reserved
        (0x4c40_07e1, 0, NO_VECTORS),  // ld4 {v1.8h-v4.8h}, [sp]
        (0x4c40_07e1, FPEN, 0x9a00_0000),
        (0x1e02_7c00, 0, 0x0200_0000), // scvtf s0, w0 with a reserved scale
        (0x0ee2_8420, 0, 0x0200_0000), // add v0.1d, v1.1d, v2.1d, which is reserved
        (0x0eb1_b820, 0, 0x0200_0000), // addv s0, v1.2s, which is reserved
        (0x2e02_4020, 0, 0x0200_0000), // ext v0.8b, v1.8b, v2.8b, #8, which is reserved
        (0x0e00_3c20, 0, 0x0200_0000), // umov w0 from a lane without a size
        // Reserved: saddl and sqdmull of lanes of a size that they do not have, sshr of one lane
        // of 64 bits, shrn of lanes of 128 bits, mul by an element of 8 bits.
        (0x0ee2_0020, 0, 0x0200_0000),
        (0x0e22_d020, 0, 0x0200_0000),
        (0x0f40_0420, 0, 0x0200_0000),
        (0x0f40_8420, 0, 0x0200_0000),
        (0x0f02_8020, 0, 0x0200_0000),
        (0x0f00_8c20, 0, 0x0200_0000), // rshrn of lanes without a size
        // Reserved: fadd and fsqrt of one lane of 64 bits, fmul by an element of 64 bits with
        // one, and with a bit too many in the number of the element.
        (0x0e62_d420, 0, 0x0200_0000),
        (0x2ee1_f820, 0, 0x0200_0000),
        (0x0fc2_9020, 0, 0x0200_0000),
        (0x4fe2_9020, 0, 0x0200_0000),
        (0x5fe2_9020, 0, 0x0200_0000),
        // Conversions with fixed point: one lane of 64 bits, lanes of 8 bits and of 16.
        (0x0f40_fc20, 0, 0x0200_0000),
        (0x0f08_fc20, 0, 0x0200_0000),
        (0x4f10_e420, 0, 0x0200_0000),
        // Features that are not there: FEAT_FP16 twice, FEAT_RDM, FEAT_AES and FEAT_PMULL.
        (0x0f00_fc20, 0, 0x0200_0000),
        (0x0e42_1420, 0, 0x0200_0000),
        (0x2e42_8420, 0, 0x0200_0000),
        (0x4e28_4820, 0, 0x0200_0000),
        (0x0ee2_e020, 0, 0x0200_0000),
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", fpen);
        machine.set("sctlr_el1", SA);
        machine.set("sp_el1", DATA + 8);
        assert_eq!(syndrome(&mut machine), expected, "{raw:#x} with {fpen:#x}");
    }
}

/// The numbers of the halves of a vector register.
const fn halves(register: u8) -> [u8; 2] {
    [32 + 2 * register, 33 + 2 * register]
}

#[test]
fn a_load_of_a_vector_register_changes_all_of_it() {
    // `V[t]` is written with `ZeroExtend(data, 128)`, and memory is little-endian.
    const LOW: u64 = 0x8786_8584_8382_8180;
    const HIGH: u64 = 0x8f8e_8d8c_8b8a_8988;
    for (raw, first, second) in [
        (0x3d40_0001_u32, [LOW & 0xff, 0], None),    // ldr b1, [x0]
        (0x7d40_0001, [LOW & 0xffff, 0], None),      // ldr h1, [x0]
        (0xbd40_0001, [LOW & 0xffff_ffff, 0], None), // ldr s1, [x0]
        (0xfd40_0001, [LOW, 0], None),               // ldr d1, [x0]
        (0x3dc0_0001, [LOW, HIGH], None),            // ldr q1, [x0]
        // ldp s1, s2, [x0] and ldp d1, d2, [x0]
        (0x2d40_0801, [LOW & 0xffff_ffff, 0], Some([LOW >> 32, 0])),
        (0x6d40_0801, [LOW, 0], Some([HIGH, 0])),
        // ldp q31, q2, [x0]: no register is the one that is always zero.
        (0xad40_081f, [LOW, HIGH], Some([!LOW, !HIGH])),
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        let bytes: Vec<u8> = (0x80..0x90).chain((0x70..0x80).rev()).collect();
        assert!(machine.write(DATA, &bytes));
        assert!(machine.write(DATA + 16, &(!LOW).to_le_bytes()));
        assert!(machine.write(DATA + 24, &(!HIGH).to_le_bytes()));
        for register in 32..96 {
            machine.set_register(register, u64::MAX);
        }
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 4, "{raw:#x}");
        let read = |register| halves(register).map(|half| machine.register(half));
        assert_eq!(read(raw as u8 & 31), first, "{raw:#x}");
        assert_eq!(read(2), second.unwrap_or([u64::MAX; 2]), "{raw:#x}");
        assert_eq!(read(3), [u64::MAX; 2], "{raw:#x}");
    }
}

#[test]
fn a_store_of_a_vector_register_writes_no_more_than_its_size() {
    for (raw, size, count) in [
        (0x3d00_0001_u32, 1, 1), // str b1, [x0]
        (0x7d00_0001, 2, 1),     // str h1, [x0]
        (0xbd00_0001, 4, 1),     // str s1, [x0]
        (0xfd00_0001, 8, 1),     // str d1, [x0]
        (0x3d80_0001, 16, 1),    // str q1, [x0]
        (0x2d00_0801, 4, 2),     // stp s1, s2, [x0]
        (0x6d00_0801, 8, 2),     // stp d1, d2, [x0]
        (0xad00_0801, 16, 2),    // stp q1, q2, [x0]
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        let registers: [Vec<u8>; 2] = [(0x10..0x20).collect(), (0x20..0x30).collect()];
        for (register, bytes) in (1..).zip(&registers) {
            for (half, bytes) in halves(register).into_iter().zip(bytes.chunks(8)) {
                machine.set_register(half, u64::from_le_bytes(bytes.try_into().unwrap()));
            }
        }
        assert!(machine.write(DATA, &[0xee; 40]));
        machine.step().unwrap();
        let mut expected: Vec<u8> = registers[..count]
            .iter()
            .flat_map(|bytes| bytes[..size].to_vec())
            .collect();
        expected.resize(40, 0xee);
        let mut stored = [0; 40];
        assert!(machine.read(DATA, &mut stored));
        assert_eq!(stored[..], expected, "{raw:#x}");
    }
}

/// Loads of structures, whose registers begin with `0xaaaa...` in the low half and
/// `0xbbbb...` in the high one, from memory with the bytes 0x40, 0x41 and so on. How many
/// bytes each loads, and what its registers have then. The values follow from
/// `execute_aarch64_instrs_memory_vector_multiple_no_wb` and
/// `execute_aarch64_instrs_memory_vector_single_no_wb` in Arm's Sail model.
type Loaded = (u32, usize, &'static [[u64; 2]]);
#[rustfmt::skip]
const STRUCTURES: &[Loaded] = &[
    // ld1 {v1.16b}, [x0]
    (0x4c40_7001, 16, &[
        [0x4746_4544_4342_4140, 0x4f4e_4d4c_4b4a_4948],
    ]),
    // ld1 {v1.1d}, [x0]
    (0x0c40_7c01, 8, &[
        [0x4746_4544_4342_4140, 0],
    ]),
    // ld1 {v31.4h-v2.4h}, [x0]
    (0x0c40_241f, 32, &[
        [0x4746_4544_4342_4140, 0],
        [0x4f4e_4d4c_4b4a_4948, 0],
        [0x5756_5554_5352_5150, 0],
        [0x5f5e_5d5c_5b5a_5958, 0],
    ]),
    // ld1 {v1.2d-v4.2d}, [x0]
    (0x4c40_2c01, 64, &[
        [0x4746_4544_4342_4140, 0x4f4e_4d4c_4b4a_4948],
        [0x5756_5554_5352_5150, 0x5f5e_5d5c_5b5a_5958],
        [0x6766_6564_6362_6160, 0x6f6e_6d6c_6b6a_6968],
        [0x7776_7574_7372_7170, 0x7f7e_7d7c_7b7a_7978],
    ]),
    // ld2 {v1.8b-v2.8b}, [x0]
    (0x0c40_8001, 16, &[
        [0x4e4c_4a48_4644_4240, 0],
        [0x4f4d_4b49_4745_4341, 0],
    ]),
    // ld2 {v1.4s-v2.4s}, [x0]
    (0x4c40_8801, 32, &[
        [0x4b4a_4948_4342_4140, 0x5b5a_5958_5352_5150],
        [0x4f4e_4d4c_4746_4544, 0x5f5e_5d5c_5756_5554],
    ]),
    // ld3 {v1.2s-v3.2s}, [x0]
    (0x0c40_4801, 24, &[
        [0x4f4e_4d4c_4342_4140, 0],
        [0x5352_5150_4746_4544, 0],
        [0x5756_5554_4b4a_4948, 0],
    ]),
    // ld3 {v1.8h-v3.8h}, [x0]
    (0x4c40_4401, 48, &[
        [0x5352_4d4c_4746_4140, 0x6b6a_6564_5f5e_5958],
        [0x5554_4f4e_4948_4342, 0x6d6c_6766_6160_5b5a],
        [0x5756_5150_4b4a_4544, 0x6f6e_6968_6362_5d5c],
    ]),
    // ld4 {v31.16b-v2.16b}, [x0]
    (0x4c40_001f, 64, &[
        [0x5c58_5450_4c48_4440, 0x7c78_7470_6c68_6460],
        [0x5d59_5551_4d49_4541, 0x7d79_7571_6d69_6561],
        [0x5e5a_5652_4e4a_4642, 0x7e7a_7672_6e6a_6662],
        [0x5f5b_5753_4f4b_4743, 0x7f7b_7773_6f6b_6763],
    ]),
    // ld4 {v1.2d-v4.2d}, [x0]
    (0x4c40_0c01, 64, &[
        [0x4746_4544_4342_4140, 0x6766_6564_6362_6160],
        [0x4f4e_4d4c_4b4a_4948, 0x6f6e_6d6c_6b6a_6968],
        [0x5756_5554_5352_5150, 0x7776_7574_7372_7170],
        [0x5f5e_5d5c_5b5a_5958, 0x7f7e_7d7c_7b7a_7978],
    ]),
    // ld1 {v1.b}[3], [x0]
    (0x0d40_0c01, 1, &[
        [0xaaaa_aaaa_40aa_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
    ]),
    // ld1 {v1.b}[9], [x0]
    (0x4d40_0401, 1, &[
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_bbbb_40bb],
    ]),
    // ld2 {v1.h-v2.h}[1], [x0]
    (0x0d60_4801, 4, &[
        [0xaaaa_aaaa_4140_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
        [0xaaaa_aaaa_4342_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
    ]),
    // ld3 {v1.h-v3.h}[5], [x0]
    (0x4d40_6801, 6, &[
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4140_bbbb],
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4342_bbbb],
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4544_bbbb],
    ]),
    // ld4 {v1.s-v4.s}[1], [x0]
    (0x0d60_b001, 16, &[
        [0x4342_4140_aaaa_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
        [0x4746_4544_aaaa_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
        [0x4b4a_4948_aaaa_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
        [0x4f4e_4d4c_aaaa_aaaa, 0xbbbb_bbbb_bbbb_bbbb],
    ]),
    // ld4 {v1.s-v4.s}[2], [x0]
    (0x4d60_a001, 16, &[
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4342_4140],
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4746_4544],
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4b4a_4948],
        [0xaaaa_aaaa_aaaa_aaaa, 0xbbbb_bbbb_4f4e_4d4c],
    ]),
    // ld1 {v1.d}[0], [x0]
    (0x0d40_8401, 8, &[
        [0x4746_4544_4342_4140, 0xbbbb_bbbb_bbbb_bbbb],
    ]),
    // ld1 {v1.d}[1], [x0]
    (0x4d40_8401, 8, &[
        [0xaaaa_aaaa_aaaa_aaaa, 0x4746_4544_4342_4140],
    ]),
    // ld4 {v31.b-v2.b}[15], [x0]
    (0x4d60_3c1f, 4, &[
        [0xaaaa_aaaa_aaaa_aaaa, 0x40bb_bbbb_bbbb_bbbb],
        [0xaaaa_aaaa_aaaa_aaaa, 0x41bb_bbbb_bbbb_bbbb],
        [0xaaaa_aaaa_aaaa_aaaa, 0x42bb_bbbb_bbbb_bbbb],
        [0xaaaa_aaaa_aaaa_aaaa, 0x43bb_bbbb_bbbb_bbbb],
    ]),
    // ld1r {v1.8b}, [x0]
    (0x0d40_c001, 1, &[
        [0x4040_4040_4040_4040, 0],
    ]),
    // ld2r {v31.8h-v0.8h}, [x0]
    (0x4d60_c41f, 4, &[
        [0x4140_4140_4140_4140, 0x4140_4140_4140_4140],
        [0x4342_4342_4342_4342, 0x4342_4342_4342_4342],
    ]),
    // ld3r {v1.2s-v3.2s}, [x0]
    (0x0d40_e801, 12, &[
        [0x4342_4140_4342_4140, 0],
        [0x4746_4544_4746_4544, 0],
        [0x4b4a_4948_4b4a_4948, 0],
    ]),
    // ld4r {v1.2d-v4.2d}, [x0]
    (0x4d60_ec01, 32, &[
        [0x4746_4544_4342_4140, 0x4746_4544_4342_4140],
        [0x4f4e_4d4c_4b4a_4948, 0x4f4e_4d4c_4b4a_4948],
        [0x5756_5554_5352_5150, 0x5756_5554_5352_5150],
        [0x5f5e_5d5c_5b5a_5958, 0x5f5e_5d5c_5b5a_5958],
    ]),
];

/// The bytes that [`STRUCTURES`] are about.
fn structure_bytes() -> [u8; 64] {
    std::array::from_fn(|i| 0x40 + i as u8)
}

/// The halves of register `i` of a structure that begins with the one in the word.
fn halves_of(raw: u32, i: u8) -> [u8; 2] {
    halves((raw as u8 % 32 + i) % 32)
}

#[test]
fn each_element_of_a_structure_is_loaded_into_its_lane() {
    for &(raw, _, registers) in STRUCTURES {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        assert!(machine.write(DATA, &structure_bytes()));
        for register in 0..32 {
            let [low, high] = halves(register);
            machine.set_register(low, 0xaaaa_aaaa_aaaa_aaaa);
            machine.set_register(high, 0xbbbb_bbbb_bbbb_bbbb);
        }
        let mut expected: Vec<_> = (0..96).map(|index| machine.register(index)).collect();
        for (i, values) in (0..).zip(registers) {
            for (half, &value) in halves_of(raw, i).into_iter().zip(values) {
                expected[usize::from(half)] = value;
            }
        }
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 4, "{raw:#x}");
        let found: Vec<_> = (0..96).map(|index| machine.register(index)).collect();
        assert_eq!(found, expected, "{raw:#x}");
    }
}

#[test]
fn a_store_of_a_structure_writes_its_elements_and_nothing_else() {
    for &(raw, size, registers) in STRUCTURES {
        // Bit 22 tells loads from stores. One element for all lanes is only loaded.
        let replicates = raw >> 24 & 1 == 1 && raw >> 14 & 3 == 3;
        if replicates {
            continue;
        }
        let raw = raw & !(1 << 22);
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        assert!(machine.write(DATA - 16, &[0xee; 96]));
        for index in 32..96 {
            machine.set_register(index, 0xdddd_dddd_dddd_dddd);
        }
        for (i, values) in (0..).zip(registers) {
            let [low, high] = halves_of(raw, i);
            machine.set_register(low, values[0]);
            // What 8 bytes of a register leave out is not stored.
            let is_used = raw >> 30 & 1 == 1 || values[1] != 0;
            let rest = if is_used { values[1] } else { u64::MAX };
            machine.set_register(high, rest);
        }
        let registers = |machine: &Machine| (0..96).map(|i| machine.register(i)).collect();
        let before: Vec<_> = registers(&machine);
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 4, "{raw:#x}");
        assert_eq!(registers(&machine), before, "{raw:#x}");
        let mut expected = [0xee; 96];
        expected[16..16 + size].copy_from_slice(&structure_bytes()[..size]);
        let mut found = [0; 96];
        assert!(machine.read(DATA - 16, &mut found));
        assert_eq!(found, expected, "{raw:#x}");
    }
}

#[test]
fn a_structure_moves_its_base_by_its_size_or_by_a_register() {
    const X2: u64 = 48_u64.wrapping_neg();
    for (raw, base, expected) in [
        (0x0d9f_0402_u32, 0, DATA + 1), // st1 {v2.b}[1], [x0], #1
        (0x4ddf_6802, 0, DATA + 6),     // ld3 {v2.h-v4.h}[5], [x0], #6
        (0x0dff_e802, 0, DATA + 16),    // ld4r {v2.2s-v5.2s}, [x0], #16
        (0x0cdf_4402, 0, DATA + 24),    // ld3 {v2.4h-v4.4h}, [x0], #24
        (0x4cdf_081f, 0, DATA + 64),    // ld4 {v31.4s-v2.4s}, [x0], #64
        (0x0cc2_7002, 0, DATA - 48),    // ld1 {v2.8b}, [x0], x2
        // ld1 {v2.16b}, [x0], x0
        (0x4cc0_7002, 0, DATA.wrapping_mul(2)),
        (0x4c9f_8fe2, 31, DATA + 0x220), // st2 {v2.2d-v3.2d}, [sp], #32
        (0x4cc2_73e2, 31, DATA + 0x1d0), // ld1 {v2.16b}, [sp], x2
        (0x4d40_6801, 0, DATA),          // ld3 {v1.h-v3.h}[5], [x0]
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        machine.set_register(2, X2);
        let before = machine.clone();
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 4, "{raw:#x}");
        for register in 0..32 {
            let old = before.register(register);
            let expected = if register == base { expected } else { old };
            assert_eq!(machine.register(register), expected, "{register}: {raw:#x}");
        }
    }
}

#[test]
fn a_structure_whose_last_element_faults_changes_nothing() {
    // In Arm's Sail model the earlier elements are loaded or stored by then. That all of
    // them or none are is a choice, which `docs/architecture.md` has.
    const END: u64 = RAM_BASE + RAM_SIZE;
    for (raw, before_end, stores) in [
        (0x4cdf_081f_u32, 60, false), // ld4 {v31.4s-v2.4s}, [x0], #64
        (0x4cdf_2002, 63, false),     // ld1 {v2.16b-v5.16b}, [x0], #64
        (0x4ddf_6802, 4, false),      // ld3 {v2.h-v4.h}[5], [x0], #6
        (0x4de1_cc02, 8, false),      // ld2r {v2.2d-v3.2d}, [x0], x1
        (0x4c9f_0802, 60, true),      // st4 {v2.4s-v5.4s}, [x0], #64
        (0x0c9f_6002, 23, true),      // st1 {v2.8b-v4.8b}, [x0], #24
        (0x4da1_8402, 8, true),       // st2 {v2.d-v3.d}[1], [x0], x1
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        machine.set_register(0, END - before_end);
        assert!(machine.write(END - 64, &structure_bytes()));
        for register in 32..96 {
            machine.set_register(register, 0x0101_0101_0101_0101 * u64::from(register));
        }
        let before = machine.clone();
        let expected = if stores { 0x9600_0050 } else { 0x9600_0010 };
        assert_eq!(syndrome(&mut machine), expected, "{raw:#x}");
        assert_eq!(machine.get("far_el1"), END, "{raw:#x}");
        for register in 0..96 {
            let values = (machine.register(register), before.register(register));
            assert_eq!(values.0, values.1, "register {register} after {raw:#x}");
        }
        assert_eq!(machine.differing(&before), [], "{raw:#x}");
    }
}

// Bits of FPCR.
const AHP: u64 = 1 << 26;
const DN: u64 = 1 << 25;
const FZ: u64 = 1 << 24;
const TO_LARGER: u64 = 1 << 22;
const TO_SMALLER: u64 = 2 << 22;
const TO_ZERO: u64 = 3 << 22;
// Bits of FPSR.
const IOC: u64 = 1;
const DZC: u64 = 1 << 1;
const OFC: u64 = 1 << 2;
const UFC: u64 = 1 << 3;
const IXC: u64 = 1 << 4;
const IDC: u64 = 1 << 7;
const QC: u64 = 1 << 27;

const X0: u8 = 0;
const X1: u8 = 1;
const V0: u8 = 32;
const V1: u8 = 34;
const V1_HI: u8 = 35;
const V2: u8 = 36;
const V3: u8 = 38;

/// The bits of a single in a register. What is above must not matter.
const fn single(bits: u32) -> u64 {
    0xdead_beef << 32 | bits as u64
}

const fn s(value: f32) -> u64 {
    single(value.to_bits())
}

const fn d(value: f64) -> u64 {
    value.to_bits()
}

/// An instruction, the registers that it reads, FPCR, the register that it changes with
/// its value, and FPSR. Of a vector register that is the low half; the high one is 0.
type Computation = (u32, &'static [(u8, u64)], u64, (u8, u64), u64);
/// The values follow from Arm's pseudocode, such as `FPRoundBase`, `FPProcessNaNs`,
/// `FPMulAdd`, `FPConvert`, `FPRoundInt`, `FPToFixed` and `FixedToFP`.
#[rustfmt::skip]
const COMPUTATIONS: &[Computation] = &[
    // fdiv s0, s1, s2
    (0x1e22_1820, &[(V1, s(1.0)), (V2, s(3.0))], 0, (V0, 0x3eaa_aaab), IXC),
    (0x1e22_1820, &[(V1, s(1.0)), (V2, s(3.0))], TO_LARGER, (V0, 0x3eaa_aaab), IXC),
    (0x1e22_1820, &[(V1, s(1.0)), (V2, s(3.0))], TO_SMALLER, (V0, 0x3eaa_aaaa), IXC),
    (0x1e22_1820, &[(V1, s(1.0)), (V2, s(3.0))], TO_ZERO, (V0, 0x3eaa_aaaa), IXC),
    // fsub d0, d1, d2
    (0x1e62_3820, &[(V1, d(1.0)), (V2, d(1.0))], TO_SMALLER, (V0, 1 << 63), 0),
    // fmul s0, s1, s2
    (0x1e22_0820, &[(V1, single(1)), (V2, s(1.0))], FZ, (V0, 0), IDC),
    (0x1e22_0820, &[(V1, single(0x0080_0000)), (V2, s(0.5))], FZ, (V0, 0), UFC),
    (0x1e22_0820, &[(V1, single(0x0080_0000)), (V2, s(0.5))], 0, (V0, 0x0040_0000), 0),
    // fnmul s0, s1, s2
    (0x1e22_8820, &[(V1, single(0x7fc0_0022)), (V2, s(3.0))], DN, (V0, 0xffc0_0000), 0),
    // fmadd, fmsub, fnmadd and fnmsub s0, s1, s2, s3
    (0x1f02_0c20, &[(V1, s(2.0)), (V2, s(3.0)), (V3, s(1.0))], 0, (V0, 0x40e0_0000), 0),
    (0x1f02_8c20, &[(V1, s(2.0)), (V2, s(3.0)), (V3, s(1.0))], 0, (V0, 0xc0a0_0000), 0),
    (0x1f22_0c20, &[(V1, s(2.0)), (V2, s(3.0)), (V3, s(1.0))], 0, (V0, 0xc0e0_0000), 0),
    (0x1f22_8c20, &[(V1, s(2.0)), (V2, s(3.0)), (V3, s(1.0))], 0, (V0, 0x40a0_0000), 0),
    (0x1f02_8c20, &[(V1, single(0x7fc0_0022)), (V2, s(3.0)), (V3, s(1.0))], 0, (V0, 0xffc0_0022), 0),
    // fmax and fmaxnm s0, s1, s2
    (0x1e22_4820, &[(V1, single(0x7fc0_0001)), (V2, s(1.0))], 0, (V0, 0x7fc0_0001), 0),
    (0x1e22_6820, &[(V1, single(0x7fc0_0001)), (V2, s(1.0))], 0, (V0, 0x3f80_0000), 0),
    // fabs s0, s1
    (0x1e20_c020, &[(V1, single(0xff80_0001))], FZ | DN, (V0, 0x7f80_0001), 0),
    // fsqrt d0, d1
    (0x1e61_c020, &[(V1, d(-1.0))], 0, (V0, 0x7ff8_0000_0000_0000), IOC),
    // frintx, frinti and frinta d0, d1
    (0x1e67_4020, &[(V1, d(2.5))], 0, (V0, d(2.0)), IXC),
    (0x1e67_c020, &[(V1, d(2.5))], TO_LARGER, (V0, d(3.0)), 0),
    (0x1e66_4020, &[(V1, d(2.5))], 0, (V0, d(3.0)), 0),
    // fcvt h0, s1
    (0x1e23_c020, &[(V1, s(65536.0))], 0, (V0, 0x7c00), OFC | IXC),
    (0x1e23_c020, &[(V1, s(65536.0))], AHP, (V0, 0x7c00), 0),
    // fcvt s0, h1
    (0x1ee2_4020, &[(V1, single(0xffff_7c00))], AHP, (V0, 0x4780_0000), 0),
    (0x1ee2_4020, &[(V1, single(0xffff_0001))], FZ, (V0, 0x3380_0000), 0),
    // fcvtas and fcvtzs w0, s1
    (0x1e24_0020, &[(V1, s(-2.5))], 0, (X0, 0xffff_fffd), IXC),
    (0x1e38_0020, &[(V1, s(-3e9))], 0, (X0, 0x8000_0000), IOC),
    // fcvtzs w0, d1, #32
    (0x1e58_8020, &[(V1, d(0.5))], 0, (X0, 0x7fff_ffff), IOC),
    // scvtf d0, x1, #64
    (0x9e42_0020, &[(X1, 1 << 63)], 0, (V0, d(-0.5)), 0),
    // ucvtf s0, w1
    (0x1e23_0020, &[(X1, 0xdead_beef_ffff_ffff)], 0, (V0, 0x4f80_0000), IXC),
    // fmov s0, s1
    (0x1e20_4020, &[(V1, 0xdead_beef_1234_5678)], 0, (V0, 0x1234_5678), 0),
    // fmov d0, #-0.1328125
    (0x1e78_3000, &[], 0, (V0, 0xbfc1_0000_0000_0000), 0),
    // fmov x0, v1.d[1]
    (0x9eae_0020, &[(V1_HI, 5)], 0, (X0, 5), 0),
];

/// A machine that may compute and is about to execute these instructions. The first
/// registers of both kinds have ones in all bits.
fn computer(program: &[u32], operands: &[(u8, u64)], fpcr: u64) -> Machine {
    let mut machine = machine(El1h, program);
    machine.set("cpacr_el1", FPEN);
    machine.set("fpcr", fpcr);
    for register in (0..4).chain(V0..V0 + 8) {
        machine.set_register(register, u64::MAX);
    }
    for &(register, value) in operands {
        machine.set_register(register, value);
    }
    machine
}

/// What an instruction has changed besides its address and FPSR, which has to be as
/// expected.
fn assert_changed(raw: u32, before: &Machine, changed: &[(u8, u64)], fpsr: u64) {
    let mut machine = before.clone();
    machine.step().unwrap();
    let what = format!("{raw:#x} with FPCR {:#x}", before.get("fpcr"));
    assert_eq!(machine.pc(), CODE + 4, "{what}");
    for register in 0..96 {
        let new = changed.iter().find(|change| change.0 == register);
        let expected = new.map_or(before.register(register), |change| change.1);
        let found = machine.register(register);
        assert_eq!(
            found, expected,
            "register {register} after {what}: {found:#x}"
        );
    }
    assert_eq!(machine.get("fpsr"), fpsr, "{what}");
}

#[test]
fn a_computation_has_the_result_and_the_flags_of_arm() {
    for &(raw, operands, fpcr, (register, value), fpsr) in COMPUTATIONS {
        let before = computer(&[raw], operands, fpcr);
        let changed = [(register, value), (V0 + 1, 0)];
        let count = if register == V0 { 2 } else { 1 };
        assert_changed(raw, &before, &changed[..count], fpsr);
    }
    // fmov v0.d[1], x1, which keeps the low half.
    let before = computer(&[0x9eaf_0020], &[(X1, 7)], 0);
    assert_changed(0x9eaf_0020, &before, &[(V0 + 1, 7)], 0);
}

/// A vector register, the low half first.
type Halves = [u64; 2];

/// An instruction, V1 and V2, what V0 has afterwards, and FPSR, which was 0. Before, V0 has
/// ones in all bits.
type OnLanes = (u32, Halves, Halves, Halves, u64);
/// The values follow from Arm's pseudocode, such as `SatQ`, `Reduce`, `PolynomialMult`,
/// `AdvSIMDExpandImm` and `UnsignedRecipEstimate`, and the functions that execute each
/// instruction, such as `shift_right_narrow_uniform_sisd`.
#[rustfmt::skip]
const ON_LANES: &[OnLanes] = &[
    // add v0.8b, v1.8b, v2.8b
    (0x0e22_8420, [0xff7f_01ff_00ff_8010, 5], [0x0101_0101_0101_8001, 6], [0x0080_0200_0100_0011, 0], 0),
    // uqadd b0, b1, b2
    (0x7e22_0c20, [0x12ff, 0], [0x3401, 0], [0xff, 0], QC),
    // sqadd v0.4h, v1.4h, v2.4h
    (0x0e62_0c20, [0x7fff_8000_0001_7ffe, 0], [0x0001_ffff_0001_0001, 0], [0x7fff_8000_0002_7fff, 0], QC),
    // uqsub v0.2s, v1.2s, v2.2s
    (0x2ea2_2c20, [0x1_0000_0005, 0], [0x2_0000_0003, 0], [0x2, 0], QC),
    // suqadd b0, b1
    (0x5e20_3820, [0xff, 0], [0, 0], [0x7f, 0], QC),
    // usqadd b0, b1
    (0x7e20_3820, [0xff, 0], [0, 0], [0xfe, 0], 0),
    // sqabs b0, b1
    (0x5e20_7820, [0x80, 0], [0, 0], [0x7f, 0], QC),
    // abs v0.8b, v1.8b
    (0x0e20_b820, [0x80ff, 0], [0, 0], [0x8001, 0], 0),
    // sqneg h0, h1
    (0x7e60_7820, [0x8000, 0], [0, 0], [0x7fff, 0], QC),
    // sqdmulh h0, h1, h2
    (0x5e62_b420, [0x8000, 0], [0x8000, 0], [0x7fff, 0], QC),
    (0x5e62_b420, [0x4000, 0], [1, 0], [0, 0], 0),
    // sqrdmulh h0, h1, h2
    (0x7e62_b420, [0x4000, 0], [1, 0], [1, 0], 0),
    // sqxtn2 v0.8h, v1.4s
    (0x4e61_4820, [0x0001_0000_0000_7fff, 0x8000_7fff_ffff_8000], [0, 0], [0xffff_ffff_ffff_ffff, 0x8000_8000_7fff_7fff], QC),
    // sqxtun b0, h1
    (0x7e21_2820, [0xffff, 0], [0, 0], [0, 0], QC),
    // uqxtn s0, d1
    (0x7ea1_4820, [0x1_0000_0000, 0], [0, 0], [0xffff_ffff, 0], QC),
    // xtn v0.8b, v1.8h
    (0x0e21_2820, [0x0504_0603_0702_0801, 0x0108_0207_0306_0405], [0, 0], [0x0807_0605_0403_0201, 0], 0),
    // shll v0.8h, v1.8b, #8
    (0x2e21_3820, [0x8001_0203_0405_06ff, 9], [0, 0], [0x0400_0500_0600_ff00, 0x8000_0100_0200_0300], 0),
    // sshl v0.4h, v1.4h, v2.4h
    (0x0e62_4420, [0x8001_8001_4001_8001, 0], [0x00ff_0110_0001_01f0, 0], [0xc000_0000_8002_ffff, 0], 0),
    // ushl d0, d1, d2
    (0x7ee2_4420, [1 << 63, 0], [0xc0, 0], [0, 0], 0),
    // srshl d0, d1, d2
    (0x5ee2_5420, [0xffff_ffff_ffff_ffff, 0], [0xff, 0], [0, 0], 0),
    // urshl d0, d1, d2
    (0x7ee2_5420, [1 << 63, 0], [0xc0, 0], [1, 0], 0),
    // sqshl b0, b1, b2
    (0x5e22_4c20, [0xc0, 0], [1, 0], [0x80, 0], 0),
    (0x5e22_4c20, [0xc0, 0], [2, 0], [0x80, 0], QC),
    // uqrshl b0, b1, b2
    (0x7e22_5c20, [0xff, 0], [0xff, 0], [0x80, 0], 0),
    // urhadd v0.8b, v1.8b, v2.8b
    (0x2e22_1420, [0xff01, 0], [0xff02, 0], [0xff02, 0], 0),
    // uhsub v0.8b, v1.8b, v2.8b
    (0x2e22_2420, [0, 0], [1, 0], [0xff, 0], 0),
    // sabd v0.8b, v1.8b, v2.8b
    (0x0e22_7420, [0x8001, 0], [0x7f03, 0], [0xff02, 0], 0),
    // cmgt v0.8b, v1.8b, v2.8b
    (0x0e22_3420, [0x7f_8001, 0], [0x80_7f01, 0], [0xff_0000, 0], 0),
    // cmhi v0.8b, v1.8b, v2.8b
    (0x2e22_3420, [0x7f_8001, 0], [0x80_7f01, 0], [0xff00, 0], 0),
    // cmtst v0.2s, v1.2s, v2.2s
    (0x0ea2_8c20, [0x1_0000_0006, 0], [0x2_0000_0004, 0], [0xffff_ffff, 0], 0),
    // mls v0.8b, v1.8b, v2.8b
    (0x2e22_9420, [0x1003, 0], [0x1004, 0], [0xffff_ffff_ffff_fff3, 0], 0),
    // pmul v0.8b, v1.8b, v2.8b
    (0x2e22_9c20, [0xff03, 0], [0xff03, 0], [0x5505, 0], 0),
    // addp v0.4h, v1.4h, v2.4h
    (0x0e62_bc20, [0x0004_0003_0002_0001, 0], [0x0040_0030_0020_0010, 0], [0x0070_0030_0007_0003, 0], 0),
    // addv b0, v1.8b
    (0x0e31_b820, [0xff02_0000_0000_0001, 7], [0, 0], [0x2, 0], 0),
    // saddlv s0, v1.4h
    (0x0e70_3820, [0xffff_ffff_0000_0000, 0], [0, 0], [0xffff_fffe, 0], 0),
    // umaxv h0, v1.8h
    (0x6e70_a820, [0x7fff, 0x8000_0000_0000_0000], [0, 0], [0x8000, 0], 0),
    // uadalp v0.4h, v1.8b
    (0x2e20_6820, [0xffff_0001_0000_0000, 0], [0, 0], [0x01fd_0000_ffff_ffff, 0], 0),
    // cls v0.4h, v1.4h
    (0x0e60_4820, [0x0000_ffff_8000_c000, 0], [0, 0], [0x000f_000f_0000_0001, 0], 0),
    // rev32 v0.8b, v1.8b
    (0x2e20_0820, [0x0102_0304_0506_0708, 0], [0, 0], [0x0403_0201_0807_0605, 0], 0),
    // urecpe v0.4s, v1.4s
    (0x4ea1_c820, [0xffff_ffff_c000_0000, 0x7fff_ffff_8000_0000], [0, 0], [0x8000_0000_aa80_0000, 0xffff_ffff_ff80_0000], 0),
    // ursqrte v0.4s, v1.4s
    (0x6ea1_c820, [0xffff_ffff_8000_0000, 0x3fff_ffff_4000_0000], [0, 0], [0x8000_0000_b480_0000, 0xffff_ffff_ff80_0000], 0),
    // tbx v0.8b, {v1.16b}, v2.8b
    (0x0e02_1020, [0x1716_1514_1312_1110, 0x1f1e_1d1c_1b1a_1918], [0xff10_0f08_0700, 0], [0x1010_ffff_1f18_1710, 0], 0),
    // tbl v0.8b, {v1.16b}, v2.8b
    (0x0e02_0020, [0x1716_1514_1312_1110, 0x1f1e_1d1c_1b1a_1918], [0xff10_0f08_0700, 0], [0x1010_0000_1f18_1710, 0], 0),
    // ext v0.8b, v1.8b, v2.8b, #3
    (0x2e02_1820, [0x0706_0504_0302_0100, 1], [0x1716_1514_1312_1110, 1], [0x1211_1007_0605_0403, 0], 0),
    // trn2 v0.4h, v1.4h, v2.4h
    (0x0e42_6820, [0x0003_0002_0001_0000, 0], [0x0013_0012_0011_0010, 0], [0x0013_0003_0011_0001, 0], 0),
    // mov h0, v1.h[7]
    (0x5e1e_0420, [0, 0x1234_0000_0000_0000], [0, 0], [0x1234, 0], 0),
    // bit v0.16b, v1.16b, v2.16b
    (0x6ea2_1c20, [0, 0], [0xff00, 0xff], [0xffff_ffff_ffff_00ff, 0xffff_ffff_ffff_ff00], 0),
    // bif v0.16b, v1.16b, v2.16b
    (0x6ee2_1c20, [0, 0], [0xff00, 0xff], [0xff00, 0xff], 0),
    // bic v0.4s, #0xe9, lsl #16
    (0x6f07_5520, [0, 0], [0, 0], [0xff16_ffff_ff16_ffff; 2], 0),
    // movi v0.2s, #0x4f, msl #16
    (0x0f02_d5e0, [0, 0], [0, 0], [0x004f_ffff_004f_ffff, 0], 0),
    // mvni v0.4h, #0x75
    (0x2f03_86a0, [0, 0], [0, 0], [0xff8a_ff8a_ff8a_ff8a, 0], 0),
    // movi d0, #0xff0000ffffffff00
    (0x2f04_e7c0, [0, 0], [0, 0], [0xff00_00ff_ffff_ff00, 0], 0),
    // saddl v0.8h, v1.8b, v2.8b
    (0x0e22_0020, [0x807f_01ff_00ff_8010, 5], [0x8001_0101_0101_8001, 6], [0x1_0000_ff00_0011, 0xff00_0080_0002_0000], 0),
    // uaddl2 v0.8h, v1.16b, v2.16b
    (0x6e22_0020, [7, 0xff00_0000_0000_0001], [9, 0xff00_0000_0000_0002], [3, 0x1fe_0000_0000_0000], 0),
    // saddw v0.4s, v1.4s, v2.4h
    (0x0e62_1020, [0x1_0000_0000, 0x7fff_ffff_0000_0005], [0x1_fffe_8000_ffff, 3], [0xffff_8001_ffff_ffff, 0x8000_0000_0000_0003], 0),
    // uaddw2 v0.2d, v1.2d, v2.4s
    (0x6ea2_1020, [0xffff_ffff_ffff_ffff, 1], [5, 0xffff_ffff_0000_0001], [0, 0x1_0000_0000], 0),
    // ssubl v0.2d, v1.2s, v2.2s
    (0x0ea2_2020, [0x8000_0000_0000_0001, 0], [0x7fff_ffff_0000_0002, 0], [0xffff_ffff_ffff_ffff, 0xffff_ffff_0000_0001], 0),
    // usubw v0.8h, v1.8h, v2.8b
    (0x2e22_3020, [1, 0], [0x80, 0], [0xff81, 0], 0),
    // addhn v0.8b, v1.8h, v2.8h
    (0x0e22_4020, [0xfff0_7f80, 0x1234_0000_0000_0000], [0x10_0080, 0x100_0000_0000_0000], [0x1300_0000_0000_0080, 0], 0),
    // raddhn2 v0.16b, v1.8h, v2.8h
    (0x6e22_4020, [0xff80_007f_0080, 0], [0, 0], [0xffff_ffff_ffff_ffff, 1], 0),
    // subhn v0.2s, v1.2d, v2.2d
    (0x0ea2_6020, [0, 0x5_0000_0000], [1, 0x3_0000_0001], [0x1_ffff_ffff, 0], 0),
    // rsubhn v0.4h, v1.4s, v2.4s
    (0x2e62_6020, [0x1_8000_0001_8000, 0], [1, 0], [0x2_0001, 0], 0),
    // sabal v0.8h, v1.8b, v2.8b
    (0x0e22_5020, [0x807f, 0], [0x7f80, 0], [0xffff_ffff_00fe_00fe, 0xffff_ffff_ffff_ffff], 0),
    // uabal2 v0.4s, v1.8h, v2.8h
    (0x6e62_5020, [0, 0xffff], [0, 1], [0xffff_ffff_0000_fffd, 0xffff_ffff_ffff_ffff], 0),
    // sabdl v0.8h, v1.8b, v2.8b
    (0x0e22_7020, [0x8001, 0], [0x7f03, 0], [0xff_0002, 0], 0),
    // smlal v0.4s, v1.4h, v2.4h
    (0x0e62_8020, [0x8000_ffff, 0], [0x8000_0002, 0], [0x3fff_ffff_ffff_fffd, 0xffff_ffff_ffff_ffff], 0),
    // umlsl v0.4s, v1.4h, v2.4h
    (0x2e62_a020, [0x8000_ffff, 0], [0x8000_0002, 0], [0xbfff_ffff_fffe_0001, 0xffff_ffff_ffff_ffff], 0),
    // smull2 v0.2d, v1.4s, v2.4s
    (0x4ea2_c020, [1, 0x8000_0000_ffff_ffff], [2, 0x8000_0000_ffff_ffff], [1, 0x4000_0000_0000_0000], 0),
    // umull2 v0.2d, v1.4s, v2.4s
    (0x6ea2_c020, [1, 0x8000_0000_ffff_ffff], [2, 0x8000_0000_ffff_ffff], [0xffff_fffe_0000_0001, 0x4000_0000_0000_0000], 0),
    // pmull v0.8h, v1.8b, v2.8b
    (0x0e22_e020, [0xff03, 0], [0xff03, 0], [0x5555_0005, 0], 0),
    // sqdmull s0, h1, h2
    (0x5e62_d020, [0x8000, 0], [0x8000, 0], [0x7fff_ffff, 0], QC),
    // sqdmull v0.2d, v1.2s, v2.2s
    (0x0ea2_d020, [0x7fff_ffff_0000_0003, 0], [0x8000_0000_ffff_fffe, 0], [0xffff_ffff_ffff_fff4, 0x8000_0001_0000_0000], 0),
    // sqdmlal s0, h1, h2
    (0x5e62_9020, [0x8000, 0], [0x8000, 0], [0x7fff_fffe, 0], QC),
    // sqdmlsl s0, h1, h2
    (0x5e62_b020, [0x8000, 0], [0x8000, 0], [0x8000_0000, 0], QC),
    // sqdmlal2 v0.4s, v1.8h, v2.8h
    (0x4e62_9020, [0, 0x3_7fff], [0, 0x5_7fff], [0x1d_7ffe_0001, 0xffff_ffff_ffff_ffff], 0),
    // sshr d0, d1, #64
    (0x5f40_0420, [0x8000_0000_0000_0000, 0], [0, 0], [0xffff_ffff_ffff_ffff, 0], 0),
    // ushr d0, d1, #64
    (0x7f40_0420, [0x8000_0000_0000_0000, 0], [0, 0], [0, 0], 0),
    // sshr v0.8b, v1.8b, #3
    (0x0f0d_0420, [0x80f7_087f, 0], [0, 0], [0xf0fe_010f, 0], 0),
    // srshr d0, d1, #64
    (0x5f40_2420, [0x8000_0000_0000_0000, 0], [0, 0], [0, 0], 0),
    // urshr d0, d1, #64
    (0x7f40_2420, [0x8000_0000_0000_0000, 0], [0, 0], [1, 0], 0),
    // srshr v0.4h, v1.4h, #1
    (0x0f1f_2420, [0x8001_7fff_ffff_0001, 0], [0, 0], [0xc001_4000_0000_0001, 0], 0),
    // ssra v0.4h, v1.4h, #15
    (0x0f11_1420, [0x8000_0001_7fff, 0], [0, 0], [0xffff_fffe_ffff_ffff, 0], 0),
    // srsra v0.2s, v1.2s, #32
    (0x0f20_3420, [0x8000_0000_7fff_ffff, 0], [0, 0], [0xffff_ffff_ffff_ffff, 0], 0),
    // ursra v0.2s, v1.2s, #32
    (0x2f20_3420, [0x8000_0000_7fff_ffff, 0], [0, 0], [0xffff_ffff, 0], 0),
    // shl v0.8b, v1.8b, #7
    (0x0f0f_5420, [0x2_03ff, 0], [0, 0], [0x8080, 0], 0),
    // sli v0.8b, v1.8b, #4
    (0x2f0c_5420, [0xa50f, 0], [0, 0], [0xf0f_0f0f_0f0f_5fff, 0], 0),
    // sri v0.8b, v1.8b, #4
    (0x2f0c_4420, [0xa50f, 0], [0, 0], [0xf0f0_f0f0_f0f0_faf0, 0], 0),
    // sri d0, d1, #64
    (0x7f40_4420, [0, 0], [0, 0], [0xffff_ffff_ffff_ffff, 0], 0),
    // sqshl b0, b1, #1
    (0x5f09_7420, [0xc0, 0], [0, 0], [0x80, 0], 0),
    (0x5f09_7420, [0xbf, 0], [0, 0], [0x80, 0], QC),
    // uqshl v0.4h, v1.4h, #15
    (0x2f1f_7420, [1, 0], [0, 0], [0x8000, 0], 0),
    (0x2f1f_7420, [2, 0], [0, 0], [0xffff, 0], QC),
    // sqshlu b0, b1, #0
    (0x7f08_6420, [0xff, 0], [0, 0], [0, 0], QC),
    // sqshlu b0, b1, #1
    (0x7f09_6420, [0x7f, 0], [0, 0], [0xfe, 0], 0),
    // shrn2 v0.16b, v1.8h, #4
    (0x4f0c_8420, [0x1234_fff0_7fff_0010, 0], [0, 0], [0xffff_ffff_ffff_ffff, 0x23ff_ff01], 0),
    // rshrn v0.2s, v1.2d, #32
    (0x0f20_8c20, [0xffff_ffff_8000_0000, 0x1_7fff_ffff], [0, 0], [0x1_0000_0000, 0], 0),
    // sqshrn b0, h1, #8
    (0x5f08_9420, [0x7fff, 0], [0, 0], [0x7f, 0], 0),
    // sqrshrn b0, h1, #8
    (0x5f08_9c20, [0x7fff, 0], [0, 0], [0x7f, 0], QC),
    // uqshrn s0, d1, #32
    (0x7f20_9420, [0xffff_ffff_ffff_ffff, 0], [0, 0], [0xffff_ffff, 0], 0),
    // uqrshrn s0, d1, #32
    (0x7f20_9c20, [0xffff_ffff_ffff_ffff, 0], [0, 0], [0xffff_ffff, 0], QC),
    // sqshrun b0, h1, #1
    (0x7f0f_8420, [0xffff, 0], [0, 0], [0, 0], QC),
    // sqrshrun b0, h1, #1
    (0x7f0f_8c20, [0xffff, 0], [0, 0], [0, 0], 0),
    // sqshrun2 v0.8h, v1.4s, #16
    (0x6f10_8420, [0xffff_ffff_7fff_ffff, 0x8000_0000], [0, 0], [0xffff_ffff_ffff_ffff, 0x7fff], QC),
    // sshll v0.8h, v1.8b, #1
    (0x0f09_a420, [0x8001_0203_0405_06ff, 5], [0, 0], [0x8_000a_000c_fffe, 0xff00_0002_0004_0006], 0),
    // ushll2 v0.2d, v1.4s, #31
    (0x6f3f_a420, [9, 0xffff_ffff_0000_0001], [0, 0], [0x8000_0000, 0x7fff_ffff_8000_0000], 0),
    // mul v0.4h, v1.4h, v2.h[5]
    (0x0f52_8820, [0x100_0003_0002_0001, 0], [0, 0x103_0000], [0x300_0309_0206_0103, 0], 0),
    // mla v0.2s, v1.2s, v2.s[3]
    (0x2fa2_0820, [0x3_0000_0002, 0], [0, 0x5_0000_0000], [0xe_0000_0009, 0], 0),
    // mls v0.2s, v1.2s, v2.s[3]
    (0x2fa2_4820, [0x3_0000_0002, 0], [0, 0x5_0000_0000], [0xffff_fff0_ffff_fff5, 0], 0),
    // smull v0.4s, v1.4h, v2.h[7]
    (0x0f72_a820, [0x8000_0001_ffff_0002, 0], [0, 0x8000_0000_0000_0000], [0x8000_ffff_0000, 0x4000_0000_ffff_8000], 0),
    // umlal2 v0.2d, v1.4s, v2.s[1]
    (0x6fa2_2020, [7, 0xffff_ffff_0000_0002], [0xffff_ffff_0000_0000, 0], [0x1_ffff_fffd, 0xffff_fffe_0000_0000], 0),
    // smlsl2 v0.2d, v1.4s, v2.s[1]
    (0x4fa2_6020, [7, 0xffff_ffff_0000_0002], [0xffff_ffff_0000_0000, 0], [1, 0xffff_ffff_ffff_fffe], 0),
    // sqdmull d0, s1, v2.s[2]
    (0x5f82_b820, [0x8000_0000, 0], [0, 0x8000_0000], [0x7fff_ffff_ffff_ffff, 0], QC),
    // sqdmlal v0.4s, v1.4h, v2.h[3]
    (0x0f72_3020, [0x8000_0001, 0], [0x8000_0000_0000_0000, 0], [0x7fff_fffe_fffe_ffff, 0xffff_ffff_ffff_ffff], QC),
    // sqdmlsl s0, h1, v2.h[3]
    (0x5f72_7020, [3, 0], [0x5_0000_0000_0000, 0], [0xffff_ffe1, 0], 0),
    // sqdmulh h0, h1, v2.h[7]
    (0x5f72_c820, [0x8000, 0], [0, 0x8000_0000_0000_0000], [0x7fff, 0], QC),
    // sqrdmulh v0.4h, v1.4h, v2.h[0]
    (0x0f42_d020, [0x4000_c000, 0], [1, 0], [0x1_0000, 0], 0),
    // movi v0.2s, #0x1 and bic v0.4h, #0x1, whose words are those of shifts without a size
    (0x0f00_0420, [0, 0], [0, 0], [0x1_0000_0001, 0], 0),
    (0x2f00_9420, [0, 0], [0, 0], [0xfffe_fffe_fffe_fffe, 0], 0),
];

fn with_vectors(program: &[u32], vectors: &[(u8, Halves)]) -> Machine {
    let operands: Vec<_> = vectors
        .iter()
        .flat_map(|&(register, values)| halves(register).into_iter().zip(values))
        .collect();
    computer(program, &operands, 0)
}

#[test]
fn an_instruction_on_lanes_has_the_result_of_arm() {
    for &(raw, v1, v2, [low, high], fpsr) in ON_LANES {
        let before = with_vectors(&[raw], &[(1, v1), (2, v2)]);
        assert_changed(raw, &before, &[(V0, low), (V0 + 1, high)], fpsr);
    }
}

/// An instruction, V1 and V2, FPCR, what V0 has afterwards, and FPSR, which was 0.
type OnNumbers = (u32, Halves, Halves, u64, Halves, u64);
/// Before, V0 has ones in all bits. The values follow from Arm's pseudocode, such as `Reduce`,
/// `FPProcessNaNs`, `FPMaxNum`, `FPRecipEstimate`, `FPRecipStepFused`, `FPConvertNaN` and
/// `FPToFixed`.
#[rustfmt::skip]
const ON_NUMBERS: &[OnNumbers] = &[
    // fadd v0.2s, v1.2s, v2.2s
    (0x0e22_d420, [0x4000_0000_3f80_0000, 0x9_0000_0009], [0xc000_0000_4000_0000, 0x9_0000_0009], 0, [0x4040_0000, 0], 0),
    // fsub v0.4s, v1.4s, v2.4s
    (0x4ea2_d420, [0x4040_0000_3f80_0000, 0x7f7f_ffff], [0x3f80_0000_3f80_0000, 0x1_ff7f_ffff], 0, [0x4000_0000_0000_0000, 0x8000_0001_7f80_0000], OFC | IXC),
    (0x4ea2_d420, [0x4040_0000_3f80_0000, 0x7f7f_ffff], [0x3f80_0000_3f80_0000, 0x1_ff7f_ffff], FZ | TO_SMALLER, [0x4000_0000_8000_0000, 0x8000_0000_7f7f_ffff], OFC | IXC | IDC),
    // fmul v0.2d, v1.2d, v2.2d
    (0x6e62_dc20, [0x4008_0000_0000_0000, 1], [0x3fe0_0000_0000_0000, 0x3fe0_0000_0000_0000], 0, [0x3ff8_0000_0000_0000, 0], UFC | IXC),
    // fdiv v0.4s, v1.4s, v2.4s
    (0x6e22_fc20, [0x3f80_0000, 0x40c0_0000_3f80_0000], [0, 0x4000_0000_4040_0000], 0, [0x7fc0_0000_7f80_0000, 0x4040_0000_3eaa_aaab], IOC | DZC | IXC),
    // fabd v0.4s, v1.4s, v2.4s
    (0x6ea2_d420, [0x3f80_0000_ffc0_0002, 0x40a0_0000], [0x4040_0000_3f80_0000, 0x8000_0000_4000_0000], 0, [0x4000_0000_7fc0_0002, 0x4040_0000], 0),
    // fmla v0.4s, v1.4s, v2.4s
    (0x4e22_cc20, [0x7f80_0000_4000_0000, 0x7fc0_0001_3f80_0000], [0x4040_0000, 0x3f80_0000_3f80_0000], 0, [0x7fc0_0000_ffff_ffff, 0xffff_ffff_ffff_ffff], IOC),
    // fmulx s0, s1, v2.s[0]
    (0x7f82_9020, [0x7f80_0000, 0], [0x8000_0000, 0], 0, [0xc000_0000, 0], 0),
    // fmulx v0.2d, v1.2d, v2.d[0]
    (0x6fc2_9020, [0x4008_0000_0000_0000, 0x7ff0_0000_0000_0000], [0, 0], 0, [0, 0x4000_0000_0000_0000], 0),
    // frecps s0, s1, s2
    (0x5e22_fc20, [0x4040_0000, 0], [0x3f00_0000, 0], 0, [0x3f00_0000, 0], 0),
    (0x5e22_fc20, [0x7fc0_0001, 0], [0x3f80_0000, 0], 0, [0xffc0_0001, 0], 0),
    // frsqrts v0.4s, v1.4s, v2.4s
    (0x4ea2_fc20, [0x7f80_0000_3f80_0000, 0x4080_0000_3f80_0000], [0x3f80_0000, 0x3f80_0000_4040_0000], 0, [0x3fc0_0000_3f80_0000, 0xbf00_0000_0000_0000], 0),
    // fmaxnm v0.4s, v1.4s, v2.4s
    (0x4e22_c420, [0x7fc0_0001_7fc0_0001, 0x8000_0000_7f80_0003], [0xffc0_0002_3f80_0000, 0x3f80_0000], 0, [0x7fc0_0001_3f80_0000, 0x7fc0_0003], IOC),
    // fmin v0.4s, v1.4s, v2.4s
    (0x4ea2_f420, [0xbf80_0000_7fc0_0001, 0x7f80_0000_0000_0000], [0x3f80_0000_3f80_0000, 0x4000_0000_8000_0000], 0, [0xbf80_0000_7fc0_0001, 0x4000_0000_8000_0000], 0),
    // faddp v0.4s, v1.4s, v2.4s
    (0x6e22_d420, [0x4000_0000_3f80_0000, 0x4080_0000_4040_0000], [0x40c0_0000_40a0_0000, 0x4100_0000_40e0_0000], 0, [0x40e0_0000_4040_0000, 0x4170_0000_4130_0000], 0),
    // fmaxp v0.2s, v1.2s, v2.2s
    (0x2e22_f420, [0x4000_0000_3f80_0000, 0x9_0000_0009], [0x40c0_0000_7f80_0003, 0x9_0000_0009], 0, [0x7fc0_0003_4000_0000, 0], IOC),
    // fminnmp v0.4s, v1.4s, v2.4s
    (0x6ea2_c420, [0x7fc0_0001_3f80_0000, 0xffc0_0002_7fc0_0001], [0x4080_0000_40a0_0000, 0x8000_0000_0000_0000], 0, [0x7fc0_0001_3f80_0000, 0x8000_0000_4080_0000], 0),
    // faddp s0, v1.2s
    (0x7e30_d820, [0x4000_0000_3f80_0000, 0x1_0000_0001], [0, 0], 0, [0x4040_0000, 0], 0),
    // fminnmp s0, v1.2s
    (0x7eb0_c820, [0x4040_0000_7fc0_0001, 0], [0, 0], 0, [0x4040_0000, 0], 0),
    // fmaxv s0, v1.4s
    (0x6e30_f820, [0x3f80_0000_7fc0_0001, 0x3f80_0000_7f80_0003], [0, 0], 0, [0x7fc0_0001, 0], IOC),
    // fmaxnmv s0, v1.4s
    (0x6e30_c820, [0xc000_0000_7fc0_0001, 0xbf80_0000_ffc0_0002], [0, 0], 0, [0xbf80_0000, 0], 0),
    // fminv s0, v1.4s
    (0x6eb0_f820, [0xc040_0000_3f80_0000, 0x4000_0000_ff80_0000], [0, 0], 0, [0xff80_0000, 0], 0),
    // fcmeq v0.4s, v1.4s, v2.4s
    (0x4e22_e420, [0x7fc0_0001_3f80_0000, 0x7f80_0003_0000_0000], [0x7fc0_0001_3f80_0000, 0x3f80_0000_8000_0000], 0, [0xffff_ffff, 0xffff_ffff], IOC),
    // fcmge v0.4s, v1.4s, v2.4s
    (0x6e22_e420, [0x7fc0_0001_3f80_0000, 0x3f80_0000_4000_0000], [0x3f80_0000_3f80_0000, 0x4000_0000_3f80_0000], 0, [0xffff_ffff, 0xffff_ffff], IOC),
    // fcmgt s0, s1, s2
    (0x7ea2_e420, [0x4000_0000, 0], [0x3f80_0000, 0], 0, [0xffff_ffff, 0], 0),
    // facge v0.4s, v1.4s, v2.4s
    (0x6e22_ec20, [0x3f80_0000_c000_0000, 0x1_0000_0000], [0xc000_0000_3f80_0000, 0x8000_0001_0000_0000], FZ, [0xffff_ffff, 0xffff_ffff_ffff_ffff], IDC),
    // facgt d0, d1, d2
    (0x7ee2_ec20, [0xc000_0000_0000_0000, 0], [0x3ff0_0000_0000_0000, 0], 0, [0xffff_ffff_ffff_ffff, 0], 0),
    // fcmeq v0.4s, v1.4s, #0.0
    (0x4ea0_d820, [0x8000_0000_0000_0000, 0x7fc0_0001_0000_0001], [0, 0], 0, [0xffff_ffff_ffff_ffff, 0], 0),
    (0x4ea0_d820, [0x8000_0000_0000_0000, 0x7fc0_0001_0000_0001], [0, 0], FZ, [0xffff_ffff_ffff_ffff, 0xffff_ffff], IDC),
    // fcmle v0.4s, v1.4s, #0.0
    (0x6ea0_d820, [0x8000_0000_bf80_0000, 0x7fc0_0001_3f80_0000], [0, 0], 0, [0xffff_ffff_ffff_ffff, 0], IOC),
    // fcmlt d0, d1, #0.0
    (0x5ee0_e820, [0xbff0_0000_0000_0000, 0], [0, 0], 0, [0xffff_ffff_ffff_ffff, 0], 0),
    // fcvtl v0.4s, v1.4h
    (0x0e21_7820, [0x7c00_7e01_0001_3c00, 5], [0, 0], FZ, [0x3380_0000_3f80_0000, 0x7f80_0000_7fc0_2000], 0),
    (0x0e21_7820, [0x7c00_7d01_0001_3c00, 5], [0, 0], AHP, [0x3380_0000_3f80_0000, 0x4780_0000_47a0_2000], 0),
    // fcvtl2 v0.2d, v1.4s
    (0x4e61_7820, [0x9_0000_0009, 0x1_3fc0_0000], [0, 0], 0, [0x3ff8_0000_0000_0000, 0x36a0_0000_0000_0000], 0),
    // fcvtn v0.4h, v1.4s
    (0x0e21_6820, [0x4780_0000_3f80_0000, 0x3300_0000_7f80_0003], [0, 0], 0, [0x7e00_7c00_3c00, 0], IOC | OFC | UFC | IXC),
    // fcvtn2 v0.8h, v1.4s
    (0x4e21_6820, [0x4780_0000_3f80_0000, 0x7f80_0000_7fc0_0001], [0, 0], AHP, [0xffff_ffff_ffff_ffff, 0x7fff_0000_7c00_3c00], IOC),
    // fcvtxn v0.2s, v1.2d
    (0x2e61_6820, [0x3ff0_0000_0000_0001, 0x7e37_e43c_8800_759c], [0, 0], 0, [0x7f7f_ffff_3f80_0001, 0], OFC | IXC),
    // fcvtxn2 v0.4s, v1.2d
    (0x6e61_6820, [0x3ff0_0000_0000_0000, 0x3ff0_0000_1000_0000], [0, 0], 0, [0xffff_ffff_ffff_ffff, 0x3f80_0001_3f80_0000], IXC),
    // fcvtxn s0, d1
    (0x7e61_6820, [1, 0], [0, 0], 0, [1, 0], UFC | IXC),
    // fcvtns v0.2s, v1.2s
    (0x0e21_a820, [0xcf32_d05e_4020_0000, 0], [0, 0], 0, [0x8000_0000_0000_0002, 0], IOC | IXC),
    // fcvtas v0.2s, v1.2s
    (0x0e21_c820, [0xc020_0000_4020_0000, 0], [0, 0], 0, [0xffff_fffd_0000_0003, 0], IXC),
    // fcvtpu v0.4s, v1.4s
    (0x6ea1_a820, [0xbf00_0000_3dcc_cccd, 0x7fc0_0001_4f95_02f9], [0, 0], 0, [1, 0xffff_ffff], IOC | IXC),
    // fcvtms v0.2d, v1.2d
    (0x4e61_b820, [0xbff8_0000_0000_0000, 0x43e1_58e4_6091_3d00], [0, 0], 0, [0xffff_ffff_ffff_fffe, 0x7fff_ffff_ffff_ffff], IOC | IXC),
    // fcvtzu d0, d1
    (0x7ee1_b820, [0xbff8_0000_0000_0000, 0], [0, 0], 0, [0, 0], IOC),
    // fcvtzs v0.2s, v1.2s, #1
    (0x0f3f_fc20, [0xbe80_0000_3fe0_0000, 0], [0, 0], 0, [3, 0], IXC),
    // fcvtzs d0, d1, #64
    (0x5f40_fc20, [0x3fd0_0000_0000_0000, 0], [0, 0], 0, [0x4000_0000_0000_0000, 0], 0),
    // scvtf v0.4s, v1.4s
    (0x4e21_d820, [0xffff_ffff_0000_0001, 0x8000_0000_0100_0001], [0, 0], TO_LARGER, [0xbf80_0000_3f80_0000, 0xcf00_0000_4b80_0001], IXC),
    // ucvtf d0, d1
    (0x7e61_d820, [0xffff_ffff_ffff_ffff, 0], [0, 0], TO_ZERO, [0x43ef_ffff_ffff_ffff, 0], IXC),
    // ucvtf v0.2s, v1.2s, #32
    (0x2f20_e420, [0x1_8000_0000, 0], [0, 0], 0, [0x2f80_0000_3f00_0000, 0], 0),
    // scvtf d0, d1, #64
    (0x5f40_e420, [0x8000_0000_0000_0000, 0], [0, 0], 0, [0xbfe0_0000_0000_0000, 0], 0),
    // fabs v0.4s, v1.4s
    (0x4ea0_f820, [0xbf80_0000_7f80_0003, 0x8000_0001_ffc0_0001], [0, 0], DN | FZ, [0x3f80_0000_7f80_0003, 0x1_7fc0_0001], 0),
    // fneg v0.4s, v1.4s
    (0x6ea0_f820, [0xbf80_0000_7f80_0003, 0x1_0000_0000], [0, 0], DN | FZ, [0x3f80_0000_ff80_0003, 0x8000_0001_8000_0000], 0),
    // fsqrt v0.4s, v1.4s
    (0x6ea1_f820, [0x4000_0000_4080_0000, 0x8000_0000_bf80_0000], [0, 0], 0, [0x3fb5_04f3_4000_0000, 0x8000_0000_7fc0_0000], IOC | IXC),
    // frintx v0.4s, v1.4s
    (0x6e21_9820, [0xbecc_cccd_4020_0000, 0x5015_02f9_4040_0000], [0, 0], 0, [0x8000_0000_4000_0000, 0x5015_02f9_4040_0000], IXC),
    // frinti v0.4s, v1.4s
    (0x6ea1_9820, [0xbecc_cccd_4020_0000, 0x7f80_0003_4040_0000], [0, 0], TO_LARGER, [0x8000_0000_4040_0000, 0x7fc0_0003_4040_0000], IOC),
    // frinta v0.4s, v1.4s
    (0x6e21_8820, [0xbf00_0000_4020_0000, 0x7f80_0000_3ecc_cccd], [0, 0], 0, [0xbf80_0000_4040_0000, 0x7f80_0000_0000_0000], 0),
    // frecpe v0.4s, v1.4s
    (0x4ea1_d820, [0x4040_0000_3f80_0000, 0x1_0000_0000], [0, 0], 0, [0x3eaa_8000_3f7f_8000, 0x7f80_0000_7f80_0000], DZC | OFC | IXC),
    (0x4ea1_d820, [0xff80_0000_7f00_0000, 0x1_0020_0000], [0, 0], TO_ZERO, [0x8000_0000_003f_e000, 0x7f7f_ffff_7f7f_8000], OFC | IXC),
    // frecpe s0, s1
    (0x5ea1_d820, [0x7f00_0000, 0], [0, 0], FZ, [0, 0], UFC),
    // frsqrte v0.4s, v1.4s
    (0x6ea1_d820, [0x4000_0000_3f80_0000, 0xbf80_0000_8000_0000], [0, 0], 0, [0x3f34_8000_3f7f_8000, 0x7fc0_0000_ff80_0000], IOC | DZC),
    // frecpx s0, s1
    (0x5ea1_f820, [0xbf80_0000, 0], [0, 0], 0, [0xc000_0000, 0], 0),
    (0x5ea1_f820, [1, 0], [0, 0], FZ, [0x7f00_0000, 0], IDC),
    // fmov v0.2s, #-1.0
    (0x0f07_f600, [0, 0], [0, 0], 0, [0xbf80_0000_bf80_0000, 0], 0),
    // fmov v0.2d, #1.0
    (0x6f03_f600, [0, 0], [0, 0], 0, [0x3ff0_0000_0000_0000, 0x3ff0_0000_0000_0000], 0),
    // movi v0.8b, #0x1 and movi d0, #0xff, whose words are those of conversions without a size
    (0x0f00_e420, [0, 0], [0, 0], 0, [0x0101_0101_0101_0101, 0], 0),
    (0x2f00_e420, [0, 0], [0, 0], 0, [0xff, 0], 0),
];
/// The same where V0 has 1.0 in each lane.
#[rustfmt::skip]
const ON_ONES: &[OnNumbers] = &[
    // fmls v0.4s, v1.4s, v2.4s
    (0x4ea2_cc20, [0x7fc0_0001_4000_0000, 0x3f80_0000], [0x3f80_0000_4040_0000, 0x3f80_0000], 0, [0xffc0_0001_c0a0_0000, 0x3f80_0000_0000_0000], 0),
    // fmla v0.2s, v1.2s, v2.s[1]
    (0x0fa2_1020, [0x4040_0000_4000_0000, 0], [0x40a0_0000_0000_0000, 0], 0, [0x4180_0000_4130_0000, 0], 0),
    // fmls v0.2d, v1.2d, v2.d[1]
    (0x4fc2_5820, [0x4000_0000_0000_0000, 0x4008_0000_0000_0000], [9, 0x4010_0000_0000_0000], 0, [0xc01c_0000_0000_0000, 0xc026_0000_0000_0000], 0),
    // fmla s0, s1, v2.s[3]
    (0x5fa2_1820, [0x4040_0000, 0], [0, 0x4000_0000_0000_0000], 0, [0x40e0_0000, 0], 0),
];

#[test]
fn an_instruction_on_numbers_in_lanes_has_the_result_and_the_flags_of_arm() {
    for (rows, adds_to_one) in [(ON_NUMBERS, false), (ON_ONES, true)] {
        for &(raw, v1, v2, fpcr, [low, high], fpsr) in rows {
            // Bit 22 is the size of a number.
            let v0 = match (adds_to_one, raw >> 22 & 1) {
                (false, _) => u64::MAX,
                (true, 0) => 0x3f80_0000_3f80_0000,
                (true, _) => d(1.0),
            };
            let mut before = with_vectors(&[raw], &[(0, [v0; 2]), (1, v1), (2, v2)]);
            before.set("fpcr", fpcr);
            assert_changed(raw, &before, &[(V0, low), (V0 + 1, high)], fpsr);
        }
    }
}

#[test]
fn a_destination_of_numbers_can_be_an_operand() {
    const FIRST: Halves = [0x4000_0000_3f80_0000, 0x4080_0000_4040_0000];
    const SECOND: Halves = [0x40c0_0000_40a0_0000, 0x4100_0000_40e0_0000];
    for (raw, [low, high]) in [
        // fmla v1.4s, v1.4s, v1.s[0]
        (0x4f81_1021, [0x4080_0000_4000_0000, 0x4100_0000_40c0_0000]),
        // fmla v1.4s, v1.4s, v2.4s
        (0x4e22_cc21, [0x4160_0000_40c0_0000, 0x4210_0000_41c0_0000]),
        // faddp v1.4s, v1.4s, v2.4s
        (0x6e22_d421, [0x40e0_0000_4040_0000, 0x4170_0000_4130_0000]),
        // fcvtl v1.2d, v1.2s
        (0x0e61_7821, [0x3ff0_0000_0000_0000, 0x4000_0000_0000_0000]),
        // fcvtn2 v1.8h, v1.4s
        (0x4e21_6821, [0x4000_0000_3f80_0000, 0x4400_4200_4000_3c00]),
    ] {
        let before = with_vectors(&[raw], &[(1, FIRST), (2, SECOND)]);
        assert_changed(raw, &before, &[(V1, low), (V1_HI, high)], 0);
    }
}

#[test]
fn flags_that_are_set_stay_where_lanes_raise_none() {
    const FADD: u32 = 0x4e22_d420; // fadd v0.4s, v1.4s, v2.4s
    const ONES: u64 = 0x3f80_0000_3f80_0000;
    const TWOS: u64 = 0x4000_0000_4000_0000;
    const ALL: u64 = QC | IDC | IXC | UFC | OFC | DZC | IOC;
    let mut before = with_vectors(&[FADD], &[(1, [ONES; 2]), (2, [ONES; 2])]);
    before.set("fpsr", ALL);
    assert_changed(FADD, &before, &[(V0, TWOS), (V0 + 1, TWOS)], ALL);
}

#[test]
fn a_destination_on_lanes_can_be_an_operand() {
    const BYTES: Halves = [0x1716_1514_1312_1110, 0x1f1e_1d1c_1b1a_1918];
    const INDEXES: Halves = [0x0706_0504_0302_0100, 0x0300_0201_0f0e_1000];
    for (raw, register, [low, high]) in [
        // zip1 v1.4s, v1.4s, v2.4s
        (
            0x4e82_3821,
            V1,
            [0x0302_0100_1312_1110, 0x0706_0504_1716_1514],
        ),
        // uzp1 v2.16b, v1.16b, v2.16b
        (
            0x4e02_1822,
            V2,
            [0x1e1c_1a18_1614_1210, 0x0001_0e00_0604_0200],
        ),
        // tbl v1.16b, {v1.16b}, v2.16b
        (
            0x4e02_0021,
            V1,
            [0x1716_1514_1312_1110, 0x1310_1211_1f1e_0010],
        ),
        // dup v1.16b, v1.b[3]
        (0x4e07_0421, V1, [0x1313_1313_1313_1313; 2]),
    ] {
        let before = with_vectors(&[raw], &[(1, BYTES), (2, INDEXES)]);
        assert_changed(raw, &before, &[(register, low), (register + 1, high)], 0);
    }

    const NUMBERS: Halves = [0x0706_0504_0302_0100, 0x0300_0201_0504_0706];
    for (raw, register, [low, high]) in [
        // smull v1.4s, v1.4h, v2.4h
        (
            0x0e62_c021,
            V1,
            [0x0039_5c24_0011_1000, 0x00a2_2484_0069_b850],
        ),
        // smull2 v2.4s, v1.8h, v2.8h
        (
            0x4e62_c022,
            V2,
            [0x0087_ee68_00b0_3e90, 0x005d_5a00_003a_551c],
        ),
        // uaddw v1.8h, v1.8h, v2.8b
        (
            0x2e22_1021,
            V1,
            [0x1719_1516_1313_1110, 0x1f25_1d22_1b1f_191c],
        ),
        // ushll v1.8h, v1.8b, #1
        (
            0x2f09_a421,
            V1,
            [0x0026_0024_0022_0020, 0x002e_002c_002a_0028],
        ),
        // mul v1.4s, v1.4s, v1.s[0]
        (
            0x4f81_8021,
            V1,
            [0xe02f_a540_c763_2100, 0x11c8_adc0_f8fc_2980],
        ),
        // umlal2 v1.4s, v1.8h, v1.h[0]
        (
            0x6f41_2021,
            V1,
            [0x18e4_80b4_14be_3a90, 0x2131_0cfc_1d0a_c6d8],
        ),
        // addhn2 v1.16b, v1.8h, v2.8h
        (
            0x4e22_4021,
            V1,
            [0x1716_1514_1312_1110, 0x221f_2020_1e1a_1612],
        ),
        // shrn2 v1.16b, v1.8h, #8
        (
            0x4f08_8421,
            V1,
            [0x1716_1514_1312_1110, 0x1f1d_1b19_1715_1311],
        ),
    ] {
        let before = with_vectors(&[raw], &[(1, BYTES), (2, NUMBERS)]);
        assert_changed(raw, &before, &[(register, low), (register + 1, high)], 0);
    }
}

#[test]
fn a_sum_of_products_saturates_beside_its_product() {
    for (raw, v0, v1, v2) in [
        // sqdmlsl s0, h1, h2
        (0x5e62_b020, 0x8000_0000, 1, 1),
        // sqdmlal d0, s1, v2.s[1]
        (0x5fa2_3020, 0x7fff_ffff_ffff_ffff, 1, 0x1_0000_0000),
    ] {
        let before = with_vectors(&[raw], &[(0, [v0, 0]), (1, [v1, 0]), (2, [v2, 0])]);
        assert_changed(raw, &before, &[], QC);
    }
}

#[test]
fn an_element_is_in_one_of_32_registers_or_of_16() {
    for (raw, v1, elements, result) in [
        // mul v0.2s, v1.2s, v18.s[3]
        (
            0x0fb2_8820,
            0x2_0000_0003,
            [(18, 0x7_0000_0000), (2, 0x9_0000_0000)],
            0xe_0000_0015,
        ),
        // mul v0.4h, v1.4h, v15.h[7]
        (
            0x0f7f_8820,
            0x2_0003,
            [(15, 0x0007_0000_0000_0000), (31, 0x0009_0000_0000_0000)],
            0xe_0015,
        ),
        // fmul v0.2s, v1.2s, v18.s[3]: 2.0 and 3.0 by 7.0, and not by 9.0
        (
            0x0fb2_9820,
            0x4040_0000_4000_0000,
            [(18, 0x40e0_0000_0000_0000), (2, 0x4110_0000_0000_0000)],
            0x41a8_0000_4160_0000,
        ),
    ] {
        let [a, b] = elements.map(|(register, high)| (register, [0, high]));
        let before = with_vectors(&[raw], &[(1, [v1, 0]), a, b]);
        assert_changed(raw, &before, &[(V0, result), (V0 + 1, 0)], 0);
    }
}

#[test]
fn a_table_goes_on_at_v0_behind_v31() {
    const TBL: u32 = 0x0e02_23e0; // tbl v0.8b, {v31.16b-v0.16b}, v2.8b
    let vectors = [(31, [0xaa, 0]), (0, [0xbb, 0]), (2, [0x1f_1000, 0])];
    let before = with_vectors(&[TBL], &vectors);
    assert_changed(TBL, &before, &[(V0, 0xaaaa_aaaa_aa00_bbaa), (V0 + 1, 0)], 0);
}

#[test]
fn a_lane_moves_to_and_from_a_general_register() {
    const ONES: u64 = u64::MAX;
    for (raw, operand, changed) in [
        // mov v0.b[9], w1
        (
            0x4e13_1c20,
            (X1, 0x1234),
            &[(V0 + 1, 0xffff_ffff_ffff_34ff)][..],
        ),
        // dup v0.8h, w1
        (
            0x4e02_0c20,
            (X1, 0xabcd_1234),
            &[(V0, 0x1234_1234_1234_1234), (V0 + 1, 0x1234_1234_1234_1234)],
        ),
        // smov w0, v1.b[9]
        (0x0e13_2c20, (V1_HI, 0x8000), &[(X0, 0xffff_ff80)]),
        // smov x0, v1.h[4]
        (0x4e12_2c20, (V1_HI, 0x8000), &[(X0, 0xffff_ffff_ffff_8000)]),
        // umov w0, v1.h[4]
        (0x0e12_3c20, (V1_HI, 0x8001), &[(X0, 0x8001)]),
        // mov x0, v1.d[1]
        (
            0x4e18_3c20,
            (V1_HI, 0x1122_3344_5566_7788),
            &[(X0, 0x1122_3344_5566_7788)],
        ),
        // mov v0.h[1], v1.h[6], also with a bit of `imm4` that has no meaning
        (
            0x6e06_6420,
            (V1_HI, 0xaaaa_5678_bbbb_cccc),
            &[(V0, 0xffff_ffff_5678_ffff)],
        ),
        (
            0x6e06_6c20,
            (V1_HI, 0xaaaa_5678_bbbb_cccc),
            &[(V0, 0xffff_ffff_5678_ffff)],
        ),
        // mov v0.d[1], xzr
        (0x4e18_1fe0, (X1, ONES), &[(V0 + 1, 0)]),
    ] {
        let before = computer(&[raw], &[operand], 0);
        assert_changed(raw, &before, changed, 0);
    }
    // smov w31, v1.b[0], which is the zero register.
    let before = computer(&[0x0e01_2c3f], &[(V1, 0x80)], 0);
    assert_changed(0x0e01_2c3f, &before, &[], 0);
}

#[test]
fn saturation_stays_and_changes_no_other_flag() {
    const SQADD: u32 = 0x5e22_0c20; // sqadd b0, b1, b2
    for (status, a, result, expected) in [
        (QC | IXC | IDC, 0x7f, 0x7f, QC | IXC | IDC),
        (QC | UFC, 1, 2, QC | UFC),
        (IOC | OFC, 0x7f, 0x7f, QC | IOC | OFC),
        (IOC | OFC, 1, 2, IOC | OFC),
    ] {
        let mut before = with_vectors(&[SQADD], &[(1, [a, 0]), (2, [1, 0])]);
        before.set("fpsr", status);
        assert_changed(SQADD, &before, &[(V0, result), (V0 + 1, 0)], expected);
    }
    const UQRSHRN: u32 = 0x7f20_9c20; // uqrshrn s0, d1, #32
    for (status, a, result, expected) in [
        (QC | IXC | IDC, u64::MAX, 0xffff_ffff, QC | IXC | IDC),
        (QC | UFC, 1 << 32, 1, QC | UFC),
        (IOC | OFC, u64::MAX, 0xffff_ffff, QC | IOC | OFC),
        (IOC | OFC, 1 << 32, 1, IOC | OFC),
    ] {
        let mut before = with_vectors(&[UQRSHRN], &[(1, [a, 0])]);
        before.set("fpsr", status);
        assert_changed(UQRSHRN, &before, &[(V0, result), (V0 + 1, 0)], expected);
    }
}

#[test]
fn a_comparison_sets_the_flags_and_no_register() {
    const FCMP: u32 = 0x1e22_2020; // fcmp s1, s2
    const FCMPE: u32 = 0x1e22_2030; // fcmpe s1, s2
    const WITH_ZERO: u32 = 0x1e20_2028; // fcmp s1, #0.0
    const IF_EQUAL: u32 = 0x1e22_0435; // fccmpe s1, s2, #5, eq
    const QUIET: u64 = single(0x7fc0_0000);
    const SIGNALING: u64 = single(0x7f80_0001);
    const Z: u64 = 0b0100;
    for (raw, a, b, fpcr, old, nzcv, fpsr) in [
        (FCMP, s(1.0), s(2.0), 0, 0, 0b1000, 0),
        (FCMP, s(-0.0), s(0.0), 0, 0, 0b0110, 0),
        (FCMP, s(1.0), s(-2.0), 0, 0, 0b0010, 0),
        (FCMP, QUIET, s(1.0), 0, 0, 0b0011, 0),
        (FCMPE, QUIET, s(1.0), 0, 0, 0b0011, IOC),
        (FCMP, s(1.0), SIGNALING, 0, 0, 0b0011, IOC),
        (WITH_ZERO, single(1), 0, FZ, 0, 0b0110, IDC),
        (WITH_ZERO, single(1), 0, 0, 0, 0b0010, 0),
        // The bits of `Rm` should be 0 there, and make no difference.
        (WITH_ZERO | 5 << 16, single(1), 0, FZ, 0, 0b0110, IDC),
        (IF_EQUAL, SIGNALING, s(1.0), 0, 0, 5, 0),
        (IF_EQUAL, SIGNALING, s(1.0), 0, Z, 0b0011, IOC),
    ] {
        let mut before = computer(&[raw], &[(V1, a), (V2, b)], fpcr);
        before.set("nzcv", old << 28);
        assert_changed(raw, &before, &[], fpsr);
        before.step().unwrap();
        assert_eq!(before.get("nzcv"), nzcv << 28, "{raw:#x} of {a:#x}, {b:#x}");
    }
}

#[test]
fn a_base_may_have_the_number_of_the_vector_register() {
    for (raw, moved) in [
        (0x3cc1_0421_u32, 16), // ldr q1, [x1], #16
        (0x3c81_0c21, 16),     // str q1, [x1, #16]!
        (0xacc1_0821, 32),     // ldp q1, q2, [x1], #32
        (0xac81_0422, 32),     // stp q2, q1, [x1], #32
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set("cpacr_el1", FPEN);
        let base = machine.register(1);
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 4, "{raw:#x}");
        assert_eq!(machine.register(1), base + moved, "{raw:#x}");
    }
}

#[test]
fn an_illegal_return_makes_the_next_instruction_an_exception() {
    // All modes but EL0, and EL1 with either stack pointer. Those with bit 4 are
    // of AArch32, and those from 0b01000 on of EL2 and EL3. EL0 with a stack
    // pointer of its own, and bit 1, do not exist.
    for mode in (0..32).filter(|mode| ![0b0000, 0b0100, 0b0101].contains(mode)) {
        for from in [El1t, El1h] {
            let mut machine = machine(from, &[ERET]);
            let sp = machine.register(31);
            let state = 0b0110 << 28 | 0b0101 << 6;
            machine.set("spsr_el1", state | mode);
            machine.set("elr_el1", CODE + 0x100);
            machine.step().unwrap();
            // The rest is restored. Level and stack pointer stay what they are.
            assert_eq!(machine.pc(), CODE + 0x100);
            assert_eq!(machine.get("nzcv"), 0b0110 << 28);
            assert_eq!(machine.get("daif"), 0b0101 << 6);
            assert_eq!(machine.exception_level(), 1);
            assert_eq!(machine.get("spsel"), from as u64 & 1);
            assert_eq!(machine.register(31), sp);
            // EC 0x0e, with PSTATE.IL saved.
            assert_eq!(syndrome(&mut machine), 0x3a00_0000, "{mode:#b}");
            assert_eq!(machine.get("elr_el1"), CODE + 0x100);
            let saved = state | 1 << 20 | from as u64;
            assert_eq!(machine.get("spsr_el1"), saved);
            assert_eq!(machine.get("il"), 0);
        }
    }
}

#[test]
fn a_return_can_restore_the_illegal_state() {
    let mut machine = machine(El1h, &[ERET, NOP]);
    machine.set("spsr_el1", 1 << 20);
    machine.set("elr_el1", CODE + 4);
    machine.step().unwrap();
    assert_eq!(machine.exception_level(), 0);
    assert_eq!(syndrome(&mut machine), 0x3a00_0000);
    assert_eq!(machine.get("spsr_el1"), 1 << 20);
}

#[test]
fn a_misaligned_stack_pointer_is_no_base_if_that_is_checked() {
    // `CheckSPAlignment`: SCTLR_EL1.SA is for EL1, with either stack
    // pointer, and SA0 for EL0.
    for (mode, checked) in [(El0, SA0), (El1t, SA), (El1h, SA)] {
        for raw in [
            0xf940_03e1u32, // ldr x1, [sp]
            0xf900_07e1,    // str x1, [sp, #8]
            0xa9bf_07e0,    // stp x0, x1, [sp, #-16]!
            0xc85f_7fe1,    // ldxr x1, [sp]
        ] {
            for sctlr in [0, SA, SA0, SA | SA0] {
                let mut machine = machine(mode, &[raw]);
                let sp = machine.register(31) + 8;
                machine.set_register(31, sp);
                machine.set("sctlr_el1", sctlr);
                machine.step().unwrap();
                if sctlr & checked == 0 {
                    assert_eq!(machine.pc(), CODE + 4, "{raw:#x} at {mode:?}");
                    continue;
                }
                // EC 0x26. Nothing has been written.
                assert_eq!(machine.get("esr_el1"), 0x9a00_0000);
                assert_eq!(machine.get("elr_el1"), CODE);
                let own = if mode == El1h { "sp_el1" } else { "sp_el0" };
                assert_eq!(machine.get(own), sp);
            }
        }
    }
    // Arithmetic does not care: add sp, sp, #8.
    let mut machine = machine(El1h, &[0x9100_23ff, 0x9100_23ff]);
    machine.set("sctlr_el1", SA);
    machine.run(2);
    assert_eq!(machine.pc(), CODE + 8);
}

#[test]
fn unpredictable_instructions_are_undefined() {
    for raw in [
        0xa940_0020, // ldp x0, x0, [x1]
        0x6940_0020, // ldpsw x0, x0, [x1]
        0xa840_0020, // ldnp x0, x0, [x1]
        0xc87f_0020, // ldxp x0, x0, [x1]
        // Writeback to a register that is loaded or stored.
        0xf840_8421, // ldr x1, [x1], #8
        0xf840_8c21, // ldr x1, [x1, #8]!
        0xf800_8421, // str x1, [x1], #8
        0xa8c1_0821, // ldp x1, x2, [x1], #16
        0xa9c1_0422, // ldp x2, x1, [x1, #16]!
        0xa881_0821, // stp x1, x2, [x1], #16
        // The status goes to another operand.
        0xc801_7c01, // stxr w1, x1, [x0]
        0xc800_7c01, // stxr w0, x1, [x0]
        0xc822_0801, // stxp w2, x1, x2, [x0]
        // Free places between system registers and operations.
        0xd538_0020, // mrs x0, s3_0_c0_c0_1
        0xd538_10e0, // mrs x0, s3_0_c1_c0_7
        0xd518_0000, // msr midr_el1, x0
        0xd508_7000, // sys #0, c7, c0, #0, x0
    ] {
        assert!(is_undefined(raw), "{raw:#x}");
    }
    // The stack pointer is not the register with the same number.
    for raw in [
        0xf840_87ff, // ldr xzr, [sp], #8
        0xf800_87ff, // str xzr, [sp], #8
        0xa8c1_7fe1, // ldp x1, xzr, [sp], #16
        0xc81f_7fe1, // stxr wzr, x1, [sp]
    ] {
        assert!(!is_undefined(raw), "{raw:#x}");
    }
}

#[test]
fn bits_that_should_be_one_make_no_difference() {
    for (raw, odd) in [
        (0xc8df_fc02, 0xc8c0_8002), // ldar x2, [x0]
        (0xc85f_7c02, 0xc840_0002), // ldxr x2, [x0]
        (0x9bc1_7c02, 0x9bc1_0002), // umulh x2, x0, x1
    ] {
        let run = |raw| {
            let mut machine = machine(El1h, &[raw]);
            assert!(machine.write(DATA, &[7; 8]));
            machine.step().unwrap();
            (machine.pc(), machine.register(2))
        };
        assert_eq!(run(raw), run(odd), "{raw:#x}");
        assert_eq!(run(raw).0, CODE + 4);
    }
}

#[test]
fn unused_identification_registers_are_zero() {
    // `AArch64.UnallocatedSysRegAccess` has them from CRm 2 on, and AArch32 has
    // those with CRm 1.
    for raw in [0xd538_0100u32, 0xd538_02e0, 0xd538_0760] {
        let mut machine = machine(El1h, &[raw]);
        machine.step().unwrap();
        assert_eq!((machine.pc(), machine.register(0)), (CODE + 4, 0));
    }
}

#[test]
fn an_instruction_with_an_exception_writes_no_register() {
    let end = RAM_BASE + RAM_SIZE;
    for raw in [
        0xa9c0_8c02u32, // ldp x2, x3, [x0, #8]!
        0xa980_8c02,    // stp x2, x3, [x0, #8]!
        0xf841_0c02,    // ldr x2, [x0, #16]!
        0xf801_0402,    // str x2, [x0], #16: the first one below is the end
    ] {
        let mut machine = machine(El1h, &[raw]);
        // The second register of a pair is beyond the memory.
        let base = if raw == 0xf801_0402 { end } else { end - 16 };
        machine.set_register(0, base);
        let before = machine.clone();
        assert_eq!(syndrome(&mut machine) & !0x40, 0x9600_0010, "{raw:#x}");
        assert_eq!(machine.get("far_el1"), end);
        for index in 0..31 {
            assert_eq!(machine.register(index), before.register(index));
        }
        assert_eq!(machine.differing(&before), []);
    }
}

#[test]
fn zeroing_a_block_of_device_memory_is_an_alignment_fault() {
    // Without translation all data is in Device memory. "If the memory region
    // being zeroed is any type of Device memory, this instruction generates an
    // Alignment fault" (DDI 0601, DC ZVA). The address is the one in the register.
    let mut machine = machine(El1h, &[0xd50b_7420]); // dc zva, x0
    machine.set_register(0, DATA + 0x44);
    assert_eq!(syndrome(&mut machine), 0x9600_0061);
    assert_eq!(machine.get("far_el1"), DATA + 0x44);
    let mut machine = self::machine(El0, &[0xd50b_7420]);
    machine.set("sctlr_el1", DZE);
    assert_eq!(syndrome(&mut machine), 0x9200_0061);
}

#[test]
fn the_size_of_an_address_counts_before_the_alignment_of_device_memory() {
    // `AArch64.S1DisabledOutput`. What has to be aligned in any memory, because of
    // SCTLR_EL1.A or the kind of the access, is checked before: `AArch64.MemSingle`
    // and `AArch64.UnalignedAccessFaults`.
    for (raw, sctlr, esr) in [
        (0xf940_0001, 0, 0x9600_0000), // ldr x1, [x0]
        (0xf940_0001, A, 0x9600_0021), // ldr x1, [x0]
        (0xc8df_fc01, 0, 0x9600_0021), // ldar x1, [x0]
        (0xc89f_fc01, 0, 0x9600_0061), // stlr x1, [x0]
        (0xc85f_7c01, 0, 0x9600_0021), // ldxr x1, [x0]
        (0xf821_0001, 0, 0x9600_0021), // ldadd x1, x1, [x0]
    ] {
        let mut machine = machine(El1h, &[raw]);
        machine.set_register(0, 1 << 40 | 1);
        machine.set("sctlr_el1", sctlr);
        assert_eq!(syndrome(&mut machine), esr, "{raw:#x}, {sctlr:#x}");
    }
}

#[test]
fn an_exclusive_store_needs_the_mark_of_its_load() {
    const LDXR: u32 = 0xc85f_7c02; // ldxr x2, [x0]
    const STXR: u32 = 0xc803_7c01; // stxr w3, x1, [x0]
    const SVC: u32 = 0xd400_0001;
    // What is executed in between, and whether the store succeeds.
    for (between, succeeds) in [
        (vec![], true),
        // The processor's own stores do not end a mark, even at the same place.
        (vec![0xf900_0001], true),  // str x1, [x0]
        (vec![0xd503_3f5f], false), // clrex
        (vec![STXR], false),
        (vec![0xc85f_7c24], false), // ldxr x4, [x1]: another address
        (vec![0x885f_7c04], false), // ldxr w4, [x0]: another size
        (vec![0xc87f_1404], false), // ldxp x4, x5, [x0]
    ] {
        let program = [&[LDXR][..], &between, &[STXR]].concat();
        let mut machine = machine(El1h, &program);
        machine.run(program.len() as u64);
        assert_eq!(machine.register(3), u64::from(!succeeds), "{between:x?}");
    }
    // Neither does one outlive an exception.
    let mut machine = machine(El1h, &[LDXR, SVC, STXR]);
    assert!(machine.write(VECTORS + 0x200, &ERET.to_le_bytes()));
    machine.run(4);
    assert_eq!((machine.pc(), machine.register(3)), (CODE + 12, 1));
    // One that fails for this reason does not look for memory.
    let mut machine = self::machine(El1h, &[STXR]);
    machine.set_register(0, 1 << 50);
    machine.step().unwrap();
    assert_eq!((machine.pc(), machine.register(3)), (CODE + 4, 1));
}

#[test]
fn reserved_bits_of_system_registers_cannot_change() {
    for (name, ones) in [
        // Those of features that are absent, too.
        ("sctlr_el1", 0x34dd_db9f),
        ("spsr_el1", 0xf030_03df),
        ("cpacr_el1", 0x0030_0000),
        ("esr_el1", 0xffff_ffff),
        ("contextidr_el1", 0xffff_ffff),
        ("vbar_el1", 0xffff_ffff_ffff_f800),
        ("nzcv", 0xf000_0000),
        ("daif", 0x3c0),
        // Without FEAT_FP16, FEAT_AFP and AArch32, and no exception is trapped.
        ("fpcr", 0x07c0_0000),
        ("fpsr", 0x0800_009f),
    ] {
        let mut machine = machine(El1h, &[]);
        machine.set(name, u64::MAX);
        assert_eq!(machine.get(name), ones, "{name}");
        machine.set(name, 0);
        let always = if name == "sctlr_el1" { 0x30d0_0980 } else { 0 };
        assert_eq!(machine.get(name), always, "{name}");
    }
}

/// `mrs x2, REGISTER` for a register with op0 = 2, op1 = 0 and CRn = 0, by CRm and op2.
fn read_debug(crm: u32, op2: u32) -> u32 {
    0xd530_0002 | crm << 8 | op2 << 5
}

/// `msr REGISTER, x1` for the same.
fn write_debug(crm: u32, op2: u32) -> u32 {
    0xd510_0001 | crm << 8 | op2 << 5
}

#[test]
fn breakpoints_and_watchpoints_keep_what_is_written_to_them() {
    // `ID_AA64DFR0_EL1` counts two of each. DDI 0601 tells which bits there are
    // in Armv8.0.
    let mut machine = machine(El1h, &[0xd538_0502]); // mrs x2, id_aa64dfr0_el1
    machine.step().unwrap();
    assert_eq!(machine.register(2), 0x10_1006);
    for n in 0..3 {
        for (op2, name, ones) in [
            (4, "dbgbvr", u64::MAX),
            (5, "dbgbcr", 0x00ff_e1e7),
            (6, "dbgwvr", !3),
            (7, "dbgwcr", 0x1f1f_ffff),
        ] {
            let (write, read) = (write_debug(n, op2), read_debug(n, op2));
            if n == 2 {
                assert!(is_undefined(write) && is_undefined(read), "{name}{n}");
                continue;
            }
            let mut machine = self::machine(El1h, &[read, write, read, write, read]);
            machine.step().unwrap();
            assert_eq!(machine.register(2), 0, "{name}{n} after a reset");
            for (value, kept) in [(u64::MAX, ones), (0, 0)] {
                machine.set_register(1, value);
                machine.run(2);
                assert_eq!(machine.register(2), kept, "{name}{n}");
                assert_eq!(machine.get(&format!("{name}{n}_el1")), kept);
            }
            assert_eq!(machine.pc(), CODE + 20);
        }
    }
    for op2 in 4..8 {
        for raw in [read_debug(0, op2), write_debug(0, op2)] {
            let mut machine = self::machine(El0, &[raw]);
            assert_eq!(syndrome(&mut machine), 1 << 25, "{raw:#x} at EL0");
        }
    }
}

#[test]
fn an_enabled_breakpoint_has_no_effect() {
    // One for the address of an A64 instruction at EL1 and EL0, and `MDSCR_EL1`
    // with MDE and KDE, which would enable it on a processor.
    const ENABLED: u64 = 0xf << 5 | 0b11 << 1 | 1;
    let program = [0xd510_0241, NOP]; // msr mdscr_el1, x1
    let mut without = machine(El1h, &program);
    without.set_register(1, 1 << 15 | 1 << 13);
    without.step().unwrap();
    let mut with = without.clone();
    with.set("dbgbvr0_el1", CODE + 4);
    with.set("dbgbcr0_el1", ENABLED);
    for machine in [&mut without, &mut with] {
        machine.step().unwrap();
        assert_eq!(machine.pc(), CODE + 8);
    }
    with.set("dbgbvr0_el1", 0);
    with.set("dbgbcr0_el1", 0);
    assert!(with == without);
}

#[test]
fn a_program_reads_what_fpcr_and_fpsr_have_kept() {
    let mut machine = machine(
        El0,
        &[
            0xd51b_4402, // msr fpcr, x2
            0xd51b_4422, // msr fpsr, x2
            0xd53b_4403, // mrs x3, fpcr
            0xd53b_4424, // mrs x4, fpsr
        ],
    );
    assert_eq!((machine.get("fpcr"), machine.get("fpsr")), (0, 0));
    machine.set("cpacr_el1", FPEN);
    machine.set_register(2, u64::MAX);
    assert_eq!(machine.run(4), Stop::Limit);
    let read = [3, 4].map(|index| machine.register(index));
    assert_eq!(read, [0x07c0_0000, 0x0800_009f]);
    // Nothing says that there is floating point before all of it is there.
    const ID_AA64PFR0: u16 = 0xc020;
    assert_eq!(machine.control(ID_AA64PFR0), Some(0x1100_0000_00ff_0011));
}

#[test]
fn code_that_changes_is_executed_as_it_is_now() {
    let mut machine = machine(
        El1h,
        &[
            0x9100_0442, // add x2, x2, #1
            0xb900_0083, // str w3, [x4]
            0x17ff_fffe, // b add
        ],
    );
    machine.set_register(3, 0x9100_4042); // add x2, x2, #16
    machine.set_register(4, CODE);
    machine.run(4);
    assert_eq!(machine.register(2), 17);
    // From outside: add x2, x2, #256.
    machine.run(2);
    assert!(machine.write(CODE, &0x9104_0042_u32.to_le_bytes()));
    machine.step().unwrap();
    assert_eq!(machine.register(2), 273);
}

#[test]
fn the_past_can_be_asked_about_a_system_call() {
    let program = [
        0xd280_00e2, // mov x2, #7
        0xd400_0001, // svc #0
        0xf900_0002, // str x2, [x0]
    ];
    let mut start = machine(El0, &program);
    let handler = [0x9100_0442, ERET]; // add x2, x2, #1
    let handler: Vec<u8> = handler.iter().flat_map(|raw| raw.to_le_bytes()).collect();
    assert!(start.write(VECTORS + 0x400, &handler));
    let first = start.clone();
    let mut run = Execution::new(start);
    assert_eq!(run.run(5), Stop::Limit);
    assert!(run.recording().at(0).unwrap() == first);
    let trace = Trace::new(run.recording(), 0..5, Arc::default()).unwrap();
    let stored = Location::Memory {
        addr: DATA,
        size: 8,
    };
    let path = trace.origin(stored, trace.end());
    let path: Vec<_> = path.iter().map(|hop| (hop.position, hop.value)).collect();
    // The store, and the third step, in the handler, that computed the value.
    assert_eq!(path, [(5, 8), (3, 8)]);
}

#[test]
fn the_past_of_a_vector_register_is_known_for_each_half() {
    let program = [
        0x3dc0_0000, // ldr q0, [x0]
        0x3d80_0020, // str q0, [x1]
    ];
    let mut start = machine(El1h, &program);
    start.set("cpacr_el1", FPEN);
    let [_, high] = halves(0);
    start.set_register(high, 5);
    assert!(start.write(DATA + 8, &7_u64.to_le_bytes()));
    let mut run = Execution::new(start);
    assert_eq!(run.run(2), Stop::Limit);
    let memory = |addr| Location::Memory { addr, size: 8 };
    let register = Location::Register {
        hart: 0,
        index: high,
    };

    let trace = Trace::new(run.recording(), 0..2, Arc::default()).unwrap();
    let path = trace.origin(memory(DATA + 0x88), trace.end());
    let path: Vec<_> = path
        .iter()
        .map(|hop| (hop.location, hop.step, hop.value))
        .collect();
    assert_eq!(
        path,
        [
            (memory(DATA + 0x88), Some(1), 7),
            (register, Some(0), 7),
            (memory(DATA + 8), None, 7),
        ]
    );
    let load = Some(WrittenBy::Step(0));
    assert_eq!(trace.last_write(register, trace.end()), load);
    assert_eq!(run.recording().last_write(register, 2), load);
    assert_eq!(run.recording().at(0).unwrap().register(high), 5);
    assert_eq!(run.recording().at(1).unwrap().register(high), 7);
}

#[test]
fn the_past_of_an_element_leads_to_its_own_bytes() {
    let program = [
        0x4c40_8c01, // ld2 {v1.2d-v2.2d}, [x0]
        0x4d00_8421, // st1 {v1.d}[1], [x1]
    ];
    let mut start = machine(El1h, &program);
    start.set("cpacr_el1", FPEN);
    assert!(start.write(DATA + 16, &7_u64.to_le_bytes()));
    let mut run = Execution::new(start);
    assert_eq!(run.run(2), Stop::Limit);
    let memory = |addr| Location::Memory { addr, size: 8 };
    let register = |index| Location::Register { hart: 0, index };

    let trace = Trace::new(run.recording(), 0..2, Arc::default()).unwrap();
    let path = trace.origin(memory(DATA + 0x80), trace.end());
    let path: Vec<_> = path
        .iter()
        .map(|hop| (hop.location, hop.step, hop.value))
        .collect();
    assert_eq!(
        path,
        [
            (memory(DATA + 0x80), Some(1), 7),
            (register(halves(1)[1]), Some(0), 7),
            (memory(DATA + 16), None, 7),
        ]
    );
    let second = register(halves(2)[0]);
    let load = Some(WrittenBy::Step(0));
    assert_eq!(trace.last_write(second, trace.end()), load);
    assert_eq!(run.recording().last_write(second, 2), load);
}

#[test]
fn a_loaded_lane_leaves_the_others_as_they_were() {
    let mut machine = machine(El1h, &[0x4d40_0401]); // ld1 {v1.b}[9], [x0]
    machine.set("cpacr_el1", FPEN);
    let before = machine.clone();
    let step = Step::take(&mut machine).unwrap();
    let explanation = before.explain(&step, &|_| None);
    let [low, high] = halves(1).map(|index| Location::Register { hart: 0, index });
    let byte = Location::Memory {
        addr: DATA,
        size: 1,
    };
    assert_eq!(
        explanation.results,
        [
            (low, Derivation::Copy(low)),
            (high, Derivation::Computed(vec![byte, high])),
        ]
    );
}

#[test]
fn only_a_step_that_sets_a_flag_of_fpsr_reports_it() {
    const FDIV: u32 = 0x1e22_1820; // fdiv s0, s1, s2
    let start = computer(&[FDIV; 2], &[(V1, s(1.0)), (V2, s(3.0))], 0);
    let register = |index| Location::Register { hart: 0, index };
    let control = |name| Location::Control {
        hart: 0,
        index: start.number(name),
    };
    let (fpcr, fpsr) = (control("fpcr"), control("fpsr"));
    let operands = vec![register(V1), register(V2), fpcr];

    let mut machine = start.clone();
    for changes_fpsr in [true, false] {
        let before = machine.clone();
        let step = Step::take(&mut machine).unwrap();
        let reported = changes_fpsr.then_some((start.number("fpsr"), IXC));
        assert_eq!(step.controls, Vec::from_iter(reported));
        let explanation = before.explain(&step, &|_| None);
        assert_eq!(explanation.reads, [register(V1), register(V2), fpcr, fpsr]);
        let status = [&operands[..], &[fpsr]].concat();
        let status = changes_fpsr.then_some((fpsr, Derivation::Computed(status)));
        let results = [
            (register(V0), Derivation::Computed(operands.clone())),
            (register(V0 + 1), Derivation::Constant),
        ];
        assert_eq!(
            explanation.results,
            Vec::from_iter(status.into_iter().chain(results))
        );
    }

    let mut run = Execution::new(start);
    assert_eq!(run.run(2), Stop::Limit);
    let trace = Trace::new(run.recording(), 0..2, Arc::default()).unwrap();
    for (location, step) in [(fpsr, 0), (register(V0), 1)] {
        let written = Some(WrittenBy::Step(step));
        assert_eq!(trace.last_write(location, trace.end()), written);
        assert_eq!(run.recording().last_write(location, 2), written);
    }
}

#[test]
fn the_past_of_a_number_leads_through_registers_of_both_kinds() {
    let program = [
        0xfd40_0001, // ldr d1, [x0]
        0x9e66_0022, // fmov x2, d1
        0x9e67_0043, // fmov d3, x2
        0xfd00_0023, // str d3, [x1]
    ];
    let mut start = machine(El1h, &program);
    start.set("cpacr_el1", FPEN);
    assert!(start.write(DATA, &7_u64.to_le_bytes()));
    let mut run = Execution::new(start);
    assert_eq!(run.run(4), Stop::Limit);
    let memory = |addr| Location::Memory { addr, size: 8 };
    let register = |index| Location::Register { hart: 0, index };
    let trace = Trace::new(run.recording(), 0..4, Arc::default()).unwrap();
    let path = trace.origin(memory(DATA + 0x80), trace.end());
    let path: Vec<_> = path
        .iter()
        .map(|hop| (hop.location, hop.step, hop.value))
        .collect();
    assert_eq!(
        path,
        [
            (memory(DATA + 0x80), Some(3), 7),
            (register(V3), Some(2), 7),
            (register(2), Some(1), 7),
            (register(V1), Some(0), 7),
            (memory(DATA), None, 7),
        ]
    );
}

#[test]
fn a_moved_number_depends_on_nothing_else() {
    let register = |index| Location::Register { hart: 0, index };
    for (raw, reads, results) in [
        // fmov v0.d[1], x1
        (
            0x9eaf_0020,
            [X1, V0],
            [
                (V0, Derivation::Copy(register(V0))),
                (V0 + 1, Derivation::Copy(register(X1))),
            ],
        ),
        // fabs s0, s1
        (
            0x1e20_c020,
            [V1, V1],
            [
                (V0, Derivation::Computed(vec![register(V1)])),
                (V0 + 1, Derivation::Constant),
            ],
        ),
    ] {
        let before = computer(&[raw], &[], 0);
        let step = Step::take(&mut before.clone()).unwrap();
        let explanation = before.explain(&step, &|_| None);
        let mut expected = reads.map(register).to_vec();
        expected.dedup();
        assert_eq!(explanation.reads, expected, "{raw:#x}");
        assert_eq!(
            explanation.results,
            results.map(|(index, origin)| (register(index), origin)),
            "{raw:#x}"
        );
    }
}

#[test]
fn only_a_step_that_saturates_first_reports_it() {
    const SQADD: u32 = 0x4e62_0c20; // sqadd v0.8h, v1.8h, v2.8h
    const SQDMULL2: u32 = 0x4e62_d020; // sqdmull2 v0.4s, v1.8h, v2.8h
    const LEAST: u64 = 0x8000;
    let register = |index| Location::Register { hart: 0, index };
    let low = [V1, V2];
    let high = [V1_HI, V2 + 1];
    // The lane of the result that saturates is in one half only. What each half is made of
    // comes last, where both are made of the same operands for the second instruction.
    for (raw, v1, v2, sources) in [
        (SQADD, [0x7fff_0000, 0], [0x0001_0001; 2], [low, high]),
        (SQADD, [0, 0x7fff_0000], [0x0001_0001; 2], [low, high]),
        (SQDMULL2, [0, LEAST], [0, LEAST], [high, high]),
        (SQDMULL2, [0, LEAST << 32], [0, LEAST << 32], [high, high]),
    ] {
        let start = with_vectors(&[raw; 2], &[(1, v1), (2, v2)]);
        let number = start.number("fpsr");
        let fpsr = Location::Control {
            hart: 0,
            index: number,
        };
        let mut all = sources.concat();
        all.truncate(if sources[0] == sources[1] { 2 } else { 4 });
        let all: Vec<_> = all.into_iter().map(register).collect();
        let mut machine = start.clone();
        for saturates_first in [true, false] {
            let before = machine.clone();
            let step = Step::take(&mut machine).unwrap();
            let reported = saturates_first.then_some((number, QC));
            assert_eq!(step.controls, Vec::from_iter(reported));
            let explanation = before.explain(&step, &|_| None);
            let everything = [&all[..], &[fpsr]].concat();
            assert_eq!(explanation.reads, everything);
            let status = saturates_first.then_some((fpsr, Derivation::Computed(everything)));
            let halves = [0, 1].map(|half| {
                let from = sources[usize::from(half)].map(register).to_vec();
                (register(V0 + half), Derivation::Computed(from))
            });
            assert_eq!(
                explanation.results,
                Vec::from_iter(status.into_iter().chain(halves))
            );
        }

        let mut run = Execution::new(start);
        assert_eq!(run.run(2), Stop::Limit);
        let trace = Trace::new(run.recording(), 0..2, Arc::default()).unwrap();
        for (location, step) in [(fpsr, 0), (register(V0), 1), (register(V0 + 1), 1)] {
            let written = Some(WrittenBy::Step(step));
            assert_eq!(trace.last_write(location, trace.end()), written);
            assert_eq!(run.recording().last_write(location, 2), written);
        }
    }
}

#[test]
fn numbers_in_both_halves_report_their_flags_together() {
    const FDIV: u32 = 0x6e62_fc20; // fdiv v0.2d, v1.2d, v2.2d
    let register = |index| Location::Register { hart: 0, index };
    for (divisors, fpsr) in [
        ([3.0, 1.0], IXC),
        ([1.0, 3.0], IXC),
        ([0.0, 3.0], DZC | IXC),
    ] {
        let ones = [d(1.0); 2];
        let start = with_vectors(&[FDIV; 2], &[(1, ones), (2, divisors.map(d))]);
        let control = |name| Location::Control {
            hart: 0,
            index: start.number(name),
        };
        let (settings, status) = (control("fpcr"), control("fpsr"));
        let sources = [[V1, V2], [V1_HI, V2 + 1]].map(|half| half.map(register));
        let all = [&sources.concat()[..], &[settings, status]].concat();
        let mut machine = start.clone();
        for is_first in [true, false] {
            let before = machine.clone();
            let step = Step::take(&mut machine).unwrap();
            let reported = is_first.then_some((start.number("fpsr"), fpsr));
            assert_eq!(step.controls, Vec::from_iter(reported));
            let explanation = before.explain(&step, &|_| None);
            assert_eq!(explanation.reads, all);
            let changed = is_first.then(|| (status, Derivation::Computed(all.clone())));
            let halves = (V0..).zip(sources).map(|(half, from)| {
                let from = [&from[..], &[settings]].concat();
                (register(half), Derivation::Computed(from))
            });
            assert_eq!(
                explanation.results,
                Vec::from_iter(changed.into_iter().chain(halves))
            );
        }

        let mut run = Execution::new(start);
        assert_eq!(run.run(2), Stop::Limit);
        let trace = Trace::new(run.recording(), 0..2, Arc::default()).unwrap();
        for (location, step) in [(status, 0), (register(V0), 1), (register(V0 + 1), 1)] {
            let written = Some(WrittenBy::Step(step));
            assert_eq!(trace.last_write(location, trace.end()), written);
            assert_eq!(run.recording().last_write(location, 2), written);
        }
    }
}

#[test]
fn the_past_of_a_sum_leads_to_the_halves_of_its_operands() {
    let program = [
        0x3dc0_0001, // ldr q1, [x0]
        0x3dc0_0402, // ldr q2, [x0, #16]
        0x4e62_d420, // fadd v0.2d, v1.2d, v2.2d
        0x3d80_0020, // str q0, [x1]
    ];
    let mut start = machine(El1h, &program);
    start.set("cpacr_el1", FPEN);
    let numbers = [1.0, 2.0, 30.0, 40.0];
    for (addr, number) in (DATA..).step_by(8).zip(numbers) {
        assert!(start.write(addr, &d(number).to_le_bytes()));
    }
    let settings = Location::Control {
        hart: 0,
        index: start.number("fpcr"),
    };
    let mut run = Execution::new(start);
    assert_eq!(run.run(4), Stop::Limit);
    let memory = |addr| Location::Memory { addr, size: 8 };
    let register = |index| Location::Register { hart: 0, index };
    let trace = Trace::new(run.recording(), 0..4, Arc::default()).unwrap();
    for half in [0, 1] {
        let place = 8 * u64::from(half);
        let path = trace.origin(memory(DATA + 0x80 + place), trace.end());
        let places: Vec<_> = path.iter().map(|hop| (hop.location, hop.step)).collect();
        assert_eq!(
            places,
            [
                (memory(DATA + 0x80 + place), Some(3)),
                (register(V0 + half), Some(2)),
            ]
        );
        let Via::Computed { at, sources } = &path[1].via else {
            panic!("{:?}", path[1].via);
        };
        let operands = [V1, V2].map(|operand| register(operand + half));
        let from: Vec<_> = sources.iter().map(|source| source.0).collect();
        assert_eq!(from, [operands[0], operands[1], settings]);
        for (step, operand) in (0..).zip(operands) {
            let loaded = memory(DATA + 16 * step + place);
            let path = trace.origin(operand, *at);
            let places: Vec<_> = path.iter().map(|hop| (hop.location, hop.step)).collect();
            assert_eq!(places, [(operand, Some(step)), (loaded, None)]);
            let load = Some(WrittenBy::Step(step));
            assert_eq!(trace.last_write(operand, *at), load);
            assert_eq!(run.recording().last_write(operand, *at), load);
        }
    }
}

#[test]
fn the_past_of_a_lane_leads_through_registers_of_both_kinds() {
    let program = [
        0x3dc0_0001, // ldr q1, [x0]
        0x4ea1_1c23, // mov v3.16b, v1.16b
        0x4e18_3c62, // mov x2, v3.d[1]
        0x4e08_1c44, // mov v4.d[0], x2
        0xfd00_0024, // str d4, [x1]
    ];
    let mut start = machine(El1h, &program);
    start.set("cpacr_el1", FPEN);
    assert!(start.write(DATA + 8, &7_u64.to_le_bytes()));
    let mut run = Execution::new(start);
    assert_eq!(run.run(5), Stop::Limit);
    let memory = |addr| Location::Memory { addr, size: 8 };
    let register = |index| Location::Register { hart: 0, index };
    let trace = Trace::new(run.recording(), 0..5, Arc::default()).unwrap();
    let path = trace.origin(memory(DATA + 0x80), trace.end());
    let path: Vec<_> = path
        .iter()
        .map(|hop| (hop.location, hop.step, hop.value))
        .collect();
    assert_eq!(
        path,
        [
            (memory(DATA + 0x80), Some(4), 7),
            (register(halves(4)[0]), Some(3), 7),
            (register(2), Some(2), 7),
            (register(halves(3)[1]), Some(1), 7),
            (register(V1_HI), Some(0), 7),
            (memory(DATA + 8), None, 7),
        ]
    );
}

#[test]
fn the_past_of_a_lengthened_lane_leads_to_what_was_loaded() {
    let program = [
        0xfd40_0001, // ldr d1, [x0]
        0x0f20_a422, // sxtl v2.2d, v1.2s
        0xfd00_0022, // str d2, [x1]
    ];
    let mut start = machine(El1h, &program);
    start.set("cpacr_el1", FPEN);
    assert!(start.write(DATA, &7_u64.to_le_bytes()));
    let mut run = Execution::new(start);
    assert_eq!(run.run(3), Stop::Limit);
    let memory = |addr| Location::Memory { addr, size: 8 };
    let register = |index| Location::Register { hart: 0, index };
    let trace = Trace::new(run.recording(), 0..3, Arc::default()).unwrap();
    let path = trace.origin(memory(DATA + 0x80), trace.end());
    let path: Vec<_> = path
        .iter()
        .map(|hop| (hop.location, hop.step, hop.value))
        .collect();
    assert_eq!(
        path,
        [
            (memory(DATA + 0x80), Some(2), 7),
            (register(V2), Some(1), 7),
            (register(V1), Some(0), 7),
            (memory(DATA), None, 7),
        ]
    );
}

#[test]
fn a_half_is_made_of_what_its_instruction_names() {
    use Derivation::{Computed, Constant, Copy};
    let register = |index| Location::Register { hart: 0, index };
    let computed = |from: &[u8]| Computed(from.iter().map(|&i| register(i)).collect());
    let copy = |index| Copy(register(index));
    let (v0_hi, v2_hi) = (V0 + 1, V2 + 1);
    // The results, and everything that is read.
    for (raw, results, reads) in [
        // mov v0.b[9], w1
        (
            0x4e13_1c20,
            vec![(V0, copy(V0)), (v0_hi, computed(&[X1, v0_hi]))],
            &[X1, V0, v0_hi][..],
        ),
        // and v0.16b, v1.16b, v2.16b
        (
            0x4e22_1c20,
            vec![
                (V0, computed(&[V1, V2])),
                (v0_hi, computed(&[V1_HI, v2_hi])),
            ],
            &[V1, V2, V1_HI, v2_hi],
        ),
        // movi v0.2d, #0xff
        (0x6f00_e420, vec![(V0, Constant), (v0_hi, Constant)], &[]),
        // ext v0.16b, v1.16b, v2.16b, #8
        (
            0x6e02_4020,
            vec![(V0, copy(V1_HI)), (v0_hi, copy(V2))],
            &[V1_HI, V2],
        ),
        // ext v0.16b, v1.16b, v2.16b, #9
        (
            0x6e02_4820,
            vec![
                (V0, computed(&[V1_HI, V2])),
                (v0_hi, computed(&[V2, v2_hi])),
            ],
            &[V1_HI, V2, v2_hi],
        ),
        // trn2 v0.2d, v1.2d, v2.2d
        (
            0x4ec2_6820,
            vec![(V0, copy(V1_HI)), (v0_hi, copy(v2_hi))],
            &[V1_HI, v2_hi],
        ),
        // dup v0.2d, v1.d[1]
        (
            0x4e18_0420,
            vec![(V0, copy(V1_HI)), (v0_hi, copy(V1_HI))],
            &[V1_HI],
        ),
        // mov s0, v1.s[2], and then v1.s[3]
        (
            0x5e14_0420,
            vec![(V0, copy(V1_HI)), (v0_hi, Constant)],
            &[V1_HI],
        ),
        (
            0x5e1c_0420,
            vec![(V0, computed(&[V1_HI])), (v0_hi, Constant)],
            &[V1_HI],
        ),
        // smov x0, v1.h[4]
        (0x4e12_2c20, vec![(X0, copy(V1_HI))], &[V1_HI]),
        // xtn2 v0.16b, v1.8h
        (
            0x4e21_2820,
            vec![(V0, copy(V0)), (v0_hi, computed(&[V1, V1_HI]))],
            &[V1, V1_HI, V0],
        ),
        // mul v0.4s, v1.4s, v2.s[3]
        (
            0x4fa2_8820,
            vec![
                (V0, computed(&[V1, v2_hi])),
                (v0_hi, computed(&[V1_HI, v2_hi])),
            ],
            &[V1, v2_hi, V1_HI],
        ),
        // uaddw2 v0.2d, v1.2d, v2.4s
        (
            0x6ea2_1020,
            vec![
                (V0, computed(&[V1, v2_hi])),
                (v0_hi, computed(&[V1_HI, v2_hi])),
            ],
            &[V1, v2_hi, V1_HI],
        ),
        // smlal v0.4s, v1.4h, v2.h[7]
        (
            0x0f72_2820,
            vec![
                (V0, computed(&[V1, v2_hi, V0])),
                (v0_hi, computed(&[V1, v2_hi, v0_hi])),
            ],
            &[V1, v2_hi, V0, v0_hi],
        ),
        // addhn v0.8b, v1.8h, v2.8h
        (
            0x0e22_4020,
            vec![(V0, computed(&[V1, V1_HI, V2, v2_hi])), (v0_hi, Constant)],
            &[V1, V1_HI, V2, v2_hi],
        ),
        // shrn2 v0.16b, v1.8h, #4
        (
            0x4f0c_8420,
            vec![(V0, copy(V0)), (v0_hi, computed(&[V1, V1_HI]))],
            &[V1, V1_HI, V0],
        ),
        // sli v0.2d, v1.2d, #8, and by 0
        (
            0x6f48_5420,
            vec![
                (V0, computed(&[V1, V0])),
                (v0_hi, computed(&[V1_HI, v0_hi])),
            ],
            &[V1, V0, V1_HI, v0_hi],
        ),
        (
            0x6f40_5420,
            vec![
                (V0, computed(&[V1, V0])),
                (v0_hi, computed(&[V1_HI, v0_hi])),
            ],
            &[V1, V0, V1_HI, v0_hi],
        ),
        // shl v0.2d, v1.2d, #0
        (
            0x4f40_5420,
            vec![(V0, copy(V1)), (v0_hi, copy(V1_HI))],
            &[V1, V1_HI],
        ),
        // uxtl2 v0.2d, v1.4s
        (
            0x6f20_a420,
            vec![(V0, copy(V1_HI)), (v0_hi, computed(&[V1_HI]))],
            &[V1_HI],
        ),
    ] {
        let before = computer(&[raw], &[], 0);
        let step = Step::take(&mut before.clone()).unwrap();
        let explanation = before.explain(&step, &|_| None);
        let reads: Vec<_> = reads.iter().map(|&index| register(index)).collect();
        assert_eq!(explanation.reads, reads, "{raw:#x}");
        let results = results.into_iter().map(|(i, origin)| (register(i), origin));
        assert_eq!(explanation.results, Vec::from_iter(results), "{raw:#x}");
    }
}

#[test]
fn a_half_of_numbers_is_made_of_what_its_instruction_names() {
    use Derivation::{Computed, Constant, Copy};
    let (v0_hi, v2_hi) = (V0 + 1, V2 + 1);
    let location = |index| Location::Register { hart: 0, index };
    // What each half of V0 is computed from. An empty list is a constant, and V0 alone a copy.
    for (raw, low, high, depends_on_settings) in [
        // faddp v0.4s, v1.4s, v2.4s
        (0x6e22_d420, &[V1, V1_HI][..], &[V2, v2_hi][..], true),
        // fmla v0.4s, v1.4s, v2.s[3]
        (0x4fa2_1820, &[V1, v2_hi, V0], &[V1_HI, v2_hi, v0_hi], true),
        // fcvtl2 v0.2d, v1.4s
        (0x4e61_7820, &[V1_HI], &[V1_HI], true),
        // fcvtn2 v0.4s, v1.2d
        (0x4e61_6820, &[V0], &[V1, V1_HI], true),
        // fmaxv s0, v1.4s
        (0x6e30_f820, &[V1, V1_HI], &[], true),
        // faddp s0, v1.2s
        (0x7e30_d820, &[V1], &[], true),
        // faddp d0, v1.2d
        (0x7e70_d820, &[V1, V1_HI], &[], true),
        // fneg v0.4s, v1.4s
        (0x6ea0_f820, &[V1], &[V1_HI], false),
        // fmov v0.2d, #1.0
        (0x6f03_f600, &[], &[], false),
    ] {
        let before = computer(&[raw], &[], 0);
        let control = |name| Location::Control {
            hart: 0,
            index: before.number(name),
        };
        let (settings, status) = (control("fpcr"), control("fpsr"));
        let step = Step::take(&mut before.clone()).unwrap();
        let explanation = before.explain(&step, &|_| None);
        let made = |from: &[u8]| match from {
            [] => Constant,
            [V0] => Copy(location(V0)),
            _ => {
                let settings = depends_on_settings.then_some(settings);
                Computed(from.iter().copied().map(location).chain(settings).collect())
            }
        };
        let results = explanation.results.iter().filter(|(to, _)| *to != status);
        let expected = [(location(V0), made(low)), (location(v0_hi), made(high))];
        assert_eq!(Vec::from_iter(results.cloned()), expected, "{raw:#x}");
        let controls = [settings, status].map(|control| (control, depends_on_settings));
        for (control, is_read) in controls {
            assert_eq!(explanation.reads.contains(&control), is_read, "{raw:#x}");
        }
        let registers = [low, high].concat().into_iter().map(location);
        let registers = Vec::from_iter(registers);
        for read in &explanation.reads {
            let is_named = registers.contains(read) || [settings, status].contains(read);
            assert!(is_named, "{raw:#x} reads {read:?}");
        }
        for register in &registers {
            assert!(explanation.reads.contains(register), "{raw:#x}");
        }
    }
}

#[test]
fn a_machine_stops_where_no_handler_can_run() {
    let mut machine = machine(El1h, &[0xd420_0000]); // brk #0
    machine.set("vbar_el1", 0);
    let before = machine.clone();
    let trap = Trap {
        interrupt: false,
        cause: 0xf200_0000,
        value: 0,
    };
    assert_eq!(machine.run(10), Stop::Fault(Exception(trap)));
    assert_eq!(Exception(trap).to_string(), "breakpoint 0");
    assert!(machine == before);
}
