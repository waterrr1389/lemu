//! The instruction table: what each A64 encoding is called and what it does.
//!
//! A row is the only place that knows an encoding. The decoder and the
//! disassembler work from it. Fields and registers have the names of the Arm
//! manual (DDI 0487): `Rd` or `Rt` is [`Inst::rd`], `Rm` or `Rs` is
//! [`Inst::rm`], and so on.

use super::lanes;
use crate::float;
use std::sync::OnceLock;

/// How many bits of the registers an operation uses. A result of 32 bits
/// clears the upper half of its register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    /// 32 bits, written `w0`.
    W,
    /// 64 bits, written `x0`.
    X,
}

impl Width {
    /// 32 or 64.
    pub const fn bits(self) -> u8 {
        match self {
            Self::W => 32,
            Self::X => 64,
        }
    }
}

/// Functions of two operands that can also set the flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alu {
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// `a & b`
    And,
    /// `a | b`
    Or,
    /// `a ^ b`
    Xor,
    /// `a & !b`
    AndNot,
    /// `a | !b`
    OrNot,
    /// `a ^ !b`
    XorNot,
}

/// Where the second operand of an [`Alu`] function comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Second {
    /// The immediate.
    Immediate,
    /// `rm`, shifted by the amount.
    Register,
    /// The low part of `rm`, extended and then shifted left by the amount.
    Extension,
}

/// Ways to shift a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shift {
    /// Left, filled with zeros.
    Lsl,
    /// Right, filled with zeros.
    Lsr,
    /// Right, filled with the sign.
    Asr,
    /// Right, filled with the bits that fall out.
    Ror,
}

/// What happens to `rm` before it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Modifier {
    /// Shifted by the amount.
    Shift(Shift),
    /// Its low bytes extended to the width of the operation, and the result
    /// shifted left by the amount.
    Extend {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Whether the sign fills the rest, or zeros.
        signed: bool,
    },
}

/// What a conditional select gives if the condition does not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Other {
    /// `rm`
    Same,
    /// `rm + 1`
    PlusOne,
    /// `!rm`
    Inverted,
    /// `-rm`
    Negated,
}

/// The bits of the result outside a bit field that was moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rest {
    /// Zeros.
    Zeros,
    /// Copies of the highest bit of the field above it, zeros below.
    Sign,
    /// What the register had before.
    Kept,
}

/// Branches to an address in a register, which differ in what a call stack and
/// a branch predictor make of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Jump {
    /// Only jumps.
    Jump,
    /// Calls: `x30` gets the address of the next instruction.
    Call,
    /// Returns from a call.
    Return,
}

/// Instructions that cause an exception.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Exception {
    /// Calls the operating system.
    Svc,
    /// Calls the hypervisor.
    Hvc,
    /// Calls the secure monitor.
    Smc,
    /// A breakpoint.
    Brk,
    /// Stops for an external debugger.
    Hlt,
}

/// Instructions that order others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Barrier {
    /// Waits until earlier accesses to memory are complete.
    Dsb,
    /// Orders accesses to memory.
    Dmb,
    /// Fetches what follows again.
    Isb,
}

/// How a load or store finds its address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// `rn` plus the immediate.
    Offset,
    /// The same, and `rn` gets the address: pre-indexed.
    Before,
    /// `rn`, which then gets the immediate added: post-indexed.
    After,
    /// `rn` plus `rm`, changed as the modifier and the amount say.
    Indexed,
    /// The address of the instruction plus the immediate.
    Literal,
}

/// Which accesses an atomic function is ordered with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Order {
    /// Its load comes before every later access.
    pub acquire: bool,
    /// Its store comes after every earlier access.
    pub release: bool,
}

/// What an atomic access stores, where `a` was in memory and `b` is `rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Update {
    /// `a + b`
    Add,
    /// `a & !b`
    Clear,
    /// `a ^ b`
    Xor,
    /// `a | b`
    Set,
    /// The larger one, signed.
    Smax,
    /// The smaller one, signed.
    Smin,
    /// The larger one, unsigned.
    Umax,
    /// The smaller one, unsigned.
    Umin,
    /// `b`
    Swap,
}

/// Which lanes of its registers a load or store of structures is about, and how these
/// follow each other in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lanes {
    /// All of them, one register after the other.
    InOrder,
    /// All of them. First comes the lowest lane of each register, then the next one.
    InTurns,
    /// One lane of each register, whose number is in [`Inst::amount`]. The others stay.
    One {
        /// Its size: 1, 2, 4 or 8.
        size: u8,
    },
    /// Every lane of a register gets the same element, of which each register has one.
    Every,
}

/// A structure in memory: elements of the same size for some vector registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Structure {
    /// How many registers, from 1 to 4. V0 follows V31.
    pub registers: u8,
    /// Where its elements are in them.
    pub lanes: Lanes,
    /// Whether `rn` gets `rm` added after the access, or the immediate if `rm` is 31:
    /// post-indexed.
    pub moves_base: bool,
}

/// Functions of two numbers for floating point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arithmetic {
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// `a * b`
    Mul,
    /// `-(a * b)`, also if the product is a NaN.
    NegMul,
    /// `a / b`
    Div,
    /// The larger one, or a NaN if one of them is a NaN.
    Max,
    /// The smaller one, or a NaN if one of them is a NaN.
    Min,
    /// The larger one, where a number counts more than a quiet NaN.
    MaxNum,
    /// The smaller one, where a number counts more than a quiet NaN.
    MinNum,
    /// The magnitude of `a - b`, without a sign also if it is a NaN.
    Distance,
    /// `a * b`, where infinity times zero is 2 with the sign of the product.
    MulExtended,
    /// `2 - a * b`, rounded once: a step towards a reciprocal.
    ReciprocalStep,
    /// `(3 - a * b) / 2`, rounded once: a step towards the reciprocal of a square root.
    ReciprocalSquareRootStep,
}

/// What a number gets for its sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NewSign {
    /// The one that it has.
    Kept,
    /// None.
    Cleared,
    /// The other one.
    Inverted,
}

/// The part of a vector register that moves to or from a general register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// As many of the low bits as the general register has.
    Low(Width),
    /// Bits 127 to 64.
    High,
}

impl Part {
    /// The format of a number of this size.
    const fn format(self) -> float::Format {
        match self {
            Self::Low(Width::W) => float::Format::Single,
            Self::Low(Width::X) | Self::High => float::Format::Double,
        }
    }
}

/// What an instruction does with one number for floating point in each of its vector
/// registers. A result has zeros above it in its register.
///
/// A rounding of `None` is the one that `FPCR` tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Float {
    /// `rd` gets `rn`.
    Move {
        /// What happens to its sign, also to that of a NaN.
        sign: NewSign,
        /// Format of both.
        format: float::Format,
    },
    /// `rd` gets the immediate, which has the bits of a number.
    Constant(float::Format),
    /// `rd` gets `rn` if the condition holds, else `rm`.
    Select(float::Format),
    /// The general register `rd` gets a part of `rn`, with zeros above it.
    ToGeneral(Part),
    /// A part of `rd` gets the general register `rn`. Below the high half the register
    /// stays as it is.
    FromGeneral(Part),
    /// `rd` gets a function of `rn` and `rm`.
    Arithmetic {
        /// The function.
        f: Arithmetic,
        /// Format of all operands.
        format: float::Format,
    },
    /// `rd` gets `rn * rm + ra`, rounded once.
    MultiplyAdd {
        /// Whether `rn` gets the other sign before, also if it is a NaN.
        negates_factor: bool,
        /// Whether `ra` does.
        negates_addend: bool,
        /// Format of all operands.
        format: float::Format,
    },
    /// `rd` gets the square root of `rn`.
    SquareRoot(float::Format),
    /// `rd` gets `rn` rounded to an integer, which is a number of the same format.
    Round {
        /// To which one.
        rounding: Option<float::Rounding>,
        /// Whether another number is inexact. Otherwise nothing tells that it is another one.
        raises_inexact: bool,
        /// Format of both.
        format: float::Format,
    },
    /// `rd` gets `rn` in another format.
    Convert {
        /// That of `rn`.
        from: float::Format,
        /// That of `rd`.
        to: float::Format,
    },
    /// Compares `rn` with `rm` and sets NZCV.
    Compare {
        /// Whether it is compared with zero instead.
        zero: bool,
        /// Whether any NaN is invalid, or only a signaling one.
        signaling: bool,
        /// Format of both.
        format: float::Format,
    },
    /// The same if the condition holds. Otherwise NZCV gets the four bits in `amount`.
    CompareIf {
        /// Whether any NaN is invalid, or only a signaling one.
        signaling: bool,
        /// Format of both.
        format: float::Format,
    },
    /// The general register `rd` gets the integer for `rn`, of whose bits `amount` are
    /// behind the binary point.
    ToInteger {
        /// To which integer it is rounded.
        rounding: float::Rounding,
        /// Whether the integer is signed.
        signed: bool,
        /// Its width.
        width: Width,
        /// Format of `rn`.
        format: float::Format,
    },
    /// `rd` gets the number for the integer in the general register `rn`, of whose bits
    /// `amount` are behind the binary point.
    FromInteger {
        /// Whether the integer is signed.
        signed: bool,
        /// Its width.
        width: Width,
        /// Format of `rd`.
        format: float::Format,
    },
}

impl Float {
    /// For `rd`, `rn`, `rm` and `ra`, the format of the number in this vector register.
    /// `None` if it is a general register, or if the instruction does not have it.
    pub const fn numbers(self) -> [Option<float::Format>; 4] {
        match self {
            Self::Constant(format) | Self::FromInteger { format, .. } => {
                [Some(format), None, None, None]
            }
            Self::FromGeneral(part) => [Some(part.format()), None, None, None],
            Self::ToGeneral(part) => [None, Some(part.format()), None, None],
            Self::ToInteger { format, .. }
            | Self::Compare {
                zero: true, format, ..
            } => [None, Some(format), None, None],
            Self::Compare { format, .. } | Self::CompareIf { format, .. } => {
                [None, Some(format), Some(format), None]
            }
            Self::Convert { from, to } => [Some(to), Some(from), None, None],
            Self::Move { format, .. } | Self::SquareRoot(format) | Self::Round { format, .. } => {
                [Some(format), Some(format), None, None]
            }
            Self::Select(format) | Self::Arithmetic { format, .. } => {
                [Some(format), Some(format), Some(format), None]
            }
            Self::MultiplyAdd { format, .. } => [Some(format); 4],
        }
    }

    /// Width of its general register. 64 bits if it has none.
    const fn width(self) -> Width {
        match self {
            Self::ToGeneral(Part::Low(width))
            | Self::FromGeneral(Part::Low(width))
            | Self::ToInteger { width, .. }
            | Self::FromInteger { width, .. } => width,
            _ => Width::X,
        }
    }
}

/// Functions of one lane. Those that count or reverse take its bits, the others a number,
/// which is signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OfOne {
    /// The magnitude. The least number stays as it is.
    Abs,
    /// The magnitude, where that of the least number saturates.
    SaturatedAbs,
    /// `-a`. The least number stays as it is.
    Neg,
    /// `-a`, where the least number saturates.
    SaturatedNeg,
    /// `!a`
    Not,
    /// The bits in reverse order.
    ReverseBits,
    /// What another lane has: those of each part of a register are in reverse order.
    Reverse {
        /// Bytes in a part: 2, 4 or 8.
        size: u8,
    },
    /// The number of ones.
    CountOnes,
    /// The number of zeros above the highest 1.
    CountZeros,
    /// The number of bits below the sign that equal it, up to the first that does not.
    CountSigns,
    /// Ones in all bits if `a == 0`, else 0.
    IsZero,
    /// The same for `a > 0`.
    IsPositive,
    /// The same for `a >= 0`.
    IsNotNegative,
    /// The same for `a < 0`.
    IsNegative,
    /// The same for `a <= 0`.
    IsNotPositive,
    /// An estimate of the reciprocal of an unsigned number of 32 bits.
    Reciprocal,
    /// The same of the reciprocal of its square root.
    ReciprocalSquareRoot,
}

/// Functions of two lanes. Whether these are signed is told beside the function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OfTwo {
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// `a * b`
    Mul,
    /// The product of two polynomials whose coefficients are bits.
    MulPolynomials,
    /// `a + b`, saturated.
    SaturatedAdd,
    /// `a - b`, saturated.
    SaturatedSub,
    /// `(a + b) / 2`, rounded down.
    HalvedAdd,
    /// `(a + b) / 2`, rounded up.
    RoundedHalvedAdd,
    /// `(a - b) / 2`, rounded down.
    HalvedSub,
    /// The larger one.
    Max,
    /// The smaller one.
    Min,
    /// The magnitude of `a - b`, which is unsigned.
    Distance,
    /// `a` shifted left by the signed number in the low byte of `b`, or right if that is
    /// negative.
    Shift {
        /// Whether a shift to the right rounds to the nearest number, or down.
        rounds: bool,
        /// Whether what a shift to the left loses saturates.
        saturates: bool,
    },
    /// The upper half of `2 * a * b`, saturated.
    DoubledHigh {
        /// Whether it is rounded to the nearest number, or down.
        rounds: bool,
    },
    /// Ones in all bits if `a == b`, else 0.
    Equal,
    /// The same for `a > b`.
    Greater,
    /// The same for `a >= b`.
    GreaterOrEqual,
    /// The same for `a & b != 0`.
    AnyCommonBit,
}

/// Functions of two lanes whose result has twice their size. Whether the lanes are signed is
/// told beside the function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LongOfTwo {
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// The magnitude of `a - b`.
    Distance,
    /// `a * b`
    Mul,
    /// The product of two polynomials whose coefficients are bits.
    MulPolynomials,
    /// `2 * a * b`, saturated. So is the sum if it is accumulated.
    DoubledMul,
}

/// What becomes of the number that a lane of `rd` had.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Accumulation {
    /// The result replaces it.
    None,
    /// The result is added to it.
    Add,
    /// The result is subtracted from it.
    Sub,
}

/// How a number gets into a lane that may be too small for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Narrowing {
    /// It loses its upper bits.
    Cut,
    /// A signed one saturates to a signed one.
    Signed,
    /// An unsigned one saturates to an unsigned one.
    Unsigned,
    /// A signed one saturates to an unsigned one.
    SignedToUnsigned,
}

/// How one number for floating point compares with another one. None of these holds for a NaN.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Relation {
    /// `a == b`. Only a signaling NaN is invalid, where for the others any NaN is.
    Equal,
    /// `a > b`
    Greater,
    /// `a >= b`
    GreaterOrEqual,
    /// `a < b`
    Less,
    /// `a <= b`
    LessOrEqual,
}

/// Functions of a lane with a number for floating point. An integer that is converted has the
/// size of the number, and the immediate says how many of its bits are behind the binary point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OfNumber {
    /// The same number with this sign, also if it is a NaN. This does not depend on `FPCR`.
    Sign(NewSign),
    /// The square root.
    SquareRoot,
    /// The number rounded to an integer, which is a number of the same format.
    Round {
        /// To which one. `None` is as `FPCR` tells.
        rounding: Option<float::Rounding>,
        /// Whether another number is inexact. Otherwise nothing tells that it is another one.
        raises_inexact: bool,
    },
    /// An estimate of the reciprocal.
    Reciprocal,
    /// The same of the reciprocal of its square root.
    ReciprocalSquareRoot,
    /// A power of two about as large as the reciprocal, with the same sign.
    ReciprocalExponent,
    /// The integer for the number.
    ToInteger {
        /// To which one it is rounded.
        rounding: float::Rounding,
        /// Whether it is signed.
        signed: bool,
    },
    /// The number for an integer.
    FromInteger {
        /// Whether that is signed.
        signed: bool,
    },
    /// Ones in all bits if the number compares like this with zero, else 0.
    CompareZero(Relation),
}

/// Functions of two lanes with numbers for floating point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OfNumbers {
    /// A number.
    Arithmetic(Arithmetic),
    /// Ones in all bits if the numbers compare like this, else 0.
    Compare(Relation),
    /// The same for their magnitudes.
    CompareMagnitudes(Relation),
}

/// Orders of lanes of `rn` and `rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Permutation {
    /// Every other lane of `rn`, and then of `rm`.
    Unzip,
    /// Every other lane of `rn`, each with the one of `rm` in the same place behind it.
    Transpose,
    /// The lanes of half of `rn`, each with the one of `rm` in the same place behind it.
    Zip,
}

/// Which bits of `rd` change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Choice {
    /// Those that are 1 get `rn`, and the others `rm`.
    ByTarget,
    /// Those get `rn` that are 1 in `rm`.
    IfSet,
    /// Those get `rn` that are 0 in `rm`.
    IfClear,
}

