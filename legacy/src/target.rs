//! What traces and views know about an instruction set and its ABI.

use crate::{
    Symbols,
    cpu::{imm_b, imm_i, imm_j, imm_s},
};

/// Registers that calls leave their return address in, by ABI convention.
const LINKS: [u8; 2] = [1, 5];

/// The facts about a program's instruction set that its users need.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub name: &'static str,
    /// Register and address width in bytes.
    pub word: u8,
    /// ABI names, indexed by register number.
    pub registers: &'static [&'static str],
    pub stack_pointer: u8,
    /// Register holding a function result, and the exit code at a halt.
    pub result: u8,
}

pub(crate) const RV32: Target = Target {
    name: "RV32IM",
    word: 4,
    registers: &[
        "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
        "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
        "t5", "t6",
    ],
    stack_pointer: 2,
    result: 10,
};

/// A disassembled instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asm {
    pub mnemonic: String,
    pub operands: String,
    /// Destination of a direct branch or jump.
    pub target: Option<u64>,
}

/// What an instruction does with values, as far as tracing them needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The result does not depend on registers or memory.
    Constant,
    /// A constant that sets only the upper bits, usually to be completed by
    /// an `AddImmediate` or an offset.
    Upper,
    /// The result is `rs1`, perhaps extended from its low bits.
    Copy,
    AddImmediate,
    ShiftLeft(u8),
    ShiftRight(u8),
    Load {
        size: u8,
        offset: i64,
    },
    /// Stores the low bytes of `rs2`.
    Store {
        size: u8,
        offset: i64,
    },
    Call,
    /// Indirect jump through a link register.
    Return,
    Jump,
    Other,
}

/// Unused register operands are 0, which always reads as zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Op {
    pub kind: Kind,
    pub rs1: u8,
    pub rs2: u8,
}

struct Fields {
    opcode: u32,
    rd: u8,
    rs1: u8,
    rs2: u8,
    funct3: u32,
    funct7: u32,
    imm_i: i64,
}

impl Fields {
    fn new(inst: u32) -> Self {
        let register = |shift: u32| ((inst >> shift) & 0x1f) as u8;
        Self {
            opcode: inst & 0x7f,
            rd: register(7),
            rs1: register(15),
            rs2: register(20),
            funct3: (inst >> 12) & 7,
            funct7: inst >> 25,
            imm_i: signed(imm_i(inst)),
        }
    }
}

/// The interpreter's 32-bit immediates are sign-extended already.
fn signed(imm: u32) -> i64 {
    i64::from(imm as i32)
}

impl Target {
    /// Bits of an address or register value.
    pub(crate) fn mask(&self) -> u64 {
        u64::MAX >> (64 - 8 * u32::from(self.word))
    }

    /// Length of the instruction that starts with `bytes`. Targets without
    /// compressed instructions have a single length, also for data between
    /// functions, so a listing never loses its alignment.
    pub fn instruction_len(&self, _bytes: &[u8]) -> u8 {
        4
    }

    /// Meaningful for instructions that execute; others give any `Op`.
    pub(crate) fn decode(&self, inst: u32) -> Op {
        let f = Fields::new(inst);
        let op = |kind, rs1, rs2| Op { kind, rs1, rs2 };
        match f.opcode {
            0x37 | 0x17 => op(Kind::Upper, 0, 0),
            0x6f if LINKS.contains(&f.rd) => op(Kind::Call, 0, 0),
            0x6f => op(Kind::Jump, 0, 0),
            0x67 if LINKS.contains(&f.rd) => op(Kind::Call, f.rs1, 0),
            0x67 if LINKS.contains(&f.rs1) => op(Kind::Return, f.rs1, 0),
            0x67 => op(Kind::Jump, f.rs1, 0),
            0x63 => op(Kind::Other, f.rs1, f.rs2),
            0x03 => {
                let size = 1 << (f.funct3 & 3);
                let offset = f.imm_i;
                op(Kind::Load { size, offset }, f.rs1, 0)
            }
            0x23 => {
                let size = 1 << (f.funct3 & 3);
                let offset = signed(imm_s(inst));
                op(Kind::Store { size, offset }, f.rs1, f.rs2)
            }
            0x13 => {
                let amount = (f.imm_i & 0x3f) as u8;
                let kind = match f.funct3 {
                    _ if f.rs1 == 0 => Kind::Constant,
                    0 | 4 | 6 if f.imm_i == 0 => Kind::Copy,
                    7 if f.imm_i == 0xff => Kind::Copy,
                    0 => Kind::AddImmediate,
                    1 => Kind::ShiftLeft(amount),
                    5 => Kind::ShiftRight(amount),
                    _ => Kind::Other,
                };
                op(kind, f.rs1, 0)
            }
            0x33 => {
                // ADD, SUB, XOR and OR leave a value as it is when the other
                // operand is x0; only SUB is not symmetric.
                let plain = matches!((f.funct7, f.funct3), (0, 0 | 4 | 6));
                let subtract = (f.funct7, f.funct3) == (0x20, 0);
                match (f.rs1, f.rs2) {
                    (0, 0) => op(Kind::Constant, 0, 0),
                    (rs, 0) if plain || subtract => op(Kind::Copy, rs, 0),
                    (0, rs) if plain => op(Kind::Copy, rs, 0),
                    _ => op(Kind::Other, f.rs1, f.rs2),
                }
            }
            _ => op(Kind::Other, 0, 0),
        }
    }

