//! Random programs, made so that most of their instructions complete.

use crate::{
    numbers::random_half,
    random::Random,
    space::{Space, translated},
};
use lemu::aarch64::{
    Machine,
    inst::{Arithmetic, Exception, Float, Format, Inst, Mode, Op, Structure, TABLE, Vector},
};

/// Where a program is loaded, out of the way of what QEMU puts into RAM.
pub const BASE: u64 = 0x4020_0000;
// Where its parts are, from there on.
/// Values that instructions load for system registers.
const POOL: u64 = 0x800;
const POOL_SIZE: u64 = 0x800;
pub const CODE: u64 = 0x1000;
pub const CODE_SIZE: u64 = 0x2000;
pub const DATA: u64 = 0x3000;
pub const DATA_SIZE: u64 = 0x2000;
/// Page tables, one page behind the data.
pub const TABLES: u64 = 0x6000;
pub const SIZE: usize = 0x10000;

/// The model of QEMU's processor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// Armv8.0 without LSE.
    A57,
    /// Armv8.2 with it. Programs have nothing of what else it has.
    A76,
}

impl Model {
    pub fn name(self) -> &'static str {
        match self {
            Self::A57 => "cortex-a57",
            Self::A76 => "cortex-a76",
        }
    }
}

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
pub const CPACR: u16 = number(3, 0, 1, 0, 2);
pub const FPCR: u16 = number(3, 3, 4, 4, 0);
pub const FPSR: u16 = number(3, 3, 4, 4, 1);
/// An operation, not a register.
pub const DC_ZVA: u16 = number(1, 3, 7, 4, 1);
/// `AT S1E1R`, before `S1E1W`, `S1E0R` and `S1E0W`.
pub const AT: u16 = number(1, 0, 7, 8, 0);
pub const PAR: u16 = number(3, 0, 7, 4, 0);
pub const TTBR0: u16 = number(3, 0, 2, 0, 0);
pub const TTBR1: u16 = number(3, 0, 2, 0, 1);
pub const TCR: u16 = number(3, 0, 2, 0, 2);
pub const MAIR: u16 = number(3, 0, 10, 2, 0);
/// What a translation depends on besides the tables.
pub const TRANSLATION: [u16; 5] = [TTBR0, TTBR1, TCR, MAIR, SCTLR];
const SP_EL0: u16 = number(3, 0, 4, 1, 0);
pub const ELR: u16 = number(3, 0, 4, 0, 1);
const ESR: u16 = number(3, 0, 5, 2, 0);

/// A system register that programs use.
pub struct Control {
    number: u16,
    /// The bits that do not depend on the model of the processor.
    pub comparable: u64,
    /// Whether both machines do the same with a value.
    pub valid: fn(&Space, u64) -> bool,
    /// A random valid value, if programs write the register.
    value: Option<fn(&Space, &mut Random) -> u64>,
}

/// Bits of `SCTLR_EL1`: those that have an effect or are kept, and those that are
/// always 1.
const SCTLR_BITS: u64 = 1 << 26 | 0xd << 16 | 0x3 << 14 | 1 << 12 | 1 << 9 | 0x1f;
const SCTLR_ONES: u64 = 0x30d0_0980;
const SPSR_BITS: u64 = 0xf030_03cf;
const TCR_BITS: u64 = 0x77_ffff_ffbf;
/// The bits of `FPCR` and `FPSR` that Armv8.0 has without AArch32: AHP, DN, FZ and RMode;
/// QC, IDC, IXC, UFC, OFC, DZC and IOC.
pub const FPCR_BITS: u64 = 0x1f << 22;
pub const FPSR_BITS: u64 = 1 << 27 | 1 << 7 | 0x1f;
/// `PAR_EL1` without NS, which is UNKNOWN in Non-secure state, and a bit that is
/// IMPLEMENTATION DEFINED.
const PAR_BITS: u64 = !(3 << 9);