/// What an instruction does with the lanes of vector registers, as bits, integers and numbers
/// for floating point.
///
/// [`Inst::lane_size`] tells how large they are, and [`Inst::amount`] has the number of a lane
/// and how many bytes of each register are used: 8 or 16. What is above these in `rd` gets
/// zeros, if nothing else is said. Where the lanes of two registers differ in size, all 16
/// bytes of the one with the larger lanes are used, and half of the other one: its low half,
/// or with 16 bytes its high one.
/// A result that does not fit its lane loses its upper bits. One that saturates is the
/// nearest number that fits instead, and sets QC of `FPSR` if that is another one.
/// Numbers for floating point depend on `FPCR`, and what any lane raises sets flags of `FPSR`.
///
/// If it is `scalar`, only the lowest lane of each register is used, or the one that the
/// instruction names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vector {
    /// Each lane of `rd` gets a function of that of `rn`.
    One {
        /// The function.
        f: OfOne,
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets a function of those of `rn` and `rm`.
    Two {
        /// The function.
        f: OfTwo,
        /// Whether its operands are signed.
        signed: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets such a function added.
    Accumulate {
        /// The function.
        f: OfTwo,
        /// Whether its operands are signed.
        signed: bool,
        /// Whether it is subtracted instead.
        sub: bool,
    },
    /// Each lane of `rd` gets that of `rn` added, saturated. One of them is signed.
    AddOther {
        /// Whether `rd` is the signed one.
        signed: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// The lanes of `rd` get a function of each two neighbours in `rn`, and then in `rm`.
    Pairs {
        /// The function.
        f: OfTwo,
        /// Whether its operands are signed.
        signed: bool,
    },
    /// The lanes of `rd`, which are twice as large, get the sum of each two neighbours in
    /// `rn`.
    PairSums {
        /// Whether these are signed.
        signed: bool,
        /// Whether they get it added to what they have.
        accumulates: bool,
    },
    /// `rd` gets one lane, a function of all lanes of `rn`.
    Reduce {
        /// The function of two, which is applied until one is left.
        f: OfTwo,
        /// Whether its operands are signed.
        signed: bool,
        /// Whether the result is twice as large as a lane of `rn`.
        long: bool,
    },
    /// The low half of `rd` gets the sum of both halves of `rn`.
    AddHalves,
    /// `rd` gets a function of all bits of `rn` and `rm`.
    Bitwise(Alu),
    /// Bits of `rd` are replaced.
    Choose(Choice),
    /// The lanes of `rd` get those of `rn`, which are twice as large, shifted right by the
    /// immediate. It is 0 for an instruction without one. In the high half of `rd`, the low
    /// one stays.
    Narrow {
        /// What happens to a number that does not fit.
        how: Narrowing,
        /// Whether the shift rounds to the nearest number, or down.
        rounds: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// The lanes of `rd`, which are twice as large, get those of `rn` shifted left by the
    /// immediate.
    Widen {
        /// Whether they are signed.
        signed: bool,
    },
    /// The lanes of `rd`, which are twice as large, get a function of those of `rn` and `rm`.
    Long {
        /// The function.
        f: LongOfTwo,
        /// Whether its operands are signed.
        signed: bool,
        /// Whether `rd` is replaced or changed.
        accumulation: Accumulation,
        /// Whether the second operand is always the lane of `rm` that the instruction names.
        by_element: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// The lanes of `rd` get those of `rn`, which are as large, plus those of `rm`, which are
    /// half as large.
    Wide {
        /// Whether these are signed.
        signed: bool,
        /// Whether they are subtracted instead.
        sub: bool,
    },
    /// The lanes of `rd` get the upper halves of the sums of those of `rn` and `rm`, which are
    /// twice as large. In the high half of `rd`, the low one stays.
    HighHalf {
        /// Whether `rm` is subtracted instead.
        sub: bool,
        /// Whether the upper half is rounded to the nearest number, or down.
        rounds: bool,
    },
    /// Each lane of `rd` gets a function of that of `rn` and the one of `rm` that the
    /// instruction names. Both are signed.
    ByElement {
        /// The function.
        f: OfTwo,
        /// Whether `rd` is replaced or changed.
        accumulation: Accumulation,
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets that of `rn` shifted left by the immediate.
    ShiftLeft {
        /// What happens to a number that does not fit.
        how: Narrowing,
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets that of `rn` shifted right by the immediate, at most by its
    /// size.
    ShiftRight {
        /// Whether it is signed.
        signed: bool,
        /// Whether the shift rounds to the nearest number, or down.
        rounds: bool,
        /// Whether `rd` gets it added to what it has.
        accumulates: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// The same, or left, where the bits of `rd` stay that get none of `rn`.
    ShiftInsert {
        /// Whether it is shifted right, or left.
        right: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// `rd` gets lanes of `rn` and `rm`.
    Permute {
        /// Which, and where.
        how: Permutation,
        /// Whether the odd lanes are taken, or the upper half, instead of the others.
        second: bool,
    },
    /// `rd` gets the bytes of `rn` from the one with the number of a lane on, and those of `rm`
    /// above them.
    Extract,
    /// Each byte of `rd` gets one of some registers from `rn` on, whose number is in `rm`.
    Table {
        /// How many registers, from 1 to 4. V0 follows V31.
        registers: u8,
        /// Whether `rd` keeps a byte for a number without one, or gets 0.
        keeps: bool,
    },
    /// Each lane of `rd` gets the same one of `rn`.
    Duplicate {
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets the low bits of the general register `rn`.
    DuplicateGeneral,
    /// A lane of `rd` gets one of `rn`, whose number is the immediate. The others stay.
    Insert,
    /// A lane of `rd` gets the low bits of the general register `rn`. The others stay.
    InsertGeneral,
    /// The general register `rd` gets a lane of `rn`.
    ToGeneral {
        /// Whether its sign fills the rest, or zeros.
        signed: bool,
        /// Width of the general register.
        width: Width,
    },
    /// Each half of `rd` gets the immediate.
    Constant {
        /// Whether all its bits are inverted before.
        inverted: bool,
    },
    /// Each half of `rd` gets a function of itself and the immediate.
    BitwiseConstant(Alu),
    /// Each lane of `rd` gets a function of that of `rn`, which is a number for floating point.
    OneNumber {
        /// The function.
        f: OfNumber,
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets a function of such numbers in `rn` and `rm`.
    TwoNumbers {
        /// The function.
        f: OfNumbers,
        /// Whether the number of `rm` is the one that the instruction names, for every lane.
        by_element: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// Each lane of `rd` gets the product of such numbers in `rn` and `rm` added, and is rounded
    /// once.
    MultiplyAddNumbers {
        /// Whether that of `rn` gets the other sign before, also if it is a NaN.
        negates_factor: bool,
        /// Whether the number of `rm` is the one that the instruction names, for every lane.
        by_element: bool,
        /// Whether there is only one.
        scalar: bool,
    },
    /// The lanes of `rd` get a function of each two neighbours in `rn`, and then in `rm`.
    NumberPairs(Arithmetic),
    /// `rd` gets one number, a function of all those that are used of `rn`. With four it is that
    /// of the lower two and the upper two, and then of both results.
    ReduceNumbers {
        /// The function of two.
        f: Arithmetic,
        /// Whether two are used, or four.
        is_pair: bool,
    },
    /// The lanes of `rd`, which are twice as large, get the numbers of `rn` in their format.
    WidenNumbers,
    /// The lanes of `rd` get the numbers of `rn`, which are twice as large, in their format. In
    /// the high half of `rd`, the low one stays.
    NarrowNumbers {
        /// Whether they are rounded to odd, or as `FPCR` tells.
        to_odd: bool,
        /// Whether there is only one.
        scalar: bool,
    },
}

impl Vector {
    /// Whether it computes with numbers for floating point as `FPCR` tells, and can set the
    /// flags of `FPSR` for that.
    pub const fn depends_on_settings(self) -> bool {
        match self {
            Self::OneNumber { f, .. } => !matches!(f, OfNumber::Sign(_)),
            _ => self.has_numbers(),
        }
    }

    /// Whether its lanes are numbers for floating point. Those of an immediate are only bits.
    pub(super) const fn has_numbers(self) -> bool {
        matches!(
            self,
            Self::OneNumber { .. }
                | Self::TwoNumbers { .. }
                | Self::MultiplyAddNumbers { .. }
                | Self::NumberPairs(_)
                | Self::ReduceNumbers { .. }
                | Self::WidenNumbers
                | Self::NarrowNumbers { .. }
        )
    }

    /// Whether it sets QC if a lane saturates.
    pub const fn saturates(self) -> bool {
        match self {
            Self::One { f, .. } => matches!(f, OfOne::SaturatedAbs | OfOne::SaturatedNeg),
            Self::Two { f, .. } => matches!(
                f,
                OfTwo::SaturatedAdd
                    | OfTwo::SaturatedSub
                    | OfTwo::DoubledHigh { .. }
                    | OfTwo::Shift {
                        saturates: true,
                        ..
                    }
            ),
            Self::AddOther { .. } => true,
            Self::ByElement { f, .. } => matches!(f, OfTwo::DoubledHigh { .. }),
            Self::Narrow { how, .. } | Self::ShiftLeft { how, .. } => {
                !matches!(how, Narrowing::Cut)
            }
            Self::Long { f, .. } => matches!(f, LongOfTwo::DoubledMul),
            _ => false,
        }
    }

    /// Whether it is about the lowest lane of each register only.
    pub const fn is_scalar(self) -> bool {
        matches!(
            self,
            Self::One { scalar: true, .. }
                | Self::Two { scalar: true, .. }
                | Self::AddOther { scalar: true, .. }
                | Self::Narrow { scalar: true, .. }
                | Self::Long { scalar: true, .. }
                | Self::ByElement { scalar: true, .. }
                | Self::ShiftLeft { scalar: true, .. }
                | Self::ShiftRight { scalar: true, .. }
                | Self::ShiftInsert { scalar: true, .. }
                | Self::Duplicate { scalar: true }
                | Self::OneNumber { scalar: true, .. }
                | Self::TwoNumbers { scalar: true, .. }
                | Self::MultiplyAddNumbers { scalar: true, .. }
                | Self::NarrowNumbers { scalar: true, .. }
        )
    }

    /// The least and the largest lane that it can have, as binary logarithms of bytes, and of
    /// two sizes the smaller one.
    /// Other sizes are reserved, as are lanes of 8 bytes where only 8 bytes of a register
    /// are used.
    const fn lane_sizes(self) -> (u8, u8) {
        match self {
            Self::One { f, .. } => match f {
                OfOne::Not | OfOne::ReverseBits | OfOne::CountOnes => (0, 0),
                OfOne::Reverse { size } => (0, size.trailing_zeros() as u8 - 1),
                OfOne::CountZeros | OfOne::CountSigns => (0, 2),
                OfOne::Reciprocal | OfOne::ReciprocalSquareRoot => (2, 2),
                _ => (0, 3),
            },
            Self::Two { f, .. } | Self::Pairs { f, .. } => match f {
                OfTwo::MulPolynomials => (0, 0),
                OfTwo::DoubledHigh { .. } => (1, 2),
                OfTwo::Mul
                | OfTwo::HalvedAdd
                | OfTwo::RoundedHalvedAdd
                | OfTwo::HalvedSub
                | OfTwo::Max
                | OfTwo::Min
                | OfTwo::Distance => (0, 2),
                _ => (0, 3),
            },
            Self::Accumulate { .. }
            | Self::PairSums { .. }
            | Self::Reduce { .. }
            | Self::Narrow { .. }
            | Self::Widen { .. }
            | Self::Wide { .. }
            | Self::HighHalf { .. } => (0, 2),
            Self::Long { f, by_element, .. } => match f {
                LongOfTwo::MulPolynomials => (0, 0),
                LongOfTwo::DoubledMul => (1, 2),
                _ if by_element => (1, 2),
                _ => (0, 2),
            },
            Self::ByElement { .. } => (1, 2),
            Self::ToGeneral { signed, width } => match (signed, width) {
                (true, Width::W) => (0, 1),
                (true, Width::X) | (false, Width::W) => (0, 2),
                (false, Width::X) => (3, 3),
            },
            Self::AddOther { .. }
            | Self::ShiftLeft { .. }
            | Self::ShiftRight { .. }
            | Self::ShiftInsert { .. }
            | Self::AddHalves
            | Self::Permute { .. }
            | Self::Duplicate { .. }
            | Self::DuplicateGeneral
            | Self::Insert
            | Self::InsertGeneral => (0, 3),
            Self::Bitwise(_)
            | Self::Choose(_)
            | Self::Extract
            | Self::Table { .. }
            | Self::Constant { .. }
            | Self::BitwiseConstant(_) => (0, 0),
            Self::OneNumber { .. }
            | Self::TwoNumbers { .. }
            | Self::MultiplyAddNumbers { .. }
            | Self::NumberPairs(_)
            | Self::ReduceNumbers { .. } => (2, 3),
            Self::WidenNumbers | Self::NarrowNumbers { .. } => (1, 2),
        }
    }
}

/// What an instruction does. Sizes are in bytes.
///
/// Number 31 names the zero register, except where [`Op::rd_is_sp`] and
/// [`Op::rn_is_sp`] say that it is the stack pointer. Of the vector registers it is
/// one like the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// `rd` gets the address of the instruction plus the immediate.
    Adr {
        /// Whether the low 12 bits of that address count as zeros.
        page: bool,
    },
    /// `rd` gets the immediate.
    Move(Width),
    /// The immediate, 16 bits that start at bit `amount`, replaces these bits of
    /// `rd`.
    MoveKeep(Width),
    /// `rd` gets a function of `rn` and a second operand.
    Alu {
        /// The function.
        f: Alu,
        /// Where its second operand is.
        second: Second,
        /// Whether NZCV is set.
        flags: bool,
        /// Width of all operands.
        width: Width,
    },
    /// `rd` gets `rn` plus `rm` plus the carry flag.
    Carry {
        /// Whether the complement of `rm` is added, which subtracts.
        sub: bool,
        /// Whether NZCV is set.
        flags: bool,
        /// Width of all operands.
        width: Width,
    },
    /// Compares `rn` and sets NZCV if the condition holds. Otherwise NZCV gets
    /// the four bits in `amount`.
    CompareIf {
        /// Whether the second operand is subtracted, or added.
        sub: bool,
        /// Whether the second operand is the immediate, or `rm`.
        immediate: bool,
        /// Width of all operands.
        width: Width,
    },
    /// `rd` gets `rn` if the condition holds, else something made of `rm`.
    Select {
        /// What it gets otherwise.
        other: Other,
        /// Width of all operands.
        width: Width,
    },
    /// Moves a bit field from `rn` to `rd`. With `r` the immediate and `s` the
    /// amount: if `s >= r`, bits `s:r` go to the bottom, otherwise bits `s:0`
    /// go to bit `width - r`.
    Bitfield {
        /// What the other bits get.
        rest: Rest,
        /// Width of all operands.
        width: Width,
    },
    /// `rd` gets the bits that start at bit `amount` of `rm`, with `rn` above.
    Extract(Width),
    /// `rd` gets `rn` shifted by `rm` modulo the width.
    ShiftBy(Shift, Width),
    /// `rd` gets `ra + rn * rm`.
    Multiply {
        /// Whether the product is subtracted from `ra` instead.
        sub: bool,
        /// Width of all operands.
        width: Width,
    },
    /// The same with 64 bits, where `rn` and `rm` have 32.
    MultiplyLong {
        /// Whether these are signed.
        signed: bool,
        /// Whether the product is subtracted from `ra` instead.
        sub: bool,
    },
    /// `rd` gets the high 64 bits of `rn * rm`.
    MultiplyHigh {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// `rd` gets `rn / rm`, rounded toward zero, and 0 if `rm` is 0.
    Divide {
        /// Whether the operands are signed.
        signed: bool,
        /// Width of all operands.
        width: Width,
    },
    /// `rd` gets the checksum in `rn` continued with the low bytes of `rm`.
    Crc32 {
        /// Whether the polynomial is that of CRC-32C.
        castagnoli: bool,
        /// 1, 2, 4 or 8.
        size: u8,
    },
    /// `rd` gets the bits of `rn` in reverse order.
    ReverseBits(Width),
    /// `rd` gets `rn` with the bytes in each part of it in reverse order.
    ReverseBytes {
        /// Bytes in a part: 2, 4 or 8.
        size: u8,
        /// Width of both registers.
        width: Width,
    },
    /// `rd` gets the number of zeros above the highest 1 of `rn`.
    CountZeros(Width),
    /// `rd` gets the number of bits below the sign of `rn` that equal it, up
    /// to the first that does not.
    CountSigns(Width),
    /// Jumps by the immediate.
    Branch {
        /// Whether `x30` gets the address of the next instruction.
        link: bool,
    },
    /// Jumps by the immediate if the condition holds.
    BranchIf,
    /// Jumps by the immediate depending on whether `rd` is zero.
    BranchOnZero {
        /// Whether it jumps for zero, or for anything else.
        zero: bool,
        /// Width of the register.
        width: Width,
    },
    /// Jumps by the immediate depending on bit `amount` of `rd`.
    BranchOnBit {
        /// Whether it jumps for 1, or for 0.
        set: bool,
    },
    /// Jumps to the address in `rn`.
    BranchRegister(Jump),
    /// Causes an exception; the immediate is for its handler.
    Exception(Exception),
    /// Returns from an exception.
    ExceptionReturn,
    /// The immediate tells which hint. One without a meaning does nothing.
    Hint,
    /// Orders what the immediate names, a domain and kinds of accesses.
    Barrier(Barrier),
    /// Forgets the address that an exclusive load has marked.
    ClearExclusive,
    /// Writes the immediate to a part of PSTATE. `amount` is op1 and op2 in six
    /// bits; those that name no part make the instruction UNDEFINED.
    SetState,
    /// Maintains caches or translations, with `rd` as operand. The immediate
    /// is op0, op1, CRn, CRm and op2 in 16 bits, as for the next three.
    System,
    /// The same with a result, in `rd`.
    SystemResult,
    /// `rd` gets a system register.
    ReadControl,
    /// A system register gets `rd`.
    WriteControl,
    /// `rd` gets memory.
    Load {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Whether the sign fills the rest of the register, or zeros.
        signed: bool,
        /// Width of the register.
        width: Width,
        /// Where in memory.
        mode: Mode,
        /// Whether the access has the rights of EL0.
        unprivileged: bool,
    },
    /// Memory gets `rd`.
    Store {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Where in memory.
        mode: Mode,
        /// Whether the access has the rights of EL0.
        unprivileged: bool,
    },
    /// `rd` and `ra` get two values that follow each other in memory.
    LoadPair {
        /// Size of each: 4 or 8.
        size: u8,
        /// Whether the sign fills the rest of 64 bits, or zeros.
        signed: bool,
        /// Where in memory.
        mode: Mode,
    },
    /// Memory gets `rd` and after it `ra`.
    StorePair {
        /// Size of each: 4 or 8.
        size: u8,
        /// Where in memory.
        mode: Mode,
    },
    /// The vector register `rd` gets memory, and zeros above it.
    LoadVector {
        /// 1, 2, 4, 8 or 16.
        size: u8,
        /// Where in memory.
        mode: Mode,
    },
    /// Memory gets the low bytes of the vector register `rd`.
    StoreVector {
        /// 1, 2, 4, 8 or 16.
        size: u8,
        /// Where in memory.
        mode: Mode,
    },
    /// The vector registers `rd` and `ra` get two values that follow each other in
    /// memory, and zeros above them.
    LoadVectorPair {
        /// Size of each: 4, 8 or 16.
        size: u8,
        /// Where in memory.
        mode: Mode,
    },
    /// Memory gets the low bytes of the vector register `rd` and after them those of
    /// `ra`.
    StoreVectorPair {
        /// Size of each: 4, 8 or 16.
        size: u8,
        /// Where in memory.
        mode: Mode,
    },
    /// The vector registers from `rd` on get a structure from memory at `rn`. If it has
    /// other lanes than [`Lanes::One`], and only 8 bytes of each register are used, the
    /// bytes above get zeros.
    LoadStructure(Structure),
    /// Memory at `rn` gets a structure from the vector registers from `rd` on, never of
    /// [`Lanes::Every`].
    StoreStructure(Structure),
    /// Computes with numbers for floating point, or moves them between registers.
    Float(Float),
    /// Computes with the lanes of vector registers, or moves them.
    Vector(Vector),
    /// Says that memory will be needed, which has no effect here. `rd` is the
    /// kind of access.
    Prefetch,
    /// `rd` gets memory at `rn`, before every later access.
    LoadAcquire {
        /// 1, 2, 4 or 8.
        size: u8,
    },
    /// Memory at `rn` gets `rd`, after every earlier access.
    StoreRelease {
        /// 1, 2, 4 or 8.
        size: u8,
    },
    /// `rd` gets memory at `rn`, which is marked for an exclusive store.
    LoadExclusive {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Whether `ra` gets as many bytes that follow.
        pair: bool,
        /// Whether it comes before every later access.
        acquire: bool,
    },
    /// Memory at `rn` gets `rd` if it is still marked. `rm` gets 0 if it was,
    /// else 1.
    StoreExclusive {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Whether `ra` goes to the bytes that follow.
        pair: bool,
        /// Whether it comes after every earlier access.
        release: bool,
    },
    /// Memory at `rn` gets `rd` if it equals `rm`, which gets the old value.
    CompareSwap {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Whether `rd` and `rm` each stand for two registers, theirs and the
        /// next one.
        pair: bool,
        /// Which accesses it is ordered with.
        order: Order,
    },
    /// Replaces memory at `rn` by a function of it and `rm`; `rd` gets the old
    /// value.
    Atomic {
        /// The function.
        f: Update,
        /// 1, 2, 4 or 8.
        size: u8,
        /// Which accesses it is ordered with. If `rd` is the zero register,
        /// `acquire` has no effect.
        order: Order,
    },
}

impl Op {
    /// Width of the registers that it computes with. Where they are not all the
    /// same, and where it computes nothing, 64 bits.
    pub(super) const fn width(self) -> Width {
        match self {
            Self::Move(width)
            | Self::MoveKeep(width)
            | Self::Alu { width, .. }
            | Self::Carry { width, .. }
            | Self::CompareIf { width, .. }
            | Self::Select { width, .. }
            | Self::Bitfield { width, .. }
            | Self::Extract(width)
            | Self::ShiftBy(_, width)
            | Self::Multiply { width, .. }
            | Self::Divide { width, .. }
            | Self::ReverseBits(width)
            | Self::ReverseBytes { width, .. }
            | Self::CountZeros(width)
            | Self::CountSigns(width)
            | Self::BranchOnZero { width, .. } => width,
            Self::Float(float) => float.width(),
            Self::Vector(Vector::ToGeneral { width, .. }) => width,
            _ => Width::X,
        }
    }

    /// Bytes that it moves between memory and one register, by which offsets
    /// are scaled. Structures have elements instead, see [`Inst::element_size`].
    pub(super) const fn size(self) -> u8 {
        match self {
            Self::Load { size, .. }
            | Self::Store { size, .. }
            | Self::LoadPair { size, .. }
            | Self::StorePair { size, .. }
            | Self::LoadVector { size, .. }
            | Self::StoreVector { size, .. }
            | Self::LoadVectorPair { size, .. }
            | Self::StoreVectorPair { size, .. }
            | Self::LoadAcquire { size }
            | Self::StoreRelease { size }
            | Self::LoadExclusive { size, .. }
            | Self::StoreExclusive { size, .. }
            | Self::CompareSwap { size, .. }
            | Self::Atomic { size, .. } => size,
            _ => 8,
        }
    }

    /// The structure that it loads or stores, if it does.
    pub const fn structure(self) -> Option<Structure> {
        match self {
            Self::LoadStructure(structure) | Self::StoreStructure(structure) => Some(structure),
            _ => None,
        }
    }

    /// Whether number 31 in `rd` is the stack pointer, not the zero register.
    pub const fn rd_is_sp(self) -> bool {
        matches!(
            self,
            Self::Alu {
                second: Second::Immediate | Second::Extension,
                flags: false,
                ..
            }
        )
    }

    /// Whether number 31 in `rn` is the stack pointer, not the zero register.
    pub const fn rn_is_sp(self) -> bool {
        match self {
            Self::Alu { f, second, .. } => match second {
                Second::Immediate => matches!(f, Alu::Add | Alu::Sub),
                Second::Register => false,
                Second::Extension => true,
            },
            Self::Load { .. }
            | Self::Store { .. }
            | Self::LoadPair { .. }
            | Self::StorePair { .. }
            | Self::LoadVector { .. }
            | Self::StoreVector { .. }
            | Self::LoadVectorPair { .. }
            | Self::StoreVectorPair { .. }
            | Self::LoadStructure(_)
            | Self::StoreStructure(_)
            | Self::Prefetch
            | Self::LoadAcquire { .. }
            | Self::StoreRelease { .. }
            | Self::LoadExclusive { .. }
            | Self::StoreExclusive { .. }
            | Self::CompareSwap { .. }
            | Self::Atomic { .. } => true,
            _ => false,
        }
    }
}

/// Where the operands are, and how they are written in assembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// `rd, target`
    PcRelative,
    /// `rd, rn, #imm`, the immediate being 12 bits, or 12 bits above 12 zeros
    /// if the amount is 12.
    AddImmediate,
    /// `rd, rn, #imm`, the immediate being a repeated pattern of bits.
    Bitmask,
    /// `rd, #imm`, made of 16 bits that start at bit `amount`.
    MoveWide,
    /// The same with every bit of the result inverted.
    MoveInverted,
    /// `rd, rn, #imm, #amount`
    Bitfield,
    /// `rd, rn, rm, #amount`
    Extract,
    /// `rd, rn, rm, lsl #amount`
    Shifted,
    /// `rd, rn, rm, uxtb #amount`
    Extended,
    /// `rd, rn`
    Two,
    /// `rd, rn, rm`
    Three,
    /// `rd, rn, rm, ra`
    Four,
    /// `rn, rm, #amount, cond`
    CompareRegister,
    /// `rn, #imm, #amount, cond`
    CompareImmediate,
    /// `rd, rn, rm, cond`
    Select,
    /// `target`
    Branch,
    /// The same with a condition, which is a part of the name.
    BranchIf,
    /// `rd, target`
    BranchOnZero,
    /// `rd, #amount, target`
    BranchOnBit,
    /// `rn`
    BranchRegister,
    /// `#imm`, 16 bits.
    Number,
    /// `#imm`, 7 bits, most of which have names.
    Hint,
    /// `#imm`, 4 bits, most of which have names.
    Domain,
    /// `#imm`, 4 bits, which are not written if they are 15.
    Optional,
    /// The name of a part of PSTATE, `#imm`.
    State,
    /// `#op1, Cn, Cm, #op2, rd`
    System,
    /// `rd, #op1, Cn, Cm, #op2`
    SystemResult,
    /// `rd, register`
    ReadControl,
    /// `register, rd`
    WriteControl,
    /// No operands.
    None,
    /// `rd, target`
    LoadLiteral,
    /// `rd, [rn, #imm]`, the immediate being a multiple of the size.
    Scaled,
    /// The same with a signed number of bytes, or indexed as its mode says.
    Unscaled,
    /// `rd, [rn, rm, lsl #amount]`. The immediate is 1 if the amount is
    /// written, which can be 0.
    RegisterOffset,
    /// `rd, ra, [rn, #imm]`, or indexed as its mode says.
    Pair,
    /// `rd, [rn]`
    Base,
    /// `rd, ra, [rn]`
    BasePair,
    /// `rm, rd, [rn]`
    Status,
    /// `rm, rd, ra, [rn]`
    StatusPair,
    /// `rm, rm + 1, rd, rd + 1, [rn]`
    SwapPair,
    /// `{registers}, [rn]`, and behind it what is added to `rn`. The registers are
    /// written with their lanes, or with the number of one.
    Structure,
    /// `rn, rm`
    Compare,
    /// `rn, #0.0`
    CompareZero,
    /// `rd, #imm`, made of 8 bits and written as a decimal number.
    FloatImmediate,
    /// `rd, rn, #amount`
    FixedPoint,
    /// `rd, rn`, where `rn` is the upper half of a vector register.
    FromUpper,
    /// `rd, rn`, where `rd` is the upper half of a vector register.
    ToUpper,
    /// `rd, rn`, each written with its lanes, or as one if it has only one.
    LanesTwo,
    /// `rd, rn, rm`, written like that.
    LanesThree,
    /// `rd, rn, rm[lane]`, where `rd` and `rn` are written like that.
    LanesElement,
    /// `rd, rn, #imm`, written like that, the immediate being the distance of a shift, or how
    /// many bits of an integer are behind the binary point.
    LanesShift,
    /// `rd, rn, #0`, written like that, or `#0.0` for numbers for floating point.
    LanesZero,
    /// `rd, rn, #size`, written like that, with the size of a lane of `rn` in bits.
    LanesSize,
    /// `rd, rn`, each written with its bytes.
    BytesTwo,
    /// `rd, rn, rm`, written like that.
    BytesThree,
    /// `rd, rn, rm, #lane`, written like that.
    BytesExtract,
    /// `rd, {registers}, rm`, written like that.
    Table,
    /// `rd, rn[lane]`
    FromLane,
    /// `rd, rn`, where `rn` is a general register and `rd` is written with its lanes.
    ToLanes,
    /// `rd[lane], rn`, where `rn` is a general register.
    ToLane,
    /// `rd[lane], rn[imm]`
    LaneToLane,
    /// `rd, #imm`, made of 8 bits that are shifted left in each lane of `rd`, or of ones and
    /// zeros in whole bytes. `rd` is written with its lanes.
    LanesImmediate,
    /// `rd, #imm`, made of 8 bits and written as a decimal number for floating point. `rd` is
    /// written with its lanes.
    LanesNumber,
}

/// One row of the table.
#[derive(Debug)]
pub struct Encoding {
    /// What the Arm manual calls it.
    pub name: &'static str,
    /// Bits that identify the instruction. Those of a [`Format::LanesShift`] leave open words
    /// that are not part of it: where bits 22 to 19 are 0, there is no size of a lane, and the
    /// word is one of [`Format::LanesImmediate`] or none.
    pub mask: u32,
    /// What these bits are.
    pub bits: u32,
    /// Where its operands are.
    pub format: Format,
    /// What it does.
    pub op: Op,
}

impl Encoding {
    /// Whether a word is one of this instruction.
    fn matches(&self, raw: u32) -> bool {
        raw & self.mask == self.bits
            && (self.format != Format::LanesShift || raw & SIZE_OF_SHIFT != 0)
    }
}

/// A decoded instruction. What it does not have is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inst {
    /// What it does.
    pub op: Op,
    /// Number of the register `Rd`, which gets the result, or `Rt`, which is
    /// loaded, stored or tested.
    pub rd: u8,
    /// Number of `Rn`, the first operand or the base of an address.
    pub rn: u8,
    /// Number of `Rm`, the second operand or what is added to the base behind a
    /// structure, or `Rs`, the operand of an atomic function or the status of an
    /// exclusive store.
    pub rm: u8,
    /// Number of `Ra`, the third operand, or `Rt2`, the second register that is
    /// loaded or stored.
    pub ra: u8,
    /// The immediate in its final form: scaled, shifted, expanded, and
    /// sign-extended to 64 bits. An operand of 32 bits has zeros above, and so has a
    /// number for floating point, of which it is the bits. Of a structure it is the size.
    /// For the lanes of vector registers it is what each half gets, the number of the
    /// second lane that the instruction names, the distance of a shift, from 0 to 64, or how
    /// many bits of an integer are behind the binary point, which is as many.
    pub imm: u64,
    /// A second, small number: an amount to shift by, or see [`Op`] and [`Float`]. Where
    /// these speak of bits behind the binary point, an integer has 0. Of a structure and of
    /// an [`Op::Vector`] it has the number of a lane in bits 3 to 0, the binary logarithm of
    /// the size of an element or a lane in bits 5 and 4, and in bit 6 whether 16 bytes of
    /// each register are used, or 8. An immediate for each lane has in place of the number
    /// of a lane how many bytes it was shifted by.
    pub amount: u8,
    /// A condition as the Arm manual numbers them, from 0 to 15.
    pub cond: u8,
    /// What happens to `rm` before it is used.
    pub modifier: Modifier,
    /// The row of the table.
    pub(super) row: u16,
}

const fn row(name: &'static str, mask: u32, bits: u32, format: Format, op: Op) -> Encoding {
    Encoding {
        name,
        mask,
        bits,
        format,
        op,
    }
}

const fn alu(f: Alu, second: Second, width: Width) -> Op {
    Op::Alu {
        f,
        second,
        flags: false,
        width,
    }
}

const fn flags(f: Alu, second: Second, width: Width) -> Op {
    Op::Alu {
        f,
        second,
        flags: true,
        width,
    }
}

const fn load(size: u8, width: Width, mode: Mode) -> Op {
    Op::Load {
        size,
        signed: false,
        width,
        mode,
        unprivileged: false,
    }
}

const fn signed(size: u8, width: Width, mode: Mode) -> Op {
    Op::Load {
        size,
        signed: true,
        width,
        mode,
        unprivileged: false,
    }
}

const fn store(size: u8, mode: Mode) -> Op {
    Op::Store {
        size,
        mode,
        unprivileged: false,
    }
}

const fn load_vector(size: u8, mode: Mode) -> Op {
    Op::LoadVector { size, mode }
}

const fn store_vector(size: u8, mode: Mode) -> Op {
    Op::StoreVector { size, mode }
}

const fn load_vectors(size: u8, mode: Mode) -> Op {
    Op::LoadVectorPair { size, mode }
}

const fn store_vectors(size: u8, mode: Mode) -> Op {
    Op::StoreVectorPair { size, mode }
}

const fn load_structure(registers: u8, lanes: Lanes) -> Op {
    Op::LoadStructure(Structure {
        registers,
        lanes,
        moves_base: false,
    })
}

const fn store_structure(registers: u8, lanes: Lanes) -> Op {
    Op::StoreStructure(Structure {
        registers,
        lanes,
        moves_base: false,
    })
}

/// A load or store of a structure that changes its base.
const fn moving(mut op: Op) -> Op {
    match &mut op {
        Op::LoadStructure(structure) | Op::StoreStructure(structure) => {
            structure.moves_base = true;
        }
        _ => panic!("no structure"),
    }
    op
}

/// A load or store of [`Mode::Offset`] with the rights of EL0.
const fn unprivileged(mut op: Op) -> Op {
    match &mut op {
        Op::Load { unprivileged, .. } | Op::Store { unprivileged, .. } => *unprivileged = true,
        _ => panic!("neither a load nor a store"),
    }
    op
}

const fn arithmetic(f: Arithmetic, format: float::Format) -> Op {
    Op::Float(Float::Arithmetic { f, format })
}

const fn multiply_add(negates_factor: bool, negates_addend: bool, format: float::Format) -> Op {
    Op::Float(Float::MultiplyAdd {
        negates_factor,
        negates_addend,
        format,
    })
}

const fn move_number(sign: NewSign, format: float::Format) -> Op {
    Op::Float(Float::Move { sign, format })
}

const fn round(
    rounding: Option<float::Rounding>,
    raises_inexact: bool,
    format: float::Format,
) -> Op {
    Op::Float(Float::Round {
        rounding,
        raises_inexact,
        format,
    })
}

const fn convert(from: float::Format, to: float::Format) -> Op {
    Op::Float(Float::Convert { from, to })
}

const fn compare(zero: bool, signaling: bool, format: float::Format) -> Op {
    Op::Float(Float::Compare {
        zero,
        signaling,
        format,
    })
}

const fn compare_if(signaling: bool, format: float::Format) -> Op {
    Op::Float(Float::CompareIf { signaling, format })
}

const fn to_integer(
    rounding: float::Rounding,
    signed: bool,
    width: Width,
    format: float::Format,
) -> Op {
    Op::Float(Float::ToInteger {
        rounding,
        signed,
        width,
        format,
    })
}

const fn from_integer(signed: bool, width: Width, format: float::Format) -> Op {
    Op::Float(Float::FromInteger {
        signed,
        width,
        format,
    })
}

const fn of_one(f: OfOne) -> Op {
    Op::Vector(Vector::One { f, scalar: false })
}

const fn of_two(f: OfTwo, signed: bool) -> Op {
    Op::Vector(Vector::Two {
        f,
        signed,
        scalar: false,
    })
}

const fn pairs(f: OfTwo, signed: bool) -> Op {
    Op::Vector(Vector::Pairs { f, signed })
}

const fn accumulate(f: OfTwo, signed: bool, sub: bool) -> Op {
    Op::Vector(Vector::Accumulate { f, signed, sub })
}

const fn add_other(signed: bool) -> Op {
    Op::Vector(Vector::AddOther {
        signed,
        scalar: false,
    })
}

const fn pair_sums(signed: bool, accumulates: bool) -> Op {
    Op::Vector(Vector::PairSums {
        signed,
        accumulates,
    })
}

const fn reduce(f: OfTwo, signed: bool, long: bool) -> Op {
    Op::Vector(Vector::Reduce { f, signed, long })
}

const fn narrow(how: Narrowing) -> Op {
    Op::Vector(Vector::Narrow {
        how,
        rounds: false,
        scalar: false,
    })
}

const fn narrow_rounded(how: Narrowing) -> Op {
    Op::Vector(Vector::Narrow {
        how,
        rounds: true,
        scalar: false,
    })
}

const fn widen(signed: bool) -> Op {
    Op::Vector(Vector::Widen { signed })
}

const fn long(f: LongOfTwo, signed: bool, accumulation: Accumulation) -> Op {
    Op::Vector(Vector::Long {
        f,
        signed,
        accumulation,
        by_element: false,
        scalar: false,
    })
}

/// The same with one lane of `rm`.
const fn long_by_element(f: LongOfTwo, signed: bool, accumulation: Accumulation) -> Op {
    Op::Vector(Vector::Long {
        f,
        signed,
        accumulation,
        by_element: true,
        scalar: false,
    })
}

const fn wide(signed: bool, sub: bool) -> Op {
    Op::Vector(Vector::Wide { signed, sub })
}

const fn high_half(sub: bool, rounds: bool) -> Op {
    Op::Vector(Vector::HighHalf { sub, rounds })
}

const fn by_element(f: OfTwo, accumulation: Accumulation) -> Op {
    Op::Vector(Vector::ByElement {
        f,
        accumulation,
        scalar: false,
    })
}

const fn shift_left(how: Narrowing) -> Op {
    Op::Vector(Vector::ShiftLeft { how, scalar: false })
}

const fn shift_right(signed: bool, rounds: bool, accumulates: bool) -> Op {
    Op::Vector(Vector::ShiftRight {
        signed,
        rounds,
        accumulates,
        scalar: false,
    })
}

const fn shift_insert(right: bool) -> Op {
    Op::Vector(Vector::ShiftInsert {
        right,
        scalar: false,
    })
}

const fn permute(how: Permutation, second: bool) -> Op {
    Op::Vector(Vector::Permute { how, second })
}

const fn table(registers: u8, keeps: bool) -> Op {
    Op::Vector(Vector::Table { registers, keeps })
}

const fn number(f: OfNumber) -> Op {
    Op::Vector(Vector::OneNumber { f, scalar: false })
}

const fn numbers(f: OfNumbers, by_element: bool) -> Op {
    Op::Vector(Vector::TwoNumbers {
        f,
        by_element,
        scalar: false,
    })
}

const fn multiply_add_numbers(negates_factor: bool, by_element: bool) -> Op {
    Op::Vector(Vector::MultiplyAddNumbers {
        negates_factor,
        by_element,
        scalar: false,
    })
}

const fn number_pairs(f: Arithmetic) -> Op {
    Op::Vector(Vector::NumberPairs(f))
}

const fn reduce_numbers(f: Arithmetic, is_pair: bool) -> Op {
    Op::Vector(Vector::ReduceNumbers { f, is_pair })
}

const fn narrow_numbers(to_odd: bool) -> Op {
    Op::Vector(Vector::NarrowNumbers {
        to_odd,
        scalar: false,
    })
}

const fn to_general(signed: bool, width: Width) -> Op {
    Op::Vector(Vector::ToGeneral { signed, width })
}

/// The same for the lowest lane of each register only.
const fn scalar(mut op: Op) -> Op {
    match &mut op {
        Op::Vector(
            Vector::One { scalar, .. }
            | Vector::Two { scalar, .. }
            | Vector::AddOther { scalar, .. }
            | Vector::Narrow { scalar, .. }
            | Vector::Long { scalar, .. }
            | Vector::ByElement { scalar, .. }
            | Vector::ShiftLeft { scalar, .. }
            | Vector::ShiftRight { scalar, .. }
            | Vector::ShiftInsert { scalar, .. }
            | Vector::Duplicate { scalar }
            | Vector::OneNumber { scalar, .. }
            | Vector::TwoNumbers { scalar, .. }
            | Vector::MultiplyAddNumbers { scalar, .. }
            | Vector::NarrowNumbers { scalar, .. },
        ) => *scalar = true,
        _ => panic!("no operation on lanes that can be about one"),
    }
    op
}

const fn atomic(f: Update, size: u8, order: Order) -> Op {
    Op::Atomic { f, size, order }
}

const fn order(acquire: bool, release: bool) -> Order {
    Order { acquire, release }
}

const ADR: u32 = 0x9f00_0000;
const IMM: u32 = 0xff80_0000;
/// As `IMM`, with bit 22: `N`, or the upper bit of a shift by multiples of 16.
/// Forms of 32 bits need it to be 0.
const IMM_N: u32 = 0xffc0_0000;
/// The form of 32 bits, with the upper bit of the bit position.
const EXTR: u32 = 0xffe0_8000;
/// A register with an amount and a kind of shift.
const SHIFTED: u32 = 0xff20_0000;
/// A register with six further bits of operands.
const REG: u32 = 0xffe0_0000;
/// Two, three and four registers.
const R2: u32 = 0xffff_fc00;
const R3: u32 = 0xffe0_fc00;
const R4: u32 = 0xffe0_8000;
const CCMP: u32 = 0xffe0_0c10;
const CSEL: u32 = 0xffe0_0c00;
const B: u32 = 0xfc00_0000;
const B_COND: u32 = 0xff00_0010;
const CB: u32 = 0xff00_0000;
const TB: u32 = 0x7f00_0000;
const BR: u32 = 0xffff_fc1f;
const EXCEPTION: u32 = 0xffe0_001f;
const HINT: u32 = 0xffff_f01f;
const BARRIER: u32 = 0xffff_f0ff;
const STATE: u32 = 0xfff8_f01f;
const SYSTEM: u32 = 0xfff8_0000;
/// As `SYSTEM`, with the low bit of op0.
const CONTROL: u32 = 0xfff0_0000;
const LITERAL: u32 = 0xff00_0000;
const SCALED: u32 = 0xffc0_0000;
const UNSCALED: u32 = 0xffe0_0c00;
/// As `UNSCALED` with a register, whose option has to have bit 1 set.
const PRFM: u32 = 0xffe0_4c00;
const PAIR: u32 = 0xffc0_0000;
/// Without `Rs` and `Rt2`: where there is none, these bits should be 1.
const EXCLUSIVE: u32 = 0xffe0_8000;
const LSE: u32 = 0xffe0_fc00;
/// A structure of all lanes, or of one element for all of them, and one of a lane of
/// each size. In the words that these leave out, `S` and `size` select no lane.
const LANES: u32 = 0xbfff_f000;
const LANE_B: u32 = 0xbfff_e000;
const LANE_H: u32 = 0xbfff_e400;
const LANE_S: u32 = 0xbfff_ec00;
const LANE_D: u32 = 0xbfff_fc00;
/// What is left of each of these where there is `Rm`. Elsewhere its bits have to be 0.
const WITH_RM: u32 = !(31 << 16);
/// Conversions between integers and numbers, with a place for the binary point.
const FIXED: u32 = 0xffff_0000;
const FCMP: u32 = 0xffe0_fc1f;
const FMOV: u32 = 0xffe0_1fe0;
/// Two and three vector registers with lanes of any size, and with lanes whose size
/// belongs to the operation. The last ones of each are for the lowest lane only.
const LANES2: u32 = 0xbf3f_fc00;
const LANES3: u32 = 0xbf20_fc00;
const WHOLE2: u32 = 0xbfff_fc00;
const WHOLE3: u32 = 0xbfe0_fc00;
const LANE2: u32 = 0xff3f_fc00;
const LANE3: u32 = 0xff20_fc00;
/// Lanes of 32 bits. The upper bit of the size is 1.
const WORDS: u32 = 0xbfbf_fc00;
/// One lane of the third register, whose number is in three more bits, for lanes of any size
/// and for the lowest lane only.
const ELEMENT: u32 = 0xbf00_f400;
const LANE_ELEMENT: u32 = 0xff00_f400;
/// A shift of lanes by an immediate, which also has their size, the same for the lowest lane
/// only, and for the lowest one if it has 64 bits. See [`Encoding::mask`].
const LANES_SHIFT: u32 = 0xbf80_fc00;
const LANE_SHIFT: u32 = 0xff80_fc00;
const LANE_SHIFT_D: u32 = 0xffc0_fc00;
/// The part of the immediate whose highest 1 tells the size of a lane.
const SIZE_OF_SHIFT: u32 = 0xf << 19;
/// Lanes with numbers for floating point, in two registers, in three, and with one lane of the
/// third one. Bit 22 is their size, and bit 23 belongs to the operation. The last ones are for
/// the lowest lane only.
const NUMBERS2: u32 = 0xbfbf_fc00;
const NUMBERS3: u32 = 0xbfa0_fc00;
const NUMBERS_ELEMENT: u32 = 0xbf80_f400;
const NUMBER2: u32 = 0xffbf_fc00;
const NUMBER3: u32 = 0xffa0_fc00;
const NUMBER_ELEMENT: u32 = 0xff80_f400;
const EXT: u32 = 0xbfe0_8400;
const INS: u32 = 0xffe0_8400;
/// A move to a general register of 64 bits, whose lane has 64 bits.
const UMOV_X: u32 = 0xffef_fc00;
/// An immediate of 8 bits for each lane: shifted by multiples of 8 in 32 bits and in 16, by 8
/// or 16 with ones below, for bytes, and for each bit a byte.
const SHIFTED_S: u32 = 0xbff8_9c00;
const SHIFTED_H: u32 = 0xbff8_dc00;
const SHIFTED_ONES: u32 = 0xbff8_ec00;
const BYTES: u32 = 0xbff8_fc00;
const MASK: u32 = 0xfff8_fc00;
const ALL: u32 = u32::MAX;

/// Every instruction, in groups as the Arm manual has them.
pub static TABLE: &[Encoding] = ROWS;

/// The same as a constant, from which code can be made for each row.
#[rustfmt::skip]
pub(super) const ROWS: &[Encoding] = {
    use {Alu::*, Format::*, Lanes::*, Mode::*, Other::*, Rest::*, Second::*, Shift::*, Width::*};
    use float::{Format::*, Rounding::*};
    // That of FPCR. `None` is a format here.
    const CURRENT: Option<float::Rounding> = Option::None;
    const PLAIN: Order = order(false, false);
    const A: Order = order(true, false);
    const L: Order = order(false, true);
    const AL: Order = order(true, true);
    const SHIFT: OfTwo = OfTwo::Shift { rounds: false, saturates: false };
    const ROUNDED_SHIFT: OfTwo = OfTwo::Shift { rounds: true, saturates: false };
    const SATURATED_SHIFT: OfTwo = OfTwo::Shift { rounds: false, saturates: true };
    const ROUNDED_SATURATED_SHIFT: OfTwo = OfTwo::Shift { rounds: true, saturates: true };
    const REPLACES: Accumulation = Accumulation::None;
    const ADDS: Accumulation = Accumulation::Add;
    const SUBTRACTS: Accumulation = Accumulation::Sub;
    &[
        // Data processing with immediates.
        row("adr",       ADR, 0x1000_0000, PcRelative, Op::Adr { page: false }),
        row("adrp",      ADR, 0x9000_0000, PcRelative, Op::Adr { page: true }),
        row("add",       IMM, 0x1100_0000, AddImmediate, alu(Add, Immediate, W)),
        row("adds",      IMM, 0x3100_0000, AddImmediate, flags(Add, Immediate, W)),
        row("sub",       IMM, 0x5100_0000, AddImmediate, alu(Sub, Immediate, W)),
        row("subs",      IMM, 0x7100_0000, AddImmediate, flags(Sub, Immediate, W)),
        row("add",       IMM, 0x9100_0000, AddImmediate, alu(Add, Immediate, X)),
        row("adds",      IMM, 0xb100_0000, AddImmediate, flags(Add, Immediate, X)),
        row("sub",       IMM, 0xd100_0000, AddImmediate, alu(Sub, Immediate, X)),
        row("subs",      IMM, 0xf100_0000, AddImmediate, flags(Sub, Immediate, X)),
        row("and",       IMM_N, 0x1200_0000, Bitmask, alu(And, Immediate, W)),
        row("orr",       IMM_N, 0x3200_0000, Bitmask, alu(Or, Immediate, W)),
        row("eor",       IMM_N, 0x5200_0000, Bitmask, alu(Xor, Immediate, W)),
        row("ands",      IMM_N, 0x7200_0000, Bitmask, flags(And, Immediate, W)),
        row("and",       IMM, 0x9200_0000, Bitmask, alu(And, Immediate, X)),
        row("orr",       IMM, 0xb200_0000, Bitmask, alu(Or, Immediate, X)),
        row("eor",       IMM, 0xd200_0000, Bitmask, alu(Xor, Immediate, X)),
        row("ands",      IMM, 0xf200_0000, Bitmask, flags(And, Immediate, X)),
        row("movn",      IMM_N, 0x1280_0000, MoveInverted, Op::Move(W)),
        row("movz",      IMM_N, 0x5280_0000, MoveWide, Op::Move(W)),
        row("movk",      IMM_N, 0x7280_0000, MoveWide, Op::MoveKeep(W)),
        row("movn",      IMM, 0x9280_0000, MoveInverted, Op::Move(X)),
        row("movz",      IMM, 0xd280_0000, MoveWide, Op::Move(X)),
        row("movk",      IMM, 0xf280_0000, MoveWide, Op::MoveKeep(X)),
        row("sbfm",      IMM_N, 0x1300_0000, Bitfield, Op::Bitfield { rest: Sign, width: W }),
        row("bfm",       IMM_N, 0x3300_0000, Bitfield, Op::Bitfield { rest: Kept, width: W }),
        row("ubfm",      IMM_N, 0x5300_0000, Bitfield, Op::Bitfield { rest: Zeros, width: W }),
        row("sbfm",      IMM_N, 0x9340_0000, Bitfield, Op::Bitfield { rest: Sign, width: X }),
        row("bfm",       IMM_N, 0xb340_0000, Bitfield, Op::Bitfield { rest: Kept, width: X }),
        row("ubfm",      IMM_N, 0xd340_0000, Bitfield, Op::Bitfield { rest: Zeros, width: X }),
        row("extr",      EXTR, 0x1380_0000, Extract, Op::Extract(W)),
        row("extr",      REG, 0x93c0_0000, Extract, Op::Extract(X)),

        // Data processing with registers.
        row("and",       SHIFTED, 0x0a00_0000, Shifted, alu(And, Register, W)),
        row("bic",       SHIFTED, 0x0a20_0000, Shifted, alu(AndNot, Register, W)),
        row("orr",       SHIFTED, 0x2a00_0000, Shifted, alu(Or, Register, W)),
        row("orn",       SHIFTED, 0x2a20_0000, Shifted, alu(OrNot, Register, W)),
        row("eor",       SHIFTED, 0x4a00_0000, Shifted, alu(Xor, Register, W)),
        row("eon",       SHIFTED, 0x4a20_0000, Shifted, alu(XorNot, Register, W)),
        row("ands",      SHIFTED, 0x6a00_0000, Shifted, flags(And, Register, W)),
        row("bics",      SHIFTED, 0x6a20_0000, Shifted, flags(AndNot, Register, W)),
        row("and",       SHIFTED, 0x8a00_0000, Shifted, alu(And, Register, X)),
        row("bic",       SHIFTED, 0x8a20_0000, Shifted, alu(AndNot, Register, X)),
        row("orr",       SHIFTED, 0xaa00_0000, Shifted, alu(Or, Register, X)),
        row("orn",       SHIFTED, 0xaa20_0000, Shifted, alu(OrNot, Register, X)),
        row("eor",       SHIFTED, 0xca00_0000, Shifted, alu(Xor, Register, X)),
        row("eon",       SHIFTED, 0xca20_0000, Shifted, alu(XorNot, Register, X)),
        row("ands",      SHIFTED, 0xea00_0000, Shifted, flags(And, Register, X)),
        row("bics",      SHIFTED, 0xea20_0000, Shifted, flags(AndNot, Register, X)),
        row("add",       SHIFTED, 0x0b00_0000, Shifted, alu(Add, Register, W)),
        row("adds",      SHIFTED, 0x2b00_0000, Shifted, flags(Add, Register, W)),
        row("sub",       SHIFTED, 0x4b00_0000, Shifted, alu(Sub, Register, W)),
        row("subs",      SHIFTED, 0x6b00_0000, Shifted, flags(Sub, Register, W)),
        row("add",       SHIFTED, 0x8b00_0000, Shifted, alu(Add, Register, X)),
        row("adds",      SHIFTED, 0xab00_0000, Shifted, flags(Add, Register, X)),
        row("sub",       SHIFTED, 0xcb00_0000, Shifted, alu(Sub, Register, X)),
        row("subs",      SHIFTED, 0xeb00_0000, Shifted, flags(Sub, Register, X)),
        row("add",       REG, 0x0b20_0000, Extended, alu(Add, Extension, W)),
        row("adds",      REG, 0x2b20_0000, Extended, flags(Add, Extension, W)),
        row("sub",       REG, 0x4b20_0000, Extended, alu(Sub, Extension, W)),
        row("subs",      REG, 0x6b20_0000, Extended, flags(Sub, Extension, W)),
        row("add",       REG, 0x8b20_0000, Extended, alu(Add, Extension, X)),
        row("adds",      REG, 0xab20_0000, Extended, flags(Add, Extension, X)),
        row("sub",       REG, 0xcb20_0000, Extended, alu(Sub, Extension, X)),
        row("subs",      REG, 0xeb20_0000, Extended, flags(Sub, Extension, X)),
        row("adc",       R3, 0x1a00_0000, Three, Op::Carry { sub: false, flags: false, width: W }),
        row("adcs",      R3, 0x3a00_0000, Three, Op::Carry { sub: false, flags: true, width: W }),
        row("sbc",       R3, 0x5a00_0000, Three, Op::Carry { sub: true, flags: false, width: W }),
        row("sbcs",      R3, 0x7a00_0000, Three, Op::Carry { sub: true, flags: true, width: W }),
        row("adc",       R3, 0x9a00_0000, Three, Op::Carry { sub: false, flags: false, width: X }),
        row("adcs",      R3, 0xba00_0000, Three, Op::Carry { sub: false, flags: true, width: X }),
        row("sbc",       R3, 0xda00_0000, Three, Op::Carry { sub: true, flags: false, width: X }),
        row("sbcs",      R3, 0xfa00_0000, Three, Op::Carry { sub: true, flags: true, width: X }),
        row("ccmn",      CCMP, 0x3a40_0000, CompareRegister, Op::CompareIf { sub: false, immediate: false, width: W }),
        row("ccmp",      CCMP, 0x7a40_0000, CompareRegister, Op::CompareIf { sub: true, immediate: false, width: W }),
        row("ccmn",      CCMP, 0xba40_0000, CompareRegister, Op::CompareIf { sub: false, immediate: false, width: X }),
        row("ccmp",      CCMP, 0xfa40_0000, CompareRegister, Op::CompareIf { sub: true, immediate: false, width: X }),
        row("ccmn",      CCMP, 0x3a40_0800, CompareImmediate, Op::CompareIf { sub: false, immediate: true, width: W }),
        row("ccmp",      CCMP, 0x7a40_0800, CompareImmediate, Op::CompareIf { sub: true, immediate: true, width: W }),
        row("ccmn",      CCMP, 0xba40_0800, CompareImmediate, Op::CompareIf { sub: false, immediate: true, width: X }),
        row("ccmp",      CCMP, 0xfa40_0800, CompareImmediate, Op::CompareIf { sub: true, immediate: true, width: X }),
        row("csel",      CSEL, 0x1a80_0000, Select, Op::Select { other: Same, width: W }),
        row("csinc",     CSEL, 0x1a80_0400, Select, Op::Select { other: PlusOne, width: W }),
        row("csinv",     CSEL, 0x5a80_0000, Select, Op::Select { other: Inverted, width: W }),
        row("csneg",     CSEL, 0x5a80_0400, Select, Op::Select { other: Negated, width: W }),
        row("csel",      CSEL, 0x9a80_0000, Select, Op::Select { other: Same, width: X }),
        row("csinc",     CSEL, 0x9a80_0400, Select, Op::Select { other: PlusOne, width: X }),
        row("csinv",     CSEL, 0xda80_0000, Select, Op::Select { other: Inverted, width: X }),
        row("csneg",     CSEL, 0xda80_0400, Select, Op::Select { other: Negated, width: X }),
        row("madd",      R4, 0x1b00_0000, Four, Op::Multiply { sub: false, width: W }),
        row("msub",      R4, 0x1b00_8000, Four, Op::Multiply { sub: true, width: W }),
        row("madd",      R4, 0x9b00_0000, Four, Op::Multiply { sub: false, width: X }),
        row("msub",      R4, 0x9b00_8000, Four, Op::Multiply { sub: true, width: X }),
        row("smaddl",    R4, 0x9b20_0000, Four, Op::MultiplyLong { signed: true, sub: false }),
        row("smsubl",    R4, 0x9b20_8000, Four, Op::MultiplyLong { signed: true, sub: true }),
        row("smulh",     R4, 0x9b40_0000, Three, Op::MultiplyHigh { signed: true }),
        row("umaddl",    R4, 0x9ba0_0000, Four, Op::MultiplyLong { signed: false, sub: false }),
        row("umsubl",    R4, 0x9ba0_8000, Four, Op::MultiplyLong { signed: false, sub: true }),
        row("umulh",     R4, 0x9bc0_0000, Three, Op::MultiplyHigh { signed: false }),
        row("udiv",      R3, 0x1ac0_0800, Three, Op::Divide { signed: false, width: W }),
        row("sdiv",      R3, 0x1ac0_0c00, Three, Op::Divide { signed: true, width: W }),
        row("lslv",      R3, 0x1ac0_2000, Three, Op::ShiftBy(Lsl, W)),
        row("lsrv",      R3, 0x1ac0_2400, Three, Op::ShiftBy(Lsr, W)),
        row("asrv",      R3, 0x1ac0_2800, Three, Op::ShiftBy(Asr, W)),
        row("rorv",      R3, 0x1ac0_2c00, Three, Op::ShiftBy(Ror, W)),
        row("udiv",      R3, 0x9ac0_0800, Three, Op::Divide { signed: false, width: X }),
        row("sdiv",      R3, 0x9ac0_0c00, Three, Op::Divide { signed: true, width: X }),
        row("lslv",      R3, 0x9ac0_2000, Three, Op::ShiftBy(Lsl, X)),
        row("lsrv",      R3, 0x9ac0_2400, Three, Op::ShiftBy(Lsr, X)),
        row("asrv",      R3, 0x9ac0_2800, Three, Op::ShiftBy(Asr, X)),
        row("rorv",      R3, 0x9ac0_2c00, Three, Op::ShiftBy(Ror, X)),
        row("crc32b",    R3, 0x1ac0_4000, Three, Op::Crc32 { castagnoli: false, size: 1 }),
        row("crc32h",    R3, 0x1ac0_4400, Three, Op::Crc32 { castagnoli: false, size: 2 }),
        row("crc32w",    R3, 0x1ac0_4800, Three, Op::Crc32 { castagnoli: false, size: 4 }),
        row("crc32x",    R3, 0x9ac0_4c00, Three, Op::Crc32 { castagnoli: false, size: 8 }),
        row("crc32cb",   R3, 0x1ac0_5000, Three, Op::Crc32 { castagnoli: true, size: 1 }),
        row("crc32ch",   R3, 0x1ac0_5400, Three, Op::Crc32 { castagnoli: true, size: 2 }),
        row("crc32cw",   R3, 0x1ac0_5800, Three, Op::Crc32 { castagnoli: true, size: 4 }),
        row("crc32cx",   R3, 0x9ac0_5c00, Three, Op::Crc32 { castagnoli: true, size: 8 }),
        row("rbit",      R2, 0x5ac0_0000, Two, Op::ReverseBits(W)),
        row("rev16",     R2, 0x5ac0_0400, Two, Op::ReverseBytes { size: 2, width: W }),
        row("rev",       R2, 0x5ac0_0800, Two, Op::ReverseBytes { size: 4, width: W }),
        row("clz",       R2, 0x5ac0_1000, Two, Op::CountZeros(W)),
        row("cls",       R2, 0x5ac0_1400, Two, Op::CountSigns(W)),
        row("rbit",      R2, 0xdac0_0000, Two, Op::ReverseBits(X)),
        row("rev16",     R2, 0xdac0_0400, Two, Op::ReverseBytes { size: 2, width: X }),
        row("rev32",     R2, 0xdac0_0800, Two, Op::ReverseBytes { size: 4, width: X }),
        row("rev",       R2, 0xdac0_0c00, Two, Op::ReverseBytes { size: 8, width: X }),
        row("clz",       R2, 0xdac0_1000, Two, Op::CountZeros(X)),
        row("cls",       R2, 0xdac0_1400, Two, Op::CountSigns(X)),

        // Branches.
        row("b",         B, 0x1400_0000, Branch, Op::Branch { link: false }),
        row("bl",        B, 0x9400_0000, Branch, Op::Branch { link: true }),
        row("b",         B_COND, 0x5400_0000, BranchIf, Op::BranchIf),
        row("cbz",       CB, 0x3400_0000, BranchOnZero, Op::BranchOnZero { zero: true, width: W }),
        row("cbnz",      CB, 0x3500_0000, BranchOnZero, Op::BranchOnZero { zero: false, width: W }),
        row("cbz",       CB, 0xb400_0000, BranchOnZero, Op::BranchOnZero { zero: true, width: X }),
        row("cbnz",      CB, 0xb500_0000, BranchOnZero, Op::BranchOnZero { zero: false, width: X }),
        row("tbz",       TB, 0x3600_0000, BranchOnBit, Op::BranchOnBit { set: false }),
        row("tbnz",      TB, 0x3700_0000, BranchOnBit, Op::BranchOnBit { set: true }),
        row("br",        BR, 0xd61f_0000, BranchRegister, Op::BranchRegister(Jump::Jump)),
        row("blr",       BR, 0xd63f_0000, BranchRegister, Op::BranchRegister(Jump::Call)),
        row("ret",       BR, 0xd65f_0000, BranchRegister, Op::BranchRegister(Jump::Return)),

        // Exceptions, hints, barriers and system registers.
        row("svc",       EXCEPTION, 0xd400_0001, Number, Op::Exception(Exception::Svc)),
        row("hvc",       EXCEPTION, 0xd400_0002, Number, Op::Exception(Exception::Hvc)),
        row("smc",       EXCEPTION, 0xd400_0003, Number, Op::Exception(Exception::Smc)),
        row("brk",       EXCEPTION, 0xd420_0000, Number, Op::Exception(Exception::Brk)),
        row("hlt",       EXCEPTION, 0xd440_0000, Number, Op::Exception(Exception::Hlt)),
        row("eret",      ALL, 0xd69f_03e0, None, Op::ExceptionReturn),
        row("hint",      HINT, 0xd503_201f, Hint, Op::Hint),
        row("clrex",     BARRIER, 0xd503_305f, Optional, Op::ClearExclusive),
        row("dsb",       BARRIER, 0xd503_309f, Domain, Op::Barrier(Barrier::Dsb)),
        row("dmb",       BARRIER, 0xd503_30bf, Domain, Op::Barrier(Barrier::Dmb)),
        row("isb",       BARRIER, 0xd503_30df, Optional, Op::Barrier(Barrier::Isb)),
        row("msr",       STATE, 0xd500_401f, State, Op::SetState),
        row("sys",       SYSTEM, 0xd508_0000, System, Op::System),
        row("sysl",      SYSTEM, 0xd528_0000, SystemResult, Op::SystemResult),
        row("msr",       CONTROL, 0xd510_0000, WriteControl, Op::WriteControl),
        row("mrs",       CONTROL, 0xd530_0000, ReadControl, Op::ReadControl),

        // Loads and stores of one register.
        row("ldr",       LITERAL, 0x1800_0000, LoadLiteral, load(4, W, Literal)),
        row("ldr",       LITERAL, 0x5800_0000, LoadLiteral, load(8, X, Literal)),
        row("ldrsw",     LITERAL, 0x9800_0000, LoadLiteral, signed(4, X, Literal)),
        row("prfm",      LITERAL, 0xd800_0000, LoadLiteral, Op::Prefetch),
        row("strb",      SCALED, 0x3900_0000, Scaled, store(1, Offset)),
        row("ldrb",      SCALED, 0x3940_0000, Scaled, load(1, W, Offset)),
        row("ldrsb",     SCALED, 0x3980_0000, Scaled, signed(1, X, Offset)),
        row("ldrsb",     SCALED, 0x39c0_0000, Scaled, signed(1, W, Offset)),
        row("strh",      SCALED, 0x7900_0000, Scaled, store(2, Offset)),
        row("ldrh",      SCALED, 0x7940_0000, Scaled, load(2, W, Offset)),
        row("ldrsh",     SCALED, 0x7980_0000, Scaled, signed(2, X, Offset)),
        row("ldrsh",     SCALED, 0x79c0_0000, Scaled, signed(2, W, Offset)),
        row("str",       SCALED, 0xb900_0000, Scaled, store(4, Offset)),
        row("ldr",       SCALED, 0xb940_0000, Scaled, load(4, W, Offset)),
        row("ldrsw",     SCALED, 0xb980_0000, Scaled, signed(4, X, Offset)),
        row("str",       SCALED, 0xf900_0000, Scaled, store(8, Offset)),
        row("ldr",       SCALED, 0xf940_0000, Scaled, load(8, X, Offset)),
        row("prfm",      SCALED, 0xf980_0000, Scaled, Op::Prefetch),
        row("sturb",     UNSCALED, 0x3800_0000, Unscaled, store(1, Offset)),
        row("ldurb",     UNSCALED, 0x3840_0000, Unscaled, load(1, W, Offset)),
        row("ldursb",    UNSCALED, 0x3880_0000, Unscaled, signed(1, X, Offset)),
        row("ldursb",    UNSCALED, 0x38c0_0000, Unscaled, signed(1, W, Offset)),
        row("sturh",     UNSCALED, 0x7800_0000, Unscaled, store(2, Offset)),
        row("ldurh",     UNSCALED, 0x7840_0000, Unscaled, load(2, W, Offset)),
        row("ldursh",    UNSCALED, 0x7880_0000, Unscaled, signed(2, X, Offset)),
        row("ldursh",    UNSCALED, 0x78c0_0000, Unscaled, signed(2, W, Offset)),
        row("stur",      UNSCALED, 0xb800_0000, Unscaled, store(4, Offset)),
        row("ldur",      UNSCALED, 0xb840_0000, Unscaled, load(4, W, Offset)),
        row("ldursw",    UNSCALED, 0xb880_0000, Unscaled, signed(4, X, Offset)),
        row("stur",      UNSCALED, 0xf800_0000, Unscaled, store(8, Offset)),
        row("ldur",      UNSCALED, 0xf840_0000, Unscaled, load(8, X, Offset)),
        row("prfum",     UNSCALED, 0xf880_0000, Unscaled, Op::Prefetch),
        row("strb",      UNSCALED, 0x3800_0400, Unscaled, store(1, After)),
        row("ldrb",      UNSCALED, 0x3840_0400, Unscaled, load(1, W, After)),
        row("ldrsb",     UNSCALED, 0x3880_0400, Unscaled, signed(1, X, After)),
        row("ldrsb",     UNSCALED, 0x38c0_0400, Unscaled, signed(1, W, After)),
        row("strh",      UNSCALED, 0x7800_0400, Unscaled, store(2, After)),
        row("ldrh",      UNSCALED, 0x7840_0400, Unscaled, load(2, W, After)),
        row("ldrsh",     UNSCALED, 0x7880_0400, Unscaled, signed(2, X, After)),
        row("ldrsh",     UNSCALED, 0x78c0_0400, Unscaled, signed(2, W, After)),
        row("str",       UNSCALED, 0xb800_0400, Unscaled, store(4, After)),
        row("ldr",       UNSCALED, 0xb840_0400, Unscaled, load(4, W, After)),
        row("ldrsw",     UNSCALED, 0xb880_0400, Unscaled, signed(4, X, After)),
        row("str",       UNSCALED, 0xf800_0400, Unscaled, store(8, After)),
        row("ldr",       UNSCALED, 0xf840_0400, Unscaled, load(8, X, After)),
        row("strb",      UNSCALED, 0x3800_0c00, Unscaled, store(1, Before)),
        row("ldrb",      UNSCALED, 0x3840_0c00, Unscaled, load(1, W, Before)),
        row("ldrsb",     UNSCALED, 0x3880_0c00, Unscaled, signed(1, X, Before)),
        row("ldrsb",     UNSCALED, 0x38c0_0c00, Unscaled, signed(1, W, Before)),
        row("strh",      UNSCALED, 0x7800_0c00, Unscaled, store(2, Before)),
        row("ldrh",      UNSCALED, 0x7840_0c00, Unscaled, load(2, W, Before)),
        row("ldrsh",     UNSCALED, 0x7880_0c00, Unscaled, signed(2, X, Before)),
        row("ldrsh",     UNSCALED, 0x78c0_0c00, Unscaled, signed(2, W, Before)),
        row("str",       UNSCALED, 0xb800_0c00, Unscaled, store(4, Before)),
        row("ldr",       UNSCALED, 0xb840_0c00, Unscaled, load(4, W, Before)),
        row("ldrsw",     UNSCALED, 0xb880_0c00, Unscaled, signed(4, X, Before)),
        row("str",       UNSCALED, 0xf800_0c00, Unscaled, store(8, Before)),
        row("ldr",       UNSCALED, 0xf840_0c00, Unscaled, load(8, X, Before)),
        row("sttrb",     UNSCALED, 0x3800_0800, Unscaled, unprivileged(store(1, Offset))),
        row("ldtrb",     UNSCALED, 0x3840_0800, Unscaled, unprivileged(load(1, W, Offset))),
        row("ldtrsb",    UNSCALED, 0x3880_0800, Unscaled, unprivileged(signed(1, X, Offset))),
        row("ldtrsb",    UNSCALED, 0x38c0_0800, Unscaled, unprivileged(signed(1, W, Offset))),
        row("sttrh",     UNSCALED, 0x7800_0800, Unscaled, unprivileged(store(2, Offset))),
        row("ldtrh",     UNSCALED, 0x7840_0800, Unscaled, unprivileged(load(2, W, Offset))),
        row("ldtrsh",    UNSCALED, 0x7880_0800, Unscaled, unprivileged(signed(2, X, Offset))),
        row("ldtrsh",    UNSCALED, 0x78c0_0800, Unscaled, unprivileged(signed(2, W, Offset))),
        row("sttr",      UNSCALED, 0xb800_0800, Unscaled, unprivileged(store(4, Offset))),
        row("ldtr",      UNSCALED, 0xb840_0800, Unscaled, unprivileged(load(4, W, Offset))),
        row("ldtrsw",    UNSCALED, 0xb880_0800, Unscaled, unprivileged(signed(4, X, Offset))),
        row("sttr",      UNSCALED, 0xf800_0800, Unscaled, unprivileged(store(8, Offset))),
        row("ldtr",      UNSCALED, 0xf840_0800, Unscaled, unprivileged(load(8, X, Offset))),
        row("strb",      UNSCALED, 0x3820_0800, RegisterOffset, store(1, Indexed)),
        row("ldrb",      UNSCALED, 0x3860_0800, RegisterOffset, load(1, W, Indexed)),
        row("ldrsb",     UNSCALED, 0x38a0_0800, RegisterOffset, signed(1, X, Indexed)),
        row("ldrsb",     UNSCALED, 0x38e0_0800, RegisterOffset, signed(1, W, Indexed)),
        row("strh",      UNSCALED, 0x7820_0800, RegisterOffset, store(2, Indexed)),
        row("ldrh",      UNSCALED, 0x7860_0800, RegisterOffset, load(2, W, Indexed)),
        row("ldrsh",     UNSCALED, 0x78a0_0800, RegisterOffset, signed(2, X, Indexed)),
        row("ldrsh",     UNSCALED, 0x78e0_0800, RegisterOffset, signed(2, W, Indexed)),
        row("str",       UNSCALED, 0xb820_0800, RegisterOffset, store(4, Indexed)),
        row("ldr",       UNSCALED, 0xb860_0800, RegisterOffset, load(4, W, Indexed)),
        row("ldrsw",     UNSCALED, 0xb8a0_0800, RegisterOffset, signed(4, X, Indexed)),
        row("str",       UNSCALED, 0xf820_0800, RegisterOffset, store(8, Indexed)),
        row("ldr",       UNSCALED, 0xf860_0800, RegisterOffset, load(8, X, Indexed)),
        row("prfm",      PRFM, 0xf8a0_4800, RegisterOffset, Op::Prefetch),

        // Loads and stores of two registers.
        row("stnp",      PAIR, 0x2800_0000, Pair, Op::StorePair { size: 4, mode: Offset }),
        row("ldnp",      PAIR, 0x2840_0000, Pair, Op::LoadPair { size: 4, signed: false, mode: Offset }),
        row("stnp",      PAIR, 0xa800_0000, Pair, Op::StorePair { size: 8, mode: Offset }),
        row("ldnp",      PAIR, 0xa840_0000, Pair, Op::LoadPair { size: 8, signed: false, mode: Offset }),
        row("stp",       PAIR, 0x2900_0000, Pair, Op::StorePair { size: 4, mode: Offset }),
        row("ldp",       PAIR, 0x2940_0000, Pair, Op::LoadPair { size: 4, signed: false, mode: Offset }),
        row("ldpsw",     PAIR, 0x6940_0000, Pair, Op::LoadPair { size: 4, signed: true, mode: Offset }),
        row("stp",       PAIR, 0xa900_0000, Pair, Op::StorePair { size: 8, mode: Offset }),
        row("ldp",       PAIR, 0xa940_0000, Pair, Op::LoadPair { size: 8, signed: false, mode: Offset }),
        row("stp",       PAIR, 0x2880_0000, Pair, Op::StorePair { size: 4, mode: After }),
        row("ldp",       PAIR, 0x28c0_0000, Pair, Op::LoadPair { size: 4, signed: false, mode: After }),
        row("ldpsw",     PAIR, 0x68c0_0000, Pair, Op::LoadPair { size: 4, signed: true, mode: After }),
        row("stp",       PAIR, 0xa880_0000, Pair, Op::StorePair { size: 8, mode: After }),
        row("ldp",       PAIR, 0xa8c0_0000, Pair, Op::LoadPair { size: 8, signed: false, mode: After }),
        row("stp",       PAIR, 0x2980_0000, Pair, Op::StorePair { size: 4, mode: Before }),
        row("ldp",       PAIR, 0x29c0_0000, Pair, Op::LoadPair { size: 4, signed: false, mode: Before }),
        row("ldpsw",     PAIR, 0x69c0_0000, Pair, Op::LoadPair { size: 4, signed: true, mode: Before }),
        row("stp",       PAIR, 0xa980_0000, Pair, Op::StorePair { size: 8, mode: Before }),
        row("ldp",       PAIR, 0xa9c0_0000, Pair, Op::LoadPair { size: 8, signed: false, mode: Before }),

        // Ordered and exclusive accesses. The rows from here on are executed by
        // one common piece of code, see `semantics::execute`.
        row("stxrb",     EXCLUSIVE, 0x0800_0000, Status, Op::StoreExclusive { size: 1, pair: false, release: false }),
        row("stlxrb",    EXCLUSIVE, 0x0800_8000, Status, Op::StoreExclusive { size: 1, pair: false, release: true }),
        row("ldxrb",     EXCLUSIVE, 0x0840_0000, Base, Op::LoadExclusive { size: 1, pair: false, acquire: false }),
        row("ldaxrb",    EXCLUSIVE, 0x0840_8000, Base, Op::LoadExclusive { size: 1, pair: false, acquire: true }),
        row("stxrh",     EXCLUSIVE, 0x4800_0000, Status, Op::StoreExclusive { size: 2, pair: false, release: false }),
        row("stlxrh",    EXCLUSIVE, 0x4800_8000, Status, Op::StoreExclusive { size: 2, pair: false, release: true }),
        row("ldxrh",     EXCLUSIVE, 0x4840_0000, Base, Op::LoadExclusive { size: 2, pair: false, acquire: false }),
        row("ldaxrh",    EXCLUSIVE, 0x4840_8000, Base, Op::LoadExclusive { size: 2, pair: false, acquire: true }),
        row("stxr",      EXCLUSIVE, 0x8800_0000, Status, Op::StoreExclusive { size: 4, pair: false, release: false }),
        row("stlxr",     EXCLUSIVE, 0x8800_8000, Status, Op::StoreExclusive { size: 4, pair: false, release: true }),
        row("ldxr",      EXCLUSIVE, 0x8840_0000, Base, Op::LoadExclusive { size: 4, pair: false, acquire: false }),
        row("ldaxr",     EXCLUSIVE, 0x8840_8000, Base, Op::LoadExclusive { size: 4, pair: false, acquire: true }),
        row("stxr",      EXCLUSIVE, 0xc800_0000, Status, Op::StoreExclusive { size: 8, pair: false, release: false }),
        row("stlxr",     EXCLUSIVE, 0xc800_8000, Status, Op::StoreExclusive { size: 8, pair: false, release: true }),
        row("ldxr",      EXCLUSIVE, 0xc840_0000, Base, Op::LoadExclusive { size: 8, pair: false, acquire: false }),
        row("ldaxr",     EXCLUSIVE, 0xc840_8000, Base, Op::LoadExclusive { size: 8, pair: false, acquire: true }),
        row("stxp",      EXCLUSIVE, 0x8820_0000, StatusPair, Op::StoreExclusive { size: 4, pair: true, release: false }),
        row("stlxp",     EXCLUSIVE, 0x8820_8000, StatusPair, Op::StoreExclusive { size: 4, pair: true, release: true }),
        row("ldxp",      EXCLUSIVE, 0x8860_0000, BasePair, Op::LoadExclusive { size: 4, pair: true, acquire: false }),
        row("ldaxp",     EXCLUSIVE, 0x8860_8000, BasePair, Op::LoadExclusive { size: 4, pair: true, acquire: true }),
        row("stxp",      EXCLUSIVE, 0xc820_0000, StatusPair, Op::StoreExclusive { size: 8, pair: true, release: false }),
        row("stlxp",     EXCLUSIVE, 0xc820_8000, StatusPair, Op::StoreExclusive { size: 8, pair: true, release: true }),
        row("ldxp",      EXCLUSIVE, 0xc860_0000, BasePair, Op::LoadExclusive { size: 8, pair: true, acquire: false }),
        row("ldaxp",     EXCLUSIVE, 0xc860_8000, BasePair, Op::LoadExclusive { size: 8, pair: true, acquire: true }),
        row("stlrb",     EXCLUSIVE, 0x0880_8000, Base, Op::StoreRelease { size: 1 }),
        row("ldarb",     EXCLUSIVE, 0x08c0_8000, Base, Op::LoadAcquire { size: 1 }),
        row("stlrh",     EXCLUSIVE, 0x4880_8000, Base, Op::StoreRelease { size: 2 }),
        row("ldarh",     EXCLUSIVE, 0x48c0_8000, Base, Op::LoadAcquire { size: 2 }),
        row("stlr",      EXCLUSIVE, 0x8880_8000, Base, Op::StoreRelease { size: 4 }),
        row("ldar",      EXCLUSIVE, 0x88c0_8000, Base, Op::LoadAcquire { size: 4 }),
        row("stlr",      EXCLUSIVE, 0xc880_8000, Base, Op::StoreRelease { size: 8 }),
        row("ldar",      EXCLUSIVE, 0xc8c0_8000, Base, Op::LoadAcquire { size: 8 }),

        // FEAT_LSE: atomic functions of memory.
        row("casb",      LSE, 0x08a0_7c00, Status, Op::CompareSwap { size: 1, pair: false, order: PLAIN }),
        row("caslb",     LSE, 0x08a0_fc00, Status, Op::CompareSwap { size: 1, pair: false, order: L }),
        row("casab",     LSE, 0x08e0_7c00, Status, Op::CompareSwap { size: 1, pair: false, order: A }),
        row("casalb",    LSE, 0x08e0_fc00, Status, Op::CompareSwap { size: 1, pair: false, order: AL }),
        row("cash",      LSE, 0x48a0_7c00, Status, Op::CompareSwap { size: 2, pair: false, order: PLAIN }),
        row("caslh",     LSE, 0x48a0_fc00, Status, Op::CompareSwap { size: 2, pair: false, order: L }),
        row("casah",     LSE, 0x48e0_7c00, Status, Op::CompareSwap { size: 2, pair: false, order: A }),
        row("casalh",    LSE, 0x48e0_fc00, Status, Op::CompareSwap { size: 2, pair: false, order: AL }),
        row("cas",       LSE, 0x88a0_7c00, Status, Op::CompareSwap { size: 4, pair: false, order: PLAIN }),
        row("casl",      LSE, 0x88a0_fc00, Status, Op::CompareSwap { size: 4, pair: false, order: L }),
        row("casa",      LSE, 0x88e0_7c00, Status, Op::CompareSwap { size: 4, pair: false, order: A }),
        row("casal",     LSE, 0x88e0_fc00, Status, Op::CompareSwap { size: 4, pair: false, order: AL }),
        row("cas",       LSE, 0xc8a0_7c00, Status, Op::CompareSwap { size: 8, pair: false, order: PLAIN }),
        row("casl",      LSE, 0xc8a0_fc00, Status, Op::CompareSwap { size: 8, pair: false, order: L }),
        row("casa",      LSE, 0xc8e0_7c00, Status, Op::CompareSwap { size: 8, pair: false, order: A }),
        row("casal",     LSE, 0xc8e0_fc00, Status, Op::CompareSwap { size: 8, pair: false, order: AL }),
        row("casp",      LSE, 0x0820_7c00, SwapPair, Op::CompareSwap { size: 4, pair: true, order: PLAIN }),
        row("caspl",     LSE, 0x0820_fc00, SwapPair, Op::CompareSwap { size: 4, pair: true, order: L }),
        row("caspa",     LSE, 0x0860_7c00, SwapPair, Op::CompareSwap { size: 4, pair: true, order: A }),
        row("caspal",    LSE, 0x0860_fc00, SwapPair, Op::CompareSwap { size: 4, pair: true, order: AL }),
        row("casp",      LSE, 0x4820_7c00, SwapPair, Op::CompareSwap { size: 8, pair: true, order: PLAIN }),
        row("caspl",     LSE, 0x4820_fc00, SwapPair, Op::CompareSwap { size: 8, pair: true, order: L }),
        row("caspa",     LSE, 0x4860_7c00, SwapPair, Op::CompareSwap { size: 8, pair: true, order: A }),
        row("caspal",    LSE, 0x4860_fc00, SwapPair, Op::CompareSwap { size: 8, pair: true, order: AL }),
        row("ldaddb",    LSE, 0x3820_0000, Status, atomic(Update::Add, 1, PLAIN)),
        row("ldaddlb",   LSE, 0x3860_0000, Status, atomic(Update::Add, 1, L)),
        row("ldaddab",   LSE, 0x38a0_0000, Status, atomic(Update::Add, 1, A)),
        row("ldaddalb",  LSE, 0x38e0_0000, Status, atomic(Update::Add, 1, AL)),
        row("ldaddh",    LSE, 0x7820_0000, Status, atomic(Update::Add, 2, PLAIN)),
        row("ldaddlh",   LSE, 0x7860_0000, Status, atomic(Update::Add, 2, L)),
        row("ldaddah",   LSE, 0x78a0_0000, Status, atomic(Update::Add, 2, A)),
        row("ldaddalh",  LSE, 0x78e0_0000, Status, atomic(Update::Add, 2, AL)),
        row("ldadd",     LSE, 0xb820_0000, Status, atomic(Update::Add, 4, PLAIN)),
        row("ldaddl",    LSE, 0xb860_0000, Status, atomic(Update::Add, 4, L)),
        row("ldadda",    LSE, 0xb8a0_0000, Status, atomic(Update::Add, 4, A)),
        row("ldaddal",   LSE, 0xb8e0_0000, Status, atomic(Update::Add, 4, AL)),
        row("ldadd",     LSE, 0xf820_0000, Status, atomic(Update::Add, 8, PLAIN)),
        row("ldaddl",    LSE, 0xf860_0000, Status, atomic(Update::Add, 8, L)),
        row("ldadda",    LSE, 0xf8a0_0000, Status, atomic(Update::Add, 8, A)),
        row("ldaddal",   LSE, 0xf8e0_0000, Status, atomic(Update::Add, 8, AL)),
        row("ldclrb",    LSE, 0x3820_1000, Status, atomic(Update::Clear, 1, PLAIN)),
        row("ldclrlb",   LSE, 0x3860_1000, Status, atomic(Update::Clear, 1, L)),
        row("ldclrab",   LSE, 0x38a0_1000, Status, atomic(Update::Clear, 1, A)),
        row("ldclralb",  LSE, 0x38e0_1000, Status, atomic(Update::Clear, 1, AL)),
        row("ldclrh",    LSE, 0x7820_1000, Status, atomic(Update::Clear, 2, PLAIN)),
        row("ldclrlh",   LSE, 0x7860_1000, Status, atomic(Update::Clear, 2, L)),
        row("ldclrah",   LSE, 0x78a0_1000, Status, atomic(Update::Clear, 2, A)),
        row("ldclralh",  LSE, 0x78e0_1000, Status, atomic(Update::Clear, 2, AL)),
        row("ldclr",     LSE, 0xb820_1000, Status, atomic(Update::Clear, 4, PLAIN)),
        row("ldclrl",    LSE, 0xb860_1000, Status, atomic(Update::Clear, 4, L)),
        row("ldclra",    LSE, 0xb8a0_1000, Status, atomic(Update::Clear, 4, A)),
        row("ldclral",   LSE, 0xb8e0_1000, Status, atomic(Update::Clear, 4, AL)),
        row("ldclr",     LSE, 0xf820_1000, Status, atomic(Update::Clear, 8, PLAIN)),
        row("ldclrl",    LSE, 0xf860_1000, Status, atomic(Update::Clear, 8, L)),
        row("ldclra",    LSE, 0xf8a0_1000, Status, atomic(Update::Clear, 8, A)),
        row("ldclral",   LSE, 0xf8e0_1000, Status, atomic(Update::Clear, 8, AL)),
        row("ldeorb",    LSE, 0x3820_2000, Status, atomic(Update::Xor, 1, PLAIN)),
        row("ldeorlb",   LSE, 0x3860_2000, Status, atomic(Update::Xor, 1, L)),
        row("ldeorab",   LSE, 0x38a0_2000, Status, atomic(Update::Xor, 1, A)),
        row("ldeoralb",  LSE, 0x38e0_2000, Status, atomic(Update::Xor, 1, AL)),
        row("ldeorh",    LSE, 0x7820_2000, Status, atomic(Update::Xor, 2, PLAIN)),
        row("ldeorlh",   LSE, 0x7860_2000, Status, atomic(Update::Xor, 2, L)),
        row("ldeorah",   LSE, 0x78a0_2000, Status, atomic(Update::Xor, 2, A)),
        row("ldeoralh",  LSE, 0x78e0_2000, Status, atomic(Update::Xor, 2, AL)),
        row("ldeor",     LSE, 0xb820_2000, Status, atomic(Update::Xor, 4, PLAIN)),
        row("ldeorl",    LSE, 0xb860_2000, Status, atomic(Update::Xor, 4, L)),
        row("ldeora",    LSE, 0xb8a0_2000, Status, atomic(Update::Xor, 4, A)),
        row("ldeoral",   LSE, 0xb8e0_2000, Status, atomic(Update::Xor, 4, AL)),
        row("ldeor",     LSE, 0xf820_2000, Status, atomic(Update::Xor, 8, PLAIN)),
        row("ldeorl",    LSE, 0xf860_2000, Status, atomic(Update::Xor, 8, L)),
        row("ldeora",    LSE, 0xf8a0_2000, Status, atomic(Update::Xor, 8, A)),
        row("ldeoral",   LSE, 0xf8e0_2000, Status, atomic(Update::Xor, 8, AL)),
        row("ldsetb",    LSE, 0x3820_3000, Status, atomic(Update::Set, 1, PLAIN)),
        row("ldsetlb",   LSE, 0x3860_3000, Status, atomic(Update::Set, 1, L)),
        row("ldsetab",   LSE, 0x38a0_3000, Status, atomic(Update::Set, 1, A)),
        row("ldsetalb",  LSE, 0x38e0_3000, Status, atomic(Update::Set, 1, AL)),
        row("ldseth",    LSE, 0x7820_3000, Status, atomic(Update::Set, 2, PLAIN)),
        row("ldsetlh",   LSE, 0x7860_3000, Status, atomic(Update::Set, 2, L)),
        row("ldsetah",   LSE, 0x78a0_3000, Status, atomic(Update::Set, 2, A)),
        row("ldsetalh",  LSE, 0x78e0_3000, Status, atomic(Update::Set, 2, AL)),
        row("ldset",     LSE, 0xb820_3000, Status, atomic(Update::Set, 4, PLAIN)),
        row("ldsetl",    LSE, 0xb860_3000, Status, atomic(Update::Set, 4, L)),
        row("ldseta",    LSE, 0xb8a0_3000, Status, atomic(Update::Set, 4, A)),
        row("ldsetal",   LSE, 0xb8e0_3000, Status, atomic(Update::Set, 4, AL)),
        row("ldset",     LSE, 0xf820_3000, Status, atomic(Update::Set, 8, PLAIN)),
        row("ldsetl",    LSE, 0xf860_3000, Status, atomic(Update::Set, 8, L)),
        row("ldseta",    LSE, 0xf8a0_3000, Status, atomic(Update::Set, 8, A)),
        row("ldsetal",   LSE, 0xf8e0_3000, Status, atomic(Update::Set, 8, AL)),
        row("ldsmaxb",   LSE, 0x3820_4000, Status, atomic(Update::Smax, 1, PLAIN)),
        row("ldsmaxlb",  LSE, 0x3860_4000, Status, atomic(Update::Smax, 1, L)),
        row("ldsmaxab",  LSE, 0x38a0_4000, Status, atomic(Update::Smax, 1, A)),
        row("ldsmaxalb", LSE, 0x38e0_4000, Status, atomic(Update::Smax, 1, AL)),
        row("ldsmaxh",   LSE, 0x7820_4000, Status, atomic(Update::Smax, 2, PLAIN)),
        row("ldsmaxlh",  LSE, 0x7860_4000, Status, atomic(Update::Smax, 2, L)),
        row("ldsmaxah",  LSE, 0x78a0_4000, Status, atomic(Update::Smax, 2, A)),
        row("ldsmaxalh", LSE, 0x78e0_4000, Status, atomic(Update::Smax, 2, AL)),
        row("ldsmax",    LSE, 0xb820_4000, Status, atomic(Update::Smax, 4, PLAIN)),
        row("ldsmaxl",   LSE, 0xb860_4000, Status, atomic(Update::Smax, 4, L)),
        row("ldsmaxa",   LSE, 0xb8a0_4000, Status, atomic(Update::Smax, 4, A)),
        row("ldsmaxal",  LSE, 0xb8e0_4000, Status, atomic(Update::Smax, 4, AL)),
        row("ldsmax",    LSE, 0xf820_4000, Status, atomic(Update::Smax, 8, PLAIN)),
        row("ldsmaxl",   LSE, 0xf860_4000, Status, atomic(Update::Smax, 8, L)),
        row("ldsmaxa",   LSE, 0xf8a0_4000, Status, atomic(Update::Smax, 8, A)),
        row("ldsmaxal",  LSE, 0xf8e0_4000, Status, atomic(Update::Smax, 8, AL)),
        row("ldsminb",   LSE, 0x3820_5000, Status, atomic(Update::Smin, 1, PLAIN)),
        row("ldsminlb",  LSE, 0x3860_5000, Status, atomic(Update::Smin, 1, L)),
        row("ldsminab",  LSE, 0x38a0_5000, Status, atomic(Update::Smin, 1, A)),
        row("ldsminalb", LSE, 0x38e0_5000, Status, atomic(Update::Smin, 1, AL)),
        row("ldsminh",   LSE, 0x7820_5000, Status, atomic(Update::Smin, 2, PLAIN)),
        row("ldsminlh",  LSE, 0x7860_5000, Status, atomic(Update::Smin, 2, L)),
        row("ldsminah",  LSE, 0x78a0_5000, Status, atomic(Update::Smin, 2, A)),
        row("ldsminalh", LSE, 0x78e0_5000, Status, atomic(Update::Smin, 2, AL)),
        row("ldsmin",    LSE, 0xb820_5000, Status, atomic(Update::Smin, 4, PLAIN)),
        row("ldsminl",   LSE, 0xb860_5000, Status, atomic(Update::Smin, 4, L)),
        row("ldsmina",   LSE, 0xb8a0_5000, Status, atomic(Update::Smin, 4, A)),
        row("ldsminal",  LSE, 0xb8e0_5000, Status, atomic(Update::Smin, 4, AL)),
        row("ldsmin",    LSE, 0xf820_5000, Status, atomic(Update::Smin, 8, PLAIN)),
        row("ldsminl",   LSE, 0xf860_5000, Status, atomic(Update::Smin, 8, L)),
        row("ldsmina",   LSE, 0xf8a0_5000, Status, atomic(Update::Smin, 8, A)),
        row("ldsminal",  LSE, 0xf8e0_5000, Status, atomic(Update::Smin, 8, AL)),
        row("ldumaxb",   LSE, 0x3820_6000, Status, atomic(Update::Umax, 1, PLAIN)),
        row("ldumaxlb",  LSE, 0x3860_6000, Status, atomic(Update::Umax, 1, L)),
        row("ldumaxab",  LSE, 0x38a0_6000, Status, atomic(Update::Umax, 1, A)),
        row("ldumaxalb", LSE, 0x38e0_6000, Status, atomic(Update::Umax, 1, AL)),
        row("ldumaxh",   LSE, 0x7820_6000, Status, atomic(Update::Umax, 2, PLAIN)),
        row("ldumaxlh",  LSE, 0x7860_6000, Status, atomic(Update::Umax, 2, L)),
        row("ldumaxah",  LSE, 0x78a0_6000, Status, atomic(Update::Umax, 2, A)),
        row("ldumaxalh", LSE, 0x78e0_6000, Status, atomic(Update::Umax, 2, AL)),
        row("ldumax",    LSE, 0xb820_6000, Status, atomic(Update::Umax, 4, PLAIN)),
        row("ldumaxl",   LSE, 0xb860_6000, Status, atomic(Update::Umax, 4, L)),
        row("ldumaxa",   LSE, 0xb8a0_6000, Status, atomic(Update::Umax, 4, A)),
        row("ldumaxal",  LSE, 0xb8e0_6000, Status, atomic(Update::Umax, 4, AL)),
        row("ldumax",    LSE, 0xf820_6000, Status, atomic(Update::Umax, 8, PLAIN)),
        row("ldumaxl",   LSE, 0xf860_6000, Status, atomic(Update::Umax, 8, L)),
        row("ldumaxa",   LSE, 0xf8a0_6000, Status, atomic(Update::Umax, 8, A)),
        row("ldumaxal",  LSE, 0xf8e0_6000, Status, atomic(Update::Umax, 8, AL)),
        row("lduminb",   LSE, 0x3820_7000, Status, atomic(Update::Umin, 1, PLAIN)),
        row("lduminlb",  LSE, 0x3860_7000, Status, atomic(Update::Umin, 1, L)),
        row("lduminab",  LSE, 0x38a0_7000, Status, atomic(Update::Umin, 1, A)),
        row("lduminalb", LSE, 0x38e0_7000, Status, atomic(Update::Umin, 1, AL)),
        row("lduminh",   LSE, 0x7820_7000, Status, atomic(Update::Umin, 2, PLAIN)),
        row("lduminlh",  LSE, 0x7860_7000, Status, atomic(Update::Umin, 2, L)),
        row("lduminah",  LSE, 0x78a0_7000, Status, atomic(Update::Umin, 2, A)),
        row("lduminalh", LSE, 0x78e0_7000, Status, atomic(Update::Umin, 2, AL)),
        row("ldumin",    LSE, 0xb820_7000, Status, atomic(Update::Umin, 4, PLAIN)),
        row("lduminl",   LSE, 0xb860_7000, Status, atomic(Update::Umin, 4, L)),
        row("ldumina",   LSE, 0xb8a0_7000, Status, atomic(Update::Umin, 4, A)),
        row("lduminal",  LSE, 0xb8e0_7000, Status, atomic(Update::Umin, 4, AL)),
        row("ldumin",    LSE, 0xf820_7000, Status, atomic(Update::Umin, 8, PLAIN)),
        row("lduminl",   LSE, 0xf860_7000, Status, atomic(Update::Umin, 8, L)),
        row("ldumina",   LSE, 0xf8a0_7000, Status, atomic(Update::Umin, 8, A)),
        row("lduminal",  LSE, 0xf8e0_7000, Status, atomic(Update::Umin, 8, AL)),
        row("swpb",      LSE, 0x3820_8000, Status, atomic(Update::Swap, 1, PLAIN)),
        row("swplb",     LSE, 0x3860_8000, Status, atomic(Update::Swap, 1, L)),
        row("swpab",     LSE, 0x38a0_8000, Status, atomic(Update::Swap, 1, A)),
        row("swpalb",    LSE, 0x38e0_8000, Status, atomic(Update::Swap, 1, AL)),
        row("swph",      LSE, 0x7820_8000, Status, atomic(Update::Swap, 2, PLAIN)),
        row("swplh",     LSE, 0x7860_8000, Status, atomic(Update::Swap, 2, L)),
        row("swpah",     LSE, 0x78a0_8000, Status, atomic(Update::Swap, 2, A)),
        row("swpalh",    LSE, 0x78e0_8000, Status, atomic(Update::Swap, 2, AL)),
        row("swp",       LSE, 0xb820_8000, Status, atomic(Update::Swap, 4, PLAIN)),
        row("swpl",      LSE, 0xb860_8000, Status, atomic(Update::Swap, 4, L)),
        row("swpa",      LSE, 0xb8a0_8000, Status, atomic(Update::Swap, 4, A)),
        row("swpal",     LSE, 0xb8e0_8000, Status, atomic(Update::Swap, 4, AL)),
        row("swp",       LSE, 0xf820_8000, Status, atomic(Update::Swap, 8, PLAIN)),
        row("swpl",      LSE, 0xf860_8000, Status, atomic(Update::Swap, 8, L)),
        row("swpa",      LSE, 0xf8a0_8000, Status, atomic(Update::Swap, 8, A)),
        row("swpal",     LSE, 0xf8e0_8000, Status, atomic(Update::Swap, 8, AL)),

        // Loads and stores of vector registers.
        row("ldr",       LITERAL, 0x1c00_0000, LoadLiteral, load_vector(4, Literal)),
        row("ldr",       LITERAL, 0x5c00_0000, LoadLiteral, load_vector(8, Literal)),
        row("ldr",       LITERAL, 0x9c00_0000, LoadLiteral, load_vector(16, Literal)),
        row("str",       SCALED, 0x3d00_0000, Scaled, store_vector(1, Offset)),
        row("ldr",       SCALED, 0x3d40_0000, Scaled, load_vector(1, Offset)),
        row("str",       SCALED, 0x7d00_0000, Scaled, store_vector(2, Offset)),
        row("ldr",       SCALED, 0x7d40_0000, Scaled, load_vector(2, Offset)),
        row("str",       SCALED, 0xbd00_0000, Scaled, store_vector(4, Offset)),
        row("ldr",       SCALED, 0xbd40_0000, Scaled, load_vector(4, Offset)),
        row("str",       SCALED, 0xfd00_0000, Scaled, store_vector(8, Offset)),
        row("ldr",       SCALED, 0xfd40_0000, Scaled, load_vector(8, Offset)),
        row("str",       SCALED, 0x3d80_0000, Scaled, store_vector(16, Offset)),
        row("ldr",       SCALED, 0x3dc0_0000, Scaled, load_vector(16, Offset)),
        row("stur",      UNSCALED, 0x3c00_0000, Unscaled, store_vector(1, Offset)),
        row("ldur",      UNSCALED, 0x3c40_0000, Unscaled, load_vector(1, Offset)),
        row("stur",      UNSCALED, 0x7c00_0000, Unscaled, store_vector(2, Offset)),
        row("ldur",      UNSCALED, 0x7c40_0000, Unscaled, load_vector(2, Offset)),
        row("stur",      UNSCALED, 0xbc00_0000, Unscaled, store_vector(4, Offset)),
        row("ldur",      UNSCALED, 0xbc40_0000, Unscaled, load_vector(4, Offset)),
        row("stur",      UNSCALED, 0xfc00_0000, Unscaled, store_vector(8, Offset)),
        row("ldur",      UNSCALED, 0xfc40_0000, Unscaled, load_vector(8, Offset)),
        row("stur",      UNSCALED, 0x3c80_0000, Unscaled, store_vector(16, Offset)),
        row("ldur",      UNSCALED, 0x3cc0_0000, Unscaled, load_vector(16, Offset)),
        row("str",       UNSCALED, 0x3c00_0400, Unscaled, store_vector(1, After)),
        row("ldr",       UNSCALED, 0x3c40_0400, Unscaled, load_vector(1, After)),
        row("str",       UNSCALED, 0x7c00_0400, Unscaled, store_vector(2, After)),
        row("ldr",       UNSCALED, 0x7c40_0400, Unscaled, load_vector(2, After)),
        row("str",       UNSCALED, 0xbc00_0400, Unscaled, store_vector(4, After)),
        row("ldr",       UNSCALED, 0xbc40_0400, Unscaled, load_vector(4, After)),
        row("str",       UNSCALED, 0xfc00_0400, Unscaled, store_vector(8, After)),
        row("ldr",       UNSCALED, 0xfc40_0400, Unscaled, load_vector(8, After)),
        row("str",       UNSCALED, 0x3c80_0400, Unscaled, store_vector(16, After)),
        row("ldr",       UNSCALED, 0x3cc0_0400, Unscaled, load_vector(16, After)),
        row("str",       UNSCALED, 0x3c00_0c00, Unscaled, store_vector(1, Before)),
        row("ldr",       UNSCALED, 0x3c40_0c00, Unscaled, load_vector(1, Before)),
        row("str",       UNSCALED, 0x7c00_0c00, Unscaled, store_vector(2, Before)),
        row("ldr",       UNSCALED, 0x7c40_0c00, Unscaled, load_vector(2, Before)),
        row("str",       UNSCALED, 0xbc00_0c00, Unscaled, store_vector(4, Before)),
        row("ldr",       UNSCALED, 0xbc40_0c00, Unscaled, load_vector(4, Before)),
        row("str",       UNSCALED, 0xfc00_0c00, Unscaled, store_vector(8, Before)),
        row("ldr",       UNSCALED, 0xfc40_0c00, Unscaled, load_vector(8, Before)),
        row("str",       UNSCALED, 0x3c80_0c00, Unscaled, store_vector(16, Before)),
        row("ldr",       UNSCALED, 0x3cc0_0c00, Unscaled, load_vector(16, Before)),
        row("str",       UNSCALED, 0x3c20_0800, RegisterOffset, store_vector(1, Indexed)),
        row("ldr",       UNSCALED, 0x3c60_0800, RegisterOffset, load_vector(1, Indexed)),
        row("str",       UNSCALED, 0x7c20_0800, RegisterOffset, store_vector(2, Indexed)),
        row("ldr",       UNSCALED, 0x7c60_0800, RegisterOffset, load_vector(2, Indexed)),
        row("str",       UNSCALED, 0xbc20_0800, RegisterOffset, store_vector(4, Indexed)),
        row("ldr",       UNSCALED, 0xbc60_0800, RegisterOffset, load_vector(4, Indexed)),
        row("str",       UNSCALED, 0xfc20_0800, RegisterOffset, store_vector(8, Indexed)),
        row("ldr",       UNSCALED, 0xfc60_0800, RegisterOffset, load_vector(8, Indexed)),
        row("str",       UNSCALED, 0x3ca0_0800, RegisterOffset, store_vector(16, Indexed)),
        row("ldr",       UNSCALED, 0x3ce0_0800, RegisterOffset, load_vector(16, Indexed)),
        row("stnp",      PAIR, 0x2c00_0000, Pair, store_vectors(4, Offset)),
        row("ldnp",      PAIR, 0x2c40_0000, Pair, load_vectors(4, Offset)),
        row("stnp",      PAIR, 0x6c00_0000, Pair, store_vectors(8, Offset)),
        row("ldnp",      PAIR, 0x6c40_0000, Pair, load_vectors(8, Offset)),
        row("stnp",      PAIR, 0xac00_0000, Pair, store_vectors(16, Offset)),
        row("ldnp",      PAIR, 0xac40_0000, Pair, load_vectors(16, Offset)),
        row("stp",       PAIR, 0x2d00_0000, Pair, store_vectors(4, Offset)),
        row("ldp",       PAIR, 0x2d40_0000, Pair, load_vectors(4, Offset)),
        row("stp",       PAIR, 0x6d00_0000, Pair, store_vectors(8, Offset)),
        row("ldp",       PAIR, 0x6d40_0000, Pair, load_vectors(8, Offset)),
        row("stp",       PAIR, 0xad00_0000, Pair, store_vectors(16, Offset)),
        row("ldp",       PAIR, 0xad40_0000, Pair, load_vectors(16, Offset)),
        row("stp",       PAIR, 0x2c80_0000, Pair, store_vectors(4, After)),
        row("ldp",       PAIR, 0x2cc0_0000, Pair, load_vectors(4, After)),
        row("stp",       PAIR, 0x6c80_0000, Pair, store_vectors(8, After)),
        row("ldp",       PAIR, 0x6cc0_0000, Pair, load_vectors(8, After)),
        row("stp",       PAIR, 0xac80_0000, Pair, store_vectors(16, After)),
        row("ldp",       PAIR, 0xacc0_0000, Pair, load_vectors(16, After)),
        row("stp",       PAIR, 0x2d80_0000, Pair, store_vectors(4, Before)),
        row("ldp",       PAIR, 0x2dc0_0000, Pair, load_vectors(4, Before)),
        row("stp",       PAIR, 0x6d80_0000, Pair, store_vectors(8, Before)),
        row("ldp",       PAIR, 0x6dc0_0000, Pair, load_vectors(8, Before)),
        row("stp",       PAIR, 0xad80_0000, Pair, store_vectors(16, Before)),
        row("ldp",       PAIR, 0xadc0_0000, Pair, load_vectors(16, Before)),

        // Loads and stores of structures.
        row("st4",       LANES, 0x0c00_0000, Structure, store_structure(4, InTurns)),
        row("st1",       LANES, 0x0c00_2000, Structure, store_structure(4, InOrder)),
        row("st3",       LANES, 0x0c00_4000, Structure, store_structure(3, InTurns)),
        row("st1",       LANES, 0x0c00_6000, Structure, store_structure(3, InOrder)),
        row("st1",       LANES, 0x0c00_7000, Structure, store_structure(1, InOrder)),
        row("st2",       LANES, 0x0c00_8000, Structure, store_structure(2, InTurns)),
        row("st1",       LANES, 0x0c00_a000, Structure, store_structure(2, InOrder)),
        row("ld4",       LANES, 0x0c40_0000, Structure, load_structure(4, InTurns)),
        row("ld1",       LANES, 0x0c40_2000, Structure, load_structure(4, InOrder)),
        row("ld3",       LANES, 0x0c40_4000, Structure, load_structure(3, InTurns)),
        row("ld1",       LANES, 0x0c40_6000, Structure, load_structure(3, InOrder)),
        row("ld1",       LANES, 0x0c40_7000, Structure, load_structure(1, InOrder)),
        row("ld2",       LANES, 0x0c40_8000, Structure, load_structure(2, InTurns)),
        row("ld1",       LANES, 0x0c40_a000, Structure, load_structure(2, InOrder)),
        row("st1",       LANE_B, 0x0d00_0000, Structure, store_structure(1, One { size: 1 })),
        row("st3",       LANE_B, 0x0d00_2000, Structure, store_structure(3, One { size: 1 })),
        row("st1",       LANE_H, 0x0d00_4000, Structure, store_structure(1, One { size: 2 })),
        row("st3",       LANE_H, 0x0d00_6000, Structure, store_structure(3, One { size: 2 })),
        row("st1",       LANE_S, 0x0d00_8000, Structure, store_structure(1, One { size: 4 })),
        row("st1",       LANE_D, 0x0d00_8400, Structure, store_structure(1, One { size: 8 })),
        row("st3",       LANE_S, 0x0d00_a000, Structure, store_structure(3, One { size: 4 })),
        row("st3",       LANE_D, 0x0d00_a400, Structure, store_structure(3, One { size: 8 })),
        row("st2",       LANE_B, 0x0d20_0000, Structure, store_structure(2, One { size: 1 })),
        row("st4",       LANE_B, 0x0d20_2000, Structure, store_structure(4, One { size: 1 })),
        row("st2",       LANE_H, 0x0d20_4000, Structure, store_structure(2, One { size: 2 })),
        row("st4",       LANE_H, 0x0d20_6000, Structure, store_structure(4, One { size: 2 })),
        row("st2",       LANE_S, 0x0d20_8000, Structure, store_structure(2, One { size: 4 })),
        row("st2",       LANE_D, 0x0d20_8400, Structure, store_structure(2, One { size: 8 })),
        row("st4",       LANE_S, 0x0d20_a000, Structure, store_structure(4, One { size: 4 })),
        row("st4",       LANE_D, 0x0d20_a400, Structure, store_structure(4, One { size: 8 })),
        row("ld1",       LANE_B, 0x0d40_0000, Structure, load_structure(1, One { size: 1 })),
        row("ld3",       LANE_B, 0x0d40_2000, Structure, load_structure(3, One { size: 1 })),
        row("ld1",       LANE_H, 0x0d40_4000, Structure, load_structure(1, One { size: 2 })),
        row("ld3",       LANE_H, 0x0d40_6000, Structure, load_structure(3, One { size: 2 })),
        row("ld1",       LANE_S, 0x0d40_8000, Structure, load_structure(1, One { size: 4 })),
        row("ld1",       LANE_D, 0x0d40_8400, Structure, load_structure(1, One { size: 8 })),
        row("ld3",       LANE_S, 0x0d40_a000, Structure, load_structure(3, One { size: 4 })),
        row("ld3",       LANE_D, 0x0d40_a400, Structure, load_structure(3, One { size: 8 })),
        row("ld1r",      LANES, 0x0d40_c000, Structure, load_structure(1, Every)),
        row("ld3r",      LANES, 0x0d40_e000, Structure, load_structure(3, Every)),
        row("ld2",       LANE_B, 0x0d60_0000, Structure, load_structure(2, One { size: 1 })),
        row("ld4",       LANE_B, 0x0d60_2000, Structure, load_structure(4, One { size: 1 })),
        row("ld2",       LANE_H, 0x0d60_4000, Structure, load_structure(2, One { size: 2 })),
        row("ld4",       LANE_H, 0x0d60_6000, Structure, load_structure(4, One { size: 2 })),
        row("ld2",       LANE_S, 0x0d60_8000, Structure, load_structure(2, One { size: 4 })),
        row("ld2",       LANE_D, 0x0d60_8400, Structure, load_structure(2, One { size: 8 })),
        row("ld4",       LANE_S, 0x0d60_a000, Structure, load_structure(4, One { size: 4 })),
        row("ld4",       LANE_D, 0x0d60_a400, Structure, load_structure(4, One { size: 8 })),
        row("ld2r",      LANES, 0x0d60_c000, Structure, load_structure(2, Every)),
        row("ld4r",      LANES, 0x0d60_e000, Structure, load_structure(4, Every)),
        row("st4",       LANES & WITH_RM, 0x0c80_0000, Structure, moving(store_structure(4, InTurns))),
        row("st1",       LANES & WITH_RM, 0x0c80_2000, Structure, moving(store_structure(4, InOrder))),
        row("st3",       LANES & WITH_RM, 0x0c80_4000, Structure, moving(store_structure(3, InTurns))),
        row("st1",       LANES & WITH_RM, 0x0c80_6000, Structure, moving(store_structure(3, InOrder))),
        row("st1",       LANES & WITH_RM, 0x0c80_7000, Structure, moving(store_structure(1, InOrder))),
        row("st2",       LANES & WITH_RM, 0x0c80_8000, Structure, moving(store_structure(2, InTurns))),
        row("st1",       LANES & WITH_RM, 0x0c80_a000, Structure, moving(store_structure(2, InOrder))),
        row("ld4",       LANES & WITH_RM, 0x0cc0_0000, Structure, moving(load_structure(4, InTurns))),
        row("ld1",       LANES & WITH_RM, 0x0cc0_2000, Structure, moving(load_structure(4, InOrder))),
        row("ld3",       LANES & WITH_RM, 0x0cc0_4000, Structure, moving(load_structure(3, InTurns))),
        row("ld1",       LANES & WITH_RM, 0x0cc0_6000, Structure, moving(load_structure(3, InOrder))),
        row("ld1",       LANES & WITH_RM, 0x0cc0_7000, Structure, moving(load_structure(1, InOrder))),
        row("ld2",       LANES & WITH_RM, 0x0cc0_8000, Structure, moving(load_structure(2, InTurns))),
        row("ld1",       LANES & WITH_RM, 0x0cc0_a000, Structure, moving(load_structure(2, InOrder))),
        row("st1",       LANE_B & WITH_RM, 0x0d80_0000, Structure, moving(store_structure(1, One { size: 1 }))),
        row("st3",       LANE_B & WITH_RM, 0x0d80_2000, Structure, moving(store_structure(3, One { size: 1 }))),
        row("st1",       LANE_H & WITH_RM, 0x0d80_4000, Structure, moving(store_structure(1, One { size: 2 }))),
        row("st3",       LANE_H & WITH_RM, 0x0d80_6000, Structure, moving(store_structure(3, One { size: 2 }))),
        row("st1",       LANE_S & WITH_RM, 0x0d80_8000, Structure, moving(store_structure(1, One { size: 4 }))),
        row("st1",       LANE_D & WITH_RM, 0x0d80_8400, Structure, moving(store_structure(1, One { size: 8 }))),
        row("st3",       LANE_S & WITH_RM, 0x0d80_a000, Structure, moving(store_structure(3, One { size: 4 }))),
        row("st3",       LANE_D & WITH_RM, 0x0d80_a400, Structure, moving(store_structure(3, One { size: 8 }))),
        row("st2",       LANE_B & WITH_RM, 0x0da0_0000, Structure, moving(store_structure(2, One { size: 1 }))),
        row("st4",       LANE_B & WITH_RM, 0x0da0_2000, Structure, moving(store_structure(4, One { size: 1 }))),
        row("st2",       LANE_H & WITH_RM, 0x0da0_4000, Structure, moving(store_structure(2, One { size: 2 }))),
        row("st4",       LANE_H & WITH_RM, 0x0da0_6000, Structure, moving(store_structure(4, One { size: 2 }))),
        row("st2",       LANE_S & WITH_RM, 0x0da0_8000, Structure, moving(store_structure(2, One { size: 4 }))),
        row("st2",       LANE_D & WITH_RM, 0x0da0_8400, Structure, moving(store_structure(2, One { size: 8 }))),
        row("st4",       LANE_S & WITH_RM, 0x0da0_a000, Structure, moving(store_structure(4, One { size: 4 }))),
        row("st4",       LANE_D & WITH_RM, 0x0da0_a400, Structure, moving(store_structure(4, One { size: 8 }))),
        row("ld1",       LANE_B & WITH_RM, 0x0dc0_0000, Structure, moving(load_structure(1, One { size: 1 }))),
        row("ld3",       LANE_B & WITH_RM, 0x0dc0_2000, Structure, moving(load_structure(3, One { size: 1 }))),
        row("ld1",       LANE_H & WITH_RM, 0x0dc0_4000, Structure, moving(load_structure(1, One { size: 2 }))),
        row("ld3",       LANE_H & WITH_RM, 0x0dc0_6000, Structure, moving(load_structure(3, One { size: 2 }))),
        row("ld1",       LANE_S & WITH_RM, 0x0dc0_8000, Structure, moving(load_structure(1, One { size: 4 }))),
        row("ld1",       LANE_D & WITH_RM, 0x0dc0_8400, Structure, moving(load_structure(1, One { size: 8 }))),
        row("ld3",       LANE_S & WITH_RM, 0x0dc0_a000, Structure, moving(load_structure(3, One { size: 4 }))),
        row("ld3",       LANE_D & WITH_RM, 0x0dc0_a400, Structure, moving(load_structure(3, One { size: 8 }))),
        row("ld1r",      LANES & WITH_RM, 0x0dc0_c000, Structure, moving(load_structure(1, Every))),
        row("ld3r",      LANES & WITH_RM, 0x0dc0_e000, Structure, moving(load_structure(3, Every))),
        row("ld2",       LANE_B & WITH_RM, 0x0de0_0000, Structure, moving(load_structure(2, One { size: 1 }))),
        row("ld4",       LANE_B & WITH_RM, 0x0de0_2000, Structure, moving(load_structure(4, One { size: 1 }))),
        row("ld2",       LANE_H & WITH_RM, 0x0de0_4000, Structure, moving(load_structure(2, One { size: 2 }))),
        row("ld4",       LANE_H & WITH_RM, 0x0de0_6000, Structure, moving(load_structure(4, One { size: 2 }))),
        row("ld2",       LANE_S & WITH_RM, 0x0de0_8000, Structure, moving(load_structure(2, One { size: 4 }))),
        row("ld2",       LANE_D & WITH_RM, 0x0de0_8400, Structure, moving(load_structure(2, One { size: 8 }))),
        row("ld4",       LANE_S & WITH_RM, 0x0de0_a000, Structure, moving(load_structure(4, One { size: 4 }))),
        row("ld4",       LANE_D & WITH_RM, 0x0de0_a400, Structure, moving(load_structure(4, One { size: 8 }))),
        row("ld2r",      LANES & WITH_RM, 0x0de0_c000, Structure, moving(load_structure(2, Every))),
        row("ld4r",      LANES & WITH_RM, 0x0de0_e000, Structure, moving(load_structure(4, Every))),

        // Floating point.
        row("scvtf",     FIXED, 0x1e02_0000, FixedPoint, from_integer(true, W, Single)),
        row("ucvtf",     FIXED, 0x1e03_0000, FixedPoint, from_integer(false, W, Single)),
        row("fcvtzs",    FIXED, 0x1e18_0000, FixedPoint, to_integer(TowardZero, true, W, Single)),
        row("fcvtzu",    FIXED, 0x1e19_0000, FixedPoint, to_integer(TowardZero, false, W, Single)),
        row("scvtf",     FIXED, 0x1e42_0000, FixedPoint, from_integer(true, W, Double)),
        row("ucvtf",     FIXED, 0x1e43_0000, FixedPoint, from_integer(false, W, Double)),
        row("fcvtzs",    FIXED, 0x1e58_0000, FixedPoint, to_integer(TowardZero, true, W, Double)),
        row("fcvtzu",    FIXED, 0x1e59_0000, FixedPoint, to_integer(TowardZero, false, W, Double)),
        row("scvtf",     FIXED, 0x9e02_0000, FixedPoint, from_integer(true, X, Single)),
        row("ucvtf",     FIXED, 0x9e03_0000, FixedPoint, from_integer(false, X, Single)),
        row("fcvtzs",    FIXED, 0x9e18_0000, FixedPoint, to_integer(TowardZero, true, X, Single)),
        row("fcvtzu",    FIXED, 0x9e19_0000, FixedPoint, to_integer(TowardZero, false, X, Single)),
        row("scvtf",     FIXED, 0x9e42_0000, FixedPoint, from_integer(true, X, Double)),
        row("ucvtf",     FIXED, 0x9e43_0000, FixedPoint, from_integer(false, X, Double)),
        row("fcvtzs",    FIXED, 0x9e58_0000, FixedPoint, to_integer(TowardZero, true, X, Double)),
        row("fcvtzu",    FIXED, 0x9e59_0000, FixedPoint, to_integer(TowardZero, false, X, Double)),
        row("fcvtns",    R2, 0x1e20_0000, Two, to_integer(NearestEven, true, W, Single)),
        row("fcvtnu",    R2, 0x1e21_0000, Two, to_integer(NearestEven, false, W, Single)),
        row("scvtf",     R2, 0x1e22_0000, Two, from_integer(true, W, Single)),
        row("ucvtf",     R2, 0x1e23_0000, Two, from_integer(false, W, Single)),
        row("fcvtas",    R2, 0x1e24_0000, Two, to_integer(NearestAway, true, W, Single)),
        row("fcvtau",    R2, 0x1e25_0000, Two, to_integer(NearestAway, false, W, Single)),
        row("fmov",      R2, 0x1e26_0000, Two, Op::Float(Float::ToGeneral(Part::Low(W)))),
        row("fmov",      R2, 0x1e27_0000, Two, Op::Float(Float::FromGeneral(Part::Low(W)))),
        row("fcvtps",    R2, 0x1e28_0000, Two, to_integer(Up, true, W, Single)),
        row("fcvtpu",    R2, 0x1e29_0000, Two, to_integer(Up, false, W, Single)),
        row("fcvtms",    R2, 0x1e30_0000, Two, to_integer(Down, true, W, Single)),
        row("fcvtmu",    R2, 0x1e31_0000, Two, to_integer(Down, false, W, Single)),
        row("fcvtzs",    R2, 0x1e38_0000, Two, to_integer(TowardZero, true, W, Single)),
        row("fcvtzu",    R2, 0x1e39_0000, Two, to_integer(TowardZero, false, W, Single)),
        row("fcvtns",    R2, 0x1e60_0000, Two, to_integer(NearestEven, true, W, Double)),
        row("fcvtnu",    R2, 0x1e61_0000, Two, to_integer(NearestEven, false, W, Double)),
        row("scvtf",     R2, 0x1e62_0000, Two, from_integer(true, W, Double)),
        row("ucvtf",     R2, 0x1e63_0000, Two, from_integer(false, W, Double)),
        row("fcvtas",    R2, 0x1e64_0000, Two, to_integer(NearestAway, true, W, Double)),
        row("fcvtau",    R2, 0x1e65_0000, Two, to_integer(NearestAway, false, W, Double)),
        row("fcvtps",    R2, 0x1e68_0000, Two, to_integer(Up, true, W, Double)),
        row("fcvtpu",    R2, 0x1e69_0000, Two, to_integer(Up, false, W, Double)),
        row("fcvtms",    R2, 0x1e70_0000, Two, to_integer(Down, true, W, Double)),
        row("fcvtmu",    R2, 0x1e71_0000, Two, to_integer(Down, false, W, Double)),
        row("fcvtzs",    R2, 0x1e78_0000, Two, to_integer(TowardZero, true, W, Double)),
        row("fcvtzu",    R2, 0x1e79_0000, Two, to_integer(TowardZero, false, W, Double)),
        row("fcvtns",    R2, 0x9e20_0000, Two, to_integer(NearestEven, true, X, Single)),
        row("fcvtnu",    R2, 0x9e21_0000, Two, to_integer(NearestEven, false, X, Single)),
        row("scvtf",     R2, 0x9e22_0000, Two, from_integer(true, X, Single)),
        row("ucvtf",     R2, 0x9e23_0000, Two, from_integer(false, X, Single)),
        row("fcvtas",    R2, 0x9e24_0000, Two, to_integer(NearestAway, true, X, Single)),
        row("fcvtau",    R2, 0x9e25_0000, Two, to_integer(NearestAway, false, X, Single)),
        row("fcvtps",    R2, 0x9e28_0000, Two, to_integer(Up, true, X, Single)),
        row("fcvtpu",    R2, 0x9e29_0000, Two, to_integer(Up, false, X, Single)),
        row("fcvtms",    R2, 0x9e30_0000, Two, to_integer(Down, true, X, Single)),
        row("fcvtmu",    R2, 0x9e31_0000, Two, to_integer(Down, false, X, Single)),
        row("fcvtzs",    R2, 0x9e38_0000, Two, to_integer(TowardZero, true, X, Single)),
        row("fcvtzu",    R2, 0x9e39_0000, Two, to_integer(TowardZero, false, X, Single)),
        row("fcvtns",    R2, 0x9e60_0000, Two, to_integer(NearestEven, true, X, Double)),
        row("fcvtnu",    R2, 0x9e61_0000, Two, to_integer(NearestEven, false, X, Double)),
        row("scvtf",     R2, 0x9e62_0000, Two, from_integer(true, X, Double)),
        row("ucvtf",     R2, 0x9e63_0000, Two, from_integer(false, X, Double)),
        row("fcvtas",    R2, 0x9e64_0000, Two, to_integer(NearestAway, true, X, Double)),
        row("fcvtau",    R2, 0x9e65_0000, Two, to_integer(NearestAway, false, X, Double)),
        row("fmov",      R2, 0x9e66_0000, Two, Op::Float(Float::ToGeneral(Part::Low(X)))),
        row("fmov",      R2, 0x9e67_0000, Two, Op::Float(Float::FromGeneral(Part::Low(X)))),
        row("fcvtps",    R2, 0x9e68_0000, Two, to_integer(Up, true, X, Double)),
        row("fcvtpu",    R2, 0x9e69_0000, Two, to_integer(Up, false, X, Double)),
        row("fcvtms",    R2, 0x9e70_0000, Two, to_integer(Down, true, X, Double)),
        row("fcvtmu",    R2, 0x9e71_0000, Two, to_integer(Down, false, X, Double)),
        row("fcvtzs",    R2, 0x9e78_0000, Two, to_integer(TowardZero, true, X, Double)),
        row("fcvtzu",    R2, 0x9e79_0000, Two, to_integer(TowardZero, false, X, Double)),
        row("fmov",      R2, 0x9eae_0000, FromUpper, Op::Float(Float::ToGeneral(Part::High))),
        row("fmov",      R2, 0x9eaf_0000, ToUpper, Op::Float(Float::FromGeneral(Part::High))),
        row("fmov",      R2, 0x1e20_4000, Two, move_number(NewSign::Kept, Single)),
        row("fabs",      R2, 0x1e20_c000, Two, move_number(NewSign::Cleared, Single)),
        row("fneg",      R2, 0x1e21_4000, Two, move_number(NewSign::Inverted, Single)),
        row("fsqrt",     R2, 0x1e21_c000, Two, Op::Float(Float::SquareRoot(Single))),
        row("fcvt",      R2, 0x1e22_c000, Two, convert(Single, Double)),
        row("fcvt",      R2, 0x1e23_c000, Two, convert(Single, Half)),
        row("frintn",    R2, 0x1e24_4000, Two, round(Some(NearestEven), false, Single)),
        row("frintp",    R2, 0x1e24_c000, Two, round(Some(Up), false, Single)),
        row("frintm",    R2, 0x1e25_4000, Two, round(Some(Down), false, Single)),
        row("frintz",    R2, 0x1e25_c000, Two, round(Some(TowardZero), false, Single)),
        row("frinta",    R2, 0x1e26_4000, Two, round(Some(NearestAway), false, Single)),
        row("frintx",    R2, 0x1e27_4000, Two, round(CURRENT, true, Single)),
        row("frinti",    R2, 0x1e27_c000, Two, round(CURRENT, false, Single)),
        row("fmov",      R2, 0x1e60_4000, Two, move_number(NewSign::Kept, Double)),
        row("fabs",      R2, 0x1e60_c000, Two, move_number(NewSign::Cleared, Double)),
        row("fneg",      R2, 0x1e61_4000, Two, move_number(NewSign::Inverted, Double)),
        row("fsqrt",     R2, 0x1e61_c000, Two, Op::Float(Float::SquareRoot(Double))),
        row("fcvt",      R2, 0x1e62_4000, Two, convert(Double, Single)),
        row("fcvt",      R2, 0x1e63_c000, Two, convert(Double, Half)),
        row("frintn",    R2, 0x1e64_4000, Two, round(Some(NearestEven), false, Double)),
        row("frintp",    R2, 0x1e64_c000, Two, round(Some(Up), false, Double)),
        row("frintm",    R2, 0x1e65_4000, Two, round(Some(Down), false, Double)),
        row("frintz",    R2, 0x1e65_c000, Two, round(Some(TowardZero), false, Double)),
        row("frinta",    R2, 0x1e66_4000, Two, round(Some(NearestAway), false, Double)),
        row("frintx",    R2, 0x1e67_4000, Two, round(CURRENT, true, Double)),
        row("frinti",    R2, 0x1e67_c000, Two, round(CURRENT, false, Double)),
        row("fcvt",      R2, 0x1ee2_4000, Two, convert(Half, Single)),
        row("fcvt",      R2, 0x1ee2_c000, Two, convert(Half, Double)),
        row("fcmp",      FCMP, 0x1e20_2000, Compare, compare(false, false, Single)),
        row("fcmp",      FCMP, 0x1e20_2008, CompareZero, compare(true, false, Single)),
        row("fcmpe",     FCMP, 0x1e20_2010, Compare, compare(false, true, Single)),
        row("fcmpe",     FCMP, 0x1e20_2018, CompareZero, compare(true, true, Single)),
        row("fcmp",      FCMP, 0x1e60_2000, Compare, compare(false, false, Double)),
        row("fcmp",      FCMP, 0x1e60_2008, CompareZero, compare(true, false, Double)),
        row("fcmpe",     FCMP, 0x1e60_2010, Compare, compare(false, true, Double)),
        row("fcmpe",     FCMP, 0x1e60_2018, CompareZero, compare(true, true, Double)),
        row("fmov",      FMOV, 0x1e20_1000, FloatImmediate, Op::Float(Float::Constant(Single))),
        row("fmov",      FMOV, 0x1e60_1000, FloatImmediate, Op::Float(Float::Constant(Double))),
        row("fccmp",     CCMP, 0x1e20_0400, CompareRegister, compare_if(false, Single)),
        row("fccmpe",    CCMP, 0x1e20_0410, CompareRegister, compare_if(true, Single)),
        row("fccmp",     CCMP, 0x1e60_0400, CompareRegister, compare_if(false, Double)),
        row("fccmpe",    CCMP, 0x1e60_0410, CompareRegister, compare_if(true, Double)),
        row("fmul",      R3, 0x1e20_0800, Three, arithmetic(Arithmetic::Mul, Single)),
        row("fdiv",      R3, 0x1e20_1800, Three, arithmetic(Arithmetic::Div, Single)),
        row("fadd",      R3, 0x1e20_2800, Three, arithmetic(Arithmetic::Add, Single)),
        row("fsub",      R3, 0x1e20_3800, Three, arithmetic(Arithmetic::Sub, Single)),
        row("fmax",      R3, 0x1e20_4800, Three, arithmetic(Arithmetic::Max, Single)),
        row("fmin",      R3, 0x1e20_5800, Three, arithmetic(Arithmetic::Min, Single)),
        row("fmaxnm",    R3, 0x1e20_6800, Three, arithmetic(Arithmetic::MaxNum, Single)),
        row("fminnm",    R3, 0x1e20_7800, Three, arithmetic(Arithmetic::MinNum, Single)),
        row("fnmul",     R3, 0x1e20_8800, Three, arithmetic(Arithmetic::NegMul, Single)),
        row("fmul",      R3, 0x1e60_0800, Three, arithmetic(Arithmetic::Mul, Double)),
        row("fdiv",      R3, 0x1e60_1800, Three, arithmetic(Arithmetic::Div, Double)),
        row("fadd",      R3, 0x1e60_2800, Three, arithmetic(Arithmetic::Add, Double)),
        row("fsub",      R3, 0x1e60_3800, Three, arithmetic(Arithmetic::Sub, Double)),
        row("fmax",      R3, 0x1e60_4800, Three, arithmetic(Arithmetic::Max, Double)),
        row("fmin",      R3, 0x1e60_5800, Three, arithmetic(Arithmetic::Min, Double)),
        row("fmaxnm",    R3, 0x1e60_6800, Three, arithmetic(Arithmetic::MaxNum, Double)),
        row("fminnm",    R3, 0x1e60_7800, Three, arithmetic(Arithmetic::MinNum, Double)),
        row("fnmul",     R3, 0x1e60_8800, Three, arithmetic(Arithmetic::NegMul, Double)),
        row("fcsel",     CSEL, 0x1e20_0c00, Select, Op::Float(Float::Select(Single))),
        row("fcsel",     CSEL, 0x1e60_0c00, Select, Op::Float(Float::Select(Double))),
        row("fmadd",     R4, 0x1f00_0000, Four, multiply_add(false, false, Single)),
        row("fmsub",     R4, 0x1f00_8000, Four, multiply_add(true, false, Single)),
        row("fnmadd",    R4, 0x1f20_0000, Four, multiply_add(true, true, Single)),
        row("fnmsub",    R4, 0x1f20_8000, Four, multiply_add(false, true, Single)),
        row("fmadd",     R4, 0x1f40_0000, Four, multiply_add(false, false, Double)),
        row("fmsub",     R4, 0x1f40_8000, Four, multiply_add(true, false, Double)),
        row("fnmadd",    R4, 0x1f60_0000, Four, multiply_add(true, true, Double)),
        row("fnmsub",    R4, 0x1f60_8000, Four, multiply_add(false, true, Double)),
        // Advanced SIMD: moves, logic and integer arithmetic on lanes.
        row("dup",       R3, 0x5e00_0400, FromLane, Op::Vector(Vector::Duplicate { scalar: true })),
        row("suqadd",    LANE2, 0x5e20_3800, LanesTwo, scalar(add_other(true))),
        row("sqabs",     LANE2, 0x5e20_7800, LanesTwo, scalar(of_one(OfOne::SaturatedAbs))),
        row("cmgt",      R2, 0x5ee0_8800, LanesZero, scalar(of_one(OfOne::IsPositive))),
        row("cmeq",      R2, 0x5ee0_9800, LanesZero, scalar(of_one(OfOne::IsZero))),
        row("cmlt",      R2, 0x5ee0_a800, LanesZero, scalar(of_one(OfOne::IsNegative))),
        row("abs",       R2, 0x5ee0_b800, LanesTwo, scalar(of_one(OfOne::Abs))),
        row("sqxtn",     LANE2, 0x5e21_4800, LanesTwo, scalar(narrow(Narrowing::Signed))),
        row("usqadd",    LANE2, 0x7e20_3800, LanesTwo, scalar(add_other(false))),
        row("sqneg",     LANE2, 0x7e20_7800, LanesTwo, scalar(of_one(OfOne::SaturatedNeg))),
        row("cmge",      R2, 0x7ee0_8800, LanesZero, scalar(of_one(OfOne::IsNotNegative))),
        row("cmle",      R2, 0x7ee0_9800, LanesZero, scalar(of_one(OfOne::IsNotPositive))),
        row("neg",       R2, 0x7ee0_b800, LanesTwo, scalar(of_one(OfOne::Neg))),
        row("sqxtun",    LANE2, 0x7e21_2800, LanesTwo, scalar(narrow(Narrowing::SignedToUnsigned))),
        row("uqxtn",     LANE2, 0x7e21_4800, LanesTwo, scalar(narrow(Narrowing::Unsigned))),
        row("addp",      R2, 0x5ef1_b800, LanesTwo, Op::Vector(Vector::AddHalves)),
        row("sqadd",     LANE3, 0x5e20_0c00, LanesThree, scalar(of_two(OfTwo::SaturatedAdd, true))),
        row("sqsub",     LANE3, 0x5e20_2c00, LanesThree, scalar(of_two(OfTwo::SaturatedSub, true))),
        row("cmgt",      R3, 0x5ee0_3400, LanesThree, scalar(of_two(OfTwo::Greater, true))),
        row("cmge",      R3, 0x5ee0_3c00, LanesThree, scalar(of_two(OfTwo::GreaterOrEqual, true))),
        row("sshl",      R3, 0x5ee0_4400, LanesThree, scalar(of_two(SHIFT, true))),
        row("sqshl",     LANE3, 0x5e20_4c00, LanesThree, scalar(of_two(SATURATED_SHIFT, true))),
        row("srshl",     R3, 0x5ee0_5400, LanesThree, scalar(of_two(ROUNDED_SHIFT, true))),
        row("sqrshl",    LANE3, 0x5e20_5c00, LanesThree, scalar(of_two(ROUNDED_SATURATED_SHIFT, true))),
        row("add",       R3, 0x5ee0_8400, LanesThree, scalar(of_two(OfTwo::Add, false))),
        row("cmtst",     R3, 0x5ee0_8c00, LanesThree, scalar(of_two(OfTwo::AnyCommonBit, false))),
        row("sqdmulh",   LANE3, 0x5e20_b400, LanesThree, scalar(of_two(OfTwo::DoubledHigh { rounds: false }, true))),
        row("uqadd",     LANE3, 0x7e20_0c00, LanesThree, scalar(of_two(OfTwo::SaturatedAdd, false))),
        row("uqsub",     LANE3, 0x7e20_2c00, LanesThree, scalar(of_two(OfTwo::SaturatedSub, false))),
        row("cmhi",      R3, 0x7ee0_3400, LanesThree, scalar(of_two(OfTwo::Greater, false))),
        row("cmhs",      R3, 0x7ee0_3c00, LanesThree, scalar(of_two(OfTwo::GreaterOrEqual, false))),
        row("ushl",      R3, 0x7ee0_4400, LanesThree, scalar(of_two(SHIFT, false))),
        row("uqshl",     LANE3, 0x7e20_4c00, LanesThree, scalar(of_two(SATURATED_SHIFT, false))),
        row("urshl",     R3, 0x7ee0_5400, LanesThree, scalar(of_two(ROUNDED_SHIFT, false))),
        row("uqrshl",    LANE3, 0x7e20_5c00, LanesThree, scalar(of_two(ROUNDED_SATURATED_SHIFT, false))),
        row("sub",       R3, 0x7ee0_8400, LanesThree, scalar(of_two(OfTwo::Sub, false))),
        row("cmeq",      R3, 0x7ee0_8c00, LanesThree, scalar(of_two(OfTwo::Equal, false))),
        row("sqrdmulh",  LANE3, 0x7e20_b400, LanesThree, scalar(of_two(OfTwo::DoubledHigh { rounds: true }, true))),
        row("tbl",       WHOLE3, 0x0e00_0000, Table, table(1, false)),
        row("tbx",       WHOLE3, 0x0e00_1000, Table, table(1, true)),
        row("tbl",       WHOLE3, 0x0e00_2000, Table, table(2, false)),
        row("tbx",       WHOLE3, 0x0e00_3000, Table, table(2, true)),
        row("tbl",       WHOLE3, 0x0e00_4000, Table, table(3, false)),
        row("tbx",       WHOLE3, 0x0e00_5000, Table, table(3, true)),
        row("tbl",       WHOLE3, 0x0e00_6000, Table, table(4, false)),
        row("tbx",       WHOLE3, 0x0e00_7000, Table, table(4, true)),
        row("uzp1",      LANES3, 0x0e00_1800, LanesThree, permute(Permutation::Unzip, false)),
        row("trn1",      LANES3, 0x0e00_2800, LanesThree, permute(Permutation::Transpose, false)),
        row("zip1",      LANES3, 0x0e00_3800, LanesThree, permute(Permutation::Zip, false)),
        row("uzp2",      LANES3, 0x0e00_5800, LanesThree, permute(Permutation::Unzip, true)),
        row("trn2",      LANES3, 0x0e00_6800, LanesThree, permute(Permutation::Transpose, true)),
        row("zip2",      LANES3, 0x0e00_7800, LanesThree, permute(Permutation::Zip, true)),
        row("ext",       EXT, 0x2e00_0000, BytesExtract, Op::Vector(Vector::Extract)),
        row("dup",       WHOLE3, 0x0e00_0400, FromLane, Op::Vector(Vector::Duplicate { scalar: false })),
        row("dup",       WHOLE3, 0x0e00_0c00, ToLanes, Op::Vector(Vector::DuplicateGeneral)),
        row("smov",      R3, 0x0e00_2c00, FromLane, to_general(true, W)),
        row("umov",      R3, 0x0e00_3c00, FromLane, to_general(false, W)),
        row("ins",       R3, 0x4e00_1c00, ToLane, Op::Vector(Vector::InsertGeneral)),
        row("smov",      R3, 0x4e00_2c00, FromLane, to_general(true, X)),
        row("umov",      UMOV_X, 0x4e08_3c00, FromLane, to_general(false, X)),
        row("ins",       INS, 0x6e00_0400, LaneToLane, Op::Vector(Vector::Insert)),
        row("rev64",     LANES2, 0x0e20_0800, LanesTwo, of_one(OfOne::Reverse { size: 8 })),
        row("rev16",     LANES2, 0x0e20_1800, LanesTwo, of_one(OfOne::Reverse { size: 2 })),
        row("saddlp",    LANES2, 0x0e20_2800, LanesTwo, pair_sums(true, false)),
        row("suqadd",    LANES2, 0x0e20_3800, LanesTwo, add_other(true)),
        row("cls",       LANES2, 0x0e20_4800, LanesTwo, of_one(OfOne::CountSigns)),
        row("cnt",       LANES2, 0x0e20_5800, LanesTwo, of_one(OfOne::CountOnes)),
        row("sadalp",    LANES2, 0x0e20_6800, LanesTwo, pair_sums(true, true)),
        row("sqabs",     LANES2, 0x0e20_7800, LanesTwo, of_one(OfOne::SaturatedAbs)),
        row("cmgt",      LANES2, 0x0e20_8800, LanesZero, of_one(OfOne::IsPositive)),
        row("cmeq",      LANES2, 0x0e20_9800, LanesZero, of_one(OfOne::IsZero)),
        row("cmlt",      LANES2, 0x0e20_a800, LanesZero, of_one(OfOne::IsNegative)),
        row("abs",       LANES2, 0x0e20_b800, LanesTwo, of_one(OfOne::Abs)),
        row("xtn",       LANES2, 0x0e21_2800, LanesTwo, narrow(Narrowing::Cut)),
        row("sqxtn",     LANES2, 0x0e21_4800, LanesTwo, narrow(Narrowing::Signed)),
        row("urecpe",    WORDS, 0x0ea1_c800, LanesTwo, of_one(OfOne::Reciprocal)),
        row("rev32",     LANES2, 0x2e20_0800, LanesTwo, of_one(OfOne::Reverse { size: 4 })),
        row("uaddlp",    LANES2, 0x2e20_2800, LanesTwo, pair_sums(false, false)),
        row("usqadd",    LANES2, 0x2e20_3800, LanesTwo, add_other(false)),
        row("clz",       LANES2, 0x2e20_4800, LanesTwo, of_one(OfOne::CountZeros)),
        row("uadalp",    LANES2, 0x2e20_6800, LanesTwo, pair_sums(false, true)),
        row("sqneg",     LANES2, 0x2e20_7800, LanesTwo, of_one(OfOne::SaturatedNeg)),
        row("cmge",      LANES2, 0x2e20_8800, LanesZero, of_one(OfOne::IsNotNegative)),
        row("cmle",      LANES2, 0x2e20_9800, LanesZero, of_one(OfOne::IsNotPositive)),
        row("neg",       LANES2, 0x2e20_b800, LanesTwo, of_one(OfOne::Neg)),
        row("sqxtun",    LANES2, 0x2e21_2800, LanesTwo, narrow(Narrowing::SignedToUnsigned)),
        row("shll",      LANES2, 0x2e21_3800, LanesSize, widen(false)),
        row("uqxtn",     LANES2, 0x2e21_4800, LanesTwo, narrow(Narrowing::Unsigned)),
        row("not",       WHOLE2, 0x2e20_5800, BytesTwo, of_one(OfOne::Not)),
        row("rbit",      WHOLE2, 0x2e60_5800, BytesTwo, of_one(OfOne::ReverseBits)),
        row("ursqrte",   WORDS, 0x2ea1_c800, LanesTwo, of_one(OfOne::ReciprocalSquareRoot)),
        row("saddlv",    LANES2, 0x0e30_3800, LanesTwo, reduce(OfTwo::Add, true, true)),
        row("smaxv",     LANES2, 0x0e30_a800, LanesTwo, reduce(OfTwo::Max, true, false)),
        row("sminv",     LANES2, 0x0e31_a800, LanesTwo, reduce(OfTwo::Min, true, false)),
        row("addv",      LANES2, 0x0e31_b800, LanesTwo, reduce(OfTwo::Add, false, false)),
        row("uaddlv",    LANES2, 0x2e30_3800, LanesTwo, reduce(OfTwo::Add, false, true)),
        row("umaxv",     LANES2, 0x2e30_a800, LanesTwo, reduce(OfTwo::Max, false, false)),
        row("uminv",     LANES2, 0x2e31_a800, LanesTwo, reduce(OfTwo::Min, false, false)),
        row("shadd",     LANES3, 0x0e20_0400, LanesThree, of_two(OfTwo::HalvedAdd, true)),
        row("sqadd",     LANES3, 0x0e20_0c00, LanesThree, of_two(OfTwo::SaturatedAdd, true)),
        row("srhadd",    LANES3, 0x0e20_1400, LanesThree, of_two(OfTwo::RoundedHalvedAdd, true)),
        row("shsub",     LANES3, 0x0e20_2400, LanesThree, of_two(OfTwo::HalvedSub, true)),
        row("sqsub",     LANES3, 0x0e20_2c00, LanesThree, of_two(OfTwo::SaturatedSub, true)),
        row("cmgt",      LANES3, 0x0e20_3400, LanesThree, of_two(OfTwo::Greater, true)),
        row("cmge",      LANES3, 0x0e20_3c00, LanesThree, of_two(OfTwo::GreaterOrEqual, true)),
        row("sshl",      LANES3, 0x0e20_4400, LanesThree, of_two(SHIFT, true)),
        row("sqshl",     LANES3, 0x0e20_4c00, LanesThree, of_two(SATURATED_SHIFT, true)),
        row("srshl",     LANES3, 0x0e20_5400, LanesThree, of_two(ROUNDED_SHIFT, true)),
        row("sqrshl",    LANES3, 0x0e20_5c00, LanesThree, of_two(ROUNDED_SATURATED_SHIFT, true)),
        row("smax",      LANES3, 0x0e20_6400, LanesThree, of_two(OfTwo::Max, true)),
        row("smin",      LANES3, 0x0e20_6c00, LanesThree, of_two(OfTwo::Min, true)),
        row("sabd",      LANES3, 0x0e20_7400, LanesThree, of_two(OfTwo::Distance, true)),
        row("saba",      LANES3, 0x0e20_7c00, LanesThree, accumulate(OfTwo::Distance, true, false)),
        row("add",       LANES3, 0x0e20_8400, LanesThree, of_two(OfTwo::Add, false)),
        row("cmtst",     LANES3, 0x0e20_8c00, LanesThree, of_two(OfTwo::AnyCommonBit, false)),
        row("mla",       LANES3, 0x0e20_9400, LanesThree, accumulate(OfTwo::Mul, false, false)),
        row("mul",       LANES3, 0x0e20_9c00, LanesThree, of_two(OfTwo::Mul, false)),
        row("smaxp",     LANES3, 0x0e20_a400, LanesThree, pairs(OfTwo::Max, true)),
        row("sminp",     LANES3, 0x0e20_ac00, LanesThree, pairs(OfTwo::Min, true)),
        row("sqdmulh",   LANES3, 0x0e20_b400, LanesThree, of_two(OfTwo::DoubledHigh { rounds: false }, true)),
        row("addp",      LANES3, 0x0e20_bc00, LanesThree, pairs(OfTwo::Add, false)),
        row("and",       WHOLE3, 0x0e20_1c00, BytesThree, Op::Vector(Vector::Bitwise(Alu::And))),
        row("bic",       WHOLE3, 0x0e60_1c00, BytesThree, Op::Vector(Vector::Bitwise(Alu::AndNot))),
        row("orr",       WHOLE3, 0x0ea0_1c00, BytesThree, Op::Vector(Vector::Bitwise(Alu::Or))),
        row("orn",       WHOLE3, 0x0ee0_1c00, BytesThree, Op::Vector(Vector::Bitwise(Alu::OrNot))),
        row("uhadd",     LANES3, 0x2e20_0400, LanesThree, of_two(OfTwo::HalvedAdd, false)),
        row("uqadd",     LANES3, 0x2e20_0c00, LanesThree, of_two(OfTwo::SaturatedAdd, false)),
        row("urhadd",    LANES3, 0x2e20_1400, LanesThree, of_two(OfTwo::RoundedHalvedAdd, false)),
        row("uhsub",     LANES3, 0x2e20_2400, LanesThree, of_two(OfTwo::HalvedSub, false)),
        row("uqsub",     LANES3, 0x2e20_2c00, LanesThree, of_two(OfTwo::SaturatedSub, false)),
        row("cmhi",      LANES3, 0x2e20_3400, LanesThree, of_two(OfTwo::Greater, false)),
        row("cmhs",      LANES3, 0x2e20_3c00, LanesThree, of_two(OfTwo::GreaterOrEqual, false)),
        row("ushl",      LANES3, 0x2e20_4400, LanesThree, of_two(SHIFT, false)),
        row("uqshl",     LANES3, 0x2e20_4c00, LanesThree, of_two(SATURATED_SHIFT, false)),
        row("urshl",     LANES3, 0x2e20_5400, LanesThree, of_two(ROUNDED_SHIFT, false)),
        row("uqrshl",    LANES3, 0x2e20_5c00, LanesThree, of_two(ROUNDED_SATURATED_SHIFT, false)),
        row("umax",      LANES3, 0x2e20_6400, LanesThree, of_two(OfTwo::Max, false)),
        row("umin",      LANES3, 0x2e20_6c00, LanesThree, of_two(OfTwo::Min, false)),
        row("uabd",      LANES3, 0x2e20_7400, LanesThree, of_two(OfTwo::Distance, false)),
        row("uaba",      LANES3, 0x2e20_7c00, LanesThree, accumulate(OfTwo::Distance, false, false)),
        row("sub",       LANES3, 0x2e20_8400, LanesThree, of_two(OfTwo::Sub, false)),
        row("cmeq",      LANES3, 0x2e20_8c00, LanesThree, of_two(OfTwo::Equal, false)),
        row("mls",       LANES3, 0x2e20_9400, LanesThree, accumulate(OfTwo::Mul, false, true)),
        row("pmul",      LANES3, 0x2e20_9c00, LanesThree, of_two(OfTwo::MulPolynomials, false)),
        row("umaxp",     LANES3, 0x2e20_a400, LanesThree, pairs(OfTwo::Max, false)),
        row("uminp",     LANES3, 0x2e20_ac00, LanesThree, pairs(OfTwo::Min, false)),
        row("sqrdmulh",  LANES3, 0x2e20_b400, LanesThree, of_two(OfTwo::DoubledHigh { rounds: true }, true)),
        row("eor",       WHOLE3, 0x2e20_1c00, BytesThree, Op::Vector(Vector::Bitwise(Alu::Xor))),
        row("bsl",       WHOLE3, 0x2e60_1c00, BytesThree, Op::Vector(Vector::Choose(Choice::ByTarget))),
        row("bit",       WHOLE3, 0x2ea0_1c00, BytesThree, Op::Vector(Vector::Choose(Choice::IfSet))),
        row("bif",       WHOLE3, 0x2ee0_1c00, BytesThree, Op::Vector(Vector::Choose(Choice::IfClear))),
        row("movi",      SHIFTED_S, 0x0f00_0400, LanesImmediate, Op::Vector(Vector::Constant { inverted: false })),
        row("orr",       SHIFTED_S, 0x0f00_1400, LanesImmediate, Op::Vector(Vector::BitwiseConstant(Alu::Or))),
        row("movi",      SHIFTED_H, 0x0f00_8400, LanesImmediate, Op::Vector(Vector::Constant { inverted: false })),
        row("orr",       SHIFTED_H, 0x0f00_9400, LanesImmediate, Op::Vector(Vector::BitwiseConstant(Alu::Or))),
        row("movi",      SHIFTED_ONES, 0x0f00_c400, LanesImmediate, Op::Vector(Vector::Constant { inverted: false })),
        row("movi",      BYTES, 0x0f00_e400, LanesImmediate, Op::Vector(Vector::Constant { inverted: false })),
        row("mvni",      SHIFTED_S, 0x2f00_0400, LanesImmediate, Op::Vector(Vector::Constant { inverted: true })),
        row("bic",       SHIFTED_S, 0x2f00_1400, LanesImmediate, Op::Vector(Vector::BitwiseConstant(Alu::AndNot))),
        row("mvni",      SHIFTED_H, 0x2f00_8400, LanesImmediate, Op::Vector(Vector::Constant { inverted: true })),
        row("bic",       SHIFTED_H, 0x2f00_9400, LanesImmediate, Op::Vector(Vector::BitwiseConstant(Alu::AndNot))),
        row("mvni",      SHIFTED_ONES, 0x2f00_c400, LanesImmediate, Op::Vector(Vector::Constant { inverted: true })),
        row("movi",      MASK, 0x2f00_e400, LanesImmediate, Op::Vector(Vector::Constant { inverted: false })),
        row("movi",      MASK, 0x6f00_e400, LanesImmediate, Op::Vector(Vector::Constant { inverted: false })),
        // Arithmetic with lanes of two sizes, shifts by an immediate, and multiplication by one
        // element.
        row("sqdmlal",   LANE3, 0x5e20_9000, LanesThree, scalar(long(LongOfTwo::DoubledMul, true, ADDS))),
        row("sqdmlsl",   LANE3, 0x5e20_b000, LanesThree, scalar(long(LongOfTwo::DoubledMul, true, SUBTRACTS))),
        row("sqdmull",   LANE3, 0x5e20_d000, LanesThree, scalar(long(LongOfTwo::DoubledMul, true, REPLACES))),
        row("sshr",      LANE_SHIFT_D, 0x5f40_0400, LanesShift, scalar(shift_right(true, false, false))),
        row("ssra",      LANE_SHIFT_D, 0x5f40_1400, LanesShift, scalar(shift_right(true, false, true))),
        row("srshr",     LANE_SHIFT_D, 0x5f40_2400, LanesShift, scalar(shift_right(true, true, false))),
        row("srsra",     LANE_SHIFT_D, 0x5f40_3400, LanesShift, scalar(shift_right(true, true, true))),
        row("shl",       LANE_SHIFT_D, 0x5f40_5400, LanesShift, scalar(shift_left(Narrowing::Cut))),
        row("sqshl",     LANE_SHIFT, 0x5f00_7400, LanesShift, scalar(shift_left(Narrowing::Signed))),
        row("sqshrn",    LANE_SHIFT, 0x5f00_9400, LanesShift, scalar(narrow(Narrowing::Signed))),
        row("sqrshrn",   LANE_SHIFT, 0x5f00_9c00, LanesShift, scalar(narrow_rounded(Narrowing::Signed))),
        row("ushr",      LANE_SHIFT_D, 0x7f40_0400, LanesShift, scalar(shift_right(false, false, false))),
        row("usra",      LANE_SHIFT_D, 0x7f40_1400, LanesShift, scalar(shift_right(false, false, true))),
        row("urshr",     LANE_SHIFT_D, 0x7f40_2400, LanesShift, scalar(shift_right(false, true, false))),
        row("ursra",     LANE_SHIFT_D, 0x7f40_3400, LanesShift, scalar(shift_right(false, true, true))),
        row("sri",       LANE_SHIFT_D, 0x7f40_4400, LanesShift, scalar(shift_insert(true))),
        row("sli",       LANE_SHIFT_D, 0x7f40_5400, LanesShift, scalar(shift_insert(false))),
        row("sqshlu",    LANE_SHIFT, 0x7f00_6400, LanesShift, scalar(shift_left(Narrowing::SignedToUnsigned))),
        row("uqshl",     LANE_SHIFT, 0x7f00_7400, LanesShift, scalar(shift_left(Narrowing::Unsigned))),
        row("sqshrun",   LANE_SHIFT, 0x7f00_8400, LanesShift, scalar(narrow(Narrowing::SignedToUnsigned))),
        row("sqrshrun",  LANE_SHIFT, 0x7f00_8c00, LanesShift, scalar(narrow_rounded(Narrowing::SignedToUnsigned))),
        row("uqshrn",    LANE_SHIFT, 0x7f00_9400, LanesShift, scalar(narrow(Narrowing::Unsigned))),
        row("uqrshrn",   LANE_SHIFT, 0x7f00_9c00, LanesShift, scalar(narrow_rounded(Narrowing::Unsigned))),
        row("sqdmlal",   LANE_ELEMENT, 0x5f00_3000, LanesElement, scalar(long_by_element(LongOfTwo::DoubledMul, true, ADDS))),
        row("sqdmlsl",   LANE_ELEMENT, 0x5f00_7000, LanesElement, scalar(long_by_element(LongOfTwo::DoubledMul, true, SUBTRACTS))),
        row("sqdmull",   LANE_ELEMENT, 0x5f00_b000, LanesElement, scalar(long_by_element(LongOfTwo::DoubledMul, true, REPLACES))),
        row("sqdmulh",   LANE_ELEMENT, 0x5f00_c000, LanesElement, scalar(by_element(OfTwo::DoubledHigh { rounds: false }, REPLACES))),
        row("sqrdmulh",  LANE_ELEMENT, 0x5f00_d000, LanesElement, scalar(by_element(OfTwo::DoubledHigh { rounds: true }, REPLACES))),
        row("saddl",     LANES3, 0x0e20_0000, LanesThree, long(LongOfTwo::Add, true, REPLACES)),
        row("saddw",     LANES3, 0x0e20_1000, LanesThree, wide(true, false)),
        row("ssubl",     LANES3, 0x0e20_2000, LanesThree, long(LongOfTwo::Sub, true, REPLACES)),
        row("ssubw",     LANES3, 0x0e20_3000, LanesThree, wide(true, true)),
        row("addhn",     LANES3, 0x0e20_4000, LanesThree, high_half(false, false)),
        row("sabal",     LANES3, 0x0e20_5000, LanesThree, long(LongOfTwo::Distance, true, ADDS)),
        row("subhn",     LANES3, 0x0e20_6000, LanesThree, high_half(true, false)),
        row("sabdl",     LANES3, 0x0e20_7000, LanesThree, long(LongOfTwo::Distance, true, REPLACES)),
        row("smlal",     LANES3, 0x0e20_8000, LanesThree, long(LongOfTwo::Mul, true, ADDS)),
        row("sqdmlal",   LANES3, 0x0e20_9000, LanesThree, long(LongOfTwo::DoubledMul, true, ADDS)),
        row("smlsl",     LANES3, 0x0e20_a000, LanesThree, long(LongOfTwo::Mul, true, SUBTRACTS)),
        row("sqdmlsl",   LANES3, 0x0e20_b000, LanesThree, long(LongOfTwo::DoubledMul, true, SUBTRACTS)),
        row("smull",     LANES3, 0x0e20_c000, LanesThree, long(LongOfTwo::Mul, true, REPLACES)),
        row("sqdmull",   LANES3, 0x0e20_d000, LanesThree, long(LongOfTwo::DoubledMul, true, REPLACES)),
        row("pmull",     LANES3, 0x0e20_e000, LanesThree, long(LongOfTwo::MulPolynomials, false, REPLACES)),
        row("uaddl",     LANES3, 0x2e20_0000, LanesThree, long(LongOfTwo::Add, false, REPLACES)),
        row("uaddw",     LANES3, 0x2e20_1000, LanesThree, wide(false, false)),
        row("usubl",     LANES3, 0x2e20_2000, LanesThree, long(LongOfTwo::Sub, false, REPLACES)),
        row("usubw",     LANES3, 0x2e20_3000, LanesThree, wide(false, true)),
        row("raddhn",    LANES3, 0x2e20_4000, LanesThree, high_half(false, true)),
        row("uabal",     LANES3, 0x2e20_5000, LanesThree, long(LongOfTwo::Distance, false, ADDS)),
        row("rsubhn",    LANES3, 0x2e20_6000, LanesThree, high_half(true, true)),
        row("uabdl",     LANES3, 0x2e20_7000, LanesThree, long(LongOfTwo::Distance, false, REPLACES)),
        row("umlal",     LANES3, 0x2e20_8000, LanesThree, long(LongOfTwo::Mul, false, ADDS)),
        row("umlsl",     LANES3, 0x2e20_a000, LanesThree, long(LongOfTwo::Mul, false, SUBTRACTS)),
        row("umull",     LANES3, 0x2e20_c000, LanesThree, long(LongOfTwo::Mul, false, REPLACES)),
        row("sshr",      LANES_SHIFT, 0x0f00_0400, LanesShift, shift_right(true, false, false)),
        row("ssra",      LANES_SHIFT, 0x0f00_1400, LanesShift, shift_right(true, false, true)),
        row("srshr",     LANES_SHIFT, 0x0f00_2400, LanesShift, shift_right(true, true, false)),
        row("srsra",     LANES_SHIFT, 0x0f00_3400, LanesShift, shift_right(true, true, true)),
        row("shl",       LANES_SHIFT, 0x0f00_5400, LanesShift, shift_left(Narrowing::Cut)),
        row("sqshl",     LANES_SHIFT, 0x0f00_7400, LanesShift, shift_left(Narrowing::Signed)),
        row("shrn",      LANES_SHIFT, 0x0f00_8400, LanesShift, narrow(Narrowing::Cut)),
        row("rshrn",     LANES_SHIFT, 0x0f00_8c00, LanesShift, narrow_rounded(Narrowing::Cut)),
        row("sqshrn",    LANES_SHIFT, 0x0f00_9400, LanesShift, narrow(Narrowing::Signed)),
        row("sqrshrn",   LANES_SHIFT, 0x0f00_9c00, LanesShift, narrow_rounded(Narrowing::Signed)),
        row("sshll",     LANES_SHIFT, 0x0f00_a400, LanesShift, widen(true)),
        row("ushr",      LANES_SHIFT, 0x2f00_0400, LanesShift, shift_right(false, false, false)),
        row("usra",      LANES_SHIFT, 0x2f00_1400, LanesShift, shift_right(false, false, true)),
        row("urshr",     LANES_SHIFT, 0x2f00_2400, LanesShift, shift_right(false, true, false)),
        row("ursra",     LANES_SHIFT, 0x2f00_3400, LanesShift, shift_right(false, true, true)),
        row("sri",       LANES_SHIFT, 0x2f00_4400, LanesShift, shift_insert(true)),
        row("sli",       LANES_SHIFT, 0x2f00_5400, LanesShift, shift_insert(false)),
        row("sqshlu",    LANES_SHIFT, 0x2f00_6400, LanesShift, shift_left(Narrowing::SignedToUnsigned)),
        row("uqshl",     LANES_SHIFT, 0x2f00_7400, LanesShift, shift_left(Narrowing::Unsigned)),
        row("sqshrun",   LANES_SHIFT, 0x2f00_8400, LanesShift, narrow(Narrowing::SignedToUnsigned)),
        row("sqrshrun",  LANES_SHIFT, 0x2f00_8c00, LanesShift, narrow_rounded(Narrowing::SignedToUnsigned)),
        row("uqshrn",    LANES_SHIFT, 0x2f00_9400, LanesShift, narrow(Narrowing::Unsigned)),
        row("uqrshrn",   LANES_SHIFT, 0x2f00_9c00, LanesShift, narrow_rounded(Narrowing::Unsigned)),
        row("ushll",     LANES_SHIFT, 0x2f00_a400, LanesShift, widen(false)),
        row("smlal",     ELEMENT, 0x0f00_2000, LanesElement, long_by_element(LongOfTwo::Mul, true, ADDS)),
        row("sqdmlal",   ELEMENT, 0x0f00_3000, LanesElement, long_by_element(LongOfTwo::DoubledMul, true, ADDS)),
        row("smlsl",     ELEMENT, 0x0f00_6000, LanesElement, long_by_element(LongOfTwo::Mul, true, SUBTRACTS)),
        row("sqdmlsl",   ELEMENT, 0x0f00_7000, LanesElement, long_by_element(LongOfTwo::DoubledMul, true, SUBTRACTS)),
        row("mul",       ELEMENT, 0x0f00_8000, LanesElement, by_element(OfTwo::Mul, REPLACES)),
        row("smull",     ELEMENT, 0x0f00_a000, LanesElement, long_by_element(LongOfTwo::Mul, true, REPLACES)),
        row("sqdmull",   ELEMENT, 0x0f00_b000, LanesElement, long_by_element(LongOfTwo::DoubledMul, true, REPLACES)),
        row("sqdmulh",   ELEMENT, 0x0f00_c000, LanesElement, by_element(OfTwo::DoubledHigh { rounds: false }, REPLACES)),
        row("sqrdmulh",  ELEMENT, 0x0f00_d000, LanesElement, by_element(OfTwo::DoubledHigh { rounds: true }, REPLACES)),
        row("mla",       ELEMENT, 0x2f00_0000, LanesElement, by_element(OfTwo::Mul, ADDS)),
        row("umlal",     ELEMENT, 0x2f00_2000, LanesElement, long_by_element(LongOfTwo::Mul, false, ADDS)),
        row("mls",       ELEMENT, 0x2f00_4000, LanesElement, by_element(OfTwo::Mul, SUBTRACTS)),
        row("umlsl",     ELEMENT, 0x2f00_6000, LanesElement, long_by_element(LongOfTwo::Mul, false, SUBTRACTS)),
        row("umull",     ELEMENT, 0x2f00_a000, LanesElement, long_by_element(LongOfTwo::Mul, false, REPLACES)),
        // Advanced SIMD: numbers for floating point in lanes.
        row("fcvtns",   NUMBER2, 0x5e21_a800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: NearestEven, signed: true }))),
        row("fcvtms",   NUMBER2, 0x5e21_b800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: Down, signed: true }))),
        row("fcvtas",   NUMBER2, 0x5e21_c800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: NearestAway, signed: true }))),
        row("scvtf",    NUMBER2, 0x5e21_d800, LanesTwo, scalar(number(OfNumber::FromInteger { signed: true }))),
        row("fcmgt",    NUMBER2, 0x5ea0_c800, LanesZero, scalar(number(OfNumber::CompareZero(Relation::Greater)))),
        row("fcmeq",    NUMBER2, 0x5ea0_d800, LanesZero, scalar(number(OfNumber::CompareZero(Relation::Equal)))),
        row("fcmlt",    NUMBER2, 0x5ea0_e800, LanesZero, scalar(number(OfNumber::CompareZero(Relation::Less)))),
        row("fcvtps",   NUMBER2, 0x5ea1_a800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: Up, signed: true }))),
        row("fcvtzs",   NUMBER2, 0x5ea1_b800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: TowardZero, signed: true }))),
        row("frecpe",   NUMBER2, 0x5ea1_d800, LanesTwo, scalar(number(OfNumber::Reciprocal))),
        row("frecpx",   NUMBER2, 0x5ea1_f800, LanesTwo, scalar(number(OfNumber::ReciprocalExponent))),
        row("fcvtxn",   R2, 0x7e61_6800, LanesTwo, scalar(narrow_numbers(true))),
        row("fcvtnu",   NUMBER2, 0x7e21_a800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: NearestEven, signed: false }))),
        row("fcvtmu",   NUMBER2, 0x7e21_b800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: Down, signed: false }))),
        row("fcvtau",   NUMBER2, 0x7e21_c800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: NearestAway, signed: false }))),
        row("ucvtf",    NUMBER2, 0x7e21_d800, LanesTwo, scalar(number(OfNumber::FromInteger { signed: false }))),
        row("fcmge",    NUMBER2, 0x7ea0_c800, LanesZero, scalar(number(OfNumber::CompareZero(Relation::GreaterOrEqual)))),
        row("fcmle",    NUMBER2, 0x7ea0_d800, LanesZero, scalar(number(OfNumber::CompareZero(Relation::LessOrEqual)))),
        row("fcvtpu",   NUMBER2, 0x7ea1_a800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: Up, signed: false }))),
        row("fcvtzu",   NUMBER2, 0x7ea1_b800, LanesTwo, scalar(number(OfNumber::ToInteger { rounding: TowardZero, signed: false }))),
        row("frsqrte",  NUMBER2, 0x7ea1_d800, LanesTwo, scalar(number(OfNumber::ReciprocalSquareRoot))),
        row("fmaxnmp",  NUMBER2, 0x7e30_c800, LanesTwo, reduce_numbers(Arithmetic::MaxNum, true)),
        row("faddp",    NUMBER2, 0x7e30_d800, LanesTwo, reduce_numbers(Arithmetic::Add, true)),
        row("fmaxp",    NUMBER2, 0x7e30_f800, LanesTwo, reduce_numbers(Arithmetic::Max, true)),
        row("fminnmp",  NUMBER2, 0x7eb0_c800, LanesTwo, reduce_numbers(Arithmetic::MinNum, true)),
        row("fminp",    NUMBER2, 0x7eb0_f800, LanesTwo, reduce_numbers(Arithmetic::Min, true)),
        row("fmulx",    NUMBER3, 0x5e20_dc00, LanesThree, scalar(numbers(OfNumbers::Arithmetic(Arithmetic::MulExtended), false))),
        row("fcmeq",    NUMBER3, 0x5e20_e400, LanesThree, scalar(numbers(OfNumbers::Compare(Relation::Equal), false))),
        row("frecps",   NUMBER3, 0x5e20_fc00, LanesThree, scalar(numbers(OfNumbers::Arithmetic(Arithmetic::ReciprocalStep), false))),
        row("frsqrts",  NUMBER3, 0x5ea0_fc00, LanesThree, scalar(numbers(OfNumbers::Arithmetic(Arithmetic::ReciprocalSquareRootStep), false))),
        row("fcmge",    NUMBER3, 0x7e20_e400, LanesThree, scalar(numbers(OfNumbers::Compare(Relation::GreaterOrEqual), false))),
        row("facge",    NUMBER3, 0x7e20_ec00, LanesThree, scalar(numbers(OfNumbers::CompareMagnitudes(Relation::GreaterOrEqual), false))),
        row("fabd",     NUMBER3, 0x7ea0_d400, LanesThree, scalar(numbers(OfNumbers::Arithmetic(Arithmetic::Distance), false))),
        row("fcmgt",    NUMBER3, 0x7ea0_e400, LanesThree, scalar(numbers(OfNumbers::Compare(Relation::Greater), false))),
        row("facgt",    NUMBER3, 0x7ea0_ec00, LanesThree, scalar(numbers(OfNumbers::CompareMagnitudes(Relation::Greater), false))),
        row("scvtf",    LANE_SHIFT, 0x5f00_e400, LanesShift, scalar(number(OfNumber::FromInteger { signed: true }))),
        row("fcvtzs",   LANE_SHIFT, 0x5f00_fc00, LanesShift, scalar(number(OfNumber::ToInteger { rounding: TowardZero, signed: true }))),
        row("ucvtf",    LANE_SHIFT, 0x7f00_e400, LanesShift, scalar(number(OfNumber::FromInteger { signed: false }))),
        row("fcvtzu",   LANE_SHIFT, 0x7f00_fc00, LanesShift, scalar(number(OfNumber::ToInteger { rounding: TowardZero, signed: false }))),
        row("fmla",     NUMBER_ELEMENT, 0x5f80_1000, LanesElement, scalar(multiply_add_numbers(false, true))),
        row("fmls",     NUMBER_ELEMENT, 0x5f80_5000, LanesElement, scalar(multiply_add_numbers(true, true))),
        row("fmul",     NUMBER_ELEMENT, 0x5f80_9000, LanesElement, scalar(numbers(OfNumbers::Arithmetic(Arithmetic::Mul), true))),
        row("fmulx",    NUMBER_ELEMENT, 0x7f80_9000, LanesElement, scalar(numbers(OfNumbers::Arithmetic(Arithmetic::MulExtended), true))),
        row("fcvtn",    NUMBERS2, 0x0e21_6800, LanesTwo, narrow_numbers(false)),
        row("fcvtl",    NUMBERS2, 0x0e21_7800, LanesTwo, Op::Vector(Vector::WidenNumbers)),
        row("frintn",   NUMBERS2, 0x0e21_8800, LanesTwo, number(OfNumber::Round { rounding: Some(NearestEven), raises_inexact: false })),
        row("frintm",   NUMBERS2, 0x0e21_9800, LanesTwo, number(OfNumber::Round { rounding: Some(Down), raises_inexact: false })),
        row("fcvtns",   NUMBERS2, 0x0e21_a800, LanesTwo, number(OfNumber::ToInteger { rounding: NearestEven, signed: true })),
        row("fcvtms",   NUMBERS2, 0x0e21_b800, LanesTwo, number(OfNumber::ToInteger { rounding: Down, signed: true })),
        row("fcvtas",   NUMBERS2, 0x0e21_c800, LanesTwo, number(OfNumber::ToInteger { rounding: NearestAway, signed: true })),
        row("scvtf",    NUMBERS2, 0x0e21_d800, LanesTwo, number(OfNumber::FromInteger { signed: true })),
        row("fcmgt",    NUMBERS2, 0x0ea0_c800, LanesZero, number(OfNumber::CompareZero(Relation::Greater))),
        row("fcmeq",    NUMBERS2, 0x0ea0_d800, LanesZero, number(OfNumber::CompareZero(Relation::Equal))),
        row("fcmlt",    NUMBERS2, 0x0ea0_e800, LanesZero, number(OfNumber::CompareZero(Relation::Less))),
        row("fabs",     NUMBERS2, 0x0ea0_f800, LanesTwo, number(OfNumber::Sign(NewSign::Cleared))),
        row("frintp",   NUMBERS2, 0x0ea1_8800, LanesTwo, number(OfNumber::Round { rounding: Some(Up), raises_inexact: false })),
        row("frintz",   NUMBERS2, 0x0ea1_9800, LanesTwo, number(OfNumber::Round { rounding: Some(TowardZero), raises_inexact: false })),
        row("fcvtps",   NUMBERS2, 0x0ea1_a800, LanesTwo, number(OfNumber::ToInteger { rounding: Up, signed: true })),
        row("fcvtzs",   NUMBERS2, 0x0ea1_b800, LanesTwo, number(OfNumber::ToInteger { rounding: TowardZero, signed: true })),
        row("frecpe",   NUMBERS2, 0x0ea1_d800, LanesTwo, number(OfNumber::Reciprocal)),
        row("fcvtxn",   WHOLE2, 0x2e61_6800, LanesTwo, narrow_numbers(true)),
        row("frinta",   NUMBERS2, 0x2e21_8800, LanesTwo, number(OfNumber::Round { rounding: Some(NearestAway), raises_inexact: false })),
        row("frintx",   NUMBERS2, 0x2e21_9800, LanesTwo, number(OfNumber::Round { rounding: CURRENT, raises_inexact: true })),
        row("fcvtnu",   NUMBERS2, 0x2e21_a800, LanesTwo, number(OfNumber::ToInteger { rounding: NearestEven, signed: false })),
        row("fcvtmu",   NUMBERS2, 0x2e21_b800, LanesTwo, number(OfNumber::ToInteger { rounding: Down, signed: false })),
        row("fcvtau",   NUMBERS2, 0x2e21_c800, LanesTwo, number(OfNumber::ToInteger { rounding: NearestAway, signed: false })),
        row("ucvtf",    NUMBERS2, 0x2e21_d800, LanesTwo, number(OfNumber::FromInteger { signed: false })),
        row("fcmge",    NUMBERS2, 0x2ea0_c800, LanesZero, number(OfNumber::CompareZero(Relation::GreaterOrEqual))),
        row("fcmle",    NUMBERS2, 0x2ea0_d800, LanesZero, number(OfNumber::CompareZero(Relation::LessOrEqual))),
        row("fneg",     NUMBERS2, 0x2ea0_f800, LanesTwo, number(OfNumber::Sign(NewSign::Inverted))),
        row("frinti",   NUMBERS2, 0x2ea1_9800, LanesTwo, number(OfNumber::Round { rounding: CURRENT, raises_inexact: false })),
        row("fcvtpu",   NUMBERS2, 0x2ea1_a800, LanesTwo, number(OfNumber::ToInteger { rounding: Up, signed: false })),
        row("fcvtzu",   NUMBERS2, 0x2ea1_b800, LanesTwo, number(OfNumber::ToInteger { rounding: TowardZero, signed: false })),
        row("frsqrte",  NUMBERS2, 0x2ea1_d800, LanesTwo, number(OfNumber::ReciprocalSquareRoot)),
        row("fsqrt",    NUMBERS2, 0x2ea1_f800, LanesTwo, number(OfNumber::SquareRoot)),
        row("fmaxnmv",  R2, 0x6e30_c800, LanesTwo, reduce_numbers(Arithmetic::MaxNum, false)),
        row("fmaxv",    R2, 0x6e30_f800, LanesTwo, reduce_numbers(Arithmetic::Max, false)),
        row("fminnmv",  R2, 0x6eb0_c800, LanesTwo, reduce_numbers(Arithmetic::MinNum, false)),
        row("fminv",    R2, 0x6eb0_f800, LanesTwo, reduce_numbers(Arithmetic::Min, false)),
        row("fmaxnm",   NUMBERS3, 0x0e20_c400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::MaxNum), false)),
        row("fmla",     NUMBERS3, 0x0e20_cc00, LanesThree, multiply_add_numbers(false, false)),
        row("fadd",     NUMBERS3, 0x0e20_d400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Add), false)),
        row("fmulx",    NUMBERS3, 0x0e20_dc00, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::MulExtended), false)),
        row("fcmeq",    NUMBERS3, 0x0e20_e400, LanesThree, numbers(OfNumbers::Compare(Relation::Equal), false)),
        row("fmax",     NUMBERS3, 0x0e20_f400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Max), false)),
        row("frecps",   NUMBERS3, 0x0e20_fc00, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::ReciprocalStep), false)),
        row("fminnm",   NUMBERS3, 0x0ea0_c400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::MinNum), false)),
        row("fmls",     NUMBERS3, 0x0ea0_cc00, LanesThree, multiply_add_numbers(true, false)),
        row("fsub",     NUMBERS3, 0x0ea0_d400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Sub), false)),
        row("fmin",     NUMBERS3, 0x0ea0_f400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Min), false)),
        row("frsqrts",  NUMBERS3, 0x0ea0_fc00, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::ReciprocalSquareRootStep), false)),
        row("fmaxnmp",  NUMBERS3, 0x2e20_c400, LanesThree, number_pairs(Arithmetic::MaxNum)),
        row("faddp",    NUMBERS3, 0x2e20_d400, LanesThree, number_pairs(Arithmetic::Add)),
        row("fmul",     NUMBERS3, 0x2e20_dc00, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Mul), false)),
        row("fcmge",    NUMBERS3, 0x2e20_e400, LanesThree, numbers(OfNumbers::Compare(Relation::GreaterOrEqual), false)),
        row("facge",    NUMBERS3, 0x2e20_ec00, LanesThree, numbers(OfNumbers::CompareMagnitudes(Relation::GreaterOrEqual), false)),
        row("fmaxp",    NUMBERS3, 0x2e20_f400, LanesThree, number_pairs(Arithmetic::Max)),
        row("fdiv",     NUMBERS3, 0x2e20_fc00, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Div), false)),
        row("fminnmp",  NUMBERS3, 0x2ea0_c400, LanesThree, number_pairs(Arithmetic::MinNum)),
        row("fabd",     NUMBERS3, 0x2ea0_d400, LanesThree, numbers(OfNumbers::Arithmetic(Arithmetic::Distance), false)),
        row("fcmgt",    NUMBERS3, 0x2ea0_e400, LanesThree, numbers(OfNumbers::Compare(Relation::Greater), false)),
        row("facgt",    NUMBERS3, 0x2ea0_ec00, LanesThree, numbers(OfNumbers::CompareMagnitudes(Relation::Greater), false)),
        row("fminp",    NUMBERS3, 0x2ea0_f400, LanesThree, number_pairs(Arithmetic::Min)),
        row("fmov",     BYTES, 0x0f00_f400, LanesNumber, Op::Vector(Vector::Constant { inverted: false })),
        row("fmov",     MASK, 0x6f00_f400, LanesNumber, Op::Vector(Vector::Constant { inverted: false })),
        row("scvtf",    LANES_SHIFT, 0x0f00_e400, LanesShift, number(OfNumber::FromInteger { signed: true })),
        row("fcvtzs",   LANES_SHIFT, 0x0f00_fc00, LanesShift, number(OfNumber::ToInteger { rounding: TowardZero, signed: true })),
        row("ucvtf",    LANES_SHIFT, 0x2f00_e400, LanesShift, number(OfNumber::FromInteger { signed: false })),
        row("fcvtzu",   LANES_SHIFT, 0x2f00_fc00, LanesShift, number(OfNumber::ToInteger { rounding: TowardZero, signed: false })),
        row("fmla",     NUMBERS_ELEMENT, 0x0f80_1000, LanesElement, multiply_add_numbers(false, true)),
        row("fmls",     NUMBERS_ELEMENT, 0x0f80_5000, LanesElement, multiply_add_numbers(true, true)),
        row("fmul",     NUMBERS_ELEMENT, 0x0f80_9000, LanesElement, numbers(OfNumbers::Arithmetic(Arithmetic::Mul), true)),
        row("fmulx",    NUMBERS_ELEMENT, 0x2f80_9000, LanesElement, numbers(OfNumbers::Arithmetic(Arithmetic::MulExtended), true)),
    ]
};

