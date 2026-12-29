//! Instructions as assembly text, with the aliases people write.

use super::{
    Xlen,
    csr::csr_name,
    float,
    inst::{Alu, CsrOp, Format, Fpu, Inst, Op, Sources, System, Test, Width, instruction_len},
};

/// ABI names of the registers, by number.
pub const REGISTERS: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
    "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
    "t5", "t6",
];

/// ABI names of the floating point registers, by number.
pub const FLOAT_REGISTERS: [&str; 32] = [
    "ft0", "ft1", "ft2", "ft3", "ft4", "ft5", "ft6", "ft7", "fs0", "fs1", "fa0", "fa1", "fa2",
    "fa3", "fa4", "fa5", "fa6", "fa7", "fs2", "fs3", "fs4", "fs5", "fs6", "fs7", "fs8", "fs9",
    "fs10", "fs11", "ft8", "ft9", "ft10", "ft11",
];

/// Both, as [`Isa::registers`](crate::Isa::registers) numbers them.
pub(super) const ALL_REGISTERS: [&str; 64] = {
    let mut all = [""; 64];
    let mut i = 0;
    while i < 32 {
        all[i] = REGISTERS[i];
        all[32 + i] = FLOAT_REGISTERS[i];
        i += 1;
    }
    all
};

/// A disassembled instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asm {
    /// The operation, such as `addi`. Common special cases have the names that
    /// assemblers know, such as `li` or `ret`.
    pub mnemonic: String,
    /// Its operands, separated by commas; may be empty.
    pub operands: String,
    /// Destination of a direct branch or jump.
    pub target: Option<u64>,
}

impl std::fmt::Display for Asm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.mnemonic)?;
        if !self.operands.is_empty() {
            write!(f, " {}", self.operands)?;
        }
        Ok(())
    }
}

/// The instruction in the low bits of `raw`, or its bytes as data if there is
/// no such instruction. See [`Inst::disassemble`].
pub fn disassemble(raw: u32, pc: u64, xlen: Xlen, name: impl FnOnce(u64) -> Option<String>) -> Asm {
    if let Some(inst) = Inst::decode(raw, xlen) {
        return inst.disassemble(pc, xlen, name);
    }
    let (mnemonic, operands) = match raw {
        _ if raw & 0xffff == 0 => ("unimp", String::new()),
        _ if instruction_len(raw as u16) == 2 => (".half", format!("{:#06x}", raw & 0xffff)),
        _ => (".word", format!("{raw:#010x}")),
    };
    Asm {
        mnemonic: mnemonic.into(),
        operands,
        target: None,
    }
}

impl Inst {
    /// The text of this instruction at address `pc`. `name` may give a name to
    /// the destination of a jump, which is otherwise shown as a number.
    pub fn disassemble(
        &self,
        pc: u64,
        xlen: Xlen,
        name: impl FnOnce(u64) -> Option<String>,
    ) -> Asm {
        let target = matches!(self.op, Op::Jal | Op::Branch(_)).then(|| {
            let target = pc.wrapping_add_signed(self.imm.into());
            match xlen {
                Xlen::Rv32 => target & 0xffff_ffff,
                Xlen::Rv64 => target,
            }
        });
        let label = target.map(|to| name(to).unwrap_or_else(|| format!("{to:#x}")));
        let (mnemonic, operands) = self
            .alias(label.as_deref().unwrap_or_default())
            .unwrap_or_else(|| self.plain(label.as_deref().unwrap_or_default()));
        Asm {
            mnemonic,
            operands,
            target,
        }
    }