const fn storage(number: u16) -> Control {
    Control {
        number,
        comparable: u64::MAX,
        valid: |_, _| true,
        value: Some(|_, random| random.value()),
    }
}

/// One whose value belongs to a model.
const fn identity(number: u16) -> Control {
    Control {
        number,
        comparable: 0,
        valid: |_, _| true,
        value: None,
    }
}

const CONTROLS: &[Control] = &[
    Control {
        number: SPSR,
        comparable: SPSR_BITS,
        // A return to EL0 in AArch32 is legal for QEMU.
        valid: |_, value| value & !SPSR_BITS == 0,
        value: Some(|_, random| random_state(random)),
    },
    Control {
        number: VBAR,
        comparable: u64::MAX,
        valid: Space::has_vectors,
        value: Some(Space::vectors),
    },
    Control {
        number: SCTLR,
        comparable: SCTLR_BITS,
        valid: |_, value| value & !SCTLR_BITS == SCTLR_ONES,
        value: Some(|space, random| {
            // Alignment is seldom checked where that is a choice.
            let checks = if random.one_in(4) { 0x1a } else { 0 };
            let others = SCTLR_BITS & !(1 << 19 | 0x1b);
            random.next() & (others | checks) | SCTLR_ONES | space.translation_bits(random)
        }),
    },
    Control {
        number: CPACR,
        comparable: 3 << 20,
        valid: |_, value| value & !(3 << 20) == 0,
        // A program whose vector instructions are all exceptions does little else.
        value: Some(|_, random| random.pick(&[0, 1, 2, 3, 3, 3, 3, 3]) << 20),
    },
    Control {
        number: FPCR,
        comparable: u64::MAX,
        valid: |_, value| value & !FPCR_BITS == 0,
        value: Some(|_, random| random.next() & FPCR_BITS),
    },
    Control {
        number: FPSR,
        comparable: u64::MAX,
        valid: |_, value| value & !FPSR_BITS == 0,
        value: Some(|_, random| random.next() & FPSR_BITS),
    },
    Control {
        number: TTBR0,
        comparable: u64::MAX,
        valid: Space::has_root,
        value: Some(|space, random| {
            let root = space.root(0, random);
            root.unwrap_or_else(|| random.value() & !1)
        }),
    },
    Control {
        number: TTBR1,
        comparable: u64::MAX,
        valid: Space::has_root,
        value: Some(|space, random| {
            let root = space.root(1, random);
            root.unwrap_or_else(|| random.value() & !1)
        }),
    },
    Control {
        number: TCR,
        comparable: u64::MAX,
        valid: |space, value| value & !TCR_BITS == 0 && space.has_sizes(value),
        value: Some(|space, random| {
            let sizes = space.sizes(random);
            sizes.unwrap_or_else(|| random.next() & TCR_BITS)
        }),
    },
    Control {
        number: ELR,
        comparable: u64::MAX,
        valid: |_, _| true,
        value: Some(Space::some_code),
    },
    Control {
        number: ESR,
        comparable: u64::MAX,
        valid: |_, value| value >> 32 == 0,
        value: Some(|_, random| random.next() & 0xffff_ffff),
    },
    Control {
        number: number(3, 0, 13, 0, 1), // CONTEXTIDR_EL1
        comparable: u64::MAX,
        valid: |_, value| value >> 32 == 0,
        value: Some(|_, random| random.next() & 0xffff_ffff),
    },
    Control {
        number: PAR,
        comparable: PAR_BITS,
        ..storage(0)
    },
    Control {
        number: MAIR,
        value: Some(Space::kinds),
        ..storage(0)
    },
    storage(SP_EL0),
    storage(number(3, 0, 6, 0, 0)),  // FAR_EL1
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
        valid: |_, value| value < 16,
        value: Some(|_, random| random.below(16)),
    },
    Control {
        number: number(3, 0, 12, 1, 0), // ISR_EL1
        value: None,
        ..storage(0)
    },
    // Of the timers only what does not follow from the clock, which is another in
    // QEMU, and so is its frequency.
    Control {
        number: number(3, 0, 14, 1, 0), // CNTKCTL_EL1
        comparable: u64::MAX,
        valid: |_, value| value >> 10 == 0,
        value: Some(|_, random| random.below(1 << 10)),
    },
    storage(number(3, 3, 14, 2, 2)),  // CNTP_CVAL_EL0
    storage(number(3, 3, 14, 3, 2)),  // CNTV_CVAL_EL0
    identity(number(3, 3, 14, 0, 0)), // CNTFRQ_EL0
    identity(number(3, 0, 1, 0, 1)),  // ACTLR_EL1
    identity(number(3, 1, 0, 0, 0)),  // CCSIDR_EL1
    identity(number(3, 1, 0, 0, 1)),  // CLIDR_EL1
    identity(number(3, 3, 0, 0, 1)),  // CTR_EL0
];

