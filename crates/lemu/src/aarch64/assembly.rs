//! Instructions as assembly text, with the aliases that the Arm manual prefers.
//! Numbers look as GNU objdump writes them.

use super::{
    inst::{
        Alu, Barrier, Float, Format, Inst, Jump, Lanes, Mode, Modifier, OfOne, Op, Other, Rest,
        Second, Shift, Update, Vector, Width,
    },
    lanes, sysreg,
};
use crate::{Asm, float};

/// The instruction `raw` at address `pc`, or its bytes as data if there is no
/// such instruction. `name` may give a name to the destination of a branch,
/// which is otherwise shown as a number.
pub fn disassemble(raw: u32, pc: u64, name: impl FnOnce(u64) -> Option<String>) -> Asm {
    let Some(inst) = Inst::decode(raw) else {
        return Asm {
            mnemonic: ".word".into(),
            operands: format!("{raw:#010x}"),
            target: None,
        };
    };
    let branches = matches!(
        inst.op,
        Op::Branch { .. } | Op::BranchIf | Op::BranchOnZero { .. } | Op::BranchOnBit { .. }
    );
    let target = match inst.op {
        Op::Adr { page: true } => pc & !0xfff,
        _ => pc,
    }
    .wrapping_add(inst.imm);
    let label = branches.then(|| name(target)).flatten();
    let label = label.unwrap_or_else(|| format!("{target:#x}"));
    let text = inst.alias().unwrap_or_else(|| inst.plain(&label));
    let (mnemonic, operands) = text.split_once(' ').unwrap_or((&text, ""));
    Asm {
        mnemonic: mnemonic.into(),
        operands: operands.into(),
        target: branches.then_some(target),
    }
}

/// Conditions, by number.
const CONDITIONS: [&str; 16] = [
    "eq", "ne", "cs", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al", "nv",
];

/// Hints that have a name. A processor without the feature that one belongs to
/// does nothing.
const HINTS: &[(u64, &str)] = &[
    (0, "nop"),
    (1, "yield"),
    (2, "wfe"),
    (3, "wfi"),
    (4, "sev"),
    (5, "sevl"),
    (6, "dgh"),
    (7, "xpaclri"),
    (8, "pacia1716"),
    (10, "pacib1716"),
    (12, "autia1716"),
    (14, "autib1716"),
    (16, "esb"),
    (17, "psb csync"),
    (18, "tsb csync"),
    (19, "gcsb dsync"),
    (20, "csdb"),
    (22, "clrbhb"),
    (24, "paciaz"),
    (25, "paciasp"),
    (26, "pacibz"),
    (27, "pacibsp"),
    (28, "autiaz"),
    (29, "autiasp"),
    (30, "autibz"),
    (31, "autibsp"),
    (32, "bti r"),
    (34, "bti c"),
    (36, "bti j"),
    (38, "bti jc"),
    (40, "chkfeat x16"),
    (48, "stshh keep"),
    (49, "stshh strm"),
    (50, "shuh"),
    (51, "shuh ph"),
    (52, "stcph"),
];

/// What a `DSB` or `DMB` orders, by number.
const DOMAINS: [Option<&str>; 16] = [
    None,
    Some("oshld"),
    Some("oshst"),
    Some("osh"),
    None,
    Some("nshld"),
    Some("nshst"),
    Some("nsh"),
    None,
    Some("ishld"),
    Some("ishst"),
    Some("ish"),
    None,
    Some("ld"),
    Some("st"),
    Some("sy"),
];

/// The number of a system register or operation, as instructions have it.
const fn number(op0: u64, op1: u64, crn: u64, crm: u64, op2: u64) -> u64 {
    op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2
}

/// Names of system registers that the machine does not have.
#[rustfmt::skip]
const ABSENT_CONTROLS: &[(u64, &str)] = &[
    (number(3, 0, 12, 1, 0), "isr_el1"),
    (number(3, 0, 14, 1, 0), "cntkctl_el1"),
    (number(3, 3, 14, 0, 0), "cntfrq_el0"),
    (number(3, 3, 14, 0, 1), "cntpct_el0"),
    (number(3, 3, 14, 0, 2), "cntvct_el0"),
    (number(3, 3, 14, 2, 0), "cntp_tval_el0"),
    (number(3, 3, 14, 2, 1), "cntp_ctl_el0"),
    (number(3, 3, 14, 2, 2), "cntp_cval_el0"),
    (number(3, 3, 14, 3, 0), "cntv_tval_el0"),
    (number(3, 3, 14, 3, 1), "cntv_ctl_el0"),
    (number(3, 3, 14, 3, 2), "cntv_cval_el0"),
];

