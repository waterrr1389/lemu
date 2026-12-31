//! A GICv2 interrupt controller, by its architecture specification (IHI 0048B)
//! and without the Security Extensions. It collects the interrupts of devices and
//! timers, and tells each processor of the most important one.
//!
//! What the specification leaves to the implementation:
//!
//! - There are 32 levels of priority, the upper five bits of the eight. So
//!   `GICC_APR0` has a bit for each, and binary points begin at 2.
//! - SGIs are always enabled. PPIs are level-sensitive, as those of the timers
//!   are, and this cannot be changed.
//! - A group that `GICD_CTLR` disables hides the interrupts of the other one that
//!   are less important than its own. `GICC_HPPIR` does not ask whether the CPU
//!   interface would signal the interrupt.
//! - Of interrupts with the same priority, the lowest number comes first, and of
//!   the same SGI that from the lowest processor.
//! - Halfwords can be accessed where bytes can. Any other size is an error.

use crate::device::{Loaded, Stored};

/// Interrupts: 16 SGIs, 16 PPIs and 64 SPIs.
const COUNT: u32 = 96;
/// The first SPI.
const FIRST_SPI: u32 = 32;
/// How many SPIs there are.
pub(super) const SPIS: u8 = (COUNT - FIRST_SPI) as u8;

// Sets of interrupts are numbers with a bit for each.
const SGI_SET: u128 = 0xffff;
/// Those that each processor has for itself.
const PRIVATE_SET: u128 = 0xffff_ffff;
const SPI_SET: u128 = ((1 << COUNT) - 1) & !PRIVATE_SET;

/// There is no interrupt to acknowledge.
const NONE: u32 = 1023;
/// There is one of group 1, which the register is not for.
const OTHER_GROUP: u32 = 1022;

/// Bits of a priority that exist.
const PRIORITY: u8 = 0xf8;
/// The priority of a processor that handles no interrupt.
const IDLE: u8 = 0xff;
/// The least binary point.
const LEAST_POINT: u8 = 2;

// Offsets in the distributor. Registers with a bit for each interrupt take 0x80
// bytes each.
const CTLR: u64 = 0x000;
const TYPER: u64 = 0x004;
const IGROUPR: u64 = 0x080;
const ISENABLER: u64 = 0x100;
const ICENABLER: u64 = 0x180;
const ISPENDR: u64 = 0x200;
const ICPENDR: u64 = 0x280;
const ISACTIVER: u64 = 0x300;
const ICACTIVER: u64 = 0x380;
const IPRIORITYR: u64 = 0x400;
const ITARGETSR: u64 = 0x800;
const ICFGR: u64 = 0xc00;
const ICFGR_END: u64 = 0xd00;
const SGIR: u64 = 0xf00;
const CPENDSGIR: u64 = 0xf10;
const SPENDSGIR: u64 = 0xf20;
const SPENDSGIR_END: u64 = 0xf30;
/// The identification, one byte in each register up to the last one. It says
/// that this is a GICv2, not who made it (4.3.18).
const ID: u64 = 0xfd0;
const ID_BYTES: [u8; 12] = [0x04, 0, 0, 0, 0x90, 0xb4, 0x2b, 0, 0x0d, 0xf0, 0x05, 0xb1];
pub(super) const DISTRIBUTOR_END: u64 = 0x1000;

/// Where the CPU interface begins, and the offsets in it.
pub(super) const INTERFACE: u64 = 0x1_0000;
const PMR: u64 = 0x04;
const BPR: u64 = 0x08;
const IAR: u64 = 0x0c;
const EOIR: u64 = 0x10;
const RPR: u64 = 0x14;
const HPPIR: u64 = 0x18;
const ABPR: u64 = 0x1c;
const AIAR: u64 = 0x20;
const AEOIR: u64 = 0x24;
const AHPPIR: u64 = 0x28;
const APR0: u64 = 0xd0;
const IIDR: u64 = 0xfc;
const DIR: u64 = 0x1000;
/// Bytes from the start of the distributor to the end of the CPU interface.
pub(super) const SIZE: u64 = 0x1_2000;

// Bits of GICC_CTLR. The lowest two enable the groups, as in GICD_CTLR.
/// GICC_IAR is for both groups.
const ACK_CTL: u32 = 1 << 2;
/// Group 0 is signalled as FIQ.
const FIQ_EN: u32 = 1 << 3;
/// GICC_BPR is for both groups.
const CBPR: u32 = 1 << 4;
/// The end of an interrupt does not deactivate it.
const EOI_MODE: u32 = 1 << 9;
/// These, and those that say what to do with signals from outside the
/// controller, of which there are none.
const INTERFACE_BITS: u32 = 0x3ff;

/// A GICv2 interrupt controller: the distributor, and from offset 0x10000 on the
/// CPU interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gic {
    /// Number of the SPI and address of the device, for each that is connected.
    pub(super) wires: Vec<(u8, u64)>,
    /// The groups that are forwarded to the processors.
    control: u32,
    /// The SPIs, which all processors have in common.
    shared: States,
    /// The SPIs whose devices ask for one now.
    asking: u128,
    /// The SPIs that are edge-triggered.
    edges: u128,
    priorities: [u8; SPIS as usize],
    /// The processors that each SPI is for, with a bit for each. With one processor,
    /// every SPI is for that one, and these stay 0.
    targets: [u8; SPIS as usize],
    /// What there is for each processor.
    cores: Vec<Core>,
}

