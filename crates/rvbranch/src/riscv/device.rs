//! Devices as plain state. Copying a machine copies them, and what they learn
//! from outside comes through [`Input`](super::Input).

use std::collections::VecDeque;

/// Steps for each tick of the 10 MHz clock: the machine behaves like one that
/// executes 100 million instructions per second.
pub const STEPS_PER_TICK: u64 = 10;
const TICKS_PER_MICROSECOND: u64 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Device {
    /// Every access is up to the outside: loads wait for an answer, stores are
    /// only reported. For hardware that somebody else models.
    External,
    /// A word load asks the outside for a number, a byte store prints a
    /// character. For programs without drivers.
    Port,
    /// Software interrupt, `mtimecmp` and `mtime`, laid out as by SiFive.
    Clint(Clint),
    /// A 16550 serial line without interrupts.
    Uart(Uart),
    /// Microseconds since the start, as a 64-bit number that can only be read.
    Microseconds,
    /// Key events, oldest first: AM's key code, with bit 15 set if the key went
    /// down. Reading takes one away; zero means there is none.
    Keyboard(VecDeque<u16>),
    /// Size of the screen, and where programs report a complete picture.
    Display(Display),
    /// Ends the run: 0x5555 is success, `code << 16 | 0x3333` a failure.
    Finisher,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clint {
    pub software: bool,
    pub compare: u64,
}

impl Default for Clint {
    fn default() -> Self {
        Self {
            software: false,
            compare: u64::MAX,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Uart {
    pub received: VecDeque<u8>,
    /// Registers that only remember what was written: IER, LCR, MCR and SCR,
    /// and the divisor.
    ier: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    divisor: u16,
}

/// A screen that shows a part of RAM, 32 bits for each pixel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    pub width: u16,
    pub height: u16,
    /// Address of the top left pixel.
    pub pixels: u64,
    /// Pictures reported complete.
    pub frames: u64,
}

impl Display {
    pub fn new(width: u16, height: u16, pixels: u64) -> Self {
        Self {
            width,
            height,
            pixels,
            frames: 0,
        }
    }

    /// Size of the picture in memory.
    pub fn bytes(&self) -> u64 {
        4 * u64::from(self.width) * u64::from(self.height)
    }
}

/// `size` bytes at `offset` of a 64-bit register, if they lie inside it.
fn part(register: u64, offset: u64, size: u8) -> Loaded {
    if offset + u64::from(size) > 8 {
        return Loaded::Fault;
    }
    let mask = u64::MAX >> (64 - 8 * u32::from(size));
    Loaded::Value(register >> (8 * offset) & mask)
}

pub(super) enum Loaded {
    Value(u64),
    /// The value has to come from outside.
    Ask,
    Fault,
}

pub(super) enum Stored {
    Done,
    Print(u8),
    Halt(u64),
    SetTime(u64),
    Fault,
}

impl Device {
    /// Whether atomic instructions work on it. The others would lose what a
    /// load took from them when they refuse the store.
    pub(super) fn has_atomics(&self) -> bool {
        matches!(self, Self::External | Self::Clint(_))
    }

    /// Reads `size` bytes at `offset`. `time` is the machine's clock.
    pub(super) fn load(&mut self, offset: u64, size: u8, time: u64) -> Loaded {
        match self {
            Self::External => Loaded::Ask,
            Self::Port if (offset, size) == (0, 4) => Loaded::Ask,
            Self::Clint(clint) => {
                let register = match offset & !7 {
                    0 => clint.software.into(),
                    0x4000 => clint.compare,
                    0xbff8 => time,
                    _ => return Loaded::Fault,
                };
                match (size, offset % 8) {
                    (8, 0) => Loaded::Value(register),
                    (4, at @ (0 | 4)) => Loaded::Value(register >> (8 * at) & 0xffff_ffff),
                    _ => Loaded::Fault,
                }
            }
            Self::Uart(uart) if size == 1 => uart
                .load(offset)
                .map_or(Loaded::Fault, |value| Loaded::Value(value.into())),
            Self::Microseconds => part(time / TICKS_PER_MICROSECOND, offset, size),
            Self::Keyboard(events) if offset == 0 && size <= 4 => {
                part(events.pop_front().unwrap_or(0).into(), 0, size)
            }
            // The second word reads as zero: no picture waits to be shown.
            Self::Display(display) => {
                let shape = u64::from(display.width) << 16 | u64::from(display.height);
                part(shape, offset, size)
            }
            _ => Loaded::Fault,
        }
    }

    pub(super) fn store(&mut self, offset: u64, size: u8, value: u64, time: u64) -> Stored {
        match self {
            Self::External => Stored::Done,
            Self::Port if (offset, size) == (0, 1) => Stored::Print(value as u8),
            Self::Clint(clint) => {
                let merge = |old: u64| match (size, offset % 8) {
                    (8, 0) => Some(value),
                    (4, 0) => Some(old >> 32 << 32 | value),
                    (4, 4) => Some(old & 0xffff_ffff | value << 32),
                    _ => None,
                };
                match offset & !7 {
                    0 => match merge(clint.software.into()) {
                        Some(value) => clint.software = value & 1 == 1,
                        None => return Stored::Fault,
                    },
                    0x4000 => match merge(clint.compare) {
                        Some(value) => clint.compare = value,
                        None => return Stored::Fault,
                    },
                    0xbff8 => return merge(time).map_or(Stored::Fault, Stored::SetTime),
                    _ => return Stored::Fault,
                }
                Stored::Done
            }
            Self::Uart(uart) if size == 1 => uart.store(offset, value as u8),
            // The first word is the size, which cannot be changed.
            Self::Display(display) if size <= 4 => {
                if offset >= 4 && value != 0 {
                    display.frames += 1;
                }
                Stored::Done
            }
            Self::Finisher if offset == 0 && size >= 2 => match value & 0xffff {
                0x5555 => Stored::Halt(0),
                0x3333 => Stored::Halt(value >> 16 & 0xffff),
                _ => Stored::Done,
            },
            _ => Stored::Fault,
        }
    }
}

impl Uart {
    /// DLAB: the first two registers are the divisor.
    fn divisor_shown(&self) -> bool {
        self.lcr & 0x80 != 0
    }

    fn load(&mut self, offset: u64) -> Option<u8> {
        Some(match offset {
            0 if self.divisor_shown() => self.divisor as u8,
            0 => self.received.pop_front().unwrap_or(0),
            1 if self.divisor_shown() => (self.divisor >> 8) as u8,
            1 => self.ier,
            2 => 1,
            3 => self.lcr,
            4 => self.mcr,
            // The transmitter is always empty.
            5 => 0x60 | u8::from(!self.received.is_empty()),
            6 => 0xb0,
            7 => self.scr,
            _ => return None,
        })
    }

    fn store(&mut self, offset: u64, value: u8) -> Stored {
        match offset {
            0 if self.divisor_shown() => self.divisor = self.divisor & 0xff00 | u16::from(value),
            0 => return Stored::Print(value),
            1 if self.divisor_shown() => {
                self.divisor = self.divisor & 0xff | u16::from(value) << 8;
            }
            1 => self.ier = value & 0xf,
            3 => self.lcr = value,
            4 => self.mcr = value,
            7 => self.scr = value,
            // FIFO control, and writes to the read-only status registers.
            2 | 5 | 6 => {}
            _ => return Stored::Fault,
        }
        Stored::Done
    }
}
