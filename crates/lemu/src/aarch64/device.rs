//! Devices as plain state. Copying a machine copies them, and what they learn
//! from outside comes through [`Input`](super::Input).

pub use super::pl011::Pl011;
use crate::device::{Loaded, Stored};

/// What answers at a range of addresses that is not RAM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// Every access is up to the outside: loads wait for an answer, stores are
    /// only reported. For hardware that somebody else models.
    External,
    /// A PL011 serial line.
    Uart(Pl011),
}

impl Device {
    /// Whether it has something of `size` bytes at `offset`.
    pub(super) fn answers(&self, offset: u64, size: u8) -> bool {
        match self {
            Self::External => true,
            Self::Uart(_) => Pl011::answers(offset, size),
        }
    }

    /// Reads `size` bytes at `offset`.
    pub(super) fn load(&mut self, offset: u64, size: u8) -> Loaded {
        match self {
            Self::External => Loaded::Ask,
            Self::Uart(uart) => uart.load(offset, size),
        }
    }

    pub(super) fn store(&mut self, offset: u64, size: u8, value: u64) -> Stored {
        match self {
            Self::External => Stored::Done,
            Self::Uart(uart) => uart.store(offset, size, value),
        }
    }
}
