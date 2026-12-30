//! Random programs, made so that most of their instructions complete.

use crate::{Model, random::Random};
use lemu::aarch64::inst::{Exception, Inst, Mode, Op, TABLE};

/// Where a program is loaded, out of the way of what QEMU puts into RAM.
pub const BASE: u64 = 0x4020_0000;
// Where its parts are, from there on.
/// Values that instructions load for system registers.
const POOL: u64 = 0x800;
const POOL_SIZE: u64 = 0x800;
pub const CODE: u64 = 0x1000;
pub const CODE_SIZE: u64 = 0x2000;
const DATA: u64 = 0x3000;
const DATA_SIZE: u64 = 0x2000;
pub const SIZE: usize = 0x5000;

/// Registers that usually point into the data. Number 31 is the stack pointer.
const POINTERS: [u32; 5] = [19, 20, 21, 22, 31];
/// Those that hold small multiples of 16.
const OFFSETS: [u32; 2] = [23, 24];
/// Those that usually point into the code.
const TARGETS: [u32; 2] = [25, 26];

/// The number of a system register, or of an operation, in an instruction.
const fn number(op0: u16, op1: u16, crn: u16, crm: u16, op2: u16) -> u16 {
    op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2
}

pub const IL: u16 = 0;
pub const SPSR: u16 = number(3, 0, 4, 0, 0);
pub const VBAR: u16 = number(3, 0, 12, 0, 0);
pub const NZCV: u16 = number(3, 3, 4, 2, 0);
pub const DAIF: u16 = number(3, 3, 4, 2, 1);
pub const SPSEL: u16 = number(3, 0, 4, 2, 0);
pub const CURRENT_EL: u16 = number(3, 0, 4, 2, 2);
pub const SCTLR: u16 = number(3, 0, 1, 0, 0);
/// An operation, not a register.
pub const DC_ZVA: u16 = number(1, 3, 7, 4, 1);
const ELR: u16 = number(3, 0, 4, 0, 1);
const ESR: u16 = number(3, 0, 5, 2, 0);

/// A system register that programs use.
pub struct Control {
    number: u16,
    /// The bits that do not depend on the model of the processor.
    pub comparable: u64,
    /// Whether both machines do the same with a value.
    pub valid: fn(u64) -> bool,
    /// A random valid value, if programs write the register.
    value: Option<fn(&mut Random) -> u64>,
}

/// Bits of `SCTLR_EL1`: those that have an effect or are kept, and those that are
/// always 1.
const SCTLR_BITS: u64 = 1 << 26 | 0xd << 16 | 0x3 << 14 | 1 << 12 | 1 << 9 | 0x1e;
const SCTLR_ONES: u64 = 0x30d0_0980;
const SPSR_BITS: u64 = 0xf030_03cf;
/// Without those that take the top byte out of an address, TBI0 and TBI1. They
/// would have an effect although nothing is translated, and our machine only
/// stores this register.
const TCR_BITS: u64 = 0x17_ffff_ffbf;

const fn storage(number: u16) -> Control {
    Control {
        number,
        comparable: u64::MAX,
        valid: |_| true,
        value: Some(|random| random.value()),
    }
}

/// One whose value belongs to a model.
const fn identity(number: u16) -> Control {
    Control {
        number,
        comparable: 0,
        valid: |_| true,
        value: None,
    }
}

