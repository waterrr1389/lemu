//! Programs of the AArch64 machine that translate their addresses: what each access
//! may do, and what the past says about them. Expected values come from the Arm
//! Architecture Reference Manual (DDI 0487) and its pseudocode.

use lemu::{
    Accesses, Breakpoints, Computer, Edit, Execution, Location, Program, Step, Stop, Symbols,
    Trace, Via, Wait, Watch, WrittenBy,
    aarch64::{Config, Device, Input, Machine, RAM_BASE},
};
use std::sync::Arc;

const RAM_SIZE: u64 = 0x4_0000;
const PAGE: u64 = 0x1000;

// Physical addresses.
const CODE: u64 = RAM_BASE + 0x1000;
const VECTORS: u64 = RAM_BASE + 0x2000;
const DATA: u64 = RAM_BASE + 0x4000;
const OTHER: u64 = RAM_BASE + 0x8000;
const TABLES: u64 = RAM_BASE + 0x1_0000;
/// Somebody else answers here.
const OUTSIDE: u64 = 0x1000_0000;

/// All of RAM for EL1, in the upper half of the address space.
const KERNEL: u64 = 0xffff_ff80_0000_0000;
/// The page at [`CODE`], for both levels.
const PROGRAM: u64 = 0x1_0000;
/// The page at [`DATA`], for both levels. The next one is not there.
const PLACE: u64 = 0x2_0000;

// Bits of an entry for a page.
const GOOD: u64 = 1 << 10 | 0b11;
const FOR_EL0: u64 = 1 << 6;
const READ_ONLY: u64 = 1 << 7;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
/// The second kind in `MAIR_EL1`.
const DEVICE: u64 = 1 << 2;

const NORMAL_THEN_DEVICE: u64 = 0x00ff;
/// 39 bits for each half, a granule of 4 KiB and physical addresses of 40 bits.
const SIZES: u64 = 2 << 32 | 0b10 << 30 | 25 << 16 | 25;
const TBI0: u64 = 1 << 37;
const TBI1: u64 = 1 << 38;
const EPD0: u64 = 1 << 7;
// Bits of SCTLR_EL1.
const M: u64 = 1;
const A: u64 = 1 << 1;
const C: u64 = 1 << 2;
const DZE: u64 = 1 << 14;
const WXN: u64 = 1 << 19;

/// `CPACR_EL1` that allows floating point and vectors.
const FPEN: u64 = 0b11 << 20;

const ERET: u32 = 0xd69f_03e0;
const NOP: u32 = 0xd503_201f;
const LDR: u32 = 0xf940_0002; // ldr x2, [x0]
const STR: u32 = 0xf900_0002; // str x2, [x0]
const LDTR: u32 = 0xf840_0802; // ldtr x2, [x0]
const STTR: u32 = 0xf800_0802; // sttr x2, [x0]
const STP: u32 = 0xa900_0c02; // stp x2, x3, [x0]
const LDADD: u32 = 0xf823_0002; // ldadd x3, x2, [x0]
const ZVA: u32 = 0xd50b_7420; // dc zva, x0
const CIVAC: u32 = 0xd50b_7e20; // dc civac, x0
const IVAC: u32 = 0xd508_7620; // dc ivac, x0
const BR: u32 = 0xd61f_0000; // br x0

fn control(machine: &Machine, name: &str) -> u16 {
    let controls = machine.controls();
    controls.iter().find(|control| control.1 == name).unwrap().0
}
fn get(machine: &Machine, name: &str) -> u64 {
    machine.control(control(machine, name)).unwrap()
}
fn set(machine: &mut Machine, name: &str, value: u64) {
    assert!(machine.set_control(control(machine, name), value));
}

fn put(machine: &mut Machine, addr: u64, words: &[u32]) {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    assert!(machine.write(addr, &bytes));
}
fn word(machine: &Machine, addr: u64) -> u64 {
    let mut bytes = [0; 8];
    assert!(machine.read(addr, &mut bytes));
    u64::from_le_bytes(bytes)
}

/// The place of the entry for a page. Each address space has three tables, for
/// addresses that differ only in the last one.
fn entry(space: u64, virt: u64) -> u64 {
    space + 2 * PAGE + 8 * (virt >> 12 & 511)
}

/// Gives a page a translation in an address space, whose tables are at `space`.
fn map(machine: &mut Machine, space: u64, virt: u64, value: u64) {
    let index = |level: u32| 8 * (virt >> (39 - 9 * level) & 511);
    let mut put = |at: u64, value: u64| assert!(machine.write(at, &value.to_le_bytes()));
    put(space + index(1), (space + PAGE) | 0b11);
    put(space + PAGE + index(2), (space + 2 * PAGE) | 0b11);
    put(entry(space, virt), value);
}

/// A machine at EL1 that is about to execute these instructions at [`PROGRAM`], with
/// `x0` at [`PLACE`]. Its handlers are in the upper half.
fn machine(program: &[u32]) -> Machine {
    let mut machine = Machine::new(Config {
        ram: vec![(RAM_BASE, RAM_SIZE)],
        devices: vec![(OUTSIDE, PAGE, Device::External)],
        semihosting: true,
        ..Config::default()
    })
    .unwrap();
    put(&mut machine, CODE, program);
    let upper = TABLES + 0x3000;
    for page in (0..RAM_SIZE).step_by(PAGE as usize) {
        let value = (RAM_BASE + page) | UXN | GOOD;
        map(&mut machine, upper, KERNEL + page, value);
    }
    map(
        &mut machine,
        TABLES,
        PROGRAM,
        CODE | READ_ONLY | FOR_EL0 | GOOD,
    );
    map(&mut machine, TABLES, PLACE, DATA | FOR_EL0 | GOOD);
    for (name, value) in [
        ("ttbr0_el1", TABLES),
        ("ttbr1_el1", upper),
        ("tcr_el1", SIZES),
        ("mair_el1", NORMAL_THEN_DEVICE),
        ("vbar_el1", KERNEL + VECTORS - RAM_BASE),
        ("sctlr_el1", M | C | DZE),
        ("sp_el0", PLACE + 0x800),
        ("sp_el1", KERNEL + 0x4000),
    ] {
        set(&mut machine, name, value);
    }
    machine.set_register(0, PLACE);
    machine.set_register(2, 0x1122_3344_5566_7788);
    machine.set_pc(PROGRAM);
    machine
}