    /// The instruction as the table names it.
    fn plain(&self, label: &str) -> (String, String) {
        let encoding = self.encoding();
        let [rd, rs1, rs2] = [self.rd, self.rs1, self.rs2].map(|r| REGISTERS[usize::from(r)]);
        let imm = self.imm;
        let mut mnemonic = encoding.name.to_owned();
        let operands = match encoding.format {
            Format::R => format!("{rd}, {rs1}, {rs2}"),
            Format::I | Format::Shift => format!("{rd}, {rs1}, {imm}"),
            Format::Load => format!("{rd}, {imm}({rs1})"),
            Format::S => format!("{rs2}, {imm}({rs1})"),
            Format::B => format!("{rs1}, {rs2}, {label}"),
            Format::U => format!("{rd}, {:#x}", imm as u32 >> 12),
            Format::J => format!("{rd}, {label}"),
            Format::Amo => {
                mnemonic += ["", ".rl", ".aq", ".aqrl"][imm as usize & 3];
                match self.op {
                    Op::LoadReserved { .. } => format!("{rd}, ({rs1})"),
                    _ => format!("{rd}, {rs2}, ({rs1})"),
                }
            }
            Format::Csr => format!("{rd}, {}, {rs1}", csr_text(imm)),
            Format::CsrImm => format!("{rd}, {}, {}", csr_text(imm), self.rs1),
            Format::Fence => {
                format!("{}, {}", fence_set(imm >> 4), fence_set(imm))
            }
            Format::Sfence => format!("{rs1}, {rs2}"),
            Format::None => String::new(),
            Format::FloatLoad => format!("{}, {imm}({rs1})", float_name(self.rd)),
            Format::FloatStore => format!("{}, {imm}({rs1})", float_name(self.rs2)),
            Format::Float => self.float_operands(),
        };
        (mnemonic, operands)
    }

    fn float_operands(&self) -> String {
        let Op::Float(f, format) = self.op else {
            return String::new();
        };
        let integer = |r: u8| REGISTERS[usize::from(r)];
        let mut names = vec![match f.gives_integer() {
            true => integer(self.rd),
            false => float_name(self.rd),
        }];
        match f.sources() {
            Sources::Integer => names.push(integer(self.rs1)),
            Sources::One => names.push(float_name(self.rs1)),
            Sources::Two => names.extend([self.rs1, self.rs2].map(float_name)),
            Sources::Three => {
                let third = (self.imm >> 3) as u8;
                names.extend([self.rs1, self.rs2, third].map(float_name));
            }
        }
        // Conversions that are always exact ignore the mode, so 0 is usual.
        let widens = match f {
            Fpu::Convert(from) => from.size() < format.size(),
            Fpu::FromInteger(from) => {
                format == float::Format::Double
                    && matches!(from, float::Integer::I32 | float::Integer::U32)
            }
            _ => false,
        };
        let usual = if widens { 0 } else { 7 };
        let mode = self.imm & 7;
        if f.rounds() && mode != usual {
            names.push(["rne", "rtz", "rdn", "rup", "rmm", "", "", "dyn"][mode as usize]);
        }
        names.join(", ")
    }