/// Names of the operations of `SYS`, and whether they have an operand.
#[rustfmt::skip]
const OPERATIONS: &[(u64, &str, bool)] = &[
    (number(1, 0, 7, 1, 0), "ic ialluis", false),
    (number(1, 0, 7, 5, 0), "ic iallu", false),
    (number(1, 0, 7, 6, 1), "dc ivac", true),
    (number(1, 0, 7, 6, 2), "dc isw", true),
    (number(1, 0, 7, 8, 0), "at s1e1r", true),
    (number(1, 0, 7, 8, 1), "at s1e1w", true),
    (number(1, 0, 7, 8, 2), "at s1e0r", true),
    (number(1, 0, 7, 8, 3), "at s1e0w", true),
    (number(1, 0, 7, 9, 2), "at s1e1a", true),
    (number(1, 0, 7, 10, 2), "dc csw", true),
    (number(1, 0, 7, 14, 2), "dc cisw", true),
    (number(1, 0, 8, 3, 0), "tlbi vmalle1is", false),
    (number(1, 0, 8, 3, 1), "tlbi vae1is", true),
    (number(1, 0, 8, 3, 2), "tlbi aside1is", true),
    (number(1, 0, 8, 3, 3), "tlbi vaae1is", true),
    (number(1, 0, 8, 3, 5), "tlbi vale1is", true),
    (number(1, 0, 8, 3, 7), "tlbi vaale1is", true),
    (number(1, 0, 8, 7, 0), "tlbi vmalle1", false),
    (number(1, 0, 8, 7, 1), "tlbi vae1", true),
    (number(1, 0, 8, 7, 2), "tlbi aside1", true),
    (number(1, 0, 8, 7, 3), "tlbi vaae1", true),
    (number(1, 0, 8, 7, 5), "tlbi vale1", true),
    (number(1, 0, 8, 7, 7), "tlbi vaale1", true),
    (number(1, 3, 7, 4, 1), "dc zva", true),
    (number(1, 3, 7, 5, 1), "ic ivau", true),
    (number(1, 3, 7, 10, 1), "dc cvac", true),
    (number(1, 3, 7, 11, 1), "dc cvau", true),
    (number(1, 3, 7, 14, 1), "dc civac", true),
    (number(1, 4, 7, 8, 0), "at s1e2r", true),
    (number(1, 4, 7, 8, 1), "at s1e2w", true),
    (number(1, 4, 7, 8, 4), "at s12e1r", true),
    (number(1, 4, 7, 8, 5), "at s12e1w", true),
    (number(1, 4, 7, 8, 6), "at s12e0r", true),
    (number(1, 4, 7, 8, 7), "at s12e0w", true),
    (number(1, 4, 7, 9, 2), "at s1e2a", true),
    (number(1, 4, 8, 0, 1), "tlbi ipas2e1is", true),
    (number(1, 4, 8, 0, 5), "tlbi ipas2le1is", true),
    (number(1, 4, 8, 3, 0), "tlbi alle2is", false),
    (number(1, 4, 8, 3, 1), "tlbi vae2is", true),
    (number(1, 4, 8, 3, 4), "tlbi alle1is", false),
    (number(1, 4, 8, 3, 5), "tlbi vale2is", true),
    (number(1, 4, 8, 3, 6), "tlbi vmalls12e1is", false),
    (number(1, 4, 8, 4, 1), "tlbi ipas2e1", true),
    (number(1, 4, 8, 4, 5), "tlbi ipas2le1", true),
    (number(1, 4, 8, 7, 0), "tlbi alle2", false),
    (number(1, 4, 8, 7, 1), "tlbi vae2", true),
    (number(1, 4, 8, 7, 4), "tlbi alle1", false),
    (number(1, 4, 8, 7, 5), "tlbi vale2", true),
    (number(1, 4, 8, 7, 6), "tlbi vmalls12e1", false),
    (number(1, 6, 7, 8, 0), "at s1e3r", true),
    (number(1, 6, 7, 8, 1), "at s1e3w", true),
    (number(1, 6, 7, 9, 2), "at s1e3a", true),
    (number(1, 6, 8, 3, 0), "tlbi alle3is", false),
    (number(1, 6, 8, 3, 1), "tlbi vae3is", true),
    (number(1, 6, 8, 3, 5), "tlbi vale3is", true),
    (number(1, 6, 8, 7, 0), "tlbi alle3", false),
    (number(1, 6, 8, 7, 1), "tlbi vae3", true),
    (number(1, 6, 8, 7, 5), "tlbi vale3", true),
];

/// `op1`, `CRn`, `CRm` and `op2` of a system register or operation.
fn parts(number: u64) -> [u64; 4] {
    [
        number >> 11 & 7,
        number >> 7 & 15,
        number >> 3 & 15,
        number & 7,
    ]
}

/// An operation of `SYS` or `SYSL` in numbers.
fn operation(number: u64) -> String {
    let [op1, crn, crm, op2] = parts(number);
    format!("#{op1}, C{crn}, C{crm}, #{op2}")
}

/// The name of a system register, or its number in the form of one.
fn control(number: u64) -> String {
    let absent = ABSENT_CONTROLS.iter().find(|row| row.0 == number);
    if let Some(name) = sysreg::name(number as u16).or(absent.map(|row| row.1)) {
        return name.into();
    }
    let [op1, crn, crm, op2] = parts(number);
    format!("s{}_{op1}_c{crn}_c{crm}_{op2}", number >> 14)
}

/// A register whose number 31 is the zero register.
fn register(number: u8, width: Width) -> String {
    match (width, number) {
        (Width::W, 31) => "wzr".into(),
        (Width::X, 31) => "xzr".into(),
        (Width::W, _) => format!("w{number}"),
        (Width::X, _) => format!("x{number}"),
    }
}

/// A register whose number 31 is the stack pointer.
fn pointer(number: u8, width: Width) -> String {
    match (width, number) {
        (Width::W, 31) => "wsp".into(),
        (Width::X, 31) => "sp".into(),
        _ => register(number, width),
    }
}

/// The register that holds a value of this many bytes.
fn holds(size: u8) -> Width {
    if size == 8 { Width::X } else { Width::W }
}

/// The part of a vector register that has this many bytes.
fn vector(number: u8, size: u8) -> String {
    let names = ["b", "h", "s", "d", "q"];
    format!("{}{number}", names[size.trailing_zeros() as usize])
}

/// The letter of a lane of this many bytes.
fn letter(size: u8) -> &'static str {
    ["b", "h", "s", "d"][size.trailing_zeros() as usize]
}

/// A vector register with this many bytes in lanes.
fn with_lanes(number: u8, size: u8, bytes: u8) -> String {
    format!("v{number}.{}{}", bytes / size, letter(size))
}

