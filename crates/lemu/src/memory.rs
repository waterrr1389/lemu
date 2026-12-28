//! Guest RAM that is cheap to copy.
//!
//! A running machine owns the pages it has written since its last snapshot and
//! writes to them directly. Everything older sits in an [`Image`], a tree of
//! pages that any number of machines share and nobody changes.

use std::{ops::Range, sync::Arc};

pub const PAGE: usize = 4096;
/// Pages under one node of the image, 2 MiB of memory.
const FANOUT: usize = 512;

type Page = [u8; PAGE];
type Node = [Option<Arc<Page>>; FANOUT];

/// Memory at one instant. Absent pages read as zero.
#[derive(Clone, Default)]
struct Image(Vec<Option<Arc<Node>>>);

impl Image {
    #[inline]
    fn page(&self, index: usize) -> Option<&Arc<Page>> {
        self.0.get(index / FANOUT)?.as_ref()?[index % FANOUT].as_ref()
    }

    fn set(&mut self, index: usize, page: Arc<Page>) {
        let node = index / FANOUT;
        if self.0.len() <= node {
            self.0.resize(node + 1, None);
        }
        let node = self.0[node].get_or_insert_with(|| Arc::new([const { None }; FANOUT]));
        Arc::make_mut(node)[index % FANOUT] = Some(page);
    }
}

/// Marks a page in [`Ram::slots`] whose writers want to know about it.
const GUARDED: u32 = 1 << 31;

/// In place of a page that is not the machine's own.
pub const NOT_OWN: u32 = u32::MAX;

/// The RAM of a machine: one or several ranges of addresses.
///
/// Bytes are found by their offset, a number that is the same in every copy.
/// Offsets count through all ranges, and agree with addresses about the place
/// within a page.
#[derive(Default)]
pub(crate) struct Ram {
    /// Address, size and first offset of each range.
    ranges: Vec<(u64, u64, usize)>,
    pages: usize,
    image: Image,
    /// For each page its place in `own` plus one, or 0 if it is only in the
    /// image; and whether it is guarded.
    slots: Vec<u32>,
    /// Pages written since the last snapshot. Empty right after one.
    own: Vec<Page>,
    /// The index of each page in `own`.
    owned: Vec<u32>,
}

impl Clone for Ram {
    /// Copies the pages this machine owns. [`Ram::freeze`] first to share them.
    /// The copy has no guards.
    fn clone(&self) -> Self {
        let mut image = self.image.clone();
        for (page, &index) in self.own.iter().zip(&self.owned) {
            image.set(index as usize, Arc::new(*page));
        }
        Self {
            ranges: self.ranges.clone(),
            pages: self.pages,
            image,
            slots: vec![0; self.pages],
            own: vec![],
            owned: vec![],
        }
    }
}

impl PartialEq for Ram {
    fn eq(&self, other: &Self) -> bool {
        self.ranges == other.ranges && self.differing(other).next().is_none()
    }
}

impl Ram {
    /// RAM at the given addresses and sizes.
    pub fn new(ranges: impl IntoIterator<Item = (u64, u64)>) -> Self {
        let mut ram = Self::default();
        for (base, size) in ranges {
            let at = base as usize % PAGE;
            ram.ranges.push((base, size, ram.pages * PAGE + at));
            ram.pages += (at + size as usize).div_ceil(PAGE);
        }
        ram.slots = vec![0; ram.pages];
        ram
    }

    pub fn ranges(&self) -> impl Iterator<Item = Range<u64>> {
        self.ranges.iter().map(|&(base, size, _)| base..base + size)
    }

    /// How many pages there are.
    pub fn pages(&self) -> usize {
        self.pages
    }

    /// Offset of `addr` if `len` bytes from there are all in one range.
    #[inline]
    pub fn offset(&self, addr: u64, len: usize) -> Option<usize> {
        self.ranges.iter().find_map(|&(base, size, first)| {
            let offset = addr.wrapping_sub(base);
            (offset < size && len as u64 <= size - offset).then(|| first + offset as usize)
        })
    }

    /// Whether every byte of a page is RAM.
    pub fn is_whole(&self, page: usize) -> bool {
        self.ranges.iter().any(|&(_, size, first)| {
            first <= page * PAGE && (page + 1) * PAGE <= first + size as usize
        })
    }