/// States of interrupts, as sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct States {
    /// Those in group 1.
    groups: u128,
    enabled: u128,
    /// Those that stay pending until they are acknowledged, whatever the device
    /// does: after an edge, or because a program said so.
    latched: u128,
    active: u128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Core {
    /// The SGIs and PPIs.
    own: States,
    priorities: [u8; FIRST_SPI as usize],
    /// The processors that have sent each SGI, with a bit for each.
    senders: [u8; 16],
    /// GICC_CTLR.
    control: u32,
    /// Only what is more important than this is signalled.
    mask: u8,
    /// The binary points for group 0 and group 1.
    points: [u8; 2],
    /// The priorities in use for each group, with a bit for each.
    running: [u32; 2],
}

impl Default for Core {
    fn default() -> Self {
        Self {
            own: States {
                enabled: SGI_SET,
                ..States::default()
            },
            priorities: [0; FIRST_SPI as usize],
            senders: [0; 16],
            control: 0,
            mask: 0,
            points: [LEAST_POINT, LEAST_POINT + 1],
            running: [0; 2],
        }
    }
}

/// What a processor is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Signal {
    /// The interrupt.
    pub id: u8,
    /// It is an FIQ, and not an IRQ.
    pub fast: bool,
}

fn bit(id: u32) -> u128 {
    1 << id
}

/// The bits of 32 interrupts, of those that begin at the `index`th such group.
fn word(set: u128, index: u64) -> u32 {
    set.checked_shr(32 * index as u32).unwrap_or(0) as u32
}

impl Core {
    /// The bits of a priority that count for whether an interrupt can come during
    /// another one (`GIC_PriorityMask`).
    fn grouping(&self, group: usize) -> u8 {
        let point = match group {
            1 if self.control & CBPR == 0 => self.points[1] - 1,
            _ => self.points[0],
        };
        (0xff00_u16 >> (7 - point)) as u8
    }

    /// The priority of what the processor handles.
    fn running(&self) -> u8 {
        match self.running[0] | self.running[1] {
            0 => IDLE,
            running => (running.trailing_zeros() as u8) << PRIORITY.trailing_zeros(),
        }
    }

    /// Whether an interrupt of this group and priority is signalled.
    fn signals(&self, group: usize, priority: u8) -> bool {
        let running = self.running();
        self.control >> group & 1 == 1
            && priority < self.mask
            && (running == IDLE || priority < running & self.grouping(group))
    }
}

impl Gic {
    /// `wires` has the number of an SPI, from 0 to 63, and the address of the
    /// device that is connected to it.
    pub fn new(wires: Vec<(u8, u64)>) -> Self {
        Self {
            wires,
            control: 0,
            shared: States::default(),
            asking: 0,
            edges: 0,
            priorities: [0; SPIS as usize],
            targets: [0; SPIS as usize],
            cores: vec![Core::default()],
        }
    }

    /// To be called when it becomes part of a machine with so many processors.
    pub(super) fn connect(&mut self, cores: u8) {
        self.cores.resize(cores.into(), Core::default());
    }

    /// The processors that there are, with a bit for each.
    fn present(&self) -> u8 {
        u8::MAX >> (8 - self.cores.len())
    }

    /// Takes note of the devices that ask for an interrupt now, with a bit for
    /// each SPI.
    pub(super) fn look(&mut self, asking: u64) {
        let asking = u128::from(asking) << FIRST_SPI;
        self.shared.latched |= asking & !self.asking & self.edges;
        self.asking = asking;
    }

    /// Makes an SPI pending until it is acknowledged.
    pub(super) fn raise(&mut self, spi: u8) {
        self.shared.latched |= bit(FIRST_SPI + u32::from(spi));
    }

    /// The interrupts that are pending, active or not, with the SGIs and PPIs of one
    /// processor. `timers` are its PPIs whose lines are high.
    fn pending(&self, core: &Core, timers: u128) -> u128 {
        let sent = core.senders.iter().rev();
        let sent = sent.fold(0, |all, &senders| all << 1 | u128::from(senders != 0));
        core.own.latched | self.shared.latched | self.asking & !self.edges | timers | sent
    }

    fn priority(&self, core: &Core, id: u32) -> u8 {
        match id.checked_sub(FIRST_SPI) {
            Some(spi) => self.priorities[spi as usize],
            None => core.priorities[id as usize],
        }
    }

    /// 0 or 1.
    fn group(&self, core: &Core, id: u32) -> usize {
        ((core.own.groups | self.shared.groups) >> id & 1) as usize
    }

    /// Whether an interrupt goes to a processor.
    fn is_for(&self, core: usize, id: u32) -> bool {
        let spi = id.checked_sub(FIRST_SPI);
        let targets = spi.map(|spi| self.targets[spi as usize]);
        self.cores.len() == 1 || targets.is_none_or(|targets| targets >> core & 1 == 1)
    }

