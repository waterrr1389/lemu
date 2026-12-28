//! Machines that are ready to use, by name.

use super::{Config, Ebreak};
use crate::Program;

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
        program.symbols.find("_trm_init")?;
        let putch = program.symbols.find("putch")?;
        let segment = program.segments.iter().find(|segment| {
            (segment.addr..segment.addr + segment.data.len() as u64).contains(&putch.addr)
        })?;
        let start = (putch.addr - segment.addr) as usize;
        let end = start
            .saturating_add(putch.size as usize)
            .min(segment.data.len());
        // LUI, with any destination, loads the upper bits of the address.
        let (words, _) = segment.data[start..end].as_chunks();
        words
            .iter()
            .find_map(|&word| match u32::from_le_bytes(word) & !0xf80 {
                0xa000_0037 => Self::find("nemu"),
                0x1000_0037 => Self::find("npc"),
                _ => None,
            })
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
    /// The machine that the program seems to be built for, or else `basic`.
    pub fn board(&self) -> &'static Board {
        Board::by_putch(self)
            .or_else(|| Board::by_name(self))
            .unwrap_or(&Board::ALL[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Machine, Symbol, SymbolKind, Symbols};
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
        for (lui, board) in [
            (0x1000_07b7u32, "npc"),
            (0xa000_07b7, "nemu"),
            (0x2000_07b7, "basic"),
        ] {
            // Whatever size the file claims.
            for size in [4, 8, u64::MAX] {
                let mut program = Program::load("hello", &lui.to_le_bytes()).unwrap();
                let start = program.entry;
                let symbols = [symbol("_trm_init", start, 0), symbol("putch", start, size)];
                let code = std::iter::once(start..start + 4).collect();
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