/// Registers in braces: two or more as a range.
fn range(names: &[String]) -> String {
    match names {
        [first, .., last] => format!("{{{first}-{last}}}"),
        _ => format!("{{{}}}", names.concat()),
    }
}

/// A number for floating point with 18 digits behind the point.
fn decimal(format: float::Format, bits: u64) -> String {
    let value = match format {
        float::Format::Double => f64::from_bits(bits),
        // No immediate is a half.
        float::Format::Half | float::Format::Single => f32::from_bits(bits as u32).into(),
    };
    let text = format!("{value:.18e}");
    let (digits, exponent) = text.split_once('e').expect("it has an exponent");
    let exponent: i32 = exponent.parse().expect("it is a number");
    format!("{digits}e{exponent:+03}")
}

/// A kind of prefetch, in whose place a load has its register.
fn prefetch(number: u8) -> String {
    let kind = ["pld", "pli", "pst"].get(usize::from(number >> 3));
    let level = ["l1", "l2", "l3", "slc"][usize::from(number >> 1 & 3)];
    let policy = if number & 1 == 0 { "keep" } else { "strm" };
    match kind {
        Some(kind) => format!("{kind}{level}{policy}"),
        None => format!("#{number:#04x}"),
    }
}

impl Modifier {
    fn name(self) -> &'static str {
        match self {
            Self::Shift(Shift::Lsl) => "lsl",
            Self::Shift(Shift::Lsr) => "lsr",
            Self::Shift(Shift::Asr) => "asr",
            Self::Shift(Shift::Ror) => "ror",
            Self::Extend { size, signed } => {
                let names = match signed {
                    false => ["uxtb", "uxth", "uxtw", "uxtx"],
                    true => ["sxtb", "sxth", "sxtw", "sxtx"],
                };
                names[size.trailing_zeros() as usize]
            }
        }
    }
}

impl Inst {
    /// The widths of `rd`, `rn` and `rm`. `ra` has that of `rd`.
    fn widths(&self) -> [Width; 3] {
        use Width::{W, X};
        match self.op {
            Op::MultiplyLong { .. } => [X, W, W],
            Op::Crc32 { size, .. } => [W, W, holds(size)],
            Op::BranchOnBit { .. } => [if self.amount < 32 { W } else { X }, X, X],
            Op::Load { width, .. } => [width, X, X],
            Op::LoadPair { signed: true, .. } => [X; 3],
            Op::StoreExclusive { size, .. } => [holds(size), X, W],
            Op::Store { size, .. } => [holds(size), X, X],
            Op::LoadPair { size, .. }
            | Op::StorePair { size, .. }
            | Op::LoadAcquire { size }
            | Op::StoreRelease { size }
            | Op::LoadExclusive { size, .. }
            | Op::CompareSwap { size, .. }
            | Op::Atomic { size, .. } => [holds(size), X, holds(size)],
            _ => [self.op.width(); 3],
        }
    }

    /// The names of `rd`, `rn`, `rm` and `ra`.
    fn registers(&self) -> [String; 4] {
        let [d, n, m] = self.widths();
        let m = match self.modifier {
            // These read a register of 32 bits, whatever the width of the operation.
            Modifier::Extend { size: 1..=4, .. } => Width::W,
            _ => m,
        };
        let name = |sp| if sp { pointer } else { register };
        if let Op::Float(float) = self.op {
            let numbers = [self.rd, self.rn, self.rm, self.ra].into_iter();
            let mut names = numbers
                .zip(float.numbers())
                .map(|(i, number)| match number {
                    Some(format) => vector(i, format.size()),
                    None => register(i, d),
                });
            return std::array::from_fn(|_| names.next().expect("there are four"));
        }
        if let Op::Vector(vector) = self.op {
            let [rd, rn, rm] = self.vector_registers(vector);
            return [rd, rn, rm, String::new()];
        }
        let (rd, ra) = match self.op {
            Op::LoadVector { size, .. }
            | Op::StoreVector { size, .. }
            | Op::LoadVectorPair { size, .. }
            | Op::StoreVectorPair { size, .. } => (vector(self.rd, size), vector(self.ra, size)),
            _ => (name(self.op.rd_is_sp())(self.rd, d), register(self.ra, d)),
        };
        [
            rd,
            name(self.op.rn_is_sp())(self.rn, n),
            register(self.rm, m),
            ra,
        ]
    }