    /// The most important interrupt that the distributor forwards to a processor,
    /// with its group and priority (`HighestPriorityPendingInterrupt`).
    fn best(&self, number: usize, timers: u128) -> Option<(u32, usize, u8)> {
        let core = &self.cores[number];
        let enabled = core.own.enabled | self.shared.enabled;
        let active = core.own.active | self.shared.active;
        let mut waiting = self.pending(core, timers) & enabled & !active;
        let mut best = None;
        while waiting != 0 {
            let id = waiting.trailing_zeros();
            waiting &= waiting - 1;
            if !self.is_for(number, id) {
                continue;
            }
            let priority = self.priority(core, id);
            if best.is_none_or(|(_, least)| priority < least) {
                best = Some((id, priority));
            }
        }
        let (id, priority) = best?;
        let group = self.group(core, id);
        (self.control >> group & 1 == 1).then_some((id, group, priority))
    }

    /// What a processor is told now.
    pub(super) fn signal(&self, core: usize, timers: u128) -> Option<Signal> {
        let (id, group, priority) = self.best(core, timers)?;
        let core = &self.cores[core];
        core.signals(group, priority).then_some(Signal {
            id: id as u8,
            fast: group == 0 && core.control & FIQ_EN != 0,
        })
    }

    /// What GICC_IAR or GICC_HPPIR show of an interrupt, or their aliases for
    /// group 1. The first of the two is whether that is the interrupt itself.
    fn shown(core: &Core, id: u32, group: usize, alias: bool) -> (bool, u32) {
        match (group, alias) {
            (0, true) => (false, NONE),
            (1, false) if core.control & ACK_CTL == 0 => (false, OTHER_GROUP),
            _ => {
                let senders = core.senders.get(id as usize);
                let sender = senders.map_or(0, |senders| senders.trailing_zeros());
                (true, sender << 10 | id)
            }
        }
    }

    /// A read of GICC_HPPIR or its alias.
    fn highest(&self, core: usize, timers: u128, alias: bool) -> u32 {
        let best = self.best(core, timers);
        let core = &self.cores[core];
        best.map_or(NONE, |(id, group, _)| Self::shown(core, id, group, alias).1)
    }

    /// A read of GICC_IAR or its alias, which begins to handle the interrupt.
    fn acknowledge(&mut self, core: usize, timers: u128, alias: bool) -> u32 {
        let state = &self.cores[core];
        let best = self.best(core, timers);
        let Some((id, group, priority)) = best.filter(|best| state.signals(best.1, best.2)) else {
            return NONE;
        };
        let (is_it, shown) = Self::shown(state, id, group, alias);
        if is_it {
            let core = &mut self.cores[core];
            let level = (priority & core.grouping(group)) >> PRIORITY.trailing_zeros();
            core.running[group] |= 1 << level;
            if let Some(senders) = core.senders.get_mut(id as usize) {
                *senders &= *senders - 1;
            }
            let states = if id < FIRST_SPI {
                &mut core.own
            } else {
                &mut self.shared
            };
            states.latched &= !bit(id);
            states.active |= bit(id);
        }
        shown
    }

    /// A write to GICC_EOIR or its alias. The highest priority in use of the
    /// group of the interrupt is given up. What the specification leaves
    /// UNPREDICTABLE: an interrupt that is not active is ignored, and so is one of
    /// group 0 for the alias. One of group 1 is taken whatever AckCtl says.
    fn end(&mut self, core: usize, value: u32, alias: bool) {
        let id = value & 0x3ff;
        let state = &mut self.cores[core];
        let active = state.own.active | self.shared.active;
        if id >= COUNT || active & bit(id) == 0 {
            return;
        }
        let groups = state.own.groups | self.shared.groups;
        let group = (groups >> id & 1) as usize;
        if alias && group == 0 {
            return;
        }
        let running = &mut state.running[group];
        *running &= running.wrapping_sub(1);
        if state.control & EOI_MODE == 0 {
            self.deactivate(core, id);
        }
    }

    fn deactivate(&mut self, core: usize, id: u32) {
        if id < COUNT {
            self.cores[core].own.active &= !(bit(id) & PRIVATE_SET);
            self.shared.active &= !(bit(id) & SPI_SET);
        }
    }

    /// Whether an access is one that the registers have.
    pub(super) fn answers(offset: u64, size: u8) -> bool {
        let exists = match size {
            4 => offset < DISTRIBUTOR_END || (INTERFACE..SIZE).contains(&offset),
            1 | 2 => matches!(offset, IPRIORITYR..ICFGR | CPENDSGIR..SPENDSGIR_END),
            _ => false,
        };
        exists && offset.is_multiple_of(size.into())
    }

    /// An access by a processor. `timers` are the PPIs whose lines are high.
    pub(super) fn load(&mut self, core: usize, offset: u64, size: u8, timers: u128) -> Loaded {
        if !Self::answers(offset, size) {
            return Loaded::Fault;
        }
        let value = match offset.checked_sub(INTERFACE) {
            Some(offset) => self.load_interface(core, offset, timers),
            None => self.load_distributor(core, offset & !3, timers),
        };
        let (shift, mask) = (8 * (offset % 4), u32::MAX >> (32 - 8 * u32::from(size)));
        Loaded::Value((value >> shift & mask).into())
    }

    pub(super) fn store(&mut self, core: usize, offset: u64, size: u8, value: u64) -> Stored {
        if !Self::answers(offset, size) {
            return Stored::Fault;
        }
        match offset {
            INTERFACE.. => self.store_interface(core, offset - INTERFACE, value as u32),
            IPRIORITYR..ICFGR | CPENDSGIR..SPENDSGIR_END => {
                let bytes = value.to_le_bytes().into_iter().take(size.into());
                for (offset, byte) in (offset..).zip(bytes) {
                    self.store_byte(core, offset, byte);
                }
            }
            _ => self.store_distributor(core, offset, value as u32),
        }
        Stored::Done
    }

