//! One RISC-V computer.

use super::{
    assembly::{ALL_REGISTERS, REGISTERS},
    cache::Caches,
    csr::{
        Csrs, MACHINE, MEI, MIE, MPIE, MPP, MSI, MTI, SEI, SIE, SPIE, SPP, SSI, STI, SUPERVISOR,
        USER, csr_name,
    },
    device::{Clint, Device, STEPS_PER_TICK},
    device_tree::device_tree,
    inst::Xlen,
    paging::Mode,
    plic::SOURCES,
    pmp::Use,
};
use crate::{
    Computer, Explanation, Flow, Isa, Observer, Page, Screen, Snapshot, Step, Stop, Trap,
    memory::Ram,
};
use std::{
    collections::VecDeque,
    fmt,
    ops::{Deref, DerefMut, Range},
};

/// Where the RAM of every board begins, and where flat images are loaded and entered.
pub const RAM_BASE: u64 = 0x8000_0000;
/// Largest RAM. A machine keeps a table of the pages it owns, eight bytes each.
const RAM_LIMIT: u64 = 1 << 36;

/// What EBREAK does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ebreak {
    /// Ends the run with the exit code in `a0`, as programs for AM and many
    /// other bare-metal environments expect.
    Halt,
    /// Raises a breakpoint exception, as the ISA says.
    Trap,
}

/// What a load or store does whose address is not a multiple of its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misaligned {
    /// It succeeds in RAM. Devices refuse it.
    Complete,
    /// Raises an address-misaligned exception.
    Trap,
}

/// What a machine is made of.
#[derive(Clone, Debug)]
pub struct Config {
    /// Width of registers and addresses.
    pub xlen: Xlen,
    /// Whether the hart has compressed instructions. Without them, a jump to
    /// an address that is not a multiple of four is an exception.
    pub compressed: bool,
    /// Whether the hart has floating point numbers of single and double precision
    /// (F and D). A program has to turn them on in `mstatus` first.
    pub float: bool,
    /// Whether the hart has supervisor mode, with virtual memory (Sv32 or Sv39)
    /// and a timer for it (Sstc).
    pub supervisor: bool,
    /// Entries for physical memory protection: 0, 16 or 64. With any, lower
    /// levels can use only the memory that machine mode allows them to.
    pub pmp: u8,
    /// What EBREAK does.
    pub ebreak: Ebreak,
    /// What misaligned loads and stores do.
    pub misaligned: Misaligned,
    /// Address and size of each RAM. The program goes to the first one.
    pub ram: Vec<(u64, u64)>,
    /// Address and size of each device.
    pub devices: Vec<(u64, u64, Device)>,
    /// Whether a description of the machine for operating systems is at the
    /// end of the first RAM, a devicetree, with its address in `a1`.
    pub device_tree: bool,
}

impl Default for Config {
    /// 128 MiB of RAM, a port for numbers and characters, and a timer.
    fn default() -> Self {
        Self {
            xlen: Xlen::Rv32,
            compressed: true,
            float: false,
            supervisor: false,
            pmp: 0,
            ebreak: Ebreak::Trap,
            misaligned: Misaligned::Complete,
            ram: vec![(RAM_BASE, 128 << 20)],
            devices: vec![
                (0x0200_0000, 0x1_0000, Device::Clint(Clint::default())),
                (0x1000_0000, 8, Device::Port),
            ],
            device_tree: false,
        }
    }
}

/// Something that arrives from outside the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    /// The value for a load that waits, or for the next one that would.
    Answer(u64),
    /// In place of an answer: the device reports an error, and the load ends
    /// with an access fault. If this is the next answer when the program stores
    /// to an [external device](Device::External), it is for the store.
    BusError,
    /// A character for the serial line.
    Serial(u8),
    /// A key was pressed or released. The code is AM's, see
    /// [`KEYS`](super::nemu::KEYS).
    Key {
        /// Which key.
        code: u8,
        /// Whether it was pressed.
        down: bool,
    },
    /// Makes an interrupt pending until a hart takes it.
    Interrupt {
        /// The hart that it is for.
        hart: u8,
        /// 3, 7 or 11 for the software, timer or external interrupt of machine
        /// mode, 1, 5 or 9 for those of supervisor mode.
        cause: u8,
    },
}

