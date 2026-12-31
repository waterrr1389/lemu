//! A PL011 serial line, by its Technical Reference Manual (DDI 0183).

use crate::device::{Loaded, Stored};
use std::collections::VecDeque;

/// Characters that the FIFO holds.
const FIFO: usize = 16;

// Offsets of the registers.
const DR: u64 = 0x00;
const ECR: u64 = 0x04;
const FR: u64 = 0x18;
const ILPR: u64 = 0x20;
const IBRD: u64 = 0x24;
const FBRD: u64 = 0x28;
const LCR_H: u64 = 0x2c;
const CR: u64 = 0x30;
const IFLS: u64 = 0x34;
const IMSC: u64 = 0x38;
const RIS: u64 = 0x3c;
const MIS: u64 = 0x40;
const ICR: u64 = 0x44;
const DMACR: u64 = 0x48;
/// The identification of the part and of its maker, one byte in each register up
/// to the last one of the device.
const ID: u64 = 0xfe0;
const ID_BYTES: [u8; 8] = [0x11, 0x10, 0x14, 0x00, 0x0d, 0xf0, 0x05, 0xb1];

/// DR and ECR: a character was lost, because the FIFO was full.
const DR_OVERRUN: u16 = 1 << 11;
const ECR_OVERRUN: u32 = 1 << 3;
// FR.
const NOTHING_RECEIVED: u32 = 1 << 4;
const RECEIVER_FULL: u32 = 1 << 6;
const NOTHING_TO_SEND: u32 = 1 << 7;
/// LCR_H: the FIFOs are in use. Without them there is place for one character.
const FIFO_ENABLED: u8 = 1 << 4;
/// CR: what is sent comes back, too.
const LOOPBACK: u16 = 1 << 7;
/// CR has no other bits.
const CR_BITS: u16 = 0xff87;

// Interrupts.
/// The first four are changes of the modem's signals; these are where FR has RI,
/// CTS, DCD and DSR.
const MODEM_SIGNALS: [u32; 4] = [8, 0, 2, 1];
/// As many characters have arrived as IFLS asks for.
const RECEIVED: u16 = 1 << 4;
const TRANSMITTED: u16 = 1 << 5;
/// Some characters are there, and no more arrive.
const TIMEOUT: u16 = 1 << 6;
const OVERRUN: u16 = 1 << 10;
const INTERRUPTS: u16 = 0x7ff;

/// A PL011 serial line.
///
/// Sending takes no time, so the transmitter is always empty. It sends and
/// receives whether CR enables it or not: there is no firmware that could have
/// done so, and programs for QEMU's board leave it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pl011 {
    /// Characters that the program has not read, as DR will show them. However
    /// many arrive from outside, none is lost: those that the FIFO has no place
    /// for count as still on the line.
    received: VecDeque<u16>,
    /// Whether one was lost that came back, which the next one in the FIFO tells.
    lost: bool,
    /// The same until ECR is written.
    overrun: bool,
    ilpr: u8,
    ibrd: u16,
    fbrd: u8,
    lcr: u8,
    cr: u16,
    ifls: u8,
    /// Enabled interrupts (IMSC).
    enabled: u16,
    /// Those that wait to be cleared (RIS).
    raised: u16,
    dmacr: u8,
}

impl Default for Pl011 {
    fn default() -> Self {
        Self {
            received: VecDeque::new(),
            lost: false,
            overrun: false,
            ilpr: 0,
            ibrd: 0,
            fbrd: 0,
            lcr: 0,
            cr: 0x300,
            ifls: 0x12,
            enabled: 0,
            raised: 0,
            dmacr: 0,
        }
    }
}

impl Pl011 {
    fn capacity(&self) -> usize {
        if self.lcr & FIFO_ENABLED != 0 {
            FIFO
        } else {
            1
        }
    }

    /// Characters in the FIFO that raise an interrupt.
    fn trigger(&self) -> usize {
        if self.lcr & FIFO_ENABLED == 0 {
            return 1;
        }
        match self.ifls >> 3 {
            0 => FIFO / 8,
            1 => FIFO / 4,
            2 => FIFO / 2,
            3 => FIFO * 3 / 4,
            // The rest is reserved.
            _ => FIFO * 7 / 8,
        }
    }

