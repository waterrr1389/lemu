//! A computer as one of its harts sees it.

use crate::{Computer, Page, Scope, Symbols};
use std::ops::Deref;

/// A computer, and the hart that is meant by its registers and addresses.
///
/// [`Machine`](crate::riscv::Machine) has the same short names for the hart that makes the next step. That
/// is another one after every turn, so a tool that shows or examines one hart is
/// better off with this. What belongs to all harts is there, too.
///
/// ```
/// use lemu::{Computer, OnHart, riscv::{Config, Machine}};
///
/// let mut machine = Machine::new(Config { harts: 2, ..Config::default() })?;
/// machine.set_register_of(1, 10, 42);
///
/// let on = OnHart::new(&machine, 1);
/// assert_eq!(on.register(10), 42);
/// assert_eq!(on.registers()[10], 42);
/// assert_eq!(OnHart::next(&machine).register(10), 0);
/// assert_eq!(on.position(), machine.position());
/// # Ok::<(), String>(())
/// ```
pub struct OnHart<'a, C> {
    computer: &'a C,
    hart: u8,
}

// Derived, these would ask the same of the computer.
impl<C> Clone for OnHart<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C> Copy for OnHart<'_, C> {}

/// For what belongs to all harts, such as memory, devices and the position.
impl<C> Deref for OnHart<'_, C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.computer
    }
}

impl<'a, C: Computer> OnHart<'a, C> {
    /// As this hart sees it. The methods panic if there is none with this number.
    pub fn new(computer: &'a C, hart: u8) -> Self {
        Self { computer, hart }
    }

    /// As the hart sees it that makes the next step.
    pub fn next(computer: &'a C) -> Self {
        Self::new(computer, computer.hart())
    }

    /// The computer, for as long as it was lent.
    pub fn computer(&self) -> &'a C {
        self.computer
    }

    /// The hart that is meant, which need not be the one that makes the next step.
    pub fn hart(&self) -> u8 {
        self.hart
    }

    /// See [`Computer::pc_of`].
    pub fn pc(&self) -> u64 {
        self.computer.pc_of(self.hart)
    }

    /// See [`Computer::register_of`].
    pub fn register(&self, index: u8) -> u64 {
        self.computer.register_of(self.hart, index)
    }

    /// See [`Computer::control_of`].
    pub fn control(&self, index: u16) -> Option<u64> {
        self.computer.control_of(self.hart, index)
    }

    /// See [`Computer::translate_of`].
    pub fn translate(&self, addr: u64) -> Option<u64> {
        self.computer.translate_of(self.hart, addr)
    }

    /// See [`Computer::page_of`].
    pub fn page(&self, addr: u64) -> Option<Page> {
        self.computer.page_of(self.hart, addr)
    }

    /// See [`Computer::address_space_of`].
    pub fn address_space(&self) -> Option<u64> {
        self.computer.address_space_of(self.hart)
    }

    /// The names that count for the hart. See [`Symbols::scope`].
    pub fn scope<'s>(&self, symbols: &'s Symbols) -> Scope<'s, C>
    where
        'a: 's,
    {
        symbols.scope(self.computer, self.hart)
    }
}