fn at_el0(mut machine: Machine) -> Machine {
    set(&mut machine, "currentel", 0);
    machine
}

/// Takes one step. If it is an exception, the values of `ESR_EL1` and `FAR_EL1`.
fn step(machine: &mut Machine) -> Option<(u64, u64)> {
    let pc = machine.pc();
    machine.step().unwrap();
    let vectors = get(machine, "vbar_el1");
    match machine.pc().wrapping_sub(vectors) < 0x800 && pc != machine.pc() {
        true => Some((get(machine, "esr_el1"), get(machine, "far_el1"))),
        false => None,
    }
}

#[test]
fn what_is_not_allowed_tells_where_and_why() {
    let mut nowhere = 0x4800_0000 | FOR_EL0 | GOOD;
    let shown = |esr: u64| Some((esr, PLACE));
    let el1 = |esr: u64| (1, shown(0x9600_0000 | esr));
    let el0 = |esr: u64| (0, shown(0x9200_0000 | esr));
    let works = |el| (el, None);
    // The instruction, the entry for its page, and the level with ESR_EL1.
    for (raw, value, (el, expected)) in [
        (LDR, 0, el1(0x07)),
        (STR, 0, el1(0x47)),
        (LDR, 0b01 | 1 << 10 | DATA, el1(0x07)), // a block at the last level
        // An address that is too long comes before all that the entry forbids.
        (LDR, 1 << 40 | 0b11, el0(0x03)),
        (STR, 1 << 47 | 0b11, el1(0x43)),
        // Then the access flag, and then the rights.
        (LDR, DATA | 0b11, el0(0x0b)),
        (STR, DATA | READ_ONLY | 0b11, el1(0x4b)),
        (LDR, DATA | GOOD, el0(0x0f)),
        (LDR, DATA | GOOD, works(1)),
        (STR, DATA | FOR_EL0 | READ_ONLY | GOOD, el0(0x4f)),
        (STR, DATA | READ_ONLY | GOOD, el1(0x4f)),
        (LDR, DATA | FOR_EL0 | READ_ONLY | GOOD, works(0)),
        // Those that ask as EL0 would.
        (LDTR, DATA | GOOD, el1(0x0f)),
        (STTR, DATA | FOR_EL0 | READ_ONLY | GOOD, el1(0x4f)),
        (LDTR, DATA | FOR_EL0 | GOOD, works(1)),
        (STTR, DATA | FOR_EL0 | GOOD, works(1)),
        // An atomic access is a load, unless a load would work.
        (LDADD, DATA | GOOD, el0(0x0f)),
        (LDADD, DATA | FOR_EL0 | READ_ONLY | GOOD, el0(0x4f)),
        // Last, nothing answers.
        (LDR, nowhere, el1(0x10)),
        (STR, nowhere | READ_ONLY, el1(0x4f)),
        // Maintenance is a store. EL1 needs no rights for it, unless contents may get
        // lost.
        (CIVAC, 0, el1(0x147)),
        (CIVAC, DATA | READ_ONLY | GOOD, works(1)),
        (IVAC, DATA | READ_ONLY | GOOD, el1(0x14f)),
        (IVAC, DATA | GOOD, works(1)),
        (ZVA, DATA | READ_ONLY | GOOD, el1(0x4f)),
        (ZVA, DATA | DEVICE | READ_ONLY | GOOD, el1(0x61)),
    ] {
        let mut machine = machine(&[raw]);
        map(&mut machine, TABLES, PLACE, value);
        if el == 0 {
            machine = at_el0(machine);
        }
        assert_eq!(step(&mut machine), expected, "{raw:#x} {value:#x} EL{el}");
    }

    // Wrong before the last table: which level it was.
    let tables = [TABLES, TABLES + PAGE, TABLES + 2 * PAGE];
    nowhere &= !0xfff;
    for (level, table) in (1..).zip(tables) {
        for (value, status) in [(0, 0x04), (1 << 45 | 0b11, 0x00), (nowhere | 0b11, 0x15)] {
            let at = table + 8 * (PLACE >> (39 - 9 * level) & 511);
            // The last level has pages instead of tables.
            let status = if (level, status) == (3, 0x15) {
                continue;
            } else {
                status + level
            };
            // At the address of the code only the upper half is left.
            let mut machine = machine(&[]);
            put(&mut machine, OTHER, &[LDR]);
            machine.set_pc(KERNEL + OTHER - RAM_BASE);
            assert!(machine.write(at, &u64::to_le_bytes(value)));
            assert_eq!(
                step(&mut machine),
                shown(0x9600_0000 | status),
                "{value:#x}"
            );
        }
    }

    // Addresses that no table has, and a first table that is too far away.
    for (tables, sizes, addr, status) in [
        (TABLES, SIZES, 1 << 39, 0x04),
        (TABLES, SIZES, KERNEL - 8, 0x04),
        (TABLES, SIZES | EPD0, PLACE, 0x04),
        (1 << 41, SIZES, PLACE, 0x00),
        (1 << 41, SIZES | EPD0, PLACE, 0x04),
        (0x4800_0000, SIZES, PLACE, 0x15),
        // No machine has more physical addresses than TCR_EL1.IPS says.
        (1 << 36, SIZES & !(1 << 33) | 1 << 32, PLACE, 0x00),
    ] {
        let mut machine = machine(&[]);
        put(&mut machine, OTHER, &[LDR]);
        machine.set_pc(KERNEL + OTHER - RAM_BASE);
        machine.set_register(0, addr);
        set(&mut machine, "ttbr0_el1", tables);
        set(&mut machine, "tcr_el1", sizes);
        let expected = Some((0x9600_0000 | status, addr));
        assert_eq!(step(&mut machine), expected, "{tables:#x} {addr:#x}");
    }
}