/// `value[high:low]`
const fn field(value: u32, high: u32, low: u32) -> u32 {
    value >> low & u32::MAX >> (31 - (high - low))
}

/// The same as a number with sign, in 64 bits.
const fn signed_field(value: u32, high: u32, low: u32) -> u64 {
    ((value << (31 - high)) as i32 >> (31 - high + low)) as u64
}

/// The immediate of logical instructions, which the Arm manual computes in
/// `DecodeBitMasks`: a rotated run of ones in an element of 2 to 64 bits, which
/// fills 64 bits by repetition. `None` where no element has this encoding.
fn bitmask(n: u32, immr: u32, imms: u32) -> Option<u64> {
    // The highest bit of N:NOT(imms) tells the size.
    let size = 1 << (n << 6 | !imms & 0x3f).checked_ilog2()?;
    let ones = (imms & (size - 1)) + 1;
    // Only ones is reserved, and an element of 1 bit has nothing else.
    if ones == size {
        return None;
    }
    let run = u64::MAX >> (64 - ones);
    let all = (0..64 / size).fold(0u64, |all, i| all | run << (i * size));
    // The elements are equal, so that rotating all of them rotates each.
    Some(all.rotate_right(immr))
}

/// The bits of a number for floating point that `FMOV` has as 8 bits, which the Arm manual
/// computes in `VFPExpandImm`: a sign, an exponent from -3 to 4, and four bits behind the
/// binary point.
fn small_number(format: float::Format, imm: u32) -> u64 {
    let (sign, small, low) = (imm >> 7, imm >> 6 & 1 == 1, imm & 0x3f);
    // Bits behind the binary point, and bits of the exponent.
    let (digits, exponent) = match format {
        float::Format::Half => (10, 5),
        float::Format::Single => (23, 8),
        float::Format::Double => (52, 11),
    };
    // The low two bits of the exponent come from the immediate. Above them is one less
    // than the half of what fits there, or this half.
    let half = 1 << (exponent - 3);
    let upper: u64 = if small { half - 1 } else { half };
    u64::from(sign) << (digits + exponent) | upper << (digits + 2) | u64::from(low) << (digits - 4)
}

