//! The instruction table: what each encoding is called and what it does.
//!
//! A row is the only place that knows an encoding. The decoder, the
//! disassembler and everything that acts on instructions work from it, and
//! the module `semantics` gives an [`Op`] its meaning.

use crate::float::{Format as Number, Integer};
use std::sync::OnceLock;

/// Two-operand functions on integers. Division never traps: dividing by zero
/// and signed overflow have results defined by the ISA.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alu {
    /// `a + b`, without the bits that do not fit, like all of these.
    Add,
    /// `a - b`.
    Sub,
    /// `a` shifted left. Shifts use only as many low bits of `b` as they need.
    Sll,
    /// 1 if `a < b` as signed numbers, else 0.
    Slt,
    /// 1 if `a < b` as unsigned numbers, else 0.
    Sltu,
    /// Exclusive or.
    Xor,
    /// `a` shifted right, filled with zeros.
    Srl,
    /// `a` shifted right, filled with its sign.
    Sra,
    /// Or.
    Or,
    /// And.
    And,
    /// The low half of `a * b`.
    Mul,
    /// The high half of `a * b`, both signed.
    Mulh,
    /// The high half of `a * b`, `a` signed and `b` unsigned.
    Mulhsu,
    /// The high half of `a * b`, both unsigned.
    Mulhu,
    /// `a / b`, signed and rounded toward zero; all ones if `b` is 0.
    Div,
    /// `a / b`, unsigned; all ones if `b` is 0.
    Divu,
    /// What [`Div`](Self::Div) leaves, with the sign of `a`; `a` if `b` is 0.
    Rem,
    /// What [`Divu`](Self::Divu) leaves; `a` if `b` is 0.
    Remu,
    /// The second operand.
    Second,
    /// The smaller one, signed.
    Min,
    /// The larger one, signed.
    Max,
    /// The smaller one, unsigned.
    Minu,
    /// The larger one, unsigned.
    Maxu,
}

/// Conditions of a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Test {
    /// `a == b`.
    Eq,
    /// `a != b`.
    Ne,
    /// `a < b`, signed.
    Lt,
    /// `a >= b`, signed.
    Ge,
    /// `a < b`, unsigned.
    Ltu,
    /// `a >= b`, unsigned.
    Geu,
}

/// How many bits of the operands an operation uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    /// All bits of a register.
    Full,
    /// The low 32 bits of a 64-bit register; the result is sign-extended.
    Word,
}

/// Functions that have to do with floating point numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fpu {
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// `a * b`
    Mul,
    /// `a / b`
    Div,
    /// The square root.
    Sqrt,
    /// `a * b + c`, rounded once.
    MulAdd {
        /// Whether the product counts with the other sign.
        negate_product: bool,
        /// Whether `c` counts with the other sign.
        negate_sum: bool,
    },
    /// The first operand with the sign of the second.
    Sign,
    /// With the other sign than the second has.
    SignNot,
    /// Negative if one of them is.
    SignXor,
    /// The smaller one; the other one if one is not a number.
    Min,
    /// The larger one; the other one if one is not a number.
    Max,
    /// 1 if both are equal, else 0.
    Equal,
    /// 1 if the first is smaller, else 0.
    Less,
    /// 1 if the first is smaller or both are equal, else 0.
    LessOrEqual,
    /// One bit that says what kind of number it is.
    Classify,
    /// From another format.
    Convert(Number),
    /// To the nearest integer that the rounding mode allows.
    ToInteger(Integer),
    /// From an integer register.
    FromInteger(Integer),
    /// The bits, unchanged, to an integer register.
    BitsToInteger,
    /// The bits, unchanged, from an integer register.
    BitsFromInteger,
}

/// Where the operands of an [`Fpu`] function are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sources {
    /// The integer register `rs1`.
    Integer,
    /// `rs1`
    One,
    /// `rs1` and `rs2`
    Two,
    /// `rs1`, `rs2` and `rs3`
    Three,
}

impl Fpu {
    /// Where its operands are.
    pub fn sources(self) -> Sources {
        match self {
            Self::FromInteger(_) | Self::BitsFromInteger => Sources::Integer,
            Self::Sqrt
            | Self::Classify
            | Self::Convert(_)
            | Self::ToInteger(_)
            | Self::BitsToInteger => Sources::One,
            Self::MulAdd { .. } => Sources::Three,
            _ => Sources::Two,
        }
    }

    /// Whether the result goes to an integer register.
    pub fn gives_integer(self) -> bool {
        matches!(
            self,
            Self::Equal
                | Self::Less
                | Self::LessOrEqual
                | Self::Classify
                | Self::ToInteger(_)
                | Self::BitsToInteger
        )
    }

