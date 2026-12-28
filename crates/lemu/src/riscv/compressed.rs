//! Compressed instructions, as the full ones they stand for.

use super::inst::{Xlen, join, sign_extend};

// Full instructions by the names of their formats in the ISA manual.

const fn r_type(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
    join!(funct7[6:0], rs2[4:0], rs1[4:0], funct3[2:0], rd[4:0], opcode[6:0])
}

const fn i_type(imm: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
    join!(imm[11:0], rs1[4:0], funct3[2:0], rd[4:0], opcode[6:0])
}

/// A store.
const fn s_type(imm: u32, rs2: u32, rs1: u32, funct3: u32) -> u32 {
    join!(imm[11:5], rs2[4:0], rs1[4:0], funct3[2:0], imm[4:0], 0x23[6:0])
}

/// A branch.
const fn b_type(imm: u32, rs2: u32, rs1: u32, funct3: u32) -> u32 {
    join!(
        imm[12], imm[10:5], rs2[4:0], rs1[4:0], funct3[2:0], imm[4:1], imm[11], 0x63[6:0]
    )
}

/// `lui`, with the upper 20 bits of the immediate as a number.
const fn u_type(imm: u32, rd: u32) -> u32 {
    join!(imm[19:0], rd[4:0], 0x37[6:0])
}

/// `jal`.
const fn j_type(imm: u32, rd: u32) -> u32 {
    join!(imm[20], imm[10:1], imm[11], imm[19:12], rd[4:0], 0x6f[6:0])
}

/// The 32-bit encoding of a compressed instruction. `None` for reserved
/// encodings.
pub fn expand(c: u16, xlen: Xlen) -> Option<u32> {
    let inst = u32::from(c);
    let rv64 = xlen == Xlen::Rv64;
    let (rd, rs2) = (join!(inst[11:7]), join!(inst[6:2]));
    // The registers x8 to x15, in three bits.
    let (high, low) = (join!(inst[9:7]) + 8, join!(inst[4:2]) + 8);

    // The same for floating point registers, which only the opcode tells.
    let float = |integer: u32| integer | 4;

    let shamt = join!(inst[12], inst[6:2]);
    let imm6 = sign_extend(shamt, 5);
    let word = join!(inst[5], inst[12:10], inst[6], 0[1:0]);
    let double = join!(inst[6:5], inst[12:10], 0[2:0]);
    let shift_fits = rv64 || shamt < 32;

    Some(match (join!(inst[1:0]), join!(inst[15:13])) {
        (0, 0) => {
            // c.addi4spn; an immediate of zero is reserved, all zeros included.
            let imm = join!(inst[10:7], inst[12:11], inst[5], inst[6], 0[1:0]);
            (imm != 0).then(|| i_type(imm, 2, 0, low, 0x13))?
        }
        (0, 1) => float(i_type(double, high, 3, low, 0x03)),
        (0, 2) => i_type(word, high, 2, low, 0x03),
        (0, 3) if rv64 => i_type(double, high, 3, low, 0x03),
        (0, 3) => float(i_type(word, high, 2, low, 0x03)),
        (0, 5) => float(s_type(double, low, high, 3)),
        (0, 6) => s_type(word, low, high, 2),
        (0, 7) if rv64 => s_type(double, low, high, 3),
        (0, 7) => float(s_type(word, low, high, 2)),

        (1, 0) => i_type(imm6, rd, 0, rd, 0x13),
        (1, 1) if rv64 => (rd != 0).then(|| i_type(imm6, rd, 0, rd, 0x1b))?,
        (1, funct3 @ (1 | 5)) => {
            // c.jal, which links to x1, and c.j.
            let imm = join!(
                inst[12], inst[8], inst[10:9], inst[6], inst[7], inst[2], inst[11], inst[5:3], 0
            );
            j_type(sign_extend(imm, 11), u32::from(funct3 == 1))
        }
        (1, 2) => i_type(imm6, 0, 0, rd, 0x13),
        (1, 3) if rd == 2 => {
            // c.addi16sp; an immediate of zero is reserved.
            let imm = join!(inst[12], inst[4:3], inst[5], inst[2], inst[6], 0[3:0]);
            (imm != 0).then(|| i_type(sign_extend(imm, 9), 2, 0, 2, 0x13))?
        }
        (1, 3) => (imm6 != 0).then(|| u_type(imm6, rd))?,
        (1, 4) => match (join!(inst[11:10]), join!(inst[12]), join!(inst[6:5])) {
            (0, ..) if shift_fits => i_type(shamt, high, 5, high, 0x13),
            (1, ..) if shift_fits => i_type(0x400 | shamt, high, 5, high, 0x13),
            (2, ..) => i_type(imm6, high, 7, high, 0x13),
            (3, 0, 0) => r_type(0x20, low, high, 0, high, 0x33),
            (3, 0, 1) => r_type(0, low, high, 4, high, 0x33),
            (3, 0, 2) => r_type(0, low, high, 6, high, 0x33),
            (3, 0, 3) => r_type(0, low, high, 7, high, 0x33),
            (3, 1, 0) if rv64 => r_type(0x20, low, high, 0, high, 0x3b),
            (3, 1, 1) if rv64 => r_type(0, low, high, 0, high, 0x3b),
            _ => return None,
        },
        (1, funct3 @ (6 | 7)) => {
            // c.beqz and c.bnez.
            let imm = join!(inst[12], inst[6:5], inst[2], inst[11:10], inst[4:3], 0);
            b_type(sign_extend(imm, 8), 0, high, funct3 & 1)
        }

        (2, 0) if shift_fits => i_type(shamt, rd, 1, rd, 0x13),
        (2, funct3 @ 1..=3) => {
            // Loads relative to the stack pointer.
            let word = join!(inst[3:2], inst[12], inst[6:4], 0[1:0]);
            let double = join!(inst[4:2], inst[12], inst[6:5], 0[2:0]);
            match funct3 {
                1 => float(i_type(double, 2, 3, rd, 0x03)),
                2 => (rd != 0).then(|| i_type(word, 2, 2, rd, 0x03))?,
                _ if rv64 => (rd != 0).then(|| i_type(double, 2, 3, rd, 0x03))?,
                _ => float(i_type(word, 2, 2, rd, 0x03)),
            }
        }
        (2, 4) => match (join!(inst[12]), rd, rs2) {
            (0, 0, 0) => return None,
            (0, rs1, 0) => i_type(0, rs1, 0, 0, 0x67),
            (0, rd, rs2) => r_type(0, rs2, 0, 0, rd, 0x33),
            (_, 0, 0) => 0x0010_0073,
            (_, rs1, 0) => i_type(0, rs1, 0, 1, 0x67),
            (_, rd, rs2) => r_type(0, rs2, rd, 0, rd, 0x33),
        },
        (2, funct3 @ 5..=7) => {
            // Stores relative to the stack pointer.
            let word = join!(inst[8:7], inst[12:9], 0[1:0]);
            let double = join!(inst[9:7], inst[12:10], 0[2:0]);
            match funct3 {
                5 => float(s_type(double, rs2, 2, 3)),
                6 => s_type(word, rs2, 2, 2),
                _ if rv64 => s_type(double, rs2, 2, 3),
                _ => float(s_type(word, rs2, 2, 2)),
            }
        }
        _ => return None,
    })
}
