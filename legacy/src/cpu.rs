//! RV32IM instruction decoding and execution.

use crate::{Error, INPUT, Machine, OUTPUT};

const EBREAK: u32 = 0x0010_0073;

pub(crate) fn imm_i(inst: u32) -> u32 {
    ((inst as i32) >> 20) as u32
}

pub(crate) fn imm_s(inst: u32) -> u32 {
    (((inst as i32) >> 25) << 5) as u32 | ((inst >> 7) & 0x1f)
}

pub(crate) fn imm_b(inst: u32) -> u32 {
    (((inst as i32) >> 31) << 12) as u32
        | ((inst << 4) & 0x800)
        | ((inst >> 20) & 0x7e0)
        | ((inst >> 7) & 0x1e)
}

pub(crate) fn imm_j(inst: u32) -> u32 {
    (((inst as i32) >> 31) << 20) as u32
        | (inst & 0x000f_f000)
        | ((inst >> 9) & 0x800)
        | ((inst >> 20) & 0x7fe)
}

/// Without compressed instructions, control transfers must be 4-byte aligned.
fn aligned(target: u32) -> Result<u32, Error> {
    if target.is_multiple_of(4) {
        Ok(target)
    } else {
        Err(Error::Misaligned(target))
    }
}

/// Base integer operation; `alternate` selects SUB and SRA.
fn alu(funct3: u32, alternate: bool, a: u32, b: u32) -> u32 {
    match funct3 {
        0 if alternate => a.wrapping_sub(b),
        0 => a.wrapping_add(b),
        1 => a.wrapping_shl(b),
        2 => u32::from((a as i32) < (b as i32)),
        3 => u32::from(a < b),
        4 => a ^ b,
        5 if alternate => (a as i32).wrapping_shr(b) as u32,
        5 => a.wrapping_shr(b),
        6 => a | b,
        7 => a & b,
        _ => unreachable!("funct3 is three bits wide"),
    }
}

/// M extension operation. Division never traps: dividing by zero and signed
/// overflow have results defined by the ISA.
fn muldiv(funct3: u32, a: u32, b: u32) -> u32 {
    let (sa, sb) = (a as i32, b as i32);
    match funct3 {
        0 => a.wrapping_mul(b),
        1 => ((i64::from(sa) * i64::from(sb)) >> 32) as u32,
        2 => ((i64::from(sa) * i64::from(b)) >> 32) as u32,
        3 => ((u64::from(a) * u64::from(b)) >> 32) as u32,
        4 if b == 0 => u32::MAX,
        4 => sa.wrapping_div(sb) as u32,
        5 => a.checked_div(b).unwrap_or(u32::MAX),
        6 if b == 0 => a,
        6 => sa.wrapping_rem(sb) as u32,
        7 => a.checked_rem(b).unwrap_or(a),
        _ => unreachable!("funct3 is three bits wide"),
    }
}

