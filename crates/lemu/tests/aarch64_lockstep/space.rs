//! Where a random program is in virtual memory: random page tables that map all of
//! it several times.

use crate::{
    Model,
    program::{BASE, CODE, CODE_SIZE, DATA, DATA_SIZE, SIZE, TABLES},
    random::Random,
};

const PAGE: u64 = 0x1000;
/// Memory that neither machine has, within 32 bits.
pub const ABSENT: std::ops::Range<u64> = 0x4800_0000..0x40_0000_0000;

// Bits of an entry.
const VALID: u64 = 1;
/// A page at the last level, and a table elsewhere. A block does not have it.
const NO_BLOCK: u64 = 1 << 1;
const ACCESSED: u64 = 1 << 10;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
/// What an entry for a table forbids for all below.
const RESTRICTIONS: u64 = 0xf << 59;
/// Bits that no entry for a table gives a meaning, or only in Secure state.
const UNUSED_IN_TABLE: u64 = 1 << 63 | 0x7f << 52 | 0x3ff << 2;
/// The same for a page. The non-global bit is one of them, because no translation is
/// older than the last change.
const UNUSED_IN_LEAF: u64 = 0x1ff << 55 | 1 << 11 | 1 << 5;
const ADDRESS: u64 = 0xffff_ffff_f000;

/// `AP[2:1]` of an entry: read-only, and for EL0, too.
const fn rights(value: u64) -> u64 {
    value << 6
}
const FOR_EL1: u64 = rights(0);
const FOR_ALL: u64 = rights(1);
const READ_ONLY_FOR_ALL: u64 = rights(3);

/// Bits of an address below the index into a table of a level.
fn shift(level: u32) -> u32 {
    12 + 9 * (3 - level)
}

/// The level of the first table for addresses with so many bits.
fn first_level(bits: u32) -> u32 {
    3 - (bits - 1 - 12) / 9
}

/// An entry that programs may change.
struct Entry {
    /// Its place in the program.
    at: u64,
    level: u32,
    value: u64,
    /// Whether programs often need it: it is not for the page tables themselves.
    is_used: bool,
}

struct Tables {
    model: Model,
    /// The bits of an address in each half, at the start.
    bits: [u32; 2],
    /// `TCR_EL1.IPS`.
    physical: u64,
    /// Good values for `TTBR0_EL1`, and any for `TTBR1_EL1`.
    roots: [Vec<u64>; 2],
    entries: Vec<Entry>,
    /// Places in the program and what it writes there.
    changes: Vec<(u64, u64)>,
}

/// The addresses that a program has.
pub struct Space {
    /// Where the first byte of the program is, or should be. The first one is the
    /// physical address.
    windows: Vec<u64>,
    /// `None` if nothing is translated.
    tables: Option<Tables>,
}

impl Space {
    /// The space of a program without page tables.
    pub fn physical() -> Self {
        Self {
            windows: vec![BASE],
            tables: None,
        }
    }

    pub fn is_translated(&self) -> bool {
        self.tables.is_some()
    }

    fn window(&self, random: &mut Random) -> u64 {
        // The physical address works most of the time.
        match random.one_in(3) {
            true => BASE,
            false => random.pick(&self.windows),
        }
    }

    pub fn some_code(&self, random: &mut Random) -> u64 {
        self.window(random) + CODE + (random.below(CODE_SIZE - 0x100) & !3)
    }

    /// An address for the stack pointer, or for other data.
    pub fn some_data(&self, random: &mut Random) -> u64 {
        self.window(random) + DATA + 0x400 + (random.below(DATA_SIZE - 0x800) & !15)
    }

    /// One near the end of a page, or where the page tables are, which EL0 may not even
    /// load, or with a top byte that may not be part of it.
    pub fn odd_data(&self, random: &mut Random) -> u64 {
        let addr = match random.below(16) {
            0..=3 => self.window(random) + DATA + PAGE - random.below(48),
            4 => self.window(random) + TABLES + (random.below(PAGE) & !15),
            _ => self.some_data(random),
        };
        self.tagged(random, addr)
    }