    /// Whether the instruction names a rounding mode.
    pub fn rounds(self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Sub
                | Self::Mul
                | Self::Div
                | Self::Sqrt
                | Self::MulAdd { .. }
                | Self::Convert(_)
                | Self::ToInteger(_)
                | Self::FromInteger(_)
        )
    }
}

/// How an instruction changes a control register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CsrOp {
    /// Replaces it by the operand.
    Write,
    /// Sets the bits that the operand has.
    Set,
    /// Clears the bits that the operand has.
    Clear,
}

/// Instructions whose effect is on the hart rather than on values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum System {
    /// Orders accesses to memory, which are in order here anyway.
    Fence,
    /// Lets the hart see instructions that it has written.
    FenceI,
    /// Calls the environment: an exception.
    Ecall,
    /// A breakpoint, see [`Ebreak`](super::Ebreak).
    Ebreak,
    /// Returns from a trap to machine mode.
    Mret,
    /// Returns from a trap to supervisor mode.
    Sret,
    /// Sleeps until an interrupt is pending.
    Wfi,
    /// Lets the hart see page tables that it has written.
    SfenceVma,
}

/// What an instruction does. Sizes are in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// `rd` gets the immediate.
    Lui,
    /// `rd` gets the address of the instruction plus the immediate.
    Auipc,
    /// Jumps by the immediate; `rd` gets the address of the next instruction.
    Jal,
    /// The same to `rs1` plus the immediate, ignoring the lowest bit.
    Jalr,
    /// Jumps by the immediate if the condition holds for `rs1` and `rs2`.
    Branch(Test),
    /// `rd` gets memory at `rs1` plus the immediate.
    Load {
        /// 1, 2, 4 or 8.
        size: u8,
        /// Whether the sign fills the rest of the register, or zeros.
        signed: bool,
    },
    /// Memory at `rs1` plus the immediate gets `rs2`.
    Store {
        /// 1, 2, 4 or 8.
        size: u8,
    },
    /// Register and immediate.
    Imm(Alu, Width),
    /// Two registers.
    Reg(Alu, Width),
    /// Loads from `rs1` and reserves the place.
    LoadReserved {
        /// 1, 2, 4 or 8.
        size: u8,
    },
    /// Stores `rs2` at `rs1` if the place is still reserved. `rd` gets 0 if it
    /// did, else 1.
    StoreConditional {
        /// 1, 2, 4 or 8.
        size: u8,
    },
    /// Replaces memory by a function of it and `rs2`; `rd` gets the old value.
    Amo(Alu, u8),
    /// `rd` gets a control register, which `rs1` then changes.
    Csr(CsrOp),
    /// The operand is the number in the `rs1` field.
    CsrImm(CsrOp),
    /// Something about the hart itself.
    System(System),
    /// A floating point register from memory.
    FloatLoad(Number),
    /// A floating point register to memory.
    FloatStore(Number),
    /// The immediate is the rounding mode in three bits and `rs3` above them.
    Float(Fpu, Number),
}

/// Where the operands are, and how they are written in assembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// `rd, rs1, rs2`
    R,
    /// `rd, rs1, imm`
    I,
    /// Shift amount in place of `rs2`.
    Shift,
    /// `rd, imm(rs1)`
    Load,
    /// `rs2, imm(rs1)`
    S,
    /// `rs1, rs2, target`
    B,
    /// `rd, imm`, the immediate being the upper 20 bits of 32.
    U,
    /// `rd, target`
    J,
    /// `rd, rs2, (rs1)`
    Amo,
    /// `rd, csr, rs1`
    Csr,
    /// `rd, csr, imm`, a number from 0 to 31 in place of `rs1`.
    CsrImm,
    /// Which accesses come before and after.
    Fence,
    /// `rs1, rs2`
    Sfence,
    /// No operands.
    None,
    /// `rd, imm(rs1)`, with a floating point register.
    FloatLoad,
    /// `rs2, imm(rs1)`, with a floating point register.
    FloatStore,
    /// Operands as the function has them, and a rounding mode.
    Float,
}

/// Width of registers and addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Xlen {
    /// 32 bits. Values are kept sign-extended to 64 bits inside a machine.
    Rv32,
    /// 64 bits.
    Rv64,
}

/// One row of the table.
#[derive(Debug)]
pub struct Encoding {
    /// What assemblers call it.
    pub name: &'static str,
    /// Bits that identify the instruction.
    pub mask: u32,
    /// What these bits are.
    pub bits: u32,
    /// Where its operands are.
    pub format: Format,
    /// What it does.
    pub op: Op,
    /// `None` if both widths have it.
    pub only: Option<Xlen>,
}