impl Machine {
    /// Executes one instruction located at the current pc. On error the
    /// machine is unchanged, so a load that needs input can be retried.
    pub(super) fn execute(&mut self, inst: u32, input: Option<u32>) -> Result<(), Error> {
        let illegal = Error::IllegalInstruction(inst);
        let rd = ((inst >> 7) & 0x1f) as usize;
        let funct3 = (inst >> 12) & 7;
        let funct7 = inst >> 25;
        let a = self.regs[((inst >> 15) & 0x1f) as usize];
        let b = self.regs[((inst >> 20) & 0x1f) as usize];
        let link = self.pc.wrapping_add(4);
        let mut next = link;
        let mut output = None;

        let result = match inst & 0x7f {
            0x37 => Some(inst & 0xffff_f000),
            0x17 => Some(self.pc.wrapping_add(inst & 0xffff_f000)),
            0x6f => {
                next = aligned(self.pc.wrapping_add(imm_j(inst)))?;
                Some(link)
            }
            0x67 if funct3 == 0 => {
                next = aligned(a.wrapping_add(imm_i(inst)) & !1)?;
                Some(link)
            }
            0x63 => {
                let taken = match funct3 {
                    0 => a == b,
                    1 => a != b,
                    4 => (a as i32) < (b as i32),
                    5 => (a as i32) >= (b as i32),
                    6 => a < b,
                    7 => a >= b,
                    _ => return Err(illegal),
                };
                if taken {
                    next = aligned(self.pc.wrapping_add(imm_b(inst)))?;
                }
                None
            }
            0x03 => Some(self.load_value(inst, funct3, a.wrapping_add(imm_i(inst)), input)?),
            0x23 => {
                let len = match funct3 {
                    0 => 1,
                    1 => 2,
                    2 => 4,
                    _ => return Err(illegal),
                };
                let addr = a.wrapping_add(imm_s(inst));
                if len == 1 && addr == OUTPUT {
                    output = Some(b as u8);
                } else {
                    self.patch(addr, &b.to_le_bytes()[..len])?;
                }
                None
            }
            0x13 => {
                let alternate = match (funct3, funct7) {
                    (1 | 5, 0) => false,
                    (5, 0x20) => true,
                    (1 | 5, _) => return Err(illegal),
                    _ => false,
                };
                // Shifts use only the low five bits, which hold the shamt.
                Some(alu(funct3, alternate, a, imm_i(inst)))
            }
            0x33 => Some(match (funct7, funct3) {
                (0, _) => alu(funct3, false, a, b),
                (0x20, 0 | 5) => alu(funct3, true, a, b),
                (1, _) => muldiv(funct3, a, b),
                _ => return Err(illegal),
            }),
            // Memory is sequentially consistent, so FENCE has nothing to order.
            0x0f if funct3 == 0 => None,
            0x73 if inst == EBREAK => {
                self.halted = true;
                self.output = None;
                return Ok(());
            }
            _ => return Err(illegal),
        };

        if let Some(value) = result
            && rd != 0
        {
            self.regs[rd] = value;
        }
        self.pc = next;
        self.output = output;
        Ok(())
    }

