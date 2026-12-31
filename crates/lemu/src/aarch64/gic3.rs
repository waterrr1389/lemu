//! A GICv3 interrupt controller, by its architecture specification (IHI 0069G),
//! with one Security state, affinity routing only and no LPIs. All of its state is
//! here, also that of the CPU interface, which programs reach by system registers.
//!
//! What the specification leaves to the implementation:
//!
//! - There are 32 levels of priority, the upper five bits of the eight. So there is
//!   one register of active priorities for each group, and binary points begin at 2.
//! - PPIs are level-sensitive, as those of the timers are, and this cannot be
//!   changed.
//! - A group that only `ICC_IGRPEN<n>_EL1` disables hides the interrupts of the
//!   other one that are less important than its own (4.7.2).
//! - Of interrupts with the same priority, the lowest number comes first.
//! - An SPI for a core that does not exist stays pending and reaches nobody.
//! - An access of a size that a register does not have reads as zero and is ignored,
//!   as is one to an offset without a register (12.1.3).

use super::{
    interrupts::{
        COUNT, Controller, FIRST_SPI, LEAST_POINT, NONE, PRIORITY, PRIVATE_SET, Priorities,
        SGI_SET, SPI_SET, SPIS, Signal, States, bit, word,
    },
    sysreg::{
        ICC_AP0R0, ICC_AP1R0, ICC_ASGI1R, ICC_BPR0, ICC_BPR1, ICC_CTLR, ICC_DIR, ICC_EOIR0,
        ICC_EOIR1, ICC_HPPIR0, ICC_HPPIR1, ICC_IAR0, ICC_IAR1, ICC_IGRPEN0, ICC_IGRPEN1, ICC_PMR,
        ICC_RPR, ICC_SGI0R, ICC_SGI1R, ICC_SRE,
    },
};
use crate::device::Loaded;

// Where the parts are. Each core has a redistributor of two frames, the first of
// which is for the redistributor itself and the second for the SGIs and PPIs.
pub(super) const DISTRIBUTOR_END: u64 = FRAME;
pub(super) const REDISTRIBUTORS: u64 = 0xa_0000;
pub(super) const REDISTRIBUTOR_SIZE: u64 = 2 * FRAME;
const FRAME: u64 = 0x1_0000;
/// Bytes from the start of the distributor to the end of the eighth redistributor.
pub(super) const SIZE: u64 = REDISTRIBUTORS + 8 * REDISTRIBUTOR_SIZE;

// Offsets in the distributor. Those from IGROUPR to ICFGR are also the ones in the
// frame for SGIs and PPIs.
const CTLR: u64 = 0x0000;
const TYPER: u64 = 0x0004;
const IIDR: u64 = 0x0008;
const IGROUPR: u64 = 0x0080;
const ISENABLER: u64 = 0x0100;
const ICENABLER: u64 = 0x0180;
const ISPENDR: u64 = 0x0200;
const ICPENDR: u64 = 0x0280;
const ISACTIVER: u64 = 0x0300;
const ICACTIVER: u64 = 0x0380;
/// Bytes from one of these to the next. Each is a set with a bit for each interrupt.
const SETS: u64 = 0x80;
const IPRIORITYR: u64 = 0x0400;
const IPRIORITYR_END: u64 = IPRIORITYR + COUNT as u64;
const ICFGR: u64 = 0x0c00;
const ICFGR_END: u64 = ICFGR + COUNT as u64 / 4;
/// Those of the SPIs. The place for the others before them is reserved.
const IROUTER: u64 = 0x6000 + 8 * FIRST_SPI as u64;
const IROUTER_END: u64 = IROUTER + 8 * SPIS as u64;
/// The identification, one byte in each register up to the end of the frame.
const ID: u64 = 0xffd0;
const DISTRIBUTOR_ID: [u8; 12] = [0x44, 0, 0, 0, 0x92, 0xb4, 0x3b, 0, 0x0d, 0xf0, 0x05, 0xb1];
const REDISTRIBUTOR_ID: [u8; 12] = [0x44, 0, 0, 0, 0x93, 0xb4, 0x3b, 0, 0x0d, 0xf0, 0x05, 0xb1];

// Offsets in the frame of a redistributor itself.
const GICR_CTLR: u64 = 0x0000;
const GICR_IIDR: u64 = 0x0004;
const GICR_TYPER: u64 = 0x0008;
const GICR_TYPER_END: u64 = 0x0010;
const GICR_WAKER: u64 = 0x0014;

/// In GICD_CTLR: one Security state, and affinity routing. Neither can change.
const DS_ARE: u32 = 1 << 6 | 1 << 4;
/// In GICD_TYPER: no interrupt can be for any one of several cores (No1N), affinity
/// level 3 can be used, INTIDs have 16 bits, and the number of interrupts.
const DISTRIBUTOR_TYPE: u32 = 1 << 25 | 1 << 24 | 15 << 19 | (COUNT / 32 - 1);
/// GICD_IIDR and GICR_IIDR.
const IMPLEMENTER: u32 = 0x43b;
/// In GICR_CTLR: LPIs could be disabled again (CES). There are none.
const CLEAR_ENABLE_SUPPORTED: u32 = 1 << 1;
// Bits of GICR_WAKER.
const PROCESSOR_SLEEP: u32 = 1 << 1;
const CHILDREN_ASLEEP: u32 = 1 << 2;
/// The routing mode in GICD_IROUTER, which has no effect.
const ROUTING_MODE: u64 = 1 << 31;
/// What GICD_IROUTER keeps: this and the affinity.
const ROUTE: u64 = 0xff << 32 | ROUTING_MODE | 0xff_ffff;

// Bits of ICC_CTLR_EL1.
/// ICC_BPR0_EL1 is for both groups.
const CBPR: u64 = 1;
/// The end of an interrupt does not deactivate it.
const EOI_MODE: u64 = 1 << 1;
/// Affinity level 3 can be used, INTIDs have 24 bits and priorities 5.
const INTERFACE_TYPE: u64 = 1 << 15 | 1 << 11 | 4 << 8;

/// ICC_SRE_EL1: there are system registers and nothing else, and no signal from
/// outside the controller gets around it.
const SYSTEM_REGISTERS: u64 = 7;
/// The bits of an INTID in a register.
const INTID: u64 = 0xff_ffff;

