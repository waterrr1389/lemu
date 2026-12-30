//! One RISC-V computer.

use super::{
    assembly::{ALL_REGISTERS, REGISTERS, disassemble},
    cache::Caches,
    csr::{
        Csrs, MACHINE, MEI, MIE, MPIE, MPP, MSI, MTI, SEI, SIE, SPIE, SPP, SSI, STI, SUPERVISOR,
        USER, csr_name,
    },
    device::{Clint, Device},
    device_tree::device_tree,
    float,
    hart::{HARTS, HartState, Turns},
    inst::{Xlen, instruction_len},
    paging::Mode,
    plic::SOURCES,
    pmp::Use,
};
use crate::{
    Boot, Computer, Explanation, Flow, Inspect, Isa, Observer, OnHart, Page, Program,
    STEPS_PER_TICK, SavedInput, Screen, Snapshot, Source, Step, Stop, Trap, aside::Aside,
    memory::Ram,
};
use std::{collections::VecDeque, fmt, ops::Range};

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

/// What a program needs from the hart, as its file tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltFor {
    /// Width of its registers.
    pub xlen: Xlen,
    /// Whether it has compressed instructions.
    pub compressed: bool,
    /// Whether it passes floating point numbers in registers for them.
    pub float: bool,
}

/// What a machine is made of.
#[derive(Clone, Debug)]
pub struct Config {
    /// How many harts share the memory and the devices, from 1 to 8. All of them
    /// begin at the same address, with their number in `a0` and `mhartid`.
    pub harts: u8,
    /// How they take turns.
    pub turns: Turns,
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
            harts: 1,
            turns: Turns::default(),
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
    /// Gives the turn to a hart. After it, the turns go on with the hart that
    /// comes next. For one that sleeps this has no effect. A machine with one
    /// hart does not take it, nor the following one.
    Turn {
        /// Which hart.
        hart: u8,
        /// How many steps it makes, unless it sleeps or finds a lock taken before,
        /// as [`Turns`] tells. With `u64::MAX` it has the turn until it sleeps.
        steps: u64,
    },
    /// Lets the harts take turns in another way from now on, beginning with a
    /// new turn of the present one.
    Turns(Turns),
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

/// One computer: its harts, memory, devices, and its position in time.
/// Any number of them can exist, and copies share nothing observable.
#[derive(Clone, PartialEq)]
pub struct Machine {
    pub(super) xlen: Xlen,
    pub(super) compressed: bool,
    pub(super) float: bool,
    pub(super) supervisor: bool,
    pub(super) ebreak: Ebreak,
    pub(super) misaligned: Misaligned,
    /// The hart that makes the next step.
    pub(super) hart: HartState,
    /// The others by number, with nothing in the place of that one. Empty if
    /// there is only one hart.
    pub(super) parked: Vec<Option<Box<HartState>>>,
    pub(super) turns: Turns,
    /// Decides about the lengths of the turns to come.
    pub(super) random: u64,
    /// The position before which the present turn does not end by itself.
    pub(super) turn_end: u64,
    pub(super) ram: Ram,
    pub(super) devices: Vec<(Range<u64>, Device)>,
    /// Values for loads from outside that have not happened yet, `None` for a
    /// bus error.
    pub(super) answers: VecDeque<Option<u64>>,
    pub(super) steps: u64,
    /// The clock less what follows from the step count: sleeping moves it on.
    pub(super) clock: u64,
    pub(super) halted: Option<u64>,
    pub(super) output: Aside<Vec<u8>>,
    /// Step before which no interrupt can be taken unless something changes.
    pub(super) quiet_until: Aside<u64>,
    pub(super) caches: Aside<Caches>,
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
        if !(1..=HARTS).contains(&config.harts) {
            return Err(format!("a machine has 1 to {HARTS} harts"));
        }
        if config.turns.mean == 0 {
            return Err("a turn has at least one step".into());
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
        let csrs = Csrs::new(config.pmp, config.supervisor);
        let hart = |id| HartState::new(id, first.0, csrs.clone());
        let others = if config.harts > 1 { config.harts } else { 0 };
        let mut machine = Self {
            xlen: config.xlen,
            compressed: config.compressed,
            float: config.float,
            supervisor: config.supervisor,
            ebreak: config.ebreak,
            misaligned: config.misaligned,
            hart: hart(0),
            parked: (0..others)
                .map(|id| (id > 0).then(|| Box::new(hart(id))))
                .collect(),
            turns: config.turns,
            random: 0,
            turn_end: u64::MAX,
            ram: Ram::new(ram),
            devices: config
                .devices
                .into_iter()
                .map(|(base, size, mut device)| {
                    device.connect(config.harts);
                    (base..base + size, device)
                })
                .collect(),
            answers: VecDeque::new(),
            steps: 0,
            clock: 0,
            halted: None,
            output: Aside::default(),
            quiet_until: Aside::default(),
            caches: Aside::default(),
        };
        if let Some((addr, tree)) = tree {
            machine.write(addr, &tree);
            for hart in 0..config.harts {
                machine.set_register_of(hart, 11, addr);
            }
        }
        machine.set_turns(config.turns);
        Ok(machine)
    }