    fn load_value(
        &self,
        inst: u32,
        funct3: u32,
        addr: u32,
        input: Option<u32>,
    ) -> Result<u32, Error> {
        let len = match funct3 {
            0 | 4 => 1,
            1 | 5 => 2,
            2 => 4,
            _ => return Err(Error::IllegalInstruction(inst)),
        };
        if funct3 == 2 && addr == INPUT {
            return input.ok_or(Error::NeedInput);
        }
        let mut bytes = [0; 4];
        self.read(addr, &mut bytes[..len])?;
        let raw = u32::from_le_bytes(bytes);
        Ok(match funct3 {
            0 => raw as u8 as i8 as u32,
            1 => raw as u16 as i16 as u32,
            _ => raw,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BASE;

    const MIN: u32 = 0x8000_0000;
    const NEG1: u32 = u32::MAX;

    fn r(funct7: u32, funct3: u32) -> u32 {
        funct7 << 25 | 2 << 20 | 1 << 15 | funct3 << 12 | 3 << 7 | 0x33
    }

    fn i(opcode: u32, funct3: u32, rd: u32, imm: i32) -> u32 {
        (imm as u32) << 20 | 1 << 15 | funct3 << 12 | rd << 7 | opcode
    }

    fn s(funct3: u32, imm: i32) -> u32 {
        let imm = imm as u32;
        (imm >> 5) << 25 | 2 << 20 | 1 << 15 | funct3 << 12 | (imm & 0x1f) << 7 | 0x23
    }

    fn vm(a: u32, b: u32) -> Machine {
        let mut vm = Machine::default();
        vm.regs[1] = a;
        vm.regs[2] = b;
        vm
    }

    /// Executes `inst` with x1 = a and x2 = b, returning x3.
    fn eval(inst: u32, a: u32, b: u32) -> u32 {
        let mut vm = vm(a, b);
        vm.execute(inst, None).unwrap();
        assert_eq!(vm.pc, BASE + 4);
        vm.regs[3]
    }

    fn assert_fails(mut vm: Machine, inst: u32, error: Error) {
        let before = vm.clone();
        assert_eq!(vm.execute(inst, None), Err(error));
        assert!(vm == before, "failed instruction changed the machine");
    }

    #[test]
    fn multiply_high_signedness() {
        assert_eq!(eval(r(1, 0), NEG1, NEG1), 1);
        assert_eq!(eval(r(1, 1), NEG1, NEG1), 0);
        assert_eq!(eval(r(1, 1), MIN, MIN), 0x4000_0000);
        assert_eq!(eval(r(1, 2), NEG1, NEG1), NEG1);
        assert_eq!(eval(r(1, 2), 1, NEG1), 0);
        assert_eq!(eval(r(1, 2), MIN, NEG1), 0x8000_0000);
        assert_eq!(eval(r(1, 3), NEG1, NEG1), 0xffff_fffe);
    }

    #[test]
    fn division_edges() {
        for a in [0, 7, MIN, NEG1] {
            assert_eq!(eval(r(1, 4), a, 0), NEG1);
            assert_eq!(eval(r(1, 5), a, 0), NEG1);
            assert_eq!(eval(r(1, 6), a, 0), a);
            assert_eq!(eval(r(1, 7), a, 0), a);
        }
        assert_eq!(eval(r(1, 4), MIN, NEG1), MIN);
        assert_eq!(eval(r(1, 6), MIN, NEG1), 0);
        assert_eq!(eval(r(1, 5), MIN, NEG1), 0);
        assert_eq!(eval(r(1, 7), MIN, NEG1), MIN);
        // Signed division truncates toward zero; the remainder follows the dividend.
        assert_eq!(eval(r(1, 4), -7i32 as u32, 2), -3i32 as u32);
        assert_eq!(eval(r(1, 6), -7i32 as u32, 2), NEG1);
        assert_eq!(eval(r(1, 6), 7, -2i32 as u32), 1);
    }

    #[test]
    fn integer_edges() {
        assert_eq!(eval(r(0, 0), NEG1, 1), 0);
        assert_eq!(eval(r(0x20, 0), 0, 1), NEG1);
        assert_eq!(eval(r(0, 1), 1, 33), 2);
        assert_eq!(eval(r(0, 5), MIN, 63), 1);
        assert_eq!(eval(r(0x20, 5), MIN, 63), NEG1);
        assert_eq!(eval(r(0, 2), MIN, 0), 1);
        assert_eq!(eval(r(0, 3), MIN, 0), 0);
        // SLTIU sign-extends its immediate before the unsigned comparison.
        assert_eq!(eval(i(0x13, 3, 3, -1), 5, 0), 1);
        assert_eq!(eval(i(0x13, 0, 3, -2048), 0, 0), -2048i32 as u32);
        assert_eq!(eval(i(0x13, 5, 3, 0x400 | 31), MIN, 0), NEG1);
        assert_eq!(eval(i(0x13, 5, 3, 31), MIN, 0), 1);
    }

    #[test]
    fn upper_immediates() {
        assert_eq!(eval(0xffff_f1b7, 0, 0), 0xffff_f000);
        assert_eq!(eval(0x8000_0197, 0, 0), BASE.wrapping_add(MIN));
    }

    #[test]
    fn x0_stays_zero() {
        let mut vm = vm(5, 0);
        vm.execute(i(0x13, 0, 0, 1), None).unwrap();
        assert_eq!(vm.regs[0], 0);
        assert_eq!(vm.pc, BASE + 4);
    }

    #[test]
    fn memory_extension_and_unaligned_access() {
        let addr = BASE + 4095;
        let mut vm = vm(addr + 1, 0x80ff_8081);
        vm.execute(s(2, -1), None).unwrap();
        for (funct3, expected) in [
            (0, 0xffff_ff81),
            (1, 0xffff_8081),
            (2, 0x80ff_8081),
            (4, 0x81),
            (5, 0x8081),
        ] {
            vm.execute(i(0x03, funct3, 3, -1), None).unwrap();
            assert_eq!(vm.regs[3], expected);
        }
        vm.regs[2] = 0x1234_5678;
        vm.execute(s(0, -1), None).unwrap();
        vm.execute(i(0x03, 2, 3, -1), None).unwrap();
        assert_eq!(vm.regs[3], 0x80ff_8078);
        vm.execute(s(1, -1), None).unwrap();
        vm.execute(i(0x03, 2, 3, -1), None).unwrap();
        assert_eq!(vm.regs[3], 0x80ff_5678);
    }

    #[test]
    fn input_port() {
        assert_fails(vm(INPUT, 0), i(0x03, 2, 3, 0), Error::NeedInput);
        assert_fails(vm(INPUT, 0), i(0x03, 2, 0, 0), Error::NeedInput);
        for funct3 in [0, 1, 4, 5] {
            assert_fails(vm(INPUT, 0), i(0x03, funct3, 3, 0), Error::Address(INPUT));
        }
        assert_fails(vm(INPUT, 0), i(0x03, 2, 3, 1), Error::Address(INPUT + 1));
        assert_fails(vm(INPUT, 0), s(2, 0), Error::Address(INPUT));
        let mut vm = vm(INPUT, 0);
        vm.execute(i(0x03, 2, 3, 0), Some(42)).unwrap();
        assert_eq!((vm.regs[3], vm.pc), (42, BASE + 4));
    }

    #[test]
    fn output_port() {
        let mut printer = vm(INPUT, 0x141);
        printer.execute(s(0, 0), None).unwrap();
        assert_eq!((printer.output, printer.pc), (Some(0x41), BASE + 4));
        printer.execute(i(0x13, 0, 3, 0), None).unwrap();
        assert_eq!(printer.output, None);
        assert_fails(vm(OUTPUT, 0), s(1, 0), Error::Address(OUTPUT));
        assert_fails(vm(OUTPUT, 0), s(0, 1), Error::Address(OUTPUT + 1));
    }

    #[test]
    fn jumps() {
        // JAL x3, -4 and JAL x3, +2048
        for (inst, offset) in [(0xffdf_f1efu32, -4), (0x0010_01ef, 2048)] {
            let mut vm = vm(0, 0);
            vm.execute(inst, None).unwrap();
            assert_eq!(vm.pc, BASE.wrapping_add_signed(offset));
            assert_eq!(vm.regs[3], BASE + 4);
        }
        assert_fails(vm(0, 0), 0x0020_01ef, Error::Misaligned(BASE + 2));

        // JALR reads its base before linking and clears bit 0 of the target.
        let mut jalr = vm(BASE + 64, 0);
        jalr.execute(i(0x67, 0, 1, 1), None).unwrap();
        assert_eq!((jalr.pc, jalr.regs[1]), (BASE + 64, BASE + 4));
        assert_fails(vm(BASE, 0), i(0x67, 0, 1, 3), Error::Misaligned(BASE + 2));
    }

    #[test]
    fn branches() {
        // Offset -8 with x1 and x2 as operands.
        let backward = |funct3: u32| 0xfe20_8ce3 | funct3 << 12;
        for (funct3, a, b, taken) in [
            (0, 1, 1, true),
            (0, 1, 2, false),
            (1, 1, 2, true),
            (1, 1, 1, false),
            (4, NEG1, 0, true),
            (4, 0, NEG1, false),
            (5, 0, NEG1, true),
            (5, 3, 3, true),
            (6, 0, NEG1, true),
            (6, NEG1, 0, false),
            (7, NEG1, 0, true),
            (7, 0, NEG1, false),
        ] {
            let mut vm = vm(a, b);
            vm.execute(backward(funct3), None).unwrap();
            let expected = if taken { BASE - 8 } else { BASE + 4 };
            assert_eq!(vm.pc, expected, "funct3 {funct3}, {a:#x}, {b:#x}");
        }

        // BEQ +2048 exercises the relocated immediate bit 11.
        let mut far = vm(0, 0);
        far.execute(0x0020_80e3, None).unwrap();
        assert_eq!(far.pc, BASE + 2048);

        // Only a taken branch reports a misaligned target.
        let misaligned = 0x0020_8163;
        assert_fails(vm(0, 0), misaligned, Error::Misaligned(BASE + 2));
        let mut untaken = vm(0, 1);
        untaken.execute(misaligned, None).unwrap();
        assert_eq!(untaken.pc, BASE + 4);
    }

    #[test]
    fn system_and_illegal_encodings() {
        let mut fence = vm(0, 0);
        fence.execute(0x0ff0_000f, None).unwrap();
        assert_eq!(fence.pc, BASE + 4);

        let mut halt = vm(0, 0);
        halt.execute(EBREAK, None).unwrap();
        assert_eq!((halt.pc, halt.halted), (BASE, true));

        for inst in [
            0,
            NEG1,
            0x0000_0073,          // ECALL
            0x3000_1073,          // CSRRW
            0x0000_100f,          // FENCE.I
            r(0x20, 1),           // no alternate SLL
            r(2, 0),              // unassigned funct7
            i(0x13, 1, 3, 0x400), // SLLI with a nonzero funct7
            i(0x13, 5, 3, 0x20),  // SRLI with shamt[5] set
            i(0x03, 3, 3, 0),     // LD
            i(0x67, 1, 3, 0),     // JALR with nonzero funct3
            s(3, 0),              // SD
            0x0020_a063,          // branch funct3 2
        ] {
            assert_fails(vm(BASE, 0), inst, Error::IllegalInstruction(inst));
        }
    }
}