    /// One near the end of the data. The page behind it is not mapped, where pages are.
    pub fn last_data(&self, random: &mut Random) -> u64 {
        let addr = self.window(random) + DATA + DATA_SIZE - 1 - random.below(63);
        self.tagged(random, addr)
    }

    pub fn tagged(&self, random: &mut Random, addr: u64) -> u64 {
        match random.one_in(8) {
            true => addr << 8 >> 8 | random.next() << 56,
            false => addr,
        }
    }

    /// Whether handlers for exceptions can be there.
    pub fn has_vectors(&self, value: u64) -> bool {
        self.windows.iter().any(|window| {
            let offset = value.wrapping_sub(window + CODE);
            offset < CODE_SIZE && offset.is_multiple_of(0x800)
        })
    }

    pub fn vectors(&self, random: &mut Random) -> u64 {
        // Without handlers little of a program can be compared.
        let window = match random.one_in(4) {
            true => self.window(random),
            false => BASE,
        };
        window + CODE + 0x800 * random.below(CODE_SIZE / 0x800)
    }

    /// Whether a value for `TTBR0_EL1` or `TTBR1_EL1` is one of a program with tables.
    pub fn has_root(&self, value: u64) -> bool {
        let is_known = |tables: &Tables| {
            let mut roots = tables.roots.iter().flatten();
            roots.any(|root| root << 16 == value << 16)
        };
        value.is_multiple_of(2) && self.tables.as_ref().is_none_or(is_known)
    }

    /// Whether a value for `TCR_EL1` has only sizes and granules that every machine
    /// has.
    pub fn has_sizes(&self, value: u64) -> bool {
        let is_known = |shift: u32| (16..=39).contains(&(value >> shift & 0x3f));
        let granules = value >> 14 & 3 == 0 && value >> 30 & 3 == 0b10;
        !self.is_translated() || is_known(0) && is_known(16) && granules
    }

    /// The bits M and WXN of `SCTLR_EL1`.
    pub fn translation_bits(&self, random: &mut Random) -> u64 {
        let on = self.is_translated() && !random.one_in(16);
        let wxn = !self.is_translated() && random.one_in(2) || random.one_in(6);
        u64::from(on) | u64::from(wxn) << 19
    }

    /// A value for `TTBR0_EL1` or `TTBR1_EL1`, if there are tables.
    pub fn root(&self, half: usize, random: &mut Random) -> Option<u64> {
        let tables = self.tables.as_ref()?;
        // An address space has a number of its own, without any effect here.
        Some(random.pick(&tables.roots[half]) | random.next() << 48)
    }

    /// A value for `TCR_EL1`. The physical address stays good, but for few of them.
    pub fn sizes(&self, random: &mut Random) -> Option<u64> {
        let tables = self.tables.as_ref()?;
        let level = tables.bits.map(first_level);
        // The first level stays the same, so that the tables fit.
        let lower = random.pick(
            &(31..=48)
                .filter(|&b| first_level(b) == level[0])
                .collect::<Vec<_>>(),
        );
        let upper = (25..=tables.bits[1]).filter(|&bits| first_level(bits) == level[1]);
        let upper = match random.one_in(4) {
            true => random.pick(&upper.collect::<Vec<_>>()),
            false => tables.bits[1],
        };
        let disabled = u64::from(random.one_in(48)) << 7 | u64::from(random.one_in(16)) << 23;
        Some(tables.sizes([lower, upper], random) | disabled)
    }

    /// One for the start of the program, where all sizes are as the tables have them.
    pub fn first_sizes(&self, random: &mut Random) -> Option<u64> {
        let tables = self.tables.as_ref()?;
        Some(tables.sizes(tables.bits, random))
    }

    /// A value for `MAIR_EL1`. The first kind of memory is always Normal.
    pub fn kinds(&self, random: &mut Random) -> u64 {
        let normal = [0xff, 0x44, 0xbb, 0x4f, 0xf4, 0xaa, 0x77];
        let device = [0x00, 0x04, 0x08, 0x0c];
        let mut kinds = [0; 8];
        for (i, kind) in kinds.iter_mut().enumerate() {
            *kind = match i > 0 && random.one_in(2) {
                true => random.pick(&device),
                false => random.pick(&normal),
            };
        }
        u64::from_le_bytes(kinds)
    }