    /// Width of its registers and addresses.
    pub fn xlen(&self) -> Xlen {
        self.xlen
    }

    /// The integer registers, `x0` first. In a 32-bit machine they are
    /// sign-extended.
    pub fn registers(&self) -> &[u64; 32] {
        &self.hart.regs
    }

    /// The mode of the hart that makes the next step: 0 for user mode, 1 for
    /// supervisor mode, 3 for machine mode.
    pub fn privilege(&self) -> u8 {
        self.hart.privilege
    }

    /// The same for any hart. Panics if there is none with this number.
    pub fn privilege_of(&self, hart: u8) -> u8 {
        self.state(hart).privilege
    }

    /// Lets the next store-conditional of the hart that makes the next step fail,
    /// which a hart may do at any time.
    pub fn cancel_reservation(&mut self) {
        self.hart.reservation = None;
    }

    /// Changes the mode of the hart that makes the next step. False if it does
    /// not have this one.
    pub fn set_privilege(&mut self, level: u8) -> bool {
        self.set_privilege_of(self.hart(), level)
    }

    /// The same for any hart. Panics if there is none with this number.
    pub fn set_privilege_of(&mut self, hart: u8, level: u8) -> bool {
        let exists = match level {
            SUPERVISOR => self.supervisor,
            level => level == USER || level == MACHINE,
        };
        if !exists {
            return false;
        }
        self.change(hart, |machine| {
            machine.hart.privilege = level;
            machine.caches.forget_mode();
            machine.reconsider_interrupts();
        });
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

    /// Interrupts that are pending for a hart, as bits of `mip`.
    #[inline(always)]
    pub(super) fn pending(&self, hart: &HartState) -> u64 {
        let time = self.time();
        let software = match hart.csrs.supervisor_timer() {
            Some(compare) if time >= compare => hart.csrs.mip | STI,
            Some(_) => hart.csrs.mip & !STI,
            None => hart.csrs.mip,
        };
        let mut pending = hart.injected | software;
        for (_, device) in &self.devices {
            match device {
                Device::Clint(clint) => {
                    let lines = &clint.harts[usize::from(hart.id)];
                    pending |= if time >= lines.compare { MTI } else { 0 };
                    pending |= if lines.software { MSI } else { 0 };
                }
                Device::Plic(plic) => pending |= plic.interrupts(hart.id),
                _ => {}
            }
        }
        pending
    }

    /// Ticks until a timer of a hart goes off that has not yet and that raises
    /// one of these `interrupts`. The largest number means that a timer is not set.
    pub(super) fn alarm(&self, hart: &HartState, interrupts: u64) -> Option<u64> {
        let time = self.time();
        let mut first = u64::MAX;
        let mut set = |compare: u64| {
            if compare > time {
                first = first.min(compare);
            }
        };
        for (_, device) in &self.devices {
            if let Device::Clint(clint) = device
                && interrupts & MTI != 0
            {
                set(clint.harts[usize::from(hart.id)].compare);
            }
        }
        if let Some(compare) = hart.csrs.supervisor_timer()
            && interrupts & STI != 0
        {
            set(compare);
        }
        (first != u64::MAX).then(|| first - time)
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

    /// The interrupt to take now. Otherwise notes when to look again.
    pub(super) fn due_interrupt(&mut self) -> Option<u8> {
        let c = &self.hart.csrs;
        let machine = self.hart.privilege < MACHINE || c.mstatus & MIE != 0;
        let supervisor = self.hart.privilege < SUPERVISOR
            || self.hart.privilege == SUPERVISOR && c.mstatus & SIE != 0;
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
        let due = self.pending(&self.hart) & enabled;
        if due == 0 {
            if let Some(ticks) = self.alarm(&self.hart, enabled) {
                let tick = ticks.saturating_add(self.steps / STEPS_PER_TICK);
                *self.quiet_until = tick.saturating_mul(STEPS_PER_TICK);
            }
            return None;
        }
        // Those for machine mode come first.
        let machine = due & !self.hart.csrs.mideleg;
        let due = if machine != 0 { machine } else { due };
        let first = [MEI, MSI, MTI, SEI, SSI, STI];
        let first = first.into_iter().find(|&bit| due & bit != 0)?;
        Some(first.trailing_zeros() as u8)
    }

    /// The level whose handler a trap from `level` goes to.
    fn handling_level(&self, trap: Trap, level: u8) -> u8 {
        let delegated = match trap.interrupt {
            true => self.hart.csrs.mideleg,
            false => self.hart.csrs.medeleg,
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
        let mode = self.mode(&self.hart, level, false);
        let usage = Use::Fetch;
        let cause = match self.walk(&self.hart, base, usage, mode) {
            Err(cause) => cause,
            Ok(walk) => {
                let allowed = self.hart.csrs.pmp.allows(walk.phys, 2, usage, level);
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
        let level = self.handling_level(trap, self.hart.privilege);
        let vector = match level {
            SUPERVISOR => self.hart.csrs.stvec,
            _ => self.hart.csrs.mtvec,
        };
        let base = vector & !3;
        if !trap.interrupt && !self.can_handle(level, base) {
            return false;
        }
        let flag = u64::from(trap.interrupt) << (self.bits() - 1);
        let cause = flag | trap.cause;
        let from = u64::from(self.hart.privilege);
        let c = &mut self.hart.csrs;
        if level == SUPERVISOR {
            (c.sepc, c.scause, c.stval) = (self.hart.pc, cause, trap.value);
            let enabled = u64::from(c.mstatus & SIE != 0);
            c.mstatus &= !(SIE | SPIE | SPP);
            c.mstatus |= (enabled * SPIE) | (from * SPP);
        } else {
            (c.mepc, c.mcause, c.mtval) = (self.hart.pc, cause, trap.value);
            let enabled = u64::from(c.mstatus & MIE != 0);
            c.mstatus &= !(MIE | MPIE | MPP);
            c.mstatus |= (enabled * MPIE) | (from << 11);
        }
        c.instret = c.instret.wrapping_sub(1);
        self.hart.privilege = level;
        self.hart.reservation = None;
        let vectored = trap.interrupt && vector & 1 == 1;
        self.hart.pc = self.narrow(base.wrapping_add(if vectored { 4 * trap.cause } else { 0 }));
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

impl<'a> OnHart<'a, Machine> {
    /// The integer registers, as [`Machine::registers`] has them for the hart that
    /// makes the next step.
    pub fn registers(&self) -> &'a [u64; 32] {
        &self.computer().state(self.hart()).regs
    }

    /// See [`Machine::privilege_of`].
    pub fn privilege(&self) -> u8 {
        self.computer().privilege_of(self.hart())
    }
}

// `OnHart` dereferences to the machine. So whatever answers here for the hart in place
// needs a method of the same name there, or it would answer there for the wrong one.
/// Short forms of what [`Computer`] has for each hart. They mean the hart that
/// makes the next step; [`OnHart`] has them for any.
impl Machine {
    /// Address of the instruction that executes next.
    pub fn pc(&self) -> u64 {
        self.hart.pc
    }

    /// Lets execution go on at `pc`, also after the program had ended.
    pub fn set_pc(&mut self, pc: u64) {
        self.set_pc_of(self.hart(), pc);
    }

    /// The value of a register, zero-extended: `x0` to `x31`, and from 32 on the
    /// floating point registers. Panics if there is no such register.
    pub fn register(&self, index: u8) -> u64 {
        self.hart.register(index)
    }

    /// Changes a register. Bits it does not have are dropped, and writes to `x0`
    /// are ignored, as in the ISA.
    pub fn set_register(&mut self, index: u8, value: u64) {
        self.set_register_of(self.hart(), index, value);
    }

    /// A CSR. `None` if there is none with this number.
    pub fn control(&self, index: u16) -> Option<u64> {
        self.control_of(self.hart(), index)
    }

    /// Changes a CSR, which may keep only some of the bits. False if there is
    /// none with this number.
    pub fn set_control(&mut self, index: u16, value: u64) -> bool {
        self.set_control_of(self.hart(), index, value)
    }

    /// The address for [`read`](Computer::read) of what the program would load
    /// from `addr` now. `None` if it could not.
    pub fn translate(&self, addr: u64) -> Option<u64> {
        self.translate_of(self.hart(), addr)
    }

    /// What the present address space has at `addr`, whether or not the program
    /// may use it now.
    pub fn page(&self, addr: u64) -> Option<Page> {
        self.page_of(self.hart(), addr)
    }

    /// Tells the address spaces of processes apart. `None` without translation.
    pub fn address_space(&self) -> Option<u64> {
        self.address_space_of(self.hart())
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
    fn harts(&self) -> u8 {
        self.parked.len().max(1) as u8
    }
    fn hart(&self) -> u8 {
        self.hart.id
    }
    // Whoever stops at places asks this before every step.
    #[inline]
    fn pc_of(&self, hart: u8) -> u64 {
        self.state(hart).pc
    }
    fn set_pc_of(&mut self, hart: u8, pc: u64) {
        let pc = self.narrow(pc) & !1;
        self.change(hart, |machine| {
            machine.hart.pc = pc;
            machine.hart.asleep = false;
            machine.halted = None;
        });
    }
    fn register_of(&self, hart: u8, index: u8) -> u64 {
        self.state(hart).register(index)
    }
    fn set_register_of(&mut self, hart: u8, index: u8, value: u64) {
        let narrow = self.narrow(value);
        self.change(hart, |machine| match index {
            0 => {}
            1..32 => machine.hart.regs[usize::from(index)] = narrow,
            _ => machine.hart.floats[usize::from(index - 32)] = value,
        });
    }
    fn control_of(&self, hart: u8, index: u16) -> Option<u64> {
        self.csr(self.state(hart), index)
    }
    fn set_control_of(&mut self, hart: u8, index: u16, value: u64) -> bool {
        self.change(hart, |machine| machine.set_csr(index, value))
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
        let entries = u16::from(self.hart.csrs.pmp.count());
        let empty = |csr| match csr {
            0x3a0..=0x3af => (csr - 0x3a0) * 4 >= entries,
            0x3b0..=0x3ef => csr - 0x3b0 >= entries,
            _ => matches!(csr, 0x320..=0x33f | 0x7a0..=0x7af | 0xb03..=0xb1f | 0xb83..=0xb9f),
        };
        (0..0xc00)
            .filter(|&csr| self.csr(&self.hart, csr).is_some() && !empty(csr))
            .filter_map(|csr| Some((csr, csr_name(csr)?)))
            .collect()
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let place = self.ram.offset(addr, buf.len());
        place.map(|place| self.ram.read(place, buf)).is_some()
    }
    fn translate_of(&self, hart: u8, addr: u64) -> Option<u64> {
        let (hart, addr) = (self.state(hart), self.narrow(addr));
        let load = self.walk(hart, addr, Use::Load, self.data_mode(hart));
        // Code may be executable but not readable.
        let walk = load.or_else(|_| self.walk(hart, addr, Use::Fetch, self.fetch_mode(hart)));
        walk.ok().map(|walk| walk.phys)
    }
    fn page_of(&self, hart: u8, addr: u64) -> Option<Page> {
        let (hart, addr) = (self.state(hart), self.narrow(addr));
        let satp = self.fetch_mode(hart).satp;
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
            let walk = self.walk(hart, addr, Use::Load, mode).ok()?;
            Some(Page {
                addr: walk.phys,
                user: satp != 0 && level == USER,
            })
        })
    }
    fn address_space_of(&self, hart: u8) -> Option<u64> {
        // Also in machine mode, which does not use it.
        let mode = self.mode(self.state(hart), SUPERVISOR, false);
        Some(mode.satp).filter(|&satp| satp != 0)
    }
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool {
        let Some(place) = self.ram.offset(addr, bytes.len()) else {
            return false;
        };
        // Whoever writes this is not one of the harts.
        self.end_parked_reservations(place, bytes.len());
        let reservation = &mut self.hart.reservation;
        reservation.take_if(|r| r.overlaps(place, bytes.len()));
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
            Input::Interrupt { hart, cause } => {
                let bit = 1u64.checked_shl(cause.into()).unwrap_or(0) & interrupts;
                self.change(hart, |machine| machine.hart.injected |= bit);
                bit != 0
            }
            Input::Turn { hart, steps } => self.turn_to(hart, steps),
            Input::Turns(turns) => {
                let possible = harts > 1 && turns.mean > 0;
                if possible {
                    self.set_turns(turns);
                }
                possible
            }
        };
        self.devices_changed();
        self.settle();
        taken
    }
    fn is_answer(input: &Input) -> bool {
        matches!(input, Input::Answer(_) | Input::BusError)
    }
    fn wakes(input: &Input) -> bool {
        !matches!(input, Input::Turn { .. } | Input::Turns(_))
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
        let harts = self.parked.iter().flatten().count() * size_of::<HartState>();
        (size_of::<Self>() + harts) as u64 + self.ram.unshared(&other.ram) + disks.sum::<u64>()
    }
}

impl From<Input> for SavedInput {
    fn from(input: Input) -> Self {
        match input {
            Input::Answer(value) => Self::Answer(value),
            Input::BusError => Self::BusError,
            Input::Serial(byte) => Self::Serial(byte),
            Input::Key { code, down } => Self::Key { code, down },
            Input::Interrupt { hart, cause } => Self::Interrupt {
                hart,
                number: cause,
            },
            Input::Turn { hart, steps } => Self::Turn { hart, steps },
            Input::Turns(turns) => Self::Turns(turns),
        }
    }
}

impl From<SavedInput> for Input {
    fn from(saved: SavedInput) -> Self {
        match saved {
            SavedInput::Answer(value) => Self::Answer(value),
            SavedInput::BusError => Self::BusError,
            SavedInput::Serial(byte) => Self::Serial(byte),
            SavedInput::Key { code, down } => Self::Key { code, down },
            SavedInput::Interrupt { hart, number } => Self::Interrupt {
                hart,
                cause: number,
            },
            SavedInput::Turn { hart, steps } => Self::Turn { hart, steps },
            SavedInput::Turns(turns) => Self::Turns(turns),
        }
    }
}

impl Boot for Machine {
    const INSTRUCTION_SET: &str = "riscv";

    fn boot(program: &Program, source: &Source) -> Result<Self, String> {
        program.machine_with(source.config_for(program)?)
    }
}

impl Inspect for Machine {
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

    fn instruction_len(&self, first: u16) -> u8 {
        instruction_len(first)
    }

    fn disassemble(&self, raw: u32, pc: u64, name: impl FnOnce(u64) -> Option<String>) -> String {
        disassemble(raw, pc, self.xlen, name).to_string()
    }

    fn level_of(&self, hart: u8) -> u8 {
        self.privilege_of(hart)
    }

    fn is_asleep(&self, hart: u8) -> bool {
        Self::is_asleep(self, hart)
    }

    fn float_text(bits: u64) -> String {
        float::text(bits)
    }

    fn fault(trap: Trap) -> Exception {
        Exception(trap)
    }

    // Asked at every step of a run that follows the real clock.
    #[inline]
    fn time(&self) -> u64 {
        Self::time(self)
    }

    fn has_serial(&self) -> bool {
        let mut devices = self.devices();
        devices.any(|(_, device)| matches!(device, Device::Uart(_)))
    }

    fn has_disk(&self) -> bool {
        let mut devices = self.devices();
        devices.any(|(_, device)| matches!(device, Device::Disk(disk) if disk.size().is_some()))
    }

    fn answer(value: u64) -> Input {
        Input::Answer(value)
    }

    fn serial(byte: u8) -> Input {
        Input::Serial(byte)
    }

    fn key(code: u8, down: bool) -> Input {
        Input::Key { code, down }
    }

    fn interrupt(hart: u8, number: u8) -> Input {
        Input::Interrupt {
            hart,
            cause: number,
        }
    }

    fn turn(hart: u8, steps: u64) -> Input {
        Input::Turn { hart, steps }
    }

    fn sets_turns(input: &Input) -> bool {
        matches!(input, Input::Turn { .. } | Input::Turns(_))
    }

    fn refusal(&self, input: &Input) -> String {
        let harts = self.harts();
        match input {
            Input::Answer(_) | Input::BusError => "nothing in this machine asks for numbers".into(),
            Input::Serial(_) => "this machine has no serial line".into(),
            Input::Key { .. } => "this machine has no keyboard".into(),
            Input::Interrupt { hart, .. } if *hart >= harts => format!("there is no hart {hart}"),
            Input::Interrupt { cause, .. } => {
                format!("interrupt {cause} does not exist; there are 3, 7 and 11")
            }
            Input::Turn { .. } | Input::Turns(_) if harts == 1 => {
                "this machine has only one hart".into()
            }
            Input::Turn { hart, .. } => format!("there is no hart {hart}"),
            Input::Turns(_) => "a turn has at least one step".into(),
        }
    }
}