    /// The modem's signals, where FR has them. There is no modem, but a line
    /// that comes back brings our own: RTS, DTR, OUT1 and OUT2 as CTS, DSR, DCD
    /// and RI.
    fn modem(&self) -> u32 {
        if self.cr & LOOPBACK == 0 {
            return 0;
        }
        let signal = |from: u16, to: u32| u32::from(self.cr >> from & 1) << to;
        signal(11, 0) | signal(10, 1) | signal(12, 2) | signal(13, 8)
    }

    /// The characters that the program has not read, the oldest first.
    pub fn unread(&self) -> impl Iterator<Item = u8> {
        // The upper bits tell of errors.
        self.received.iter().map(|&character| character as u8)
    }

    /// A character arrives from outside.
    pub(super) fn receive(&mut self, byte: u8) {
        self.received.push_back(byte.into());
        if self.received.len() <= self.capacity() {
            self.has_arrived();
        }
    }

    /// To be called when one more character is in the FIFO. The next one is
    /// always late enough for the timeout.
    fn has_arrived(&mut self) {
        let level = self.received.len().min(self.capacity());
        if std::mem::take(&mut self.lost) {
            self.received[level - 1] |= DR_OVERRUN;
        }
        if level == self.trigger() {
            self.raised |= RECEIVED;
        }
        self.time_out();
    }

    /// The mask acts as an enable for this interrupt, also in RIS.
    fn time_out(&mut self) {
        if !self.received.is_empty() {
            self.raised |= self.enabled & TIMEOUT;
        }
    }

    fn take(&mut self) -> u32 {
        let on_line = self.received.len() > self.capacity();
        let Some(character) = self.received.pop_front() else {
            return 0;
        };
        let left = self.received.len().min(self.capacity());
        if left - usize::from(on_line) < self.trigger() {
            self.raised &= !RECEIVED;
        }
        if on_line {
            self.has_arrived();
        } else if left > 0 {
            self.time_out();
        } else {
            self.raised &= !TIMEOUT;
        }
        character.into()
    }

    fn send(&mut self, byte: u8) -> Stored {
        self.raised |= TRANSMITTED;
        if self.cr & LOOPBACK != 0 {
            if self.received.len() < self.capacity() {
                self.receive(byte);
            } else {
                (self.lost, self.overrun) = (true, true);
                self.raised |= OVERRUN;
            }
        }
        Stored::Print(byte)
    }

    /// Whether it asks for an interrupt.
    pub(super) fn interrupt(&self) -> bool {
        self.raised & self.enabled != 0
    }

    /// Whether an access is one that the registers have. It begins with the
    /// lowest byte of one.
    pub(super) fn answers(offset: u64, size: u8) -> bool {
        offset.is_multiple_of(4) && size <= 4
    }

    pub(super) fn load(&mut self, offset: u64, size: u8) -> Loaded {
        if !Self::answers(offset, size) {
            return Loaded::Fault;
        }
        let value = match offset {
            DR => self.take(),
            ECR if self.overrun => ECR_OVERRUN,
            FR => {
                let empty = self.received.is_empty();
                let full = self.received.len() >= self.capacity();
                self.modem()
                    | NOTHING_TO_SEND
                    | if empty { NOTHING_RECEIVED } else { 0 }
                    | if full { RECEIVER_FULL } else { 0 }
            }
            ILPR => self.ilpr.into(),
            IBRD => self.ibrd.into(),
            FBRD => self.fbrd.into(),
            LCR_H => self.lcr.into(),
            CR => self.cr.into(),
            IFLS => self.ifls.into(),
            IMSC => self.enabled.into(),
            RIS => self.raised.into(),
            MIS => (self.raised & self.enabled).into(),
            DMACR => self.dmacr.into(),
            ID.. => ID_BYTES[(offset - ID) as usize / 4 % ID_BYTES.len()].into(),
            _ => 0,
        };
        let mask = u32::MAX >> (32 - 8 * u32::from(size));
        Loaded::Value((value & mask).into())
    }

