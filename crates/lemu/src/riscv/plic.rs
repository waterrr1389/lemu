//! Platform-level interrupt controller, by the RISC-V PLIC specification: it
//! collects the interrupts of devices and hands them to the hart one by one.

use super::csr::{MEI, SEI};

/// Sources, with number 0, which stands for none.
pub(super) const SOURCES: usize = 96;
/// Priorities and thresholds have three bits.
const PRIORITY: u32 = 7;
/// Who can be interrupted: machine mode and supervisor mode of the hart. The
/// specification calls them contexts 0 and 1.
const LEVELS: [u64; 2] = [MEI, SEI];

/// Sets of sources are numbers with a bit for each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plic {
    /// Number of the source and address of the device, for each that is
    /// connected.
    pub(super) wires: Vec<(u8, u64)>,
    priorities: Vec<u8>,
    /// Requests that nobody has claimed. They stay even if the device changes
    /// its mind.
    pending: u128,
    /// Claimed and not completed. Until then, a source cannot ask again.
    claimed: u128,
    enabled: [u128; 2],
    thresholds: [u8; 2],
}

impl Plic {
    /// `wires` has the number of a source, from 1 to 95, and the address of the
    /// device that is connected to it.
    pub fn new(wires: Vec<(u8, u64)>) -> Self {
        Self {
            wires,
            priorities: vec![0; SOURCES],
            pending: 0,
            claimed: 0,
            enabled: [0; 2],
            thresholds: [0; 2],
        }
    }

    /// Notes the sources in `high`, which ask for an interrupt now.
    pub(super) fn look(&mut self, high: u128) {
        self.pending |= high & !self.claimed;
    }

    /// The most important request for a level, with its priority. Of equal
    /// ones, the lowest number comes first.
    fn best(&self, level: usize) -> Option<(usize, u8)> {
        let mut waiting = self.pending & self.enabled[level];
        let mut best = None;
        while waiting != 0 {
            let source = waiting.trailing_zeros() as usize;
            waiting &= waiting - 1;
            let priority = self.priorities[source];
            if priority > best.map_or(0, |(_, priority)| priority) {
                best = Some((source, priority));
            }
        }
        best
    }

    /// The external interrupts it raises, as bits of `mip`.
    pub(super) fn interrupts(&self) -> u64 {
        if self.pending == 0 {
            return 0;
        }
        let raised = |level: &usize| {
            let best = self.best(*level);
            best.is_some_and(|(_, priority)| priority > self.thresholds[*level])
        };
        let levels = (0..2).filter(raised);
        levels.map(|level| LEVELS[level]).sum()
    }

    /// The register at an offset that is a multiple of four. Those that do not
    /// exist are zero.
    pub(super) fn load(&mut self, offset: u64) -> u32 {
        let index = (offset / 4) as usize;
        let word = |set: u128, index: usize| (set >> (32 * index)) as u32;
        match Register::at(offset) {
            Some(Register::Priority) => self.priorities[index].into(),
            Some(Register::Pending(index)) => word(self.pending, index),
            Some(Register::Enabled(level, index)) => word(self.enabled[level], index),
            Some(Register::Threshold(level)) => self.thresholds[level].into(),
            Some(Register::Claim(level)) => {
                // The threshold decides only about the interrupt.
                let source = self.best(level).map_or(0, |(source, _)| source);
                let bit = 1 << source & !1;
                self.pending &= !bit;
                self.claimed |= bit;
                source as u32
            }
            None => 0,
        }
    }

    pub(super) fn store(&mut self, offset: u64, value: u32) {
        let priority = (value & PRIORITY) as u8;
        match Register::at(offset) {
            Some(Register::Priority) if offset > 0 => {
                self.priorities[(offset / 4) as usize] = priority;
            }
            Some(Register::Enabled(level, index)) => {
                let shift = 32 * index;
                let kept = self.enabled[level] & !(0xffff_ffff << shift);
                self.enabled[level] = (kept | u128::from(value) << shift) & !1;
            }
            Some(Register::Threshold(level)) => self.thresholds[level] = priority,
            // Completes it, if the level can have claimed it.
            Some(Register::Claim(level)) if (value as usize) < SOURCES => {
                self.claimed &= !(1 << value & self.enabled[level]);
            }
            _ => {}
        }
    }
}

enum Register {
    Priority,
    /// Index of the 32 sources in the word.
    Pending(usize),
    /// Level, and index of the 32 sources in the word.
    Enabled(usize, usize),
    Threshold(usize),
    Claim(usize),
}

