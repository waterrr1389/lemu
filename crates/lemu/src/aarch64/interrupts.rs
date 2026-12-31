//! What the interrupt controllers of all versions have in common: how interrupts
//! are numbered, which states they have, and when one is important enough to be
//! signalled. Registers belong to the controllers, and so does the choice of the
//! most important interrupt, for which the versions have different rules.

/// Interrupts: 16 SGIs, 16 PPIs and 64 SPIs.
pub(super) const COUNT: u32 = 96;
/// The first SPI.
pub(super) const FIRST_SPI: u32 = 32;
/// How many SPIs there are.
pub(super) const SPIS: u8 = (COUNT - FIRST_SPI) as u8;

// Sets of interrupts are numbers with a bit for each.
pub(super) const SGI_SET: u128 = 0xffff;
/// Those that each processor has for itself.
pub(super) const PRIVATE_SET: u128 = 0xffff_ffff;
pub(super) const SPI_SET: u128 = ((1 << COUNT) - 1) & !PRIVATE_SET;

/// There is no interrupt to acknowledge.
pub(super) const NONE: u32 = 1023;

/// Bits of a priority that exist.
pub(super) const PRIORITY: u8 = 0xf8;
/// The priority of a processor that handles no interrupt.
pub(super) const IDLE: u8 = 0xff;
/// The least binary point.
pub(super) const LEAST_POINT: u8 = 2;

pub(super) fn bit(id: u32) -> u128 {
    1 << id
}

/// The bits of 32 interrupts, of those that begin at the `index`th such group.
pub(super) fn word(set: u128, index: u64) -> u32 {
    set.checked_shr(32 * index as u32).unwrap_or(0) as u32
}

/// What the machine asks an interrupt controller for.
pub(super) trait Controller {
    /// Number of the SPI and address of the device, for each that is connected.
    fn wires(&self) -> &[(u8, u64)];

    /// What a processor is told now. `timers` are its PPIs whose lines are high.
    fn signal(&self, core: usize, timers: u128) -> Option<Signal>;

    /// Takes note of the devices that ask for an interrupt now, with a bit for
    /// each SPI.
    fn look(&mut self, asking: u64);

    /// Makes an SPI pending until it is acknowledged.
    fn raise(&mut self, spi: u8);
}

/// What a processor is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Signal {
    /// The interrupt.
    pub id: u8,
    /// It is an FIQ, and not an IRQ.
    pub fast: bool,
}

/// States of interrupts, as sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct States {
    /// Those in group 1.
    pub groups: u128,
    pub enabled: u128,
    /// Those that stay pending until they are acknowledged, whatever the device
    /// does: after an edge, or because a program said so.
    pub latched: u128,
    pub active: u128,
}

/// What decides whether an interrupt is important enough for a processor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Priorities {
    /// Only what is more important than this is signalled.
    pub mask: u8,
    /// The binary points for group 0 and group 1.
    pub points: [u8; 2],
    /// The priorities in use for each group, with a bit for each.
    pub running: [u32; 2],
}

impl Default for Priorities {
    fn default() -> Self {
        Self {
            mask: 0,
            points: [LEAST_POINT, LEAST_POINT + 1],
            running: [0; 2],
        }
    }
}

// `common` is whether the binary point of group 0 is that of both groups (CBPR).
impl Priorities {
    /// The bits of a priority that count for whether an interrupt can come during
    /// another one: `GIC_PriorityMask` of the GICv2, and `GroupBits` of the GICv3.
    fn grouping(&self, group: usize, common: bool) -> u8 {
        let point = match group {
            1 if !common => self.points[1] - 1,
            _ => self.points[0],
        };
        (0xff00_u16 >> (7 - point)) as u8
    }

    /// The priority of what the processor handles.
    pub fn running(&self) -> u8 {
        match self.running[0] | self.running[1] {
            0 => IDLE,
            running => (running.trailing_zeros() as u8) << PRIORITY.trailing_zeros(),
        }
    }

    /// Whether an interrupt of this group and priority is signalled, if its group is
    /// enabled.
    pub fn signals(&self, group: usize, priority: u8, common: bool) -> bool {
        let running = self.running();
        priority < self.mask
            && (running == IDLE || priority < running & self.grouping(group, common))
    }

    /// Takes the priority of an interrupt into use.
    pub fn begin(&mut self, group: usize, priority: u8, common: bool) {
        let level = (priority & self.grouping(group, common)) >> PRIORITY.trailing_zeros();
        self.running[group] |= 1 << level;
    }

    /// Gives up the highest priority in use of a group.
    pub fn end(&mut self, group: usize) {
        let running = &mut self.running[group];
        *running &= running.wrapping_sub(1);
    }
}