/// A decoded instruction. Unused register fields are 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inst {
    /// What it does.
    pub op: Op,
    /// Number of the register that gets the result.
    pub rd: u8,
    /// Number of the first register that is read.
    pub rs1: u8,
    /// Number of the second one.
    pub rs2: u8,
    /// Length in bytes: 2 for compressed instructions.
    pub len: u8,
    /// Immediate, shift amount, CSR number, the sets of a fence, the ordering
    /// bits of an atomic, or see [`Op::Float`].
    pub imm: i32,
    /// The row of the table.
    pub(super) row: u8,
}

const fn row(name: &'static str, mask: u32, bits: u32, format: Format, op: Op) -> Encoding {
    Encoding {
        name,
        mask,
        bits,
        format,
        op,
        only: None,
    }
}

const fn float(name: &'static str, mask: u32, bits: u32, f: Fpu, format: Number) -> Encoding {
    row(name, mask, bits, Format::Float, Op::Float(f, format))
}

const fn fused(negate_product: bool, negate_sum: bool) -> Fpu {
    Fpu::MulAdd {
        negate_product,
        negate_sum,
    }
}

const fn only(xlen: Xlen, row: Encoding) -> Encoding {
    Encoding {
        only: Some(xlen),
        ..row
    }
}

const OPCODE: u32 = 0x7f;
/// Opcode and funct3.
const F3: u32 = 0x707f;
/// Opcode, funct3 and funct7.
const F7: u32 = 0xfe00_707f;
/// As `F7`, with a six-bit shift amount.
const F6: u32 = 0xfc00_707f;
/// Atomics, whatever their ordering bits.
const F5: u32 = 0xf800_707f;
/// Opcode and funct7 of floating point; the rounding mode may be any.
const FLOAT: u32 = 0xfe00_007f;
/// As `FLOAT`, with a function in the place of `rs2`.
const FLOAT1: u32 = 0xfff0_007f;
/// As `FLOAT1`, with a function in the place of the rounding mode.
const FLOAT2: u32 = 0xfff0_707f;
/// Opcode and number format, with three operands.
const FUSED: u32 = 0x0600_007f;
const ALL: u32 = u32::MAX;

/// Every instruction, in the order of the ISA manual.
pub static TABLE: &[Encoding] = ROWS;