const CONTROLS: &[Control] = &[
    Control {
        number: SPSR,
        comparable: SPSR_BITS,
        // A return to EL0 in AArch32 is legal for QEMU.
        valid: |value| value & !SPSR_BITS == 0,
        value: Some(random_state),
    },
    Control {
        number: VBAR,
        comparable: u64::MAX,
        valid: |value| {
            let offset = value.wrapping_sub(BASE + CODE);
            offset < CODE_SIZE && offset % 0x800 == 0
        },
        value: Some(|random| BASE + CODE + 0x800 * random.below(CODE_SIZE / 0x800)),
    },
    Control {
        number: SCTLR,
        comparable: SCTLR_BITS,
        valid: |value| value & !SCTLR_BITS == SCTLR_ONES,
        value: Some(|random| {
            // Alignment is seldom checked where that is a choice.
            let checks = if random.one_in(4) { 0x1a } else { 0 };
            random.next() & (SCTLR_BITS & !0x1a | checks) | SCTLR_ONES
        }),
    },
    Control {
        number: number(3, 0, 1, 0, 2), // CPACR_EL1
        comparable: 3 << 20,
        valid: |value| value & !(3 << 20) == 0,
        value: Some(|random| random.below(4) << 20),
    },
    Control {
        number: number(3, 0, 2, 0, 0), // TTBR0_EL1
        comparable: u64::MAX,
        valid: |value| value & 1 == 0,
        value: Some(|random| random.value() & !1),
    },
    Control {
        number: number(3, 0, 2, 0, 1), // TTBR1_EL1
        comparable: u64::MAX,
        valid: |value| value & 1 == 0,
        value: Some(|random| random.value() & !1),
    },
    Control {
        number: number(3, 0, 2, 0, 2), // TCR_EL1
        comparable: u64::MAX,
        valid: |value| value & !TCR_BITS == 0,
        value: Some(|random| random.next() & TCR_BITS),
    },
    Control {
        number: ELR,
        comparable: u64::MAX,
        valid: |_| true,
        value: Some(some_code),
    },
    Control {
        number: ESR,
        comparable: u64::MAX,
        valid: |value| value >> 32 == 0,
        value: Some(|random| random.next() & 0xffff_ffff),
    },
    Control {
        number: number(3, 0, 13, 0, 1), // CONTEXTIDR_EL1
        comparable: u64::MAX,
        valid: |value| value >> 32 == 0,
        value: Some(|random| random.next() & 0xffff_ffff),
    },
    storage(number(3, 0, 4, 1, 0)),  // SP_EL0
    storage(number(3, 0, 6, 0, 0)),  // FAR_EL1
    storage(number(3, 0, 7, 4, 0)),  // PAR_EL1
    storage(number(3, 0, 10, 2, 0)), // MAIR_EL1
    storage(number(3, 0, 13, 0, 4)), // TPIDR_EL1
    storage(number(3, 3, 13, 0, 2)), // TPIDR_EL0
    storage(number(3, 3, 13, 0, 3)), // TPIDRRO_EL0
    storage(NZCV),
    storage(DAIF),
    storage(SPSEL),
    // UNDEFINED at EL1, as it is for the present stack pointer.
    storage(number(3, 4, 4, 1, 0)), // SP_EL1
    storage(CURRENT_EL),
    storage(number(3, 0, 5, 1, 0)),  // AFSR0_EL1
    storage(number(3, 0, 5, 1, 1)),  // AFSR1_EL1
    storage(number(3, 0, 10, 3, 0)), // AMAIR_EL1
    Control {
        number: number(3, 3, 0, 0, 7), // DCZID_EL0
        value: None,
        ..storage(0)
    },
    Control {
        number: number(3, 2, 0, 0, 0), // CSSELR_EL1
        comparable: u64::MAX,
        valid: |value| value < 16,
        value: Some(|random| random.below(16)),
    },
    identity(number(3, 0, 1, 0, 1)), // ACTLR_EL1
    identity(number(3, 1, 0, 0, 0)), // CCSIDR_EL1
    identity(number(3, 1, 0, 0, 1)), // CLIDR_EL1
    identity(number(3, 3, 0, 0, 1)), // CTR_EL0
];

/// What is known about a system register.
pub fn control(wanted: u16) -> Option<&'static Control> {
    static IDENTIFICATION: Control = identity(0);
    let identifies = wanted & !63 == number(3, 0, 0, 0, 0);
    let known = CONTROLS.iter().find(|control| control.number == wanted);
    known.or(identifies.then_some(&IDENTIFICATION))
}

