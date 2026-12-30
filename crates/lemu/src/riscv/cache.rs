//! What the interpreter remembers in order to be fast.
//!
//! Nothing here is part of a machine's state, and nothing may make a
//! difference: a machine with empty caches does the same as one with full
//! ones. So a write to memory that something was derived from is noticed, by
//! guarding the pages in [`Ram`], and an instruction such as `SFENCE.VMA` has
//! nothing to do.

use super::{Machine, inst::Inst, paging::Mode, pmp::Pmp};
use crate::{
    memory::{PAGE, Ram},
    translation::{self, EMPTY, Modes, Table},
};

/// Pages of decoded instructions that are kept, 48 KiB each.
const CODE_PAGES: usize = 1024;

/// Says which numbers in [`Tables`] are valid now. It is apart from them
/// because everything that changes the mode of the hart reaches it.
pub(super) struct Caches {
    /// Tags of the current modes for data and for instructions, without the
    /// page number. Zero if they have to be looked up.
    pub data: u64,
    pub fetch: u64,
    /// The virtual page that is being executed, plus one if there is none.
    pub here: u64,
    /// Modes that have a number. With each is the number of the protected memory
    /// that it was used with.
    modes: Modes<(Mode, u8)>,
    /// How memory is protected for one hart or several, at the place of its
    /// number, from 1.
    protections: Vec<Pmp>,
    pub tables: Option<Box<Tables>>,
}

impl Default for Caches {
    /// Nothing is known. Zero would be a page, so `here` is not zero.
    fn default() -> Self {
        Self {
            data: 0,
            fetch: 0,
            here: 1,
            modes: Modes::default(),
            protections: vec![],
            tables: None,
        }
    }
}

impl Caches {
    /// To be called when the current mode may have changed.
    pub fn forget_mode(&mut self) {
        self.data = 0;
        self.fetch = 0;
        self.here = 1;
    }

    /// To be called when page tables or protected memory have changed.
    pub fn forget_rights(&mut self) {
        self.forget_mode();
        self.modes.forget();
    }

    /// The tag for a mode with a [protection](Machine::protection).
    pub fn tag(&mut self, mode: Mode, protection: u8, tables: &mut Tables) -> u64 {
        self.modes.tag((mode, protection)).unwrap_or_else(|mode| {
            self.forget_rights();
            if self.modes.restart() {
                translation::clear(&mut tables.fetch);
                translation::clear(&mut tables.load);
                translation::clear(&mut tables.store);
            }
            let tag = self.modes.tag(mode);
            tag.unwrap_or_else(|_| unreachable!("all were forgotten"))
        })
    }
}

impl Machine {
    /// The number of the protected memory of the hart that steps. Harts for which
    /// it is the same have the same number, so that they share translations.
    #[inline]
    pub(super) fn protection(&mut self) -> u8 {
        if *self.hart.protection == 0 {
            let pmp = &self.hart.csrs.pmp;
            let known = &mut self.caches.protections;
            let place = known.iter().position(|known| known == pmp);
            let place = place.unwrap_or_else(|| {
                known.push(pmp.clone());
                known.len() - 1
            });
            *self.hart.protection = place as u8 + 1;
        }
        *self.hart.protection
    }

    /// To be called when the protected memory of a hart has changed.
    pub(super) fn protection_changed(&mut self) {
        self.caches.forget_rights();
        self.caches.protections.clear();
        *self.hart.protection = 0;
        for hart in self.parked.iter_mut().flatten() {
            *hart.protection = 0;
        }
    }
}

/// A decoded instruction with its encoding. Its length is 0 if it has not been
/// decoded.
#[derive(Clone, Copy)]
pub(super) struct Decoded {
    pub inst: Inst,
    pub raw: u32,
}

/// The decoded instructions of a page of RAM.
pub(super) struct Code {
    pub page: usize,
    /// How many there are.
    count: u32,
    pub decoded: [Decoded; PAGE / 2],
}

impl Code {
    fn new(page: usize) -> Box<Self> {
        let empty = Decoded {
            inst: Inst::NONE,
            raw: 0,
        };
        Box::new(Self {
            page,
            count: 0,
            decoded: [empty; PAGE / 2],
        })
    }
}

/// What a guarded page of RAM is.
const CODE: u8 = 1;
const PAGE_TABLE: u8 = 2;
/// A parked hart has reserved something there.
const RESERVED: u8 = 4;

pub(super) struct Tables {
    /// The pages in these are those of decoded instructions.
    pub fetch: Table,
    pub load: Table,
    pub store: Table,
    /// The page that is being executed. It is outside of `code`, where another
    /// box keeps its place, so that it is found without a look at the list.
    pub current: Box<Code>,
    here: Option<usize>,
    code: Vec<Box<Code>>,
    /// By page of RAM: the page in `code` plus one, and what it is.
    decoded: Vec<u32>,
    roles: Vec<u8>,
    /// The pages that are page tables.
    walked: Vec<u32>,
}