    /// The addresses of the RAM in a page.
    fn addresses(&self, page: usize) -> Range<u64> {
        let after = |r: &&(u64, u64, usize)| r.2 / PAGE <= page;
        let range = self.ranges.iter().rfind(after);
        range.map_or(0..0, |&(base, size, first)| {
            let addr = |offset: usize| base + (offset.max(first) - first) as u64;
            addr(page * PAGE)..addr((page + 1) * PAGE).min(base + size)
        })
    }

    #[inline(always)]
    fn page(&self, index: usize) -> Option<&Page> {
        let slot = self.slots[index] & !GUARDED;
        match self.own.get((slot as usize).wrapping_sub(1)) {
            Some(page) => Some(page),
            None => self.image.page(index).map(|page| &**page),
        }
    }

    /// Makes a page this machine's own.
    #[cold]
    fn take(&mut self, index: usize) -> &mut Page {
        if self.slots[index] & !GUARDED == 0 {
            let page = self.image.page(index).map_or([0; PAGE], |page| **page);
            self.own.push(page);
            self.owned.push(index as u32);
            self.slots[index] |= self.own.len() as u32;
        }
        &mut self.own[(self.slots[index] & !GUARDED) as usize - 1]
    }

    /// The `N` bytes at an offset. They must be in one page.
    #[inline(always)]
    pub fn get<const N: usize>(&self, offset: usize) -> [u8; N] {
        let at = offset % PAGE;
        match self.page(offset / PAGE) {
            // Aligned numbers need no further check.
            Some(page) if at.is_multiple_of(N) => page.as_chunks().0[at / N],
            Some(page) => page[at..at + N].try_into().expect("N bytes"),
            None => [0; N],
        }
    }

    /// Replaces the `N` bytes at an offset, which must be in one page. True if
    /// the page is guarded.
    #[inline(always)]
    #[must_use]
    pub fn set<const N: usize>(&mut self, offset: usize, bytes: [u8; N]) -> bool {
        let (index, at) = (offset / PAGE, offset % PAGE);
        let slot = self.slots[index];
        let place = (slot & !GUARDED).wrapping_sub(1);
        if let Some(page) = self.own.get_mut(place as usize) {
            if at.is_multiple_of(N) {
                page.as_chunks_mut().0[at / N] = bytes;
            } else {
                page[at..at + N].copy_from_slice(&bytes);
            }
            return slot & GUARDED != 0;
        }
        self.write(offset, &bytes)
    }

    /// Where among this machine's own pages a page is, or [`NOT_OWN`]. That
    /// holds until [`freeze`](Self::freeze), or until the page becomes its own.
    pub fn own_place(&self, page: usize) -> u32 {
        (self.slots[page] & !GUARDED).wrapping_sub(1)
    }

    /// The same, but also [`NOT_OWN`] if the page is guarded. So it holds until
    /// somebody guards the page, too.
    pub fn free_place(&self, page: usize) -> u32 {
        match self.slots[page] & GUARDED {
            0 => self.own_place(page),
            _ => NOT_OWN,
        }
    }

    /// The `N` bytes at `at`, a multiple of `N`, in the page at `place`.
    #[inline(always)]
    pub fn get_own<const N: usize>(&self, place: u32, at: usize) -> Option<[u8; N]> {
        let page = self.own.get(place as usize)?;
        Some(page.as_chunks().0[at % PAGE / N])
    }

    /// Replaces them, unless the place is [`NOT_OWN`].
    #[inline(always)]
    #[must_use]
    pub fn set_own<const N: usize>(&mut self, place: u32, at: usize, bytes: [u8; N]) -> bool {
        let page = self.own.get_mut(place as usize);
        page.map(|page| page.as_chunks_mut().0[at % PAGE / N] = bytes)
            .is_some()
    }

    pub fn read(&self, mut offset: usize, mut buf: &mut [u8]) {
        while !buf.is_empty() {
            let at = offset % PAGE;
            let (now, rest) = buf.split_at_mut(buf.len().min(PAGE - at));
            match self.page(offset / PAGE) {
                Some(page) => now.copy_from_slice(&page[at..at + now.len()]),
                None => now.fill(0),
            }
            offset += now.len();
            buf = rest;
        }
    }

    /// Writes any number of bytes. True if some page of them is guarded.
    #[must_use]
    pub fn write(&mut self, mut offset: usize, mut bytes: &[u8]) -> bool {
        let mut guarded = false;
        while !bytes.is_empty() {
            let (index, at) = (offset / PAGE, offset % PAGE);
            let (now, rest) = bytes.split_at(bytes.len().min(PAGE - at));
            self.take(index)[at..at + now.len()].copy_from_slice(now);
            guarded |= self.slots[index] & GUARDED != 0;
            offset += now.len();
            bytes = rest;
        }
        guarded
    }