#[test]
fn instructions_have_rights_of_their_own() {
    let everybody = CODE | READ_ONLY | FOR_EL0 | GOOD;
    // The entry for the code, more bits of SCTLR_EL1, and who may execute it.
    for (value, more, allowed) in [
        (everybody, 0, [true, true]),
        (everybody, WXN, [true, true]),
        (everybody | UXN, 0, [false, true]),
        (everybody | PXN, 0, [true, false]),
        // EL0 needs no right to read it.
        (CODE | GOOD, 0, [true, true]),
        // What EL0 can write is not for EL1.
        (CODE | FOR_EL0 | GOOD, 0, [true, false]),
        (CODE | FOR_EL0 | GOOD, WXN, [false, false]),
        // EL0 cannot write this one.
        (CODE | GOOD, WXN, [true, false]),
    ] {
        for (el, allowed) in (0..).zip(allowed) {
            let mut machine = machine(&[NOP]);
            map(&mut machine, TABLES, PROGRAM, value);
            let sctlr = get(&machine, "sctlr_el1");
            // The handler cannot be writable then.
            let handler = KERNEL + (VECTORS & !0xfff) - RAM_BASE;
            let vectors = VECTORS | READ_ONLY | GOOD;
            map(&mut machine, TABLES + 0x3000, handler, vectors);
            set(&mut machine, "sctlr_el1", sctlr | more);
            set(&mut machine, "currentel", el << 2);
            let class = 0x20 | el;
            let expected = (!allowed).then_some((class << 26 | 1 << 25 | 0x0f, PROGRAM));
            assert_eq!(step(&mut machine), expected, "{value:#x} {more:#x} EL{el}");
        }
    }
    // The entry of a table forbids for all below. Its other half stays as it is.
    for (bit, el0, el1) in [(59, None, Some(0x8600_000f)), (60, Some(0x8200_000f), None)] {
        for (el, expected) in [(0, el0), (1, el1)] {
            let mut machine = machine(&[NOP]);
            let table = (TABLES + PAGE) | (1 << bit) | 0b11;
            assert!(machine.write(TABLES, &table.to_le_bytes()));
            set(&mut machine, "currentel", el << 2);
            assert_eq!(step(&mut machine).map(|found| found.0), expected);
        }
    }
}

#[test]
fn alignment_depends_on_the_kind_of_memory() {
    let kinds = [DATA | GOOD, DATA | DEVICE | GOOD];
    for (kind, sctlr, status) in [(0, 0, None), (1, 0, Some(0x21)), (0, A, Some(0x21))] {
        let mut machine = machine(&[LDR]);
        map(&mut machine, TABLES, PLACE, kinds[kind]);
        let before = get(&machine, "sctlr_el1");
        set(&mut machine, "sctlr_el1", before | sctlr);
        machine.set_register(0, PLACE + 4);
        let expected = status.map(|status| (0x9600_0000 | status, PLACE + 4));
        assert_eq!(step(&mut machine), expected);
    }
    // Aligned accesses to the same page change nothing about it.
    let mut machine = machine(&[LDR, LDR]);
    map(&mut machine, TABLES, PLACE, kinds[1]);
    assert_eq!(step(&mut machine), None);
    machine.set_register(0, PLACE + 4);
    assert_eq!(step(&mut machine), Some((0x9600_0021, PLACE + 4)));
    // An address without translation has the fault that is found first.
    let mut machine = self::machine(&[LDR]);
    map(&mut machine, TABLES, PLACE, 0);
    machine.set_register(0, PLACE + 4);
    assert_eq!(step(&mut machine), Some((0x9600_0007, PLACE + 4)));
}

#[test]
fn a_register_of_16_bytes_is_aligned_as_a_whole() {
    // `Mem_read__2` in Arm's Sail model compares the address with the size of one register,
    // also for each register of a pair.
    let kinds = [DATA | GOOD, DATA | DEVICE | GOOD];
    for (kind, sctlr, faults) in [(0, 0, false), (1, 0, true), (0, A, true)] {
        for (raw, bytes) in [
            (0x3dc0_0001_u32, 16), // ldr q1, [x0]
            (0x3d80_0001, 16),     // str q1, [x0]
            (0xad40_0801, 16),     // ldp q1, q2, [x0]
            (0xad00_0801, 16),     // stp q1, q2, [x0]
            (0x6d40_0801, 8),      // ldp d1, d2, [x0]
            (0x6d00_0801, 8),      // stp d1, d2, [x0]
        ] {
            let mut machine = machine(&[raw, raw]);
            map(&mut machine, TABLES, PLACE, kinds[kind]);
            let before = get(&machine, "sctlr_el1");
            set(&mut machine, "sctlr_el1", before | sctlr);
            set(&mut machine, "cpacr_el1", FPEN);
            // The first access has its translation remembered.
            assert_eq!(step(&mut machine), None, "{raw:#x}");
            machine.set_register(0, PLACE + 8);
            let writes = u64::from(raw >> 22 & 1 == 0) << 6;
            let expected = (faults && bytes == 16).then_some((0x9600_0021 | writes, PLACE + 8));
            assert_eq!(step(&mut machine), expected, "{raw:#x} in kind {kind}");
        }
    }
}