    fn load_distributor(&self, core: usize, offset: u64, timers: u128) -> u32 {
        let state = &self.cores[core];
        let (own, shared) = (&state.own, &self.shared);
        let index = offset % 0x80 / 4;
        let bytes = |byte: &dyn Fn(usize) -> u8| {
            let first = offset as usize;
            u32::from_le_bytes([0, 1, 2, 3].map(|i| byte(first + i)))
        };
        match offset {
            CTLR => self.control,
            TYPER => (self.cores.len() as u32 - 1) << 5 | (COUNT / 32 - 1),
            IGROUPR..ISENABLER => word(own.groups | shared.groups, index),
            ISENABLER..ISPENDR => word(own.enabled | shared.enabled, index),
            ISPENDR..ISACTIVER => word(self.pending(state, timers), index),
            ISACTIVER..IPRIORITYR => word(own.active | shared.active, index),
            IPRIORITYR..ITARGETSR => bytes(&|at| {
                let id = at - IPRIORITYR as usize;
                let all = state.priorities.iter().chain(&self.priorities);
                all.copied().nth(id).unwrap_or(0)
            }),
            // SGIs and PPIs are for the processor that asks (4.3.12).
            ITARGETSR..ICFGR if self.cores.len() > 1 => bytes(
                &|at| match (at - ITARGETSR as usize).checked_sub(FIRST_SPI as usize) {
                    None => 1 << core,
                    Some(spi) => self.targets.get(spi).copied().unwrap_or(0),
                },
            ),
            ICFGR..ICFGR_END => {
                // Two bits for each interrupt, of which the upper one counts.
                let first = 16 * (offset - ICFGR) as u32 / 4;
                let edges = (SGI_SET | self.edges).checked_shr(first).unwrap_or(0);
                (0..16).fold(0, |all, i| all | (edges as u32 >> i & 1) << (2 * i + 1))
            }
            CPENDSGIR..SPENDSGIR_END => bytes(&|at| state.senders[at % 16]),
            ID.. => ID_BYTES[(offset - ID) as usize / 4].into(),
            // With one processor (GICD_ITARGETSR), or because there is no such
            // register. GICD_IIDR names nobody.
            _ => 0,
        }
    }

    fn store_byte(&mut self, core: usize, offset: u64, byte: u8) {
        let present = self.present();
        let core = &mut self.cores[core];
        match offset {
            IPRIORITYR..ITARGETSR => {
                let id = (offset - IPRIORITYR) as usize;
                let mut all = core.priorities.iter_mut().chain(&mut self.priorities);
                if let Some(priority) = all.nth(id) {
                    *priority = byte & PRIORITY;
                }
            }
            ITARGETSR..ICFGR if present != 1 => {
                let spi = (offset - ITARGETSR).checked_sub(FIRST_SPI.into());
                let targets = spi.and_then(|spi| self.targets.get_mut(spi as usize));
                if let Some(targets) = targets {
                    *targets = byte & present;
                }
            }
            // Only processors that exist can have sent any.
            CPENDSGIR..SPENDSGIR => core.senders[offset as usize % 16] &= !byte,
            SPENDSGIR..SPENDSGIR_END => core.senders[offset as usize % 16] |= byte & present,
            _ => {}
        }
    }

    fn store_distributor(&mut self, core: usize, offset: u64, value: u32) {
        let shift = 32 * (offset % 0x80 / 4) as u32;
        let place = |value: u32| u128::from(value).checked_shl(shift).unwrap_or(0);
        let (all, bits) = (place(!0), place(value));
        match offset {
            CTLR => self.control = value & 3,
            IGROUPR..IPRIORITYR => {
                let own = &mut self.cores[core].own;
                for (states, set) in [(own, PRIVATE_SET), (&mut self.shared, SPI_SET)] {
                    let bits = bits & set;
                    match offset {
                        ISENABLER..ICENABLER => states.enabled |= bits,
                        ICENABLER..ISPENDR => states.enabled &= !bits | SGI_SET,
                        ISPENDR..ICPENDR => states.latched |= bits & !SGI_SET,
                        ICPENDR..ISACTIVER => states.latched &= !bits,
                        ISACTIVER..ICACTIVER => states.active |= bits,
                        ICACTIVER.. => states.active &= !bits,
                        _ => states.groups = states.groups & !all | bits,
                    }
                }
            }
            ICFGR..ICFGR_END => {
                let first = 16 * (offset - ICFGR) as u32 / 4;
                for i in 0..16 {
                    let edge = u128::from(value >> (2 * i + 1) & 1);
                    let place = first + i;
                    if (FIRST_SPI..COUNT).contains(&place) {
                        self.edges = self.edges & !bit(place) | edge << place;
                    }
                }
            }
            SGIR => {
                let here = 1 << core;
                let targets = match value >> 24 & 3 {
                    0 => value >> 16 & 0xff,
                    1 => 0xff & !here,
                    2 => here,
                    // Reserved.
                    _ => 0,
                };
                for (i, target) in self.cores.iter_mut().enumerate() {
                    if targets >> i & 1 == 1 {
                        target.senders[value as usize & 15] |= here as u8;
                    }
                }
            }
            _ => {}
        }
    }