/// Operations of `SYS`, among them some of EL2 and EL3. `AT` is not there.
const OPERATIONS: &[u16] = &[
    number(1, 0, 7, 1, 0),  // IC IALLUIS
    number(1, 0, 7, 5, 0),  // IC IALLU
    number(1, 0, 7, 6, 1),  // DC IVAC
    number(1, 0, 7, 6, 2),  // DC ISW
    number(1, 0, 7, 10, 2), // DC CSW
    number(1, 0, 7, 14, 2), // DC CISW
    DC_ZVA,
    number(1, 3, 7, 5, 1),  // IC IVAU
    number(1, 3, 7, 10, 1), // DC CVAC
    number(1, 3, 7, 11, 1), // DC CVAU
    number(1, 3, 7, 14, 1), // DC CIVAC
    number(1, 0, 8, 3, 0),  // TLBI VMALLE1IS
    number(1, 0, 8, 3, 1),
    number(1, 0, 8, 3, 2),
    number(1, 0, 8, 3, 3),
    number(1, 0, 8, 3, 5),
    number(1, 0, 8, 3, 7),
    number(1, 0, 8, 7, 0), // TLBI VMALLE1
    number(1, 0, 8, 7, 1),
    number(1, 0, 8, 7, 2),
    number(1, 0, 8, 7, 3),
    number(1, 0, 8, 7, 5),
    number(1, 0, 8, 7, 7),
    number(1, 4, 8, 7, 0), // TLBI ALLE2
    number(1, 6, 8, 7, 0), // TLBI ALLE3
    number(1, 0, 8, 7, 4), // nothing
    number(1, 0, 9, 0, 0), // nothing
];

/// Parts of PSTATE that `MSR` with an immediate can write, or that do not exist.
const STATES: &[u32] = &[0o05, 0o36, 0o37, 0o06, 0o30];

pub fn some_code(random: &mut Random) -> u64 {
    BASE + CODE + (random.below(CODE_SIZE - 0x100) & !3)
}

fn some_data(random: &mut Random) -> u64 {
    BASE + DATA + 0x400 + (random.below(DATA_SIZE - 0x800) & !15)
}

/// A value for `SPSR_EL1`, mostly one that a return can use.
fn random_state(random: &mut Random) -> u64 {
    let mode = random.pick(&[0, 0, 0, 0, 0, 4, 5, 5, 5, 9, 1, 13, 7]);
    let illegal = if random.one_in(16) { 1 << 20 } else { 0 };
    random.next() & 0xf020_03c0 | illegal | mode
}

/// Whether the architecture leaves open what the instruction does: it is
/// CONSTRAINED UNPREDICTABLE.
fn is_unpredictable(raw: u32, inst: &Inst) -> bool {
    let Inst { rd, rn, rm, ra, .. } = *inst;
    // Bits that should be 1, where other instructions have a register.
    let (no_status, no_second) = (raw >> 16 & 31 != 31, raw >> 10 & 31 != 31);
    let base = |mode| matches!(mode, Mode::Before | Mode::After) && rn != 31;
    match inst.op {
        Op::Load { mode, .. } | Op::Store { mode, .. } => base(mode) && rn == rd,
        Op::LoadPair { mode, .. } => rd == ra || base(mode) && (rn == rd || rn == ra),
        Op::StorePair { mode, .. } => base(mode) && (rn == rd || rn == ra),
        Op::LoadExclusive { pair: true, .. } => no_status || rd == ra,
        Op::LoadExclusive { .. } | Op::LoadAcquire { .. } | Op::StoreRelease { .. } => {
            no_status || no_second
        }
        Op::StoreExclusive { pair, .. } => {
            let second = if pair { rm == ra } else { no_second };
            second || rm == rd || rm == rn && rn != 31
        }
        Op::MultiplyHigh { .. } => no_second,
        _ => false,
    }
}

/// Whether both machines are supposed to do the same with an instruction.
pub fn is_comparable(model: Model, raw: u32) -> bool {
    let Some(inst) = Inst::decode(raw) else {
        // Floating point, vectors and what has bits 28:25 = 0b0010, which later
        // versions use. QEMU's Cortex-A76 has more instructions than these.
        let group = raw >> 25 & 15;
        return model == Model::A57 && group & 7 != 7 && group & 0b0110 != 0b0110 && group != 2;
    };
    let number = inst.imm as u16;
    match inst.op {
        // QEMU answers it as firmware.
        Op::Exception(Exception::Hvc) => false,
        // A sleeping QEMU does not answer: WFE and WFI. After YIELD it executes the
        // next instruction in the same step.
        Op::Hint => !matches!(inst.imm, 1..=3),
        Op::ReadControl => control(number).is_some(),
        Op::WriteControl => control(number).is_some_and(|control| {
            // Whoever writes an identification register finds none.
            control.value.is_some() || number & !63 == self::number(3, 0, 0, 0, 0)
        }),
        Op::System => OPERATIONS.contains(&number),
        Op::SystemResult => model == Model::A57,
        Op::SetState => STATES.contains(&inst.amount.into()),
        Op::Atomic { .. } | Op::CompareSwap { .. } => model == Model::A76,
        _ => !is_unpredictable(raw, &inst),
    }
}

