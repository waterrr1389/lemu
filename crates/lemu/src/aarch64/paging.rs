//! Virtual addresses, by the tables of stage 1 with a granule of 4 KiB.
//!
//! Everything here behaves as if each access walked the tables. What the
//! interpreter remembers of earlier walks is its own business, see
//! [`cache`](super::cache).

use super::{
    Machine,
    machine::{Core, PHYSICAL_BITS},
    sysreg::{MAIR, SCTLR, SCTLR_M, SCTLR_WXN, TCR, TTBR0, TTBR1},
};

// Why there is an abort: the fault status of ESR_EL1. For most of them the lowest
// two bits are the level of the table entry.
/// The address has more bits than a physical address may have.
pub(super) const ADDRESS_SIZE: u64 = 0b00_0000;
/// There is no translation.
pub(super) const TRANSLATION: u64 = 0b00_0100;
/// The page has not been marked as accessed.
const ACCESS_FLAG: u64 = 0b00_1000;
pub(super) const PERMISSION: u64 = 0b00_1100;
/// Nothing answers at the address.
pub(super) const EXTERNAL: u64 = 0b01_0000;
/// Nothing answers at the address of a table entry.
pub(super) const EXTERNAL_ON_WALK: u64 = 0b01_0100;
/// The address is not a multiple of the size, and has to be.
pub(super) const ALIGNMENT: u64 = 0b10_0001;

// Bits of a table entry.
const VALID: u64 = 1;
/// Another table, or at the last level a page. A block has 0 here.
const TABLE: u64 = 1 << 1;
const ACCESSED: u64 = 1 << 10;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
// The same in an entry for a table, where they hold for all below.
const PXN_TABLE: u64 = 1 << 59;
const UXN_TABLE: u64 = 1 << 60;
const NOT_FOR_EL0: u64 = 1 << 61;
const READ_ONLY: u64 = 1 << 62;
/// The address in an entry, or in `TTBR0_EL1` and `TTBR1_EL1`.
const ADDRESS: u64 = (1 << 48) - 1;

/// `ID_AA64MMFR0_EL1.TGran4` is all there is: bits of an address within a page.
const PAGE_BITS: u32 = 12;
/// Bits of an address that select an entry in one table.
const INDEX_BITS: u32 = 9;
const LAST_LEVEL: u32 = 3;

/// Outer Shareable, as `PAR_EL1.SH` has it.
const OUTER: u8 = 0b10;

/// What an access is, as far as rights go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    Fetch,
    Load,
    Store,
}

/// Everything besides the tables that decides what an address means.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Mode {
    /// Whether there is any translation.
    pub on: bool,
    /// Nobody can execute what they can write.
    wxn: bool,
    tcr: u64,
    /// The tables for the lower and the upper half of all addresses.
    tables: [u64; 2],
    mair: u64,
    /// The exception level whose rights count.
    pub el: u8,
}

/// What an address stands for.
pub(super) struct Leaf {
    pub phys: u64,
    /// The level of the entry that says so.
    level: u64,
    /// The kind of memory, as in a byte of `MAIR_EL1`.
    attributes: u8,
    shareability: u8,
    accessed: bool,
    /// `None` without translation, where everything is allowed.
    rights: Option<Rights>,
    /// Places in RAM of the entries that it was found by.
    pub entries: [Option<usize>; 4],
}

struct Rights {
    /// Whether EL0 may use the page for data.
    el0: bool,
    read_only: bool,
    /// Whether EL0 and EL1 may not execute it.
    never: [bool; 2],
    wxn: bool,
}

impl Rights {
    fn allow(&self, usage: Use, el: u8) -> bool {
        let data = el == 1 || self.el0;
        let writes = data && !self.read_only;
        match usage {
            Use::Load => data,
            Use::Store => writes,
            Use::Fetch => {
                // What EL0 can write, EL1 never executes.
                let from_el0 = el == 1 && self.el0 && !self.read_only;
                let never = self.never[usize::from(el)];
                !(never || from_el0 || self.wxn && writes)
            }
        }
    }
}