    fn load_interface(&mut self, core: usize, offset: u64, timers: u128) -> u32 {
        let state = &self.cores[core];
        match offset {
            CTLR => state.control,
            PMR => state.mask.into(),
            BPR => state.points[0].into(),
            ABPR => state.points[1].into(),
            RPR => state.running().into(),
            // Group 1 would have registers of its own, which there are only with
            // the Security Extensions.
            APR0 => state.running[0],
            // Version 2, of nobody.
            IIDR => 2 << 16,
            IAR | AIAR => self.acknowledge(core, timers, offset == AIAR),
            HPPIR | AHPPIR => self.highest(core, timers, offset == AHPPIR),
            _ => 0,
        }
    }

    fn store_interface(&mut self, core: usize, offset: u64, value: u32) {
        let state = &mut self.cores[core];
        match offset {
            CTLR => state.control = value & INTERFACE_BITS,
            PMR => state.mask = value as u8 & PRIORITY,
            BPR => state.points[0] = (value as u8 & 7).max(LEAST_POINT),
            ABPR => state.points[1] = (value as u8 & 7).max(LEAST_POINT + 1),
            APR0 => state.running[0] = value,
            EOIR | AEOIR => self.end(core, value, offset == AEOIR),
            // Without EOImode this is UNPREDICTABLE, and does nothing.
            DIR if state.control & EOI_MODE != 0 => self.deactivate(core, value & 0x3ff),
            _ => {}
        }
    }
}

/// What qtest cannot reach. The sections are those of IHI 0048B.b.
#[cfg(test)]
mod tests {
    use super::*;

    const SPI: u32 = 40;
    const OTHER: u32 = 50;

    fn read(gic: &mut Gic, offset: u64) -> u32 {
        read_with(gic, offset, 0)
    }

    fn read_with(gic: &mut Gic, offset: u64, timers: u128) -> u32 {
        match gic.load(0, offset, 4, timers) {
            Loaded::Value(value) => value as u32,
            _ => panic!("no register at {offset:#x}"),
        }
    }

    fn write(gic: &mut Gic, offset: u64, value: u32) {
        let stored = gic.store(0, offset, 4, value.into());
        assert!(matches!(stored, Stored::Done), "{offset:#x}");
    }

    fn set_bit(gic: &mut Gic, registers: u64, id: u32) {
        write(gic, registers + 4 * u64::from(id / 32), 1 << (id % 32));
    }

    fn set_priority(gic: &mut Gic, id: u32, priority: u8) {
        gic.store(0, IPRIORITYR + u64::from(id), 1, priority.into());
    }

    /// Lets a program ask for interrupts.
    fn pend(gic: &mut Gic, ids: &[u32]) {
        ids.iter().for_each(|&id| set_bit(gic, ISPENDR, id));
    }

    fn told(gic: &Gic) -> Option<(u8, bool)> {
        gic.signal(0, 0).map(|signal| (signal.id, signal.fast))
    }

    /// The registers of the CPU interface by the offset in the board's terms.
    const fn at(offset: u64) -> u64 {
        INTERFACE + offset
    }

    /// Both groups are on, every priority is let through, and the interrupts are
    /// enabled with these priorities.
    fn gic(interrupts: &[(u32, u8)]) -> Gic {
        let mut gic = Gic::new(vec![]);
        write(&mut gic, CTLR, 3);
        write(&mut gic, at(CTLR), 3);
        write(&mut gic, at(PMR), 0xff);
        for &(id, priority) in interrupts {
            set_bit(&mut gic, ISENABLER, id);
            set_priority(&mut gic, id, priority);
        }
        gic
    }

    /// Table 4-2.
    #[test]
    fn a_reset_leaves_the_interface_off() {
        let mut gic = Gic::new(vec![]);
        for (offset, value) in [
            (CTLR, 0),
            (PMR, 0),
            (BPR, 2),
            (IAR, 0x3ff),
            (RPR, 0xff),
            (HPPIR, 0x3ff),
            (ABPR, 3),
            (AIAR, 0x3ff),
            (AHPPIR, 0x3ff),
            (APR0, 0),
            (IIDR, 0x2_0000),
        ] {
            assert_eq!(read(&mut gic, at(offset)), value, "{offset:#x}");
        }
        assert_eq!(told(&gic), None);
    }

    /// 3.3 and 4.4.4: the lowest value is the highest priority.
    #[test]
    fn interrupts_come_by_priority_and_then_by_number() {
        let mut gic = gic(&[(SPI, 0x80), (OTHER, 0x40), (60, 0x80)]);
        pend(&mut gic, &[60, SPI, OTHER]);
        for id in [OTHER, SPI, 60] {
            assert_eq!(told(&gic), Some((id as u8, false)));
            assert_eq!(read(&mut gic, at(HPPIR)), id);
            assert_eq!(read(&mut gic, at(IAR)), id);
            assert_eq!(read(&mut gic, ISACTIVER + 4), 1 << (id - 32));
            write(&mut gic, at(EOIR), id);
            assert_eq!(read(&mut gic, ISACTIVER + 4), 0);
        }
        assert_eq!((told(&gic), read(&mut gic, at(IAR))), (None, 1023));
    }

