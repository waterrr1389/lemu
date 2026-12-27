//! What a machine printed, as much of it as is worth keeping.

use std::{collections::VecDeque, sync::Arc};

const CHUNK: usize = 16 << 10;
/// Older text is dropped: programs may print forever.
const CHUNKS: usize = 64;

/// Copies share their text, so one can be taken for every picture.
#[derive(Clone, Default)]
pub struct Console {
    full: VecDeque<Arc<[u8]>>,
    last: Arc<Vec<u8>>,
    /// Bytes printed since the machine started, dropped ones included.
    printed: u64,
}

impl Console {
    pub fn print(&mut self, mut bytes: &[u8]) {
        self.printed += bytes.len() as u64;
        while !bytes.is_empty() {
            let last = Arc::make_mut(&mut self.last);
            let (now, rest) = bytes.split_at(bytes.len().min(CHUNK - last.len()));
            last.extend_from_slice(now);
            if last.len() == CHUNK {
                self.full.push_back(std::mem::take(last).into());
                if self.full.len() > CHUNKS {
                    self.full.pop_front();
                }
            }
            bytes = rest;
        }
    }

    pub fn printed(&self) -> u64 {
        self.printed
    }

    fn kept(&self) -> usize {
        self.full.len() * CHUNK + self.last.len()
    }

    /// Whether the beginning is no longer here.
    pub fn is_cut(&self) -> bool {
        self.kept() as u64 != self.printed
    }

    /// The end of what was printed, at most `limit` bytes. Bytes that are not
    /// UTF-8 are replaced.
    pub fn tail(&self, limit: usize) -> String {
        let mut skip = self.kept().saturating_sub(limit);
        let mut bytes = Vec::with_capacity(limit.min(self.kept()));
        let chunks = self.full.iter().map(|chunk| &chunk[..]);
        for chunk in chunks.chain([&self.last[..]]) {
            let from = skip.min(chunk.len());
            skip -= from;
            bytes.extend_from_slice(&chunk[from..]);
        }
        // The cut may have gone through a character.
        let partial = |b: &&u8| **b & 0xc0 == 0x80;
        let start = if bytes.len() < self.printed as usize {
            bytes.iter().take(3).take_while(partial).count()
        } else {
            0
        };
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_text_is_dropped_and_counted() {
        let mut console = Console::default();
        console.print(b"hello ");
        let before = console.clone();
        console.print("wörld".as_bytes());
        assert_eq!(before.tail(100), "hello ");
        assert_eq!(console.tail(100), "hello wörld");
        // Four bytes begin in the middle of the ö.
        assert_eq!(console.tail(4), "rld");
        assert!(!console.is_cut());

        let line = [b'x'; 1000];
        (0..5000).for_each(|_| console.print(&line));
        assert_eq!(console.printed(), 12 + 5_000_000);
        assert!(console.is_cut());
        assert!(console.kept() <= (CHUNKS + 1) * CHUNK);
        assert_eq!(console.tail(3), "xxx");
    }
}