impl Tables {
    pub fn new(pages: usize) -> Box<Self> {
        Box::new(Self {
            fetch: EMPTY,
            load: EMPTY,
            store: EMPTY,
            current: Code::new(usize::MAX),
            here: None,
            code: vec![],
            decoded: vec![0; pages],
            roles: vec![0; pages],
            walked: vec![],
        })
    }

    /// Makes a page of decoded instructions the current one.
    pub fn enter(&mut self, index: usize) {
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

    pub fn code(&mut self, index: usize) -> &mut Code {
        if self.here == Some(index) {
            &mut self.current
        } else {
            &mut self.code[index]
        }
    }

    /// The page of decoded instructions for a page of RAM.
    pub fn code_page(&mut self, page: usize, caches: &mut Caches) -> usize {
        if self.decoded[page] == 0 {
            if self.code.len() == CODE_PAGES {
                self.leave();
                self.code.clear();
                self.decoded.fill(0);
                self.roles.iter_mut().for_each(|role| *role &= !CODE);
                translation::clear(&mut self.fetch);
                caches.here = 1;
            }
            self.code.push(Code::new(page));
            self.decoded[page] = self.code.len() as u32;
        }
        self.decoded[page] as usize - 1
    }

    /// Remembers an instruction. From the first one on the page is guarded.
    pub fn insert(&mut self, index: usize, at: usize, decoded: Decoded, ram: &mut Ram) {
        let code = self.code(index);
        let page = code.page;
        code.count += u32::from(code.decoded[at].inst.len == 0);
        code.decoded[at] = decoded;
        if self.roles[page] & CODE == 0 {
            self.roles[page] |= CODE;
            self.guard(page, ram);
        }
    }

    /// Notes that translations depend on the page table at `place`.
    pub fn walked(&mut self, place: usize, ram: &mut Ram) {
        let page = place / PAGE;
        if self.roles[page] & PAGE_TABLE == 0 {
            self.roles[page] |= PAGE_TABLE;
            self.walked.push(page as u32);
            self.guard(page, ram);
        }
    }

    /// Notes that a parked hart has reserved bytes at `place`.
    pub fn reserve(&mut self, place: usize, ram: &mut Ram) {
        let page = place / PAGE;
        if self.roles[page] & RESERVED == 0 {
            self.roles[page] |= RESERVED;
            self.guard(page, ram);
        }
    }

    /// Notes that no parked hart has reserved anything in a page. It stays
    /// guarded until the next store to it.
    pub fn unreserve(&mut self, page: usize) {
        self.roles[page] &= !RESERVED;
    }

    fn guard(&mut self, page: usize, ram: &mut Ram) {
        ram.guard(page);
        translation::guarded(&mut self.store, page);
    }

    /// Forgets the instructions that these bytes are part of. A page without any
    /// is no longer one of code: memory of ended programs is often used for data.
    pub fn forget_code(&mut self, place: usize, len: usize) {
        for page in place / PAGE..=(place + len - 1) / PAGE {
            if self.roles[page] & CODE != 0 {
                // An instruction may begin two bytes before the first of them.
                let first = place.max(page * PAGE) % PAGE;
                let last = (place + len - 1).min(page * PAGE + PAGE - 1) % PAGE;
                let code = self.code(self.decoded[page] as usize - 1);
                for slot in &mut code.decoded[first.saturating_sub(2) / 2..=last / 2] {
                    code.count -= u32::from(slot.inst.len != 0);
                    slot.inst.len = 0;
                }
                if code.count == 0 {
                    self.roles[page] &= !CODE;
                }
            }
        }
    }

    /// Bytes in guarded pages have changed. Where data and code share a page,
    /// that is often.
    #[inline]
    pub fn changed(&mut self, place: usize, len: usize, ram: &mut Ram, caches: &mut Caches) {
        self.forget_code(place, len);
        for page in place / PAGE..=(place + len - 1) / PAGE {
            if self.roles[page] & PAGE_TABLE != 0 {
                caches.forget_rights();
                for page in self.walked.drain(..) {
                    let page = page as usize;
                    self.roles[page] &= !PAGE_TABLE;
                    if self.roles[page] == 0 {
                        ram.release(page);
                    }
                }
            }
            if self.roles[page] == 0 {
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
        let mut caches = Caches::default();
        let mut tables = Tables::new(ram.pages());
        assert!(!ram.write(PAGE, &[1; PAGE]));
        let index = tables.code_page(1, &mut caches);
        let nop = Decoded {
            inst: Inst::decode(0x13, crate::riscv::Xlen::Rv64).unwrap(),
            raw: 0x13,
        };
        for _ in 0..2 {
            for at in [0, 2, 2, PAGE / 2 - 2] {
                tables.insert(index, at, nop, &mut ram);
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