/// `SP_EL1`, the system registers that begin with random values, `SPSR_EL1` and
/// `ELR_EL1`, and `ERET`.
pub const WORDS_OF_SETUP: usize = 2 + 2 * STARTING.len() + 1;
const STARTING: [u16; 8] = [
    SCTLR,
    VBAR,
    number(3, 0, 4, 1, 0),
    number(3, 0, 13, 0, 4),
    number(3, 3, 13, 0, 2),
    number(3, 0, 2, 0, 0),
    SPSR,
    ELR,
];

pub struct Program {
    pub image: Vec<u8>,
    /// What the registers have after the start of the program.
    pub general: [u64; 32],
}

struct Writer<'a> {
    model: Model,
    random: &'a mut Random,
    image: Vec<u8>,
    /// Bytes of the pool that are taken.
    pool: u64,
}

fn ldr_literal(register: u32, from: u64, to: u64) -> u32 {
    let distance = to.wrapping_sub(from) as u32 >> 2 & 0x7_ffff;
    0x5800_0000 | distance << 5 | register
}

fn msr(control: u16, register: u32) -> u32 {
    0xd500_0000 | u32::from(control) << 5 | register
}

impl Writer<'_> {
    fn put(&mut self, at: u64, bytes: &[u8]) {
        self.image[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
    }

    /// Puts a number into the pool, where it may replace another one.
    fn literal(&mut self, value: u64) -> u64 {
        let at = POOL + self.pool % POOL_SIZE;
        self.pool += 8;
        self.put(at, &value.to_le_bytes());
        at
    }

    /// Loads a valid value into a system register.
    fn write_control(&mut self, at: u64, number: u16, value: u64) -> [u32; 2] {
        let from = self.literal(value);
        [ldr_literal(17, at, from), msr(number, 17)]
    }

    fn instruction(&mut self) -> u32 {
        loop {
            let raw = self.any_instruction();
            if is_comparable(self.model, raw) {
                return raw;
            }
        }
    }

    fn any_instruction(&mut self) -> u32 {
        let random = &mut *self.random;
        let noise = random.next() as u32;
        if random.one_in(40) {
            return noise;
        }
        let row = random.pick(&TABLE.iter().collect::<Vec<_>>());
        // Most programs should not only consist of exceptions.
        if matches!(row.op, Op::Exception(_)) && !random.one_in(4) {
            return self.any_instruction();
        }
        let mut raw = noise & !row.mask | row.bits;
        if random.one_in(24) {
            return raw;
        }
        let mut put = |at: u32, width: u32, value: u32| {
            let field = ((1 << width) - 1) << at & !row.mask;
            raw = raw & !field | value << at & field;
        };
        let (rd, rt2) = (noise & 31, noise >> 10 & 31);
        let is_special = |register: u32| {
            register == 31 && !matches!(row.op, Op::Alu { flags: true, .. })
                || POINTERS[..4].contains(&register)
                || OFFSETS.contains(&register)
                || TARGETS.contains(&register)
        };
        let plain = |register: u32| {
            if is_special(register) {
                register & 15
            } else {
                register
            }
        };
        let loads = matches!(
            row.op,
            Op::LoadPair { .. } | Op::LoadExclusive { pair: true, .. }
        );
        let reads_only = matches!(
            row.op,
            Op::Store { .. }
                | Op::StorePair { .. }
                | Op::StoreRelease { .. }
                | Op::StoreExclusive { .. }
                | Op::CompareSwap { .. }
                | Op::Prefetch
                | Op::BranchOnZero { .. }
                | Op::BranchOnBit { .. }
                | Op::CompareIf { .. }
                | Op::WriteControl
                | Op::System
        );
        let destination = row.mask & 31 == 0 && !reads_only;
        if destination {
            put(0, 5, plain(rd));
        }
        if loads {
            put(10, 5, plain(rt2));
        }
        let pointer = random.pick(&POINTERS);
        let mut memory = |mode: Mode, size: u8, scaled: bool, pair: bool| {
            if mode == Mode::Literal {
                put(5, 19, (random.below(64) as u32).wrapping_sub(16));
                return;
            }
            put(5, 5, pointer);
            // The stack pointer stays a multiple of 16.
            let size = u32::from(size);
            let unit = if pointer == 31 { 16 / size } else { 1 };
            let small = random.below(32) as u32;
            match mode {
                Mode::Indexed => {
                    put(16, 5, random.pick(&OFFSETS));
                    // Mostly with all bits, or a sign.
                    put(13, 3, random.pick(&[3, 3, 6, 7, 2]));
                }
                _ if pair => put(15, 7, small.wrapping_sub(16) & !(unit - 1)),
                _ if scaled => put(10, 12, small),
                _ => {
                    let unit = unit * size;
                    put(12, 9, small.wrapping_sub(16).wrapping_mul(8) & !(unit - 1));
                }
            }
        };
        let scaled = row.format == lemu::aarch64::inst::Format::Scaled;
        match row.op {
            Op::Load { size, mode, .. } | Op::Store { size, mode, .. } => {
                memory(mode, size, scaled, false);
            }
            Op::LoadPair { size, mode, .. } | Op::StorePair { size, mode } => {
                memory(mode, size, false, true);
            }
            Op::LoadAcquire { .. } | Op::StoreRelease { .. } => {
                put(5, 5, pointer);
                // Fields without an operand.
                put(16, 5, 31);
                put(10, 5, 31);
            }
            Op::LoadExclusive { pair, .. } => {
                put(5, 5, pointer);
                put(16, 5, 31);
                if !pair {
                    put(10, 5, 31);
                }
            }
            Op::StoreExclusive { pair, .. } => {
                put(5, 5, pointer);
                put(16, 5, plain(noise >> 16 & 31));
                if !pair {
                    put(10, 5, 31);
                }
            }
            Op::CompareSwap { pair, .. } => {
                put(5, 5, pointer);
                let expected = plain(noise >> 16 & 31);
                put(16, 5, if pair { expected & 14 } else { expected });
                if pair {
                    put(0, 1, 0);
                }
            }
            Op::Atomic { .. } => put(5, 5, pointer),
            Op::MultiplyHigh { .. } => put(10, 5, 31),
            Op::Branch { .. } => put(0, 26, (random.below(64) as u32).wrapping_sub(16)),
            Op::BranchIf | Op::BranchOnZero { .. } => {
                put(5, 19, (random.below(64) as u32).wrapping_sub(16));
            }
            Op::BranchOnBit { .. } => put(5, 14, (random.below(64) as u32).wrapping_sub(16)),
            Op::BranchRegister(_) => put(5, 5, random.pick(&[25, 26, 30])),
            Op::SetState => {
                let part = random.pick(STATES);
                put(16, 3, part >> 3);
                put(5, 3, part & 7);
            }
            Op::System => {
                put(5, 16, random.pick(OPERATIONS).into());
                put(0, 5, pointer);
            }
            Op::ReadControl | Op::WriteControl => {
                let control = random.pick(&CONTROLS.iter().collect::<Vec<_>>());
                let other = number(3, 0, 0, random.below(8) as u16, random.below(8) as u16);
                let writes = row.op == Op::WriteControl;
                let number = if random.one_in(6) {
                    other
                } else {
                    control.number
                };
                put(5, 16, number.into());
                if writes {
                    put(0, 5, noise & 15);
                }
            }
            _ => {}
        }
        raw
    }

    /// Instructions for `at` that do something together which random ones seldom
    /// do.
    fn group(&mut self, at: u64) -> Vec<u32> {
        let random = &mut *self.random;
        let pointer = random.pick(&POINTERS);
        let register = |random: &mut Random| random.below(16) as u32;
        match random.below(6) {
            // Change what the processor does.
            0 | 1 => {
                let writable = CONTROLS.iter().filter(|control| control.value.is_some());
                let control = random.pick(&writable.collect::<Vec<_>>());
                let control = if random.one_in(3) {
                    super::control(random.pick(&[SCTLR, VBAR, SPSR])).unwrap()
                } else {
                    control
                };
                let value = control.value.unwrap()(random);
                self.write_control(at, control.number, value).to_vec()
            }
            // Return from an exception, usually to another level.
            2 | 3 => {
                let (state, target) = (random_state(random), some_code(random));
                let target = if random.one_in(16) {
                    target | 2
                } else {
                    target
                };
                let mut code = self.write_control(at, SPSR, state).to_vec();
                code.extend(self.write_control(at + 8, ELR, target));
                code.push(0xd69f_03e0);
                code
            }
            // Exclusive accesses that belong together.
            4 => {
                let size = random.below(4) as u32;
                let pair = if size >= 2 && random.one_in(3) {
                    1 << 21
                } else {
                    0
                };
                let ordered = (random.next() as u32 & 1) << 15;
                let access = size << 30 | pair | ordered | pointer << 5 | 0x0800_0000;
                let second = if pair != 0 { 14 } else { 31 };
                let (loaded, stored) = (register(random) % 14, register(random) % 14);
                let load = access | 1 << 22 | 31 << 16 | second << 10 | loaded;
                let store = access | 15 << 16 | second << 10 | stored;
                let mut code = vec![load];
                if random.one_in(3) {
                    code.push(self.instruction());
                }
                code.push(store);
                code
            }
            // Change an instruction, and execute it again. Before it was changed it
            // has usually been executed.
            _ => {
                let raw = self.instruction();
                let from = self.literal(raw.into());
                let behind = 1 + self.random.below(12) as u32;
                let back = |words: u32| (behind + words).wrapping_neg();
                vec![
                    ldr_literal(17, at, from),
                    // adr x18, at - 4 * behind
                    0x1000_0000 | (back(1) & 0x7_ffff) << 5 | 18,
                    // str w17, [x18]
                    0xb900_0000 | 18 << 5 | 17,
                    // b at - 4 * behind
                    0x1400_0000 | back(3) & 0x3ff_ffff,
                ]
            }
        }
    }
}