#[test]
fn a_structure_is_aligned_by_its_elements() {
    // `Mem_read` in Arm's Sail model gets the address and the size of one element.
    let kinds = [DATA | GOOD, DATA | DEVICE | GOOD];
    for (kind, sctlr, faults) in [(0, 0, false), (1, 0, true), (0, A, true)] {
        for (raw, element) in [
            (0x4c40_7802_u32, 4), // ld1 {v2.4s}, [x0]
            (0x4c00_7802, 4),     // st1 {v2.4s}, [x0]
            (0x4c40_8402, 2),     // ld2 {v2.8h-v3.8h}, [x0]
            (0x4c00_0c02, 8),     // st4 {v2.2d-v5.2d}, [x0]
            (0x0d40_9002, 4),     // ld1 {v2.s}[1], [x0]
            (0x4d00_9002, 4),     // st1 {v2.s}[3], [x0]
            (0x4d40_6802, 2),     // ld3 {v2.h-v4.h}[5], [x0]
            (0x4d40_c802, 4),     // ld1r {v2.4s}, [x0]
            (0x4d60_ec02, 8),     // ld4r {v2.2d-v5.2d}, [x0]
        ] {
            let mut first = machine(&[raw, raw]);
            map(&mut first, TABLES, PLACE, kinds[kind]);
            let before = get(&first, "sctlr_el1");
            set(&mut first, "sctlr_el1", before | sctlr);
            set(&mut first, "cpacr_el1", FPEN);
            let misaligned = PLACE + element / 2;
            let writes = u64::from(raw >> 22 & 1 == 0) << 6;
            let fault = faults.then_some((0x9600_0021 | writes, misaligned));
            // Without an aligned access to the page before, and right after one.
            for earlier in [None, Some(PLACE)] {
                for (addr, expected) in [(misaligned, fault), (PLACE + element, None)] {
                    let mut machine = first.clone();
                    if let Some(addr) = earlier {
                        machine.set_register(0, addr);
                        assert_eq!(step(&mut machine), None, "{raw:#x}");
                    }
                    machine.set_register(0, addr);
                    let what = format!("{raw:#x} at {addr:#x} in kind {kind}");
                    assert_eq!(step(&mut machine), expected, "{what}");
                }
            }
        }
    }
}

#[test]
fn an_access_of_vector_registers_that_faults_changes_nothing() {
    let last = PLACE + PAGE;
    // The instruction, `x0`, and whether it stores. All of them would change `x0`.
    for (raw, base, writes) in [
        // The second register is in the next page, or the end of the first one.
        (0xadc1_0c02_u32, last - 48, false), // ldp q2, q3, [x0, #32]!
        (0xadc1_0c02, last - 40, false),
        (0xacc1_0c02, last - 16, false), // ldp q2, q3, [x0], #32
        (0xad81_0c02, last - 48, true),  // stp q2, q3, [x0, #32]!
        (0xad81_0c02, last - 40, true),
        (0xac81_0c02, last - 16, true),  // stp q2, q3, [x0], #32
        (0x6cc1_0c02, last - 8, false),  // ldp d2, d3, [x0], #16
        (0x6c81_0c02, last - 8, true),   // stp d2, d3, [x0], #16
        (0x3cc1_0c02, last - 24, false), // ldr q2, [x0, #16]!
        (0x3cc1_0402, last - 8, false),  // ldr q2, [x0], #16
        (0x3c81_0c02, last - 24, true),  // str q2, [x0, #16]!
        (0x3c81_0402, last - 8, true),   // str q2, [x0], #16
        // An element of a structure is the first one in the next page, or lies in both.
        (0x4cdf_0802, last - 32, false), // ld4 {v2.4s-v5.4s}, [x0], #64
        (0x4cdf_0802, last - 30, false),
        (0x4cdf_7402, last - 6, false), // ld1 {v2.8h}, [x0], #16
        (0x4cdf_7402, last - 7, false),
        (0x4dff_c802, last - 4, false), // ld2r {v2.4s-v3.4s}, [x0], #8
        (0x4dff_c802, last - 6, false),
        (0x0ddf_b002, last - 8, false), // ld3 {v2.s-v4.s}[1], [x0], #12
        (0x0ddf_b002, last - 9, false),
        (0x4c9f_0802, last - 32, true), // st4 {v2.4s-v5.4s}, [x0], #64
        (0x4c9f_0802, last - 30, true),
        (0x4c9f_ac02, last - 24, true), // st1 {v2.2d-v3.2d}, [x0], #32
        (0x4c9f_ac02, last - 20, true),
        (0x4dbf_8002, last - 4, true), // st2 {v2.s-v3.s}[2], [x0], #8
        (0x4dbf_8002, last - 5, true),
    ] {
        let mut machine = machine(&[raw]);
        set(&mut machine, "cpacr_el1", FPEN);
        machine.set_register(0, base);
        for register in 32..96 {
            machine.set_register(register, 0x0101_0101_0101_0101 * u64::from(register));
        }
        let before = machine.clone();
        let syndrome = 0x9600_0007 | u64::from(writes) << 6;
        assert_eq!(step(&mut machine), Some((syndrome, last)), "{raw:#x}");
        for register in (0..31).chain(32..96) {
            let values = (machine.register(register), before.register(register));
            assert_eq!(values.0, values.1, "register {register} after {raw:#x}");
        }
        assert_eq!(machine.differing(&before), [], "{raw:#x}");
    }
}

