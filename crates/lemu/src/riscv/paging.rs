//! Virtual addresses, by the page tables of Sv32 and Sv39.
//!
//! Everything here behaves as if each access walked the tables. What the
//! interpreter remembers of earlier walks is its own business, see
//! [`cache`](super::cache).

use super::{
    Machine, Xlen,
    csr::{MACHINE, MPP, MPRV, MXR, SUM, SUPERVISOR, USER},
    hart::HartState,
    pmp::Use,
};

/// Bits of a page table entry.
const VALID: u64 = 1;
const READ: u64 = 1 << 1;
const WRITE: u64 = 1 << 2;
const EXECUTE: u64 = 1 << 3;
const FOR_USER: u64 = 1 << 4;
const ACCESSED: u64 = 1 << 6;
const DIRTY: u64 = 1 << 7;

/// The bits of `mstatus` that a [`Mode`] depends on.
pub(super) const MODE_BITS: u64 = MPRV | MPP | SUM | MXR;

/// Everything besides the tables that decides what an address means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Mode {
    /// Zero if addresses are physical.
    pub satp: u64,
    pub level: u8,
    /// Supervisor mode may use the memory of user mode.
    pub sum: bool,
    /// Executable pages are readable.
    pub mxr: bool,
    /// Whether a page has to be marked as used. Not for somebody who only looks
    /// at what is there.
    pub marks: bool,
}

/// How the bits of an address and of the tables are divided.
struct Scheme {
    levels: u32,
    /// Bits that select an entry in one table.
    index: u32,
    /// Bytes of an entry.
    entry: u8,
}

const SV32: Scheme = Scheme {
    levels: 2,
    index: 10,
    entry: 4,
};
const SV39: Scheme = Scheme {
    levels: 3,
    index: 9,
    entry: 8,
};

/// A successful walk through the page tables.
#[derive(Default)]
pub(super) struct Walk {
    pub phys: u64,
    /// Places in RAM of the entries that it used.
    pub entries: [Option<usize>; 3],
    /// The last entry has to change, because the page is accessed or written
    /// for the first time: its address, place and new value.
    pub update: Option<(u64, usize, u64)>,
}

impl Machine {
    /// How instructions are fetched.
    pub(super) fn fetch_mode(&self, hart: &HartState) -> Mode {
        self.mode(hart, hart.privilege, false)
    }

    /// How data is accessed.
    pub(super) fn data_mode(&self, hart: &HartState) -> Mode {
        let mstatus = hart.csrs.mstatus;
        let level = match mstatus & MPRV {
            0 => hart.privilege,
            _ => ((mstatus & MPP) >> 11) as u8,
        };
        self.mode(hart, level, true)
    }

    pub(super) fn mode(&self, hart: &HartState, level: u8, data: bool) -> Mode {
        let mstatus = hart.csrs.mstatus;
        let satp = hart.csrs.satp;
        let (on, table) = match self.xlen {
            Xlen::Rv32 => (satp >> 31 != 0, satp & 0x3f_ffff),
            Xlen::Rv64 => (satp >> 60 != 0, satp & 0xfff_ffff_ffff),
        };
        let paged = on && level != MACHINE;
        Mode {
            // The address space identifier has no effect.
            satp: if paged { 1 << 63 | table } else { 0 },
            level,
            sum: paged && data && level == SUPERVISOR && mstatus & SUM != 0,
            mxr: paged && data && mstatus & MXR != 0,
            marks: true,
        }
    }

    /// Bytes of a page table entry.
    pub(super) fn entry_size(&self) -> u8 {
        self.scheme().entry
    }

    fn scheme(&self) -> &'static Scheme {
        match self.xlen {
            Xlen::Rv32 => &SV32,
            Xlen::Rv64 => &SV39,
        }
    }

    /// The physical address that `virt` stands for, or the exception. Protected
    /// memory counts for the tables but not for the final address.
    pub(super) fn walk(
        &self,
        hart: &HartState,
        virt: u64,
        usage: Use,
        mode: Mode,
    ) -> Result<Walk, u64> {
        if mode.satp == 0 {
            return Ok(Walk {
                phys: virt,
                ..Walk::default()
            });
        }
        let scheme = self.scheme();
        let fault = Err(usage.page_fault());
        if self.xlen == Xlen::Rv64 {
            // The unused upper bits repeat the last used one.
            let unused = 64 - (12 + scheme.levels * scheme.index);
            if (virt as i64) << unused >> unused != virt as i64 {
                return fault;
            }
        }
        let mut walk = Walk::default();
        let mut table = (mode.satp & !(1 << 63)) << 12;
        for level in (0..scheme.levels).rev() {
            let shift = 12 + level * scheme.index;
            let index = virt >> shift & ((1 << scheme.index) - 1);
            let size = u64::from(scheme.entry);
            let addr = table + index * size;
            let readable = hart.csrs.pmp.allows(addr, size, Use::Load, SUPERVISOR);
            let Some(place) = self.ram.offset(addr, size as usize).filter(|_| readable) else {
                return Err(usage.access_fault());
            };
            let mut bytes = [0; 8];
            self.ram.read(place, &mut bytes[..scheme.entry.into()]);
            let entry = u64::from_le_bytes(bytes);
            walk.entries[level as usize] = Some(place);

            // Extensions that we do not have use the top ten bits on RV64.
            let reserved = entry >> 54 != 0;
            if entry & VALID == 0 || entry & (READ | WRITE) == WRITE || reserved {
                return fault;
            }
            let page = entry >> 10 << 12;
            if entry & (READ | EXECUTE) == 0 {
                if entry & (FOR_USER | ACCESSED | DIRTY) != 0 {
                    return fault;
                }
                table = page;
                continue;
            }
            let within = (1u64 << shift) - 1;
            // A large page begins at a multiple of its size.
            if page & within != 0 || !permits(entry, usage, mode) {
                return fault;
            }
            let mut marked = entry | ACCESSED;
            if usage == Use::Store {
                marked |= DIRTY;
            }
            if mode.marks && marked != entry {
                if !hart.csrs.marks_pages() {
                    return fault;
                }
                if !hart.csrs.pmp.allows(addr, size, Use::Store, SUPERVISOR) {
                    return Err(usage.access_fault());
                }
                walk.update = Some((addr, place, marked));
            }
            walk.phys = page | virt & within;
            return Ok(walk);
        }
        fault
    }
}

fn permits(entry: u64, usage: Use, mode: Mode) -> bool {
    let for_user = entry & FOR_USER != 0;
    let level = match mode.level {
        USER => for_user,
        _ => !for_user || mode.sum && usage != Use::Fetch,
    };
    let right = match usage {
        Use::Fetch => EXECUTE,
        Use::Load if mode.mxr => READ | EXECUTE,
        Use::Load => READ,
        Use::Store => WRITE,
    };
    level && entry & right != 0
}
