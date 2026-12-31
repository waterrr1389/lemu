//! The program as rows of instructions.

use super::machine::instruction_len;
use lemu::{Inspect, OnHart, Scope, Symbols};
use std::{collections::BTreeSet, ops::Range};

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
    pub fn new<C: Inspect>(state: OnHart<C>, symbols: &Symbols) -> Self {
        let mut listing = Self::default();
        let names = state.scope(symbols);
        for range in symbols.code() {
            // Data between functions must not shift the ones after it.
            let mut starts = symbols.functions().map(|f| f.addr).peekable();
            let mut addr = range.start;
            while addr < range.end {
                while starts.next_if(|&start| start <= addr).is_some() {}
                let Some(len) = instruction_len(state, addr) else {
                    break;
                };
                listing.push(addr, &names);
                let next = addr + u64::from(len);
                addr = starts.peek().map_or(next, |&start| next.min(start));
            }
        }
        listing
    }

    fn push<C: Inspect>(&mut self, addr: u64, names: &Scope<C>) {
        if names.function_at(addr).is_some_and(|f| f.addr == addr) {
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

    /// Whether the rows from `addr` on are the instructions that are there now.
    /// Programs also execute what they were not declared to contain, and one
    /// address can be different code in every process.
    pub fn fits<C: Inspect>(&self, addr: u64, state: OnHart<C>, symbols: &Symbols) -> bool {
        let (found, end) = Self::found(addr, state, symbols);
        let rows = &self.rows[self.between(addr, end)];
        // Only declared code may end earlier.
        let declared = symbols.code().iter().any(|range| range.contains(&addr));
        let complete = rows.len() == found.rows.len() || declared;
        found.rows.is_empty() || (!rows.is_empty() && complete && found.rows.starts_with(rows))
    }

    /// Replaces the rows from `addr` on by the instructions that are there now.
    pub fn include<C: Inspect>(&mut self, addr: u64, state: OnHart<C>, symbols: &Symbols) {
        let (found, end) = Self::found(addr, state, symbols);
        let old = self.between(addr, end);
        self.rows.splice(old, found.rows);
    }

    fn between(&self, start: u64, end: u64) -> Range<usize> {
        let index = |addr| self.rows.partition_point(|row| row.addr < addr);
        index(start)..index(end)
    }

    /// Some instructions from `addr` on, and where they end.
    fn found<C: Inspect>(addr: u64, state: OnHart<C>, symbols: &Symbols) -> (Self, u64) {
        let mut found = Self::default();
        let names = state.scope(symbols);
        // As in the whole listing, a function begins where it says.
        let reach = addr..addr.saturating_add(4 * FOUND as u64);
        let programs = names.programs().map(|program| program.symbols());
        let starts: BTreeSet<u64> = std::iter::once(symbols)
            .chain(programs)
            .flat_map(Symbols::functions)
            .map(|function| function.addr)
            .filter(|start| reach.contains(start) && names.function_at(*start).is_some())
            .collect();
        let mut at = addr;
        for _ in 0..FOUND {
            let Some(len) = instruction_len(state, at) else {
                break;
            };
            found.push(at, &names);
            let next = at.saturating_add(len.into());
            let start = starts.range(at + 1..).next();
            at = start.map_or(next, |&start| next.min(start));
        }
        (found, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::riscv::Machine;
    use lemu::{Program, Symbol, SymbolKind};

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
        let listing = Listing::new(OnHart::next(&state), &symbols);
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
        let mut listing = Listing::new(OnHart::next(&state), &symbols);
        assert!(listing.rows().is_empty());
        let mut include = |addr| {
            let fitted = listing.fits(addr, OnHart::next(&state), &symbols);
            listing.include(addr, OnHart::next(&state), &symbols);
            assert!(listing.fits(addr, OnHart::next(&state), &symbols));
            (fitted, addrs(&listing))
        };
        let (fitted, rows) = include(BASE + 8);
        assert!(!fitted);
        assert_eq!(rows.len(), FOUND);
        // Jumping before it joins what is there, and into the middle of an
        // instruction replaces it.
        let (fitted, rows) = include(BASE);
        assert!(!fitted);
        assert_eq!(rows[..5], [0, 4, 8, 10, 12]);
        let (fitted, rows) = include(BASE + 2);
        assert!(!fitted);
        assert_eq!(rows[..4], [0, 2, 4, 8]);
        assert!(include(BASE + 4).0);
        assert!(listing.fits(0x10, OnHart::next(&state), &symbols));
    }

    #[test]
    fn other_code_at_the_same_address_has_other_rows() {
        // nop, nop; and in another process c.nop, nop, c.nop
        let one = state(&[0x0013, 0, 0x0013, 0]);
        let other = state(&[0x0001, 0x0013, 0, 0x0001]);
        let symbols = Symbols::default();
        let mut listing = Listing::default();
        listing.include(BASE, OnHart::next(&one), &symbols);
        assert_eq!(addrs(&listing)[..3], [0, 4, 8]);
        assert!(!listing.fits(BASE, OnHart::next(&other), &symbols));
        listing.include(BASE, OnHart::next(&other), &symbols);
        assert_eq!(addrs(&listing)[..4], [0, 2, 6, 8]);
    }

    #[test]
    fn undeclared_code_goes_on_below_the_place_where_it_is() {
        let state = state(&[0x0001; 200]);
        let symbols = Symbols::default();
        let mut listing = Listing::default();
        listing.include(BASE, OnHart::next(&state), &symbols);
        let last = BASE + 2 * (FOUND as u64 - 1);
        assert_eq!(listing.find(last), Some(FOUND - 1));
        assert!(!listing.fits(last, OnHart::next(&state), &symbols));
        listing.include(last, OnHart::next(&state), &symbols);
        assert!(listing.fits(last, OnHart::next(&state), &symbols));
        assert!(listing.find(last + 2 * (FOUND as u64 - 1)).is_some());
    }

    #[test]
    fn declared_code_is_not_continued_beyond_its_end() {
        let state = state(&[0x0013, 0, 0x0013, 0, 0x0013, 0]);
        let code = std::iter::once(BASE..BASE + 8).collect();
        let symbols = Symbols::new([function(BASE)], code);
        let listing = Listing::new(OnHart::next(&state), &symbols);
        assert!(listing.fits(BASE, OnHart::next(&state), &symbols));
        assert!(listing.fits(BASE + 4, OnHart::next(&state), &symbols));
        assert!(!listing.fits(BASE + 8, OnHart::next(&state), &symbols));
    }
}