/// What `MOVI` and its kin put into each half of a register, before they invert it, and how
/// many bytes the number was shifted by. The Arm manual computes it in `AdvSIMDExpandImm`.
/// `cmode` tells the lane and the shift, and `op` is bit 29.
fn lanes_immediate(op: u32, cmode: u32, imm: u32) -> (u64, u8) {
    let imm = u64::from(imm);
    let (of_words, of_halves) = (0x1_0000_0001, 0x1_0001_0001_0001);
    let of_bytes = u64::MAX / 0xff;
    match cmode {
        0..=7 => {
            let bytes = cmode as u8 >> 1;
            (of_words * (imm << (8 * bytes)), bytes)
        }
        8..=11 => {
            let bytes = cmode as u8 >> 1 & 1;
            (of_halves * (imm << (8 * bytes)), bytes)
        }
        12 | 13 => {
            let bytes = cmode as u8 - 11;
            (of_words * ((imm + 1) << (8 * bytes)) - of_words, bytes)
        }
        _ if op == 0 => (of_bytes * imm, 0),
        // Each bit stands for a byte.
        _ => {
            let bytes = (0..8).map(|i| (imm >> i & 1) * (0xff << (8 * i)));
            (bytes.sum(), 0)
        }
    }
}

/// The size of a lane that `imm5` of an instruction tells, as a binary logarithm of bytes,
/// and the number of the lane. The lowest 1 is the size, and what is above it the number.
fn lane_of(imm5: u32) -> Option<(u8, u8)> {
    let size = imm5.trailing_zeros() as u8;
    (size < 4).then(|| (size, (imm5 >> (size + 1)) as u8))
}