/// A GICv3 interrupt controller: the distributor, and from offset 0xa0000 on a
/// redistributor of 128 KiB for each core. A program reaches the CPU interface by the
/// system registers `ICC_*`, which a machine has only with this controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gic3 {
    /// Number of the SPI and address of the device, for each that is connected.
    wires: Vec<(u8, u64)>,
    /// The groups that are forwarded to the cores, with a bit for each.
    forwarded: u32,
    /// The SPIs, which all cores have in common.
    shared: States,
    /// The SPIs whose devices ask for one now.
    asking: u128,
    /// The SPIs that are edge-triggered.
    edges: u128,
    priorities: [u8; SPIS as usize],
    /// The core that each SPI is for, as GICD_IROUTER has it.
    routes: Vec<u64>,
    /// What there is for each core.
    cores: Vec<Core>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Core {
    /// The SGIs and PPIs.
    own: States,
    priorities: [u8; FIRST_SPI as usize],
    /// The redistributor keeps all interrupts to itself (GICR_WAKER).
    asleep: bool,
    interface: Interface,
}

impl Default for Core {
    fn default() -> Self {
        Self {
            own: States::default(),
            priorities: [0; FIRST_SPI as usize],
            asleep: true,
            interface: Interface::default(),
        }
    }
}

/// The CPU interface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Interface {
    /// ICC_IGRPEN0_EL1 and ICC_IGRPEN1_EL1.
    enabled: [bool; 2],
    /// CBPR and EOImode of ICC_CTLR_EL1.
    control: u64,
    priorities: Priorities,
}

impl Interface {
    /// The binary point of group 0 is that of both groups.
    fn has_common_point(&self) -> bool {
        self.control & CBPR != 0
    }

    /// Whether an interrupt of this group and priority is signalled
    /// (`CanSignalInterrupt`).
    fn signals(&self, group: usize, priority: u8) -> bool {
        let common = self.has_common_point();
        self.enabled[group] && self.priorities.signals(group, priority, common)
    }

    /// The group of the highest priority in use (`GetHighestActiveGroup`). If it is in
    /// use for both, which is UNPREDICTABLE, that is group 0.
    fn running_group(&self) -> Option<usize> {
        let [first, second] = self.priorities.running.map(u32::trailing_zeros);
        let any = first.min(second) < u32::BITS;
        any.then_some(usize::from(second < first))
    }
}

/// What the distributor has for SPIs, and a redistributor for SGIs and PPIs.
struct Block<S, P> {
    /// The interrupts that are here.
    set: u128,
    /// The number of the first one, whose priority is the first.
    first: u32,
    states: S,
    priorities: P,
}

impl Block<&States, &[u8]> {
    /// `pending` are the interrupts that are pending for any reason.
    fn load(&self, offset: u64, size: u8, pending: u128) -> u64 {
        match (offset, size) {
            (IGROUPR..IPRIORITYR, 4) => {
                let set = match offset / SETS * SETS {
                    IGROUPR => self.states.groups,
                    ISENABLER | ICENABLER => self.states.enabled,
                    ISPENDR | ICPENDR => pending,
                    ISACTIVER | ICACTIVER => self.states.active,
                    _ => 0,
                };
                word(set & self.set, offset % SETS / 4).into()
            }
            (IPRIORITYR..IPRIORITYR_END, 1 | 4) => {
                let first = (offset - IPRIORITYR) as u32;
                let priority = |id: u32| {
                    let at = id.checked_sub(self.first)?;
                    self.priorities.get(at as usize).copied()
                };
                let ids = (first..first + u32::from(size)).rev();
                ids.fold(0, |all, id| all << 8 | u64::from(priority(id).unwrap_or(0)))
            }
            _ => 0,
        }
    }
}

impl Block<&mut States, &mut [u8]> {
    fn store(self, offset: u64, size: u8, value: u64) {
        match (offset, size) {
            (IGROUPR..IPRIORITYR, 4) => {
                let first = 32 * (offset % SETS / 4) as u32;
                let place = |value: u32| u128::from(value).checked_shl(first).unwrap_or(0);
                let (all, bits) = (place(!0) & self.set, place(value as u32) & self.set);
                let states = self.states;
                match offset / SETS * SETS {
                    IGROUPR => states.groups = states.groups & !all | bits,
                    ISENABLER => states.enabled |= bits,
                    ICENABLER => states.enabled &= !bits,
                    ISPENDR => states.latched |= bits,
                    ICPENDR => states.latched &= !bits,
                    ISACTIVER => states.active |= bits,
                    ICACTIVER => states.active &= !bits,
                    _ => {}
                }
            }
            (IPRIORITYR..IPRIORITYR_END, 1 | 4) => {
                let bytes = value.to_le_bytes().into_iter().take(size.into());
                for (id, byte) in ((offset - IPRIORITYR) as u32..).zip(bytes) {
                    let at = id.checked_sub(self.first);
                    if let Some(priority) = at.and_then(|at| self.priorities.get_mut(at as usize)) {
                        *priority = byte & PRIORITY;
                    }
                }
            }
            _ => {}
        }
    }
}

/// What a register of ICFGR shows for these interrupts: two bits for each, of which
/// the upper one counts.
fn configuration(edges: u128, offset: u64) -> u64 {
    let edges = edges >> (4 * (offset - ICFGR));
    (0..16).fold(0, |all, i| {
        all | u64::from(edges >> i & 1 == 1) << (2 * i + 1)
    })
}

/// All of a register of 64 bits, or the half at an offset.
fn part(register: u64, offset: u64, size: u8) -> u64 {
    match size {
        8 => register,
        _ => register >> (8 * (offset % 8)) & 0xffff_ffff,
    }
}

/// The frames of 64 KiB, those of a redistributor with the core that they are for.
enum Frame {
    Distributor,
    Redistributor(usize),
    /// For the SGIs and PPIs of the core.
    Private(usize),
}

impl Gic3 {
    /// `wires` has the number of an SPI, from 0 to 63, and the address of the
    /// device that is connected to it.
    pub fn new(wires: Vec<(u8, u64)>) -> Self {
        Self {
            wires,
            forwarded: 0,
            shared: States::default(),
            asking: 0,
            edges: 0,
            priorities: [0; SPIS as usize],
            routes: vec![0; SPIS.into()],
            cores: vec![Core::default()],
        }
    }