/// The same as a constant, from which code can be made for each row.
#[rustfmt::skip]
pub(super) const ROWS: &[Encoding] = {
    use {Alu::*, Format::*, Integer::*, Number::*, Op::*, Width::*, Xlen::*};
    const MADD: Fpu = fused(false, false);
    const MSUB: Fpu = fused(false, true);
    const NMSUB: Fpu = fused(true, false);
    const NMADD: Fpu = fused(true, true);
    &[
        row("lui",       OPCODE, 0x37, U, Lui),
        row("auipc",     OPCODE, 0x17, U, Auipc),
        row("jal",       OPCODE, 0x6f, J, Jal),
        row("jalr",      F3, 0x0067, Format::Load, Jalr),
        row("beq",       F3, 0x0063, B, Branch(Test::Eq)),
        row("bne",       F3, 0x1063, B, Branch(Test::Ne)),
        row("blt",       F3, 0x4063, B, Branch(Test::Lt)),
        row("bge",       F3, 0x5063, B, Branch(Test::Ge)),
        row("bltu",      F3, 0x6063, B, Branch(Test::Ltu)),
        row("bgeu",      F3, 0x7063, B, Branch(Test::Geu)),
        row("lb",        F3, 0x0003, Format::Load, Op::Load { size: 1, signed: true }),
        row("lh",        F3, 0x1003, Format::Load, Op::Load { size: 2, signed: true }),
        row("lw",        F3, 0x2003, Format::Load, Op::Load { size: 4, signed: true }),
        row("lbu",       F3, 0x4003, Format::Load, Op::Load { size: 1, signed: false }),
        row("lhu",       F3, 0x5003, Format::Load, Op::Load { size: 2, signed: false }),
        row("sb",        F3, 0x0023, S, Store { size: 1 }),
        row("sh",        F3, 0x1023, S, Store { size: 2 }),
        row("sw",        F3, 0x2023, S, Store { size: 4 }),
        row("addi",      F3, 0x0013, I, Imm(Add, Full)),
        row("slti",      F3, 0x2013, I, Imm(Slt, Full)),
        row("sltiu",     F3, 0x3013, I, Imm(Sltu, Full)),
        row("xori",      F3, 0x4013, I, Imm(Xor, Full)),
        row("ori",       F3, 0x6013, I, Imm(Or, Full)),
        row("andi",      F3, 0x7013, I, Imm(And, Full)),
        only(Rv32, row("slli", F7, 0x0000_1013, Shift, Imm(Sll, Full))),
        only(Rv32, row("srli", F7, 0x0000_5013, Shift, Imm(Srl, Full))),
        only(Rv32, row("srai", F7, 0x4000_5013, Shift, Imm(Sra, Full))),
        row("add",       F7, 0x0000_0033, R, Reg(Add, Full)),
        row("sub",       F7, 0x4000_0033, R, Reg(Sub, Full)),
        row("sll",       F7, 0x0000_1033, R, Reg(Sll, Full)),
        row("slt",       F7, 0x0000_2033, R, Reg(Slt, Full)),
        row("sltu",      F7, 0x0000_3033, R, Reg(Sltu, Full)),
        row("xor",       F7, 0x0000_4033, R, Reg(Xor, Full)),
        row("srl",       F7, 0x0000_5033, R, Reg(Srl, Full)),
        row("sra",       F7, 0x4000_5033, R, Reg(Sra, Full)),
        row("or",        F7, 0x0000_6033, R, Reg(Or, Full)),
        row("and",       F7, 0x0000_7033, R, Reg(And, Full)),
        row("fence",     F3, 0x000f, Format::Fence, System(self::System::Fence)),
        row("ecall",     ALL, 0x0000_0073, None, System(self::System::Ecall)),
        row("ebreak",    ALL, 0x0010_0073, None, System(self::System::Ebreak)),

        only(Rv64, row("lwu",   F3, 0x6003, Format::Load, Op::Load { size: 4, signed: false })),
        only(Rv64, row("ld",    F3, 0x3003, Format::Load, Op::Load { size: 8, signed: true })),
        only(Rv64, row("sd",    F3, 0x3023, S, Store { size: 8 })),
        only(Rv64, row("slli",  F6, 0x0000_1013, Shift, Imm(Sll, Full))),
        only(Rv64, row("srli",  F6, 0x0000_5013, Shift, Imm(Srl, Full))),
        only(Rv64, row("srai",  F6, 0x4000_5013, Shift, Imm(Sra, Full))),
        only(Rv64, row("addiw", F3, 0x001b, I, Imm(Add, Word))),
        only(Rv64, row("slliw", F7, 0x0000_101b, Shift, Imm(Sll, Word))),
        only(Rv64, row("srliw", F7, 0x0000_501b, Shift, Imm(Srl, Word))),
        only(Rv64, row("sraiw", F7, 0x4000_501b, Shift, Imm(Sra, Word))),
        only(Rv64, row("addw",  F7, 0x0000_003b, R, Reg(Add, Word))),
        only(Rv64, row("subw",  F7, 0x4000_003b, R, Reg(Sub, Word))),
        only(Rv64, row("sllw",  F7, 0x0000_103b, R, Reg(Sll, Word))),
        only(Rv64, row("srlw",  F7, 0x0000_503b, R, Reg(Srl, Word))),
        only(Rv64, row("sraw",  F7, 0x4000_503b, R, Reg(Sra, Word))),

        row("fence.i",   F3, 0x100f, None, System(self::System::FenceI)),

        row("csrrw",     F3, 0x1073, Format::Csr, Op::Csr(CsrOp::Write)),
        row("csrrs",     F3, 0x2073, Format::Csr, Op::Csr(CsrOp::Set)),
        row("csrrc",     F3, 0x3073, Format::Csr, Op::Csr(CsrOp::Clear)),
        row("csrrwi",    F3, 0x5073, Format::CsrImm, Op::CsrImm(CsrOp::Write)),
        row("csrrsi",    F3, 0x6073, Format::CsrImm, Op::CsrImm(CsrOp::Set)),
        row("csrrci",    F3, 0x7073, Format::CsrImm, Op::CsrImm(CsrOp::Clear)),

        row("mul",       F7, 0x0200_0033, R, Reg(Mul, Full)),
        row("mulh",      F7, 0x0200_1033, R, Reg(Mulh, Full)),
        row("mulhsu",    F7, 0x0200_2033, R, Reg(Mulhsu, Full)),
        row("mulhu",     F7, 0x0200_3033, R, Reg(Mulhu, Full)),
        row("div",       F7, 0x0200_4033, R, Reg(Div, Full)),
        row("divu",      F7, 0x0200_5033, R, Reg(Divu, Full)),
        row("rem",       F7, 0x0200_6033, R, Reg(Rem, Full)),
        row("remu",      F7, 0x0200_7033, R, Reg(Remu, Full)),
        only(Rv64, row("mulw",  F7, 0x0200_003b, R, Reg(Mul, Word))),
        only(Rv64, row("divw",  F7, 0x0200_403b, R, Reg(Div, Word))),
        only(Rv64, row("divuw", F7, 0x0200_503b, R, Reg(Divu, Word))),
        only(Rv64, row("remw",  F7, 0x0200_603b, R, Reg(Rem, Word))),
        only(Rv64, row("remuw", F7, 0x0200_703b, R, Reg(Remu, Word))),

        row("lr.w",      0xf9f0_707f, 0x1000_202f, Format::Amo, LoadReserved { size: 4 }),
        row("sc.w",      F5, 0x1800_202f, Format::Amo, StoreConditional { size: 4 }),
        row("amoswap.w", F5, 0x0800_202f, Format::Amo, Op::Amo(Second, 4)),
        row("amoadd.w",  F5, 0x0000_202f, Format::Amo, Op::Amo(Add, 4)),
        row("amoxor.w",  F5, 0x2000_202f, Format::Amo, Op::Amo(Xor, 4)),
        row("amoand.w",  F5, 0x6000_202f, Format::Amo, Op::Amo(And, 4)),
        row("amoor.w",   F5, 0x4000_202f, Format::Amo, Op::Amo(Or, 4)),
        row("amomin.w",  F5, 0x8000_202f, Format::Amo, Op::Amo(Min, 4)),
        row("amomax.w",  F5, 0xa000_202f, Format::Amo, Op::Amo(Max, 4)),
        row("amominu.w", F5, 0xc000_202f, Format::Amo, Op::Amo(Minu, 4)),
        row("amomaxu.w", F5, 0xe000_202f, Format::Amo, Op::Amo(Maxu, 4)),
        only(Rv64, row("lr.d",      0xf9f0_707f, 0x1000_302f, Format::Amo, LoadReserved { size: 8 })),
        only(Rv64, row("sc.d",      F5, 0x1800_302f, Format::Amo, StoreConditional { size: 8 })),
        only(Rv64, row("amoswap.d", F5, 0x0800_302f, Format::Amo, Op::Amo(Second, 8))),
        only(Rv64, row("amoadd.d",  F5, 0x0000_302f, Format::Amo, Op::Amo(Add, 8))),
        only(Rv64, row("amoxor.d",  F5, 0x2000_302f, Format::Amo, Op::Amo(Xor, 8))),
        only(Rv64, row("amoand.d",  F5, 0x6000_302f, Format::Amo, Op::Amo(And, 8))),
        only(Rv64, row("amoor.d",   F5, 0x4000_302f, Format::Amo, Op::Amo(Or, 8))),
        only(Rv64, row("amomin.d",  F5, 0x8000_302f, Format::Amo, Op::Amo(Min, 8))),
        only(Rv64, row("amomax.d",  F5, 0xa000_302f, Format::Amo, Op::Amo(Max, 8))),
        only(Rv64, row("amominu.d", F5, 0xc000_302f, Format::Amo, Op::Amo(Minu, 8))),
        only(Rv64, row("amomaxu.d", F5, 0xe000_302f, Format::Amo, Op::Amo(Maxu, 8))),

        row("sret",       ALL, 0x1020_0073, None, System(self::System::Sret)),
        row("mret",       ALL, 0x3020_0073, None, System(self::System::Mret)),
        row("wfi",        ALL, 0x1050_0073, None, System(self::System::Wfi)),
        row("sfence.vma", 0xfe00_7fff, 0x1200_0073, Sfence, System(self::System::SfenceVma)),

        // F and D. A row for doubles has the lowest bit of funct7 set.
        row("flw", F3, 0x0000_2007, Format::FloatLoad, Op::FloatLoad(Single)),
        row("fsw", F3, 0x0000_2027, Format::FloatStore, Op::FloatStore(Single)),
        float("fmadd.s", FUSED, 0x0000_0043, MADD, Single),
        float("fmsub.s", FUSED, 0x0000_0047, MSUB, Single),
        float("fnmsub.s", FUSED, 0x0000_004b, NMSUB, Single),
        float("fnmadd.s", FUSED, 0x0000_004f, NMADD, Single),
        float("fadd.s", FLOAT, 0x0000_0053, Fpu::Add, Single),
        float("fsub.s", FLOAT, 0x0800_0053, Fpu::Sub, Single),
        float("fmul.s", FLOAT, 0x1000_0053, Fpu::Mul, Single),
        float("fdiv.s", FLOAT, 0x1800_0053, Fpu::Div, Single),
        float("fsqrt.s", FLOAT1, 0x5800_0053, Fpu::Sqrt, Single),
        float("fsgnj.s", F7, 0x2000_0053, Fpu::Sign, Single),
        float("fsgnjn.s", F7, 0x2000_1053, Fpu::SignNot, Single),
        float("fsgnjx.s", F7, 0x2000_2053, Fpu::SignXor, Single),
        float("fmin.s", F7, 0x2800_0053, Fpu::Min, Single),
        float("fmax.s", F7, 0x2800_1053, Fpu::Max, Single),
        float("feq.s", F7, 0xa000_2053, Fpu::Equal, Single),
        float("flt.s", F7, 0xa000_1053, Fpu::Less, Single),
        float("fle.s", F7, 0xa000_0053, Fpu::LessOrEqual, Single),
        float("fclass.s", FLOAT2, 0xe000_1053, Fpu::Classify, Single),
        float("fcvt.s.d", FLOAT1, 0x4010_0053, Fpu::Convert(Double), Single),
        float("fcvt.w.s", FLOAT1, 0xc000_0053, Fpu::ToInteger(I32), Single),
        float("fcvt.s.w", FLOAT1, 0xd000_0053, Fpu::FromInteger(I32), Single),
        float("fcvt.wu.s", FLOAT1, 0xc010_0053, Fpu::ToInteger(U32), Single),
        float("fcvt.s.wu", FLOAT1, 0xd010_0053, Fpu::FromInteger(U32), Single),
        only(Rv64, float("fcvt.l.s", FLOAT1, 0xc020_0053, Fpu::ToInteger(I64), Single)),
        only(Rv64, float("fcvt.s.l", FLOAT1, 0xd020_0053, Fpu::FromInteger(I64), Single)),
        only(Rv64, float("fcvt.lu.s", FLOAT1, 0xc030_0053, Fpu::ToInteger(U64), Single)),
        only(Rv64, float("fcvt.s.lu", FLOAT1, 0xd030_0053, Fpu::FromInteger(U64), Single)),
        float("fmv.x.w", FLOAT2, 0xe000_0053, Fpu::BitsToInteger, Single),
        float("fmv.w.x", FLOAT2, 0xf000_0053, Fpu::BitsFromInteger, Single),

        row("fld", F3, 0x0000_3007, Format::FloatLoad, Op::FloatLoad(Double)),
        row("fsd", F3, 0x0000_3027, Format::FloatStore, Op::FloatStore(Double)),
        float("fmadd.d", FUSED, 0x0200_0043, MADD, Double),
        float("fmsub.d", FUSED, 0x0200_0047, MSUB, Double),
        float("fnmsub.d", FUSED, 0x0200_004b, NMSUB, Double),
        float("fnmadd.d", FUSED, 0x0200_004f, NMADD, Double),
        float("fadd.d", FLOAT, 0x0200_0053, Fpu::Add, Double),
        float("fsub.d", FLOAT, 0x0a00_0053, Fpu::Sub, Double),
        float("fmul.d", FLOAT, 0x1200_0053, Fpu::Mul, Double),
        float("fdiv.d", FLOAT, 0x1a00_0053, Fpu::Div, Double),
        float("fsqrt.d", FLOAT1, 0x5a00_0053, Fpu::Sqrt, Double),
        float("fsgnj.d", F7, 0x2200_0053, Fpu::Sign, Double),
        float("fsgnjn.d", F7, 0x2200_1053, Fpu::SignNot, Double),
        float("fsgnjx.d", F7, 0x2200_2053, Fpu::SignXor, Double),
        float("fmin.d", F7, 0x2a00_0053, Fpu::Min, Double),
        float("fmax.d", F7, 0x2a00_1053, Fpu::Max, Double),
        float("feq.d", F7, 0xa200_2053, Fpu::Equal, Double),
        float("flt.d", F7, 0xa200_1053, Fpu::Less, Double),
        float("fle.d", F7, 0xa200_0053, Fpu::LessOrEqual, Double),
        float("fclass.d", FLOAT2, 0xe200_1053, Fpu::Classify, Double),
        float("fcvt.d.s", FLOAT1, 0x4200_0053, Fpu::Convert(Single), Double),
        float("fcvt.w.d", FLOAT1, 0xc200_0053, Fpu::ToInteger(I32), Double),
        float("fcvt.d.w", FLOAT1, 0xd200_0053, Fpu::FromInteger(I32), Double),
        float("fcvt.wu.d", FLOAT1, 0xc210_0053, Fpu::ToInteger(U32), Double),
        float("fcvt.d.wu", FLOAT1, 0xd210_0053, Fpu::FromInteger(U32), Double),
        only(Rv64, float("fcvt.l.d", FLOAT1, 0xc220_0053, Fpu::ToInteger(I64), Double)),
        only(Rv64, float("fcvt.d.l", FLOAT1, 0xd220_0053, Fpu::FromInteger(I64), Double)),
        only(Rv64, float("fcvt.lu.d", FLOAT1, 0xc230_0053, Fpu::ToInteger(U64), Double)),
        only(Rv64, float("fcvt.d.lu", FLOAT1, 0xd230_0053, Fpu::FromInteger(U64), Double)),
        only(Rv64, float("fmv.x.d", FLOAT2, 0xe200_0053, Fpu::BitsToInteger, Double)),
        only(Rv64, float("fmv.d.x", FLOAT2, 0xf200_0053, Fpu::BitsFromInteger, Double)),
    ]
};

