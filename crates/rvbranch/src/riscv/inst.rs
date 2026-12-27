//! The instruction table: what each encoding is called and what it does.
//!
//! A row is the only place that knows an encoding. The decoder, the
//! disassembler and everything that acts on instructions work from it, and
//! [`semantics`](super::semantics) gives an [`Op`] its meaning.

use std::sync::OnceLock;

/// Two-operand functions on integers. Division never traps: dividing by zero
/// and signed overflow have results defined by the ISA.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alu {
    Add,
    Sub,
    Sll,
    Slt,
    Sltu,
    Xor,
    Srl,
    Sra,
    Or,
    And,
    Mul,
    Mulh,
    Mulhsu,
    Mulhu,
    Div,
    Divu,
    Rem,
    Remu,
    /// The second operand.
    Second,
    Min,
    Max,
    Minu,
    Maxu,
}

/// Conditions of a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Test {
    Eq,
    Ne,
    Lt,
    Ge,
    Ltu,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CsrOp {
    Write,
    Set,
    Clear,
}

/// Instructions whose effect is on the hart rather than on values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum System {
    Fence,
    FenceI,
    Ecall,
    Ebreak,
    Mret,
    Sret,
    Wfi,
    SfenceVma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Lui,
    Auipc,
    Jal,
    Jalr,
    Branch(Test),
    Load {
        size: u8,
        signed: bool,
    },
    Store {
        size: u8,
    },
    /// Register and immediate.
    Imm(Alu, Width),
    /// Two registers.
    Reg(Alu, Width),
    LoadReserved {
        size: u8,
    },
    StoreConditional {
        size: u8,
    },
    /// Replaces memory by a function of it and `rs2`; `rd` gets the old value.
    Amo(Alu, u8),
    Csr(CsrOp),
    /// The operand is the number in the `rs1` field.
    CsrImm(CsrOp),
    System(System),
}

/// Where the operands are, and how they are written in assembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    R,
    I,
    /// Shift amount in place of `rs2`.
    Shift,
    /// `rd, imm(rs1)`
    Load,
    S,
    B,
    U,
    J,
    /// `rd, rs2, (rs1)`
    Amo,
    Csr,
    CsrImm,
    /// Which accesses come before and after.
    Fence,
    /// `rs1, rs2`
    Sfence,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Xlen {
    Rv32,
    Rv64,
}

/// One row of the table.
#[derive(Debug)]
pub struct Encoding {
    pub name: &'static str,
    /// Bits that identify the instruction.
    pub mask: u32,
    pub bits: u32,
    pub format: Format,
    pub op: Op,
    /// `None` if both widths have it.
    pub only: Option<Xlen>,
}

/// A decoded instruction. Unused register fields are 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inst {
    pub op: Op,
    pub rd: u8,
    pub rs1: u8,
    pub rs2: u8,
    /// Length in bytes: 2 for compressed instructions.
    pub len: u8,
    /// Immediate, shift amount, CSR number, the sets of a fence, or the ordering
    /// bits of an atomic.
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
const ALL: u32 = u32::MAX;

/// Every instruction, in the order of the ISA manual.
pub static TABLE: &[Encoding] = ROWS;

/// The same as a constant, from which code can be made for each row.
#[rustfmt::skip]
pub(super) const ROWS: &[Encoding] = {
    use {Alu::*, Format::*, Op::*, Width::*, Xlen::*};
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
    ]
};

fn imm_i(raw: u32) -> i32 {
    raw as i32 >> 20
}

fn imm_s(raw: u32) -> i32 {
    (raw as i32 >> 25) << 5 | (raw >> 7 & 0x1f) as i32
}

fn imm_b(raw: u32) -> i32 {
    (raw as i32 >> 31) << 12
        | (raw << 4 & 0x800) as i32
        | (raw >> 20 & 0x7e0) as i32
        | (raw >> 7 & 0x1e) as i32
}

fn imm_j(raw: u32) -> i32 {
    (raw as i32 >> 31) << 20
        | (raw & 0xf_f000) as i32
        | (raw >> 9 & 0x800) as i32
        | (raw >> 20 & 0x7fe) as i32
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

    /// Decodes the instruction in the low bits of `raw`. `None` if there is no
    /// such instruction, which executes as an illegal one.
    pub fn decode(raw: u32, xlen: Xlen) -> Option<Self> {
        if raw & 3 != 3 {
            let full = super::compressed::expand(raw as u16, xlen)?;
            return Some(Self {
                len: 2,
                ..Self::decode(full, xlen)?
            });
        }
        let row = *candidates(raw).iter().find(|&&row| {
            let encoding = &TABLE[row as usize];
            raw & encoding.mask == encoding.bits && encoding.only.is_none_or(|only| only == xlen)
        })?;
        let encoding = &TABLE[row as usize];
        let field = |shift: u32| (raw >> shift & 0x1f) as u8;
        let (rd, rs1, rs2) = (field(7), field(15), field(20));
        let (rd, rs1, rs2, imm) = match encoding.format {
            Format::R => (rd, rs1, rs2, 0),
            Format::Amo => (rd, rs1, rs2, (raw >> 25 & 3) as i32),
            Format::I | Format::Load => (rd, rs1, 0, imm_i(raw)),
            Format::Shift => (rd, rs1, 0, (raw >> 20 & 0x3f) as i32),
            Format::S => (0, rs1, rs2, imm_s(raw)),
            Format::B => (0, rs1, rs2, imm_b(raw)),
            Format::U => (rd, 0, 0, (raw & 0xffff_f000) as i32),
            Format::J => (rd, 0, 0, imm_j(raw)),
            Format::Csr | Format::CsrImm => (rd, rs1, 0, (raw >> 20) as i32),
            Format::Fence => (0, 0, 0, (raw >> 20) as i32),
            Format::Sfence => (0, rs1, rs2, 0),
            Format::None => (0, 0, 0, 0),
        };
        Some(Self {
            op: encoding.op,
            rd,
            rs1,
            rs2,
            len: 4,
            imm,
            row,
        })
    }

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
        assert_eq!(imm(0xffdf_f06f), -4); // j -4
        assert_eq!(imm(0x3057_1073), 0x305); // csrw mtvec, a4
    }
}
