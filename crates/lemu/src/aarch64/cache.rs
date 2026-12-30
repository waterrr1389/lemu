//! What the interpreter remembers in order to be fast.
//!
//! Nothing here is part of a machine's state, and nothing may make a
//! difference: a machine with empty caches does the same as one with full
//! ones. So a write to code that was decoded is noticed, by guarding its pages
//! in [`Ram`], and `IC` and `ISB` have nothing to do.

use super::inst::Inst;
use crate::memory::{PAGE, Ram};

/// Pages of decoded instructions that are kept, 40 KiB each.
const CODE_PAGES: usize = 1024;

/// Instead of the address of a page. It is a bit of the place in a page, which is
/// left out when an address is compared with it, unlike the two lowest: those of
/// a misaligned program counter are not zero.
const NO_PAGE: u64 = 4;

pub(super) struct Caches {
    /// The page that is being executed, or [`NO_PAGE`]. What an instruction needs
    /// besides its encoding holds for all of the page.
    pub here: u64,
    pub tables: Option<Box<Tables>>,
}

impl Default for Caches {
    /// Nothing is known.
    fn default() -> Self {
        Self {
            here: NO_PAGE,
            tables: None,
        }
    }
}

impl Caches {
    /// To be called when the next instruction may not be fetched or executed as
    /// the last one was.
    pub fn forget_mode(&mut self) {
        self.here = NO_PAGE;
    }
}

/// A decoded instruction with its encoding.
#[derive(Clone, Copy)]
pub(super) struct Decoded {
    pub inst: Inst,
    pub raw: u32,
}

/// The decoded instructions of a page of RAM.
pub(super) struct Code {
    page: usize,
    /// How many there are.
    count: u32,
    pub decoded: [Option<Decoded>; PAGE / 4],
}

impl Code {
    fn new(page: usize) -> Box<Self> {
        Box::new(Self {
            page,
            count: 0,
            decoded: [None; PAGE / 4],
        })
    }
}

pub(super) struct Tables {
    /// The page that is being executed. It is outside of `code`, where another
    /// box keeps its place, so that it is found without a look at the list.
    pub current: Box<Code>,
    here: Option<usize>,
    code: Vec<Box<Code>>,
    /// By page of RAM: the page in `code` plus one.
    decoded: Vec<u32>,
}

impl Tables {
    pub fn new(pages: usize) -> Box<Self> {
        Box::new(Self {
            current: Code::new(usize::MAX),
            here: None,
            code: vec![],
            decoded: vec![0; pages],
        })
    }

    /// Makes the decoded instructions of a page of RAM the current ones.
    pub fn enter(&mut self, page: usize) {
        if self.decoded[page] == 0 {
            if self.code.len() == CODE_PAGES {
                self.leave();
                self.code.clear();
                self.decoded.fill(0);
            }
            self.code.push(Code::new(page));
            self.decoded[page] = self.code.len() as u32;
        }
        let index = self.decoded[page] as usize - 1;
        if self.here != Some(index) {
            self.leave();
            std::mem::swap(&mut self.current, &mut self.code[index]);
            self.here = Some(index);
        }
    }

    fn leave(&mut self) {
        if let Some(index) = self.here.take() {
            std::mem::swap(&mut self.current, &mut self.code[index]);
        }
    }

    /// Remembers an instruction of the current page. From the first one on the
    /// page is guarded.
    pub fn insert(&mut self, at: usize, decoded: Decoded, ram: &mut Ram) {
        let code = &mut *self.current;
        code.count += u32::from(code.decoded[at].is_none());
        code.decoded[at] = Some(decoded);
        if code.count == 1 {
            ram.guard(code.page);
        }
    }

    /// Forgets the instructions that changed bytes are part of. A page without
    /// any is no longer guarded: memory of ended programs is often used for
    /// data.
    pub fn changed(&mut self, place: usize, len: usize, ram: &mut Ram) {
        for page in place / PAGE..=(place + len - 1) / PAGE {
            let index = match self.decoded[page] {
                0 => None,
                index => Some(index as usize - 1),
            };
            let code = match index {
                Some(index) if self.here == Some(index) => &mut self.current,
                Some(index) => &mut self.code[index],
                None => {
                    ram.release(page);
                    continue;
                }
            };
            let first = place.max(page * PAGE) % PAGE;
            let last = (place + len - 1).min(page * PAGE + PAGE - 1) % PAGE;
            for slot in &mut code.decoded[first / 4..=last / 4] {
                code.count -= u32::from(slot.take().is_some());
            }
            if code.count == 0 {
                ram.release(page);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::NOT_OWN;

    /// Otherwise each store to it would take the long way for ever.
    #[test]
    fn a_page_is_guarded_while_it_has_instructions() {
        let mut ram = Ram::new([(0, 4 * PAGE as u64)]);
        let mut tables = Tables::new(ram.pages());
        assert!(!ram.write(PAGE, &[1; PAGE]));
        tables.enter(1);
        let raw = 0xd503_201f; // nop
        let nop = Decoded {
            inst: Inst::decode(raw).unwrap(),
            raw,
        };
        for _ in 0..2 {
            for at in [0, 1, 1, PAGE / 4 - 1] {
                tables.insert(at, nop, &mut ram);
            }
            // One of them is still there.
            assert!(ram.write(PAGE, &[0; PAGE - 4]));
            tables.changed(PAGE, PAGE - 4, &mut ram);
            assert_eq!(ram.free_place(1), NOT_OWN);

            assert!(ram.write(PAGE, &[0; PAGE]));
            tables.changed(PAGE, PAGE, &mut ram);
            assert_ne!(ram.free_place(1), NOT_OWN);
        }
    }
}
