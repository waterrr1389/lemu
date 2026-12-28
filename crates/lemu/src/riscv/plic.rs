//! Platform-level interrupt controller, by the RISC-V PLIC specification: it
//! collects the interrupts of devices and hands them to the harts one by one.

use super::csr::{MEI, SEI};

/// Sources, with number 0, which stands for none.
pub(super) const SOURCES: usize = 96;
/// Priorities and thresholds have three bits.
const PRIORITY: u32 = 7;
/// The levels of a hart that can be interrupted: machine mode and supervisor
/// mode. Each is a context, and those of hart 1 come after those of hart 0.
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
    contexts: Vec<Context>,
}

/// What one level of one hart wants to hear.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Context {
    enabled: u128,
    threshold: u8,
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
            contexts: vec![Context::default(); LEVELS.len()],
        }
    }

    /// Gives it the contexts of so many harts.
    pub(super) fn connect(&mut self, harts: u8) {
        let count = LEVELS.len() * usize::from(harts);
        self.contexts.resize(count, Context::default());
    }

    /// Notes the sources in `high`, which ask for an interrupt now.
    pub(super) fn look(&mut self, high: u128) {
        self.pending |= high & !self.claimed;
    }

    /// The most important request for a context, with its priority. Of equal
    /// ones, the lowest number comes first.
    fn best(&self, context: &Context) -> Option<(usize, u8)> {
        let mut waiting = self.pending & context.enabled;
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

    /// The external interrupts it raises for a hart, as bits of `mip`.
    pub(super) fn interrupts(&self, hart: u8) -> u64 {
        if self.pending == 0 {
            return 0;
        }
        let contexts = &self.contexts[LEVELS.len() * usize::from(hart)..];
        let raised = |(context, _): &(&Context, u64)| {
            let best = self.best(context);
            best.is_some_and(|(_, priority)| priority > context.threshold)
        };
        let levels = contexts.iter().zip(LEVELS).filter(raised);
        levels.map(|(_, interrupt)| interrupt).sum()
    }

    /// The register at an offset that is a multiple of four. Those that do not
    /// exist are zero.
    pub(super) fn load(&mut self, offset: u64) -> u32 {
        let index = (offset / 4) as usize;
        let word = |set: u128, index: usize| (set >> (32 * index)) as u32;
        match Register::at(offset, self.contexts.len()) {
            Some(Register::Priority) => self.priorities[index].into(),
            Some(Register::Pending(index)) => word(self.pending, index),
            Some(Register::Enabled(context, index)) => word(self.contexts[context].enabled, index),
            Some(Register::Threshold(context)) => self.contexts[context].threshold.into(),
            Some(Register::Claim(context)) => {
                // The threshold decides only about the interrupt.
                let best = self.best(&self.contexts[context]);
                let source = best.map_or(0, |(source, _)| source);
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
        match Register::at(offset, self.contexts.len()) {
            Some(Register::Priority) if offset > 0 => {
                self.priorities[(offset / 4) as usize] = priority;
            }
            Some(Register::Enabled(context, index)) => {
                let shift = 32 * index;
                let enabled = &mut self.contexts[context].enabled;
                let kept = *enabled & !(0xffff_ffff << shift);
                *enabled = (kept | u128::from(value) << shift) & !1;
            }
            Some(Register::Threshold(context)) => self.contexts[context].threshold = priority,
            // Completes it, if the context can have claimed it.
            Some(Register::Claim(context)) if (value as usize) < SOURCES => {
                self.claimed &= !(1 << value & self.contexts[context].enabled);
            }
            _ => {}
        }
    }
}

enum Register {
    Priority,
    /// Index of the 32 sources in the word.
    Pending(usize),
    /// Context, and index of the 32 sources in the word.
    Enabled(usize, usize),
    Threshold(usize),
    Claim(usize),
}

impl Register {
    /// The one at an offset, for so many contexts.
    fn at(offset: u64, contexts: usize) -> Option<Self> {
        const WORDS: u64 = SOURCES as u64 / 32;
        // Each context has a block of 0x80 bytes, or one of 0x1000 bytes.
        let enabled = (offset.wrapping_sub(0x2000) / 0x80, offset % 0x80 / 4);
        let control = (offset.wrapping_sub(0x20_0000) / 0x1000, offset % 0x1000);
        let exists = |context: u64| context < contexts as u64;
        Some(match offset {
            0..0x1000 if offset / 4 < SOURCES as u64 => Self::Priority,
            0x1000..0x1080 if offset % 0x80 / 4 < WORDS => {
                Self::Pending((offset % 0x80 / 4) as usize)
            }
            0x2000.. if exists(enabled.0) && enabled.1 < WORDS => {
                Self::Enabled(enabled.0 as usize, enabled.1 as usize)
            }
            0x20_0000.. if exists(control.0) && control.1 == 0 => {
                Self::Threshold(control.0 as usize)
            }
            0x20_0000.. if exists(control.0) && control.1 == 4 => Self::Claim(control.0 as usize),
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
        assert_eq!((plic.interrupts(0), plic.load(CLAIM)), (0, 0));
        plic.look(1 << 3 | 1 << 10 | 1 << 40);
        assert_eq!(plic.interrupts(0), SEI);
        assert_eq!((plic.load(0x1000), plic.load(0x1004)), (0x408, 0x100));
        for source in [10, 40, 3, 0] {
            assert_eq!(plic.load(CLAIM), source);
        }
        assert_eq!(plic.interrupts(0), 0);
        // Machine mode has enabled nothing.
        assert_eq!(plic.load(0x20_0004), 0);
    }

    #[test]
    fn a_source_asks_again_only_after_completion() {
        let mut plic = plic();
        plic.look(1 << 10);
        assert_eq!(plic.load(CLAIM), 10);
        plic.look(1 << 10);
        assert_eq!(plic.interrupts(0), 0);
        // Neither another level nor another number completes it.
        plic.store(0x20_0004, 10);
        plic.store(CLAIM, 3);
        plic.store(CLAIM, 1000);
        plic.look(1 << 10);
        assert_eq!(plic.interrupts(0), 0);
        plic.store(CLAIM, 10);
        assert_eq!(plic.interrupts(0), 0);
        plic.look(1 << 10);
        assert_eq!(plic.interrupts(0), SEI);
        // It stays although the device no longer asks.
        plic.look(0);
        assert_eq!(plic.load(CLAIM), 10);
    }

    #[test]
    fn the_threshold_holds_back_the_interrupt_but_not_the_claim() {
        let mut plic = plic();
        plic.look(1 << 10);
        plic.store(THRESHOLD, 2);
        assert_eq!(plic.interrupts(0), 0);
        plic.store(THRESHOLD, 1);
        assert_eq!(plic.interrupts(0), SEI);
        plic.store(THRESHOLD, 7);
        assert_eq!(plic.load(CLAIM), 10);
    }

    #[test]
    fn priority_zero_never_interrupts() {
        let mut plic = plic();
        plic.store(4 * 10, 8);
        assert_eq!(plic.load(4 * 10), 0);
        plic.look(1 << 10);
        assert_eq!((plic.interrupts(0), plic.load(CLAIM)), (0, 0));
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

    #[test]
    fn a_request_goes_to_the_first_hart_that_claims_it() {
        let mut plic = plic();
        plic.connect(3);
        // Machine mode of hart 1 and supervisor mode of hart 2, contexts 2 and 5.
        plic.store(0x2100, 1 << 10);
        plic.store(0x2280, 1 << 10);
        plic.store(0x20_5000, 2);
        plic.look(1 << 10);
        let raised = |plic: &Plic| [0, 1, 2].map(|hart| plic.interrupts(hart));
        assert_eq!(raised(&plic), [SEI, MEI, 0]);
        plic.store(0x20_5000, 0);
        assert_eq!(raised(&plic), [SEI, MEI, SEI]);
        assert_eq!(plic.load(0x20_5004), 10);
        assert_eq!(raised(&plic), [0; 3]);
        assert_eq!((plic.load(0x20_2004), plic.load(CLAIM)), (0, 0));
        // Context 6 would be of hart 3.
        plic.store(0x2300, !0);
        plic.store(0x20_6000, !0);
        assert_eq!((plic.load(0x2300), plic.load(0x20_6000)), (0, 0));
    }
}
