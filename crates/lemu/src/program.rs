//! Programs as loaded from a file, with their symbols.

use crate::{
    Computer, Saved, SavedInput, Source, Symbols,
    elf::{self, Elf},
    riscv::{BuiltFor, Config, Machine, RAM_BASE, Xlen},
};
use std::{ops::Range, sync::Arc};

/// What a machine starts from: code and data, names for them, and what the
/// file says about the machine it is for.
#[derive(Clone, Debug)]
pub struct Program {
    /// The name it was loaded with, usually that of its file. The
    /// [board](Self::board) may follow from it.
    pub name: String,
    /// Address of the first instruction.
    pub entry: u64,
    /// What to put into memory before it starts.
    pub segments: Vec<Segment>,
    /// Names for its addresses as the program uses them, which are virtual ones
    /// if it translates addresses. A flat image has none.
    pub symbols: Arc<Symbols>,
    instruction_set: InstructionSet,
}

/// The instruction set that a program is for, and with it the kind of machine
/// that runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstructionSet {
    /// RISC-V, with what the file tells about the hart. An ELF file does; a
    /// flat image does not.
    Riscv(Option<BuiltFor>),
    /// AArch64.
    Aarch64,
}

/// A computer that can be made for a program. Code that is written against
/// this trait makes whichever kind of machine it is used with.
pub trait Boot: Computer<Input: Into<SavedInput> + TryFrom<SavedInput>> {
    /// The name of the instruction set in a [saved execution](Saved).
    const INSTRUCTION_SET: &'static str;

    /// A new computer about to execute `program`, which `source` holds as a
    /// file. `source` names the board and tells the memory, the disk and the
    /// harts.
    fn boot(program: &Program, source: &Source) -> Result<Self, String>;
}

/// A part of memory that the program fills. Past `data` it is zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Physical address of the first byte.
    pub addr: u64,
    /// The first bytes, at most `size` of them.
    pub data: Vec<u8>,
    /// Size in memory.
    pub size: u64,
}

impl Program {
    /// Loads an ELF executable, recognized by its magic number, or else a flat
    /// image for the start of RAM. A [saved execution](crate::Saved) is refused, as
    /// its bytes are no code.
    pub fn load(name: &str, file: &[u8]) -> Result<Self, String> {
        if Self::is_elf(file) {
            Self::from_elf(name, file)
        } else if Saved::is_saved(file) {
            Err("this is a saved execution, not a program".into())
        } else {
            Self::flat(name, file, RAM_BASE)
        }
    }

    /// Whether this is an ELF file, which says itself what it is built for.
    pub fn is_elf(file: &[u8]) -> bool {
        elf::is_elf(file)
    }

    /// An image without headers, placed at `addr` and entered there.
    pub fn flat(name: &str, image: &[u8], addr: u64) -> Result<Self, String> {
        if image.is_empty() {
            return Err("the file is empty".into());
        }
        let size = image.len() as u64;
        let end = addr.checked_add(size);
        let end = end.ok_or_else(|| format!("the image at {addr:#x} wraps around"))?;
        let code = std::iter::once(addr..end).collect();
        Ok(Self {
            name: name.into(),
            entry: addr,
            segments: vec![Segment {
                addr,
                data: image.into(),
                size,
            }],
            symbols: Arc::new(Symbols::new([], code)),
            instruction_set: InstructionSet::Riscv(None),
        })
    }

    fn from_elf(name: &str, file: &[u8]) -> Result<Self, String> {
        let elf = Elf::parse(file)?;
        let instruction_set = match elf.machine {
            elf::RISCV => InstructionSet::Riscv(Some(BuiltFor {
                xlen: match elf.is_64_bit {
                    true => Xlen::Rv64,
                    false => Xlen::Rv32,
                },
                compressed: elf.has_compressed(),
                float: elf.passes_floats(),
            })),
            // The other class has pointers of 32 bits.
            elf::AARCH64 if elf.is_64_bit => InstructionSet::Aarch64,
            elf::AARCH64 => return Err("AArch64 programs of the ILP32 ABI cannot be run".into()),
            machine => {
                return Err(format!(
                    "not a program for RISC-V or AArch64 (ELF machine {machine})"
                ));
            }
        };
        if !elf.is_fixed {
            return Err("not a linked executable; shared or position-independent \
                 files cannot be run"
                .into());
        }
        // Execution starts without address translation, so an entry given as a
        // virtual address stands for the place its segment is loaded to.
        let entry = elf
            .segments
            .iter()
            .find_map(|s| {
                let offset = elf.entry.checked_sub(s.virtual_addr)?;
                (offset < s.size).then(|| s.addr + offset)
            })
            .unwrap_or(elf.entry);
        Ok(Self {
            name: name.into(),
            entry,
            segments: elf
                .segments
                .iter()
                .map(|s| Segment {
                    addr: s.addr,
                    data: s.data.into(),
                    size: s.size,
                })
                .collect(),
            symbols: Arc::new(Symbols::from_elf(&elf, 0)?),
            instruction_set,
        })
    }