/// Joins fields to one number, the highest first, as `{...}` does in Verilog:
///
/// ```text
/// join!(inst[31:25], inst[11:7])     a field is value[high:low]
/// join!(inst[31], inst[30:21], 0)    or value[bit]; a 0 alone is one zero bit
/// join!(inst[31:12], 0[11:0])        a number can be the value: twelve zeros
/// ```
///
/// The value is a `u32`: a name, a number or anything in parentheses.
macro_rules! join {
    // One field, as its bits and their number.
    (@ 0) => { (0, 1) };
    (@ $value:tt[$at:literal]) => { join!(@ $value[$at:$at]) };
    (@ $value:tt[$high:literal:$low:literal]) => {{
        const {
            assert!(
                $low <= $high && $high < 32,
                concat!(
                    "`", stringify!($value[$high:$low]), "` is not a field: ",
                    "write [high:low], with bits from 31 to 0"
                )
            )
        };
        ($crate::riscv::inst::bits($value, $high, $low), $high - $low + 1)
    }};
    (@ $($field:tt)*) => {
        compile_error!(concat!(
            "`", stringify!($($field)*), "` is not a field: ",
            "write value[high:low], value[bit] or 0"
        ))
    };
    ($($value:tt $([$($at:tt)*])?),+ $(,)?) => {
        $crate::riscv::inst::concatenate([$(join!(@ $value $([$($at)*])?)),+])
    };
}
pub(super) use join;