    /// To be called when it becomes part of a machine with so many cores.
    pub(super) fn connect(&mut self, cores: u8) {
        self.cores.resize(cores.into(), Core::default());
    }

    /// To be called when a core is reset. Its redistributor is not a part of it.
    pub(super) fn reset_interface(&mut self, core: usize) {
        self.cores[core].interface = Interface::default();
    }

    /// The SPIs that are pending, active or not.
    fn pending(&self) -> u128 {
        self.shared.latched | self.asking & !self.edges
    }

    /// 0 or 1.
    fn group(&self, core: usize, id: u32) -> usize {
        ((self.cores[core].own.groups | self.shared.groups) >> id & 1) as usize
    }

    /// The states that an interrupt has for a core.
    fn states(&mut self, core: usize, id: u32) -> &mut States {
        match id {
            ..FIRST_SPI => &mut self.cores[core].own,
            _ => &mut self.shared,
        }
    }

    /// The most important interrupt that a core gets from its redistributor, with its
    /// group and priority. One of a group that GICD_CTLR disables is not considered
    /// (4.7.2). `timers` are the PPIs of the core whose lines are high.
    fn best(&self, number: usize, timers: u128) -> Option<(u32, usize, u8)> {
        let core = &self.cores[number];
        if core.asleep {
            return None;
        }
        let groups = core.own.groups | self.shared.groups;
        let of_group = |group: u32, set: u128| match self.forwarded >> group & 1 {
            0 => 0,
            _ => set,
        };
        let forwarded = of_group(0, !groups) | of_group(1, groups);
        let enabled = core.own.enabled | self.shared.enabled;
        let active = core.own.active | self.shared.active;
        let pending = core.own.latched | timers | self.pending();
        let mut waiting = pending & enabled & !active & forwarded;
        let mut best = None;
        while waiting != 0 {
            let id = waiting.trailing_zeros();
            waiting &= waiting - 1;
            let priority = match id.checked_sub(FIRST_SPI).map(|spi| spi as usize) {
                // The affinity of a core is its number.
                Some(spi) if self.routes[spi] & !ROUTING_MODE != number as u64 => continue,
                Some(spi) => self.priorities[spi],
                None => core.priorities[id as usize],
            };
            if best.is_none_or(|(_, least)| priority < least) {
                best = Some((id, priority));
            }
        }
        best.map(|(id, priority)| (id, self.group(number, id), priority))
    }

    /// What ICC_HPPIR0_EL1 or ICC_HPPIR1_EL1 shows (`HighestPriorityPendingInterrupt`).
    fn highest(&self, core: usize, timers: u128, group: usize) -> u32 {
        let best = self.best(core, timers);
        let best = best.filter(|best| best.1 == group && self.cores[core].interface.enabled[group]);
        best.map_or(NONE, |(id, _, _)| id)
    }

    /// The interrupt that a core can acknowledge in a group, and its priority.
    fn acknowledgeable(&self, core: usize, timers: u128, group: usize) -> Option<(u32, u8)> {
        let interface = &self.cores[core].interface;
        let (id, of, priority) = self.best(core, timers)?;
        (of == group && interface.signals(group, priority)).then_some((id, priority))
    }

    /// Begins to handle an interrupt, for a read of ICC_IAR0_EL1 or ICC_IAR1_EL1.
    fn acknowledge(&mut self, core: usize, timers: u128, group: usize) {
        let Some((id, priority)) = self.acknowledgeable(core, timers, group) else {
            return;
        };
        let interface = &mut self.cores[core].interface;
        let common = interface.has_common_point();
        interface.priorities.begin(group, priority, common);
        let states = self.states(core, id);
        states.latched &= !bit(id);
        states.active |= bit(id);
    }

    /// What a program reads from a system register. Only this acknowledges an
    /// interrupt.
    pub(super) fn read_control(&mut self, core: usize, number: u16, timers: u128) -> u64 {
        let value = self.control(core, number, timers);
        match number {
            ICC_IAR0 => self.acknowledge(core, timers, 0),
            ICC_IAR1 => self.acknowledge(core, timers, 1),
            _ => {}
        }
        value
    }

    /// The same without any effect. Registers that can only be written give 0.
    pub(super) fn control(&self, core: usize, number: u16, timers: u128) -> u64 {
        let interface = &self.cores[core].interface;
        let Priorities {
            mask,
            points,
            running,
        } = interface.priorities;
        let acknowledged = |group| {
            let found = self.acknowledgeable(core, timers, group);
            found.map_or(NONE, |(id, _)| id).into()
        };
        match number {
            ICC_PMR => mask.into(),
            ICC_IAR0 => acknowledged(0),
            ICC_IAR1 => acknowledged(1),
            ICC_HPPIR0 => self.highest(core, timers, 0).into(),
            ICC_HPPIR1 => self.highest(core, timers, 1).into(),
            ICC_BPR0 => points[0].into(),
            ICC_BPR1 if interface.has_common_point() => (points[0] + 1).min(7).into(),
            ICC_BPR1 => points[1].into(),
            ICC_AP0R0 => running[0].into(),
            ICC_AP1R0 => running[1].into(),
            ICC_RPR => interface.priorities.running().into(),
            ICC_CTLR => INTERFACE_TYPE | interface.control,
            ICC_SRE => SYSTEM_REGISTERS,
            ICC_IGRPEN0 => interface.enabled[0].into(),
            ICC_IGRPEN1 => interface.enabled[1].into(),
            _ => 0,
        }
    }