/// The low half of an immediate that belongs to registers of 32 bits.
const fn of_width(imm: u64, width: Width) -> u64 {
    match width {
        Width::W => imm & 0xffff_ffff,
        Width::X => imm,
    }
}

/// Rows by the top 11 bits, so that decoding looks at a few of them only.
fn candidates(raw: u32) -> &'static [u16] {
    const SHIFT: u32 = 21;
    static INDEX: OnceLock<Vec<Vec<u16>>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let fits = |top: u32, row: &Encoding| (top ^ row.bits >> SHIFT) & (row.mask >> SHIFT) == 0;
        let rows = |top| (0..TABLE.len()).filter(move |&row| fits(top, &TABLE[row]));
        (0..1 << (32 - SHIFT))
            .map(|top| rows(top).map(|row| row as u16).collect())
            .collect()
    });
    &index[(raw >> SHIFT) as usize]
}

impl Inst {
    /// Decodes the instruction `raw`. `None` if the architecture leaves the
    /// word unallocated or its fields make it UNDEFINED, in a machine whose
    /// optional features are FEAT_CRC32 and FEAT_LSE.
    ///
    /// The optional instructions of floating point and of Advanced SIMD count as unallocated.
    ///
    /// Words whose behaviour is CONSTRAINED UNPREDICTABLE do decode, such as a
    /// load of the same register twice, and so do system registers, operations
    /// and parts of PSTATE that do not exist. Bits that "should be" 0 or 1 may
    /// be anything. A range prefetch, `RPRFM` of FEAT_RPRFM, decodes as the
    /// prefetch whose encoding it shares: without the feature it does nothing.
    pub fn decode(raw: u32) -> Option<Self> {
        let mut rows = candidates(raw).iter();
        let row = *rows.find(|&&row| TABLE[row as usize].matches(raw))?;
        let encoding = &TABLE[row as usize];
        let op = encoding.op;
        let register = |low| field(raw, low + 4, low) as u8;
        let (rd, rn, rm, ra) = (register(0), register(5), register(16), register(10));
        let cond = field(raw, 15, 12) as u8;
        let shift = [Shift::Lsl, Shift::Lsr, Shift::Asr, Shift::Ror][field(raw, 23, 22) as usize];
        let option = field(raw, 15, 13);
        let extend = Modifier::Extend {
            size: 1 << (option & 3),
            signed: option & 4 != 0,
        };
        let none = Self {
            op,
            rd: 0,
            rn: 0,
            rm: 0,
            ra: 0,
            imm: 0,
            amount: 0,
            cond: 0,
            modifier: Modifier::Shift(Shift::Lsl),
            row,
        };
        Some(match encoding.format {
            Format::PcRelative => {
                let imm = signed_field(raw, 23, 5) << 2 | u64::from(field(raw, 30, 29));
                let page = matches!(op, Op::Adr { page: true });
                Self {
                    rd,
                    imm: if page { imm << 12 } else { imm },
                    ..none
                }
            }
            Format::AddImmediate => {
                let amount = field(raw, 22, 22) as u8 * 12;
                Self {
                    rd,
                    rn,
                    imm: u64::from(field(raw, 21, 10)) << amount,
                    amount,
                    ..none
                }
            }
            Format::Bitmask => {
                let imm = bitmask(field(raw, 22, 22), field(raw, 21, 16), field(raw, 15, 10))?;
                Self {
                    rd,
                    rn,
                    imm: of_width(imm, op.width()),
                    ..none
                }
            }
            Format::MoveWide | Format::MoveInverted => {
                let amount = field(raw, 22, 21) as u8 * 16;
                let imm = u64::from(field(raw, 20, 5)) << amount;
                Self {
                    rd,
                    imm: match encoding.format {
                        Format::MoveInverted => of_width(!imm, op.width()),
                        _ => imm,
                    },
                    amount,
                    ..none
                }
            }
            Format::Bitfield => {
                let (immr, imms) = (field(raw, 21, 16) as u8, field(raw, 15, 10) as u8);
                let bits = op.width().bits();
                if immr >= bits || imms >= bits {
                    return None;
                }
                Self {
                    rd,
                    rn,
                    imm: immr.into(),
                    amount: imms,
                    ..none
                }
            }
            Format::Extract => Self {
                rd,
                rn,
                rm,
                amount: field(raw, 15, 10) as u8,
                ..none
            },
            Format::Shifted => {
                let amount = field(raw, 15, 10) as u8;
                let adds = matches!(
                    op,
                    Op::Alu {
                        f: Alu::Add | Alu::Sub,
                        ..
                    }
                );
                if amount >= op.width().bits() || adds && shift == Shift::Ror {
                    return None;
                }
                Self {
                    rd,
                    rn,
                    rm,
                    amount,
                    modifier: Modifier::Shift(shift),
                    ..none
                }
            }
            Format::Extended => {
                let amount = field(raw, 12, 10) as u8;
                if amount > 4 {
                    return None;
                }
                Self {
                    rd,
                    rn,
                    rm,
                    amount,
                    modifier: extend,
                    ..none
                }
            }
            Format::Two | Format::Base => Self { rd, rn, ..none },
            Format::Three | Format::Status => Self { rd, rn, rm, ..none },
            Format::Four | Format::StatusPair => Self {
                rd,
                rn,
                rm,
                ra,
                ..none
            },
            Format::CompareRegister => Self {
                rn,
                rm,
                amount: field(raw, 3, 0) as u8,
                cond,
                ..none
            },
            Format::CompareImmediate => Self {
                rn,
                imm: field(raw, 20, 16).into(),
                amount: field(raw, 3, 0) as u8,
                cond,
                ..none
            },
            Format::Select => Self {
                rd,
                rn,
                rm,
                cond,
                ..none
            },
            Format::Branch => Self {
                imm: signed_field(raw, 25, 0) << 2,
                ..none
            },
            Format::BranchIf => Self {
                imm: signed_field(raw, 23, 5) << 2,
                cond: field(raw, 3, 0) as u8,
                ..none
            },
            Format::BranchOnZero | Format::LoadLiteral => Self {
                rd,
                imm: signed_field(raw, 23, 5) << 2,
                ..none
            },
            Format::BranchOnBit => Self {
                rd,
                imm: signed_field(raw, 18, 5) << 2,
                amount: (field(raw, 31, 31) << 5 | field(raw, 23, 19)) as u8,
                ..none
            },
            Format::BranchRegister => Self { rn, ..none },
            Format::Number => Self {
                imm: field(raw, 20, 5).into(),
                ..none
            },
            Format::Hint => Self {
                imm: field(raw, 11, 5).into(),
                ..none
            },
            Format::Domain | Format::Optional => Self {
                imm: field(raw, 11, 8).into(),
                ..none
            },
            Format::State => {
                let amount = (field(raw, 18, 16) << 3 | field(raw, 7, 5)) as u8;
                // CFINV, XAFLAG and AXFLAG, of other features.
                if amount <= 2 {
                    return None;
                }
                Self {
                    imm: field(raw, 11, 8).into(),
                    amount,
                    ..none
                }
            }
            Format::System | Format::SystemResult | Format::ReadControl | Format::WriteControl => {
                Self {
                    rd,
                    imm: field(raw, 20, 5).into(),
                    ..none
                }
            }
            Format::None => none,
            Format::Scaled => Self {
                rd,
                rn,
                imm: u64::from(field(raw, 21, 10)) * u64::from(op.size()),
                ..none
            },
            Format::Unscaled => Self {
                rd,
                rn,
                imm: signed_field(raw, 20, 12),
                ..none
            },
            Format::RegisterOffset => {
                if option & 2 == 0 {
                    return None;
                }
                let scaled = field(raw, 12, 12);
                Self {
                    rd,
                    rn,
                    rm,
                    imm: scaled.into(),
                    amount: scaled as u8 * op.size().trailing_zeros() as u8,
                    modifier: match option {
                        3 => Modifier::Shift(Shift::Lsl),
                        _ => extend,
                    },
                    ..none
                }
            }
            Format::Pair => Self {
                rd,
                rn,
                ra,
                imm: signed_field(raw, 21, 15).wrapping_mul(op.size().into()),
                ..none
            },
            Format::BasePair => Self { rd, rn, ra, ..none },
            Format::SwapPair => {
                if rd % 2 == 1 || rm % 2 == 1 {
                    return None;
                }
                Self { rd, rn, rm, ..none }
            }
            Format::Structure => {
                let Structure {
                    registers,
                    lanes,
                    moves_base,
                } = op.structure().expect("the row has this format");
                let (is_whole, size) = (field(raw, 30, 30) as u8, field(raw, 11, 10) as u8);
                let size = match lanes {
                    Lanes::One { size } => size.trailing_zeros() as u8,
                    // A register of one lane has none that could take turns.
                    Lanes::InTurns if size == 3 && is_whole == 0 => return None,
                    _ => size,
                };
                let lane = match lanes {
                    // Q, S and size are the place of its first byte, as far as the lane
                    // has no bits of its own there.
                    Lanes::One { .. } => (is_whole << 3 | field(raw, 12, 10) as u8) >> size,
                    _ => 0,
                };
                let bytes = match lanes {
                    Lanes::InOrder | Lanes::InTurns => 8 << is_whole,
                    Lanes::One { .. } | Lanes::Every => 1 << size,
                };
                Self {
                    rd,
                    rn,
                    rm: if moves_base { rm } else { 0 },
                    imm: u64::from(registers * bytes),
                    amount: is_whole << 6 | size << 4 | lane,
                    ..none
                }
            }
            Format::Compare => Self { rn, rm, ..none },
            // The bits of `rm` should be 0.
            Format::CompareZero => Self { rn, ..none },
            Format::FloatImmediate => {
                let Op::Float(Float::Constant(format)) = op else {
                    unreachable!("the row has this format");
                };
                Self {
                    rd,
                    imm: small_number(format, field(raw, 20, 13)),
                    ..none
                }
            }
            Format::FixedPoint => {
                let amount = 64 - field(raw, 15, 10) as u8;
                // The point is in the integer, or at one of its ends.
                if amount > op.width().bits() {
                    return None;
                }
                Self {
                    rd,
                    rn,
                    amount,
                    ..none
                }
            }
            Format::FromUpper | Format::ToUpper => Self { rd, rn, ..none },
            Format::LanesTwo
            | Format::LanesThree
            | Format::LanesElement
            | Format::LanesShift
            | Format::LanesZero
            | Format::LanesSize
            | Format::BytesTwo
            | Format::BytesThree
            | Format::BytesExtract
            | Format::Table
            | Format::FromLane
            | Format::ToLanes
            | Format::ToLane
            | Format::LaneToLane
            | Format::LanesImmediate
            | Format::LanesNumber => {
                let Op::Vector(vector) = op else {
                    unreachable!("the row has such a format");
                };
                let is_whole = field(raw, 30, 30) as u8;
                let mut rm = match encoding.format {
                    Format::LanesThree
                    | Format::LanesElement
                    | Format::BytesThree
                    | Format::BytesExtract
                    | Format::Table => rm,
                    _ => 0,
                };
                let mut imm = 0;
                let (least, largest) = vector.lane_sizes();
                let (size, lane) = match encoding.format {
                    Format::FromLane | Format::ToLanes | Format::ToLane | Format::LaneToLane => {
                        let (size, lane) = lane_of(field(raw, 20, 16))?;
                        // The low bits have no meaning for a lane of more than a byte.
                        if encoding.format == Format::LaneToLane {
                            imm = u64::from(field(raw, 14, 11) >> size);
                        }
                        // The number means nothing if a register goes to all lanes.
                        let is_used = encoding.format != Format::ToLanes;
                        (size, if is_used { lane } else { 0 })
                    }
                    Format::LanesImmediate => {
                        let (op, cmode) = (field(raw, 29, 29), field(raw, 15, 12));
                        let bits = field(raw, 18, 16) << 5 | field(raw, 9, 5);
                        let (value, bytes) = lanes_immediate(op, cmode, bits);
                        imm = value;
                        let size = match cmode {
                            0..=7 | 12 | 13 => 2,
                            8..=11 => 1,
                            _ if op == 1 => 3,
                            _ => 0,
                        };
                        (size, bytes)
                    }
                    Format::LanesNumber => {
                        let bits = field(raw, 18, 16) << 5 | field(raw, 9, 5);
                        let size = 2 + field(raw, 29, 29) as u8;
                        let number = small_number(lanes::format_of(1 << size), bits);
                        imm = lanes::repeat(1 << size, number);
                        (size, 0)
                    }
                    Format::LanesElement => {
                        let size = field(raw, 23, 22) as u8;
                        // H, L and M. The last one is a part of the register for lanes of 32
                        // bits and more.
                        let mut lane = (field(raw, 11, 11) << 1 | field(raw, 21, 21)) as u8;
                        match size {
                            1 => {
                                lane = lane << 1 | rm >> 4;
                                rm &= 15;
                            }
                            // Only H, and L has to be 0.
                            3 if lane & 1 == 1 => return None,
                            3 => lane >>= 1,
                            _ => {}
                        }
                        (size, lane)
                    }
                    Format::LanesShift => {
                        // The size has the highest 1. Distances to the left count up from
                        // there, and those to the right down from twice as much.
                        let size = (raw & SIZE_OF_SHIFT).ilog2() - 19;
                        let (bits, distance) = (8 << size, field(raw, 22, 16));
                        imm = match vector {
                            Vector::ShiftLeft { .. }
                            | Vector::ShiftInsert { right: false, .. }
                            | Vector::Widen { .. } => distance - bits,
                            _ => 2 * bits - distance,
                        }
                        .into();
                        (size as u8, 0)
                    }
                    Format::LanesSize => {
                        let size = field(raw, 23, 22) as u8;
                        imm = 8 << size;
                        (size, 0)
                    }
                    Format::BytesExtract => (0, field(raw, 14, 11) as u8),
                    Format::BytesTwo | Format::BytesThree | Format::Table => (0, 0),
                    // `sz`: single or double for the larger one of two formats.
                    _ if vector.has_numbers() => (least + field(raw, 22, 22) as u8, 0),
                    _ => (field(raw, 23, 22) as u8, 0),
                };
                let is_reserved = match vector {
                    Vector::Constant { .. } | Vector::BitwiseConstant(_) => false,
                    // A lane of 64 bits in a general register needs no other one beside it.
                    Vector::ToGeneral { .. } => !(least..=largest).contains(&size),
                    // The position is in the bytes that are used.
                    Vector::Extract => lane >> 3 > is_whole,
                    // There would be only two lanes.
                    Vector::Reduce { .. } if size == 2 && is_whole == 0 => true,
                    _ => {
                        let is_alone = size == 3 && is_whole == 0;
                        is_alone && !vector.is_scalar() || !(least..=largest).contains(&size)
                    }
                };
                if is_reserved {
                    return None;
                }
                // In these bit 30 is a part of the name.
                let is_whole = match vector {
                    Vector::ReduceNumbers { is_pair: true, .. } => u8::from(size == 3),
                    _ if vector.is_scalar() => 0,
                    _ => is_whole,
                };
                Self {
                    rd,
                    rn: match encoding.format {
                        Format::LanesImmediate | Format::LanesNumber => 0,
                        _ => rn,
                    },
                    rm,
                    imm,
                    amount: is_whole << 6 | size << 4 | lane,
                    ..none
                }
            }
        })
    }