    /// Makes writes to a page say so, until [`Ram::release`]. For those who
    /// keep something computed from its contents.
    pub fn guard(&mut self, page: usize) {
        self.slots[page] |= GUARDED;
    }

    pub fn release(&mut self, page: usize) {
        self.slots[page] &= !GUARDED;
    }

    /// Moves the owned pages into the shared image, so that cloning is cheap
    /// however much was written.
    pub fn freeze(&mut self) {
        for (page, index) in self.own.drain(..).zip(self.owned.drain(..)) {
            self.image.set(index as usize, Arc::new(page));
            self.slots[index as usize] &= GUARDED;
        }
    }

    /// Whether nothing was written to these bytes, not even what was there
    /// already, on the way here from `earlier`, a state of the same machine.
    /// Writes elsewhere in their pages make this false, too.
    pub fn unwritten_since(&self, earlier: &Self, offset: usize, len: usize) -> bool {
        let last = offset + len.max(1) - 1;
        (offset / PAGE..=last / PAGE).all(|page| {
            let owned = |ram: &Self| ram.slots[page] & !GUARDED != 0;
            // The first write after a snapshot makes a page of its own, which
            // never becomes the shared one again.
            let shared = match (self.image.page(page), earlier.image.page(page)) {
                (Some(now), Some(then)) => Arc::ptr_eq(now, then),
                (now, then) => now.is_none() && then.is_none(),
            };
            shared && !owned(self) && !owned(earlier)
        })
    }

    /// Bytes this RAM needs beyond what it shares with `other`.
    pub fn unshared(&self, other: &Self) -> u64 {
        let mut pages = self.own.len();
        for (i, node) in self.image.0.iter().enumerate() {
            let Some(node) = node else { continue };
            let old = other.image.0.get(i).and_then(Option::as_ref);
            if old.is_some_and(|old| Arc::ptr_eq(old, node)) {
                continue;
            }
            // The node itself is as large as a page.
            pages += 1;
            pages += (0..FANOUT)
                .filter(|&i| match (&node[i], old.and_then(|old| old[i].as_ref())) {
                    (Some(page), Some(old)) => !Arc::ptr_eq(page, old),
                    (page, _) => page.is_some(),
                })
                .count();
        }
        (pages * PAGE) as u64
    }