/// A [`Trap`] of this machine, described in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Exception(pub Trap);

impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.0.value;
        match self.0.cause {
            0 => write!(f, "misaligned jump to {value:#010x}"),
            1 => write!(f, "no instruction can be fetched from {value:#010x}"),
            2 => write!(f, "illegal instruction {value:#010x}"),
            3 => write!(f, "breakpoint"),
            4 => write!(f, "misaligned load from {value:#010x}"),
            5 => write!(f, "load from {value:#010x}, where nothing can be read"),
            6 => write!(f, "misaligned store or atomic access to {value:#010x}"),
            7 => write!(f, "store to {value:#010x}, where nothing can be written"),
            8..=11 => write!(f, "environment call without a handler"),
            12 => write!(f, "the page of {value:#010x} cannot be executed"),
            13 => write!(f, "the page of {value:#010x} cannot be read"),
            15 => write!(f, "the page of {value:#010x} cannot be written"),
            cause => write!(f, "exception {cause} ({value:#x})"),
        }
    }
}

/// Something computed from the state or meant for the host. It is not part of
/// the state: a copy starts without it, and all of them are equal.
#[derive(Default)]
pub(super) struct Aside<T>(T);

impl<T: Default> Clone for Aside<T> {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl<T> PartialEq for Aside<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl<T> Deref for Aside<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T> DerefMut for Aside<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// One computer: a hart, its memory, its devices, and its position in time.
/// Any number of them can exist, and copies share nothing observable.
#[derive(Clone, PartialEq)]
pub struct Machine {
    pub(super) xlen: Xlen,
    pub(super) compressed: bool,
    pub(super) float: bool,
    pub(super) supervisor: bool,
    pub(super) ebreak: Ebreak,
    pub(super) misaligned: Misaligned,
    pub(super) pc: u64,
    /// On RV32 the upper halves are zero.
    pub(super) regs: [u64; 32],
    /// Narrower numbers have ones above them.
    pub(super) floats: [u64; 32],
    pub(super) privilege: u8,
    pub(super) csrs: Csrs,
    /// What the last load-reserved has reserved. A trap ends it, so that no
    /// other context can use it by accident.
    pub(super) reservation: Option<Reservation>,
    pub(super) ram: Ram,
    pub(super) devices: Vec<(Range<u64>, Device)>,
    /// Values for loads from outside that have not happened yet, `None` for a
    /// bus error.
    pub(super) answers: VecDeque<Option<u64>>,
    /// Interrupts sent from outside and not taken yet, as bits of `mip`.
    pub(super) injected: u64,
    pub(super) steps: u64,
    /// The clock less what follows from the step count: sleeping moves it on.
    pub(super) clock: u64,
    pub(super) halted: Option<u64>,
    /// `WFI` has completed, and only something from outside can wake the hart.
    pub(super) asleep: bool,
    pub(super) output: Aside<Vec<u8>>,
    /// Step before which no interrupt can be taken unless something changes.
    pub(super) quiet_until: Aside<u64>,
    pub(super) caches: Aside<Caches>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Reservation {
    /// The address the program used.
    pub virt: u64,
    /// Where that is in RAM.
    pub place: usize,
    pub size: u8,
}

impl Machine {
    /// A machine at reset: registers and memory are zero, and the program
    /// counter is at the start of RAM.
    pub fn new(config: Config) -> Result<Self, String> {
        let first = config.ram.first().ok_or("the machine has no RAM")?;
        let mut ranges = vec![];
        let limit = RAM_LIMIT.min(usize::MAX as u64);
        if config.ram.iter().any(|&(_, size)| size > limit) {
            return Err(format!("a RAM is larger than {limit:#x} bytes"));
        }
        let mapped = config.ram.iter().map(|r| (r.0, r.1));
        for (base, size) in mapped.chain(config.devices.iter().map(|d| (d.0, d.1))) {
            let end = base.checked_add(size).filter(|_| size > 0);
            let end = end.ok_or_else(|| format!("the range at {base:#x} is empty or too large"))?;
            if config.xlen == Xlen::Rv32 && end > 1 << 32 {
                return Err(format!("the range at {base:#x} is beyond 32-bit addresses"));
            }
            ranges.push(base..end);
        }
        ranges.sort_by_key(|r| r.start);
        if let Some(pair) = ranges.windows(2).find(|pair| pair[0].end > pair[1].start) {
            return Err(format!("two ranges overlap at {:#x}", pair[1].start));
        }
        if ![0, 16, 64].contains(&config.pmp) {
            return Err("a hart has 0, 16 or 64 PMP entries".into());
        }
        let sources = 1..SOURCES as u8;
        for (_, _, device) in &config.devices {
            if let Device::Plic(plic) = device
                && plic.wires.iter().any(|wire| !sources.contains(&wire.0))
            {
                return Err(format!("a PLIC has the sources {sources:?}"));
            }
        }
        let tree = if config.device_tree {
            let tree = device_tree(&config);
            // Where the last 2 MiB begin, so that it is out of the way and
            // can be mapped by one large page.
            let place = (first.1.saturating_sub(tree.len() as u64)) & !0x1f_ffff;
            if place == 0 {
                return Err("the RAM is too small for a devicetree".into());
            }
            Some((first.0 + place, tree))
        } else {
            None
        };
        // Adjoining RAMs are one, so that an access may span them.
        let mut ram = config.ram.clone();
        ram.sort_unstable();
        ram.dedup_by(|next, last| {
            let adjoin = last.0 + last.1 == next.0;
            last.1 += if adjoin { next.1 } else { 0 };
            adjoin
        });
        let program = ram.iter().rposition(|r| r.0 <= first.0).expect("a RAM");
        ram.swap(0, program);
        let mut machine = Self {
            xlen: config.xlen,
            compressed: config.compressed,
            float: config.float,
            supervisor: config.supervisor,
            ebreak: config.ebreak,
            misaligned: config.misaligned,
            pc: first.0,
            regs: [0; 32],
            floats: [0; 32],
            privilege: MACHINE,
            csrs: Csrs::new(config.pmp, config.supervisor),
            reservation: None,
            ram: Ram::new(ram),
            devices: config
                .devices
                .into_iter()
                .map(|(base, size, device)| (base..base + size, device))
                .collect(),
            answers: VecDeque::new(),
            injected: 0,
            steps: 0,
            clock: 0,
            halted: None,
            asleep: false,
            output: Aside::default(),
            quiet_until: Aside::default(),
            caches: Aside::default(),
        };
        if let Some((addr, tree)) = tree {
            machine.write(addr, &tree);
            machine.regs[11] = addr;
        }
        Ok(machine)
    }

