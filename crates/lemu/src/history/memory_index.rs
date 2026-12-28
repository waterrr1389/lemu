//! Every value that memory held during a trace, by address and time.

use super::address_map::AddressMap;

/// Orders the writes of steps and edits. Both are kept relative to the start of
/// a window. A step's write and the edits at the position after it are visible
/// there, the edits on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Time(u32);

impl Time {
    pub fn after_step(step: usize) -> Self {
        Self(2 * step as u32 + 2)
    }

    pub fn edit(at: usize) -> Self {
        Self(2 * at as u32 + 1)
    }

    /// The latest time visible at a position.
    pub fn visible(at: usize) -> Self {
        Self::edit(at)
    }

    /// The position at which the write is first visible.
    pub fn at(self) -> usize {
        self.0 as usize / 2
    }

    pub fn step(self) -> Option<usize> {
        self.0.is_multiple_of(2).then(|| self.at() - 1)
    }
}

/// How many of the times, which ascend, have come by `time`.
pub(super) fn seen<T>(entries: &[(Time, T)], time: Time) -> usize {
    entries.partition_point(|e| e.0 <= time)
}

/// Bytes of a word, the unit in which writes are kept.
const WORD: u64 = 8;

/// For each word ever written, its contents after each write to a part of it.
#[derive(Default)]
pub(super) struct MemoryIndex(AddressMap<Vec<(Time, u64)>>);

impl MemoryIndex {
    /// Notes the words that a write to `addr..addr + size` left behind. `read`
    /// gives the contents of a word now, with zeros where there is no memory.
    pub fn log(&mut self, addr: u64, size: u64, time: Time, mut read: impl FnMut(u64) -> u64) {
        for word in words(addr, size) {
            let entries = self.0.entry(word).or_default();
            match entries.last_mut() {
                // Several writes of one step count as one.
                Some(last) if last.0 == time => last.1 = read(word),
                _ => entries.push((time, read(word))),
            }
        }
    }

    /// The writes to the words that share a byte with the range.
    pub fn overlapping(&self, addr: u64, size: u64) -> impl Iterator<Item = &[(Time, u64)]> {
        words(addr, size).filter_map(|word| self.0.get(&word).map(Vec::as_slice))
    }

    /// The contents of a word after the last write by `time`, if there was one.
    pub fn latest(&self, word: u64, time: Time) -> Option<u64> {
        let entries = self.0.get(&word)?;
        Some(entries[seen(entries, time).checked_sub(1)?].1)
    }

    /// Replaces the bytes of `buf`, which starts at `addr`, that were written
    /// by `time`.
    pub fn overlay(&self, addr: u64, buf: &mut [u8], time: Time) {
        for word in words(addr, buf.len() as u64) {
            let Some(value) = self.latest(word, time) else {
                continue;
            };
            for (i, byte) in value.to_le_bytes().into_iter().enumerate() {
                let at = word.wrapping_add(i as u64).wrapping_sub(addr);
                if let Some(slot) = usize::try_from(at).ok().and_then(|at| buf.get_mut(at)) {
                    *slot = byte;
                }
            }
        }
    }

    /// The written words, by address.
    pub fn words(&self) -> Vec<u64> {
        let mut words: Vec<_> = self.0.keys().copied().collect();
        words.sort_unstable();
        words
    }
}

/// The words that share a byte with the range.
fn words(addr: u64, size: u64) -> impl Iterator<Item = u64> {
    let last = addr.saturating_add(size.saturating_sub(1));
    let count = if size == 0 {
        0
    } else {
        last / WORD - addr / WORD + 1
    };
    (0..count).map(move |i| (addr / WORD + i) * WORD)
}
