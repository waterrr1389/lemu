//! Physical memory protection: which physical addresses each level may use.

use super::csr::MACHINE;

/// What an access is for, and so which right it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Use {
    Fetch,
    Load,
    /// Also the whole of an atomic access.
    Store,
}

impl Use {
    /// The exception if nothing answers at the physical address, or if it is
    /// protected.
    pub fn access_fault(self) -> u64 {
        match self {
            Self::Fetch => 1,
            Self::Load => 5,
            Self::Store => 7,
        }
    }

    /// The exception if the page tables do not allow it.
    pub fn page_fault(self) -> u64 {
        match self {
            Self::Fetch => 12,
            Self::Load => 13,
            Self::Store => 15,
        }
    }
}

const READ: u8 = 1;
const WRITE: u8 = 2;
const EXECUTE: u8 = 4;
const LOCKED: u8 = 0x80;
/// The two bits of the matching mode, and the mode "top of range".
const MODE: u8 = 3 << 3;
const TOR: u8 = 1 << 3;
const NA4: u8 = 2 << 3;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Entry {
    config: u8,
    /// Bits 2 and up of an address.
    addr: u64,
}

/// The entries, first the one that decides first. Without any, all memory is
/// free to use.
#[derive(Clone, PartialEq, Eq, Default)]
pub(super) struct Pmp {
    entries: Vec<Entry>,
    /// What follows from them, since every walk through page tables asks
    /// several times: the first and last address of each active entry, with its
    /// configuration.
    ranges: Vec<(u64, u64, u8)>,
}

impl Pmp {
    pub fn new(entries: u8) -> Self {
        Self {
            entries: vec![Entry::default(); entries.into()],
            ranges: vec![],
        }
    }

    pub fn count(&self) -> u8 {
        self.entries.len() as u8
    }

    /// The entries that a configuration register holds. RV64 has only the even
    /// ones, with twice as many entries.
    fn configured(register: u16, rv32: bool) -> Option<std::ops::Range<usize>> {
        let first = 4 * usize::from(register);
        match rv32 {
            true => Some(first..first + 4),
            false => register.is_multiple_of(2).then_some(first..first + 8),
        }
    }

    pub fn config(&self, register: u16, rv32: bool) -> Option<u64> {
        let range = Self::configured(register, rv32)?;
        if self.entries.is_empty() {
            return None;
        }
        // Entries that could exist but do not are zero.
        let entries = self.entries.get(range).unwrap_or_default();
        let bytes = entries.iter().rev();
        Some(bytes.fold(0, |all, entry| all << 8 | u64::from(entry.config)))
    }

    pub fn set_config(&mut self, register: u16, value: u64, rv32: bool) {
        let entries =
            Self::configured(register, rv32).and_then(|range| self.entries.get_mut(range));
        for (entry, byte) in entries.into_iter().flatten().zip(value.to_le_bytes()) {
            if entry.config & LOCKED == 0 {
                let mut config = byte & !0x60;
                // Writable but not readable is reserved.
                if config & (READ | WRITE) == WRITE {
                    config &= !WRITE;
                }
                entry.config = config;
            }
        }
        self.ranges = self.ranges().collect();
    }

    pub fn address(&self, index: u16) -> Option<u64> {
        let entry = self.entries.get(usize::from(index));
        (!self.entries.is_empty()).then(|| entry.map_or(0, |entry| entry.addr))
    }

    pub fn set_address(&mut self, index: u16, value: u64, rv32: bool) {
        let index = usize::from(index);
        if index >= self.entries.len() {
            return;
        }
        // A locked range also locks where it begins.
        let begins = |next: &Entry| next.config & (LOCKED | MODE) == LOCKED | TOR;
        let locked = self.entries[index].config & LOCKED != 0
            || self.entries.get(index + 1).is_some_and(begins);
        if !locked {
            let bits = if rv32 { 32 } else { 54 };
            self.entries[index].addr = value & ((1 << bits) - 1);
            self.ranges = self.ranges().collect();
        }
    }