    /// Addresses of the pages that differ. Both must have the same ranges.
    /// Shared parts are skipped without looking at their bytes.
    pub fn differing<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = Range<u64>> + 'a {
        let owned = |ram: &Self, node: usize| {
            let end = ram.slots.len().min((node + 1) * FANOUT);
            let mut slots = ram.slots[node * FANOUT..end].iter();
            !ram.own.is_empty() && slots.any(|slot| slot & !GUARDED != 0)
        };
        let same = |a: Option<&Page>, b: Option<&Page>| match (a, b) {
            (Some(a), Some(b)) => std::ptr::eq(a, b) || a == b,
            (Some(page), None) | (None, Some(page)) => page.iter().all(|&byte| byte == 0),
            (None, None) => true,
        };
        let pages = self.pages.min(other.pages);
        (0..pages.div_ceil(FANOUT))
            .filter(move |&node| {
                let shared = match (self.image.0.get(node), other.image.0.get(node)) {
                    (Some(Some(a)), Some(Some(b))) => Arc::ptr_eq(a, b),
                    (a, b) => a.is_none_or(Option::is_none) && b.is_none_or(Option::is_none),
                };
                !shared || owned(self, node) || owned(other, node)
            })
            .flat_map(move |node| node * FANOUT..((node + 1) * FANOUT).min(pages))
            .filter(move |&index| !same(self.page(index), other.page(index)))
            .map(|index| self.addresses(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_independent_and_unwritten_pages_stay_shared() {
        let mut a = Ram::new([(0x1000, 1 << 24)]);
        let _ = a.set(0, [1u8]) | a.set(PAGE, [2u8]);
        a.freeze();
        let mut b = a.clone();
        let _ = b.set(0, [3u8]);
        assert_eq!((a.get::<1>(0), b.get::<1>(0)), ([1], [3]));
        assert!(std::ptr::eq(a.page(1).unwrap(), b.page(1).unwrap()));
        assert!(a.differing(&b).eq(std::iter::once(0x1000..0x2000)));
        let _ = b.set(0, [1u8]);
        assert!(a == b);
        // Whether a zero page was ever touched is not part of the state.
        let _ = b.set(9 * PAGE, [0u8]);
        assert!(a == b);
        assert!(b == a);
    }

    #[test]
    fn only_what_a_copy_does_not_share_costs_memory() {
        let mut a = Ram::new([(0, 1 << 24)]);
        let _ = a.write(0, &[1; 3 * PAGE]);
        a.freeze();
        let mut b = a.clone();
        assert_eq!(b.unshared(&a), 0);
        let _ = b.write(PAGE, &[2; PAGE]);
        b.freeze();
        // The page and the node above it.
        assert_eq!(b.unshared(&a), 2 * PAGE as u64);
        // Equal contents do not make a page shared.
        let _ = b.write(PAGE, &[1; PAGE]);
        b.freeze();
        assert!(a == b);
        assert_eq!(b.unshared(&a), 2 * PAGE as u64);
    }

    #[test]
    fn a_write_of_what_was_there_is_a_write() {
        let mut a = Ram::new([(0, 1 << 20)]);
        let _ = a.write(PAGE, &[7; 8]);
        a.freeze();
        let mut b = a.clone();
        assert!(b.unwritten_since(&a, 0, 1 << 20));
        let _ = b.write(PAGE, &[7]);
        for _ in 0..2 {
            assert!(!b.unwritten_since(&a, PAGE + 100, 4));
            assert!(!b.unwritten_since(&a, PAGE - 2, 4));
            assert!(b.unwritten_since(&a, PAGE - 4, 4));
            assert!(b.unwritten_since(&a, 2 * PAGE, 4));
            b.freeze();
        }
        // So is the first write of zeros.
        let _ = b.write(9 * PAGE, &[0]);
        assert!(!b.unwritten_since(&a, 9 * PAGE, 1));
    }

    #[test]
    fn a_copy_without_freezing_has_the_unshared_writes() {
        let mut a = Ram::new([(0, 1 << 20)]);
        let _ = a.write(PAGE - 2, &[1, 2, 3, 4]);
        let b = a.clone();
        let _ = a.write(PAGE - 1, &[9, 9]);
        let contents = |ram: &Ram| {
            let mut bytes = [0; 4];
            ram.read(PAGE - 2, &mut bytes);
            bytes
        };
        assert_eq!(contents(&b), [1, 2, 3, 4]);
        assert_eq!(contents(&a), [1, 9, 9, 4]);
    }

    #[test]
    fn ranges_are_checked_without_overflow() {
        let ram = Ram::new([(0x8000_0000, 8192), (0x1f00, 0x102)]);
        assert_eq!(ram.offset(0x8000_1ffc, 4), Some(8188));
        assert_eq!(ram.offset(0x1ffe, 4), Some(8192 + 0xffe));
        for (addr, len) in [
            (0x8000_1ffd, 4),
            (0x8000_2000, 1),
            (0x7fff_ffff, 1),
            (0x1eff, 1),
            (0x2001, 2),
            (u64::MAX, 8),
        ] {
            assert_eq!(ram.offset(addr, len), None, "{addr:#x}+{len}");
        }
        let whole: Vec<_> = (0..4).map(|page| ram.is_whole(page)).collect();
        assert_eq!(whole, [true, true, false, false]);
        assert_eq!(ram.addresses(1), 0x8000_1000..0x8000_2000);
        assert_eq!(ram.addresses(2), 0x1f00..0x2000);
        assert_eq!(ram.addresses(3), 0x2000..0x2002);
    }

    #[test]
    fn guards_notice_writes_whoever_owns_the_page() {
        let mut ram = Ram::new([(0, 1 << 20)]);
        ram.guard(0);
        assert!(ram.set(8, [1u8]));
        assert!(ram.set(8, [2u8]));
        assert!(!ram.set(PAGE, [1u8]));
        ram.freeze();
        assert!(ram.write(PAGE - 1, &[3, 3]));
        assert_eq!(ram.get(8), [2u8]);
        assert!(!ram.clone().set(8, [4u8]));
        ram.release(0);
        assert!(!ram.set(8, [5u8]));
        assert_eq!(ram.get(8), [5u8]);
    }
}