/// `value[high:low]`, for [`join!`].
pub(super) const fn bits(value: u32, high: u32, low: u32) -> u32 {
    value >> low & u32::MAX >> (31 - (high - low))
}

/// Puts fields next to each other, for [`join!`]. Each is a value and its
/// width; together they have at most 32 bits.
pub(super) const fn concatenate<const N: usize>(fields: [(u32, u32); N]) -> u32 {
    // A field of 32 bits shifts by as many, which a `u32` does not allow.
    let mut all = 0u64;
    let mut total = 0;
    let mut i = 0;
    while i < N {
        let (value, width) = fields[i];
        all = all << width | value as u64;
        total += width;
        i += 1;
    }
    debug_assert!(total <= 32, "join! has more than 32 bits");
    all as u32
}

/// Copies bit `sign`, the highest one that `value` has, to all bits above it.
pub(super) const fn sign_extend(value: u32, sign: u32) -> u32 {
    let above = 31 - sign;
    ((value << above) as i32 >> above) as u32
}

const fn imm_i(inst: u32) -> u32 {
    sign_extend(join!(inst[31:20]), 11)
}

const fn imm_s(inst: u32) -> u32 {
    sign_extend(join!(inst[31:25], inst[11:7]), 11)
}

const fn imm_b(inst: u32) -> u32 {
    sign_extend(join!(inst[31], inst[7], inst[30:25], inst[11:8], 0), 12)
}