    /// First and last address that each active entry is about.
    fn ranges(&self) -> impl Iterator<Item = (u64, u64, u8)> {
        self.entries.iter().enumerate().filter_map(|(i, entry)| {
            let (first, last) = match entry.config & MODE {
                0 => return None,
                TOR => {
                    let start = if i == 0 { 0 } else { self.entries[i - 1].addr };
                    if start >= entry.addr {
                        return None;
                    }
                    (start << 2, (entry.addr << 2) - 1)
                }
                NA4 => (entry.addr << 2, entry.addr << 2 | 3),
                _ => {
                    // The ones at the end give the size.
                    let ones = entry.addr ^ entry.addr.wrapping_add(1);
                    ((entry.addr & !ones) << 2, (entry.addr | ones) << 2 | 3)
                }
            };
            Some((first, last, entry.config))
        })
    }

    /// Whether `level` may use all `size` bytes at `addr`.
    pub fn allows(&self, addr: u64, size: u64, usage: Use, level: u8) -> bool {
        if self.entries.is_empty() {
            return true;
        }
        let end = addr + (size - 1);
        let decides = |&(first, last, _): &(u64, u64, u8)| addr <= last && first <= end;
        let Some((first, last, config)) = self.ranges.iter().copied().find(decides) else {
            return level == MACHINE;
        };
        if addr < first || last < end {
            return false;
        }
        let right = match usage {
            Use::Fetch => EXECUTE,
            Use::Load => READ,
            Use::Store => WRITE,
        };
        config & right != 0 || level == MACHINE && config & LOCKED == 0
    }

    /// Whether the same entry decides about every byte from `addr`.
    pub fn is_uniform(&self, addr: u64, size: u64) -> bool {
        let end = addr + (size - 1);
        let mut ranges = self.ranges.iter().copied();
        // An entry that covers everything hides those after it.
        let first = ranges.find(|&(first, last, _)| addr <= last && first <= end);
        first.is_none_or(|(first, last, _)| first <= addr && end <= last)
    }
}

#[cfg(test)]
mod tests {
    use super::{super::csr::USER, *};

    #[test]
    fn the_first_entry_that_matches_decides() {
        let mut pmp = Pmp::new(16);
        assert!(!pmp.allows(0x8000_0000, 4, Use::Load, USER));
        assert!(pmp.allows(0x8000_0000, 4, Use::Load, MACHINE));
        // 0x80000000 to 0x80000fff cannot be used, everything else can.
        pmp.set_address(0, 0x8000_0000 >> 2 | 0x1ff, false);
        pmp.set_address(1, u64::MAX, false);
        pmp.set_config(0, 0x1f18, false);
        assert_eq!(pmp.config(0, false), Some(0x1f18));
        assert!(!pmp.allows(0x8000_0ffc, 4, Use::Load, USER));
        assert!(!pmp.allows(0x8000_0ffe, 4, Use::Load, USER));
        assert!(pmp.allows(0x8000_1000, 4, Use::Store, USER));
        assert!(pmp.allows(0x8000_0000, 4, Use::Store, MACHINE));
        assert!(pmp.is_uniform(0x8000_0000, 0x1000));
        assert!(!pmp.is_uniform(0x8000_0000, 0x1001));
        // Once locked it holds for machine mode too, and cannot be changed.
        pmp.set_config(0, 0x1f98, false);
        pmp.set_config(0, 0, false);
        pmp.set_address(0, 0, false);
        assert_eq!(pmp.config(0, false), Some(0x98));
        assert!(!pmp.allows(0x8000_0000, 4, Use::Load, MACHINE));
    }

    #[test]
    fn a_range_begins_where_the_entry_before_ends() {
        let mut pmp = Pmp::new(16);
        pmp.set_address(0, 0x1000 >> 2, true);
        pmp.set_address(1, 0x1800 >> 2, true);
        pmp.set_config(0, u64::from(LOCKED | TOR | READ) << 8, true);
        pmp.set_address(0, 0, true);
        assert_eq!(pmp.address(0), Some(0x400));
        assert!(pmp.allows(0x17fc, 4, Use::Load, USER));
        assert!(!pmp.allows(0x17fc, 4, Use::Store, MACHINE));
        assert!(!pmp.allows(0x0ffc, 4, Use::Load, USER));
        assert!(!pmp.is_uniform(0x1000, 0x1000));
    }
}