    /// A virtual address of some entry, and another value for it.
    pub fn change(&mut self, random: &mut Random) -> Option<(u64, u64)> {
        let window = self.window(random);
        let tables = self.tables.as_mut()?;
        let entry = &tables.entries[some_entry(&tables.entries, random)?];
        let &Entry {
            at, level, value, ..
        } = entry;
        let value = match random.below(4) {
            0 => value,
            1 => damaged(random, value, level, tables.physical),
            2 if level == 3 || value & NO_BLOCK == 0 => {
                value & !(3 << 6 | 7 << 2) | leaf_bits(random)
            }
            _ => value ^ random.next() & RESTRICTIONS,
        };
        tables.changes.push((at, value));
        Some((window + at, value))
    }

    /// Whether an entry is meant to get this value. One that is there by accident
    /// could say that a table is anywhere.
    pub fn has_change(&self, at: u64, value: u64) -> bool {
        let tables = self.tables.as_ref();
        tables.is_none_or(|tables| tables.changes.contains(&(at, value)))
    }
}

impl Tables {
    fn sizes(&self, bits: [u32; 2], random: &mut Random) -> u64 {
        // TBI1, TBI0, AS, and for each half A1, SH, ORGN and IRGN.
        let free = random.next() & (0x7 << 36 | 0x3f40_3f00);
        let physical = match self.model {
            Model::A57 => self.physical,
            // Its physical addresses have 40 bits, too, so that more is the same.
            Model::A76 if self.physical == 2 => 2 + random.below(4),
            Model::A76 => self.physical,
        };
        // Only the second half has another number for a granule of 4 KiB.
        let granules = 0b10 << 30;
        let [lower, upper] = bits.map(|bits| u64::from(64 - bits));
        free | physical << 32 | granules | upper << 16 | lower
    }
}

/// Which entry to change. There are few of the first levels, but they should be
/// changed nearly as often as the others.
fn some_entry(entries: &[Entry], random: &mut Random) -> Option<usize> {
    let level = random.pick(&[0, 1, 2, 3, 3]);
    let mut all = (0..entries.len()).collect::<Vec<_>>();
    all.retain(|&index| entries[index].is_used && entries[index].level == level);
    match (all.is_empty(), entries.is_empty()) {
        (_, true) => None,
        (true, _) => Some(random.below(entries.len() as u64) as usize),
        _ => Some(random.pick(&all)),
    }
}

/// Rights and kind of a page, without any plan.
fn leaf_bits(random: &mut Random) -> u64 {
    let never = random.next() & (PXN | UXN);
    rights(random.below(4)) | never | random.below(8) << 2
}

/// An entry with something wrong.
fn damaged(random: &mut Random, entry: u64, level: u32, physical: u64) -> u64 {
    let is_leaf = level == 3 || entry & NO_BLOCK == 0;
    let absent =
        ABSENT.start + (random.below(0x1000_0000) >> shift(level).min(21) << shift(level).min(21));
    match random.below(4) {
        // There is no block at the first and at the last level.
        0 if matches!(level, 0 | 3) && random.one_in(2) => entry & !NO_BLOCK,
        0 => entry & !VALID,
        1 | 2 => {
            let bits = 32 + 4 * physical;
            entry | 1 << (bits + random.below(48 - bits))
        }
        _ if is_leaf && random.one_in(2) => entry & !ACCESSED,
        // A block of 1 GiB begins at a multiple of that.
        _ if is_leaf && level == 1 => entry & !ADDRESS | 0x8000_0000,
        _ => entry & !ADDRESS | absent,
    }
}

/// Makes page tables in the image of a program.
struct Builder<'a> {
    random: &'a mut Random,
    image: &'a mut [u8],
    /// Places of the tables of each level.
    tables: [Vec<u64>; 4],
    /// The entries behind the physical address, which stay as they are.
    kept: Vec<u64>,
    entries: Vec<Entry>,
}