    /// Width of its registers and addresses.
    pub fn xlen(&self) -> Xlen {
        self.xlen
    }

    /// The integer registers, `x0` first. In a 32-bit machine they are
    /// sign-extended.
    pub fn registers(&self) -> &[u64; 32] {
        &self.regs
    }

    /// 0 for user mode, 1 for supervisor mode, 3 for machine mode.
    pub fn privilege(&self) -> u8 {
        self.privilege
    }

    /// Lets the next store-conditional fail, which a hart may do at any time.
    pub fn cancel_reservation(&mut self) {
        self.reservation = None;
    }

    /// False if the hart does not have this level.
    pub fn set_privilege(&mut self, level: u8) -> bool {
        let exists = match level {
            SUPERVISOR => self.supervisor,
            level => level == USER || level == MACHINE,
        };
        if !exists {
            return false;
        }
        self.privilege = level;
        self.caches.forget_mode();
        self.changed();
        true
    }

    /// Exit code, once the program has ended.
    pub fn halted(&self) -> Option<u64> {
        self.halted
    }

    /// Addresses of each RAM.
    pub fn memory(&self) -> impl Iterator<Item = Range<u64>> {
        self.ram.ranges()
    }

    /// Each device, and the address where it begins.
    pub fn devices(&self) -> impl Iterator<Item = (u64, &Device)> {
        self.devices
            .iter()
            .map(|(range, device)| (range.start, device))
    }