    /// A write to a system register. Those that can only be read ignore it.
    pub(super) fn set_control(&mut self, core: usize, number: u16, value: u64) {
        let interface = &mut self.cores[core].interface;
        let common = interface.has_common_point();
        let Priorities {
            mask,
            points,
            running,
        } = &mut interface.priorities;
        let point = value as u8 & 7;
        match number {
            ICC_PMR => *mask = value as u8 & PRIORITY,
            ICC_BPR0 => points[0] = point.max(LEAST_POINT),
            ICC_BPR1 if !common => points[1] = point.max(LEAST_POINT + 1),
            ICC_AP0R0 => running[0] = value as u32,
            ICC_AP1R0 => running[1] = value as u32,
            ICC_CTLR => interface.control = value & (EOI_MODE | CBPR),
            ICC_IGRPEN0 => interface.enabled[0] = value & 1 == 1,
            ICC_IGRPEN1 => interface.enabled[1] = value & 1 == 1,
            ICC_EOIR0 => self.end(core, value, 0),
            ICC_EOIR1 => self.end(core, value, 1),
            // Without EOImode this is UNPREDICTABLE, and does nothing.
            ICC_DIR if interface.control & EOI_MODE != 0 => self.deactivate(core, value),
            // With one Security state, the first reaches a core where the SGI is in
            // any group, and the others where it is in group 0 (table 12-14).
            ICC_SGI1R => self.send(core, value, true),
            ICC_SGI0R | ICC_ASGI1R => self.send(core, value, false),
            _ => {}
        }
    }

    /// The end of an interrupt of a group. If it is not the one that was acknowledged
    /// last, which is UNPREDICTABLE, the highest priority in use is given up all the
    /// same.
    fn end(&mut self, core: usize, value: u64, group: usize) {
        let id = value & INTID;
        if id >= COUNT.into() || self.group(core, id as u32) != group {
            return;
        }
        let interface = &mut self.cores[core].interface;
        if interface.running_group() == Some(group) {
            interface.priorities.end(group);
            if interface.control & EOI_MODE == 0 {
                self.deactivate(core, value);
            }
        }
    }

    fn deactivate(&mut self, core: usize, value: u64) {
        let id = value & INTID;
        if id < COUNT.into() {
            self.states(core, id as u32).active &= !bit(id as u32);
        }
    }

    /// Sends an SGI, to those cores where it is in group 0 or, if `both`, in either.
    fn send(&mut self, core: usize, value: u64, both: bool) {
        /// To all but the sender (IRM).
        const OTHERS: u64 = 1 << 40;
        /// Aff3, Aff2 and Aff1, which are 0 for every core.
        const AFFINITY: u64 = 0xff << 48 | 0xff << 32 | 0xff << 16;
        let sgi = bit((value >> 24) as u32 & 15);
        let targets = match value {
            _ if value & OTHERS != 0 => !(1 << core),
            _ if value & AFFINITY != 0 => 0,
            _ => value & 0xffff,
        };
        for (i, target) in self.cores.iter_mut().enumerate() {
            if targets >> i & 1 == 1 && (both || target.own.groups & sgi == 0) {
                target.own.latched |= sgi;
            }
        }
    }

    /// The frame at an offset, and the offset in it. `None` if nothing is there.
    fn frame(&self, offset: u64) -> Option<(Frame, u64)> {
        let Some(offset) = offset.checked_sub(REDISTRIBUTORS) else {
            return (offset < DISTRIBUTOR_END).then_some((Frame::Distributor, offset));
        };
        let core = (offset / REDISTRIBUTOR_SIZE) as usize;
        let frame = match offset % REDISTRIBUTOR_SIZE {
            ..FRAME => Frame::Redistributor(core),
            _ => Frame::Private(core),
        };
        (core < self.cores.len()).then_some((frame, offset % FRAME))
    }

    /// Whether anything is at an offset. If so, it answers to every size.
    pub(super) fn answers(&self, offset: u64) -> bool {
        self.frame(offset).is_some()
    }

    /// An access by any core. `timers` are the PPIs of each core whose lines are high.
    pub(super) fn load(&self, offset: u64, size: u8, timers: &[u128]) -> Loaded {
        let Some((frame, offset)) = self.frame(offset) else {
            return Loaded::Fault;
        };
        Loaded::Value(match frame {
            Frame::Distributor => self.load_distributor(offset, size),
            Frame::Redistributor(core) => self.load_redistributor(core, offset, size),
            Frame::Private(core) => self.load_private(core, offset, size, timers[core]),
        })
    }

    /// False if nothing is there.
    pub(super) fn store(&mut self, offset: u64, size: u8, value: u64) -> bool {
        let Some((frame, offset)) = self.frame(offset) else {
            return false;
        };
        match (frame, offset, size) {
            (Frame::Distributor, ..) => self.store_distributor(offset, size, value),
            (Frame::Redistributor(core), GICR_WAKER, 4) => {
                self.cores[core].asleep = value as u32 & PROCESSOR_SLEEP != 0;
            }
            (Frame::Redistributor(_), ..) => {}
            (Frame::Private(core), ..) => {
                let Core {
                    own, priorities, ..
                } = &mut self.cores[core];
                Block {
                    set: PRIVATE_SET,
                    first: 0,
                    states: own,
                    priorities: &mut priorities[..],
                }
                .store(offset, size, value);
            }
        }
        true
    }

    fn load_distributor(&self, offset: u64, size: u8) -> u64 {
        match (offset, size) {
            (CTLR, 4) => (DS_ARE | self.forwarded).into(),
            (TYPER, 4) => DISTRIBUTOR_TYPE.into(),
            (IIDR, 4) => IMPLEMENTER.into(),
            (ICFGR..ICFGR_END, 4) => configuration(self.edges, offset),
            (IROUTER..IROUTER_END, 4 | 8) => {
                part(self.routes[(offset - IROUTER) as usize / 8], offset, size)
            }
            (ID..FRAME, 4) => DISTRIBUTOR_ID[(offset - ID) as usize / 4].into(),
            _ => Block {
                set: SPI_SET,
                first: FIRST_SPI,
                states: &self.shared,
                priorities: &self.priorities[..],
            }
            .load(offset, size, self.pending()),
        }
    }

    fn store_distributor(&mut self, offset: u64, size: u8, value: u64) {
        match (offset, size) {
            (CTLR, 4) => self.forwarded = value as u32 & 3,
            (ICFGR..ICFGR_END, 4) => {
                let first = 4 * (offset - ICFGR) as u32;
                for i in 0..16 {
                    let (id, edge) = (first + i, u128::from(value >> (2 * i + 1) & 1));
                    self.edges = (self.edges & !bit(id) | edge << id) & SPI_SET;
                }
            }
            (IROUTER..IROUTER_END, 4 | 8) => {
                let route = &mut self.routes[(offset - IROUTER) as usize / 8];
                let value = match (size, offset % 8) {
                    (8, _) => value,
                    (_, 0) => *route >> 32 << 32 | value,
                    _ => value << 32 | *route & 0xffff_ffff,
                };
                *route = value & ROUTE;
            }
            _ => Block {
                set: SPI_SET,
                first: FIRST_SPI,
                states: &mut self.shared,
                priorities: &mut self.priorities[..],
            }
            .store(offset, size, value),
        }
    }

