//! Names for addresses.
//!
//! An operating system runs programs that share addresses, so a name of such a
//! program is right in some states of the machine and wrong in others. The
//! contents of memory decide: a [`Scope`] uses the names of a program where its
//! code is.

use crate::{
    Computer,
    elf::{self, Elf},
};
use std::{cell::OnceCell, ops::Range, sync::Arc};

/// What a symbol names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// Code that is called.
    Function,
    /// A variable.
    Object,
    /// A place without a type, as labels in assembly are.
    Label,
}

/// A name for an address or a range of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// As in the file, so C++ and Rust names are mangled.
    pub name: String,
    /// First address.
    pub addr: u64,
    /// In bytes; 0 if unknown.
    pub size: u64,
    /// What it names.
    pub kind: SymbolKind,
}

/// What the addresses of a program are called, and which of them hold code.
///
/// These names hold everywhere, as those of a kernel do. The names of
/// [`programs`](Self::programs) that it runs are kept apart, because each counts
/// only where its program is; a [`Scope`] knows both.
#[derive(Clone, Debug, Default)]
pub struct Symbols {
    /// The architecture that a file with some of the names is for, as in its header.
    machine: Option<u16>,
    code: Vec<Range<u64>>,
    /// What the file has at addresses of code, as far as it is known.
    contents: Vec<(u64, Arc<[u8]>)>,
    /// One name for each address where a function starts.
    functions: Table,
    objects: Table,
    /// Further names of the same places, and labels.
    others: Vec<Symbol>,
    programs: Vec<Arc<UserProgram>>,
}

/// The names of a program that an operating system runs in processes.
#[derive(Debug)]
pub struct UserProgram {
    name: String,
    symbols: Symbols,
}

impl UserProgram {
    /// What it was called when it was [added](Symbols::add_program).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its names, for the addresses it has in its processes.
    pub fn symbols(&self) -> &Symbols {
        &self.symbols
    }

    /// Whether the present address space holds the program: some of its code is
    /// there, and nothing else is where its code belongs. Parts that are not in
    /// memory do not count.
    pub fn is_in<C: Computer>(&self, computer: &C, hart: u8) -> bool {
        self.symbols.code_is_in(computer, hart, false)
    }
}

/// Memory is compared in pieces of this size, which are translated as a whole.
const PAGE: u64 = 4096;

/// Symbols by address. They may nest, as hand-written functions that share
/// code do.
#[derive(Clone, Debug, Default)]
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

/// The range containing `addr`, of ranges that ascend without overlap.
fn containing(ranges: &[Range<u64>], addr: u64) -> Option<&Range<u64>> {
    let after = ranges.partition_point(|r| r.start <= addr);
    ranges[..after].last().filter(|r| addr < r.end)
}

impl Symbols {
    /// `code` says which addresses hold instructions. Labels there count as
    /// functions unless they are inside one.
    pub fn new(symbols: impl IntoIterator<Item = Symbol>, mut code: Vec<Range<u64>>) -> Self {
        code.retain(|r| !r.is_empty());
        code.sort_by_key(|r| (r.start, r.end));
        let mut from = 0;
        code.retain_mut(|r| {
            r.start = r.start.max(from);
            from = from.max(r.end);
            !r.is_empty()
        });

        let mut others = vec![];
        let (mut functions, mut objects) = (vec![], vec![]);
        for symbol in symbols {
            match symbol.kind {
                SymbolKind::Object if symbol.size > 0 => objects.push(symbol),
                SymbolKind::Function | SymbolKind::Label
                    if containing(&code, symbol.addr).is_some() =>
                {
                    functions.push(symbol);
                }
                _ => others.push(symbol),
            }
        }

        // Of several names for one address, typed and sized ones say most, and
        // the plain name is shorter than decorated aliases of it.
        functions.sort_by_key(|s| {
            let label = s.kind == SymbolKind::Label;
            (s.addr, label, s.size == 0, s.name.len())
        });
        objects.sort_by_key(|s| s.addr);
        // A label inside a sized function is a place in it, not a function.
        let mut covered = 0;
        let mut last = None;
        let mut rest = functions.extract_if(.., |s| {
            let inside = s.kind == SymbolKind::Label && s.addr < covered;
            let again = last.replace(s.addr) == Some(s.addr);
            covered = covered.max(s.addr.saturating_add(s.size));
            inside || again
        });
        others.extend(&mut rest);
        drop(rest);
        let mut last = None;
        others.extend(objects.extract_if(.., |s| last.replace(s.addr) == Some(s.addr)));

        let mut next = u64::MAX;
        for function in functions.iter_mut().rev() {
            if function.size == 0 {
                let end = containing(&code, function.addr).map_or(function.addr, |r| r.end);
                function.size = end.min(next) - function.addr;
            }
            function.kind = SymbolKind::Function;
            next = function.addr;
        }
        Self {
            code,
            functions: Table::new(functions),
            objects: Table::new(objects),
            others,
            ..Self::default()
        }
    }