    /// 3.3.2: only what is higher than the mask, and never the lowest priority.
    #[test]
    fn the_mask_holds_back_what_is_not_more_important() {
        let mut gic = gic(&[(SPI, 0x80)]);
        pend(&mut gic, &[SPI]);
        for (mask, passes) in [(0x80, false), (0x87, false), (0x88, true), (0, false)] {
            write(&mut gic, at(PMR), mask);
            assert_eq!(read(&mut gic, at(PMR)), mask & 0xf8);
            assert_eq!(told(&gic).is_some(), passes, "{mask:#x}");
        }
        assert_eq!(read(&mut gic, at(IAR)), 1023);
        // This does not depend on the mask (ReadGICC_HPPIR).
        assert_eq!(read(&mut gic, at(HPPIR)), SPI);
        write(&mut gic, at(PMR), 0xff);
        set_priority(&mut gic, SPI, 0xff);
        assert_eq!(told(&gic), None);
    }

    /// 3.3.1 and table 3-2: another one comes only if its group priority is
    /// higher than that of the running one.
    #[test]
    fn a_more_important_interrupt_comes_during_another() {
        // The binary point, the priority of the second, and whether it comes
        // during the first with 0x60.
        for (point, priority, comes) in [
            (0, 0x58, true),
            (0, 0x60, false),
            (0, 0x68, false),
            (4, 0x40, true),
            (5, 0x40, false),
            (5, 0x38, true),
            (6, 0x00, false),
            (7, 0x00, false),
        ] {
            let mut gic = gic(&[(SPI, 0x60), (OTHER, priority)]);
            write(&mut gic, at(BPR), point);
            assert_eq!(read(&mut gic, at(BPR)), point.max(2));
            pend(&mut gic, &[SPI]);
            assert_eq!(read(&mut gic, at(IAR)), SPI);
            pend(&mut gic, &[OTHER]);
            let what = format!("point {point}, priority {priority:#x}");
            assert_eq!(told(&gic).is_some(), comes, "{what}");
            let expected = if comes { OTHER } else { 1023 };
            assert_eq!(read(&mut gic, at(IAR)), expected, "{what}");
            if !comes {
                write(&mut gic, at(EOIR), SPI);
                assert_eq!(read(&mut gic, at(IAR)), OTHER, "{what}");
            }
        }
    }

    /// 4.4.6 and 4.4.12: each end brings back the priority before.
    #[test]
    fn the_running_priority_goes_down_and_up_again() {
        let ids = [(33, 0xa0), (34, 0x50), (35, 0x08)];
        let mut gic = gic(&ids);
        for (id, priority) in ids {
            pend(&mut gic, &[id]);
            assert_eq!(read(&mut gic, at(IAR)), id);
            assert_eq!(read(&mut gic, at(RPR)), priority.into());
        }
        assert_eq!(read(&mut gic, at(APR0)), 1 << 20 | 1 << 10 | 1 << 1);
        for (id, priority) in [(35, 0x50), (34, 0xa0), (33, 0xff)] {
            write(&mut gic, at(EOIR), id);
            assert_eq!(read(&mut gic, at(RPR)), priority);
        }
        // What was saved can be written back.
        write(&mut gic, at(APR0), 1 << 4);
        assert_eq!(read(&mut gic, at(RPR)), 0x20);
    }

    /// 3.2.1: with EOImode, the end only drops the priority.
    #[test]
    fn dropping_the_priority_can_be_apart_from_deactivation() {
        let mut gic = gic(&[(SPI, 0x80), (OTHER, 0x80)]);
        write(&mut gic, at(CTLR), EOI_MODE | 3);
        pend(&mut gic, &[SPI, OTHER]);
        assert_eq!(read(&mut gic, at(IAR)), SPI);
        assert_eq!(told(&gic), None);
        write(&mut gic, at(EOIR), SPI);
        assert_eq!(read(&mut gic, at(RPR)), 0xff);
        assert_eq!(read(&mut gic, ISACTIVER + 4), 1 << (SPI - 32));
        // The other one comes, but not the same again.
        assert_eq!(read(&mut gic, at(IAR)), OTHER);
        write(&mut gic, at(EOIR), OTHER);
        pend(&mut gic, &[SPI]);
        assert_eq!(read(&mut gic, at(IAR)), 1023);
        write(&mut gic, at(DIR), SPI);
        assert_eq!(read(&mut gic, at(IAR)), SPI);
        // Without EOImode, DIR does nothing.
        write(&mut gic, at(CTLR), 3);
        write(&mut gic, at(DIR), SPI);
        let active = 1 << (SPI - 32) | 1 << (OTHER - 32);
        assert_eq!(read(&mut gic, ISACTIVER + 4), active);
    }

