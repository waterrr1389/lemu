//! What the interpreter remembers in order to be fast.
//!
//! Nothing here is part of a machine's state, and nothing may make a
//! difference: a machine with empty caches does the same as one with full
//! ones. So a write to memory that something was derived from is noticed, by
//! guarding the pages in [`Ram`], and an instruction such as `SFENCE.VMA` has
//! nothing to do.

use super::{inst::Inst, paging::Mode};
use crate::memory::{PAGE, Ram};

/// Entries of each table of translations.
const TRANSLATIONS: usize = 512;
/// Pages of decoded instructions that are kept, 48 KiB each.
const CODE_PAGES: usize = 1024;
/// Where the number of the mode is in a tag. Page numbers have 52 bits.
const MODE: u32 = 52;
const MODES: u64 = 0xffe;

/// Says which numbers in [`Tables`] are valid now. It is apart from them
/// because everything that changes the mode of the hart reaches it.
pub(super) struct Caches {
    /// Tags of the current modes for data and for instructions, without the
    /// page number. Zero if they have to be looked up.
    pub data: u64,
    pub fetch: u64,
    /// The virtual page that is being executed, plus one if there is none.
    pub here: u64,
    /// Modes that have a number: their place, from 1.
    modes: Vec<Mode>,
    /// The number of the first of them, less 1.
    before: u64,
    pub tables: Option<Box<Tables>>,
}

impl Default for Caches {
    /// Nothing is known. Zero would be a page, so `here` is not zero.
    fn default() -> Self {
        Self {
            data: 0,
            fetch: 0,
            here: 1,
            modes: vec![],
            before: 0,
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
        self.before += self.modes.len() as u64;
        self.modes.clear();
    }

    /// The tag for a mode.
    pub fn tag(&mut self, mode: Mode, tables: &mut Tables) -> u64 {
        let known = self.modes.iter().position(|&known| known == mode);
        let place = known.unwrap_or_else(|| {
            if self.before + self.modes.len() as u64 >= MODES {
                tables.fetch.fill(Translation::NONE);
                tables.load.fill(Translation::NONE);
                tables.store.fill(Translation::NONE);
                self.forget_rights();
                self.before = 0;
            } else if self.modes.len() >= 32 {
                self.forget_rights();
            }
            self.modes.push(mode);
            self.modes.len() - 1
        });
        (self.before + place as u64 + 1) << MODE
    }
}

/// Where a virtual page is.
#[derive(Clone, Copy)]
pub(super) struct Translation {
    /// Mode and number of the virtual page.
    tag: u64,
    /// Address of the physical page.
    pub phys: u64,
    /// The page of RAM, or for instructions the page of decoded ones.
    pub page: u32,
}

impl Translation {
    const NONE: Self = Self {
        tag: u64::MAX,
        phys: 0,
        page: 0,
    };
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
    pub decoded: [Decoded; PAGE / 2],
}

/// What a guarded page of RAM is.
const CODE: u8 = 1;
const PAGE_TABLE: u8 = 2;

pub(super) struct Tables {
    pub fetch: [Translation; TRANSLATIONS],
    pub load: [Translation; TRANSLATIONS],
    pub store: [Translation; TRANSLATIONS],
    /// The page in `code` that is being executed.
    pub here: usize,
    pub code: Vec<Box<Code>>,
    /// By page of RAM: the page in `code` plus one, and what it is.
    decoded: Vec<u32>,
    roles: Vec<u8>,
    /// The pages that are page tables.
    walked: Vec<u32>,
}

impl Tables {
    pub fn new(pages: usize) -> Box<Self> {
        Box::new(Self {
            fetch: [Translation::NONE; TRANSLATIONS],
            load: [Translation::NONE; TRANSLATIONS],
            store: [Translation::NONE; TRANSLATIONS],
            here: 0,
            code: vec![],
            decoded: vec![0; pages],
            roles: vec![0; pages],
            walked: vec![],
        })
    }

    /// The page of decoded instructions for a page of RAM.
    pub fn code_page(&mut self, page: usize, ram: &mut Ram, caches: &mut Caches) -> usize {
        if self.decoded[page] == 0 {
            if self.code.len() == CODE_PAGES {
                self.code.clear();
                self.decoded.fill(0);
                self.roles.iter_mut().for_each(|role| *role &= !CODE);
                self.fetch.fill(Translation::NONE);
                caches.here = 1;
            }
            let empty = Decoded {
                inst: Inst::NONE,
                raw: 0,
            };
            self.code.push(Box::new(Code {
                page,
                decoded: [empty; PAGE / 2],
            }));
            self.decoded[page] = self.code.len() as u32;
            self.roles[page] |= CODE;
            ram.guard(page);
        }
        self.decoded[page] as usize - 1
    }

    /// Notes that translations depend on the page table at `place`.
    pub fn walked(&mut self, place: usize, ram: &mut Ram) {
        let page = place / PAGE;
        if self.roles[page] & PAGE_TABLE == 0 {
            self.roles[page] |= PAGE_TABLE;
            self.walked.push(page as u32);
            ram.guard(page);
        }
    }

    /// Forgets the instructions that these bytes are part of.
    pub fn forget_code(&mut self, place: usize, len: usize) {
        for page in place / PAGE..=(place + len - 1) / PAGE {
            if self.decoded[page] != 0 {
                // An instruction may begin two bytes before the first of them.
                let first = place.max(page * PAGE) % PAGE;
                let last = (place + len - 1).min(page * PAGE + PAGE - 1) % PAGE;
                let code = &mut self.code[self.decoded[page] as usize - 1];
                for slot in &mut code.decoded[first.saturating_sub(2) / 2..=last / 2] {
                    slot.inst.len = 0;
                }
            }
        }
    }

    /// Bytes in guarded pages have changed.
    #[cold]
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

/// Looks up the page of an address. `tag` is that of the mode.
#[inline(always)]
pub(super) fn find(
    table: &[Translation; TRANSLATIONS],
    tag: u64,
    virt: u64,
) -> Option<&Translation> {
    let page = virt / PAGE as u64;
    let found = &table[page as usize % TRANSLATIONS];
    (found.tag == tag | page).then_some(found)
}

pub(super) fn remember(
    table: &mut [Translation; TRANSLATIONS],
    tag: u64,
    virt: u64,
    phys: u64,
    page: usize,
) {
    let number = virt / PAGE as u64;
    table[number as usize % TRANSLATIONS] = Translation {
        tag: tag | number,
        phys: phys & !(PAGE as u64 - 1),
        page: page as u32,
    };
}
