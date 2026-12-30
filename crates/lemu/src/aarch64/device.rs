//! Devices as plain state. Copying a machine copies them, and what they learn
//! from outside comes through [`Input`](super::Input).

pub use super::{gic::Gic, pl011::Pl011};
use crate::device::{Loaded, Stored};

/// What answers at a range of addresses that is not RAM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// Every access is up to the outside: loads wait for an answer, stores are
    /// only reported. For hardware that somebody else models.
    External,
    /// A PL011 serial line.
    Uart(Pl011),
    /// Brings the interrupts of other devices and of the timers to the processor.
    /// A machine has one or none.
    Gic(Gic),
}

/// Who makes an access, for a device to which that matters.
#[derive(Clone, Copy)]
pub(super) struct Accessor {
    pub core: usize,
    /// Its timers whose interrupt lines are high, as a set of interrupts.
    pub timers: u128,
}

impl Device {
    /// Whether it asks for an interrupt that a [`Gic`] can bring.
    pub(super) fn interrupt(&self) -> bool {
        match self {
            Self::Uart(uart) => uart.interrupt(),
            Self::External | Self::Gic(_) => false,
        }
    }

    /// Whether it has something of `size` bytes at `offset`.
    pub(super) fn answers(&self, offset: u64, size: u8) -> bool {
        match self {
            Self::External => true,
            Self::Uart(_) => Pl011::answers(offset, size),
            Self::Gic(_) => Gic::answers(offset, size),
        }
    }

    /// Reads `size` bytes at `offset`.
    pub(super) fn load(&mut self, offset: u64, size: u8, by: Accessor) -> Loaded {
        match self {
            Self::External => Loaded::Ask,
            Self::Uart(uart) => uart.load(offset, size),
            Self::Gic(gic) => gic.load(by.core, offset, size, by.timers),
        }
    }

    pub(super) fn store(&mut self, offset: u64, size: u8, value: u64, by: Accessor) -> Stored {
        match self {
            Self::External => Stored::Done,
            Self::Uart(uart) => uart.store(offset, size, value),
            Self::Gic(gic) => gic.store(by.core, offset, size, value),
        }
    }
}
