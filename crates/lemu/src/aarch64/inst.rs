//! The instruction table: what each A64 encoding is called and what it does.
//!
//! A row is the only place that knows an encoding. The decoder and the
//! disassembler work from it. Fields and registers have the names of the Arm
//! manual (DDI 0487): `Rd` or `Rt` is [`Inst::rd`], `Rm` or `Rs` is
//! [`Inst::rm`], and so on.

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
}

/// One row of the table.
#[derive(Debug)]
pub struct Encoding {
    /// What the Arm manual calls it.
    pub name: &'static str,
    /// Bits that identify the instruction.
    pub mask: u32,
    /// What these bits are.
    pub bits: u32,
    /// Where its operands are.
    pub format: Format,
    /// What it does.
    pub op: Op,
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
    pub imm: u64,
    /// A second, small number: an amount to shift by, or see [`Op`] and [`Float`]. Where
    /// these speak of bits behind the binary point, an integer has 0. Of a structure it
    /// has the number of a lane in bits 3 to 0, the binary logarithm of the size of an
    /// element in bits 5 and 4, and in bit 6 whether 16 bytes of each register are used,
    /// or 8.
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
    /// Of Advanced SIMD there are only the instructions that load and store; those that
    /// compute count as unallocated. So do the optional ones of floating point.
    ///
    /// Words whose behaviour is CONSTRAINED UNPREDICTABLE do decode, such as a
    /// load of the same register twice, and so do system registers, operations
    /// and parts of PSTATE that do not exist. Bits that "should be" 0 or 1 may
    /// be anything. A range prefetch, `RPRFM` of FEAT_RPRFM, decodes as the
    /// prefetch whose encoding it shares: without the feature it does nothing.
    pub fn decode(raw: u32) -> Option<Self> {
        let row = *candidates(raw).iter().find(|&&row| {
            let encoding = &TABLE[row as usize];
            raw & encoding.mask == encoding.bits
        })?;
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

    /// The number of the lane that a structure of [`Lanes::One`] is about.
    pub(super) fn lane(&self) -> u8 {
        self.amount & 15
    }

    /// The bytes of each register that a structure of other lanes uses: 8 or 16.
    pub(super) fn register_size(&self) -> u8 {
        8 << (self.amount >> 6)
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
                let common = a.mask & b.mask;
                assert_ne!(
                    a.bits & common,
                    b.bits & common,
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
