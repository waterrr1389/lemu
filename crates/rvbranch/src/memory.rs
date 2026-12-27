//! Guest RAM that is cheap to copy.
//!
//! A running machine owns the pages it has written since its last snapshot and
//! writes to them directly. Everything older sits in an [`Image`], a tree of
//! pages that any number of machines share and nobody changes.

use std::sync::Arc;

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

/// One contiguous range of RAM.
#[derive(Default)]
pub(crate) struct Ram {
    base: u64,
    size: u64,
    image: Image,
    /// Pages written since the last snapshot, by index. Empty right after one.
    own: Vec<Option<Box<Page>>>,
    /// Indices of the pages in `own`.
    dirty: Vec<u32>,
}

impl Clone for Ram {
    /// Copies the pages this machine owns. [`Ram::freeze`] first to share them.
    fn clone(&self) -> Self {
        let mut copy = Self {
            base: self.base,
            size: self.size,
            image: self.image.clone(),
            own: vec![],
            dirty: vec![],
        };
        for &index in &self.dirty {
            if let Some(page) = &self.own[index as usize] {
                copy.image.set(index as usize, Arc::new(**page));
            }
        }
        copy
    }
}

impl PartialEq for Ram {
    fn eq(&self, other: &Self) -> bool {
        (self.base, self.size) == (other.base, other.size) && self.differing(other).next().is_none()
    }
}

impl Ram {
    pub fn new(base: u64, size: u64) -> Self {
        Self {
            base,
            size,
            ..Self::default()
        }
    }

    pub fn range(&self) -> std::ops::Range<u64> {
        self.base..self.base + self.size
    }

    /// Offset of `addr` if `len` bytes from there are all in this RAM.
    #[inline]
    pub fn offset(&self, addr: u64, len: usize) -> Option<usize> {
        let offset = addr.wrapping_sub(self.base);
        (offset < self.size && len as u64 <= self.size - offset).then_some(offset as usize)
    }

    #[inline]
    fn page(&self, index: usize) -> Option<&Page> {
        match self.own.get(index) {
            Some(Some(page)) => Some(page),
            _ => self.image.page(index).map(|page| &**page),
        }
    }

    #[inline]
    fn page_mut(&mut self, index: usize) -> &mut Page {
        if !matches!(self.own.get(index), Some(Some(_))) {
            self.take(index);
        }
        self.own[index].as_mut().expect("taken above")
    }

    #[cold]
    fn take(&mut self, index: usize) {
        if self.own.is_empty() {
            self.own.resize((self.size as usize).div_ceil(PAGE), None);
        }
        let page = self.image.page(index).map_or([0; PAGE], |page| **page);
        self.own[index] = Some(Box::new(page));
        self.dirty.push(index as u32);
    }

    /// The `N` bytes at an offset returned by [`Ram::offset`].
    #[inline]
    pub fn get<const N: usize>(&self, offset: usize) -> [u8; N] {
        let (index, at) = (offset / PAGE, offset % PAGE);
        if at <= PAGE - N {
            return match self.page(index) {
                Some(page) => page[at..at + N].try_into().expect("N bytes"),
                None => [0; N],
            };
        }
        let mut bytes = [0; N];
        self.read(offset, &mut bytes);
        bytes
    }

    #[inline]
    pub fn set<const N: usize>(&mut self, offset: usize, bytes: [u8; N]) {
        let (index, at) = (offset / PAGE, offset % PAGE);
        if at <= PAGE - N {
            self.page_mut(index)[at..at + N].copy_from_slice(&bytes);
        } else {
            self.write(offset, &bytes);
        }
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

    pub fn write(&mut self, mut offset: usize, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let at = offset % PAGE;
            let (now, rest) = bytes.split_at(bytes.len().min(PAGE - at));
            self.page_mut(offset / PAGE)[at..at + now.len()].copy_from_slice(now);
            offset += now.len();
            bytes = rest;
        }
    }

    /// Moves the owned pages into the shared image, so that cloning is cheap
    /// however much was written.
    pub fn freeze(&mut self) {
        for index in std::mem::take(&mut self.dirty) {
            if let Some(page) = self.own[index as usize].take() {
                self.image.set(index as usize, Arc::from(page));
            }
        }
    }

    /// Bytes this RAM needs beyond what it shares with `other`.
    pub fn unshared(&self, other: &Self) -> u64 {
        let mut pages = self.dirty.len();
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

    /// Addresses of the pages that differ, ascending. Shared parts are skipped
    /// without looking at their bytes.
    pub fn differing<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = u64> + 'a {
        let pages = (self.size.max(other.size) as usize).div_ceil(PAGE);
        let owned = |ram: &Self, node: usize| {
            let pages = node * FANOUT..(node + 1) * FANOUT;
            ram.dirty.iter().any(|&i| pages.contains(&(i as usize)))
        };
        let same = |a: Option<&Page>, b: Option<&Page>| match (a, b) {
            (Some(a), Some(b)) => std::ptr::eq(a, b) || a == b,
            (Some(page), None) | (None, Some(page)) => page.iter().all(|&byte| byte == 0),
            (None, None) => true,
        };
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
            .map(|index| self.base + (index * PAGE) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_independent_and_unwritten_pages_stay_shared() {
        let mut a = Ram::new(0x1000, 1 << 24);
        a.set(0, [1u8]);
        a.set(PAGE, [2u8]);
        a.freeze();
        let mut b = a.clone();
        b.set(0, [3u8]);
        assert_eq!((a.get::<1>(0), b.get::<1>(0)), ([1], [3]));
        assert!(std::ptr::eq(a.page(1).unwrap(), b.page(1).unwrap()));
        assert_eq!(a.differing(&b).collect::<Vec<_>>(), [0x1000]);
        b.set(0, [1u8]);
        assert!(a == b);
        // Whether a zero page was ever touched is not part of the state.
        b.set(9 * PAGE, [0u8]);
        assert!(a == b);
        assert!(b == a);
    }

    #[test]
    fn only_what_a_copy_does_not_share_costs_memory() {
        let mut a = Ram::new(0, 1 << 24);
        a.write(0, &[1; 3 * PAGE]);
        a.freeze();
        let mut b = a.clone();
        assert_eq!(b.unshared(&a), 0);
        b.write(PAGE, &[2; PAGE]);
        b.freeze();
        // The page and the node above it.
        assert_eq!(b.unshared(&a), 2 * PAGE as u64);
        // Equal contents do not make a page shared.
        b.write(PAGE, &[1; PAGE]);
        b.freeze();
        assert!(a == b);
        assert_eq!(b.unshared(&a), 2 * PAGE as u64);
    }

    #[test]
    fn a_copy_without_freezing_has_the_unshared_writes() {
        let mut a = Ram::new(0, 1 << 20);
        a.write(PAGE - 2, &[1, 2, 3, 4]);
        let b = a.clone();
        a.set(PAGE - 1, [9u8, 9]);
        assert_eq!(b.get::<4>(PAGE - 2), [1, 2, 3, 4]);
        assert_eq!(a.get::<4>(PAGE - 2), [1, 9, 9, 4]);
    }

    #[test]
    fn ranges_are_checked_without_overflow() {
        let ram = Ram::new(0x8000_0000, 8192);
        assert_eq!(ram.offset(0x8000_1ffc, 4), Some(8188));
        for (addr, len) in [
            (0x8000_1ffd, 4),
            (0x8000_2000, 1),
            (0x7fff_ffff, 1),
            (u64::MAX, 8),
        ] {
            assert_eq!(ram.offset(addr, len), None, "{addr:#x}+{len}");
        }
    }
}