    /// Register written by an instruction that executes, or 0 for none.
    pub(crate) fn destination(&self, inst: u32) -> u8 {
        let f = Fields::new(inst);
        match f.opcode {
            // Branches, stores, FENCE and EBREAK use the field otherwise.
            0x63 | 0x23 | 0x0f | 0x73 => 0,
            _ => f.rd,
        }
    }

    pub fn disassemble(&self, inst: u32, pc: u64, symbols: &Symbols) -> Asm {
        let mut target = None;
        let mut code_label = |offset: i64| {
            let addr = pc.wrapping_add_signed(offset) & self.mask();
            target = Some(addr);
            symbols.label(addr).unwrap_or_else(|| format!("{addr:#x}"))
        };
        let (mnemonic, operands) = self
            .format(inst, &mut code_label)
            .unwrap_or_else(|| (".word", format!("{inst:#010x}")));
        Asm {
            mnemonic: mnemonic.into(),
            operands,
            target,
        }
    }

    /// `None` if the target has no such instruction. `label` names the code at
    /// an offset from the instruction.
    fn format(
        &self,
        inst: u32,
        label: &mut impl FnMut(i64) -> String,
    ) -> Option<(&'static str, String)> {
        let f = Fields::new(inst);
        let name = |register: u8| self.registers[usize::from(register)];
        let (rd, rs1, rs2) = (name(f.rd), name(f.rs1), name(f.rs2));
        let imm = f.imm_i;
        let shamt = f.rs2;
        Some(match (f.opcode, f.funct3) {
            (0x37, _) => ("lui", format!("{rd}, {:#x}", inst >> 12)),
            (0x17, _) => ("auipc", format!("{rd}, {:#x}", inst >> 12)),
            (0x6f, _) => {
                let to = label(signed(imm_j(inst)));
                match f.rd {
                    0 => ("j", to),
                    1 => ("jal", to),
                    _ => ("jal", format!("{rd}, {to}")),
                }
            }
            (0x67, 0) => match (f.rd, f.rs1, imm) {
                (0, 1, 0) => ("ret", String::new()),
                (0, _, 0) => ("jr", rs1.into()),
                (0, ..) => ("jr", format!("{imm}({rs1})")),
                (1, _, 0) => ("jalr", rs1.into()),
                _ => ("jalr", format!("{rd}, {imm}({rs1})")),
            },
            (0x63, funct3) => {
                let (mnemonic, registers) = match (funct3, f.rs1, f.rs2) {
                    (0, _, 0) => ("beqz", rs1.into()),
                    (1, _, 0) => ("bnez", rs1.into()),
                    (4, _, 0) => ("bltz", rs1.into()),
                    (5, _, 0) => ("bgez", rs1.into()),
                    (4, 0, _) => ("bgtz", rs2.into()),
                    (5, 0, _) => ("blez", rs2.into()),
                    _ => {
                        let mnemonic = match funct3 {
                            0 => "beq",
                            1 => "bne",
                            4 => "blt",
                            5 => "bge",
                            6 => "bltu",
                            7 => "bgeu",
                            _ => return None,
                        };
                        (mnemonic, format!("{rs1}, {rs2}"))
                    }
                };
                (
                    mnemonic,
                    format!("{registers}, {}", label(signed(imm_b(inst)))),
                )
            }
            (0x03, funct3) => {
                let mnemonic = match funct3 {
                    0 => "lb",
                    1 => "lh",
                    2 => "lw",
                    4 => "lbu",
                    5 => "lhu",
                    _ => return None,
                };
                (mnemonic, format!("{rd}, {imm}({rs1})"))
            }
            (0x23, funct3) => {
                let mnemonic = match funct3 {
                    0 => "sb",
                    1 => "sh",
                    2 => "sw",
                    _ => return None,
                };
                (mnemonic, format!("{rs2}, {}({rs1})", signed(imm_s(inst))))
            }
            (0x13, funct3) => match (funct3, f.rs1, imm) {
                (0, 0, 0) if f.rd == 0 => ("nop", String::new()),
                (0, 0, _) => ("li", format!("{rd}, {imm}")),
                (0, _, 0) => ("mv", format!("{rd}, {rs1}")),
                (3, _, 1) => ("seqz", format!("{rd}, {rs1}")),
                (7, _, 0xff) => ("zext.b", format!("{rd}, {rs1}")),
                (4, _, -1) => ("not", format!("{rd}, {rs1}")),
                (1 | 5, ..) => {
                    let mnemonic = match (funct3, f.funct7) {
                        (1, 0) => "slli",
                        (5, 0) => "srli",
                        (5, 0x20) => "srai",
                        _ => return None,
                    };
                    (mnemonic, format!("{rd}, {rs1}, {shamt}"))
                }
                _ => {
                    let mnemonic = match funct3 {
                        0 => "addi",
                        2 => "slti",
                        3 => "sltiu",
                        4 => "xori",
                        6 => "ori",
                        _ => "andi",
                    };
                    (mnemonic, format!("{rd}, {rs1}, {imm}"))
                }
            },
            (0x33, funct3) => match (f.funct7, funct3, f.rs1, f.rs2) {
                (0x20, 0, 0, _) => ("neg", format!("{rd}, {rs2}")),
                (0, 3, 0, _) => ("snez", format!("{rd}, {rs2}")),
                (0, 2, _, 0) => ("sltz", format!("{rd}, {rs1}")),
                (0, 2, 0, _) => ("sgtz", format!("{rd}, {rs2}")),
                _ => {
                    let names = match f.funct7 {
                        0 => ["add", "sll", "slt", "sltu", "xor", "srl", "or", "and"],
                        1 => [
                            "mul", "mulh", "mulhsu", "mulhu", "div", "divu", "rem", "remu",
                        ],
                        0x20 if funct3 == 0 => ["sub"; 8],
                        0x20 if funct3 == 5 => ["sra"; 8],
                        _ => return None,
                    };
                    (names[funct3 as usize], format!("{rd}, {rs1}, {rs2}"))
                }
            },
            (0x0f, 0) => ("fence", String::new()),
            (0x73, _) if inst == 0x0000_0073 => ("ecall", String::new()),
            (0x73, _) if inst == 0x0010_0073 => ("ebreak", String::new()),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disassembly() {
        // Encodings and text taken from llvm-objdump.
        for (inst, expected) in [
            (0x0000_0413, "li s0, 0"),
            (0x0000_9117, "auipc sp, 0x9"),
            (0xffc1_0113, "addi sp, sp, -4"),
            (0x0ec0_00ef, "jal 0x800000ec"),
            (0x0005_0463, "beqz a0, 0x80000008"),
            (0xfc97_9ae3, "bne a5, s1, 0x7fffffd4"),
            (0x0000_8067, "ret"),
            (0x0011_2a23, "sw ra, 20(sp)"),
            (0xfe11_2e23, "sw ra, -4(sp)"),
            (0x0041_2783, "lw a5, 4(sp)"),
            (0x0015_3513, "seqz a0, a0"),
            (0x40d5_0533, "sub a0, a0, a3"),
            (0x0027_9713, "slli a4, a5, 2"),
            (0x4027_d793, "srai a5, a5, 2"),
            (0x02a5_8533, "mul a0, a1, a0"),
            (0x0000_0013, "nop"),
            (0x0010_0073, "ebreak"),
            (0x4000_1033, ".word 0x40001033"),
            (0x0000_0000, ".word 0x00000000"),
        ] {
            let asm = RV32.disassemble(inst, 0x8000_0000, &Symbols::default());
            let text = format!("{} {}", asm.mnemonic, asm.operands);
            assert_eq!(text.trim_end(), expected);
        }
        let backward = RV32.disassemble(0xffdf_f06f, 0x8000_0000, &Symbols::default());
        assert_eq!(backward.target, Some(0x7fff_fffc));
    }

    #[test]
    fn copies_keep_the_value_and_name_its_source() {
        let copy = |rs1| Op {
            kind: Kind::Copy,
            rs1,
            rs2: 0,
        };
        assert_eq!(RV32.decode(0x0005_8513), copy(11)); // mv a0, a1
        assert_eq!(RV32.decode(0x00b0_0533), copy(11)); // add a0, zero, a1
        assert_eq!(RV32.decode(0x4005_8533), copy(11)); // sub a0, a1, zero
        assert_eq!(RV32.decode(0x40b0_0533).kind, Kind::Other); // neg a0, a1
        assert_eq!(RV32.decode(0x0005_f513).kind, Kind::Other); // andi a0, a1, 0
        assert_eq!(RV32.decode(0x00b0_7533).kind, Kind::Other); // and a0, zero, a1
    }
}
