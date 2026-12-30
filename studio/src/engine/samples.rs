//! Where a run was, taken now and then: enough to draw billions of steps.

use lemu::{Computer, history::Recording, riscv::Machine};

/// Samples kept at most.
const MOST: usize = 4096;

/// Positions, ascending, each with the program counter of the hart that goes on there,
/// and that hart. Every step of a short run is among
/// them. The longer the run, the fewer of its steps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Samples {
    points: Vec<(u64, u64, u8)>,
    /// Steps between two of them, on average.
    spacing: u64,
    next: u64,
}

impl Samples {
    /// Those that a recording has already, for a run that nobody sampled.
    pub fn of(recording: &Recording<Machine>) -> Self {
        let mut samples = Self::default();
        for state in recording.snapshots() {
            let hart = state.hart();
            samples.take(state.position(), state.pc_of(hart), hart);
        }
        // What comes next is sampled as if all before had been, or it would soon push
        // these few out.
        let steps = recording.end() - recording.start();
        samples.spacing = samples.spacing.max(steps / (MOST as u64 / 2));
        samples.next = recording.end();
        samples
    }

    pub fn points(&self) -> &[(u64, u64, u8)] {
        &self.points
    }

    /// To be called before every step with the machine's position, and the program
    /// counter and number of the hart that makes it.
    #[inline]
    pub fn see(&mut self, position: u64, pc: u64, hart: u8) {
        if position >= self.next {
            self.take(position, pc, hart);
        }
    }

    #[cold]
    fn take(&mut self, position: u64, pc: u64, hart: u8) {
        self.points.push((position, pc, hart));
        if self.points.len() > MOST {
            let mut index = 0;
            self.points.retain(|_| {
                index += 1;
                index % 2 == 1
            });
            self.spacing = self.spacing.max(1) * 2;
        }
        // Equal distances would always meet the same part of a loop that
        // happens to be as long.
        let uneven = match self.spacing {
            0 | 1 => 1,
            spacing => {
                let scattered = position.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
                spacing / 2 + scattered % (spacing + 1)
            }
        };
        self.next = position + uneven.max(1);
    }

    /// Those before a position, for a branch from there.
    pub fn until(&self, position: u64) -> Self {
        let kept = self.points.partition_point(|(at, ..)| *at < position);
        Self {
            points: self.points[..kept].to_vec(),
            spacing: self.spacing,
            next: position,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_run_is_kept_completely_and_a_long_one_evenly() {
        let mut samples = Samples::default();
        for position in 0..4000 {
            samples.see(position, position * 4, 0);
        }
        assert_eq!(samples.points().len(), 4000);

        let end = 10_000_000;
        for position in 4000..end {
            samples.see(position, position * 4, 0);
        }
        let points = samples.points();
        assert!(
            (MOST / 2..=MOST).contains(&points.len()),
            "{}",
            points.len()
        );
        let widest = points.windows(2).map(|p| p[1].0 - p[0].0).max().unwrap();
        assert!(widest <= 4 * end / points.len() as u64, "{widest}");

        let early = samples.until(5_000_000);
        assert!(early.points().last().unwrap().0 < 5_000_000);
    }

    #[test]
    fn a_loop_is_seen_in_its_true_proportions() {
        // A quarter of the time in one place, whatever the spacing.
        for length in [64, 256, 1000, 4096] {
            let mut samples = Samples::default();
            for position in 0..3_000_000 {
                samples.see(position, u64::from(position % length < length / 4), 0);
            }
            let points = samples.points();
            let there = points.iter().filter(|p| p.1 == 1).count() as f64;
            let share = there / points.len() as f64;
            assert!((0.2..0.3).contains(&share), "{share} for {length}");
        }
    }
}
