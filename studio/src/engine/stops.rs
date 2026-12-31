//! Where machines stop, also in programs that share their addresses.

use lemu::{Computer, OnHart, Symbols, history::Breakpoints};
use std::collections::{BTreeMap, BTreeSet};

/// Breakpoints and watches. A breakpoint may belong to programs that an
/// operating system runs, and then it counts in their processes only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stops {
    pub places: Breakpoints,
    /// By address, the names of the programs in `symbols`. An address that is
    /// not here counts everywhere.
    pub owners: BTreeMap<u64, BTreeSet<String>>,
}

impl From<Breakpoints> for Stops {
    fn from(places: Breakpoints) -> Self {
        let owners = BTreeMap::new();
        Self { places, owners }
    }
}

impl Stops {
    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// Adds or removes a breakpoint, of one program if it has an `owner`.
    pub fn toggle(&mut self, addr: u64, owner: Option<&str>) {
        let known = self.places.code.contains(&addr);
        let Some(owner) = owner else {
            self.owners.remove(&addr);
            if known {
                self.places.code.remove(&addr);
            } else {
                self.places.code.insert(addr);
            }
            return;
        };
        if known && !self.owners.contains_key(&addr) {
            // It counted in this program, among all others.
            self.places.code.remove(&addr);
            return;
        }
        let owners = self.owners.entry(addr).or_default();
        if !owners.remove(owner) {
            owners.insert(owner.into());
        }
        if owners.is_empty() {
            self.owners.remove(&addr);
            self.places.code.remove(&addr);
        } else {
            self.places.code.insert(addr);
        }
    }

    /// Whether there is a breakpoint at `addr` that counts in the process that
    /// the hart is in.
    pub fn stops_at<C: Computer>(&self, addr: u64, machine: OnHart<C>, symbols: &Symbols) -> bool {
        if !self.places.code.contains(&addr) {
            return false;
        }
        let Some(owners) = self.owners.get(&addr) else {
            return true;
        };
        let programs = symbols.programs().iter();
        programs
            .filter(|program| owners.contains(program.name()))
            .any(|program| program.is_in(&*machine, machine.hart()))
    }

    /// Whether a breakpoint that the hart arrived at is one of another process.
    pub fn is_foreign<C: Computer>(&self, machine: OnHart<C>, symbols: &Symbols) -> bool {
        let pc = machine.pc();
        self.places.code.contains(&pc) && !self.stops_at(pc, machine, symbols)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_breakpoint_goes_with_its_last_owner() {
        let mut stops = Stops::default();
        stops.toggle(8, Some("sh"));
        stops.toggle(8, Some("ls"));
        stops.toggle(8, Some("sh"));
        assert_eq!(stops.owners[&8], ["ls".to_owned()].into());
        stops.toggle(8, Some("ls"));
        assert_eq!(stops, Stops::default());

        stops.toggle(8, None);
        stops.toggle(8, Some("sh"));
        assert_eq!(stops, Stops::default());
        stops.toggle(8, Some("sh"));
        stops.toggle(8, None);
        assert_eq!(stops, Stops::default());
    }
}