#[test]
fn an_access_that_fails_in_its_second_page_writes_nothing() {
    let last = PLACE + PAGE;
    for (raw, addr) in [(STR, last - 4), (STP, last - 8), (STP, last - 12)] {
        let mut machine = machine(&[raw]);
        assert!(machine.write(DATA + PAGE - 16, &[7; 16]));
        machine.set_register(0, addr);
        let before = machine.clone();
        assert_eq!(step(&mut machine), Some((0x9600_0047, last)), "{addr:#x}");
        assert_eq!(machine.differing(&before), [], "{addr:#x}");

        // With both of them it goes to two places.
        let mut machine = before;
        map(&mut machine, TABLES, last, OTHER | GOOD);
        machine.set_register(3, u64::MAX);
        let before = machine.clone();
        assert_eq!(step(&mut machine), None);
        let pages = machine.differing(&before);
        let pages: Vec<_> = pages.iter().map(|range| range.start).collect();
        assert_eq!(pages, [DATA, OTHER], "{addr:#x}");
        let mut again = machine.clone();
        put(&mut again, CODE, &[LDR]);
        again.set_pc(PROGRAM);
        again.set_register(2, 0);
        assert_eq!(step(&mut again), None);
        assert_eq!(again.register(2), machine.register(2));
    }
}

#[test]
fn the_top_byte_may_be_no_part_of_an_address() {
    const TAG: u64 = 0x5a << 56;
    // With and without translation: SCTLR_EL1, where the code is, and the data.
    for (sctlr, code, data) in [(M, PROGRAM, PLACE), (0, CODE, DATA)] {
        for (tcr, ignored) in [(SIZES, false), (SIZES | TBI1, false), (SIZES | TBI0, true)] {
            let mut machine = machine(&[LDR, BR]);
            assert!(machine.write(DATA, &7_u64.to_le_bytes()));
            set(&mut machine, "sctlr_el1", sctlr);
            set(&mut machine, "tcr_el1", tcr);
            if sctlr == 0 {
                set(&mut machine, "vbar_el1", VECTORS);
            }
            machine.set_pc(code);
            machine.set_register(0, TAG | data);
            // Its size, or no table for it.
            let status = if sctlr == 0 { 0 } else { 4 };
            let expected = (!ignored).then_some((0x9600_0000 | status, TAG | data));
            let mut second = machine.clone();
            assert_eq!(step(&mut machine), expected, "{tcr:#x}");
            assert_eq!(machine.register(2) == 7, ignored);
            // A branch forgets it.
            second.set_pc(code + 4);
            second.set_register(0, TAG | code);
            second.step().unwrap();
            assert_eq!(second.pc(), if ignored { code } else { TAG | code });
        }
    }
    // The upper half gets back what all its addresses begin with.
    let mut machine = machine(&[BR]);
    set(&mut machine, "tcr_el1", SIZES | TBI1);
    machine.set_register(0, KERNEL << 8 >> 8);
    machine.step().unwrap();
    assert_eq!(machine.pc(), KERNEL);
}

#[test]
fn an_address_can_be_asked_for() {
    const SHAREABLE: u64 = 0b11 << 8;
    let [read, write, read0, write0] = [0xd508_7800, 0xd508_7820, 0xd508_7840, 0xd508_7860];
    let normal = 0xff << 56 | DATA | 1 << 11;
    for (raw, value, sctlr, expected) in [
        (read, DATA | GOOD, C, normal),
        (write, DATA | SHAREABLE | GOOD, C, normal | 0b11 << 7),
        // Memory that nobody caches is shared by all.
        (
            read,
            DATA | DEVICE | SHAREABLE | GOOD,
            C,
            DATA | 1 << 11 | 0b10 << 7,
        ),
        (
            read,
            DATA | GOOD,
            0,
            0x44 << 56 | DATA | 1 << 11 | 0b10 << 7,
        ),
        // Faults: the status, and that there is one.
        (read0, DATA | GOOD, C, 1 << 11 | 0x0f << 1 | 1),
        (write, DATA | READ_ONLY | GOOD, C, 1 << 11 | 0x0f << 1 | 1),
        (write0, DATA | FOR_EL0 | 0b11, C, 1 << 11 | 0x0b << 1 | 1),
        (write0, DATA | FOR_EL0 | GOOD, C, normal),
        (read, 0, C, 1 << 11 | 0x07 << 1 | 1),
    ] {
        let mut machine = machine(&[raw]);
        map(&mut machine, TABLES, PLACE, value);
        machine.set_register(0, PLACE + 0x123);
        set(&mut machine, "sctlr_el1", M | sctlr);
        assert_eq!(step(&mut machine), None);
        assert_eq!(get(&machine, "par_el1"), expected, "{raw:#x} {value:#x}");
    }
    // Without its table there is no answer, but an abort.
    let mut machine = machine(&[read]);
    put(&mut machine, OTHER, &[read]);
    machine.set_pc(KERNEL + OTHER - RAM_BASE);
    set(&mut machine, "ttbr0_el1", 0x4800_0000);
    assert_eq!(step(&mut machine), Some((0x9600_0155, PLACE)));
    assert_eq!(get(&machine, "par_el1"), 0);
}

#[test]
fn a_block_of_zeros_is_stored() {
    let mut machine = at_el0(machine(&[ZVA]));
    assert!(machine.write(DATA, &[7; 192]));
    machine.set_register(0, PLACE + 0x7f);
    assert_eq!(step(&mut machine), None);
    let mut bytes = [0; 192];
    assert!(machine.read(DATA, &mut bytes));
    let expected: Vec<u8> = (0..192).map(|i| if i / 64 == 1 { 0 } else { 7 }).collect();
    assert_eq!(bytes[..], expected);
}

