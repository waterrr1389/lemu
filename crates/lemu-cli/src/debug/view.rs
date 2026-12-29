//! A machine as one of its harts sees it.

use lemu::{Computer, Machine, Page, Scope, Symbols};
use std::ops::Deref;

/// A machine, and the hart that is meant by its registers and addresses.
///
/// `Machine` has the same short names for the hart that makes the next step. That is
/// another one after every turn, so here they are forbidden, by `clippy.toml`.
pub struct View<'a, C = Machine> {
    computer: &'a C,
    hart: u8,
}

impl<C> Clone for View<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C> Copy for View<'_, C> {}

/// For what belongs to all harts.
impl<C> Deref for View<'_, C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.computer
    }
}

impl<'a, C: Computer> View<'a, C> {
    pub fn new(computer: &'a C, hart: u8) -> Self {
        Self { computer, hart }
    }

    /// As the hart sees it that makes the next step.
    pub fn next(computer: &'a C) -> Self {
        Self::new(computer, computer.hart())
    }

    pub fn computer(&self) -> &'a C {
        self.computer
    }

    /// The hart that is meant, which need not be the one that makes the next step.
    pub fn hart(&self) -> u8 {
        self.hart
    }

    pub fn pc(&self) -> u64 {
        self.computer.pc_of(self.hart)
    }

    pub fn register(&self, index: u8) -> u64 {
        self.computer.register_of(self.hart, index)
    }

    pub fn control(&self, index: u16) -> Option<u64> {
        self.computer.control_of(self.hart, index)
    }

    pub fn translate(&self, addr: u64) -> Option<u64> {
        self.computer.translate_of(self.hart, addr)
    }

    pub fn page(&self, addr: u64) -> Option<Page> {
        self.computer.page_of(self.hart, addr)
    }

    pub fn address_space(&self) -> Option<u64> {
        self.computer.address_space_of(self.hart)
    }

    /// The names that count for the hart.
    pub fn scope<'s>(&self, symbols: &'s Symbols) -> Scope<'s, C>
    where
        'a: 's,
    {
        symbols.scope(self.computer, self.hart)
    }
}

impl View<'_> {
    pub fn privilege(&self) -> u8 {
        self.computer.privilege_of(self.hart)
    }
}