    /// The names of `rd`, `rn` and `rm` with their lanes, or as one where there is only one.
    fn vector_registers(&self, vector: Vector) -> [String; 3] {
        let (size, bytes) = (self.lane_size(), self.register_size());
        let named = |number, size| match vector.is_scalar() {
            true => self::vector(number, size),
            false => with_lanes(number, size, bytes),
        };
        let one = |number, lane| format!("v{number}.{}[{lane}]", letter(size));
        let general = |number| register(number, holds(size));
        let (rd, rn) = match vector {
            Vector::PairSums { .. } => (named(self.rd, 2 * size), named(self.rn, size)),
            Vector::Reduce { long, .. } => {
                let result = self::vector(self.rd, if long { 2 * size } else { size });
                (result, named(self.rn, size))
            }
            Vector::AddHalves => (self::vector(self.rd, size), named(self.rn, size)),
            Vector::Narrow { scalar: true, .. } => (named(self.rd, size), named(self.rn, 2 * size)),
            Vector::Narrow { .. } => (named(self.rd, size), with_lanes(self.rn, 2 * size, 16)),
            Vector::Widen { .. } => (with_lanes(self.rd, 2 * size, 16), named(self.rn, size)),
            Vector::Long { scalar, .. } => {
                let result = match scalar {
                    true => self::vector(self.rd, 2 * size),
                    false => with_lanes(self.rd, 2 * size, 16),
                };
                (result, named(self.rn, size))
            }
            Vector::Wide { .. } => (
                with_lanes(self.rd, 2 * size, 16),
                with_lanes(self.rn, 2 * size, 16),
            ),
            Vector::HighHalf { .. } => (named(self.rd, size), with_lanes(self.rn, 2 * size, 16)),
            Vector::Duplicate { .. } => (named(self.rd, size), one(self.rn, self.lane().into())),
            Vector::DuplicateGeneral => (named(self.rd, size), general(self.rn)),
            Vector::Insert => (one(self.rd, self.lane().into()), one(self.rn, self.imm)),
            Vector::InsertGeneral => (one(self.rd, self.lane().into()), general(self.rn)),
            Vector::ToGeneral { width, .. } => {
                (register(self.rd, width), one(self.rn, self.lane().into()))
            }
            // An immediate for all 64 bits goes to one or to both of them.
            Vector::Constant { .. } if size == 8 && bytes == 8 => {
                (self::vector(self.rd, size), String::new())
            }
            Vector::ReduceNumbers { .. } => (self::vector(self.rd, size), named(self.rn, size)),
            Vector::WidenNumbers => (with_lanes(self.rd, 2 * size, 16), named(self.rn, size)),
            Vector::NarrowNumbers { scalar: true, .. } => {
                (named(self.rd, size), named(self.rn, 2 * size))
            }
            Vector::NarrowNumbers { .. } => {
                (named(self.rd, size), with_lanes(self.rn, 2 * size, 16))
            }
            _ => (named(self.rd, size), named(self.rn, size)),
        };
        let rm = match vector {
            Vector::ByElement { .. }
            | Vector::Long {
                by_element: true, ..
            }
            | Vector::TwoNumbers {
                by_element: true, ..
            }
            | Vector::MultiplyAddNumbers {
                by_element: true, ..
            } => one(self.rm, self.lane().into()),
            Vector::HighHalf { .. } => with_lanes(self.rm, 2 * size, 16),
            _ => named(self.rm, size),
        };
        [rd, rn, rm]
    }

    /// `rm` as it is modified. Nothing is written about a shift left by 0.
    fn modified(&self, rm: &str) -> String {
        // With a stack pointer, the extension that changes nothing is a shift.
        let whole = Modifier::Extend {
            size: self.op.width().bits() / 8,
            signed: false,
        };
        let sp = self.op.rn_is_sp() && self.rn == 31 || self.op.rd_is_sp() && self.rd == 31;
        let modifier = if sp && self.modifier == whole {
            Modifier::Shift(Shift::Lsl)
        } else {
            self.modifier
        };
        match (modifier, self.amount) {
            (Modifier::Shift(Shift::Lsl), 0) => rm.into(),
            (Modifier::Extend { .. }, 0) => format!("{rm}, {}", modifier.name()),
            (_, amount) => format!("{rm}, {} #{amount}", modifier.name()),
        }
    }

    /// The second operand of a function: an immediate or `rm` as it is modified.
    fn second(&self, rm: &str) -> String {
        match (self.encoding().format, self.amount) {
            (Format::Bitmask, _) | (Format::AddImmediate, 0) => format!("#{:#x}", self.imm),
            (Format::AddImmediate, amount) => format!("#{:#x}, lsl #{amount}", self.imm >> amount),
            _ => self.modified(rm),
        }
    }

    /// The 16 bits in the instruction that make the immediate of a move.
    fn part(&self) -> u64 {
        let imm = match self.encoding().format {
            Format::MoveInverted => !self.imm,
            _ => self.imm,
        };
        imm >> self.amount & 0xffff
    }

    /// What a load or store moves: `rd`, or a kind of prefetch in its place.
    fn moved(&self, rd: &str) -> String {
        match self.op {
            // The only one that depends on the form of the address.
            Op::Prefetch if self.rd == 24 && self.encoding().format == Format::Scaled => {
                "ir".into()
            }
            Op::Prefetch => prefetch(self.rd),
            _ => rd.into(),
        }
    }

    /// An address made of the base `rn` and the immediate.
    fn address(&self, rn: &str) -> String {
        let imm = self.imm as i64;
        let mode = match self.op {
            Op::Load { mode, .. }
            | Op::Store { mode, .. }
            | Op::LoadPair { mode, .. }
            | Op::StorePair { mode, .. }
            | Op::LoadVector { mode, .. }
            | Op::StoreVector { mode, .. }
            | Op::LoadVectorPair { mode, .. }
            | Op::StoreVectorPair { mode, .. } => mode,
            _ => Mode::Offset,
        };
        match mode {
            Mode::Before => format!("[{rn}, #{imm}]!"),
            Mode::After => format!("[{rn}], #{imm}"),
            _ if imm == 0 => format!("[{rn}]"),
            _ => format!("[{rn}, #{imm}]"),
        }
    }

    /// The registers of a structure with their lanes: two or more as a range.
    fn structure(&self, lanes: Lanes) -> String {
        let size = self.element_size();
        let (name, lane): (&dyn Fn(u8) -> String, _) = match lanes {
            Lanes::One { .. } => (
                &|register| format!("v{register}.{}", letter(size)),
                format!("[{}]", self.lane()),
            ),
            _ => (
                &|register| with_lanes(register, size, self.register_size()),
                String::new(),
            ),
        };
        let names: Vec<_> = self.structure_registers().map(name).collect();
        range(&names) + &lane
    }