#[test]
fn a_device_answers_for_its_physical_address() {
    let mut machine = machine(&[LDR]);
    map(&mut machine, TABLES, PLACE, OUTSIDE | DEVICE | GOOD);
    machine.set_register(0, PLACE + 0x10);
    let wait = Wait::Answer {
        addr: OUTSIDE + 0x10,
        size: 8,
    };
    assert_eq!(machine.run(1), Stop::Waiting(wait));
    assert!(machine.send(Input::Answer(9)));
    let step = Step::take(&mut machine).unwrap();
    let access = step.accesses[0];
    assert_eq!((access.addr, access.virt), (OUTSIDE + 0x10, PLACE + 0x10));
    assert_eq!(machine.register(2), 9);
    // An error is an exception for the address that the program used.
    machine.set_pc(PROGRAM);
    assert!(machine.send(Input::BusError));
    assert_eq!(self::step(&mut machine), Some((0x9600_0010, PLACE + 0x10)));
}

#[test]
fn a_debugger_reads_by_the_addresses_of_the_program() {
    const HLT: u32 = 0xd45e_0000; // hlt #0xf000
    let mut machine = machine(&[HLT, HLT]);
    map(&mut machine, TABLES, PLACE + PAGE, OTHER | GOOD);
    assert!(machine.write(DATA + PAGE - 3, b"two"));
    assert!(machine.write(OTHER, b" pages\0"));
    machine.set_register(0, 4); // SYS_WRITE0
    machine.set_register(1, PLACE + PAGE - 3);
    machine.step().unwrap();
    assert_eq!(machine.take_output(), b"two pages");
    // What it cannot read is not printed.
    map(&mut machine, TABLES, PLACE + PAGE, 0);
    machine.step().unwrap();
    assert_eq!(machine.take_output(), b"");
}

#[test]
fn an_exclusive_store_needs_the_address_of_the_load() {
    const LDXR: u32 = 0xc85f_7c02; // ldxr x2, [x0]
    const BY_X0: u32 = 0xc803_7c02; // stxr w3, x2, [x0]
    const BY_X1: u32 = 0xc803_7c22; // stxr w3, x2, [x1]
    let start = |store, x1| {
        let mut machine = machine(&[LDXR, store]);
        map(&mut machine, TABLES, PLACE + PAGE, DATA | FOR_EL0 | GOOD);
        machine.set_register(1, x1);
        machine.step().unwrap();
        machine
    };
    for (store, addr, failed) in [
        (BY_X0, 0, 0),
        (BY_X1, PLACE, 0),
        // The same place in memory.
        (BY_X1, PLACE + PAGE, 1),
        // A store that fails anyway has no address to translate.
        (BY_X1, PLACE + 8 * PAGE, 1),
    ] {
        let mut machine = start(store, addr);
        assert_eq!(step(&mut machine), None);
        assert_eq!(machine.register(3), failed, "{addr:#x}");
    }
    // The address has become one of another place, or of none that can be written.
    for (value, expected, failed) in [
        (OTHER | GOOD, None, 1),
        (DATA | READ_ONLY | GOOD, Some((0x9600_004f, PLACE)), 0),
    ] {
        let mut machine = start(BY_X0, 0);
        map(&mut machine, TABLES, PLACE, value);
        let (memory, _) = (word(&machine, DATA), machine.set_register(3, 0));
        assert_eq!(step(&mut machine), expected);
        assert_eq!(
            (machine.register(3), word(&machine, DATA)),
            (failed, memory)
        );
    }
}

/// Whatever was remembered of the tables before.
#[test]
fn a_changed_entry_counts_for_the_next_access() {
    let start = || {
        let mut machine = machine(&[LDR, STR, LDR, STR]);
        assert!(machine.write(DATA, &1_u64.to_le_bytes()));
        assert!(machine.write(OTHER, &2_u64.to_le_bytes()));
        machine.run(2);
        machine
    };
    let at = entry(TABLES, PLACE);
    let moved = OTHER | GOOD;

    let mut machine = start();
    assert!(machine.write(at, &moved.to_le_bytes()));
    machine.step().unwrap();
    assert_eq!(machine.register(2), 2);
    machine.set_register(2, 3);
    machine.step().unwrap();
    assert_eq!((word(&machine, DATA), word(&machine, OTHER)), (1, 3));

    // The program does it itself, by another address of the table.
    let mut machine = start();
    machine.set_register(0, KERNEL + at - RAM_BASE);
    machine.set_register(2, moved);
    machine.set_pc(PROGRAM + 4);
    machine.step().unwrap();
    machine.set_register(0, PLACE);
    machine.step().unwrap();
    assert_eq!(machine.register(2), 2);

    // Each of these decides, too.
    for (name, value) in [
        ("ttbr0_el1", TABLES + 0x6000),
        ("tcr_el1", SIZES | EPD0),
        ("currentel", 0),
        ("sctlr_el1", 0),
    ] {
        let mut machine = start();
        map(&mut machine, TABLES, PLACE, DATA | GOOD);
        machine.set_pc(PROGRAM);
        machine.run(2);
        for (virt, value) in [(PROGRAM, CODE | GOOD), (PLACE, moved)] {
            map(&mut machine, TABLES + 0x6000, virt, value);
        }
        set(&mut machine, name, value);
        let mut fresh = machine.clone();
        assert_eq!(machine.run(1), fresh.run(1), "{name}");
        assert!(machine == fresh, "{name}");
        assert!(
            machine.pc() != PROGRAM + 12 || machine.register(2) == 2,
            "{name}"
        );
    }
}