    fn load_redistributor(&self, core: usize, offset: u64, size: u8) -> u64 {
        match (offset, size) {
            (GICR_CTLR, 4) => CLEAR_ENABLE_SUPPORTED.into(),
            (GICR_IIDR, 4) => IMPLEMENTER.into(),
            (GICR_TYPER..GICR_TYPER_END, 4 | 8) => {
                // The affinity, which cores would share LPIs, the number, and whether
                // this is the last one.
                let last = u64::from(core + 1 == self.cores.len());
                let core = core as u64;
                part(core << 32 | 1 << 24 | core << 8 | last << 4, offset, size)
            }
            (GICR_WAKER, 4) if self.cores[core].asleep => {
                (CHILDREN_ASLEEP | PROCESSOR_SLEEP).into()
            }
            (ID..FRAME, 4) => REDISTRIBUTOR_ID[(offset - ID) as usize / 4].into(),
            _ => 0,
        }
    }

    fn load_private(&self, core: usize, offset: u64, size: u8, timers: u128) -> u64 {
        let Core {
            own, priorities, ..
        } = &self.cores[core];
        match (offset, size) {
            (ICFGR..ICFGR_END, 4) => configuration(SGI_SET, offset),
            _ => Block {
                set: PRIVATE_SET,
                first: 0,
                states: own,
                priorities: &priorities[..],
            }
            .load(offset, size, own.latched | timers),
        }
    }
}

impl Controller for Gic3 {
    fn wires(&self) -> &[(u8, u64)] {
        &self.wires
    }

    /// An interrupt of group 0 is an FIQ, and one of group 1 an IRQ (4.6.2).
    fn signal(&self, core: usize, timers: u128) -> Option<Signal> {
        let (id, group, priority) = self.best(core, timers)?;
        let interface = &self.cores[core].interface;
        interface.signals(group, priority).then_some(Signal {
            id: id as u8,
            fast: group == 0,
        })
    }

    fn look(&mut self, asking: u64) {
        let asking = u128::from(asking) << FIRST_SPI;
        self.shared.latched |= asking & !self.asking & self.edges;
        self.asking = asking;
    }