    /// An immediate for each lane: the 8 bits and how far they are shifted, or all 64.
    fn lanes_immediate(&self) -> String {
        let (size, shift) = (self.lane_size(), 8 * self.lane());
        let low = self.imm >> shift;
        if size == 8 {
            return format!("#{low:#x}");
        }
        // With ones below it, and not zeros.
        let kind = if self.imm & 1 == 1 && shift > 0 {
            "msl"
        } else {
            "lsl"
        };
        match shift {
            0 => format!("#{:#x}", low & 0xff),
            _ => format!("#{:#x}, {kind} #{shift}", low & 0xff),
        }
    }

    /// The instruction as the table names it. `label` is the address that it
    /// refers to, if it does.
    fn plain(&self, label: &str) -> String {
        let encoding = self.encoding();
        let [rd, rn, rm, ra] = &self.registers();
        let (imm, amount) = (self.imm, self.amount);
        let cond = CONDITIONS[usize::from(self.cond)];
        let operands = match encoding.format {
            Format::PcRelative | Format::BranchOnZero => format!("{rd}, {label}"),
            Format::AddImmediate | Format::Bitmask | Format::Shifted | Format::Extended => {
                format!("{rd}, {rn}, {}", self.second(rm))
            }
            Format::MoveWide | Format::MoveInverted => match amount {
                0 => format!("{rd}, #{:#x}", self.part()),
                _ => format!("{rd}, #{:#x}, lsl #{amount}", self.part()),
            },
            Format::Bitfield => format!("{rd}, {rn}, #{imm}, #{amount}"),
            Format::Extract => format!("{rd}, {rn}, {rm}, #{amount}"),
            Format::Two => format!("{rd}, {rn}"),
            Format::Three => format!("{rd}, {rn}, {rm}"),
            Format::Four => format!("{rd}, {rn}, {rm}, {ra}"),
            Format::CompareRegister => format!("{rn}, {rm}, #{amount:#x}, {cond}"),
            Format::CompareImmediate => format!("{rn}, #{imm:#x}, #{amount:#x}, {cond}"),
            Format::Select => format!("{rd}, {rn}, {rm}, {cond}"),
            Format::BranchIf => return format!("b.{cond} {label}"),
            Format::Branch => label.into(),
            Format::BranchOnBit => format!("{rd}, #{amount}, {label}"),
            Format::BranchRegister => rn.clone(),
            Format::Number | Format::Hint => format!("#{imm:#x}"),
            Format::Domain => match DOMAINS[imm as usize] {
                Some(domain) => domain.into(),
                None => format!("#{imm:#04x}"),
            },
            Format::Optional if imm == 15 => return encoding.name.into(),
            Format::Optional => format!("#{imm:#x}"),
            Format::State => match (amount >> 3, amount & 7) {
                (0, 5) => format!("spsel, #{imm:#x}"),
                (3, 6) => format!("daifset, #{imm:#x}"),
                (3, 7) => format!("daifclr, #{imm:#x}"),
                (op1, op2) => format!("s0_{op1}_c4_c{imm}_{op2}, xzr"),
            },
            Format::System if self.rd == 31 => operation(imm),
            Format::System => format!("{}, {rd}", operation(imm)),
            Format::SystemResult => format!("{rd}, {}", operation(imm)),
            Format::ReadControl => format!("{rd}, {}", control(imm)),
            Format::WriteControl => format!("{}, {rd}", control(imm)),
            Format::None => return encoding.name.into(),
            Format::LoadLiteral => format!("{}, {label}", self.moved(rd)),
            Format::Scaled | Format::Unscaled => {
                format!("{}, {}", self.moved(rd), self.address(rn))
            }
            Format::RegisterOffset if imm == 1 => {
                let shift = self.modifier.name();
                format!("{}, [{rn}, {rm}, {shift} #{amount}]", self.moved(rd))
            }
            Format::RegisterOffset => format!("{}, [{rn}, {}]", self.moved(rd), self.modified(rm)),
            Format::Pair => format!("{rd}, {ra}, {}", self.address(rn)),
            Format::Base => format!("{rd}, [{rn}]"),
            Format::BasePair => format!("{rd}, {ra}, [{rn}]"),
            Format::Status => format!("{rm}, {rd}, [{rn}]"),
            Format::StatusPair => format!("{rm}, {rd}, {ra}, [{rn}]"),
            Format::SwapPair => {
                let width = holds(self.op.size());
                let [next_m, next_d] = [self.rm, self.rd].map(|r| register(r + 1, width));
                format!("{rm}, {next_m}, {rd}, {next_d}, [{rn}]")
            }
            Format::Structure => {
                let structure = self.op.structure().expect("the row has this format");
                let registers = self.structure(structure.lanes);
                match (structure.moves_base, self.rm) {
                    (false, _) => format!("{registers}, [{rn}]"),
                    (true, 31) => format!("{registers}, [{rn}], #{imm}"),
                    (true, _) => format!("{registers}, [{rn}], {rm}"),
                }
            }
            Format::Compare => format!("{rn}, {rm}"),
            Format::CompareZero => format!("{rn}, #0.0"),
            Format::FloatImmediate => {
                let Op::Float(Float::Constant(format)) = self.op else {
                    unreachable!("the row has this format");
                };
                format!("{rd}, #{}", decimal(format, imm))
            }
            Format::FixedPoint => format!("{rd}, {rn}, #{amount}"),
            Format::FromUpper => format!("{rd}, v{}.d[1]", self.rn),
            Format::ToUpper => format!("v{}.d[1], {rn}", self.rd),
            Format::LanesTwo
            | Format::BytesTwo
            | Format::FromLane
            | Format::ToLanes
            | Format::ToLane
            | Format::LaneToLane => format!("{rd}, {rn}"),
            Format::LanesThree | Format::LanesElement | Format::BytesThree => {
                format!("{rd}, {rn}, {rm}")
            }
            Format::LanesZero => match self.op {
                Op::Vector(vector) if vector.has_numbers() => format!("{rd}, {rn}, #0.0"),
                _ => format!("{rd}, {rn}, #0"),
            },
            Format::LanesShift | Format::LanesSize => format!("{rd}, {rn}, #{}", self.imm),
            Format::BytesExtract => format!("{rd}, {rn}, {rm}, #{}", self.lane()),
            Format::Table => {
                let Op::Vector(Vector::Table { registers, .. }) = self.op else {
                    unreachable!("the row has this format");
                };
                let table = (0..registers).map(|i| with_lanes((self.rn + i) % 32, 1, 16));
                format!("{rd}, {}, {rm}", range(&table.collect::<Vec<_>>()))
            }
            Format::LanesImmediate => format!("{rd}, {}", self.lanes_immediate()),
            Format::LanesNumber => {
                let size = self.lane_size();
                let number = decimal(lanes::format_of(size), lanes::lane(imm, size, 0));
                format!("{rd}, #{number}")
            }
        };
        // These use the upper half of the narrower register.
        format!("{}{} {operands}", encoding.name, self.half())
    }