/// The program changes them itself, after an access that has used the old value.
#[test]
fn a_register_that_the_program_writes_counts_for_the_next_access() {
    const MSR_MAIR: u32 = 0xd518_a201; // msr mair_el1, x1
    const MSR_TTBR1: u32 = 0xd518_2021; // msr ttbr1_el1, x1
    // Normal memory becomes Device memory, where everything has to be aligned.
    let mut machine = machine(&[LDR, MSR_MAIR, LDR]);
    machine.set_register(0, PLACE + 4);
    machine.set_register(1, 0);
    assert_eq!(step(&mut machine), None);
    assert_eq!(step(&mut machine), None);
    assert_eq!(step(&mut machine), Some((0x9600_0021, PLACE + 4)));

    // Another table for the upper half.
    let mut machine = self::machine(&[LDR, MSR_TTBR1, LDR]);
    let (tables, virt) = (TABLES + 0x6000, KERNEL + DATA - RAM_BASE);
    map(&mut machine, tables, virt, OTHER | GOOD);
    assert!(machine.write(OTHER, &2_u64.to_le_bytes()));
    machine.set_register(0, virt);
    machine.set_register(1, tables);
    machine.run(1);
    assert_eq!(machine.register(2), 0);
    machine.run(2);
    assert_eq!(machine.register(2), 2);
}

/// Each notices changes of the tables without the other.
#[test]
fn code_and_data_follow_their_own_tables() {
    let mut machine = machine(&[NOP, NOP]);
    assert!(machine.write(OTHER, &2_u64.to_le_bytes()));
    put(&mut machine, OTHER + 0x100, &[LDR, LDR]);
    machine.set_pc(KERNEL + OTHER + 0x100 - RAM_BASE);
    machine.step().unwrap();
    assert_eq!(machine.register(2), 0);
    map(&mut machine, TABLES, PLACE, OTHER | GOOD);
    machine.step().unwrap();
    assert_eq!(machine.register(2), 2);

    // Without any data the program goes on in another page.
    const MOV: u32 = 0xd280_00a3; // mov x3, #5
    let mut machine = self::machine(&[NOP, NOP]);
    put(&mut machine, OTHER, &[MOV, MOV]);
    machine.step().unwrap();
    assert!(machine.write(entry(TABLES, PROGRAM), &(OTHER | GOOD).to_le_bytes()));
    machine.step().unwrap();
    assert_eq!(machine.register(3), 5);
}

/// A page that was written often becomes one of code, and is written again.
#[test]
fn a_page_of_data_can_become_one_of_code() {
    const MOV: u32 = 0xd280_00a3; // mov x3, #5
    let mut machine = machine(&[STR, STR, BR, STR, BR]);
    map(&mut machine, TABLES, PLACE, DATA | GOOD);
    machine.set_register(2, u64::from(NOP) << 32 | u64::from(NOP));
    machine.run(4);
    assert_eq!(machine.pc(), PLACE + 4);
    machine.set_register(2, u64::from(MOV) << 32 | u64::from(MOV));
    machine.set_pc(PROGRAM + 12);
    machine.run(3);
    assert_eq!((machine.pc(), machine.register(3)), (PLACE + 4, 5));
}

#[test]
fn a_fork_can_change_a_page_table() {
    let mut machine = machine(&[LDR, LDR, NOP]);
    assert!(machine.write(OTHER, &2_u64.to_le_bytes()));
    let mut run = Execution::new(machine);
    assert_eq!(run.run(3), Stop::Limit);
    let mut fork = run.fork_at(1).unwrap();
    fork.edit(Edit::Memory {
        addr: entry(TABLES, PLACE),
        bytes: (OTHER | GOOD).to_le_bytes().to_vec(),
    })
    .unwrap();
    fork.run(1);
    assert_eq!(fork.machine().register(2), 2);
    // What it came from is as before.
    assert_eq!(run.recording().at(2).unwrap().register(2), 0);
    run.run(1);
    assert_eq!(run.machine().register(2), 0);
}

/// Stores go to pages of the machine's own, and a copy shares them.
#[test]
fn a_copy_does_not_change_with_the_machine() {
    let mut machine = machine(&[STR, LDR, 0x17ff_fffe]); // b str
    map(&mut machine, TABLES, PLACE + PAGE, OTHER | GOOD);
    machine.run(3);
    let snapshot = machine.snapshot();
    let expected = machine.clone();
    machine.set_register(0, PLACE + PAGE);
    machine.set_register(2, 5);
    machine.run(3);
    machine.set_register(0, PLACE);
    machine.run(3);
    assert!(snapshot.fork() == expected);
    assert_eq!((word(&machine, DATA), word(&machine, OTHER)), (5, 5));
    assert_eq!(machine.register(2), 5);
}

/// A program at EL0 calls a function, whose system call lets the kernel store `x2` in
/// memory of the program by another address.
fn system_call() -> Execution<Machine> {
    let mut machine = at_el0(machine(&[
        0x9400_0003, // bl 1f
        0x1400_0000, // b .
        NOP,
        0xa9bf_7bfd, // 1: stp x29, x30, [sp, #-16]!
        0x9100_03fd, // mov x29, sp
        0xd400_0001, // svc #0
        0xa8c1_7bfd, // ldp x29, x30, [sp], #16
        0xd65f_03c0, // ret
    ]));
    let handler = [
        0xa9bf_7bfd, // stp x29, x30, [sp, #-16]!
        0x9400_0003, // bl 1f
        0xa8c1_7bfd, // ldp x29, x30, [sp], #16
        ERET,
        0xf900_0022, // 1: str x2, [x1]
        0xd65f_03c0, // ret
    ];
    put(&mut machine, VECTORS + 0x400, &handler);
    machine.set_register(1, KERNEL + DATA - RAM_BASE + 0x40);
    let mut run = Execution::new(machine);
    assert_eq!(run.run(20), Stop::Limit);
    assert_eq!(run.machine().pc(), PROGRAM + 4);
    run
}