impl Leaf {
    /// Device memory, where everything has to be aligned. Values of `MAIR_EL1`
    /// that are reserved are taken for the kind that the upper four bits say.
    pub fn is_device(&self) -> bool {
        self.attributes >> 4 == 0
    }

    /// Whether an exception level may use the page like this, or the fault status.
    pub fn check(&self, usage: Use, el: u8) -> Result<(), u64> {
        match &self.rights {
            Some(rights) if !rights.allow(usage, el) => Err(PERMISSION | self.level),
            _ => Ok(()),
        }
    }

    /// Whether the memory is for programs at EL0. That EL0 could execute it does not
    /// say so if EL1 can, too: not every kernel forbids that for its own.
    pub fn is_for_el0(&self) -> bool {
        self.rights.as_ref().is_some_and(|rights| {
            let [by_el0, by_el1] = [0, 1].map(|el| rights.allow(Use::Fetch, el));
            rights.el0 || by_el0 && !by_el1
        })
    }

    /// The value that `AT` leaves in `PAR_EL1`. Without `SCTLR_EL1.C` no data is
    /// cached.
    pub fn as_par(&self, cached: bool) -> u64 {
        const NOT_CACHED: u8 = 0x44;
        let attributes = match cached || self.is_device() {
            true => self.attributes,
            false => NOT_CACHED,
        };
        let shareability = match self.shareability {
            _ if self.is_device() || attributes == NOT_CACHED => OUTER,
            // It is reserved.
            0b01 => OUTER,
            other => other,
        };
        let page = self.phys & ADDRESS & !0xfff;
        u64::from(attributes) << 56 | page | PAR_ONE | u64::from(shareability) << 7
    }
}

/// The bit of `PAR_EL1` that is always 1.
const PAR_ONE: u64 = 1 << 11;

/// The value that `AT` leaves in `PAR_EL1` for a fault.
pub(super) fn failed_par(status: u64) -> u64 {
    PAR_ONE | status << 1 | 1
}

/// In `TCR_EL1`: whether the top byte of an address is not part of it.
fn is_tagged(tcr: u64, addr: u64) -> bool {
    tcr >> (37 + (addr >> 55 & 1)) & 1 == 1
}

impl Core {
    /// How addresses are translated for an exception level.
    pub(super) fn mode(&self, el: u8) -> Mode {
        let sctlr = self.control::<SCTLR>();
        let on = sctlr & SCTLR_M != 0;
        let if_on = |value| if on { value } else { 0 };
        Mode {
            on,
            wxn: on && sctlr & SCTLR_WXN != 0,
            tcr: self.control::<TCR>(),
            tables: [
                if_on(self.control::<TTBR0>()),
                if_on(self.control::<TTBR1>()),
            ],
            mair: if_on(self.control::<MAIR>()),
            el,
        }
    }

    /// Where a branch goes. A top byte that is not part of the address does not
    /// get into the program counter: `AArch64.BranchAddr`.
    #[inline(always)]
    pub(super) fn branch_target(&self, addr: u64) -> u64 {
        // The bits from 55 on, which are all the same in most addresses.
        if (addr >> 55).wrapping_add(1) & 0x1fe == 0 {
            return addr;
        }
        self.untagged(addr)
    }

    #[cold]
    fn untagged(&self, addr: u64) -> u64 {
        match is_tagged(self.control::<TCR>(), addr) {
            true => ((addr << 8) as i64 >> 8) as u64,
            false => addr,
        }
    }
}

