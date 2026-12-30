//! Translations of addresses that an interpreter remembers.
//!
//! They are not part of a machine's state. Whoever keeps them forgets them when
//! something changes that they were made from.

use crate::memory::{NOT_OWN, PAGE};

/// Entries of each table of translations.
const TRANSLATIONS: usize = 512;
/// Where the number of the mode is in a tag. Page numbers have 52 bits.
const MODE: u32 = 52;
const MODES: u64 = 0xffe;
/// How many modes have a number at a time, among which one is looked for.
const KNOWN: usize = 32;

/// Gives numbers to modes: everything besides the page tables that decides what
/// an address means.
pub(crate) struct Modes<M> {
    known: Vec<M>,
    /// The number of the first of them, less 1.
    before: u64,
}

impl<M> Default for Modes<M> {
    fn default() -> Self {
        Self {
            known: vec![],
            before: 0,
        }
    }
}

impl<M: PartialEq> Modes<M> {
    /// Makes every tag invalid that was given until now.
    pub fn forget(&mut self) {
        self.before += self.known.len() as u64;
        self.known.clear();
    }

    /// The tag of a mode, without the page number. An error gives the mode back:
    /// all have to be [forgotten](Self::forget) before it can have one.
    pub fn tag(&mut self, mode: M) -> Result<u64, M> {
        let known = self.known.iter().position(|known| *known == mode);
        let place = match known {
            Some(place) => place,
            None if self.known.len() >= KNOWN || self.is_spent() => return Err(mode),
            None => {
                self.known.push(mode);
                self.known.len() - 1
            }
        };
        Ok((self.before + place as u64 + 1) << MODE)
    }

    fn is_spent(&self) -> bool {
        self.before + self.known.len() as u64 >= MODES
    }

    /// If all numbers have been used, begins with the first one again. Then every
    /// table has to be [emptied](clear).
    pub fn restart(&mut self) -> bool {
        let spent = self.is_spent();
        if spent {
            self.before = 0;
        }
        spent
    }
}

/// Where a virtual page is.
#[derive(Clone, Copy)]
pub(crate) struct Translation {
    /// Mode and number of the virtual page.
    tag: u64,
    /// Address of the physical page.
    pub phys: u64,
    /// The page of RAM, or another number that its owner finds the page by.
    pub page: u32,
    /// For data, where the page is among the machine's own, if it is known to be
    /// there. A store must not have to tell anybody about it then.
    pub own: u32,
}

impl Translation {
    const NONE: Self = Self {
        tag: u64::MAX,
        phys: 0,
        page: 0,
        own: NOT_OWN,
    };
}

pub(crate) type Table = [Translation; TRANSLATIONS];

pub(crate) const EMPTY: Table = [Translation::NONE; TRANSLATIONS];

pub(crate) fn clear(table: &mut Table) {
    table.fill(Translation::NONE);
}

/// Looks up the page of an address. `tag` is that of the mode.
#[inline(always)]
pub(crate) fn find(table: &Table, tag: u64, virt: u64) -> Option<&Translation> {
    let page = virt / PAGE as u64;
    let found = &table[page as usize % TRANSLATIONS];
    (found.tag == tag | page).then_some(found)
}

pub(crate) fn remember(table: &mut Table, tag: u64, virt: u64, phys: u64, page: usize, own: u32) {
    let number = virt / PAGE as u64;
    table[number as usize % TRANSLATIONS] = Translation {
        tag: tag | number,
        phys: phys & !(PAGE as u64 - 1),
        page: page as u32,
        own,
    };
}

/// The entry in which a translation of this address would be.
pub(crate) fn slot(table: &mut Table, virt: u64) -> &mut Translation {
    &mut table[(virt / PAGE as u64) as usize % TRANSLATIONS]
}

/// To be called when a page of RAM has become guarded, for the table of stores.
pub(crate) fn guarded(table: &mut Table, page: usize) {
    for entry in table {
        if entry.page == page as u32 {
            entry.own = NOT_OWN;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_valid_tag_is_given_twice() {
        let mut modes = Modes::default();
        let mut given = std::collections::HashSet::new();
        let mut restarts = 0;
        for mode in 0..3 * MODES {
            // The one before still has its tag, unless all were forgotten.
            let tag = modes.tag(mode).unwrap_or_else(|mode| {
                modes.forget();
                if modes.restart() {
                    restarts += 1;
                    given.clear();
                }
                modes.tag(mode).unwrap()
            });
            assert_eq!(modes.tag(mode), Ok(tag));
            assert!(given.insert(tag), "mode {mode}");
            assert!(tag != 0 && tag % (1 << MODE) == 0);
            assert!(find(&EMPTY, tag, u64::MAX).is_none());
        }
        assert_eq!(restarts, 2);
    }
}