#[test]
fn the_calls_of_a_program_go_on_after_a_system_call() {
    let run = system_call();
    let symbols = Arc::new(Symbols::default());
    let trace = Trace::new(run.recording(), 0..20, symbols.clone()).unwrap();
    let kernel = KERNEL + VECTORS - RAM_BASE + 0x400;
    let function = PROGRAM + 12;
    // Position, and the functions with whether an exception entered them.
    for (position, expected) in [
        (0, &[(PROGRAM, false)][..]),
        (3, &[(PROGRAM, false), (function, false)]),
        (4, &[(PROGRAM, false), (function, false), (kernel, true)]),
        (
            6,
            &[
                (PROGRAM, false),
                (function, false),
                (kernel, true),
                (kernel + 16, false),
            ],
        ),
        (8, &[(PROGRAM, false), (function, false), (kernel, true)]),
        (10, &[(PROGRAM, false), (function, false)]),
        (12, &[(PROGRAM, false)]),
    ] {
        let found = trace.call_stack(position);
        let shown: Vec<_> = found.iter().map(|f| (f.func, f.trap)).collect();
        assert_eq!(shown, expected, "{position}");
        // The same without an index.
        let searched = run.recording().call_stack(position, &symbols).unwrap();
        let shown: Vec<_> = searched.iter().map(|f| (f.func, f.trap)).collect();
        assert_eq!(shown, expected, "{position}");
    }
}

#[test]
fn a_write_by_another_address_is_found() {
    let run = system_call();
    let place = Location::Memory {
        addr: DATA + 0x40,
        size: 8,
    };
    // As the debugger does with an address of the program.
    let addr = run.machine().translate_of(0, PLACE + 0x40).unwrap();
    assert_eq!(addr, DATA + 0x40);
    let store = 6;
    let last = run.recording().last_write(place, 20);
    assert_eq!(last, Some(WrittenBy::Step(store)));
    let trace = Trace::new(run.recording(), 0..20, Arc::default()).unwrap();
    assert_eq!(trace.last_write(place, 20), last);
    let access = trace.step(store).unwrap().accesses[0];
    let kernel = KERNEL + DATA - RAM_BASE + 0x40;
    assert_eq!((access.addr, access.virt), (DATA + 0x40, kernel));
    // The tables are read for it, which is not an access.
    assert_eq!(trace.step(store).unwrap().accesses.len(), 1);
    assert_eq!(trace.origin(place, 20)[0].via, Via::Copy);
    let watch = Breakpoints {
        watches: vec![Watch {
            addr,
            size: 8,
            accesses: Accesses::Writes,
        }],
        ..Breakpoints::default()
    };
    let hit = run.recording().last_hit(20, &watch).unwrap();
    assert_eq!(hit.step, store);
}

#[test]
fn an_address_is_what_it_is_for_who_is_running() {
    let mut machine = machine(&[NOP]);
    map(&mut machine, TABLES, PLACE + PAGE, OTHER | PXN | 0b11);
    let page = |machine: &Machine, addr| {
        let page = machine.page_of(0, addr);
        page.map(|page| (page.addr, page.user))
    };
    for el in [0, 1] {
        set(&mut machine, "currentel", el << 2);
        let kernel = KERNEL + 0x4010;
        assert_eq!(machine.translate_of(0, PLACE + 8), Some(DATA + 8));
        assert_eq!(
            machine.translate_of(0, kernel),
            (el == 1).then_some(DATA + 0x10)
        );
        assert_eq!(page(&machine, kernel), Some((DATA + 0x10, false)));
        assert_eq!(page(&machine, PROGRAM), Some((CODE, true)));
        // A page that nobody has used yet: only its access is a fault.
        assert_eq!(machine.translate_of(0, PLACE + PAGE), None);
        assert_eq!(page(&machine, PLACE + PAGE), Some((OTHER, true)));
        assert_eq!(page(&machine, PLACE + 2 * PAGE), None);
    }
    assert_eq!(machine.address_space_of(0), Some(TABLES));
    set(&mut machine, "sctlr_el1", 0);
    assert_eq!(machine.address_space_of(0), None);
    assert_eq!(page(&machine, DATA), Some((DATA, false)));
}

#[test]
fn a_program_has_names_only_in_its_own_address_space() {
    const FILE: &[u8] = include_bytes!("aarch64-programs/calls.elf");
    let program = Program::load("calls", FILE).unwrap();
    let start = program.symbols.find("_start").unwrap().addr;
    let base = start & !0xfff;
    let offset = PROGRAM.wrapping_sub(base);
    let mut machine = machine(&[]);
    for segment in &program.segments {
        for (addr, byte) in (segment.addr..).zip(&segment.data) {
            assert!(machine.write(CODE + 0x1_8000 + addr - base, &[*byte]));
        }
    }
    let other = TABLES + 0x6000;
    for page in (0..0x4000).step_by(PAGE as usize) {
        let copy = CODE + 0x1_8000 + page;
        map(&mut machine, TABLES, PROGRAM + page, copy | FOR_EL0 | GOOD);
        map(&mut machine, other, PROGRAM + page, OTHER | FOR_EL0 | GOOD);
    }
    let mut symbols = Symbols::clone(&program.symbols);
    symbols.add_program("calls", FILE, offset).unwrap();
    // Names for a computer that this one is not.
    let monitor = include_bytes!("../../../studio/demo/monitor.elf");
    assert!(symbols.add_program("monitor", monitor, 0).is_err());
    assert!(symbols.add(monitor, 0).is_err());
    let start = start.wrapping_add(offset);
    for (space, el, name) in [
        (TABLES, 0, Some("_start")),
        (TABLES, 1, Some("_start")),
        (other, 0, None),
        (other, 1, None),
        (TABLES, 0, Some("_start")),
    ] {
        set(&mut machine, "ttbr0_el1", space);
        set(&mut machine, "currentel", el << 2);
        let scope = symbols.scope(&machine, 0);
        assert_eq!(scope.label(start).as_deref(), name, "{space:#x} EL{el}");
    }
}
