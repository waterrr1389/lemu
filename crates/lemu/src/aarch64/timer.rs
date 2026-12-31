//! The Generic Timer: two timers of each core, which compare the machine's
//! clock with a number and raise an interrupt from then on.

use super::{
    machine::{Core, Machine},
    sysreg::{
        CNTP_CTL, CNTP_CVAL, CNTP_TVAL, CNTPCT, CNTV_CTL, CNTV_CVAL, CNTV_TVAL, CNTVCT, ISR,
        MASK_F, MASK_I, PFR0, PFR0_GIC, is_of_interface,
    },
};
use crate::STEPS_PER_TICK;

// Bits of CNTP_CTL_EL0 and CNTV_CTL_EL0.
const ENABLE: u64 = 1;
const IMASK: u64 = 1 << 1;
const ISTATUS: u64 = 1 << 2;

/// The interrupts of the physical and the virtual timer.
const PHYSICAL: u8 = 30;
const VIRTUAL: u8 = 27;

/// One of the timers.
#[derive(Clone, Copy)]
struct Timer {
    interrupt: u8,
    control: u64,
    compare: u64,
}

impl Timer {
    /// Whether its condition holds at a time.
    fn is_met(self, time: u64) -> bool {
        self.control & ENABLE != 0 && time >= self.compare
    }

    fn can_interrupt(self) -> bool {
        self.control & (ENABLE | IMASK) == ENABLE
    }
}

impl Core {
    #[inline]
    fn timers(&self) -> [Timer; 2] {
        [
            Timer {
                interrupt: PHYSICAL,
                control: self.control::<CNTP_CTL>(),
                compare: self.control::<CNTP_CVAL>(),
            },
            Timer {
                interrupt: VIRTUAL,
                control: self.control::<CNTV_CTL>(),
                compare: self.control::<CNTV_CVAL>(),
            },
        ]
    }

    /// The timers whose interrupt lines are high at a time, as a set of
    /// interrupts.
    #[inline]
    pub fn lines(&self, time: u64) -> u128 {
        let timers = self.timers().into_iter();
        let high = timers.filter(|timer| timer.can_interrupt() && timer.is_met(time));
        high.fold(0, |all, timer| all | 1 << timer.interrupt)
    }

    /// The times after this one at which a line becomes high, in their order. A
    /// timer that is set to the largest number stays silent, so that the clock
    /// never jumps to its end.
    pub fn alarms(&self, time: u64) -> impl Iterator<Item = u64> + use<> {
        let mut alarms = self.timers().map(|timer| {
            let comes = timer.compare > time && timer.compare != u64::MAX;
            (timer.can_interrupt() && comes).then_some(timer.compare)
        });
        alarms.sort_unstable();
        alarms.into_iter().flatten()
    }
}

impl Machine {
    /// Value of the machine's 10 MHz clock, which the program finds in
    /// `CNTPCT_EL0` and `CNTVCT_EL0`. It follows the step count, and jumps ahead
    /// when the program sleeps until a timer interrupt.
    #[inline]
    pub fn time(&self) -> u64 {
        (self.steps / STEPS_PER_TICK).wrapping_add(self.clock)
    }

    /// The value of any system register of a core. `None` if there is none with
    /// this number.
    pub(super) fn read_control(&self, core: &Core, number: u16) -> Option<u64> {
        let status = |[physical, virt]: [Timer; 2]| {
            let timer = if number == CNTP_CTL { physical } else { virt };
            if timer.is_met(self.time()) {
                ISTATUS
            } else {
                0
            }
        };
        // As signed numbers, so that it is negative once the time is over.
        let left = |compare: u64| u64::from(compare.wrapping_sub(self.time()) as u32);
        Some(match number {
            CNTPCT | CNTVCT => self.time(),
            CNTP_CTL | CNTV_CTL => core.read(number)? | status(core.timers()),
            CNTP_TVAL => left(core.control::<CNTP_CVAL>()),
            CNTV_TVAL => left(core.control::<CNTV_CVAL>()),
            ISR => match self.signal_at(core, self.time()) {
                Some(signal) if signal.fast => MASK_F,
                Some(_) => MASK_I,
                None => 0,
            },
            PFR0 if self.gic3().is_some() => core.read(number)? | PFR0_GIC,
            _ if is_of_interface(number) => {
                let lines = core.lines(self.time());
                self.gic3()?.control(core.id.into(), number, lines)
            }
            _ => core.read(number)?,
        })
    }

    /// Changes the bits of a system register that can change. False if there is
    /// none with this number.
    pub(super) fn write_control(&mut self, number: u16, value: u64) -> bool {
        let compare = self.time().wrapping_add(value as i32 as u64);
        match number {
            _ if is_of_interface(number) => {
                let core = self.core.id.into();
                let gic = self.gic3_mut();
                gic.map(|gic| gic.set_control(core, number, value))
                    .is_some()
            }
            CNTP_TVAL => self.core.write(CNTP_CVAL, compare),
            CNTV_TVAL => self.core.write(CNTV_CVAL, compare),
            _ => self.core.write(number, value),
        }
    }
}