    /// The vector registers of the structure that it loads or stores, in their order.
    /// None if it is another instruction.
    pub fn structure_registers(&self) -> impl Iterator<Item = u8> + use<> {
        let (first, structure) = (self.rd, self.op.structure());
        let count = structure.map_or(0, |structure| structure.registers);
        (0..count).map(move |i| (first + i) % 32)
    }

    /// The size of a structure in memory, in bytes, or 0 without one.
    pub fn structure_size(&self) -> u8 {
        self.op.structure().map_or(0, |_| self.imm as u8)
    }

    /// The size of one element of a structure, in bytes, or 0 without one. Each element
    /// is an access of its own.
    pub fn element_size(&self) -> u8 {
        let structure = self.op.structure();
        structure.map_or(0, |_| 1 << (self.amount >> 4 & 3))
    }

    /// The size of a lane that an [`Op::Vector`] takes from vector registers or puts into
    /// them, in bytes, or 0 for another instruction. Where its registers have lanes of two
    /// sizes, it is the smaller one.
    pub fn lane_size(&self) -> u8 {
        match self.op {
            Op::Vector(_) => 1 << (self.amount >> 4 & 3),
            _ => 0,
        }
    }

    /// The number of the lane that a structure of [`Lanes::One`] or an [`Op::Vector`] is
    /// about.
    pub(super) fn lane(&self) -> u8 {
        self.amount & 15
    }