    /// Value of the machine's 10 MHz clock. It follows the step count, and
    /// jumps ahead when the program sleeps until a timer interrupt.
    pub fn time(&self) -> u64 {
        (self.steps / STEPS_PER_TICK).wrapping_add(self.clock)
    }

    /// A copy to start other machines from. It shares memory with this one
    /// until either writes to it, so it costs little.
    pub fn snapshot(&mut self) -> Snapshot<Self> {
        Snapshot::of(self)
    }

    /// Executes one instruction or takes one interrupt.
    pub fn step(&mut self) -> Result<(), Stop<Exception>> {
        match self.run_with(1, &mut ()) {
            Stop::Limit => Ok(()),
            stop => Err(stop),
        }
    }

    /// Executes at most `limit` steps, and tells why it stopped.
    pub fn run(&mut self, limit: u64) -> Stop<Exception> {
        self.run_with(limit, &mut ())
    }

    /// Runs until `condition` holds before a step. One that already holds
    /// stops at once; [`step`](Self::step) first to look for the next time.
    pub fn run_until(
        &mut self,
        limit: u64,
        condition: impl FnMut(&Self) -> bool,
    ) -> Stop<Exception> {
        struct Until<F>(F);
        impl<F: FnMut(&Machine) -> bool> Observer<Machine> for Until<F> {
            fn stop(&mut self, machine: &Machine) -> bool {
                (self.0)(machine)
            }
        }
        self.run_with(limit, &mut Until(condition))
    }

    /// Interrupts that are pending, as bits of `mip`.
    pub(super) fn pending(&self) -> u64 {
        let time = self.time();
        let devices = self.devices.iter().map(|(_, device)| match device {
            Device::Clint(clint) => {
                let timer = if time >= clint.compare { MTI } else { 0 };
                timer | if clint.software { MSI } else { 0 }
            }
            Device::Plic(plic) => plic.interrupts(),
            _ => 0,
        });
        let software = match self.csrs.supervisor_timer() {
            Some(compare) if time >= compare => self.csrs.mip | STI,
            Some(_) => self.csrs.mip & !STI,
            None => self.csrs.mip,
        };
        devices.fold(self.injected | software, |all, bits| all | bits)
    }

    /// Ticks until a timer goes off that has not yet and that raises one of
    /// these `interrupts`. The largest number means that a timer is not set.
    pub(super) fn alarm(&self, interrupts: u64) -> Option<u64> {
        let time = self.time();
        let clints = self.devices.iter().filter_map(|(_, device)| match device {
            Device::Clint(clint) if interrupts & MTI != 0 => Some(clint.compare),
            _ => None,
        });
        let supervisor = self.csrs.supervisor_timer();
        clints
            .chain(supervisor.filter(|_| interrupts & STI != 0))
            .filter(|&compare| compare > time && compare != u64::MAX)
            .map(|compare| compare - time)
            .min()
    }

    /// To be called when a device has changed: those that want an interrupt
    /// tell the controller that they are connected to.
    pub(super) fn devices_changed(&mut self) {
        for index in 0..self.devices.len() {
            let Device::Plic(plic) = &self.devices[index].1 else {
                continue;
            };
            let asks = |addr: u64| {
                let mut devices = self.devices.iter();
                devices.any(|(range, device)| range.start == addr && device.interrupt())
            };
            let wires = plic.wires.iter().filter(|wire| asks(wire.1));
            let asking = wires.fold(0, |all, (source, _)| all | 1 << source);
            if let Device::Plic(plic) = &mut self.devices[index].1 {
                plic.look(asking);
            }
        }
        self.reconsider_interrupts();
    }

    /// To be called when anything that decides about interrupts has changed.
    pub(super) fn reconsider_interrupts(&mut self) {
        *self.quiet_until = 0;
    }

