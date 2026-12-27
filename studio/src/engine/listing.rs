//! The program as rows of instructions.

use super::machine::instruction_len;
use rvbranch::{Machine, Symbols};

/// Instructions added around code that the program did not declare.
const FOUND: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Row {
    pub addr: u64,
    /// The title of the function that starts here comes before the
    /// instruction.
    pub is_instruction: bool,
}

/// Rows ascending by address. A program may have millions of them.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    rows: Vec<Row>,
}

impl Listing {
    pub fn new(state: &Machine, symbols: &Symbols) -> Self {
        let mut listing = Self::default();
        for range in symbols.code() {
            // Data between functions must not shift the ones after it.
            let mut starts = symbols.functions().map(|f| f.addr).peekable();
            let mut addr = range.start;
            while addr < range.end {
                while starts.next_if(|&start| start <= addr).is_some() {}
                let Some(len) = instruction_len(state, addr) else {
                    break;
                };
                listing.push(addr, symbols);
                let next = addr + u64::from(len);
                addr = starts.peek().map_or(next, |&start| next.min(start));
            }
        }
        listing
    }

    fn push(&mut self, addr: u64, symbols: &Symbols) {
        if symbols.function_at(addr).is_some_and(|f| f.addr == addr) {
            self.rows.push(Row {
                addr,
                is_instruction: false,
            });
        }
        self.rows.push(Row {
            addr,
            is_instruction: true,
        });
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The row of the instruction at `addr`.
    pub fn find(&self, addr: u64) -> Option<usize> {
        let row = Row {
            addr,
            is_instruction: true,
        };
        self.rows.binary_search(&row).ok()
    }

    /// Makes sure that the instruction at `addr` has a row. Programs also
    /// execute what they were not declared to contain. True if that changed
    /// anything.
    pub fn include(&mut self, addr: u64, state: &Machine, symbols: &Symbols) -> bool {
        if self.find(addr).is_some() || instruction_len(state, addr).is_none() {
            return false;
        }
        let mut found = Self::default();
        let mut at = addr;
        for _ in 0..FOUND {
            let Some(len) = instruction_len(state, at) else {
                break;
            };
            found.push(at, symbols);
            at += u64::from(len);
            if self.find(at).is_some() {
                break;
            }
        }
        // What the new rows cover was listed out of step with what runs.
        let from = self.rows.partition_point(|row| row.addr < addr);
        let to = self.rows.partition_point(|row| row.addr < at);
        self.rows.splice(from..to, found.rows);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvbranch::{Program, Symbol, SymbolKind};

    const BASE: u64 = 0x8000_0000;

    fn state(halves: &[u16]) -> Machine {
        let bytes: Vec<u8> = halves.iter().flat_map(|h| h.to_le_bytes()).collect();
        let program = Program::flat("test", &bytes, BASE).unwrap();
        program.machine().unwrap()
    }

    fn function(addr: u64) -> Symbol {
        Symbol {
            name: format!("f{addr:x}"),
            addr,
            size: 0,
            kind: SymbolKind::Function,
        }
    }

    fn addrs(listing: &Listing) -> Vec<u64> {
        let rows = listing.rows().iter().filter(|r| r.is_instruction);
        rows.map(|r| r.addr - BASE).collect()
    }

    #[test]
    fn lengths_differ_and_functions_have_titles() {
        // nop, c.nop, half a word of data, nop
        let state = state(&[0x0013, 0, 0x0001, 0xffff, 0x0013, 0]);
        let code = std::iter::once(BASE..BASE + 12).collect();
        let symbols = Symbols::new([function(BASE), function(BASE + 8)], code);
        let listing = Listing::new(&state, &symbols);
        // The data looks like the start of a longer instruction, and yet the
        // function after it begins where it begins.
        assert_eq!(addrs(&listing), [0, 4, 6, 8]);
        assert_eq!(listing.rows().len(), 6);
        assert_eq!(listing.find(BASE + 8), Some(5));
        assert_eq!(listing.find(BASE + 2), None);
    }

    #[test]
    fn undeclared_code_is_added_where_it_runs() {
        let state = state(&[0x0013, 0, 0x0013, 0, 0x0001, 0x0001]);
        let symbols = Symbols::default();
        let mut listing = Listing::new(&state, &symbols);
        assert!(listing.rows().is_empty());
        assert!(listing.include(BASE + 8, &state, &symbols));
        assert_eq!(listing.rows().len(), FOUND);
        // Jumping before it joins what is there, and into the middle of an
        // instruction replaces it.
        assert!(listing.include(BASE, &state, &symbols));
        assert_eq!(addrs(&listing)[..5], [0, 4, 8, 10, 12]);
        assert!(listing.include(BASE + 2, &state, &symbols));
        assert_eq!(addrs(&listing)[..4], [0, 2, 4, 8]);
        assert!(!listing.include(BASE + 4, &state, &symbols));
        assert!(!listing.include(0x10, &state, &symbols));
    }
}
