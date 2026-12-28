//! Compressed instructions, as the full ones they stand for.

use super::inst::Xlen;

/// The 32-bit encoding of a compressed instruction. `None` for reserved
/// encodings.
pub fn expand(c: u16, xlen: Xlen) -> Option<u32> {
    let c = u32::from(c);
    let rv64 = xlen == Xlen::Rv64;
    // `bits(at, width, to)` moves a field of `c` to another position.
    let bits = |at: u32, width: u32, to: u32| (c >> at & ((1 << width) - 1)) << to;
    let sign = |at: u32, to: u32| if c >> at & 1 == 1 { u32::MAX << to } else { 0 };
    let (rd, rs2) = (bits(7, 5, 0), bits(2, 5, 0));
    // The registers x8 to x15, in three bits.
    let (high, low) = (bits(7, 3, 0) + 8, bits(2, 3, 0) + 8);

    let i = |imm: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32| {
        (imm & 0xfff) << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | opcode
    };
    let s = |imm: u32, rs2: u32, rs1: u32, funct3: u32| {
        (imm >> 5 & 0x7f) << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | (imm & 0x1f) << 7 | 0x23
    };
    let r = |funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32| {
        funct7 << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | opcode
    };

    // The same for floating point registers, which only the opcode tells.
    let float = |integer: u32| integer | 4;

    let imm6 = sign(12, 5) | bits(2, 5, 0);
    let word = bits(10, 3, 3) | bits(6, 1, 2) | bits(5, 1, 6);
    let double = bits(10, 3, 3) | bits(5, 2, 6);
    let shamt = bits(12, 1, 5) | bits(2, 5, 0);
    let shift_fits = rv64 || shamt < 32;

    Some(match (c & 3, c >> 13) {
        (0, 0) => {
            // c.addi4spn; an immediate of zero is reserved, all zeros included.
            let imm = bits(11, 2, 4) | bits(7, 4, 6) | bits(6, 1, 2) | bits(5, 1, 3);
            (imm != 0).then(|| i(imm, 2, 0, low, 0x13))?
        }
        (0, 1) => float(i(double, high, 3, low, 0x03)),
        (0, 2) => i(word, high, 2, low, 0x03),
        (0, 3) if rv64 => i(double, high, 3, low, 0x03),
        (0, 3) => float(i(word, high, 2, low, 0x03)),
        (0, 5) => float(s(double, low, high, 3)),
        (0, 6) => s(word, low, high, 2),
        (0, 7) if rv64 => s(double, low, high, 3),
        (0, 7) => float(s(word, low, high, 2)),

        (1, 0) => i(imm6, rd, 0, rd, 0x13),
        (1, 1) if rv64 => (rd != 0).then(|| i(imm6, rd, 0, rd, 0x1b))?,
        (1, 1 | 5) => {
            let imm = sign(12, 11)
                | bits(11, 1, 4)
                | bits(9, 2, 8)
                | bits(8, 1, 10)
                | bits(7, 1, 6)
                | bits(6, 1, 7)
                | bits(3, 3, 1)
                | bits(2, 1, 5);
            let link = u32::from(c >> 13 == 1);
            (imm >> 20 & 1) << 31
                | (imm >> 1 & 0x3ff) << 21
                | (imm >> 11 & 1) << 20
                | (imm >> 12 & 0xff) << 12
                | link << 7
                | 0x6f
        }
        (1, 2) => i(imm6, 0, 0, rd, 0x13),
        (1, 3) if rd == 2 => {
            let imm = sign(12, 9) | bits(6, 1, 4) | bits(5, 1, 6) | bits(3, 2, 7) | bits(2, 1, 5);
            (imm != 0).then(|| i(imm, 2, 0, 2, 0x13))?
        }
        (1, 3) => (imm6 != 0).then_some((imm6 & 0xf_ffff) << 12 | rd << 7 | 0x37)?,
        (1, 4) => match (c >> 10 & 3, c >> 12 & 1, c >> 5 & 3) {
            (0, ..) if shift_fits => i(shamt, high, 5, high, 0x13),
            (1, ..) if shift_fits => i(0x400 | shamt, high, 5, high, 0x13),
            (2, ..) => i(imm6, high, 7, high, 0x13),
            (3, 0, 0) => r(0x20, low, high, 0, high, 0x33),
            (3, 0, 1) => r(0, low, high, 4, high, 0x33),
            (3, 0, 2) => r(0, low, high, 6, high, 0x33),
            (3, 0, 3) => r(0, low, high, 7, high, 0x33),
            (3, 1, 0) if rv64 => r(0x20, low, high, 0, high, 0x3b),
            (3, 1, 1) if rv64 => r(0, low, high, 0, high, 0x3b),
            _ => return None,
        },
        (1, funct3 @ (6 | 7)) => {
            let imm = sign(12, 8) | bits(10, 2, 3) | bits(5, 2, 6) | bits(3, 2, 1) | bits(2, 1, 5);
            (imm >> 12 & 1) << 31
                | (imm >> 5 & 0x3f) << 25
                | high << 15
                | (funct3 & 1) << 12
                | (imm >> 1 & 0xf) << 8
                | (imm >> 11 & 1) << 7
                | 0x63
        }

        (2, 0) if shift_fits => i(shamt, rd, 1, rd, 0x13),
        (2, funct3 @ 1..=3) => {
            let word = bits(12, 1, 5) | bits(4, 3, 2) | bits(2, 2, 6);
            let double = bits(12, 1, 5) | bits(5, 2, 3) | bits(2, 3, 6);
            match funct3 {
                1 => float(i(double, 2, 3, rd, 0x03)),
                2 => (rd != 0).then(|| i(word, 2, 2, rd, 0x03))?,
                _ if rv64 => (rd != 0).then(|| i(double, 2, 3, rd, 0x03))?,
                _ => float(i(word, 2, 2, rd, 0x03)),
            }
        }
        (2, 4) => match (c >> 12 & 1, rd, rs2) {
            (0, 0, 0) => return None,
            (0, rs1, 0) => i(0, rs1, 0, 0, 0x67),
            (0, rd, rs2) => r(0, rs2, 0, 0, rd, 0x33),
            (_, 0, 0) => 0x0010_0073,
            (_, rs1, 0) => i(0, rs1, 0, 1, 0x67),
            (_, rd, rs2) => r(0, rs2, rd, 0, rd, 0x33),
        },
        (2, funct3 @ 5..=7) => {
            let word = bits(9, 4, 2) | bits(7, 2, 6);
            let double = bits(10, 3, 3) | bits(7, 3, 6);
            match funct3 {
                5 => float(s(double, rs2, 2, 3)),
                6 => s(word, rs2, 2, 2),
                _ if rv64 => s(double, rs2, 2, 3),
                _ => float(s(word, rs2, 2, 2)),
            }
        }
        _ => return None,
    })
}
