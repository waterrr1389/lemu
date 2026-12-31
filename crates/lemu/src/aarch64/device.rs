//! Devices as plain state. Copying a machine copies them, and what they learn
//! from outside comes through [`Input`](super::Input).

use super::interrupts::Controller;
pub use super::{gic::Gic, pl011::Pl011};
use crate::{
    Disk,
    device::{Loaded, Stored},
};

/// What answers at a range of addresses that is not RAM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// Every access is up to the outside: loads wait for an answer, stores are
    /// only reported. For hardware that somebody else models.
    External,
    /// A PL011 serial line.
    Uart(Pl011),
    /// Brings the interrupts of other devices and of the timers to the cores.
    /// A machine has one or none.
    Gic(Gic),
    /// A virtio block device, connected by virtio-mmio.
    Disk(Disk),
}

/// Who makes an access, for a device to which that matters.
#[derive(Clone, Copy)]
pub(super) struct Accessor {
    pub core: usize,
    /// Its timers whose interrupt lines are high, as a set of interrupts.
    pub timers: u128,
}

impl Device {
    /// To be called when it becomes part of a machine with so many cores.
    pub(super) fn connect(&mut self, cores: u8) {
        if let Self::Gic(gic) = self {
            gic.connect(cores);
        }
    }

    /// It as an interrupt controller, if it is one.
    pub(super) fn controller(&self) -> Option<&dyn Controller> {
        match self {
            Self::Gic(gic) => Some(gic),
            Self::External | Self::Uart(_) | Self::Disk(_) => None,
        }
    }

    pub(super) fn controller_mut(&mut self) -> Option<&mut dyn Controller> {
        match self {
            Self::Gic(gic) => Some(gic),
            Self::External | Self::Uart(_) | Self::Disk(_) => None,
        }
    }

    /// Whether it asks for an interrupt that a [`Gic`] can bring.
    pub(super) fn interrupt(&self) -> bool {
        match self {
            Self::Uart(uart) => uart.interrupt(),
            Self::Disk(disk) => disk.interrupt(),
            Self::External | Self::Gic(_) => false,
        }
    }

    /// Whether it has something of `size` bytes at `offset`.
    pub(super) fn answers(&self, offset: u64, size: u8) -> bool {
        match self {
            Self::External => true,
            Self::Uart(_) => Pl011::answers(offset, size),
            Self::Gic(_) => Gic::answers(offset, size),
            Self::Disk(disk) => !matches!(disk.load(offset, size), Loaded::Fault),
        }
    }

    /// Reads `size` bytes at `offset`.
    pub(super) fn load(&mut self, offset: u64, size: u8, by: Accessor) -> Loaded {
        match self {
            Self::External => Loaded::Ask,
            Self::Uart(uart) => uart.load(offset, size),
            Self::Gic(gic) => gic.load(by.core, offset, size, by.timers),
            Self::Disk(disk) => disk.load(offset, size),
        }
    }

    pub(super) fn store(&mut self, offset: u64, size: u8, value: u64, by: Accessor) -> Stored {
        match self {
            Self::External => Stored::Done,
            Self::Uart(uart) => uart.store(offset, size, value),
            Self::Gic(gic) => gic.store(by.core, offset, size, value),
            Self::Disk(disk) if size == 4 => disk.store(offset, value as u32),
            Self::Disk(_) => Stored::Fault,
        }
    }
}