impl Register {
    fn at(offset: u64) -> Option<Self> {
        const WORDS: u64 = SOURCES as u64 / 32;
        // Each level has a block of 0x80 bytes, or one of 0x1000 bytes.
        let enabled = (offset.wrapping_sub(0x2000) / 0x80, offset % 0x80 / 4);
        let control = (offset.wrapping_sub(0x20_0000) / 0x1000, offset % 0x1000);
        Some(match offset {
            0..0x1000 if offset / 4 < SOURCES as u64 => Self::Priority,
            0x1000..0x1080 if offset % 0x80 / 4 < WORDS => {
                Self::Pending((offset % 0x80 / 4) as usize)
            }
            0x2000..0x2100 if enabled.1 < WORDS => {
                Self::Enabled(enabled.0 as usize, enabled.1 as usize)
            }
            0x20_0000..0x20_2000 if control.1 == 0 => Self::Threshold(control.0 as usize),
            0x20_0000..0x20_2000 if control.1 == 4 => Self::Claim(control.0 as usize),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THRESHOLD: u64 = 0x20_1000;
    const CLAIM: u64 = 0x20_1004;

    /// Sources 3, 10 and 40 with priorities 1, 2 and 2, for supervisor mode.
    fn plic() -> Plic {
        let mut plic = Plic::new(vec![]);
        for (source, priority) in [(3, 1), (10, 2), (40, 2)] {
            plic.store(4 * source, priority);
        }
        plic.store(0x2080, 1 << 3 | 1 << 10);
        plic.store(0x2084, 1 << (40 - 32));
        plic
    }

    #[test]
    fn requests_are_claimed_by_priority_and_then_by_number() {
        let mut plic = plic();
        assert_eq!((plic.interrupts(), plic.load(CLAIM)), (0, 0));
        plic.look(1 << 3 | 1 << 10 | 1 << 40);
        assert_eq!(plic.interrupts(), SEI);
        assert_eq!((plic.load(0x1000), plic.load(0x1004)), (0x408, 0x100));
        for source in [10, 40, 3, 0] {
            assert_eq!(plic.load(CLAIM), source);
        }
        assert_eq!(plic.interrupts(), 0);
        // Machine mode has enabled nothing.
        assert_eq!(plic.load(0x20_0004), 0);
    }

    #[test]
    fn a_source_asks_again_only_after_completion() {
        let mut plic = plic();
        plic.look(1 << 10);
        assert_eq!(plic.load(CLAIM), 10);
        plic.look(1 << 10);
        assert_eq!(plic.interrupts(), 0);
        // Neither another level nor another number completes it.
        plic.store(0x20_0004, 10);
        plic.store(CLAIM, 3);
        plic.store(CLAIM, 1000);
        plic.look(1 << 10);
        assert_eq!(plic.interrupts(), 0);
        plic.store(CLAIM, 10);
        assert_eq!(plic.interrupts(), 0);
        plic.look(1 << 10);
        assert_eq!(plic.interrupts(), SEI);
        // It stays although the device no longer asks.
        plic.look(0);
        assert_eq!(plic.load(CLAIM), 10);
    }

    #[test]
    fn the_threshold_holds_back_the_interrupt_but_not_the_claim() {
        let mut plic = plic();
        plic.look(1 << 10);
        plic.store(THRESHOLD, 2);
        assert_eq!(plic.interrupts(), 0);
        plic.store(THRESHOLD, 1);
        assert_eq!(plic.interrupts(), SEI);
        plic.store(THRESHOLD, 7);
        assert_eq!(plic.load(CLAIM), 10);
    }

    #[test]
    fn priority_zero_never_interrupts() {
        let mut plic = plic();
        plic.store(4 * 10, 8);
        assert_eq!(plic.load(4 * 10), 0);
        plic.look(1 << 10);
        assert_eq!((plic.interrupts(), plic.load(CLAIM)), (0, 0));
        assert_eq!(plic.load(0x1000), 1 << 10);
    }

    #[test]
    fn registers_that_do_not_exist_are_zero() {
        let mut plic = plic();
        let before = plic.clone();
        for offset in [
            0,
            4 * 96,
            0x100c,
            0x1000,
            0x210c,
            0x2100,
            0x20_1008,
            0x20_2004,
        ] {
            plic.store(offset, !0);
            assert_eq!(plic.load(offset), 0, "{offset:#x}");
        }
        assert_eq!(plic, before);
        plic.store(0x2000, !0);
        assert_eq!(plic.load(0x2000), !1);
    }
}