const fn imm_u(inst: u32) -> u32 {
    join!(inst[31:12], 0[11:0])
}

const fn imm_j(inst: u32) -> u32 {
    sign_extend(join!(inst[31], inst[19:12], inst[20], inst[30:21], 0), 20)
}

/// Rows by opcode, so that decoding looks at a few of them only.
fn candidates(opcode: u32) -> &'static [u8] {
    static INDEX: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let mut index = vec![vec![]; 128];
        for (row, encoding) in TABLE.iter().enumerate() {
            index[(encoding.bits & OPCODE) as usize].push(row as u8);
        }
        index
    });
    &index[(opcode & OPCODE) as usize]
}

/// Bytes that an instruction takes, from its first two. This is known also where
/// there is no such instruction.
pub const fn instruction_len(low: u16) -> u8 {
    if low & 3 == 3 { 4 } else { 2 }
}

impl Inst {
    /// Takes the place of an instruction where there is none.
    pub(super) const NONE: Self = Self {
        op: Op::Lui,
        rd: 0,
        rs1: 0,
        rs2: 0,
        len: 0,
        imm: 0,
        row: 0,
    };

    /// Decodes the instruction in the low bits of `inst`. `None` if there is no
    /// such instruction, which executes as an illegal one.
    pub fn decode(inst: u32, xlen: Xlen) -> Option<Self> {
        if instruction_len(inst as u16) == 2 {
            let full = super::compressed::expand(inst as u16, xlen)?;
            return Some(Self {
                len: 2,
                ..Self::decode(full, xlen)?
            });
        }
        let row = *candidates(inst).iter().find(|&&row| {
            let encoding = &TABLE[row as usize];
            inst & encoding.mask == encoding.bits && encoding.only.is_none_or(|only| only == xlen)
        })?;
        let encoding = &TABLE[row as usize];
        // Rounding modes 5 and 6 do not exist.
        if let Op::Float(f, _) = encoding.op
            && f.rounds()
            && matches!(join!(inst[14:12]), 5 | 6)
        {
            return None;
        }
        let rd = join!(inst[11:7]) as u8;
        let rs1 = join!(inst[19:15]) as u8;
        let rs2 = join!(inst[24:20]) as u8;
        let (rd, rs1, rs2, imm) = match encoding.format {
            Format::R => (rd, rs1, rs2, 0),
            Format::Amo => (rd, rs1, rs2, join!(inst[26:25])),
            Format::I | Format::Load | Format::FloatLoad => (rd, rs1, 0, imm_i(inst)),
            Format::Shift => (rd, rs1, 0, join!(inst[25:20])),
            Format::S | Format::FloatStore => (0, rs1, rs2, imm_s(inst)),
            Format::B => (0, rs1, rs2, imm_b(inst)),
            Format::U => (rd, 0, 0, imm_u(inst)),
            Format::J => (rd, 0, 0, imm_j(inst)),
            Format::Csr | Format::CsrImm => (rd, rs1, 0, join!(inst[31:20])),
            Format::Fence => (0, 0, 0, join!(inst[31:20])),
            Format::Sfence => (0, rs1, rs2, 0),
            Format::None => (0, 0, 0, 0),
            Format::Float => {
                let second = match encoding.op {
                    Op::Float(f, _) if matches!(f.sources(), Sources::Two | Sources::Three) => rs2,
                    _ => 0,
                };
                (rd, rs1, second, join!(inst[31:27], inst[14:12]))
            }
        };
        Some(Self {
            op: encoding.op,
            rd,
            rs1,
            rs2,
            len: 4,
            imm: imm as i32,
            row,
        })
    }

