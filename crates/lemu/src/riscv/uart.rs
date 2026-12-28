//! A 16550 serial line.

use super::device::Stored;
use std::collections::VecDeque;

/// Characters that the FIFO holds.
const FIFO: usize = 16;

/// Enabled interrupts (IER).
const RECEIVED: u8 = 1 << 0;
const TRANSMITTED: u8 = 1 << 1;
/// MCR: what is sent comes back, and the line is cut off.
const LOOPBACK: u8 = 1 << 4;

/// Sending takes no time, so the transmitter is always empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Uart {
    /// Characters that the program has not read. However many there are, none
    /// is lost: they count as still on the line until they are read, also if
    /// the program clears the FIFO.
    pub received: VecDeque<u8>,
    ier: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    divisor: u16,
    fifo: bool,
    /// Characters that raise an interrupt for received data.
    trigger: u8,
    /// The transmitter has become empty, and the program has not been told.
    sent: bool,
}

impl Uart {
    /// DLAB: the first two registers are the divisor.
    fn divisor_shown(&self) -> bool {
        self.lcr & 0x80 != 0
    }

    /// The most urgent reason for an interrupt, as IIR shows it.
    fn cause(&self) -> Option<u8> {
        if self.ier & RECEIVED != 0 && !self.received.is_empty() {
            // Fewer characters than wanted are reported after some time. Here
            // that is at once.
            let few = self.fifo && self.received.len() < self.trigger.into();
            Some(if few { 0xc } else { 4 })
        } else if self.ier & TRANSMITTED != 0 && self.sent {
            Some(2)
        } else {
            None
        }
    }

    /// Whether it asks for an interrupt.
    pub(super) fn interrupt(&self) -> bool {
        self.cause().is_some()
    }

    pub(super) fn load(&mut self, offset: u64) -> Option<u8> {
        Some(match offset {
            0 if self.divisor_shown() => self.divisor as u8,
            0 => self.received.pop_front().unwrap_or(0),
            1 if self.divisor_shown() => (self.divisor >> 8) as u8,
            1 => self.ier,
            2 => {
                let cause = self.cause();
                if cause == Some(2) {
                    self.sent = false;
                }
                cause.unwrap_or(1) | if self.fifo { 0xc0 } else { 0 }
            }
            3 => self.lcr,
            4 => self.mcr,
            5 => 0x60 | u8::from(!self.received.is_empty()),
            // The modem is ready, or shows our own signals: RTS, DTR, OUT1 and
            // OUT2 come back as CTS, DSR, RI and DCD.
            6 if self.mcr & LOOPBACK == 0 => 0xb0,
            6 => (self.mcr & 2) << 3 | (self.mcr & 1) << 5 | (self.mcr & 0xc) << 4,
            7 => self.scr,
            _ => return None,
        })
    }

    pub(super) fn store(&mut self, offset: u64, value: u8) -> Stored {
        match offset {
            0 if self.divisor_shown() => self.divisor = self.divisor & 0xff00 | u16::from(value),
            0 => {
                self.sent = true;
                if self.mcr & LOOPBACK == 0 {
                    return Stored::Print(value);
                }
                if self.received.len() < FIFO {
                    self.received.push_back(value);
                }
            }
            1 if self.divisor_shown() => {
                self.divisor = self.divisor & 0xff | u16::from(value) << 8;
            }
            1 => {
                // Enabling the interrupt while the transmitter is empty raises
                // it.
                self.sent |= value & !self.ier & TRANSMITTED != 0;
                self.ier = value & 0xf;
            }
            2 => {
                self.fifo = value & 1 != 0;
                self.trigger = [1, 4, 8, 14][usize::from(value >> 6)];
            }
            3 => self.lcr = value,
            4 => self.mcr = value & 0x1f,
            7 => self.scr = value,
            // The status registers cannot be written.
            5 | 6 => {}
            _ => return Stored::Fault,
        }
        Stored::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(uart: &mut Uart, offset: u64) -> u8 {
        uart.load(offset).unwrap()
    }

    fn store(uart: &mut Uart, offset: u64, value: u8) {
        assert!(matches!(uart.store(offset, value), Stored::Done));
    }

    #[test]
    fn received_characters_interrupt_until_they_are_read() {
        let mut uart = Uart::default();
        uart.received.extend(*b"ab");
        assert!(!uart.interrupt());
        assert_eq!(load(&mut uart, 2), 1);
        store(&mut uart, 1, 1);
        assert!(uart.interrupt());
        assert_eq!(load(&mut uart, 2), 4);
        assert_eq!((load(&mut uart, 5), load(&mut uart, 0)), (0x61, b'a'));
        assert!(uart.interrupt());
        assert_eq!((load(&mut uart, 0), load(&mut uart, 5)), (b'b', 0x60));
        assert!(!uart.interrupt());
    }

    #[test]
    fn a_fifo_tells_whether_it_has_as_many_as_wanted() {
        let mut uart = Uart::default();
        store(&mut uart, 1, 1);
        store(&mut uart, 2, 0x41);
        assert_eq!(load(&mut uart, 2), 0xc1);
        uart.received.extend(*b"abc");
        assert_eq!(load(&mut uart, 2), 0xcc);
        // Clearing the FIFO loses nothing.
        store(&mut uart, 2, 0x47);
        uart.received.push_back(b'd');
        assert_eq!(load(&mut uart, 2), 0xc4);
        assert_eq!(load(&mut uart, 0), b'a');
    }

    #[test]
    fn an_empty_transmitter_interrupts_once() {
        let mut uart = Uart::default();
        store(&mut uart, 1, 2);
        assert!(uart.interrupt());
        assert_eq!(load(&mut uart, 2), 2);
        assert!(!uart.interrupt());
        // Enabling what is enabled changes nothing.
        store(&mut uart, 1, 2);
        assert!(!uart.interrupt());
        assert!(matches!(uart.store(0, b'x'), Stored::Print(b'x')));
        assert!(uart.interrupt());
        // Something more urgent hides it without ending it.
        store(&mut uart, 1, 3);
        uart.received.push_back(b'a');
        assert_eq!(load(&mut uart, 2), 4);
        load(&mut uart, 0);
        assert_eq!((load(&mut uart, 2), load(&mut uart, 2)), (2, 1));
    }

    #[test]
    fn loopback_returns_what_is_sent() {
        let mut uart = Uart::default();
        assert_eq!(load(&mut uart, 6), 0xb0);
        store(&mut uart, 4, 0x1a);
        assert_eq!(load(&mut uart, 6), 0x90);
        for _ in 0..100 {
            store(&mut uart, 0, 7);
        }
        assert_eq!(uart.received.len(), FIFO);
        assert_eq!(load(&mut uart, 0), 7);
    }

    #[test]
    fn the_divisor_hides_two_registers() {
        let mut uart = Uart::default();
        store(&mut uart, 1, 1);
        store(&mut uart, 3, 0x83);
        store(&mut uart, 0, 3);
        store(&mut uart, 1, 2);
        assert_eq!((load(&mut uart, 0), load(&mut uart, 1)), (3, 2));
        store(&mut uart, 3, 3);
        assert_eq!((load(&mut uart, 0), load(&mut uart, 1)), (0, 1));
        assert!(uart.load(8).is_none());
    }
}
