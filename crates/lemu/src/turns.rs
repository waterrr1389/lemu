//! How the harts of a machine take turns, whatever their instruction set. What
//! lets a hart go on, and what makes it give its turn away, is up to the machine.

/// Most harts that a machine can have.
pub(crate) const HARTS: u8 = 8;

/// How the harts of a machine take turns. A turn also ends when its hart sleeps,
/// or finds the value in memory that it stores there by an exchange: somebody has
/// the lock. The exchange is an `amoswap` on RISC-V, and on AArch64 a `SWP` or an
/// exclusive store that succeeds. There the turn also ends when the hart waits for
/// an event. Then the next one that is awake goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Turns {
    /// Steps of a turn, on average. At least 1.
    pub mean: u32,
    /// Lets turns have random lengths, from one step to twice the mean less one.
    /// They follow from this number, so the same one gives the same run.
    ///
    /// Without it every turn is as long as the others. That hides mistakes of
    /// programs whose harts depend on each other, because their loops fall into
    /// step with the turns.
    pub seed: Option<u64>,
}

impl Default for Turns {
    /// Random turns of 300 steps on average, always the same ones.
    ///
    /// A mistake that needs a switch in a short piece of a program shows the more
    /// often the shorter turns are, but each switch takes time of the host. At this
    /// length they cost a few percent more than very long turns.
    fn default() -> Self {
        Self {
            mean: 300,
            seed: Some(0),
        }
    }
}

/// The part of a machine's state that decides when a turn ends and whose is next.
#[derive(Clone, PartialEq)]
pub(crate) struct Order {
    harts: u8,
    turns: Turns,
    /// Decides about the lengths of the turns to come.
    random: u64,
    /// The position before which the present turn does not end by itself.
    end: u64,
}

impl Order {
    /// The first turn begins at position 0.
    pub fn new(harts: u8, turns: Turns) -> Result<Self, String> {
        if !(1..=HARTS).contains(&harts) {
            return Err(format!("a machine has 1 to {HARTS} harts"));
        }
        if turns.mean == 0 {
            return Err("a turn has at least one step".into());
        }
        let mut order = Self {
            harts,
            turns,
            random: 0,
            end: 0,
        };
        order.set(turns, 0);
        Ok(order)
    }

    #[inline]
    pub fn harts(&self) -> u8 {
        self.harts
    }

    /// The position at which the present turn ends by itself.
    #[inline]
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Lets harts take turns like this, beginning with a turn at `position`.
    pub fn set(&mut self, turns: Turns, position: u64) {
        self.turns = turns;
        self.random = turns.seed.unwrap_or(0);
        self.begin(position);
    }

    /// Begins a turn of the usual length.
    pub fn begin(&mut self, position: u64) {
        let length = self.length();
        self.begin_with(position, length);
    }

    /// Begins a turn of so many steps.
    pub fn begin_with(&mut self, position: u64, steps: u64) {
        self.end = position.saturating_add(steps);
    }

    /// Whether the present turn ends for the sake of others. One without an end goes
    /// on: it is that of the only hart, or of one that was told to go on alone.
    #[inline]
    pub fn can_be_given_away(&self) -> bool {
        self.end != u64::MAX
    }

    /// The hart that comes after `present` among those that can go on, which is
    /// `present` itself if it is the only one.
    #[inline]
    pub fn next(&self, present: u8, can: impl Fn(u8) -> bool) -> Option<u8> {
        let mut others = (1..=self.harts).map(|i| (present + i) % self.harts);
        others.find(|&hart| can(hart))
    }

    fn length(&mut self) -> u64 {
        if self.harts == 1 {
            return u64::MAX;
        }
        let mean = u64::from(self.turns.mean);
        if self.turns.seed.is_none() {
            return mean;
        }
        // SplitMix64, by Steele, Lea and Flood.
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.random;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        1 + (mixed ^ mixed >> 31) % (2 * mean - 1)
    }
}