impl Program {
    /// A program for a machine after a reset. It starts at its first word, sets up
    /// system registers, and enters random code at EL0 or EL1.
    pub fn new(model: Model, random: &mut Random) -> Self {
        let mut writer = Writer {
            model,
            random,
            image: vec![0; SIZE],
            pool: 0,
        };
        let mut start = vec![
            ldr_literal(1, 0, 0x100),
            0x9100_003f, // mov sp, x1
        ];
        let stack = some_data(writer.random);
        writer.put(0x100, &stack.to_le_bytes());
        for (i, number) in (1..).zip(STARTING) {
            let control = control(number).unwrap();
            let mut value = control.value.unwrap()(writer.random);
            match number {
                SPSR => value = value & !0x10_000f | writer.random.pick(&[0, 0, 4, 5, 5]),
                _ if number == self::number(3, 0, 4, 1, 0) => value = some_data(writer.random),
                _ => {}
            }
            let slot = 0x100 + 8 * i;
            writer.put(slot, &value.to_le_bytes());
            let at = 4 * start.len() as u64;
            start.extend([ldr_literal(1, at, slot), msr(number, 1)]);
        }
        start.push(0xd69f_03e0); // eret
        assert_eq!(start.len(), WORDS_OF_SETUP);
        let start: Vec<u8> = start.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        writer.put(0, &start);

        let mut at = CODE;
        while at < CODE + CODE_SIZE {
            let code = if writer.random.one_in(16) && at + 24 <= CODE + CODE_SIZE {
                writer.group(at)
            } else {
                vec![writer.instruction()]
            };
            for raw in code {
                writer.put(at, &raw.to_le_bytes());
                at += 4;
            }
        }
        for at in (0..DATA_SIZE).step_by(8) {
            let value = writer.random.value();
            writer.put(DATA + at, &value.to_le_bytes());
        }
        let Writer { random, image, .. } = writer;
        let general = std::array::from_fn(|i| match i as u32 {
            19..=22 | 31 if !random.one_in(32) => some_data(random),
            23 | 24 => (16 * random.below(32)).wrapping_sub(256),
            25 | 26 | 30 => some_code(random) | if random.one_in(12) { 2 } else { 0 },
            _ => match random.below(8) {
                0 => some_data(random),
                1 => some_code(random),
                _ => random.value(),
            },
        });
        Self { image, general }
    }
}