    /// 3.2.4: a level is pending again after the end as long as it is there, an
    /// edge only after the next one.
    #[test]
    fn levels_come_back_and_edges_do_not() {
        for is_edge in [false, true] {
            let mut gic = gic(&[(SPI, 0x80)]);
            write(&mut gic, ICFGR + 8, u32::from(is_edge) << 17);
            let high = 1 << (SPI - FIRST_SPI);
            gic.look(high);
            let pending = |gic: &mut Gic| read(gic, ISPENDR + 4) != 0;
            assert_eq!(read(&mut gic, at(IAR)), SPI);
            assert_eq!(pending(&mut gic), !is_edge);
            write(&mut gic, at(EOIR), SPI);
            gic.look(high);
            assert_eq!(told(&gic).is_some(), !is_edge);
            // It goes and comes while nobody handles it.
            gic.look(0);
            assert_eq!(told(&gic), None);
            gic.look(high);
            assert!(told(&gic).is_some());
            gic.look(0);
            // The edge stays until it is acknowledged or cleared.
            assert_eq!(told(&gic).is_some(), is_edge);
            write(&mut gic, ICPENDR + 4, high as u32);
            assert_eq!(told(&gic), None);
        }
    }

    /// 4.3.8, figure 4-10: what a program has made pending stays without the line,
    /// until it is acknowledged.
    #[test]
    fn a_program_can_make_a_level_pending() {
        let mut gic = gic(&[(SPI, 0x80)]);
        pend(&mut gic, &[SPI]);
        gic.look(0);
        assert_eq!(read(&mut gic, at(IAR)), SPI);
        write(&mut gic, at(EOIR), SPI);
        assert_eq!(told(&gic), None);
        // Clearing does nothing to the line.
        gic.look(1 << (SPI - FIRST_SPI));
        set_bit(&mut gic, ICPENDR, SPI);
        assert_eq!(told(&gic), Some((SPI as u8, false)));
    }

    /// The lines of the timers are those of PPIs.
    #[test]
    fn timers_interrupt_as_long_as_their_line_is_high() {
        let mut gic = gic(&[(30, 0x80), (27, 0x40)]);
        let both = 1 << 30 | 1 << 27;
        let id = |gic: &Gic, timers| gic.signal(0, timers).map(|signal| signal.id);
        assert_eq!(read_with(&mut gic, ISPENDR, both), both as u32);
        assert_eq!((id(&gic, both), id(&gic, 1 << 30)), (Some(27), Some(30)));
        assert_eq!(id(&gic, 0), None);
        assert_eq!(read_with(&mut gic, at(IAR), both), 27);
        write(&mut gic, at(EOIR), 27);
        assert_eq!(id(&gic, both), Some(27));
        // They cannot be made edges.
        write(&mut gic, ICFGR + 4, !0);
        assert_eq!(read(&mut gic, ICFGR + 4), 0);
    }

    /// Table 4-35 and 3.4.2, and tables 4-42 and 4.4.11 for the other two.
    #[test]
    fn each_group_has_registers_of_its_own() {
        // For each group and AckCtl: IAR, AIAR, HPPIR, AHPPIR.
        for (group, ack, expected) in [
            (0, 0, [SPI, 1023, SPI, 1023]),
            (0, ACK_CTL, [SPI, 1023, SPI, 1023]),
            (1, 0, [1022, SPI, 1022, SPI]),
            (1, ACK_CTL, [SPI, SPI, SPI, SPI]),
        ] {
            let mut first = gic(&[(SPI, 0x80)]);
            write(&mut first, at(CTLR), ack | 3);
            write(&mut first, IGROUPR + 4, group << (SPI - 32));
            pend(&mut first, &[SPI]);
            for (register, expected) in [IAR, AIAR, HPPIR, AHPPIR].into_iter().zip(expected) {
                let mut gic = first.clone();
                let what = format!("group {group}, AckCtl {ack}, register {register:#x}");
                assert_eq!(read(&mut gic, at(register)), expected, "{what}");
                // Only what acknowledges it changes anything.
                let taken = expected == SPI && [IAR, AIAR].contains(&register);
                assert_eq!(gic == first, !taken, "{what}");
                assert_eq!(told(&gic).is_none(), taken, "{what}");
            }
        }
    }

    /// Table 4-31, FIQEn: only group 0 can be an FIQ.
    #[test]
    fn group_0_can_be_an_fiq() {
        for (group, control, fast) in [(0, 3, false), (0, 11, true), (1, 11, false)] {
            let mut gic = gic(&[(SPI, 0x80)]);
            write(&mut gic, at(CTLR), control);
            write(&mut gic, IGROUPR + 4, group << (SPI - 32));
            pend(&mut gic, &[SPI]);
            assert_eq!(told(&gic), Some((SPI as u8, fast)));
        }
    }

    /// 4.1.5: a group can be off in the distributor, or in the interface.
    #[test]
    fn a_group_can_be_turned_off() {
        for group in [0, 1] {
            let mut first = gic(&[(SPI, 0x80), (OTHER, 0x90)]);
            write(
                &mut first,
                IGROUPR + 4,
                group << (SPI - 32) | (1 - group) << (OTHER - 32),
            );
            pend(&mut first, &[SPI, OTHER]);
            write(&mut first, at(CTLR), ACK_CTL | 3);
            assert_eq!(told(&first), Some((SPI as u8, false)));
            for (register, value) in [(CTLR, 0), (at(CTLR), ACK_CTL)] {
                let mut gic = first.clone();
                write(&mut gic, register, value | 2 >> group);
                // The less important one of the other group does not come, either.
                assert_eq!(told(&gic), None);
                assert_eq!(read(&mut gic, at(IAR)), 1023);
                let shown = if register == CTLR { 1023 } else { SPI };
                assert_eq!(read(&mut gic, at(HPPIR)), shown);
            }
        }
    }

