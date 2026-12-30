//! Machines that are ready to use, by name.

use super::{
    Config, Ebreak,
    inst::{Inst, Op, instruction_len},
};
use crate::{InstructionSet, Program};

/// A machine that programs are commonly built for.
#[derive(Debug)]
pub struct Board {
    /// What it is called, for [`find`](Self::find) and for people.
    pub name: &'static str,
    /// What it has, in a few words.
    pub about: &'static str,
    config: fn() -> Config,
}

impl Board {
    /// Every board. The first one is for programs that ask for no other.
    pub const ALL: &[Self] = &[
        Self {
            name: "basic",
            about: "a port at 0x10000000 that reads numbers and prints characters, and a timer; \
                    EBREAK ends the program",
            config: || Config {
                ebreak: Ebreak::Halt,
                ..Config::default()
            },
        },
        Self {
            name: "nemu",
            about: "for AM on NEMU: serial line, clock, keyboard and screen at 0xa0000000",
            config: Config::nemu,
        },
        Self {
            name: "npc",
            about: "for AM on NPC: serial line at 0x10000000, clock at 0x02000000",
            config: Config::npc,
        },
        Self {
            name: "virt",
            about: "for operating systems, like QEMU's virt: serial line, disk, timer, \
                    and supervisor mode",
            config: Config::virt,
        },
    ];

    /// The board with this name.
    pub fn find(name: &str) -> Option<&'static Self> {
        Self::ALL.iter().find(|board| board.name == name)
    }

    /// What it is made of, to make a machine from or to change first.
    /// [`Program::adapt`] sets the width and the instructions of a program.
    pub fn config(&self) -> Config {
        (self.config)()
    }

    /// The board an AM program was built for, by the serial line that its
    /// `putch` writes to.
    fn by_putch(program: &Program) -> Option<&'static Self> {
        if !matches!(program.instruction_set(), InstructionSet::Riscv(_)) {
            return None;
        }
        program.symbols.find("_trm_init")?;
        let putch = program.symbols.find("putch")?;
        let segment = program.segments.iter().find(|segment| {
            (segment.addr..segment.addr + segment.data.len() as u64).contains(&putch.addr)
        })?;
        let start = (putch.addr - segment.addr) as usize;
        let end = start
            .saturating_add(putch.size as usize)
            .min(segment.data.len());
        let xlen = program.adapt(Config::default()).xlen;
        let code = &segment.data[start..end];
        let mut at = 0;
        while at < code.len() {
            let mut bytes = [0; 4];
            for (byte, &there) in bytes.iter_mut().zip(&code[at..]) {
                *byte = there;
            }
            let word = u32::from_le_bytes(bytes);
            // What is no instruction has the length of one.
            at += usize::from(instruction_len(word as u16));
            let inst = Inst::decode(word, xlen);
            // LUI loads the upper bits of the address.
            if let Some(inst) = inst.filter(|inst| inst.op == Op::Lui) {
                match inst.imm as u32 {
                    0xa000_0000 => return Self::find("nemu"),
                    0x1000_0000 => return Self::find("npc"),
                    _ => {}
                }
            }
        }
        None
    }

    /// AM ends file names with the architecture, which is all that tells what a
    /// flat image is for.
    fn by_name(program: &Program) -> Option<&'static Self> {
        let name = program.name.rsplit(['/', '\\']).next()?;
        match name.split('.').next()?.rsplit('-').next()? {
            architecture @ ("nemu" | "npc") => Self::find(architecture),
            _ => None,
        }
    }
}

impl Program {
    /// The machine that a RISC-V program seems to be built for, or else `basic`.
    pub fn board(&self) -> &'static Board {
        Board::by_putch(self)
            .or_else(|| Board::by_name(self))
            .unwrap_or(&Board::ALL[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Symbol, SymbolKind, Symbols, riscv::Machine};
    use std::sync::Arc;

    #[test]
    fn every_board_can_be_built_and_found() {
        for board in Board::ALL {
            assert!(Machine::new(board.config()).is_ok(), "{}", board.name);
            assert_eq!(Board::find(board.name).unwrap().about, board.about);
        }
    }

    #[test]
    fn the_serial_line_that_putch_uses_tells_the_board() {
        let symbol = |name: &str, addr, size| Symbol {
            name: name.into(),
            addr,
            size,
            kind: SymbolKind::Function,
        };
        // As 16-bit parcels: lui a5, .. alone, after li a5, 1 in its compressed form,
        // and after an instruction that has the bits of one in its upper half.
        let before: [&[u16]; 3] = [&[], &[0x4785], &[0x0013, 0x07b7]];
        for (lui, board) in [
            ([0x07b7u16, 0x1000], "npc"),
            ([0x07b7, 0xa000], "nemu"),
            ([0x07b7, 0x2000], "basic"),
        ] {
            // Whatever size the file claims.
            for (before, size) in before
                .into_iter()
                .flat_map(|before| [8, 10, u64::MAX].map(|size| (before, size)))
            {
                let parcels = before.iter().chain(&lui);
                let image: Vec<u8> = parcels.flat_map(|parcel| parcel.to_le_bytes()).collect();
                let mut program = Program::load("hello", &image).unwrap();
                let start = program.entry;
                let symbols = [symbol("_trm_init", start, 0), symbol("putch", start, size)];
                let code = std::iter::once(start..start + image.len() as u64).collect();
                program.symbols = Arc::new(Symbols::new(symbols, code));
                assert_eq!(program.board().name, board, "{size}");
            }
        }
    }

    #[test]
    fn file_names_of_am_tell_the_board() {
        for (name, board) in [
            ("build/hello-riscv32-nemu.elf", "nemu"),
            ("add-longlong-riscv32e-npc.bin", "npc"),
            ("nemu.elf.d/kernel", "basic"),
        ] {
            let program = Program::load(name, &[0x73, 0, 0x10, 0]).unwrap();
            assert_eq!(program.board().name, board, "{name}");
        }
    }
}
