//! What the interpreter remembers in order to be fast.
//!
//! Nothing here is part of a machine's state, and nothing may make a
//! difference: a machine with empty caches does the same as one with full
//! ones. So a write to memory that something was derived from is noticed, by
//! guarding the pages in [`Ram`], and `IC`, `TLBI` and `ISB` have nothing to do.

use super::{inst::Inst, paging::Mode};
use crate::{
    memory::{PAGE, Ram},
    translation::{self, EMPTY, Modes, Table},
};

/// Pages of decoded instructions that are kept, 40 KiB each.
const CODE_PAGES: usize = 1024;

/// Instead of the address of a page. It is a bit of the place in a page, which is
/// left out when an address is compared with it, unlike the two lowest: those of
/// a misaligned program counter are not zero.
const NO_PAGE: u64 = 4;

/// Says which translations in [`Tables`] are valid now. It is apart from them
/// because everything that changes the mode of a core reaches it.
pub(super) struct Caches {
    /// The tag of the current mode, and of the one for `LDTR` and `STTR`. Zero if it
    /// has to be looked up.
    pub tag: u64,
    pub unprivileged: u64,
    modes: Modes<Mode>,
    /// The page that is being executed, or [`NO_PAGE`]. What an instruction needs
    /// besides its encoding holds for all of the page.
    /// It is a virtual one.
    pub here: u64,
    pub tables: Option<Box<Tables>>,
}

impl Default for Caches {
    /// Nothing is known.
    fn default() -> Self {
        Self {
            tag: 0,
            unprivileged: 0,
            modes: Modes::default(),
            here: NO_PAGE,
            tables: None,
        }
    }
}

impl Caches {
    /// To be called when the exception level or a system register has changed, so
    /// that addresses may mean something else.
    pub fn forget_mode(&mut self) {
        self.tag = 0;
        self.unprivileged = 0;
        self.here = NO_PAGE;
    }

    /// To be called when page tables have changed, or when the machine's own pages
    /// have moved.
    pub fn forget_translations(&mut self) {
        self.forget_mode();
        self.modes.forget();
    }

    /// The tag of a mode.
    pub fn tag_of(&mut self, mode: Mode, tables: &mut Tables) -> u64 {
        self.modes.tag(mode).unwrap_or_else(|mode| {
            self.forget_translations();
            if self.modes.restart() {
                translation::clear(&mut tables.fetch);
                translation::clear(&mut tables.load);
                translation::clear(&mut tables.store);
                translation::clear(&mut tables.normal);
            }
            let tag = self.modes.tag(mode);
            tag.unwrap_or_else(|_| unreachable!("all were forgotten"))
        })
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
    pub fetch: Table,
    /// These have Device memory, too, in which every access has to be aligned.
    pub load: Table,
    pub store: Table,
    /// The pages of these two that are Normal memory. An access that is not aligned
    /// has to find its page here first.
    pub normal: Table,
    /// The page that is being executed. It is outside of `code`, where another
    /// box keeps its place, so that it is found without a look at the list.
    pub current: Box<Code>,
    here: Option<usize>,
    code: Vec<Box<Code>>,
    /// By page of RAM: the page in `code` plus one.
    decoded: Vec<u32>,
    /// By page of RAM: whether it has entries of page tables that translations
    /// depend on. These pages are listed, too.
    is_walked: Vec<bool>,
    walked: Vec<usize>,
    /// The pages in which parked cores have marks. A page stays here until the next
    /// store to it.
    marked: Vec<usize>,
}

impl Tables {
    pub fn new(pages: usize) -> Box<Self> {
        Box::new(Self {
            fetch: EMPTY,
            load: EMPTY,
            store: EMPTY,
            normal: EMPTY,
            current: Code::new(usize::MAX),
            here: None,
            code: vec![],
            decoded: vec![0; pages],
            is_walked: vec![false; pages],
            walked: vec![],
            marked: vec![],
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
            let page = code.page;
            self.guard(page, ram);
        }
    }

    /// Notes that translations depend on the table entry at `place`.
    pub fn walked(&mut self, place: usize, ram: &mut Ram) {
        let page = place / PAGE;
        if !self.is_walked[page] {
            self.is_walked[page] = true;
            self.walked.push(page);
            self.guard(page, ram);
        }
    }

    /// Notes that a parked core has a mark at `place`.
    pub fn mark(&mut self, place: usize, ram: &mut Ram) {
        let page = place / PAGE;
        if !self.marked.contains(&page) {
            self.marked.push(page);
            self.guard(page, ram);
        }
    }

    /// Notes that no parked core has a mark in a page. It stays guarded until it has
    /// [changed](Self::changed).
    pub fn unmark(&mut self, page: usize) {
        self.marked.retain(|&marked| marked != page);
    }

    /// Lets writers to a page do without telling anybody, if nobody wants to know.
    fn release(&mut self, page: usize, ram: &mut Ram) {
        let is_marked = self.marked.contains(&page);
        if !is_marked && !self.is_walked[page] && self.code(page).is_none() {
            ram.release(page);
        }
    }

    fn guard(&mut self, page: usize, ram: &mut Ram) {
        ram.guard(page);
        translation::guarded(&mut self.store, page);
    }

    /// The decoded instructions of a page of RAM, if there are any.
    fn code(&mut self, page: usize) -> Option<&mut Code> {
        let index = (self.decoded[page] as usize).checked_sub(1)?;
        let code = match self.here == Some(index) {
            true => &mut self.current,
            false => &mut self.code[index],
        };
        (code.count > 0).then_some(code)
    }

    /// Forgets what changed bytes are part of. A page with nothing that matters is
    /// no longer guarded: memory of ended programs is often used for data.
    pub fn changed(&mut self, place: usize, len: usize, ram: &mut Ram, caches: &mut Caches) {
        for page in place / PAGE..=(place + len - 1) / PAGE {
            if let Some(code) = self.code(page) {
                let first = place.max(page * PAGE) % PAGE;
                let last = (place + len - 1).min(page * PAGE + PAGE - 1) % PAGE;
                for slot in &mut code.decoded[first / 4..=last / 4] {
                    code.count -= u32::from(slot.take().is_some());
                }
            }
            if self.is_walked[page] {
                caches.forget_translations();
                for page in std::mem::take(&mut self.walked) {
                    self.is_walked[page] = false;
                    self.release(page, ram);
                }
            }
            self.release(page, ram);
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
        let mut caches = Caches::default();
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
            tables.changed(PAGE, PAGE - 4, &mut ram, &mut caches);
            assert_eq!(ram.free_place(1), NOT_OWN);

            assert!(ram.write(PAGE, &[0; PAGE]));
            tables.changed(PAGE, PAGE, &mut ram, &mut caches);
            assert_ne!(ram.free_place(1), NOT_OWN);
        }
    }
}