    /// The bytes of each register that a structure of other lanes or an [`Op::Vector`] uses:
    /// 8 or 16.
    pub(super) fn register_size(&self) -> u8 {
        8 << (self.amount >> 6)
    }

    /// The vector registers that it writes. One that keeps a part of its value is also one
    /// that it reads.
    pub fn vectors_written(&self) -> impl Iterator<Item = u8> + use<> {
        let (rd, ra) = (Some(self.rd), Some(self.ra));
        let some = match self.op {
            Op::LoadVector { .. } => [rd, None],
            Op::LoadVectorPair { .. } => [rd, ra],
            Op::Float(float) => [rd.filter(|_| float.numbers()[0].is_some()), None],
            Op::Vector(Vector::ToGeneral { .. }) => [None; 2],
            Op::Vector(_) => [rd, None],
            _ => [None; 2],
        };
        let loads = matches!(self.op, Op::LoadStructure(_));
        let structure = self.structure_registers().filter(move |_| loads);
        some.into_iter().flatten().chain(structure)
    }

    /// The vector registers that it reads, with one that it names twice there twice: up to
    /// six, for a table of four registers.
    pub fn vectors_read(&self) -> impl Iterator<Item = u8> + use<> {
        let Self { rd, rn, rm, ra, .. } = *self;
        let named = |reads: [bool; 4]| {
            let registers = [rd, rn, rm, ra].into_iter().zip(reads);
            registers.filter(|(_, reads)| *reads).map(|(i, _)| i)
        };
        let (table, reads) = match self.op {
            Op::StoreVector { .. } => (0, [true, false, false, false]),
            Op::StoreVectorPair { .. } => (0, [true, false, false, true]),
            Op::Float(float) => {
                let mut reads = float.numbers().map(|number| number.is_some());
                reads[0] = matches!(float, Float::FromGeneral(Part::High));
                (0, reads)
            }
            Op::Vector(vector) => match vector {
                Vector::Table { registers, keeps } => (registers, [keeps, false, true, false]),
                Vector::One { .. }
                | Vector::Reduce { .. }
                | Vector::AddHalves
                | Vector::Widen { .. }
                | Vector::ShiftLeft { .. }
                | Vector::Duplicate { .. }
                | Vector::ToGeneral { .. }
                | Vector::OneNumber { .. }
                | Vector::ReduceNumbers { .. }
                | Vector::WidenNumbers => (0, [false, true, false, false]),
                Vector::PairSums { accumulates, .. } | Vector::ShiftRight { accumulates, .. } => {
                    (0, [accumulates, true, false, false])
                }
                // The low half stays.
                Vector::Narrow { .. } | Vector::NarrowNumbers { .. } => {
                    let keeps = self.register_size() == 16;
                    (0, [keeps, true, false, false])
                }
                Vector::HighHalf { .. } => {
                    let keeps = self.register_size() == 16;
                    (0, [keeps, true, true, false])
                }
                Vector::Long { accumulation, .. } | Vector::ByElement { accumulation, .. } => {
                    let changes = accumulation != Accumulation::None;
                    (0, [changes, true, true, false])
                }
                Vector::AddOther { .. } | Vector::ShiftInsert { .. } | Vector::Insert => {
                    (0, [true, true, false, false])
                }
                Vector::Two { .. }
                | Vector::Pairs { .. }
                | Vector::Wide { .. }
                | Vector::Bitwise(_)
                | Vector::Permute { .. }
                | Vector::Extract
                | Vector::TwoNumbers { .. }
                | Vector::NumberPairs(_) => (0, [false, true, true, false]),
                Vector::Accumulate { .. }
                | Vector::Choose(_)
                | Vector::MultiplyAddNumbers { .. } => (0, [true, true, true, false]),
                Vector::InsertGeneral | Vector::BitwiseConstant(_) => {
                    (0, [true, false, false, false])
                }
                Vector::DuplicateGeneral | Vector::Constant { .. } => (0, [false; 4]),
            },
            _ => (0, [false; 4]),
        };
        let table = (0..table).map(move |i| (rn + i) % 32);
        let stores = match self.op {
            Op::StoreStructure(_) => true,
            Op::LoadStructure(structure) => matches!(structure.lanes, Lanes::One { .. }),
            _ => false,
        };
        let structure = self.structure_registers().filter(move |_| stores);
        named(reads).chain(table).chain(structure)
    }