    /// What is behind the name of an instruction whose registers have lanes of two sizes if it
    /// uses the upper half of one with the smaller lanes.
    fn half(&self) -> &'static str {
        match self.op {
            Op::Vector(
                Vector::Narrow { .. }
                | Vector::Widen { .. }
                | Vector::Long { .. }
                | Vector::Wide { .. }
                | Vector::HighHalf { .. }
                | Vector::WidenNumbers
                | Vector::NarrowNumbers { .. },
            ) if self.register_size() == 16 => "2",
            _ => "",
        }
    }

    /// The form that the Arm manual prefers, if it is another one.
    fn alias(&self) -> Option<String> {
        let encoding = self.encoding();
        let [rd, rn, rm, _] = &self.registers();
        let (imm, amount) = (self.imm, self.amount);
        let zero = |register| register == 31;
        Some(match self.op {
            Op::Move(width) => {
                // Another instruction is preferred for the same number.
                let inverted = encoding.format == Format::MoveInverted;
                let other = match self.part() {
                    0 => amount > 0,
                    0xffff => inverted && width == Width::W,
                    _ => false,
                };
                if other {
                    return None;
                }
                format!("mov {rd}, #{imm:#x}")
            }
            Op::Alu {
                f: f @ (Alu::Add | Alu::Sub | Alu::And),
                flags: true,
                ..
            } if zero(self.rd) => {
                let name = match f {
                    Alu::Add => "cmn",
                    Alu::Sub => "cmp",
                    _ => "tst",
                };
                format!("{name} {rn}, {}", self.second(rm))
            }
            Op::Alu {
                f: Alu::Add,
                second: Second::Immediate,
                flags: false,
                ..
            } if imm == 0 && amount == 0 && (zero(self.rd) || zero(self.rn)) => {
                format!("mov {rd}, {rn}")
            }
            Op::Alu {
                f: Alu::Sub,
                second: Second::Register,
                flags,
                ..
            } if zero(self.rn) => {
                let name = if flags { "negs" } else { "neg" };
                format!("{name} {rd}, {}", self.second(rm))
            }
            Op::Alu {
                f: Alu::Or,
                second,
                width,
                ..
            } if zero(self.rn) => {
                let preferred = match second {
                    Second::Immediate => !fits_move(imm, width),
                    _ => amount == 0 && self.modifier == Modifier::Shift(Shift::Lsl),
                };
                if !preferred {
                    return None;
                }
                format!("mov {rd}, {}", self.second(rm))
            }
            Op::Alu { f: Alu::OrNot, .. } if zero(self.rn) => {
                format!("mvn {rd}, {}", self.second(rm))
            }
            Op::Carry {
                sub: true, flags, ..
            } if zero(self.rn) => {
                let name = if flags { "ngcs" } else { "ngc" };
                format!("{name} {rd}, {rm}")
            }
            // Not for `al` and `nv`, which have no inverse.
            Op::Select { other, .. } if self.rn == self.rm && self.cond < 14 => {
                let cond = CONDITIONS[usize::from(self.cond ^ 1)];
                match other {
                    Other::Same => return None,
                    Other::PlusOne if zero(self.rn) => format!("cset {rd}, {cond}"),
                    Other::Inverted if zero(self.rn) => format!("csetm {rd}, {cond}"),
                    Other::PlusOne => format!("cinc {rd}, {rn}, {cond}"),
                    Other::Inverted => format!("cinv {rd}, {rn}, {cond}"),
                    Other::Negated => format!("cneg {rd}, {rn}, {cond}"),
                }
            }
            Op::Bitfield { rest, width } => self.bitfield(rest, width),
            Op::Extract(_) if self.rn == self.rm => format!("ror {rd}, {rn}, #{amount}"),
            Op::ShiftBy(shift, _) => {
                let name = Modifier::Shift(shift).name();
                format!("{name} {rd}, {rn}, {rm}")
            }
            Op::Multiply { sub, .. } if zero(self.ra) => {
                let name = if sub { "mneg" } else { "mul" };
                format!("{name} {rd}, {rn}, {rm}")
            }
            Op::MultiplyLong { signed, sub } if zero(self.ra) => {
                let sign = if signed { "s" } else { "u" };
                let name = if sub { "mnegl" } else { "mull" };
                format!("{sign}{name} {rd}, {rn}, {rm}")
            }
            Op::BranchRegister(Jump::Return) if self.rn == 30 => "ret".into(),
            Op::Hint => HINTS.iter().find(|hint| hint.0 == imm)?.1.into(),
            Op::Barrier(Barrier::Dsb) if imm == 0 => "ssbb".into(),
            Op::Barrier(Barrier::Dsb) if imm == 4 => "pssbb".into(),
            Op::System => match OPERATIONS.iter().find(|row| row.0 == imm)? {
                (_, name, true) => format!("{name}, {rd}"),
                (_, name, false) if zero(self.rd) => (*name).into(),
                _ => return None,
            },
            // Without the old value, it stores.
            Op::Atomic { f, order, .. } if f != Update::Swap && !order.acquire && zero(self.rd) => {
                format!("st{} {rm}, [{rn}]", &encoding.name[2..])
            }
            Op::Vector(Vector::Bitwise(Alu::Or)) if self.rn == self.rm => format!("mov {rd}, {rn}"),
            Op::Vector(Vector::One { f: OfOne::Not, .. }) => format!("mvn {rd}, {rn}"),
            Op::Vector(
                Vector::Insert | Vector::InsertGeneral | Vector::Duplicate { scalar: true },
            ) => format!("mov {rd}, {rn}"),
            Op::Vector(Vector::Widen { signed }) if imm == 0 => {
                let name = if signed { "sxtl" } else { "uxtl" };
                format!("{name}{} {rd}, {rn}", self.half())
            }
            // A lane that is as large as the register.
            Op::Vector(Vector::ToGeneral {
                signed: false,
                width,
            }) if 8 * self.lane_size() == width.bits() => format!("mov {rd}, {rn}"),
            _ => return None,
        })
    }

    /// The names for moving a bit field, one of which always applies.
    fn bitfield(&self, rest: Rest, width: Width) -> String {
        let [rd, rn, ..] = &self.registers();
        let low = register(self.rn, Width::W);
        let (from, last, bits) = (self.imm as u8, self.amount, width.bits());
        let whole = last == bits - 1;
        // Up from the bottom, or down to it.
        let up = last < from;
        let (at, count) = if up {
            (bits - from, last + 1)
        } else {
            (from, last - from + 1)
        };
        let field = format!("{rd}, {rn}, #{at}, #{count}");
        let size = match last {
            7 => "b",
            15 => "h",
            _ => "w",
        };
        match rest {
            Rest::Sign if whole => format!("asr {rd}, {rn}, #{at}"),
            Rest::Zeros if whole => format!("lsr {rd}, {rn}, #{at}"),
            Rest::Zeros if last + 1 == from => format!("lsl {rd}, {rn}, #{at}"),
            Rest::Sign if up => format!("sbfiz {field}"),
            Rest::Zeros if up => format!("ubfiz {field}"),
            Rest::Kept if up && self.rn == 31 => format!("bfc {rd}, #{at}, #{count}"),
            Rest::Kept if up => format!("bfi {field}"),
            Rest::Kept => format!("bfxil {field}"),
            Rest::Sign if from == 0 && matches!(last, 7 | 15 | 31) => {
                format!("sxt{size} {rd}, {low}")
            }
            Rest::Zeros if from == 0 && matches!(last, 7 | 15) && width == Width::W => {
                format!("uxt{size} {rd}, {low}")
            }
            Rest::Sign => format!("sbfx {field}"),
            Rest::Zeros => format!("ubfx {field}"),
        }
    }
}