    /// Leaves the hart asleep until an interrupt that it listens to is pending.
    /// If a timer will bring one, the clock moves on to that moment at once.
    pub(super) fn sleep(&mut self) {
        self.asleep = self.pending() & self.csrs.mie == 0;
        if self.asleep
            && let Some(ticks) = self.alarm(self.csrs.mie)
        {
            self.clock = self.clock.wrapping_add(ticks);
            self.asleep = false;
        }
        self.reconsider_interrupts();
    }

    /// To be called when something may have made an interrupt pending or
    /// enabled one.
    pub(super) fn changed(&mut self) {
        if self.asleep {
            self.sleep();
        }
        self.reconsider_interrupts();
    }

    /// The interrupt to take now. Otherwise notes when to look again.
    pub(super) fn due_interrupt(&mut self) -> Option<u8> {
        let c = &self.csrs;
        let machine = self.privilege < MACHINE || c.mstatus & MIE != 0;
        let supervisor =
            self.privilege < SUPERVISOR || self.privilege == SUPERVISOR && c.mstatus & SIE != 0;
        let mut enabled = 0;
        if machine {
            enabled |= c.mie & !c.mideleg;
        }
        if supervisor {
            enabled |= c.mie & c.mideleg;
        }
        *self.quiet_until = u64::MAX;
        if enabled == 0 {
            return None;
        }
        let due = self.pending() & enabled;
        if due == 0 {
            if let Some(ticks) = self.alarm(enabled) {
                let tick = ticks.saturating_add(self.steps / STEPS_PER_TICK);
                *self.quiet_until = tick.saturating_mul(STEPS_PER_TICK);
            }
            return None;
        }
        // Those for machine mode come first.
        let machine = due & !self.csrs.mideleg;
        let due = if machine != 0 { machine } else { due };
        let first = [MEI, MSI, MTI, SEI, SSI, STI];
        let first = first.into_iter().find(|&bit| due & bit != 0)?;
        Some(first.trailing_zeros() as u8)
    }

    /// The level whose handler a trap from `level` goes to.
    fn handling_level(&self, trap: Trap, level: u8) -> u8 {
        let delegated = match trap.interrupt {
            true => self.csrs.mideleg,
            false => self.csrs.medeleg,
        };
        if level <= SUPERVISOR && delegated >> trap.cause & 1 == 1 {
            SUPERVISOR
        } else {
            MACHINE
        }
    }

    /// Whether anything happens if `level` handles an exception at `base`. If
    /// the first instruction cannot be fetched, and that exception goes to the
    /// same place, the hart would trap forever.
    fn can_handle(&self, level: u8, base: u64) -> bool {
        let mode = self.mode(level, false);
        let usage = Use::Fetch;
        let cause = match self.walk(base, usage, mode) {
            Err(cause) => cause,
            Ok(walk) => {
                let allowed = self.csrs.pmp.allows(walk.phys, 2, usage, level);
                if allowed && self.ram.offset(walk.phys, 2).is_some() {
                    return true;
                }
                usage.access_fault()
            }
        };
        let next = Trap {
            interrupt: false,
            cause,
            value: base,
        };
        self.handling_level(next, level) != level
    }

    /// Enters the handler for `trap`. False, without any change, if none could
    /// run.
    pub(super) fn enter_trap(&mut self, trap: Trap) -> bool {
        let level = self.handling_level(trap, self.privilege);
        let vector = match level {
            SUPERVISOR => self.csrs.stvec,
            _ => self.csrs.mtvec,
        };
        let base = vector & !3;
        if !trap.interrupt && !self.can_handle(level, base) {
            return false;
        }
        let flag = u64::from(trap.interrupt) << (self.bits() - 1);
        let cause = flag | trap.cause;
        let from = u64::from(self.privilege);
        let c = &mut self.csrs;
        if level == SUPERVISOR {
            (c.sepc, c.scause, c.stval) = (self.pc, cause, trap.value);
            let enabled = u64::from(c.mstatus & SIE != 0);
            c.mstatus &= !(SIE | SPIE | SPP);
            c.mstatus |= (enabled * SPIE) | (from * SPP);
        } else {
            (c.mepc, c.mcause, c.mtval) = (self.pc, cause, trap.value);
            let enabled = u64::from(c.mstatus & MIE != 0);
            c.mstatus &= !(MIE | MPIE | MPP);
            c.mstatus |= (enabled * MPIE) | (from << 11);
        }
        c.instret = c.instret.wrapping_sub(1);
        self.privilege = level;
        self.reservation = None;
        let vectored = trap.interrupt && vector & 1 == 1;
        self.pc = self.narrow(base.wrapping_add(if vectored { 4 * trap.cause } else { 0 }));
        self.caches.forget_mode();
        self.reconsider_interrupts();
        true
    }

