//! Programs as loaded, with their symbols.

use crate::{
    Machine, Target, backend,
    backend::Backend,
    elf::{self, Elf},
    target,
};
use std::{ops::Range, sync::Arc};

/// What a run starts from: the loaded code and data, with names for them and
/// the values that will arrive from outside.
pub struct Program {
    pub name: String,
    pub target: Target,
    pub symbols: Symbols,
    /// Executable address ranges in RAM, ascending and without overlap.
    pub code: Vec<Range<u64>>,
    /// Addresses that can be read and written.
    pub memory: Range<u64>,
    /// Value returned by the k-th read of the input port; later reads get 0.
    pub inputs: Arc<[u64]>,
    pub(crate) start: Backend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Object,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub addr: u64,
    pub size: u64,
    pub kind: SymbolKind,
}

/// Functions and objects by address, each with one name.
#[derive(Default)]
pub struct Symbols {
    functions: Table,
    objects: Table,
}

/// Symbols by address. They may nest, as hand-written functions that share
/// code do.
#[derive(Default)]
struct Table {
    symbols: Vec<Symbol>,
    /// For each symbol, the closest one before it that may enclose it.
    outer: Vec<Option<usize>>,
}

impl Table {
    /// `symbols` must be ascending by address.
    fn new(symbols: Vec<Symbol>) -> Self {
        let mut open: Vec<usize> = vec![];
        let mut outer = Vec::with_capacity(symbols.len());
        for (i, symbol) in symbols.iter().enumerate() {
            while open
                .pop_if(|&mut o| symbol.addr - symbols[o].addr >= symbols[o].size)
                .is_some()
            {}
            outer.push(open.last().copied());
            open.push(i);
        }
        Self { symbols, outer }
    }

    /// The innermost symbol containing `addr`.
    fn at(&self, addr: u64) -> Option<&Symbol> {
        let after = self.symbols.partition_point(|s| s.addr <= addr);
        std::iter::successors(after.checked_sub(1), |&i| self.outer[i])
            .map(|i| &self.symbols[i])
            .find(|s| addr - s.addr < s.size)
    }
}

impl Symbols {
    fn new(elf: &Elf, code: &[Range<u64>]) -> Self {
        let section_end = |addr: u64| code.iter().find(|r| r.contains(&addr)).map(|r| r.end);
        let symbol = |s: &elf::Symbol, kind| Symbol {
            name: s.name.into(),
            addr: s.addr.into(),
            size: s.size.into(),
            kind,
        };

        // Of several names for one address, typed and sized ones say most.
        let mut candidates: Vec<_> = elf
            .symbols
            .iter()
            .filter(|s| s.kind != elf::SymbolKind::Object && section_end(s.addr.into()).is_some())
            .collect();
        candidates.sort_by_key(|s| {
            let label = s.kind == elf::SymbolKind::Label;
            // The plain name is shorter than decorated aliases of it.
            (s.addr, label, s.size == 0, s.name.len())
        });
        candidates.dedup_by_key(|s| s.addr);
        // A label inside a sized function is a place in it, not a function.
        let mut covered = 0;
        candidates.retain(|s| {
            let label = s.kind == elf::SymbolKind::Label && s.addr < covered;
            covered = covered.max(s.addr.saturating_add(s.size));
            !label
        });
        let mut functions: Vec<_> = candidates
            .iter()
            .map(|s| symbol(s, SymbolKind::Function))
            .collect();
        let mut next = u64::MAX;
        for function in functions.iter_mut().rev() {
            if function.size == 0 {
                let end = section_end(function.addr).expect("filtered above");
                function.size = end.min(next) - function.addr;
            }
            next = function.addr;
        }

        let mut objects: Vec<_> = elf
            .symbols
            .iter()
            .filter(|s| s.kind == elf::SymbolKind::Object && s.size != 0)
            .map(|s| symbol(s, SymbolKind::Object))
            .collect();
        objects.sort_by_key(|s| s.addr);
        objects.dedup_by_key(|s| s.addr);
        Self {
            functions: Table::new(functions),
            objects: Table::new(objects),
        }
    }

    #[cfg(test)]
    pub(crate) fn of_functions(functions: &[(&str, u64, u64)]) -> Self {
        let functions = functions.iter().map(|&(name, addr, size)| Symbol {
            name: name.into(),
            addr,
            size,
            kind: SymbolKind::Function,
        });
        Self {
            functions: Table::new(functions.collect()),
            objects: Table::default(),
        }
    }

    pub fn function_at(&self, addr: u64) -> Option<&Symbol> {
        self.functions.at(addr)
    }

    pub fn object_at(&self, addr: u64) -> Option<&Symbol> {
        self.objects.at(addr)
    }

    pub fn find(&self, name: &str) -> Option<&Symbol> {
        self.functions()
            .chain(self.objects())
            .find(|s| s.name == name)
    }

    pub fn functions(&self) -> impl Iterator<Item = &Symbol> {
        self.functions.symbols.iter()
    }

    pub fn objects(&self) -> impl Iterator<Item = &Symbol> {
        self.objects.symbols.iter()
    }

    /// The symbol containing `addr`, with the offset into it unless zero.
    pub fn label(&self, addr: u64) -> Option<String> {
        let symbol = self.function_at(addr).or_else(|| self.object_at(addr))?;
        Some(match addr - symbol.addr {
            0 => symbol.name.clone(),
            offset => format!("{}+{offset:#x}", symbol.name),
        })
    }
}

impl Program {
    /// A new machine about to execute the first instruction.
    pub fn machine(&self) -> Machine {
        self.start.0.clone()
    }

    /// Loads an ELF executable, recognized by its magic number, or else a flat
    /// image that starts at the reset address.
    pub fn load(name: &str, bytes: &[u8]) -> Result<Self, String> {
        let start = Backend::load(bytes)?;
        let (code, symbols) = if elf::is_elf(bytes) {
            let elf = Elf::parse(bytes)?;
            // The file may claim code outside RAM or the same code repeatedly.
            // Neither can be run or shown.
            let mut code: Vec<Range<u64>> = vec![];
            let mut from = backend::RAM.start;
            for range in &elf.code {
                let range = from.max(range.start.into())..backend::RAM.end.min(range.end.into());
                if !range.is_empty() {
                    from = range.end;
                    code.push(range);
                }
            }
            let symbols = Symbols::new(&elf, &code);
            (code, symbols)
        } else {
            let image = backend::RESET..backend::RESET + bytes.len() as u64;
            (vec![image], Symbols::default())
        };
        Ok(Self {
            name: name.into(),
            target: target::RV32,
            symbols,
            code,
            memory: backend::RAM,
            inputs: Arc::new([]),
            start,
        })
    }
}