/// Whether a number is one that `MOVZ` or `MOVN` can make: all of its 16-bit
/// parts but one are 0, or all but one have only ones.
fn fits_move(imm: u64, width: Width) -> bool {
    let others = |usual| {
        let parts = (0..width.bits()).step_by(16).map(|at| imm >> at & 0xffff);
        parts.filter(|&part| part != usual).count()
    };
    others(0) <= 1 || others(0xffff) <= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_what_objdump_prints() {
        for (raw, expected) in [
            (0x9100_0400, "add x0, x0, #0x1"),
            (0x9100_03fd, "mov x29, sp"),
            (0xf100_047f, "cmp x3, #0x1"),
            (0xd280_0020, "mov x0, #0x1"),
            (0x9280_0000, "mov x0, #0xffffffffffffffff"),
            (0x3200_03e0, "orr w0, wzr, #0x1"),
            (0xaa01_03e0, "mov x0, x1"),
            (0xd2a0_0000, "movz x0, #0x0, lsl #16"),
            (0x5300_1c20, "uxtb w0, w1"),
            (0xd37d_f020, "lsl x0, x1, #3"),
            (0xb340_0c20, "bfxil x0, x1, #0, #4"),
            (0x9340_7c20, "sxtw x0, w1"),
            (0x8b21_4c20, "add x0, x1, w1, uxtw #3"),
            (0x9a9f_17e0, "cset x0, eq"),
            (0x9b01_7c00, "mul x0, x0, x1"),
            (0x9ac1_2000, "lsl x0, x0, x1"),
            (0xa9bf_7bfd, "stp x29, x30, [sp, #-16]!"),
            (0xa8c1_7bfd, "ldp x29, x30, [sp], #16"),
            (0xf861_6840, "ldr x0, [x2, x1]"),
            (0x3861_7840, "ldrb w0, [x2, x1, lsl #0]"),
            (0x885f_fc20, "ldaxr w0, [x1]"),
            (0xc801_7c40, "stxr w1, x0, [x2]"),
            (0xf8e1_0040, "ldaddal x1, x0, [x2]"),
            (0xb821_001f, "stadd w1, [x0]"),
            (0x4820_7c42, "casp x0, x1, x2, x3, [x2]"),
            (0x4cdf_005d, "ld4 {v29.16b-v0.16b}, [x2], #64"),
            (0x4d40_0401, "ld1 {v1.b}[9], [x0]"),
            (0x4de1_cc02, "ld2r {v2.2d-v3.2d}, [x0], x1"),
            (0x1e78_3000, "fmov d0, #-1.328125000000000000e-01"),
            (0x1e67_f01f, "fmov d31, #3.100000000000000000e+01"),
            (0x1e25_2028, "fcmp s1, #0.0"),
            (0x1e22_0435, "fccmpe s1, s2, #0x5, eq"),
            (0x1e58_8020, "fcvtzs w0, d1, #32"),
            (0x9eae_0020, "fmov x0, v1.d[1]"),
            (0x9eaf_03e0, "fmov v0.d[1], xzr"),
            (0x1e23_c020, "fcvt h0, s1"),
            (0x1f22_8c3f, "fnmsub s31, s1, s2, s3"),
            (0x4ea1_1c20, "mov v0.16b, v1.16b"),
            (0x6e20_5820, "mvn v0.16b, v1.16b"),
            (0x4e13_1c20, "mov v0.b[9], w1"),
            (0x6e06_6420, "mov v0.h[1], v1.h[6]"),
            (0x5e18_0420, "mov d0, v1.d[1]"),
            (0x0e04_3c20, "mov w0, v1.s[0]"),
            (0x4e18_3c20, "mov x0, v1.d[1]"),
            (0x0e09_3c20, "umov w0, v1.b[4]"),
            (0x4e02_63e0, "tbl v0.16b, {v31.16b-v2.16b}, v2.16b"),
            (0x0e02_1020, "tbx v0.8b, {v1.16b}, v2.8b"),
            (0x7ee0_9820, "cmle d0, d1, #0"),
            (0x4e21_2820, "xtn2 v0.16b, v1.8h"),
            (0x7e21_2820, "sqxtun b0, h1"),
            (0x0f02_d5e0, "movi v0.2s, #0x4f, msl #16"),
            (0x0f00_27e0, "movi v0.2s, #0x1f, lsl #8"),
            (0x2f04_e7c0, "movi d0, #0xff0000ffffffff00"),
            (0x6f00_e420, "movi v0.2d, #0xff"),
            (0x2f03_86a0, "mvni v0.4h, #0x75"),
            (0x2e21_3820, "shll v0.8h, v1.8b, #8"),
            (0x0f08_a420, "sxtl v0.8h, v1.8b"),
            (0x6f20_a420, "uxtl2 v0.2d, v1.4s"),
            (0x4ea2_1020, "saddw2 v0.2d, v1.2d, v2.4s"),
            (0x6e22_4020, "raddhn2 v0.16b, v1.8h, v2.8h"),
            (0x0e22_e020, "pmull v0.8h, v1.8b, v2.8b"),
            (0x6f08_8c20, "sqrshrun2 v0.16b, v1.8h, #8"),
            (0x5f20_9420, "sqshrn s0, d1, #32"),
            (0x5f40_0420, "sshr d0, d1, #64"),
            (0x6f48_5420, "sli v0.2d, v1.2d, #8"),
            (0x5ea2_b020, "sqdmlsl d0, s1, s2"),
            (0x6f7f_0820, "mla v0.8h, v1.8h, v15.h[7]"),
            (0x5fa2_c820, "sqdmulh s0, s1, v2.s[3]"),
            (0x6fa2_2020, "umlal2 v0.2d, v1.4s, v2.s[1]"),
            (0x6e70_a820, "umaxv h0, v1.8h"),
            (0x0e70_3820, "saddlv s0, v1.4h"),
            (0x2e20_6820, "uadalp v0.4h, v1.8b"),
            (0x5ef1_b820, "addp d0, v1.2d"),
            (0x2e02_1820, "ext v0.8b, v1.8b, v2.8b, #3"),
            (0x1000_0060, "adr x0, 0x8000000c"),
            (0xb000_0001, "adrp x1, 0x80001000"),
            (0x5800_0042, "ldr x2, 0x80000008"),
            (0x54ff_ffe1, "b.ne 0x7ffffffc"),
            (0x3618_0043, "tbz w3, #3, 0x80000008"),
            (0xd65f_03c0, "ret"),
            (0xd400_0001, "svc #0x0"),
            (0xd503_233f, "paciasp"),
            (0xd503_3bbf, "dmb ish"),
            (0xd503_3fdf, "isb"),
            (0xd503_42df, "msr daifset, #0x2"),
            (0xd538_4240, "mrs x0, currentel"),
            (0xd508_831f, "tlbi vmalle1is"),
            (0xd50b_7423, "dc zva, x3"),
            // These differ on purpose: a range prefetch, which is a prefetch
            // without a name here, a register that LeMU has no name for, and
            // no instruction.
            (0xf8a2_4838, "prfm #0x18, [x1, w2, uxtw]"),
            (0xd538_0440, "mrs x0, s3_0_c0_c4_2"),
            (0x0000_0000, ".word 0x00000000"),
        ] {
            assert_eq!(
                disassemble(raw, 0x8000_0000, |_| None).to_string(),
                expected
            );
        }
    }

    #[test]
    fn branches_name_their_destination() {
        let show = |raw, pc| disassemble(raw, pc, |to| Some(format!("<{to:x}>"))).to_string();
        assert_eq!(show(0x97ff_ffff, 0x8000_0000), "bl <7ffffffc>");
        assert_eq!(show(0xb400_0040, 0), "cbz x0, <8>");
        assert_eq!(show(0x17ff_ffff, 0), "b <fffffffffffffffc>");
        // An address that is only computed is not one.
        assert_eq!(show(0x1000_0060, 0), "adr x0, 0xc");
    }
}
