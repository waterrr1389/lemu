//! What a session needs from a machine beyond [`Computer`]. This is the only
//! place in Studio that knows instruction sets apart.

use rvbranch::{Computer, Input, Machine, Snapshot, riscv::nemu};
use std::time::Duration;

/// Something a person does to a machine from outside.
#[derive(Clone, Debug, PartialEq)]
pub enum Stimulus {
    /// The number a waiting load asked for.
    Answer(u64),
    /// A character typed on the console.
    Typed(u8),
    /// A key of the machine's keyboard, by the name the machine gives it.
    Key {
        name: String,
        down: bool,
    },
    Interrupt(u8),
}

pub trait Guest: Computer {
    /// Time inside the machine since it was made.
    fn elapsed(&self) -> Duration;
    /// `None` if this machine has nothing that could receive it.
    fn input(&self, stimulus: Stimulus) -> Option<Self::Input>;
}

impl Guest for Machine {
    fn elapsed(&self) -> Duration {
        Duration::from_nanos(self.time().saturating_mul(100))
    }

    fn input(&self, stimulus: Stimulus) -> Option<Input> {
        Some(match stimulus {
            Stimulus::Answer(value) => Input::Answer(value),
            Stimulus::Typed(byte) => Input::Serial(byte),
            Stimulus::Key { name, down } => Input::Key {
                code: nemu::key_code(&name)?,
                down,
            },
            Stimulus::Interrupt(cause) => Input::Interrupt(cause),
        })
    }
}

/// A machine at one instant, of any kind, for looking only.
pub trait Instant: Send + Sync {
    fn position(&self) -> u64;
    fn pc(&self) -> u64;
    fn register(&self, index: u8) -> u64;
    /// False if any byte is not memory.
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;
    fn screen(&self) -> Option<rvbranch::Screen>;
}

impl<C: Guest> Instant for Snapshot<C> {
    fn position(&self) -> u64 {
        (**self).position()
    }
    fn pc(&self) -> u64 {
        (**self).pc()
    }
    fn register(&self, index: u8) -> u64 {
        (**self).register(index)
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        (**self).read(addr, buf)
    }
    fn screen(&self) -> Option<rvbranch::Screen> {
        (**self).screen()
    }
}