    /// No names yet, for a program of this architecture with its code there.
    pub(crate) fn unnamed(machine: u16, code: Range<u64>) -> Self {
        Self {
            machine: Some(machine),
            ..Self::new([], std::iter::once(code).collect())
        }
    }

    /// The names in a file whose addresses are all moved by `offset`.
    pub(crate) fn from_elf(elf: &Elf, offset: u64) -> Result<Self, String> {
        // An offset may be negative.
        let limit = if elf.is_64_bit {
            u64::MAX
        } else {
            u32::MAX.into()
        };
        let moved = |addr: u64| addr.wrapping_add(offset) & limit;
        let (mut code, mut contents) = (vec![], vec![]);
        for segment in &elf.segments {
            let end = segment.virtual_addr + segment.size;
            for range in &elf.code {
                // The file may claim code where it loads nothing.
                let range = range.start.max(segment.virtual_addr)..range.end.min(end);
                if range.is_empty() {
                    continue;
                }
                let size = range.end - range.start;
                let start = moved(range.start);
                let end = start.checked_add(size).filter(|end| end - 1 <= limit);
                let end = end.ok_or("with this offset the code ends after the last address")?;
                code.push(start..end);
                let from = (range.start - segment.virtual_addr) as usize;
                let bytes = segment.data.get(from..).unwrap_or_default();
                let bytes = &bytes[..bytes.len().min(size as usize)];
                contents.push((start, bytes.into()));
            }
        }
        let symbols = elf.symbols.iter().map(|symbol| Symbol {
            name: symbol.name.into(),
            addr: moved(symbol.addr),
            size: symbol.size,
            kind: match symbol.kind {
                elf::SymbolKind::Function => SymbolKind::Function,
                elf::SymbolKind::Object => SymbolKind::Object,
                elf::SymbolKind::Label => SymbolKind::Label,
            },
        });
        Ok(Self {
            machine: Some(elf.machine),
            contents,
            ..Self::new(symbols, code)
        })
    }

    /// The names in another file, which has to be for the same architecture.
    fn read(&self, file: &[u8], offset: u64) -> Result<Self, String> {
        let elf = Elf::parse(file)?;
        let machine = elf.machine;
        if !matches!(machine, elf::RISCV | elf::AARCH64) {
            return Err(format!(
                "not a file for RISC-V or AArch64 (ELF machine {machine})"
            ));
        }
        if self.machine.is_some_and(|known| known != machine) {
            return Err("the file is for another instruction set than the program".into());
        }
        if elf.symbols.is_empty() {
            return Err("the file has no symbols; it was stripped of them".into());
        }
        Self::from_elf(&elf, offset)
    }

    /// Adds the names in an ELF file that hold everywhere: those of a kernel or
    /// firmware that another file loads. `offset` is added to every address in
    /// the file; it is 0 unless the code runs elsewhere than it was linked for.
    pub fn add(&mut self, file: &[u8], offset: u64) -> Result<(), String> {
        let added = self.read(file, offset)?;
        let machine = added.machine;
        let old = std::mem::take(self);
        let (mut symbols, mut code) = (vec![], vec![]);
        for part in [old, added] {
            symbols.extend(part.functions.symbols);
            symbols.extend(part.objects.symbols);
            symbols.extend(part.others);
            code.extend(part.code);
            self.contents.extend(part.contents);
            self.programs.extend(part.programs);
        }
        *self = Self {
            machine,
            contents: std::mem::take(&mut self.contents),
            programs: std::mem::take(&mut self.programs),
            ..Self::new(symbols, code)
        };
        Ok(())
    }

    /// Adds an ELF file that runs in processes, or a library that they use.
    /// `offset` is as for [`add`](Self::add): where a position-independent file
    /// was loaded, else 0. It replaces a program of the same `name`.
    pub fn add_program(&mut self, name: &str, file: &[u8], offset: u64) -> Result<(), String> {
        let program = Arc::new(UserProgram {
            name: name.into(),
            symbols: self.read(file, offset)?,
        });
        self.programs.retain(|old| old.name != name);
        self.programs.push(program);
        Ok(())
    }