impl Builder<'_> {
    fn entry(&self, at: u64) -> u64 {
        let at = at as usize;
        u64::from_le_bytes(self.image[at..at + 8].try_into().unwrap())
    }

    fn put(&mut self, at: u64, level: u32, value: u64, keep: bool) {
        let program = BASE + CODE..BASE + DATA + DATA_SIZE;
        let is_used = level < 3 || program.contains(&(value & ADDRESS));
        self.image[at as usize..at as usize + 8].copy_from_slice(&value.to_le_bytes());
        match keep {
            true => self.kept.push(at),
            false => self.entries.push(Entry {
                at,
                level,
                value,
                is_used,
            }),
        }
    }

    /// An empty table, if there is room.
    fn table(&mut self, level: u32) -> Option<u64> {
        let count = self.tables.iter().map(Vec::len).sum::<usize>() as u64;
        let at = TABLES + count * PAGE;
        (at < SIZE as u64).then(|| {
            self.tables[level as usize].push(at);
            at
        })
    }

    /// An entry for a table of the next level.
    fn link(&mut self, table: u64, keep: bool) -> u64 {
        let random = &mut *self.random;
        let restricts = !keep && random.one_in(5);
        let restrictions = if restricts { RESTRICTIONS } else { 0 };
        let free = random.next() & (UNUSED_IN_TABLE | restrictions);
        (BASE + table) | free | NO_BLOCK | VALID
    }

    /// An entry for the memory at `phys`, with these rights. `keep` says that it
    /// has to be good.
    fn leaf(&mut self, level: u32, phys: u64, usual: u64, keep: bool) -> u64 {
        let random = &mut *self.random;
        let block = if level == 3 { NO_BLOCK } else { 0 };
        let shareability = random.pick(&[0, 2, 3]) << 8;
        let free = random.next() & UNUSED_IN_LEAF;
        let accessed = if keep || !random.one_in(16) {
            ACCESSED
        } else {
            0
        };
        let rights = match keep || !random.one_in(4) {
            true => usual,
            false => leaf_bits(random),
        };
        phys | block | shareability | free | accessed | rights | VALID
    }

    /// Maps the program from `virt` on by entries of the level `last`.
    fn map(&mut self, root: u64, first: u32, virt: u64, last: u32, keep: bool) {
        let mut table = root;
        for level in first..last {
            let at = table + 8 * (virt >> shift(level) & 511);
            let entry = self.entry(at);
            table = if entry & 3 == 3 {
                if keep && !self.kept.contains(&at) {
                    self.kept.push(at);
                }
                (entry & ADDRESS).wrapping_sub(BASE)
            } else if entry != 0 {
                return;
            } else {
                let others = &self.tables[level as usize + 1];
                let shared = match !keep && !others.is_empty() && self.random.one_in(4) {
                    true => Some(self.random.pick(others)),
                    false => None,
                };
                let Some(next) = shared.or_else(|| self.table(level + 1)) else {
                    return;
                };
                let entry = self.link(next, keep);
                self.put(at, level, entry, keep);
                next
            };
        }
        let mut at = table + 8 * (virt >> shift(last) & 511);
        if last < 3 {
            if self.entry(at) == 0 {
                // Everything has the same rights. EL1 executes nothing that EL0 can
                // write.
                let usual = match keep || self.random.one_in(2) {
                    true => self.random.pick(&[FOR_EL1, READ_ONLY_FOR_ALL]),
                    false => FOR_ALL,
                };
                let phys = BASE >> shift(last) << shift(last);
                let entry = self.leaf(last, phys, usual, keep);
                self.put(at, last, entry, keep);
            }
            return;
        }
        // Neighbours need not be neighbours in RAM.
        let swapped = self.random.one_in(2);
        for page in (0..SIZE as u64).step_by(PAGE as usize) {
            let mut phys = page;
            let usual = match page {
                0 => READ_ONLY_FOR_ALL,
                _ if page < DATA && self.random.one_in(3) => FOR_EL1,
                _ if page < DATA => READ_ONLY_FOR_ALL,
                _ if page < DATA + DATA_SIZE => {
                    if swapped {
                        phys = 2 * DATA + PAGE - page;
                    }
                    FOR_ALL | self.random.next() & (PXN | UXN)
                }
                // Behind the data is nothing.
                _ if page < TABLES => {
                    at += 8;
                    continue;
                }
                _ => FOR_EL1 | self.random.next() & (PXN | UXN),
            };
            if self.entry(at) == 0 {
                let entry = self.leaf(3, BASE + phys, usual, keep);
                self.put(at, 3, entry, keep);
            }
            at += 8;
        }
    }

    /// A virtual address for the program, whose translation ends at some level.
    fn some_window(&mut self, upper: bool, bits: u32) -> (u64, u32) {
        let random = &mut *self.random;
        let first = first_level(bits);
        let last = random.pick(&[3, 3, 2, first.max(1)]);
        let mut virt = if upper { u64::MAX << bits } else { 0 };
        for level in first..=last {
            let count = 1u64 << (bits - shift(level)).min(9);
            let index = match random.below(4) {
                0 => random.below(4),
                1 => (count - 1).wrapping_sub(random.below(3)),
                _ => random.next(),
            };
            let index = index % count;
            // All of the program has to be behind one table.
            let index = if level == 3 {
                index.min(511 - SIZE as u64 / PAGE)
            } else {
                index
            };
            virt |= index << shift(level);
        }
        // Where the program is in a block.
        (virt | (BASE % (1 << shift(last))), last)
    }
}