    /// The row of the [`TABLE`] that it was decoded from. For a compressed
    /// instruction, that of the long one which does the same.
    pub fn encoding(&self) -> &'static Encoding {
        &TABLE[self.row as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_encoding_is_hidden_by_another() {
        for (i, a) in TABLE.iter().enumerate() {
            assert_eq!(a.bits & !a.mask, 0, "{} has bits outside its mask", a.name);
            for b in &TABLE[i + 1..] {
                let both = a.only.is_none() || b.only.is_none() || a.only == b.only;
                let common = a.mask & b.mask;
                assert!(
                    !both || a.bits & common != b.bits & common,
                    "{} and {}",
                    a.name,
                    b.name
                );
            }
        }
    }

    #[test]
    fn immediates() {
        let imm = |raw| Inst::decode(raw, Xlen::Rv32).unwrap().imm;
        assert_eq!(imm(0xffc1_0113), -4); // addi sp, sp, -4
        assert_eq!(imm(0xfe11_2e23), -4); // sw ra, -4(sp)
        assert_eq!(imm(0xfc97_9ae3), -44); // bne a5, s1, -44
        assert_eq!(imm(0x0020_80e3), 2048); // beq ra, sp, +2048
        assert_eq!(imm(0x0ec0_00ef), 0xec); // jal ra, +0xec
        assert_eq!(imm(0x0010_00ef), 2048); // jal ra, +2048
        assert_eq!(imm(0xffdf_f06f), -4); // j -4
        assert_eq!(imm(0x3057_1073), 0x305); // csrw mtvec, a4
    }
}