    fn raise(&mut self, spi: u8) {
        self.shared.latched |= bit(FIRST_SPI + u32::from(spi));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPI: u32 = 40;
    const OTHER: u32 = 50;
    const SGI: u32 = 3;

    /// Where the frame begins that has the registers of an interrupt for a core.
    fn frame(core: usize, id: u32) -> u64 {
        match id {
            ..FIRST_SPI => REDISTRIBUTORS + core as u64 * REDISTRIBUTOR_SIZE + FRAME,
            _ => 0,
        }
    }

    fn waker(core: usize) -> u64 {
        frame(core, 0) - FRAME + GICR_WAKER
    }

    fn load(gic: &Gic3, offset: u64, size: u8) -> Option<u64> {
        match gic.load(offset, size, &[0; 8]) {
            Loaded::Value(value) => Some(value),
            _ => None,
        }
    }

    fn write(gic: &mut Gic3, offset: u64, value: u32) {
        assert!(gic.store(offset, 4, value.into()), "{offset:#x}");
    }

    fn set_bit(gic: &mut Gic3, core: usize, registers: u64, id: u32) {
        let offset = frame(core, id) + registers + 4 * u64::from(id / 32);
        write(gic, offset, 1 << (id % 32));
    }

    fn is_set(gic: &Gic3, core: usize, registers: u64, id: u32) -> bool {
        let offset = frame(core, id) + registers + 4 * u64::from(id / 32);
        load(gic, offset, 4).unwrap() >> (id % 32) & 1 == 1
    }

    fn put_in_group_1(gic: &mut Gic3, id: u32) {
        let offset = frame(0, id) + IGROUPR + 4 * u64::from(id / 32);
        let groups = load(gic, offset, 4).unwrap() as u32;
        write(gic, offset, groups | 1 << (id % 32));
    }

    fn read(gic: &mut Gic3, number: u16) -> u64 {
        gic.read_control(0, number, 0)
    }

    fn told(gic: &Gic3, core: usize) -> Option<(u32, bool)> {
        let signal = gic.signal(core, 0);
        signal.map(|signal| (signal.id.into(), signal.fast))
    }

    /// For so many cores, both groups are on and every priority is let through. The
    /// interrupts are in group 0, and those of core 0 enabled with these priorities.
    fn gic(cores: u8, interrupts: &[(u32, u8)]) -> Gic3 {
        let mut gic = Gic3::new(vec![]);
        gic.connect(cores);
        write(&mut gic, CTLR, 3);
        for core in 0..cores.into() {
            write(&mut gic, waker(core), 0);
            for (number, value) in [(ICC_PMR, 0xff), (ICC_IGRPEN0, 1), (ICC_IGRPEN1, 1)] {
                gic.set_control(core, number, value);
            }
        }
        for &(id, priority) in interrupts {
            set_bit(&mut gic, 0, ISENABLER, id);
            let offset = frame(0, id) + IPRIORITYR + u64::from(id);
            assert!(gic.store(offset, 1, priority.into()));
        }
        gic
    }

    /// The field descriptions of 12.2.1 to 12.2.22, with one register for five bits of
    /// priority and with the least binary points for them (table 4-7).
    #[test]
    fn registers_of_the_interface_have_their_reset_values_and_bits() {
        for (number, reset, ones) in [
            (ICC_PMR, 0, 0xf8),
            (ICC_IAR0, 1023, 1023),
            (ICC_EOIR0, 0, 0),
            (ICC_HPPIR0, 1023, 1023),
            (ICC_BPR0, 2, 7),
            (ICC_AP0R0, 0, 0xffff_ffff),
            (ICC_AP1R0, 0, 0xffff_ffff),
            (ICC_DIR, 0, 0),
            (ICC_RPR, 0xff, 0xff),
            (ICC_SGI1R, 0, 0),
            (ICC_ASGI1R, 0, 0),
            (ICC_SGI0R, 0, 0),
            (ICC_IAR1, 1023, 1023),
            (ICC_EOIR1, 0, 0),
            (ICC_HPPIR1, 1023, 1023),
            (ICC_BPR1, 3, 7),
            (ICC_CTLR, 0x8c00, 0x8c03),
            (ICC_SRE, 7, 7),
            (ICC_IGRPEN0, 0, 1),
            (ICC_IGRPEN1, 0, 1),
        ] {
            let mut gic = Gic3::new(vec![]);
            assert_eq!(read(&mut gic, number), reset, "{number:#x}");
            gic.set_control(0, number, !0);
            assert_eq!(read(&mut gic, number), ones, "{number:#x}");
        }
        // 12.2.4 and 12.2.5: less than the least value sets the least one.
        let mut gic = Gic3::new(vec![]);
        for (number, least) in [(ICC_BPR0, 2), (ICC_BPR1, 3)] {
            for value in [0, 7, 8, 5, 1] {
                gic.set_control(0, number, value);
                assert_eq!(read(&mut gic, number), (value & 7).max(least));
            }
        }
    }

    /// 4.8: the lowest value is the highest priority. 4.8.5: only what is higher than
    /// the mask is signalled, but HighestPriorityPendingInterrupt does not look at it.
    #[test]
    fn interrupts_come_by_priority_and_then_by_number() {
        let mut gic = gic(1, &[(SPI, 0x80), (OTHER, 0x40), (60, 0x80)]);
        for id in [60, SPI, OTHER] {
            set_bit(&mut gic, 0, ISPENDR, id);
        }
        gic.set_control(0, ICC_PMR, 0x40);
        assert_eq!((told(&gic, 0), read(&mut gic, ICC_IAR0)), (None, 1023));
        assert_eq!(read(&mut gic, ICC_HPPIR0), OTHER.into());
        gic.set_control(0, ICC_PMR, 0xff);
        for (id, priority) in [(OTHER, 0x40), (SPI, 0x80), (60, 0x80)] {
            assert_eq!(told(&gic, 0), Some((id, true)));
            assert_eq!(read(&mut gic, ICC_IAR0), id.into());
            assert_eq!(read(&mut gic, ICC_RPR), priority);
            assert_eq!(read(&mut gic, ICC_AP0R0), 1 << (priority >> 3));
            assert_eq!(told(&gic, 0), None);
            // What is running does not count for this, either.
            assert!(read(&mut gic, ICC_HPPIR0) != u64::from(id));
            gic.set_control(0, ICC_EOIR0, id.into());
            assert!(!is_set(&gic, 0, ISACTIVER, id));
        }
        assert_eq!(read(&mut gic, ICC_RPR), 0xff);
    }

    /// 12.9.20: the affinity is that of one core. An SPI for one that does not exist may
    /// stay where it is, and what was written can be read.
    #[test]
    fn an_spi_reaches_the_core_that_it_is_for() {
        let mut gic = gic(3, &[(SPI, 0x80)]);
        set_bit(&mut gic, 0, ISPENDR, SPI);
        let route = IROUTER + 8 * u64::from(SPI - FIRST_SPI);
        for (value, target) in [
            (0, Some(0)),
            (2, Some(2)),
            (ROUTING_MODE | 1, Some(1)),
            (3, None),
            (1 << 8, None),
            (1 << 32, None),
        ] {
            assert!(gic.store(route, 8, value));
            for core in 0..3 {
                let expected = (target == Some(core)).then_some((SPI, true));
                assert_eq!(told(&gic, core), expected, "{value:#x}, core {core}");
            }
            assert!(is_set(&gic, 0, ISPENDR, SPI));
            assert_eq!(load(&gic, route, 8), Some(value));
        }
    }

    /// 11.1: the redistributor of a core that sleeps does not forward any interrupts.
    /// 12.11.40: it releases those that are pending on the interface.
    #[test]
    fn a_core_that_sleeps_gets_nothing() {
        for (group, acknowledge, highest) in [(0, ICC_IAR0, ICC_HPPIR0), (1, ICC_IAR1, ICC_HPPIR1)]
        {
            let mut gic = gic(1, &[(SPI, 0x80)]);
            if group == 1 {
                put_in_group_1(&mut gic, SPI);
            }
            write(&mut gic, waker(0), PROCESSOR_SLEEP);
            assert_eq!(load(&gic, waker(0), 4), Some(6));
            set_bit(&mut gic, 0, ISPENDR, SPI);
            assert!(is_set(&gic, 0, ISPENDR, SPI));
            assert_eq!(told(&gic, 0), None);
            assert_eq!(read(&mut gic, highest), 1023);
            assert_eq!(read(&mut gic, acknowledge), 1023);
            write(&mut gic, waker(0), 0);
            assert_eq!(load(&gic, waker(0), 4), Some(0));
            assert_eq!(told(&gic, 0), Some((SPI, group == 0)));
            assert_eq!(read(&mut gic, highest), SPI.into());
            assert_eq!(read(&mut gic, acknowledge), SPI.into());
        }
    }

    /// Table 12-14 for GICD_CTLR.DS == 1, and the fields of 12.2.20 and 12.2.21.
    #[test]
    fn each_register_sends_to_the_cores_that_it_may_reach() {
        const IRM: u64 = 1 << 40;
        for (register, reaches_group_1) in
            [(ICC_SGI1R, true), (ICC_ASGI1R, false), (ICC_SGI0R, false)]
        {
            // It is in group 1 at core 1 only.
            for (value, mut expected) in [
                (0b111, [true, true, true]),
                (0b010, [false, true, false]),
                (0b1100, [false, false, true]),
                (0, [false; 3]),
                (IRM, [true, false, true]),
                (IRM | 0b010, [true, false, true]),
                // Affinities that no core has.
                (0b111 | 1 << 16, [false; 3]),
                (0b111 | 1 << 32, [false; 3]),
                (0b111 | 1 << 48, [false; 3]),
            ] {
                // Without IRM the sender does not matter, and here it is core 1.
                let mut gic = gic(3, &[]);
                write(&mut gic, frame(1, SGI) + IGROUPR, 1 << SGI);
                gic.set_control(1, register, u64::from(SGI) << 24 | value);
                expected[1] &= reaches_group_1;
                for (core, expected) in expected.into_iter().enumerate() {
                    let pending = load(&gic, frame(core, SGI) + ISPENDR, 4);
                    let expected = u64::from(expected) << SGI;
                    let what = format!("{register:#x}, {value:#x}, core {core}");
                    assert_eq!(pending, Some(expected), "{what}");
                }
            }
        }
    }

    /// 4.7.2, and HighestPriorityPendingInterrupt.
    #[test]
    fn a_group_that_the_interface_disables_hides_the_other() {
        for group in [0, 1] {
            // The more important one is in this group, and the other one in the other.
            let mut first = gic(1, &[(SPI, 0x80), (OTHER, 0x90)]);
            put_in_group_1(&mut first, [OTHER, SPI][group]);
            for id in [SPI, OTHER] {
                set_bit(&mut first, 0, ISPENDR, id);
            }
            let highest = [ICC_HPPIR0, ICC_HPPIR1];
            let acknowledge = [ICC_IAR0, ICC_IAR1];
            assert_eq!(told(&first, 0), Some((SPI, group == 0)));
            assert_eq!(read(&mut first, highest[group]), SPI.into());
            assert_eq!(read(&mut first, highest[1 - group]), 1023);
            assert_eq!(read(&mut first, acknowledge[1 - group]), 1023);

            let mut gic = first.clone();
            write(&mut gic, CTLR, 2 >> group);
            assert_eq!(told(&gic, 0), Some((OTHER, group == 1)));
            assert_eq!(read(&mut gic, highest[group]), 1023);
            assert_eq!(read(&mut gic, highest[1 - group]), OTHER.into());
            assert_eq!(read(&mut gic, acknowledge[1 - group]), OTHER.into());

            let mut gic = first.clone();
            gic.set_control(0, [ICC_IGRPEN0, ICC_IGRPEN1][group], 0);
            assert_eq!(told(&gic, 0), None);
            for number in highest.into_iter().chain(acknowledge) {
                assert_eq!(read(&mut gic, number), 1023, "{number:#x}");
            }
        }
    }

    /// Table 4-1, and the pseudocode of ICC_EOIR0_EL1 and ICC_EOIR1_EL1.
    #[test]
    fn an_end_counts_if_it_is_for_the_group_that_runs() {
        const FOREIGN: u32 = 60;
        for (own, foreign) in [(ICC_EOIR0, ICC_EOIR1), (ICC_EOIR1, ICC_EOIR0)] {
            let mut gic = gic(1, &[(SPI, 0x80), (OTHER, 0x40), (FOREIGN, 0x20)]);
            let in_group_1 = match own {
                ICC_EOIR1 => &[SPI, OTHER][..],
                _ => &[FOREIGN],
            };
            for &id in in_group_1 {
                put_in_group_1(&mut gic, id);
            }
            let acknowledge = |gic: &mut Gic3, id: u32| {
                set_bit(gic, 0, ISPENDR, id);
                let read = [ICC_IAR0, ICC_IAR1].map(|number| read(gic, number));
                assert!(read.contains(&id.into()));
            };
            let nothing = |gic: &Gic3, number: u16, value: u64| {
                let mut after = gic.clone();
                after.set_control(0, number, value);
                assert!(after == *gic, "{number:#x}, {value}");
            };
            // Nothing is running.
            set_bit(&mut gic, 0, ISACTIVER, OTHER);
            nothing(&gic, own, OTHER.into());
            set_bit(&mut gic, 0, ICACTIVER, OTHER);

            acknowledge(&mut gic, SPI);
            for id in [96, 1019, 1020, 1023, 0xff_ffff] {
                nothing(&gic, own, id);
            }
            nothing(&gic, foreign, SPI.into());
            nothing(&gic, own, FOREIGN.into());
            // The other group has the highest priority in use.
            acknowledge(&mut gic, FOREIGN);
            nothing(&gic, own, SPI.into());
            gic.set_control(0, foreign, FOREIGN.into());
            assert_eq!(read(&mut gic, ICC_RPR), 0x80);
            // One that is not active, by the bits that have a number.
            gic.set_control(0, own, 0xff << 24 | u64::from(OTHER));
            assert_eq!(read(&mut gic, ICC_RPR), 0xff);
            assert!(is_set(&gic, 0, ISACTIVER, SPI));
            // The one that was acknowledged.
            set_bit(&mut gic, 0, ICACTIVER, SPI);
            acknowledge(&mut gic, SPI);
            gic.set_control(0, own, SPI.into());
            assert_eq!(read(&mut gic, ICC_RPR), 0xff);
            assert!(!is_set(&gic, 0, ISACTIVER, SPI));
        }
    }

    /// 4.1.1 and 12.2.8. Without EOImode, ICC_DIR_EL1 is UNPREDICTABLE.
    #[test]
    fn dropping_the_priority_can_be_apart_from_deactivation() {
        for id in [SGI, SPI] {
            let mut gic = gic(1, &[(id, 0x80)]);
            gic.set_control(0, ICC_CTLR, EOI_MODE);
            set_bit(&mut gic, 0, ISPENDR, id);
            assert_eq!(read(&mut gic, ICC_IAR0), id.into());
            gic.set_control(0, ICC_EOIR0, id.into());
            assert_eq!(read(&mut gic, ICC_RPR), 0xff);
            assert!(is_set(&gic, 0, ISACTIVER, id));
            // It does not come again before it is deactivated.
            set_bit(&mut gic, 0, ISPENDR, id);
            assert_eq!(told(&gic, 0), None);
            for (control, value, is_active) in [
                (0, id, true),
                (EOI_MODE, 96, true),
                (EOI_MODE, 1023, true),
                (EOI_MODE, id, false),
            ] {
                gic.set_control(0, ICC_CTLR, control);
                gic.set_control(0, ICC_DIR, value.into());
                assert_eq!(is_set(&gic, 0, ISACTIVER, id), is_active);
            }
            assert_eq!(told(&gic, 0), Some((id, true)));
        }
    }

    /// 4.8.2 and table 4-9: the binary point of group 1 is its own, less one, or
    /// with CBPR that of group 0.
    #[test]
    fn group_1_has_a_binary_point_of_its_own() {
        for (control, shown, comes) in [(0, 5, true), (CBPR, 6, false)] {
            let mut gic = gic(1, &[(SPI, 0x60), (OTHER, 0x40)]);
            for id in [SPI, OTHER] {
                put_in_group_1(&mut gic, id);
            }
            // With the first, 0x40 and 0x60 differ, and with the second not.
            gic.set_control(0, ICC_BPR1, 5);
            gic.set_control(0, ICC_BPR0, 5);
            gic.set_control(0, ICC_CTLR, control);
            assert_eq!(read(&mut gic, ICC_BPR1), shown);
            set_bit(&mut gic, 0, ISPENDR, SPI);
            assert_eq!(read(&mut gic, ICC_IAR1), SPI.into());
            assert_eq!(read(&mut gic, ICC_AP0R0), 0);
            set_bit(&mut gic, 0, ISPENDR, OTHER);
            assert_eq!(told(&gic, 0).is_some(), comes);
        }
        // 12.2.5: it is one more, at most 7, and a write is ignored.
        let mut gic = gic(1, &[]);
        gic.set_control(0, ICC_BPR1, 4);
        gic.set_control(0, ICC_CTLR, CBPR);
        for (point, shown) in [(2, 3), (5, 6), (6, 7), (7, 7)] {
            gic.set_control(0, ICC_BPR0, point);
            gic.set_control(0, ICC_BPR1, 5);
            assert_eq!(read(&mut gic, ICC_BPR1), shown);
        }
        gic.set_control(0, ICC_CTLR, 0);
        assert_eq!(read(&mut gic, ICC_BPR1), 4);
    }

    /// The lines of the timers are those of PPIs of one core, and any core can see them
    /// in its redistributor.
    #[test]
    fn timers_interrupt_as_long_as_their_line_is_high() {
        let mut gic = gic(2, &[(30, 0x80), (27, 0x40)]);
        let both = 1 << 30 | 1 << 27;
        let id = |gic: &Gic3, timers| gic.signal(0, timers).map(|signal| signal.id);
        for (core, expected) in [(0, both), (1, 0)] {
            let offset = frame(core, 0) + ISPENDR;
            let pending = gic.load(offset, 4, &[u128::from(both), 0]);
            assert!(matches!(pending, Loaded::Value(value) if value == expected));
        }
        let both = both.into();
        assert_eq!((id(&gic, both), id(&gic, 1 << 30)), (Some(27), Some(30)));
        assert_eq!(id(&gic, 0), None);
        assert_eq!(gic.read_control(0, ICC_IAR0, both), 27);
        gic.set_control(0, ICC_EOIR0, 27);
        assert_eq!(id(&gic, both), Some(27));
        // They cannot be made edges.
        write(&mut gic, frame(0, 0) + ICFGR + 4, !0);
        assert_eq!(load(&gic, frame(0, 0) + ICFGR + 4, 4), Some(0));
    }

    /// 12.1.3: the sizes that registers have. Everything else reads as
    /// zero and is ignored where there is a frame, and nothing answers elsewhere.
    #[test]
    fn registers_have_sizes_and_frames_have_ends() {
        let ones = 0xffff_ffff_ffff_ffff_u64;
        let route = IROUTER + 8 * u64::from(SPI - FIRST_SPI);
        let own = frame(1, 0);
        for (offset, kept) in [
            // What all ones leave for accesses of 1, 2, 4 and 8 bytes.
            (IGROUPR + 4, [0, 0, 0xffff_ffff, 0]),
            (own + IGROUPR, [0, 0, 0xffff_ffff, 0]),
            (IPRIORITYR + 40, [0xf8, 0, 0xf8f8_f8f8, 0]),
            (own + IPRIORITYR + 8, [0xf8, 0, 0xf8f8_f8f8, 0]),
            (route, [0, 0, 0x80ff_ffff, 0xff_80ff_ffff]),
            (route + 4, [0, 0, 0xff, 0]),
            // Without a register, or for interrupts that are elsewhere.
            (IGROUPR, [0; 4]),
            (IPRIORITYR + 8, [0; 4]),
            (own + IGROUPR + 4, [0; 4]),
            (own + IPRIORITYR + 40, [0; 4]),
            (0x6000, [0; 4]),
            (0xc000, [0; 4]),
        ] {
            for (size, kept) in [1, 2, 4, 8].into_iter().zip(kept) {
                if offset % u64::from(size) != 0 {
                    continue;
                }
                let mut gic = gic(3, &[]);
                assert!(gic.answers(offset));
                assert!(gic.store(offset, size, ones >> (64 - 8 * size)));
                let what = format!("{offset:#x}, {size} bytes");
                assert_eq!(load(&gic, offset, size), Some(kept), "{what}");
            }
        }
        // The halves of a route are apart from each other.
        let mut halves = gic(3, &[]);
        write(&mut halves, route + 4, 5);
        write(&mut halves, route, 7);
        assert_eq!(load(&halves, route, 8), Some(5 << 32 | 7));
        // The affinity of a core, its number, and whether it is the last one.
        for (core, last) in [(1_u64, 0), (2, 1 << 4)] {
            let offset = REDISTRIBUTORS + core * REDISTRIBUTOR_SIZE + GICR_TYPER;
            let lower = 1 << 24 | core << 8 | last;
            for (offset, size, expected) in [
                (offset, 8, core << 32 | lower),
                (offset, 4, lower),
                (offset + 4, 4, core),
                (offset, 2, 0),
                (offset, 1, 0),
            ] {
                assert_eq!(load(&halves, offset, size), Some(expected));
            }
        }
        for (offset, is_there) in [
            (0xfffc, true),
            (0x1_0000, false),
            (0x9_fffc, false),
            (0xa_0000, true),
            (0xf_fffc, true),
            (0x10_0000, false),
            (0x19_fffc, false),
        ] {
            assert_eq!(halves.answers(offset), is_there, "{offset:#x}");
            assert_eq!(load(&halves, offset, 4).is_some(), is_there);
            assert_eq!(halves.store(offset, 4, 0), is_there);
        }
    }
}