/// What is known about a system register.
pub fn control(wanted: u16) -> Option<&'static Control> {
    static IDENTIFICATION: Control = identity(0);
    let identifies = wanted & !63 == number(3, 0, 0, 0, 0);
    let known = CONTROLS.iter().find(|control| control.number == wanted);
    known.or(identifies.then_some(&IDENTIFICATION))
}

/// Operations of `SYS`, among them some of EL2 and EL3.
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
    AT,
    AT + 1,
    AT + 2,
    AT + 3,
    number(1, 4, 7, 8, 0), // AT S1E2R
    number(1, 0, 8, 3, 0), // TLBI VMALLE1IS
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

/// A value for `SPSR_EL1`, mostly one that a return can use.
fn random_state(random: &mut Random) -> u64 {
    let mode = random.pick(&[0, 0, 0, 0, 0, 4, 5, 5, 5, 9, 1, 13, 7]);
    let illegal = if random.one_in(16) { 1 << 20 } else { 0 };
    random.next() & 0xf020_03c0 | illegal | mode
}

/// Whether the architecture leaves open what the instruction does: it is
/// CONSTRAINED UNPREDICTABLE.
pub fn is_unpredictable(raw: u32, inst: &Inst) -> bool {
    let Inst { rd, rn, rm, ra, .. } = *inst;
    // Bits that should be 1, where other instructions have a register.
    let (no_status, no_second) = (raw >> 16 & 31 != 31, raw >> 10 & 31 != 31);
    let base = |mode| matches!(mode, Mode::Before | Mode::After) && rn != 31;
    match inst.op {
        Op::Load { mode, .. } | Op::Store { mode, .. } => base(mode) && rn == rd,
        Op::LoadPair { mode, .. } => rd == ra || base(mode) && (rn == rd || rn == ra),
        Op::StorePair { mode, .. } => base(mode) && (rn == rd || rn == ra),
        // The base is a register of another kind.
        Op::LoadVectorPair { .. } => rd == ra,
        Op::LoadExclusive { pair: true, .. } => no_status || rd == ra,
        Op::LoadExclusive { .. } | Op::LoadAcquire { .. } | Op::StoreRelease { .. } => {
            no_status || no_second
        }
        Op::StoreExclusive { pair, .. } => {
            let second = if pair { rm == ra } else { no_second };
            second || rm == rd || rm == rn && rn != 31
        }
        Op::MultiplyHigh { .. } => no_second,
        // Bits that should be 0, where the comparison of two registers has the second one.
        Op::Float(Float::Compare { zero: true, .. }) => raw >> 16 & 31 != 0,
        _ => false,
    }
}

