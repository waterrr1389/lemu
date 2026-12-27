//! Machines that are ready to use, by name.

use super::{Config, Ebreak};
use crate::Program;

/// A machine that programs are commonly built for.
#[derive(Debug)]
pub struct Board {
    pub name: &'static str,
    /// What it has, in a few words.
    pub about: &'static str,
    config: fn() -> Config,
}

impl Board {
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
    ];

    pub fn find(name: &str) -> Option<&'static Self> {
        Self::ALL.iter().find(|board| board.name == name)
    }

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
        let end = segment.data.len().min(start + putch.size as usize);
        // LUI, with any destination, loads the upper bits of the address.
        segment.data[start..end].chunks_exact(4).find_map(|word| {
            match u32::from_le_bytes([word[0], word[1], word[2], word[3]]) & !0xf80 {
                0xa000_0037 => Self::find("nemu"),
                0x1000_0037 => Self::find("npc"),
                _ => None,
            }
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
    use crate::Machine;

    #[test]
    fn every_board_can_be_built_and_found() {
        for board in Board::ALL {
            assert!(Machine::new(board.config()).is_ok(), "{}", board.name);
            assert_eq!(Board::find(board.name).unwrap().about, board.about);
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