    /// The shorter form that assemblers accept and programmers know.
    fn alias(&self, label: &str) -> Option<(String, String)> {
        use Width::{Full, Word};
        let [rd, rs1, rs2] = [self.rd, self.rs1, self.rs2].map(|r| REGISTERS[usize::from(r)]);
        let imm = self.imm;
        let (mnemonic, operands) = match (self.op, self.rd, self.rs1, self.rs2) {
            (Op::Imm(Alu::Add, Full), 0, 0, _) if imm == 0 => ("nop", String::new()),
            (Op::Imm(Alu::Add, Full), _, 0, _) => ("li", format!("{rd}, {imm}")),
            (Op::Imm(Alu::Add, Full), ..) if imm == 0 => ("mv", format!("{rd}, {rs1}")),
            (Op::Imm(Alu::Add, Word), ..) if imm == 0 => ("sext.w", format!("{rd}, {rs1}")),
            (Op::Imm(Alu::Sltu, Full), ..) if imm == 1 => ("seqz", format!("{rd}, {rs1}")),
            (Op::Imm(Alu::Xor, Full), ..) if imm == -1 => ("not", format!("{rd}, {rs1}")),
            (Op::Imm(Alu::And, Full), ..) if imm == 0xff => ("zext.b", format!("{rd}, {rs1}")),
            // C.MV is defined as an addition.
            (Op::Reg(Alu::Add, Full), _, 0, _) if self.len == 2 => ("mv", format!("{rd}, {rs2}")),
            (Op::Reg(Alu::Sub, Full), _, 0, _) => ("neg", format!("{rd}, {rs2}")),
            (Op::Reg(Alu::Sub, Word), _, 0, _) => ("negw", format!("{rd}, {rs2}")),
            (Op::Reg(Alu::Sltu, Full), _, 0, _) => ("snez", format!("{rd}, {rs2}")),
            (Op::Reg(Alu::Slt, Full), _, _, 0) => ("sltz", format!("{rd}, {rs1}")),
            (Op::Reg(Alu::Slt, Full), _, 0, _) => ("sgtz", format!("{rd}, {rs2}")),

            (Op::Jal, 0, ..) => ("j", label.into()),
            (Op::Jal, 1, ..) => ("jal", label.into()),
            (Op::Jalr, 0, 1, _) if imm == 0 => ("ret", String::new()),
            (Op::Jalr, 0, ..) if imm == 0 => ("jr", rs1.into()),
            (Op::Jalr, 0, ..) => ("jr", format!("{imm}({rs1})")),
            (Op::Jalr, 1, ..) if imm == 0 => ("jalr", rs1.into()),
            (Op::Jalr, 1, ..) => ("jalr", format!("{imm}({rs1})")),
            (Op::Jalr, ..) if imm == 0 => ("jalr", format!("{rd}, {rs1}")),
            (Op::Branch(Test::Eq), _, _, 0) => ("beqz", format!("{rs1}, {label}")),
            (Op::Branch(Test::Ne), _, _, 0) => ("bnez", format!("{rs1}, {label}")),
            (Op::Branch(Test::Ge), _, 0, _) => ("blez", format!("{rs2}, {label}")),
            (Op::Branch(Test::Ge), _, _, 0) => ("bgez", format!("{rs1}, {label}")),
            (Op::Branch(Test::Lt), _, _, 0) => ("bltz", format!("{rs1}, {label}")),
            (Op::Branch(Test::Lt), _, 0, _) => ("bgtz", format!("{rs2}, {label}")),

            // Writing a read-only counter is the usual way to fail on purpose.
            (Op::Csr(CsrOp::Write), 0, 0, _) if imm == 0xc00 => ("unimp", String::new()),
            (Op::Csr(CsrOp::Set), _, 0, _) => match imm {
                0xc00 => ("rdcycle", rd.into()),
                0xc01 => ("rdtime", rd.into()),
                0xc02 => ("rdinstret", rd.into()),
                0xc80 => ("rdcycleh", rd.into()),
                0xc81 => ("rdtimeh", rd.into()),
                0xc82 => ("rdinstreth", rd.into()),
                _ => ("csrr", format!("{rd}, {}", csr_text(imm))),
            },
            (Op::Csr(op), 0, ..) => {
                let mnemonic = match op {
                    CsrOp::Write => "csrw",
                    CsrOp::Set => "csrs",
                    CsrOp::Clear => "csrc",
                };
                (mnemonic, format!("{}, {rs1}", csr_text(imm)))
            }
            (Op::CsrImm(op), 0, number, _) => {
                let mnemonic = match op {
                    CsrOp::Write => "csrwi",
                    CsrOp::Set => "csrsi",
                    CsrOp::Clear => "csrci",
                };
                (mnemonic, format!("{}, {number}", csr_text(imm)))
            }

            (Op::Float(f @ (Fpu::Sign | Fpu::SignNot | Fpu::SignXor), format), _, a, b)
                if a == b =>
            {
                let mnemonic = match (f, format) {
                    (Fpu::Sign, float::Format::Single) => "fmv.s",
                    (Fpu::Sign, float::Format::Double) => "fmv.d",
                    (Fpu::SignNot, float::Format::Single) => "fneg.s",
                    (Fpu::SignNot, float::Format::Double) => "fneg.d",
                    (_, float::Format::Single) => "fabs.s",
                    (_, float::Format::Double) => "fabs.d",
                };
                let operands = [self.rd, self.rs1].map(float_name);
                (mnemonic, operands.join(", "))
            }

            (Op::System(System::Fence), ..) => match imm {
                0x0ff => ("fence", String::new()),
                0x833 => ("fence.tso", String::new()),
                0x010 => ("pause", String::new()),
                _ => return None,
            },
            (Op::System(System::SfenceVma), _, 0, 0) => ("sfence.vma", String::new()),
            (Op::System(System::SfenceVma), _, _, 0) => ("sfence.vma", rs1.into()),
            _ => return None,
        };
        Some((mnemonic.into(), operands))
    }
}