    /// Programs whose names count only in their processes.
    pub fn programs(&self) -> &[Arc<UserProgram>] {
        &self.programs
    }

    /// The names that count for a hart in the present state of a computer: harts
    /// may execute different programs. Making this costs nothing; the code of a
    /// program is compared when one of its names comes into question for the first
    /// time.
    pub fn scope<'a, C: Computer>(&'a self, computer: &'a C, hart: u8) -> Scope<'a, C> {
        Scope {
            symbols: self,
            computer,
            hart,
            is_in: vec![OnceCell::new(); self.programs.len()],
            in_process: OnceCell::new(),
        }
    }

    /// Whether the address space of a hart has some of this code, and nothing
    /// else in its place. `in_process` looks at the memory of a process only.
    fn code_is_in<C: Computer>(&self, computer: &C, hart: u8, in_process: bool) -> bool {
        let mut found = false;
        let mut there = [0; PAGE as usize];
        for (start, bytes) in &self.contents {
            let mut rest = &bytes[..];
            let mut addr = *start;
            while !rest.is_empty() {
                let size = rest.len().min((PAGE - addr % PAGE) as usize);
                let (piece, after) = rest.split_at(size);
                let page = computer.page_of(hart, addr);
                if let Some(page) = page.filter(|page| page.user || !in_process)
                    && computer.read(page.addr, &mut there[..size])
                {
                    if there[..size] != *piece {
                        return false;
                    }
                    found = true;
                }
                rest = after;
                addr = addr.wrapping_add(size as u64);
            }
        }
        found
    }

    /// Addresses that hold instructions, ascending and without overlap.
    pub fn code(&self) -> &[Range<u64>] {
        &self.code
    }

    /// The part of [`code`](Self::code) that `addr` is in.
    pub fn code_at(&self, addr: u64) -> Option<&Range<u64>> {
        containing(&self.code, addr)
    }

    /// The innermost function that contains `addr`.
    pub fn function_at(&self, addr: u64) -> Option<&Symbol> {
        self.functions.at(addr)
    }

    /// The innermost object that contains `addr`.
    pub fn object_at(&self, addr: u64) -> Option<&Symbol> {
        self.objects.at(addr)
    }

    /// The symbol with this name; a function if several have it.
    pub fn find(&self, name: &str) -> Option<&Symbol> {
        self.functions()
            .chain(self.objects())
            .chain(&self.others)
            .find(|s| s.name == name)
    }

    /// Functions by address, each with one name.
    pub fn functions(&self) -> impl Iterator<Item = &Symbol> {
        self.functions.symbols.iter()
    }

    /// Objects by address, each with one name.
    pub fn objects(&self) -> impl Iterator<Item = &Symbol> {
        self.objects.symbols.iter()
    }

    /// The function or object containing `addr`, with the offset into it
    /// unless zero.
    pub fn label(&self, addr: u64) -> Option<String> {
        let symbol = self.function_at(addr).or_else(|| self.object_at(addr))?;
        Some(symbol.label(addr))
    }
}

impl Symbol {
    /// Its name, with the offset of `addr` unless zero.
    fn label(&self, addr: u64) -> String {
        match addr - self.addr {
            0 => self.name.clone(),
            offset => format!("{}+{offset:#x}", self.name),
        }
    }
}

/// The names that count in one state of a computer.
///
/// Those of a [`UserProgram`] count if it [is in](UserProgram::is_in) the present
/// address space. The others count everywhere but in the memory of processes,
/// unless their code is there, too. So an address may have no name although some
/// file has one for it, but it never has the name of something else.
pub struct Scope<'a, C> {
    symbols: &'a Symbols,
    computer: &'a C,
    hart: u8,
    /// For each program, whether the present address space holds it.
    is_in: Vec<OnceCell<bool>>,
    /// Whether the code of `symbols` is in memory of the present process.
    in_process: OnceCell<bool>,
}