/// Fills the tables in the image of a program.
pub fn translated(model: Model, random: &mut Random, image: &mut [u8]) -> Space {
    let mut builder = Builder {
        random,
        image,
        tables: Default::default(),
        kept: vec![],
        entries: vec![],
    };
    // The physical address has 31 bits.
    let bits = [
        31 + builder.random.below(18) as u32,
        25 + builder.random.below(24) as u32,
    ];
    let first = bits.map(first_level);
    let physical = builder.random.below(3);
    let mut windows = vec![BASE];
    let lower = builder.table(first[0]).unwrap();
    let last = builder.random.pick(&[3, 3, 3, 2, 1]);
    builder.map(lower, first[0], BASE, last, true);

    let page = builder.table(first[1]).unwrap();
    // A table for fewer addresses may begin elsewhere in a page.
    let len = 8u64 << (bits[1] - shift(first[1]));
    let upper = page + (builder.random.below(PAGE) & !(len.max(64) - 1));
    for _ in 0..8 {
        let half = builder.random.below(2) as usize;
        let (virt, last) = builder.some_window(half == 1, bits[half]);
        let within = virt & ((1 << bits[half]) - 1);
        builder.map([lower, upper][half], first[half], within, last, false);
        windows.push(virt);
    }
    // Another first table, which has less.
    let other = builder.table(first[0]).inspect(|&other| {
        for offset in (0..PAGE).step_by(8) {
            let (entry, is_kept) = (
                builder.entry(lower + offset),
                builder.kept.contains(&(lower + offset)),
            );
            if entry != 0 && (is_kept || builder.random.one_in(2)) {
                builder.put(other + offset, first[0], entry, is_kept);
            }
        }
    });

    for _ in 0..6 {
        let Some(index) = some_entry(&builder.entries, builder.random) else {
            break;
        };
        let Entry { at, level, .. } = builder.entries[index];
        let value = damaged(builder.random, builder.entry(at), level, physical);
        builder.image[at as usize..at as usize + 8].copy_from_slice(&value.to_le_bytes());
    }
    let too_long = 1 << (32 + 4 * physical + builder.random.below(16 - 4 * physical));
    let mut roots = [vec![BASE + lower], vec![BASE + upper; 6]];
    roots[0].extend(other.map(|other| BASE + other));
    roots[1].extend([(BASE + upper) | too_long, ABSENT.start + upper]);
    Space {
        tables: Some(Tables {
            model,
            bits,
            physical,
            roots,
            entries: builder.entries,
            changes: vec![],
        }),
        windows,
    }
}