    /// The instruction set it is for. A flat image is taken for RISC-V.
    pub fn instruction_set(&self) -> InstructionSet {
        self.instruction_set
    }

    /// The RISC-V machine it [seems to be built for](Self::board), with the width
    /// and the instructions the program needs. A flat image does not tell those,
    /// and gets the defaults.
    pub fn config(&self) -> Config {
        self.adapt(self.board().config())
    }

    /// Changes the width and the instructions of a RISC-V machine to those the
    /// program was built for, if the file tells.
    pub fn adapt(&self, mut config: Config) -> Config {
        if let InstructionSet::Riscv(Some(target)) = self.instruction_set {
            config.xlen = target.xlen;
            config.compressed = target.compressed;
            // An operating system does without, but not the programs it runs.
            config.float |= target.float;
        }
        config
    }

    /// A new [RISC-V machine for it](Self::config) about to execute the program.
    pub fn machine(&self) -> Result<Machine, String> {
        self.machine_with(self.config())
    }

    /// A new RISC-V machine about to execute the program. An error if it is for
    /// AArch64: [`aarch64::Machine::with_program`] makes that one.
    ///
    /// The configuration decides, also against the file: code can be tried on
    /// another width or without compressed instructions. A program that was not
    /// built for that may compute something else without any error, so use
    /// [`adapt`](Self::adapt) unless that is the intention.
    ///
    /// [`aarch64::Machine::with_program`]: crate::aarch64::Machine::with_program
    pub fn machine_with(&self, config: Config) -> Result<Machine, String> {
        if !matches!(self.instruction_set, InstructionSet::Riscv(_)) {
            return Err("the program is not for RISC-V".into());
        }
        let compressed = config.compressed;
        let has_tree = config.device_tree;
        let mut machine = Machine::new(config)?;
        // It is passed on in the register for the second argument.
        let tree = has_tree.then_some(machine.register(11));
        let ram: Vec<_> = machine.memory().collect();
        self.fill(&mut machine, &ram)?;
        if let Some(tree) = tree {
            let covers = |s: &&Segment| s.addr <= tree && tree - s.addr < s.size;
            if let Some(segment) = self.segments.iter().find(covers) {
                return Err(format!(
                    "the program at {:#010x} leaves no room for the devicetree at {tree:#010x}",
                    segment.addr
                ));
            }
        }
        let aligned = self.entry.is_multiple_of(if compressed { 2 } else { 4 });
        if !aligned || !machine.read(self.entry, &mut [0; 2]) {
            return Err(self.wrong_entry());
        }
        for hart in 0..machine.harts() {
            machine.set_pc_of(hart, self.entry);
        }
        Ok(machine)
    }

    /// Puts the program into the memory of a new computer that has this RAM.
    pub(crate) fn fill(
        &self,
        computer: &mut impl Computer,
        ram: &[Range<u64>],
    ) -> Result<(), String> {
        for Segment { addr, data, size } in &self.segments {
            let end = addr.saturating_add(*size);
            let fits = |ram: &Range<u64>| ram.start <= *addr && end <= ram.end;
            if !ram.iter().any(fits) || !computer.write(*addr, data) {
                let ram: Vec<_> = ram
                    .iter()
                    .map(|ram| format!("{:#x} to {:#x}", ram.start, ram.end))
                    .collect();
                return Err(format!(
                    "{size} bytes of the program at {addr:#010x} are outside RAM, which spans {}",
                    ram.join(", ")
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn wrong_entry(&self) -> String {
        let entry = self.entry;
        format!("the entry point {entry:#010x} is not an instruction in RAM")
    }
}