    /// A register gets the whole value, however many bytes were stored.
    pub(super) fn store(&mut self, offset: u64, size: u8, value: u64) -> Stored {
        if !Self::answers(offset, size) {
            return Stored::Fault;
        }
        match offset {
            DR => return self.send(value as u8),
            ECR => self.overrun = false,
            ILPR => self.ilpr = value as u8,
            IBRD => self.ibrd = value as u16,
            FBRD => self.fbrd = value as u8 & 0x3f,
            LCR_H => {
                let changed = (self.lcr ^ value as u8) & FIFO_ENABLED != 0;
                self.lcr = value as u8;
                // What has been received arrives again, in the other FIFO.
                if changed && self.received.len() >= self.trigger() {
                    self.raised |= RECEIVED;
                }
            }
            CR => {
                let before = self.modem();
                self.cr = value as u16 & CR_BITS;
                let changed = before ^ self.modem();
                for (interrupt, signal) in MODEM_SIGNALS.into_iter().enumerate() {
                    self.raised |= ((changed >> signal & 1) as u16) << interrupt;
                }
            }
            IFLS => self.ifls = value as u8 & 0x3f,
            IMSC => {
                let before = self.enabled;
                self.enabled = value as u16 & INTERRUPTS;
                if self.enabled & !before & TIMEOUT != 0 {
                    self.time_out();
                }
            }
            ICR => self.raised &= !(value as u16),
            DMACR => self.dmacr = value as u8 & 7,
            // The others cannot be written.
            _ => {}
        }
        Stored::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(uart: &mut Pl011, offset: u64) -> u64 {
        match uart.load(offset, 4) {
            Loaded::Value(value) => value,
            _ => panic!("no value at {offset:#x}"),
        }
    }

    fn store(uart: &mut Pl011, offset: u64, value: u64) {
        assert!(matches!(uart.store(offset, 4, value), Stored::Done));
    }

    fn with_fifo() -> Pl011 {
        let mut uart = Pl011::default();
        store(&mut uart, LCR_H, 0x70);
        uart
    }

    const NOTHING: u64 = (NOTHING_TO_SEND | NOTHING_RECEIVED) as u64;

    #[test]
    fn a_receive_interrupt_waits_for_the_level_that_is_set() {
        for (level, characters) in [(0, 2), (1, 4), (2, 8), (3, 12), (4, 14)] {
            let mut uart = with_fifo();
            store(&mut uart, IFLS, level << 3);
            for _ in 1..characters {
                uart.receive(b'a');
            }
            assert_eq!(load(&mut uart, RIS), 0, "level {level}");
            uart.receive(b'a');
            assert_eq!(load(&mut uart, RIS), RECEIVED.into(), "level {level}");
            assert_eq!(load(&mut uart, MIS), 0);
            store(&mut uart, IMSC, RECEIVED.into());
            assert_eq!(load(&mut uart, MIS), RECEIVED.into());
            // One more changes nothing, and one less than the level ends it.
            uart.receive(b'a');
            load(&mut uart, DR);
            assert_eq!(load(&mut uart, MIS), RECEIVED.into());
            load(&mut uart, DR);
            assert_eq!(load(&mut uart, RIS), 0, "level {level}");
        }
    }

    #[test]
    fn a_character_that_stays_is_reported_after_the_timeout() {
        let mut uart = with_fifo();
        uart.receive(b'a');
        uart.receive(b'b');
        // This one is not even raised before it is enabled.
        assert_eq!(load(&mut uart, RIS), 0);
        store(&mut uart, IMSC, TIMEOUT.into());
        assert_eq!(load(&mut uart, MIS), TIMEOUT.into());
        store(&mut uart, ICR, TIMEOUT.into());
        assert_eq!(load(&mut uart, RIS), 0);
        // The other character waits as well.
        assert_eq!(load(&mut uart, DR), b'a'.into());
        assert_eq!(load(&mut uart, MIS), TIMEOUT.into());
        assert_eq!(load(&mut uart, DR), b'b'.into());
        assert_eq!(load(&mut uart, RIS), 0);
    }

    #[test]
    fn nothing_is_lost_that_the_fifo_has_no_place_for() {
        let mut uart = Pl011::default();
        uart.receive(b'a');
        assert_eq!(
            load(&mut uart, FR),
            (NOTHING_TO_SEND | RECEIVER_FULL).into()
        );
        uart.receive(b'b');
        store(&mut uart, ICR, INTERRUPTS.into());
        // The next one leaves the line and is news.
        assert_eq!(load(&mut uart, DR), b'a'.into());
        assert_eq!(load(&mut uart, RIS), RECEIVED.into());
        store(&mut uart, LCR_H, FIFO_ENABLED.into());
        assert_eq!(load(&mut uart, FR), NOTHING_TO_SEND.into());
        assert_eq!(load(&mut uart, DR), b'b'.into());
        assert_eq!(load(&mut uart, FR), NOTHING);
        assert_eq!(load(&mut uart, DR), 0);
    }

    #[test]
    fn what_the_program_has_not_read_can_be_seen() {
        let mut uart = Pl011::default();
        uart.receive(b'a');
        uart.receive(b'b');
        assert_eq!(uart.unread().collect::<Vec<_>>(), b"ab");
        assert_eq!(load(&mut uart, DR), b'a'.into());
        assert_eq!(uart.unread().collect::<Vec<_>>(), b"b");
    }

    #[test]
    fn without_a_fifo_the_first_character_interrupts() {
        let mut uart = with_fifo();
        uart.receive(b'a');
        assert_eq!(load(&mut uart, RIS), 0);
        store(&mut uart, LCR_H, 0);
        assert_eq!(load(&mut uart, RIS), RECEIVED.into());
    }

    #[test]
    fn a_character_too_many_is_told_and_leaves_the_others() {
        let mut uart = with_fifo();
        store(&mut uart, CR, LOOPBACK.into());
        for i in 0..20 {
            assert!(matches!(uart.store(DR, 4, i), Stored::Print(_)));
        }
        assert_eq!(
            load(&mut uart, RIS),
            (RECEIVED | TRANSMITTED | OVERRUN).into()
        );
        assert_eq!(load(&mut uart, ECR), ECR_OVERRUN.into());
        // DR tells it with the next one that there is a place for.
        assert_eq!(load(&mut uart, DR), 0);
        for i in [20, 21] {
            uart.receive(i);
        }
        for i in 1..16 {
            assert_eq!(load(&mut uart, DR), i);
        }
        assert_eq!(load(&mut uart, DR), u64::from(DR_OVERRUN) | 20);
        assert_eq!(load(&mut uart, DR), 21);
        assert_eq!(load(&mut uart, FR), NOTHING);
        assert_eq!(load(&mut uart, ECR), ECR_OVERRUN.into());
        store(&mut uart, ECR, 0);
        assert_eq!(load(&mut uart, ECR), 0);
    }

    #[test]
    fn a_line_that_comes_back_brings_the_signals_of_the_modem() {
        let mut uart = Pl011::default();
        store(&mut uart, CR, 1 << 10);
        assert_eq!(load(&mut uart, FR), NOTHING);
        let looped = |bits: u64| u64::from(LOOPBACK) | bits;
        store(&mut uart, CR, looped(1 << 10)); // DTR
        assert_eq!(load(&mut uart, FR), NOTHING | 1 << 1); // DSR
        assert_eq!(load(&mut uart, RIS), 1 << 3);
        // What goes away is a change, too.
        store(&mut uart, ICR, INTERRUPTS.into());
        store(&mut uart, CR, looped(1 << 13)); // OUT2
        assert_eq!(load(&mut uart, FR), NOTHING | 1 << 8); // RI
        assert_eq!(load(&mut uart, RIS), 1 << 3 | 1);
        store(&mut uart, ICR, INTERRUPTS.into());
        store(&mut uart, CR, looped(3 << 11)); // RTS and OUT1
        assert_eq!(load(&mut uart, FR), NOTHING | 1 | 1 << 2); // CTS and DCD
        assert_eq!(load(&mut uart, RIS), 1 | 1 << 1 | 1 << 2);
    }

    #[test]
    fn sending_prints_and_interrupts_once() {
        let mut uart = Pl011::default();
        assert!(matches!(uart.store(DR, 1, 0x141), Stored::Print(b'A')));
        assert_eq!(load(&mut uart, RIS), TRANSMITTED.into());
        assert_eq!(load(&mut uart, FR), NOTHING);
        store(&mut uart, ICR, TRANSMITTED.into());
        assert_eq!(load(&mut uart, RIS), 0);
    }

    #[test]
    fn an_access_begins_with_a_register() {
        let mut uart = Pl011::default();
        store(&mut uart, IMSC, 0x7ff);
        assert!(matches!(uart.load(IMSC, 1), Loaded::Value(0xff)));
        assert!(matches!(uart.load(IMSC, 2), Loaded::Value(0x7ff)));
        assert!(matches!(uart.load(IMSC, 8), Loaded::Fault));
        assert!(matches!(uart.load(IMSC + 1, 1), Loaded::Fault));
        assert!(matches!(uart.store(IMSC + 2, 2, 0), Stored::Fault));
        // The registers without a name read as zero.
        assert_eq!(load(&mut uart, 0x100), 0);
        assert_eq!(load(&mut uart, 0xffc), 0xb1);
    }
}