impl<'a, C: Computer> Scope<'a, C> {
    /// The programs that the present address space holds.
    pub fn programs(&self) -> impl Iterator<Item = &'a Arc<UserProgram>> {
        self.having(|_| Some(())).map(|(program, ())| program)
    }

    /// The programs here for whose names `find` has an answer.
    fn having<T>(
        &self,
        find: impl Fn(&'a Symbols) -> Option<T>,
    ) -> impl Iterator<Item = (&'a Arc<UserProgram>, T)> {
        let programs = self.symbols.programs.iter().zip(&self.is_in);
        programs.filter_map(move |(program, is_in)| {
            let found = find(&program.symbols)?;
            let here = is_in.get_or_init(|| program.is_in(self.computer, self.hart));
            here.then_some((program, found))
        })
    }

    /// The innermost function that contains `addr`.
    pub fn function_at(&self, addr: u64) -> Option<&'a Symbol> {
        self.at(addr, Symbols::function_at)
    }

    /// The innermost object that contains `addr`.
    pub fn object_at(&self, addr: u64) -> Option<&'a Symbol> {
        self.at(addr, Symbols::object_at)
    }

    /// The function or object containing `addr`, with the offset into it
    /// unless zero.
    pub fn label(&self, addr: u64) -> Option<String> {
        let symbol = self.function_at(addr).or_else(|| self.object_at(addr))?;
        Some(symbol.label(addr))
    }

    /// The symbol with this name, one that holds everywhere if several have it.
    pub fn find(&self, name: &str) -> Option<&'a Symbol> {
        let here = || self.having(|symbols| symbols.find(name)).next();
        self.symbols.find(name).or_else(|| Some(here()?.1))
    }

    fn at(
        &self,
        addr: u64,
        find: impl Fn(&'a Symbols, u64) -> Option<&'a Symbol>,
    ) -> Option<&'a Symbol> {
        let here = self.having(|symbols| find(symbols, addr)).next();
        let everywhere = || find(self.symbols, addr).filter(|_| self.holds_at(addr));
        here.map(|(_, symbol)| symbol).or_else(everywhere)
    }

    /// Whether the names that hold everywhere do so at `addr`.
    fn holds_at(&self, addr: u64) -> bool {
        let of_process = self
            .computer
            .page_of(self.hart, addr)
            .is_some_and(|page| page.user);
        let in_process = || self.symbols.code_is_in(self.computer, self.hart, true);
        !of_process || *self.in_process.get_or_init(in_process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(name: &str, addr: u64, size: u64, kind: SymbolKind) -> Symbol {
        Symbol {
            name: name.into(),
            addr,
            size,
            kind,
        }
    }

    #[test]
    fn nested_functions_are_found_from_the_inside_out() {
        let function = |name, addr, size| symbol(name, addr, size, SymbolKind::Function);
        let code = std::iter::once(0x100..0x204).collect();
        let symbols = Symbols::new(
            [
                function("last", 0x200, 4),
                function("inner", 0x110, 0x10),
                function("outer", 0x100, 0x80),
            ],
            code,
        );
        let name = |addr| symbols.function_at(addr).map(|s| s.name.as_str());
        assert_eq!(name(0x10f), Some("outer"));
        assert_eq!(name(0x11f), Some("inner"));
        assert_eq!(name(0x120), Some("outer"));
        assert_eq!(name(0x180), None);
        assert_eq!(symbols.label(0x120).unwrap(), "outer+0x20");
    }

    #[test]
    fn every_name_is_found_but_each_place_is_listed_once() {
        use SymbolKind::*;
        let symbols = Symbols::new(
            [
                symbol("__copy_alias", 0x100, 8, Function),
                symbol("copy", 0x100, 8, Function),
                symbol("loop", 0x104, 0, Label),
                symbol("start", 0x108, 0, Label),
                symbol("data", 0x200, 4, Object),
                symbol("data_alias", 0x200, 4, Object),
                symbol("stack_top", 0x300, 0, Label),
            ],
            vec![0x100..0x110, 0x104..0x10c],
        );
        let listed = |s: &Symbol| (s.name.clone(), s.addr, s.size);
        let functions: Vec<_> = symbols.functions().map(listed).collect();
        let expected = [("copy".into(), 0x100, 8), ("start".into(), 0x108, 8)];
        assert_eq!(functions, expected);
        let objects: Vec<_> = symbols.objects().map(listed).collect();
        assert_eq!(objects, [("data".into(), 0x200, 4)]);
        for (name, addr) in [
            ("__copy_alias", 0x100),
            ("loop", 0x104),
            ("data_alias", 0x200),
            ("stack_top", 0x300),
        ] {
            assert_eq!(symbols.find(name).unwrap().addr, addr);
        }
        assert_eq!(symbols.code(), std::slice::from_ref(&(0x100..0x110)));
    }
}
