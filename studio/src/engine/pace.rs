//! How fast a machine is allowed to run.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Speed {
    /// As fast as this computer can.
    Unlimited,
    /// A multiple of the speed the machine itself would have.
    Real(f64),
    /// Steps in a second, slow enough to watch.
    Steps(f64),
}

/// A machine that fell behind by more than this does not hurry to catch up.
const LAG: Duration = Duration::from_millis(100);

/// How far a machine may get ahead, so that it is not interrupted at every step.
const LEAD: Duration = Duration::from_millis(2);

/// Compares how far a machine has come with how far it may be by now.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    speed: Speed,
    /// Host time, guest time and position at which counting began.
    since: (Instant, Duration, u64),
}

impl Pace {
    pub fn new(speed: Speed, now: Instant, guest: Duration, position: u64) -> Self {
        Self {
            speed,
            since: (now, guest, position),
        }
    }

    pub fn speed(&self) -> Speed {
        self.speed
    }

    /// Guest time at which a run that begins now has to be interrupted. Steps do
    /// not tell: a machine that sleeps passes any time in one.
    pub fn deadline(&self, now: Instant) -> Option<Duration> {
        let Speed::Real(factor) = self.speed else {
            return None;
        };
        let (began, guest, _) = self.since;
        let host = now.duration_since(began).as_secs_f64();
        let passed = Duration::try_from_secs_f64(host * factor).unwrap_or(Duration::MAX);
        Some(guest.saturating_add(passed).saturating_add(LEAD))
    }

    /// Steps the machine may take now, or how long it has to wait first.
    pub fn allowance(
        &mut self,
        now: Instant,
        guest: Duration,
        position: u64,
    ) -> Result<u64, Duration> {
        let (began, guest_then, position_then) = self.since;
        let host = now.duration_since(began).as_secs_f64();
        // Both in seconds of host time, which makes them comparable.
        let (used, steps) = match self.speed {
            Speed::Unlimited => return Ok(u64::MAX),
            Speed::Real(factor) => {
                let guest = guest.saturating_sub(guest_then).as_secs_f64();
                (guest / factor, u64::MAX)
            }
            Speed::Steps(rate) => {
                let taken = position.saturating_sub(position_then) as f64;
                // The first step comes at once: somebody asked for it.
                let due = (host * rate).floor() + 1. - taken;
                (taken / rate, due.max(1.) as u64)
            }
        };
        let ahead = used - host;
        if ahead > 0. {
            return Err(Duration::try_from_secs_f64(ahead).unwrap_or(Duration::MAX));
        }
        if -ahead > LAG.as_secs_f64() {
            *self = Self::new(self.speed, now, guest, position);
            return Ok(if steps == u64::MAX { steps } else { 1 });
        }
        Ok(steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn real_time_waits_for_the_host() {
        let start = Instant::now();
        let mut pace = Pace::new(Speed::Real(2.), start, SECOND, 0);
        assert_eq!(pace.allowance(start, SECOND, 0), Ok(u64::MAX));
        // Two guest seconds at double speed are one host second.
        assert_eq!(pace.allowance(start, 3 * SECOND, 9), Err(SECOND));
        assert_eq!(pace.allowance(start + SECOND, 3 * SECOND, 9), Ok(u64::MAX));
    }

    #[test]
    fn the_deadline_follows_the_host() {
        let start = Instant::now();
        let pace = Pace::new(Speed::Real(0.5), start, SECOND, 0);
        assert_eq!(pace.deadline(start + 4 * SECOND), Some(3 * SECOND + LEAD));
        let pace = Pace::new(Speed::Unlimited, start, SECOND, 0);
        assert_eq!(pace.deadline(start), None);
    }

    #[test]
    fn a_step_rate_is_kept() {
        let start = Instant::now();
        let mut pace = Pace::new(Speed::Steps(10.), start, Duration::ZERO, 100);
        assert_eq!(pace.allowance(start, Duration::ZERO, 100), Ok(1));
        let wait = pace.allowance(start, Duration::ZERO, 101).unwrap_err();
        assert!(wait.abs_diff(SECOND / 10) < Duration::from_micros(1));
        let later = start + Duration::from_millis(150);
        assert_eq!(pace.allowance(later, Duration::ZERO, 101), Ok(1));
    }

    #[test]
    fn lost_time_is_not_caught_up() {
        let start = Instant::now();
        let mut pace = Pace::new(Speed::Real(1.), start, Duration::ZERO, 0);
        let later = start + 60 * SECOND;
        assert!(pace.allowance(later, Duration::ZERO, 0).is_ok());
        assert_eq!(pace.allowance(later, SECOND, 9), Err(SECOND));
        let mut pace = Pace::new(Speed::Steps(1000.), start, Duration::ZERO, 0);
        assert_eq!(pace.allowance(later, Duration::ZERO, 0), Ok(1));
    }
}