    /// The row of the [`TABLE`] that it was decoded from.
    pub fn encoding(&self) -> &'static Encoding {
        &TABLE[self.row as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_word_matches_two_rows() {
        for (i, a) in TABLE.iter().enumerate() {
            assert_eq!(a.bits & !a.mask, 0, "{} has bits outside its mask", a.name);
            for b in &TABLE[i + 1..] {
                // Words of both, of which a shift does not have those without a size.
                let (mask, bits) = (a.mask | b.mask, a.bits | b.bits);
                let has_shift = [a, b].iter().any(|row| row.format == Format::LanesShift);
                let is_without_size =
                    mask & SIZE_OF_SHIFT == SIZE_OF_SHIFT && bits & SIZE_OF_SHIFT == 0;
                let common = a.mask & b.mask;
                assert!(
                    a.bits & common != b.bits & common || has_shift && is_without_size,
                    "{} {:#010x} and {} {:#010x}",
                    a.name,
                    a.bits,
                    b.name,
                    b.bits
                );
            }
        }
    }

    #[test]
    fn immediates() {
        let imm = |raw| Inst::decode(raw).unwrap().imm;
        assert_eq!(imm(0x9140_0421), 0x1000); // add x1, x1, #0x1, lsl #12
        assert_eq!(imm(0x1280_0000), 0xffff_ffff); // mov w0, #0xffffffff
        assert_eq!(imm(0x9280_0000), u64::MAX); // mov x0, #0xffffffffffffffff
        assert_eq!(imm(0xd2a0_0020), 0x1_0000); // mov x0, #0x10000
        assert_eq!(imm(0x3200_c3e0), 0x0101_0101); // mov w0, #0x1010101
        assert_eq!(imm(0xa9bf_7bfd), -16i64 as u64); // stp x29, x30, [sp, #-16]!
        assert_eq!(imm(0xf940_07e0), 8); // ldr x0, [sp, #8]
        assert_eq!(imm(0x17ff_ffff), -4i64 as u64); // b -4
        assert_eq!(imm(0xf0ff_ffe0), -0x1000i64 as u64); // adrp x0, -0x1000
        assert_eq!(imm(0x707f_ffe0), 0xf_ffff); // adr x0, +0xfffff
    }
}