/// Masks and bits of the instructions of Armv8.0 that QEMU's Cortex-A57 has and our machine does
/// not.
const CRYPTOGRAPHIC: &[(u32, u32)] = &[
    (0xffff_fc00, 0x4e28_4800), // AESE
    (0xffff_fc00, 0x4e28_5800), // AESD
    (0xffff_fc00, 0x4e28_6800), // AESMC
    (0xffff_fc00, 0x4e28_7800), // AESIMC
    (0xffff_fc00, 0x5e28_0800), // SHA1H
    (0xffff_fc00, 0x5e28_1800), // SHA1SU1
    (0xffff_fc00, 0x5e28_2800), // SHA256SU0
    (0xffe0_fc00, 0x5e00_0000), // SHA1C
    (0xffe0_fc00, 0x5e00_1000), // SHA1P
    (0xffe0_fc00, 0x5e00_2000), // SHA1M
    (0xffe0_fc00, 0x5e00_3000), // SHA1SU0
    (0xffe0_fc00, 0x5e00_4000), // SHA256H
    (0xffe0_fc00, 0x5e00_5000), // SHA256H2
    (0xffe0_fc00, 0x5e00_6000), // SHA256SU1
    (0xbfe0_fc00, 0x0ee0_e000), // PMULL and PMULL2 of 64 bits
];

