//! RISC-V programs as loaded from a file, with their symbols.

use crate::{
    Computer, Config, Machine, Symbol, SymbolKind, Symbols,
    elf::{self, Elf},
    riscv::{RAM_BASE, Xlen},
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
    /// Width and compressed instructions, if the file tells.
    built_for: Option<(Xlen, bool)>,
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
    /// image for the start of RAM.
    pub fn load(name: &str, file: &[u8]) -> Result<Self, String> {
        if Self::is_elf(file) {
            Self::from_elf(name, file)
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
            built_for: None,
        })
    }

    fn from_elf(name: &str, file: &[u8]) -> Result<Self, String> {
        let elf = Elf::parse(file)?;
        if elf.machine != elf::RISCV {
            let machine = elf.machine;
            return Err(format!("not a RISC-V program (ELF machine {machine})"));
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
        // The file may claim code where it loads nothing.
        let mut code = vec![];
        for segment in &elf.segments {
            let end = segment.virtual_addr + segment.size;
            code.extend(
                elf.code
                    .iter()
                    .map(|r| r.start.max(segment.virtual_addr)..r.end.min(end))
                    .filter(|r| !r.is_empty()),
            );
        }
        let symbols = elf.symbols.iter().map(|s| Symbol {
            name: s.name.into(),
            addr: s.addr,
            size: s.size,
            kind: match s.kind {
                elf::SymbolKind::Function => SymbolKind::Function,
                elf::SymbolKind::Object => SymbolKind::Object,
                elf::SymbolKind::Label => SymbolKind::Label,
            },
        });
        let xlen = if elf.is_64_bit {
            Xlen::Rv64
        } else {
            Xlen::Rv32
        };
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
            symbols: Arc::new(Symbols::new(symbols, code)),
            built_for: Some((xlen, elf.has_compressed())),
        })
    }

    /// The machine it [seems to be built for](Self::board), with the width and
    /// the instructions the program needs. A flat image does not tell those, and
    /// gets the defaults.
    pub fn config(&self) -> Config {
        self.adapt(self.board().config())
    }

    /// Changes the width and the instructions of a machine to those the program
    /// was built for, if the file tells.
    pub fn adapt(&self, mut config: Config) -> Config {
        if let Some((xlen, compressed)) = self.built_for {
            config.xlen = xlen;
            config.compressed = compressed;
        }
        config
    }

    /// A new [machine for it](Self::config) about to execute the program.
    pub fn machine(&self) -> Result<Machine, String> {
        self.machine_with(self.config())
    }

    /// A new machine about to execute the program.
    ///
    /// The configuration decides, also against the file: code can be tried on
    /// another width or without compressed instructions. A program that was not
    /// built for that may compute something else without any error, so use
    /// [`adapt`](Self::adapt) unless that is the intention.
    pub fn machine_with(&self, config: Config) -> Result<Machine, String> {
        let compressed = config.compressed;
        let has_tree = config.device_tree;
        let mut machine = Machine::new(config)?;
        // It is passed on in the register for the second argument.
        let tree = Some(machine.register(11)).filter(|_| has_tree);
        for Segment { addr, data, size } in &self.segments {
            let end = addr.saturating_add(*size);
            let fits = |ram: Range<u64>| ram.start <= *addr && end <= ram.end;
            if !machine.memory().any(fits) || !machine.write(*addr, data) {
                let ram: Vec<_> = machine
                    .memory()
                    .map(|ram| format!("{:#x} to {:#x}", ram.start, ram.end))
                    .collect();
                return Err(format!(
                    "{size} bytes of the program at {addr:#010x} are outside RAM, which spans {}",
                    ram.join(", ")
                ));
            }
        }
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
            return Err(format!(
                "the entry point {:#010x} is not an instruction in RAM",
                self.entry
            ));
        }
        machine.set_pc(self.entry);
        Ok(machine)
    }
}