    /// Bits of a register.
    pub fn bits(&self) -> u32 {
        match self.xlen {
            Xlen::Rv32 => 32,
            Xlen::Rv64 => 64,
        }
    }

    pub(super) fn narrow(&self, value: u64) -> u64 {
        value & u64::MAX >> (64 - self.bits())
    }
}

/// Short forms of what [`Computer`] has for each hart. They mean the hart that
/// makes the next step.
impl Machine {
    /// Address of the instruction that executes next.
    pub fn pc(&self) -> u64 {
        self.pc
    }

    /// Lets execution go on at `pc`, also after the program had ended.
    pub fn set_pc(&mut self, pc: u64) {
        self.pc = self.narrow(pc) & !1;
        self.halted = None;
        self.asleep = false;
    }

    /// The value of a register, zero-extended: `x0` to `x31`, and from 32 on the
    /// floating point registers. Panics if there is no such register.
    pub fn register(&self, index: u8) -> u64 {
        match index {
            0..32 => self.regs[usize::from(index)],
            _ => self.floats[usize::from(index - 32)],
        }
    }

    /// Changes a register. Bits it does not have are dropped, and writes to `x0`
    /// are ignored, as in the ISA.
    pub fn set_register(&mut self, index: u8, value: u64) {
        match index {
            0 => {}
            1..32 => self.regs[usize::from(index)] = self.narrow(value),
            _ => self.floats[usize::from(index - 32)] = value,
        }
    }

    /// A CSR. `None` if there is none with this number.
    pub fn control(&self, index: u16) -> Option<u64> {
        self.csr(index)
    }

    /// Changes a CSR, which may keep only some of the bits. False if there is
    /// none with this number.
    pub fn set_control(&mut self, index: u16, value: u64) -> bool {
        self.set_csr(index, value)
    }

    /// The address for [`read`](Computer::read) of what the program would load
    /// from `addr` now. `None` if it could not.
    pub fn translate(&self, addr: u64) -> Option<u64> {
        let addr = self.narrow(addr);
        let load = self.walk(addr, Use::Load, self.data_mode());
        // Code may be executable but not readable.
        let walk = load.or_else(|_| self.walk(addr, Use::Fetch, self.fetch_mode()));
        walk.ok().map(|walk| walk.phys)
    }

    /// What the present address space has at `addr`, whether or not the program
    /// may use it now.
    pub fn page(&self, addr: u64) -> Option<Page> {
        let addr = self.narrow(addr);
        let satp = self.fetch_mode().satp;
        // As a load that may also read code, by each level that a page can be
        // for.
        [USER, SUPERVISOR].into_iter().find_map(|level| {
            let mode = Mode {
                satp,
                level,
                sum: false,
                mxr: true,
                marks: false,
            };
            let walk = self.walk(addr, Use::Load, mode).ok()?;
            Some(Page {
                addr: walk.phys,
                user: satp != 0 && level == USER,
            })
        })
    }

    /// Tells the address spaces of processes apart. `None` without translation.
    pub fn address_space(&self) -> Option<u64> {
        // Also in machine mode, which does not use it.
        Some(self.mode(SUPERVISOR, false).satp).filter(|&satp| satp != 0)
    }

    /// The machine as a hart sees it. Panics if there is none with this number.
    fn on(&self, hart: u8) -> &Self {
        assert!(hart < self.harts(), "there is no hart {hart}");
        self
    }

    fn on_mut(&mut self, hart: u8) -> &mut Self {
        assert!(hart < self.harts(), "there is no hart {hart}");
        self
    }
}

impl Computer for Machine {
    type Input = Input;
    type Trap = Exception;