    /// 3.5.2 and 3.5.3: the binary point of group 1 is its own, less one, unless
    /// CBPR is set.
    #[test]
    fn group_1_has_a_binary_point_of_its_own() {
        for (control, comes) in [(3, true), (CBPR | 3, false)] {
            let mut gic = gic(&[(SPI, 0x60), (OTHER, 0x40)]);
            write(&mut gic, at(CTLR), control);
            write(&mut gic, IGROUPR + 4, !0);
            // With the first, 0x40 and 0x60 differ, and with the second not.
            write(&mut gic, at(ABPR), 5);
            write(&mut gic, at(BPR), 5);
            pend(&mut gic, &[SPI]);
            assert_eq!(read(&mut gic, at(AIAR)), SPI);
            // It is the priority of group 1 that is in use.
            assert_eq!(read(&mut gic, at(APR0)), 0);
            pend(&mut gic, &[OTHER]);
            assert_eq!(told(&gic).is_some(), comes);
        }
        // Between the groups, that of the new interrupt counts.
        for (point, comes) in [(5, true), (6, false)] {
            let mut gic = gic(&[(SPI, 0x60), (OTHER, 0)]);
            write(&mut gic, IGROUPR + 4, 1 << (SPI - 32));
            write(&mut gic, at(ABPR), 3);
            write(&mut gic, at(BPR), point);
            pend(&mut gic, &[SPI]);
            assert_eq!(read(&mut gic, at(AIAR)), SPI);
            pend(&mut gic, &[OTHER]);
            assert_eq!(told(&gic).is_some(), comes);
        }
        let mut gic = gic(&[]);
        write(&mut gic, at(ABPR), 0);
        assert_eq!(read(&mut gic, at(ABPR)), 3);
    }

    /// Table 4-38: the end drops the priority of the group of the interrupt.
    #[test]
    fn the_end_of_an_interrupt_is_that_of_its_group() {
        let mut gic = gic(&[(SPI, 0x80), (OTHER, 0x40)]);
        write(&mut gic, IGROUPR + 4, 1 << (SPI - 32));
        pend(&mut gic, &[SPI]);
        assert_eq!(read(&mut gic, at(AIAR)), SPI);
        pend(&mut gic, &[OTHER]);
        assert_eq!(read(&mut gic, at(IAR)), OTHER);
        assert_eq!(read(&mut gic, at(RPR)), 0x40);
        // Not one of group 0, and nothing that is not active.
        for id in [OTHER, 60, 1022, 1023] {
            write(&mut gic, at(AEOIR), id);
        }
        write(&mut gic, at(EOIR), 1023);
        assert_eq!(read(&mut gic, at(RPR)), 0x40);
        write(&mut gic, at(EOIR), OTHER);
        assert_eq!(read(&mut gic, at(RPR)), 0x80);
        write(&mut gic, at(AEOIR), SPI);
        assert_eq!(read(&mut gic, at(RPR)), 0xff);
        assert_eq!(read(&mut gic, ISACTIVER + 4), 0);
    }

    /// 4.3.15 to 4.3.17, with one processor.
    #[test]
    fn a_processor_can_interrupt_itself() {
        let mut gic = gic(&[]);
        // The target list, all but itself, itself, and the reserved value.
        for (value, comes) in [
            (1 << 16 | 5, true),
            (2 << 16 | 5, false),
            (1 << 24 | 5, false),
            (2 << 24 | 5, true),
            (3 << 24 | 5, false),
        ] {
            write(&mut gic, SGIR, value);
            assert_eq!(told(&gic).is_some(), comes, "{value:#x}");
            if comes {
                assert_eq!(read(&mut gic, SPENDSGIR + 4), 1 << 8);
                assert_eq!(read(&mut gic, at(IAR)), 5);
                assert_eq!(read(&mut gic, CPENDSGIR + 4), 0);
                write(&mut gic, at(EOIR), 5);
            }
        }
        gic.store(0, SPENDSGIR + 15, 1, 0xff);
        assert_eq!(told(&gic), Some((15, false)));
        assert_eq!(read(&mut gic, SPENDSGIR + 12), 1 << 24);
        gic.store(0, CPENDSGIR + 15, 1, 1);
        assert_eq!(told(&gic), None);
    }

    #[test]
    fn an_access_has_the_size_of_a_register() {
        for (offset, size, exists) in [
            (CTLR, 4, true),
            (CTLR, 1, false),
            (CTLR + 2, 4, false),
            (CTLR, 8, false),
            (IPRIORITYR + 3, 1, true),
            (IPRIORITYR + 2, 2, true),
            (IPRIORITYR + 1, 2, false),
            (ITARGETSR + 7, 1, true),
            (SPENDSGIR + 1, 1, true),
            (ICFGR + 1, 1, false),
            (0x1000, 4, false),
            (at(PMR), 4, true),
            (at(PMR), 1, false),
            (at(DIR), 4, true),
        ] {
            assert_eq!(Gic::answers(offset, size), exists, "{offset:#x} {size}");
            let mut gic = Gic::new(vec![]);
            let loaded = !matches!(gic.load(0, offset, size, 0), Loaded::Fault);
            let stored = !matches!(gic.store(0, offset, size, 0), Stored::Fault);
            assert_eq!((loaded, stored), (exists, exists), "{offset:#x} {size}");
        }
    }
}