/// Whether both machines are supposed to do the same with an instruction. A word that is none
/// is UNDEFINED for both, also where later versions have an instruction. QEMU's Cortex-A76 has
/// some of these.
pub fn is_comparable(model: Model, raw: u32) -> bool {
    let Some(inst) = Inst::decode(raw) else {
        let mut others = CRYPTOGRAPHIC.iter();
        return model == Model::A57 && !others.any(|&(mask, bits)| raw & mask == bits);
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

/// An instruction of a program that translates nothing, before any is left out. Only
/// the comparison with a processor uses it.
#[allow(dead_code)]
pub fn random_instruction(model: Model, random: &mut Random) -> u32 {
    let mut writer = Writer {
        model,
        random,
        space: Space::physical(),
        image: vec![],
        pool: 0,
    };
    writer.any_instruction()
}

/// `SP_EL1`, the system registers that begin with random values, `SPSR_EL1` and
/// `ELR_EL1`, and `ERET`.
pub const WORDS_OF_SETUP: usize = 2 + 2 * STARTING.len() + 1;
const STARTING: [u16; 12] = [
    TTBR0,
    TTBR1,
    TCR,
    MAIR,
    SCTLR,
    CPACR,
    VBAR,
    SP_EL0,
    number(3, 0, 13, 0, 4),
    number(3, 3, 13, 0, 2),
    SPSR,
    ELR,
];

/// The registers for floating point and vectors.
#[derive(Clone, Copy)]
pub struct Vectors {
    /// `V0` to `V31`, the low half of each first.
    pub halves: [[u64; 2]; 32],
    pub fpcr: u64,
    pub fpsr: u64,
}

impl Vectors {
    pub fn random(random: &mut Random) -> Self {
        Self {
            halves: std::array::from_fn(|_| [random_half(random), random_half(random)]),
            fpcr: random.next() & FPCR_BITS,
            fpsr: random.next() & FPSR_BITS,
        }
    }

    pub fn give_to(&self, machine: &mut Machine) {
        for (index, &value) in (32..).zip(self.halves.as_flattened()) {
            machine.set_register(index, value);
        }
        assert!(machine.set_control(FPCR, self.fpcr));
        assert!(machine.set_control(FPSR, self.fpsr));
    }
}

/// 8 bytes of data, for registers of both kinds.
pub fn random_data(random: &mut Random) -> u64 {
    match random.one_in(2) {
        true => random_half(random),
        false => random.value(),
    }
}

pub struct Program {
    pub image: Vec<u8>,
    /// What the registers have after the start of the program.
    pub general: [u64; 32],
    pub vectors: Vectors,
    pub space: Space,
}

struct Writer<'a> {
    model: Model,
    random: &'a mut Random,
    space: Space,
    image: Vec<u8>,
    /// Bytes of the pool that are taken.
    pool: u64,
}

/// Loads a register from an address, both relative to the start of the program.
pub fn ldr_literal(register: u32, from: u64, to: u64) -> u32 {
    let distance = to.wrapping_sub(from) as u32 >> 2 & 0x7_ffff;
    0x5800_0000 | distance << 5 | register
}

pub fn msr(control: u16, register: u32) -> u32 {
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
        // Few numbers are zero, and only a division has a flag for that. Two instructions on
        // lanes convert half precision, and have to do so with each meaning of it. Atomic
        // instructions are compared on one model only.
        let is_division = |op: Op| match op {
            Op::Float(Float::Arithmetic { f, .. }) => f == Arithmetic::Div,
            _ => false,
        };
        let is_conversion = |op: Op| {
            matches!(
                op,
                Op::Vector(Vector::WidenNumbers | Vector::NarrowNumbers { to_odd: false, .. })
            )
        };
        let is_atomic = |op: Op| matches!(op, Op::Atomic { .. } | Op::CompareSwap { .. });
        let share = random.below(100);
        let has_atomics = self.model == Model::A76;
        let rows = TABLE.iter().filter(|row| match share {
            0 => is_division(row.op),
            1..=8 if has_atomics => is_atomic(row.op),
            99 => is_conversion(row.op),
            _ => true,
        });
        let row = random.pick(&rows.collect::<Vec<_>>());
        // Most programs should not only consist of exceptions.
        if matches!(row.op, Op::Exception(_)) && !random.one_in(4) {
            return self.any_instruction();
        }
        let mut raw = noise & !row.mask | row.bits;
        if random.one_in(24) {
            return raw;
        }
        // A row of whose words most are reserved would be rare otherwise.
        while Inst::decode(raw).is_none() {
            raw = random.next() as u32 & !row.mask | row.bits;
        }
        let structure_size = Inst::decode(raw).map_or(0, |inst| inst.structure_size());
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
        // Its registers are of another kind than those with a purpose.
        let is_for_vectors = match row.op {
            Op::LoadVector { .. }
            | Op::StoreVector { .. }
            | Op::LoadVectorPair { .. }
            | Op::StoreVectorPair { .. }
            | Op::LoadStructure(_)
            | Op::StoreStructure(_) => true,
            Op::Float(float) => float.numbers()[0].is_some(),
            Op::Vector(vector) => !matches!(vector, Vector::ToGeneral { .. }),
            _ => false,
        };
        let destination = row.mask & 31 == 0 && !reads_only && !is_for_vectors;
        if destination {
            put(0, 5, plain(rd));
        }
        if loads {
            put(10, 5, plain(rt2));
        }
        // Most results stay out of the lower registers, where most operands come from.
        // Otherwise all registers would soon have NaNs and other usual results.
        if matches!(row.op, Op::Float(_) | Op::Vector(_)) {
            if is_for_vectors && !random.one_in(4) {
                put(0, 5, rd | 16);
            }
            // A part of an immediate or of the number of a lane is in the same place.
            let (has_rn, has_rm) = match row.format {
                Format::FloatImmediate | Format::LanesImmediate | Format::LanesNumber => {
                    (false, false)
                }
                Format::FromLane
                | Format::ToLanes
                | Format::ToLane
                | Format::LaneToLane
                | Format::LanesShift => (true, false),
                _ => (true, true),
            };
            // Beside an element, the highest bit of the register is one of the number of the lane
            // for lanes of 16 bits.
            let bits_of_rm = match row.format {
                Format::LanesElement => 4,
                _ => 5,
            };
            let most = if random.one_in(4) { 31 } else { 15 };
            let (rn, rm) = (noise >> 5 & most, noise >> 16 & most);
            if has_rn {
                put(5, 5, rn);
            }
            if has_rm {
                put(16, bits_of_rm, rm);
            }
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
        let scaled = row.format == Format::Scaled;
        match row.op {
            Op::Load { size, mode, .. }
            | Op::Store { size, mode, .. }
            | Op::LoadVector { size, mode }
            | Op::StoreVector { size, mode } => {
                memory(mode, size, scaled, false);
            }
            Op::LoadPair { size, mode, .. }
            | Op::StorePair { size, mode }
            | Op::LoadVectorPair { size, mode }
            | Op::StoreVectorPair { size, mode } => {
                memory(mode, size, false, true);
            }
            Op::LoadStructure(Structure { moves_base, .. })
            | Op::StoreStructure(Structure { moves_base, .. }) => {
                put(5, 5, pointer);
                if moves_base {
                    // Number 31 adds the size. The stack pointer stays a multiple of 16.
                    let may_add_size = pointer != 31 || structure_size.is_multiple_of(16);
                    let offset = match may_add_size && random.one_in(2) {
                        true => 31,
                        false => random.pick(&OFFSETS),
                    };
                    put(16, 5, offset);
                }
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
            Op::Float(Float::Compare { zero: true, .. }) => put(16, 5, 0),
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
                // A random value would leave nothing of the address space.
                let decides = writes && TRANSLATION.contains(&control.number);
                let number = if random.one_in(6) || decides && self.space.is_translated() {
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
        let (random, space) = (&mut *self.random, &mut self.space);
        let pointer = random.pick(&POINTERS);
        let register = |random: &mut Random| random.below(16) as u32;
        match random.below(if space.is_translated() { 19 } else { 12 }) {
            // Change what the processor does.
            0 | 1 => {
                let writable = CONTROLS.iter().filter(|control| control.value.is_some());
                let control = random.pick(&writable.collect::<Vec<_>>());
                let control = if random.one_in(3) {
                    super::control(random.pick(&[SCTLR, VBAR, SPSR])).unwrap()
                } else if space.is_translated() && random.one_in(2) {
                    super::control(random.pick(&TRANSLATION)).unwrap()
                } else {
                    control
                };
                let value = control.value.unwrap()(space, random);
                self.write_control(at, control.number, value).to_vec()
            }
            // Return from an exception, usually to another level.
            2 | 3 => {
                let (state, target) = (random_state(random), space.some_code(random));
                let target = if random.one_in(16) {
                    target | 2
                } else {
                    space.tagged(random, target)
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
            // Use floating point and vectors, mostly at EL0, where programs are seldom for
            // long.
            5 | 6 => {
                let number = random.pick(&[FPCR, FPSR]);
                let value = super::control(number).unwrap().value.unwrap()(space, random);
                let state = random_state(random) & !0x10_000f | random.pick(&[0, 0, 5]);
                let mut code = self.write_control(at, SPSR, state).to_vec();
                let from = self.literal(value);
                code.extend([
                    ldr_literal(16, at + 8, from),
                    0x1000_0072, // adr x18, at + 24
                    msr(ELR, 18),
                    0xd69f_03e0, // eret
                ]);
                code.push(match self.random.below(8) {
                    0 => msr(number, 16),
                    1 => msr(number, register(self.random)) | 1 << 21,
                    kind => loop {
                        let raw = self.instruction();
                        let fits = match Inst::decode(raw).map(|inst| inst.op) {
                            Some(Op::Float(_)) => kind / 2 == 1,
                            Some(Op::LoadVector { .. } | Op::StoreVector { .. }) => kind / 2 == 2,
                            Some(Op::Vector(_)) => kind / 2 == 3,
                            _ => false,
                        };
                        if fits {
                            break raw;
                        }
                    },
                });
                code
            }
            // Accesses with an address of their own each: a base that a structure has moved is
            // often not aligned for what follows. Atomic instructions always need that, and
            // only one model has them. Behind the end of the data is no page, so a structure
            // there faults in its first element or in a later one.
            kind @ 7..=10 => {
                let is_atomic = kind >= 9 && self.model == Model::A76;
                let mut code = vec![];
                for at in [at, at + 8, at + 16] {
                    let pointer = self.random.pick(&POINTERS[..4]);
                    let is_last = !is_atomic && self.space.is_translated() && self.random.one_in(2);
                    let addr = match is_last {
                        true => self.space.last_data(self.random),
                        false => self.space.some_data(self.random),
                    };
                    let from = self.literal(addr);
                    let access = loop {
                        let raw = self.instruction();
                        let fits = match Inst::decode(raw).map(|inst| inst.op) {
                            Some(Op::Atomic { .. } | Op::CompareSwap { .. }) => is_atomic,
                            Some(Op::LoadStructure(structure) | Op::StoreStructure(structure)) => {
                                !is_atomic && (is_last || structure.moves_base)
                            }
                            _ => false,
                        };
                        if fits {
                            break raw & !(31 << 5) | pointer << 5;
                        }
                    };
                    code.extend([ldr_literal(pointer, at, from), access]);
                }
                code
            }
            // Change an entry of a page table.
            12..=14 => {
                let Some((addr, value)) = space.change(random) else {
                    return vec![self.instruction()];
                };
                let mut code = [(17, value), (18, addr)]
                    .into_iter()
                    .zip([at, at + 4])
                    .map(|((register, value), at)| ldr_literal(register, at, self.literal(value)))
                    .collect::<Vec<_>>();
                code.push(0xf900_0251); // str x17, [x18]
                code
            }
            // Go on elsewhere, or with other data.
            15 | 16 => {
                let register = random.pick(&[19, 20, 21, 22, 25, 26, 30, 31]);
                let addr = match register {
                    31 => space.some_data(random),
                    25 | 26 | 30 => space.some_code(random),
                    _ => space.odd_data(random),
                };
                let from = self.literal(addr);
                match register {
                    // mov sp, x17
                    31 => vec![ldr_literal(17, at, from), 0x9100_023f],
                    _ => vec![ldr_literal(register, at, from)],
                }
            }
            // Ask what an address stands for.
            17 => {
                let operation = AT + random.below(4) as u16;
                let asked = random.pick(&POINTERS[..4]);
                vec![msr(operation, asked), msr(PAR, register(random)) | 1 << 21]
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
        let mut image = vec![0; SIZE];
        let space = match random.one_in(4) {
            true => Space::physical(),
            false => translated(model, random, &mut image),
        };
        let mut writer = Writer {
            model,
            random,
            space,
            image,
            pool: 0,
        };
        let mut start = vec![
            ldr_literal(1, 0, 0x100),
            0x9100_003f, // mov sp, x1
        ];
        let stack = writer.space.some_data(writer.random);
        writer.put(0x100, &stack.to_le_bytes());
        for (i, number) in (1..).zip(STARTING) {
            let control = control(number).unwrap();
            let (space, random) = (&writer.space, &mut *writer.random);
            let mut value = control.value.unwrap()(space, random);
            match number {
                SPSR => value = value & !0x10_000f | random.pick(&[0, 0, 4, 5, 5]),
                SP_EL0 => value = space.some_data(random),
                // The start needs the physical address, where all may be writable.
                TCR => value = space.first_sizes(random).unwrap_or(value),
                SCTLR if space.is_translated() => value = value & !(1 << 19) | 1,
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
            // Page tables need more changes until everything about them was seen.
            let rate = if writer.space.is_translated() { 7 } else { 14 };
            let code = if writer.random.one_in(rate) && at + 28 <= CODE + CODE_SIZE {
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
            let value = random_data(writer.random);
            writer.put(DATA + at, &value.to_le_bytes());
        }
        let Writer {
            random,
            space,
            image,
            ..
        } = writer;
        let general = std::array::from_fn(|i| match i as u32 {
            31 => space.some_data(random),
            19..=22 if !random.one_in(32) => space.odd_data(random),
            23 | 24 => (16 * random.below(32)).wrapping_sub(256),
            25 | 26 | 30 if random.one_in(12) => space.some_code(random) | 2,
            25 | 26 | 30 => {
                let addr = space.some_code(random);
                space.tagged(random, addr)
            }
            _ => match random.below(8) {
                0 => space.some_data(random),
                1 => space.some_code(random),
                _ => random.value(),
            },
        });
        let vectors = Vectors::random(random);
        Self {
            image,
            general,
            vectors,
            space,
        }
    }
}
