//! Names for addresses.

use std::ops::Range;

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
#[derive(Clone, Debug, Default)]
pub struct Symbols {
    code: Vec<Range<u64>>,
    /// One name for each address where a function starts.
    functions: Table,
    objects: Table,
    /// Further names of the same places, and labels.
    others: Vec<Symbol>,
}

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
        }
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
        Some(match addr - symbol.addr {
            0 => symbol.name.clone(),
            offset => format!("{}+{offset:#x}", symbol.name),
        })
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