impl Machine {
    /// What an address stands for, whether or not somebody may use it like that.
    /// An error is the fault status.
    pub(super) fn walk(&self, virt: u64, mode: &Mode) -> Result<Leaf, u64> {
        let upper = virt >> 55 & 1 == 1;
        let ignored = if is_tagged(mode.tcr, virt) { 8 } else { 0 };
        let virt = virt << ignored >> ignored;
        if !mode.on {
            if virt >> PHYSICAL_BITS != 0 {
                return Err(ADDRESS_SIZE);
            }
            return Ok(Leaf {
                phys: virt,
                level: 0,
                attributes: 0,
                shareability: OUTER,
                accessed: true,
                rights: None,
                entries: [None; 4],
            });
        }

        // The fields of TCR_EL1 for this half: T0SZ and EPD0, or T1SZ and EPD1.
        let settings = mode.tcr >> if upper { 16 } else { 0 };
        let size = 64 - (settings & 0x3f).clamp(16, 39) as u32;
        // The bits above the size are all like bit 55.
        let same = if upper { u64::MAX >> ignored } else { 0 };
        let disabled = settings >> 7 & 1 == 1;
        if (virt ^ same) >> size != 0 || disabled {
            return Err(TRANSLATION);
        }
        // TCR_EL1.IPS, but no more than the machine has.
        let physical = match mode.tcr >> 32 & 7 {
            0 => 32,
            1 => 36,
            _ => PHYSICAL_BITS,
        };
        let is_too_long = |addr: u64| addr >> physical != 0;

        let shift_at = |level| PAGE_BITS + (LAST_LEVEL - level) * INDEX_BITS;
        let first = LAST_LEVEL - (size - 1 - PAGE_BITS) / INDEX_BITS;
        let first_table = (8 << (size - shift_at(first))) - 1;
        let mut table = mode.tables[usize::from(upper)] & ADDRESS & !first_table;
        if is_too_long(table) {
            return Err(ADDRESS_SIZE);
        }
        let within = virt & ((1 << size) - 1);
        // What the entries for tables forbid.
        let mut forbidden = 0;
        let mut entries = [None; 4];
        for level in first..=LAST_LEVEL {
            let (shift, at_level) = (shift_at(level), u64::from(level));
            let index = within >> shift & ((1 << INDEX_BITS) - 1);
            let place = self.ram.offset(table + index * 8, 8);
            let place = place.ok_or(EXTERNAL_ON_WALK | at_level)?;
            entries[level as usize] = Some(place);
            let entry = u64::from_le_bytes(self.ram.get(place));
            let is_block = entry & TABLE == 0;
            // The first level has no blocks, and the last one nothing else than
            // pages.
            if entry & VALID == 0 || is_block && matches!(level, 0 | LAST_LEVEL) {
                return Err(TRANSLATION | at_level);
            }
            let addr = entry & ADDRESS & !0xfff;
            if !is_block && level < LAST_LEVEL {
                if is_too_long(addr) {
                    return Err(ADDRESS_SIZE | at_level);
                }
                forbidden |= entry;
                table = addr;
                continue;
            }
            let offset = (1 << shift) - 1;
            if is_too_long(addr) {
                return Err(ADDRESS_SIZE | at_level);
            }
            let never = |own, all| entry & own != 0 || forbidden & all != 0;
            // MAIR_EL1 has eight kinds of memory, of which the entry names one.
            let kind = entry >> 2 & 7;
            return Ok(Leaf {
                phys: addr & !offset | within & offset,
                level: at_level,
                attributes: (mode.mair >> (8 * kind)) as u8,
                shareability: (entry >> 8 & 3) as u8,
                accessed: entry & ACCESSED != 0,
                rights: Some(Rights {
                    el0: entry >> 6 & 1 == 1 && forbidden & NOT_FOR_EL0 == 0,
                    read_only: entry >> 7 & 1 == 1 || forbidden & READ_ONLY != 0,
                    never: [never(UXN, UXN_TABLE), never(PXN, PXN_TABLE)],
                    wxn: mode.wxn,
                }),
                entries,
            });
        }
        unreachable!("the last level has no tables")
    }

    /// The same for somebody who is going to use the memory, for which the page
    /// has to be marked as accessed. The machine never does that itself.
    pub(super) fn translate(&self, virt: u64, mode: &Mode) -> Result<Leaf, u64> {
        let leaf = self.walk(virt, mode)?;
        match leaf.accessed {
            true => Ok(leaf),
            false => Err(ACCESS_FLAG | leaf.level),
        }
    }

    /// The physical address for somebody at `mode.el` who uses the memory.
    pub(super) fn physical(&self, virt: u64, usage: Use, mode: &Mode) -> Result<u64, u64> {
        let leaf = self.translate(virt, mode)?;
        leaf.check(usage, mode.el)?;
        Ok(leaf.phys)
    }
}