fn float_name(register: u8) -> &'static str {
    FLOAT_REGISTERS[usize::from(register)]
}

fn csr_text(number: i32) -> String {
    csr_name(number as u16).unwrap_or_else(|| format!("{number:#x}"))
}

/// Which accesses a fence orders, of the four low bits.
fn fence_set(bits: i32) -> String {
    let named = "iorw".chars().zip([8, 4, 2, 1]);
    let set: String = named.filter(|n| bits & n.1 != 0).map(|n| n.0).collect();
    if set.is_empty() { "0".into() } else { set }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_what_llvm_objdump_prints() {
        let show = |raw, xlen| disassemble(raw, 0x8000_0000, xlen, |_| None).to_string();
        for (raw, expected) in [
            (0x0000_0413, "li s0, 0"),
            (0x0000_9117, "auipc sp, 0x9"),
            (0xffc1_0113, "addi sp, sp, -4"),
            (0x0ec0_00ef, "jal 0x800000ec"),
            (0x0005_0463, "beqz a0, 0x80000008"),
            (0xfc97_9ae3, "bne a5, s1, 0x7fffffd4"),
            (0x0000_8067, "ret"),
            (0xfe11_2e23, "sw ra, -4(sp)"),
            (0x0015_3513, "seqz a0, a0"),
            (0x4027_d793, "srai a5, a5, 2"),
            (0x02a5_8533, "mul a0, a1, a0"),
            (0x06c5_a52f, "amoadd.w.aqrl a0, a2, (a1)"),
            (0x1405_a52f, "lr.w.aq a0, (a1)"),
            (0x0310_000f, "fence rw, w"),
            (0x0ff0_000f, "fence"),
            (0x3000_2573, "csrr a0, mstatus"),
            (0x3041_d073, "csrwi mie, 3"),
            (0xc010_25f3, "rdtime a1"),
            (0x12b0_0073, "sfence.vma zero, a1"),
            (0x852e, "mv a0, a1"),
            (0x8082, "ret"),
            (0x0000, "unimp"),
            (0xffff_ffff, ".word 0xffffffff"),
        ] {
            assert_eq!(show(raw, Xlen::Rv32), expected);
            assert_eq!(show(raw, Xlen::Rv64), expected);
        }
        assert_eq!(show(0x2081, Xlen::Rv32), "jal 0x80000040");
        assert_eq!(show(0x2081, Xlen::Rv64), "sext.w ra, ra");
    }

    #[test]
    fn jumps_name_their_destination() {
        let backward = 0xffdf_f06f; // j -4
        let show = |pc, xlen| disassemble(backward, pc, xlen, |to| Some(format!("<{to:x}>")));
        assert_eq!(show(0x8000_0000, Xlen::Rv32).to_string(), "j <7ffffffc>");
        assert_eq!(show(0, Xlen::Rv32).target, Some(0xffff_fffc));
        assert_eq!(show(0, Xlen::Rv64).target, Some(u64::MAX - 3));
    }

    #[test]
    fn csr_names_lead_back_to_their_numbers() {
        for csr in 0..0x1000 {
            if let Some(name) = csr_name(csr) {
                assert_eq!(super::super::csr_number(&name), Some(csr), "{name}");
            }
        }
    }
}
