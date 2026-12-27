//! An index of every value memory ever held, by address and time.

/// Orders writes and edits. A step's write and the edits at the position after
/// it are both visible there, the edits on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Time(u32);

impl Time {
    pub fn after_step(step: usize) -> Self {
        Self(2 * step as u32 + 2)
    }

    pub fn edit(pos: usize) -> Self {
        Self(2 * pos as u32 + 1)
    }

    /// The latest time visible at `pos`.
    pub fn visible(pos: usize) -> Self {
        Self::edit(pos)
    }

    /// The position at which the write is first visible.
    pub fn pos(self) -> usize {
        self.0 as usize / 2
    }

    pub fn step(self) -> Option<usize> {
        self.0.is_multiple_of(2).then(|| self.pos() - 1)
    }
}

/// The whole word at `addr` after a write to any part of it.
#[derive(Clone, Copy)]
pub(crate) struct WordWrite {
    pub addr: u64,
    pub time: Time,
    pub value: u64,
}

/// Rows are the words that were ever written, by ascending address.
pub(crate) struct Writes {
    word: u64,
    rows: Vec<u64>,
    /// Start of each row's entries, and the end of the last row's.
    starts: Vec<u32>,
    times: Vec<Time>,
    values: Vec<u64>,
}

impl Writes {
    /// Writes to one address must be in the order they happened.
    pub fn new(word: u8, mut writes: Vec<WordWrite>) -> Self {
        writes.sort_by_key(|w| (w.addr, w.time));
        let mut rows = vec![];
        let mut starts = vec![];
        for (i, write) in writes.iter().enumerate() {
            if rows.last() != Some(&write.addr) {
                rows.push(write.addr);
                starts.push(i as u32);
            }
        }
        starts.push(writes.len() as u32);
        Self {
            word: word.into(),
            rows,
            starts,
            times: writes.iter().map(|w| w.time).collect(),
            values: writes.iter().map(|w| w.value).collect(),
        }
    }

    pub fn rows(&self) -> &[u64] {
        &self.rows
    }

    /// Row of the word containing `addr`, which must have been written.
    pub fn row(&self, addr: u64) -> usize {
        self.rows.partition_point(|&row| row <= addr) - 1
    }

    fn entries(&self, row: usize) -> std::ops::Range<usize> {
        self.starts[row] as usize..self.starts[row + 1] as usize
    }

    /// Rows that share a byte with `addr..addr + len`.
    fn overlapping(&self, addr: u64, len: u64) -> std::ops::Range<usize> {
        let first = addr - addr % self.word;
        let end = addr.saturating_add(len);
        self.rows.partition_point(|&row| row < first)..self.rows.partition_point(|&row| row < end)
    }

    /// Times of the writes to words overlapping the range, by row.
    pub fn times(&self, addr: u64, len: u64) -> impl Iterator<Item = &[Time]> {
        self.overlapping(addr, len)
            .map(|row| &self.times[self.entries(row)])
    }

    /// Replaces the bytes of `buf`, which starts at `addr`, that were written
    /// by `time`.
    pub fn overlay(&self, addr: u64, buf: &mut [u8], time: Time) {
        for row in self.overlapping(addr, buf.len() as u64) {
            let entries = self.entries(row);
            let seen = self.times[entries.clone()].partition_point(|&t| t <= time);
            if seen == 0 {
                continue;
            }
            let bytes = self.values[entries.start + seen - 1].to_le_bytes();
            let start = self.rows[row];
            for (at, byte) in (start..).zip(&bytes[..self.word as usize]) {
                if let Some(slot) = at.checked_sub(addr).and_then(|i| buf.get_mut(i as usize)) {
                    *slot = *byte;
                }
            }
        }
    }

    /// The words written by `time`, with their values then.
    pub fn latest(&self, time: Time) -> impl Iterator<Item = (u64, u64)> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(move |(row, &addr)| {
                let entries = self.entries(row);
                let seen = self.times[entries.clone()].partition_point(|&t| t <= time);
                (seen > 0).then(|| (addr, self.values[entries.start + seen - 1]))
            })
    }

    /// The writes visible by `time`, for continuing from there.
    pub fn until(&self, time: Time) -> Vec<WordWrite> {
        let mut writes = vec![];
        for (row, &addr) in self.rows.iter().enumerate() {
            for i in self.entries(row).take_while(|&i| self.times[i] <= time) {
                writes.push(WordWrite {
                    addr,
                    time: self.times[i],
                    value: self.values[i],
                });
            }
        }
        writes
    }
}