    fn isa(&self) -> &'static Isa {
        const fn isa(name: &'static str, word: u8, registers: &'static [&'static str]) -> Isa {
            Isa {
                name,
                word,
                registers,
                first_float: 32,
                stack_pointer: 2,
            }
        }
        static RV32: Isa = isa("RV32", 4, &REGISTERS);
        static RV64: Isa = isa("RV64", 8, &REGISTERS);
        static RV32_FLOAT: Isa = isa("RV32", 4, &ALL_REGISTERS);
        static RV64_FLOAT: Isa = isa("RV64", 8, &ALL_REGISTERS);
        match (self.xlen, self.float) {
            (Xlen::Rv32, false) => &RV32,
            (Xlen::Rv64, false) => &RV64,
            (Xlen::Rv32, true) => &RV32_FLOAT,
            (Xlen::Rv64, true) => &RV64_FLOAT,
        }
    }
    fn position(&self) -> u64 {
        self.steps
    }
    fn pc_of(&self, hart: u8) -> u64 {
        self.on(hart).pc()
    }
    fn set_pc_of(&mut self, hart: u8, pc: u64) {
        self.on_mut(hart).set_pc(pc);
    }
    fn register_of(&self, hart: u8, index: u8) -> u64 {
        self.on(hart).register(index)
    }
    fn set_register_of(&mut self, hart: u8, index: u8, value: u64) {
        self.on_mut(hart).set_register(index, value);
    }
    fn control_of(&self, hart: u8, index: u16) -> Option<u64> {
        self.on(hart).control(index)
    }
    fn set_control_of(&mut self, hart: u8, index: u16, value: u64) -> bool {
        self.on_mut(hart).set_control(index, value)
    }
    fn whole(&self, control: u16) -> u16 {
        match control {
            0x001 | 0x002 => 0x003,           // fflags and frm, fcsr
            0x100 => 0x300,                   // sstatus, mstatus
            0x104 => 0x304,                   // sie, mie
            0x144 => 0x344,                   // sip, mip
            0xc00 | 0xc02 => control - 0x100, // cycle and instret
            0xc80 | 0xc82 => control - 0x100, // their upper halves
            _ => control,
        }
    }
    fn controls(&self) -> Vec<(u16, String)> {
        // The read-only ones show other registers or never change, and these
        // are always zero.
        let entries = u16::from(self.csrs.pmp.count());
        let empty = |csr| match csr {
            0x3a0..=0x3af => (csr - 0x3a0) * 4 >= entries,
            0x3b0..=0x3ef => csr - 0x3b0 >= entries,
            _ => matches!(csr, 0x320..=0x33f | 0x7a0..=0x7af | 0xb03..=0xb1f | 0xb83..=0xb9f),
        };
        (0..0xc00)
            .filter(|&csr| self.csr(csr).is_some() && !empty(csr))
            .filter_map(|csr| Some((csr, csr_name(csr)?)))
            .collect()
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let place = self.ram.offset(addr, buf.len());
        place.map(|place| self.ram.read(place, buf)).is_some()
    }
    fn translate_of(&self, hart: u8, addr: u64) -> Option<u64> {
        self.on(hart).translate(addr)
    }
    fn page_of(&self, hart: u8, addr: u64) -> Option<Page> {
        self.on(hart).page(addr)
    }
    fn address_space_of(&self, hart: u8) -> Option<u64> {
        self.on(hart).address_space()
    }
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool {
        let Some(place) = self.ram.offset(addr, bytes.len()) else {
            return false;
        };
        if self.ram.write(place, bytes) {
            self.caches.tables = None;
            self.caches.forget_rights();
        }
        true
    }
    fn send(&mut self, input: Input) -> bool {
        let (harts, interrupts) = (self.harts(), self.interrupts());
        let mut devices = self.devices.iter_mut().map(|(_, device)| device);
        let taken = match input {
            Input::Answer(_) | Input::BusError => {
                let asks = devices.any(|d| matches!(d, Device::External | Device::Port));
                if asks {
                    self.answers.push_back(match input {
                        Input::Answer(value) => Some(value),
                        _ => None,
                    });
                }
                asks
            }
            Input::Serial(byte) => devices
                .find_map(|device| match device {
                    Device::Uart(uart) => Some(uart),
                    _ => None,
                })
                .map(|uart| uart.received.push_back(byte))
                .is_some(),
            Input::Key { code, down } => devices
                .find_map(|device| match device {
                    Device::Keyboard(events) => Some(events),
                    _ => None,
                })
                .map(|events| events.push_back(u16::from(code) | u16::from(down) << 15))
                .is_some(),
            Input::Interrupt { hart, .. } if hart >= harts => false,
            Input::Interrupt { cause, .. } => {
                let bit = 1u64.checked_shl(cause.into()).unwrap_or(0) & interrupts;
                self.injected |= bit;
                bit != 0
            }
        };
        self.devices_changed();
        self.changed();
        taken
    }
    fn is_answer(input: &Input) -> bool {
        matches!(input, Input::Answer(_) | Input::BusError)
    }
    fn flow(&self, raw: u32) -> Flow {
        super::explain::flow(raw, self.xlen)
    }
    fn explain(&self, step: &Step, maker: &dyn Fn(u8) -> Option<u32>) -> Explanation {
        super::explain::explain(step, self.xlen, maker)
    }
    fn run_with<O: Observer<Self>>(&mut self, limit: u64, observer: &mut O) -> Stop<Exception> {
        match self.xlen {
            Xlen::Rv32 => self.interpret::<O, false>(limit, observer),
            Xlen::Rv64 => self.interpret::<O, true>(limit, observer),
        }
    }
    fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }
    fn screen(&self) -> Option<Screen> {
        let display = self.devices.iter().find_map(|(_, device)| match device {
            Device::Display(display) => Some(display),
            _ => None,
        })?;
        let mut bytes = vec![0; display.bytes() as usize];
        self.read(display.pixels, &mut bytes).then(|| Screen {
            width: display.width.into(),
            height: display.height.into(),
            pixels: bytes
                .as_chunks()
                .0
                .iter()
                .map(|&[a, b, c, _]| u32::from_le_bytes([a, b, c, 0]))
                .collect(),
            frames: display.frames,
        })
    }
    fn freeze(&mut self) {
        self.ram.freeze();
        // Translations know where the machine's own pages were.
        self.caches.forget_rights();
        for (_, device) in &mut self.devices {
            if let Device::Disk(disk) = device {
                disk.freeze();
            }
        }
    }
    fn differing(&self, other: &Self) -> Vec<Range<u64>> {
        let mut found: Vec<Range<u64>> = if self.memory().eq(other.memory()) {
            self.ram.differing(&other.ram).collect()
        } else {
            self.memory().chain(other.memory()).collect()
        };
        found.sort_by_key(|r| r.start);
        found.dedup_by(|next, last| {
            let joined = next.start <= last.end;
            if joined {
                last.end = last.end.max(next.end);
            }
            joined
        });
        found
    }
    fn unwritten_since(&self, earlier: &Self, addr: u64, len: u64) -> bool {
        let place = self.ram.offset(addr, len as usize);
        place.is_some_and(|place| self.ram.unwritten_since(&earlier.ram, place, len as usize))
    }
    fn disk_unwritten_since(&self, earlier: &Self, offset: u64, len: u64) -> bool {
        self.devices.iter().zip(&earlier.devices).all(|devices| {
            match (&devices.0.1, &devices.1.1) {
                (Device::Disk(now), Device::Disk(then)) => now.unwritten_since(then, offset, len),
                _ => true,
            }
        })
    }
    fn unshared(&self, other: &Self) -> u64 {
        let devices = self.devices.iter().zip(&other.devices);
        let disks = devices.map(|devices| match (&devices.0.1, &devices.1.1) {
            (Device::Disk(a), Device::Disk(b)) => a.unshared(b),
            _ => 0,
        });
        size_of::<Self>() as u64 + self.ram.unshared(&other.ram) + disks.sum::<u64>()
    }
}
