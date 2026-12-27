//! One RISC-V computer.

use super::{
    assembly::REGISTERS,
    csr::{Csrs, INTERRUPTS, MACHINE, MEI, MIE, MPIE, MPP, MSI, MTI, USER, csr_name},
    device::{Clint, Device, STEPS_PER_TICK},
    inst::{Inst, Xlen},
};
use crate::{
    Computer, Explanation, Flow, Isa, Observer, Screen, Snapshot, Step, Stop, Trap,
    memory::{PAGE, Ram},
};
use std::{
    collections::VecDeque,
    fmt,
    ops::{Deref, DerefMut, Range},
};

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
    pub xlen: Xlen,
    /// Whether the hart has compressed instructions. Without them, a jump to
    /// an address that is not a multiple of four is an exception.
    pub compressed: bool,
    pub ebreak: Ebreak,
    pub misaligned: Misaligned,
    /// Address and size of each RAM. The program goes to the first one.
    pub ram: Vec<(u64, u64)>,
    /// Address and size of each device.
    pub devices: Vec<(u64, u64, Device)>,
}

impl Default for Config {
    /// 128 MiB of RAM, a port for numbers and characters, and a timer.
    fn default() -> Self {
        Self {
            xlen: Xlen::Rv32,
            compressed: true,
            ebreak: Ebreak::Trap,
            misaligned: Misaligned::Complete,
            ram: vec![(RAM_BASE, 128 << 20)],
            devices: vec![
                (0x0200_0000, 0x1_0000, Device::Clint(Clint::default())),
                (0x1000_0000, 8, Device::Port),
            ],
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
    Key { code: u8, down: bool },
    /// Makes an interrupt pending until the hart takes it. The number is its
    /// cause: 3, 7 or 11 for the software, timer or external interrupt of
    /// machine mode.
    Interrupt(u8),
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
            4 => write!(f, "misaligned atomic load from {value:#010x}"),
            5 => write!(f, "load from {value:#010x}, where nothing can be read"),
            6 => write!(f, "misaligned atomic access to {value:#010x}"),
            7 => write!(f, "store to {value:#010x}, where nothing can be written"),
            8..=11 => write!(f, "environment call without a handler"),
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
    pub(super) ebreak: Ebreak,
    pub(super) misaligned: Misaligned,
    pub(super) pc: u64,
    /// On RV32 the upper halves are zero.
    pub(super) regs: [u64; 32],
    pub(super) privilege: u8,
    pub(super) csrs: Csrs,
    /// Address and size reserved by the last load-reserved. A trap ends it, so
    /// that no other context can use it by accident.
    pub(super) reservation: Option<(u64, u8)>,
    pub(super) ram: Vec<Ram>,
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
    /// Decoded instructions by a hash of their encoding.
    pub(super) decoded: Aside<Vec<(u64, Inst)>>,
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
        Ok(Self {
            xlen: config.xlen,
            compressed: config.compressed,
            ebreak: config.ebreak,
            misaligned: config.misaligned,
            pc: first.0,
            regs: [0; 32],
            privilege: MACHINE,
            csrs: Csrs::default(),
            reservation: None,
            ram: ram
                .into_iter()
                .map(|(base, size)| Ram::new(base, size))
                .collect(),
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
            decoded: Aside::default(),
        })
    }

    pub fn xlen(&self) -> Xlen {
        self.xlen
    }

    pub fn registers(&self) -> &[u64; 32] {
        &self.regs
    }

    /// 0 for user mode, 3 for machine mode.
    pub fn privilege(&self) -> u8 {
        self.privilege
    }

    /// Lets the next store-conditional fail, which a hart may do at any time.
    pub fn cancel_reservation(&mut self) {
        self.reservation = None;
    }

    /// False if the hart does not have this level.
    pub fn set_privilege(&mut self, level: u8) -> bool {
        if ![USER, MACHINE].contains(&level) {
            return false;
        }
        self.privilege = level;
        self.changed();
        true
    }

    /// Exit code, once the program has ended.
    pub fn halted(&self) -> Option<u64> {
        self.halted
    }

    /// Addresses of each RAM.
    pub fn memory(&self) -> impl Iterator<Item = Range<u64>> {
        self.ram.iter().map(Ram::range)
    }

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
            _ => 0,
        });
        devices.fold(self.injected, |all, bits| all | bits)
    }

    /// Ticks until the first timer goes off that has not yet. The largest
    /// number means that a timer is not set.
    pub(super) fn alarm(&self) -> Option<u64> {
        let time = self.time();
        let clints = self.devices.iter().filter_map(|(_, device)| match device {
            Device::Clint(clint) if clint.compare != u64::MAX => clint.compare.checked_sub(time),
            _ => None,
        });
        clints.filter(|&ticks| ticks > 0).min()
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
            && self.csrs.mie & MTI != 0
            && let Some(ticks) = self.alarm()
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
        let enabled = self.privilege < MACHINE || self.csrs.mstatus & MIE != 0;
        if !enabled || self.csrs.mie == 0 {
            *self.quiet_until = u64::MAX;
            return None;
        }
        let due = self.pending() & self.csrs.mie;
        let first = [MEI, MSI, MTI].into_iter().find(|&bit| due & bit != 0);
        if first.is_none() {
            *self.quiet_until = self
                .alarm()
                .and_then(|ticks| ticks.checked_add(self.steps / STEPS_PER_TICK))
                .and_then(|tick| tick.checked_mul(STEPS_PER_TICK))
                .unwrap_or(u64::MAX);
        }
        first.map(|bit| bit.trailing_zeros() as u8)
    }

    /// Enters the handler for `trap`. False, without any change, if none could
    /// run: the architecture would then trap on the handler's first fetch,
    /// forever.
    pub(super) fn enter_trap(&mut self, trap: Trap) -> bool {
        let base = self.csrs.mtvec & !3;
        if !trap.interrupt && self.fetch(base).is_none() {
            return false;
        }
        let vectored = trap.interrupt && self.csrs.mtvec & 1 == 1;
        let flag = u64::from(trap.interrupt) << (self.bits() - 1);
        let c = &mut self.csrs;
        c.mepc = self.pc;
        c.mcause = flag | trap.cause;
        c.mtval = trap.value;
        let enabled = c.mstatus & MIE != 0;
        c.mstatus &= !(MIE | MPIE | MPP);
        c.mstatus |= (u64::from(enabled) * MPIE) | (u64::from(self.privilege) << 11);
        c.instret = c.instret.wrapping_sub(1);
        self.privilege = MACHINE;
        self.reservation = None;
        self.pc = self.narrow(base.wrapping_add(if vectored { 4 * trap.cause } else { 0 }));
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

impl Computer for Machine {
    type Input = Input;
    type Trap = Exception;

    fn isa(&self) -> &'static Isa {
        const fn isa(name: &'static str, word: u8) -> Isa {
            Isa {
                name,
                word,
                registers: &REGISTERS,
                stack_pointer: 2,
            }
        }
        static RV32: Isa = isa("RV32", 4);
        static RV64: Isa = isa("RV64", 8);
        match self.xlen {
            Xlen::Rv32 => &RV32,
            Xlen::Rv64 => &RV64,
        }
    }
    fn position(&self) -> u64 {
        self.steps
    }
    fn pc(&self) -> u64 {
        self.pc
    }
    /// Execution continues at `pc`, also after the program had ended.
    fn set_pc(&mut self, pc: u64) {
        self.pc = self.narrow(pc) & !1;
        self.halted = None;
        self.asleep = false;
    }
    fn register(&self, index: u8) -> u64 {
        self.regs[usize::from(index)]
    }
    /// Writes to `x0` are ignored, as in the ISA.
    fn set_register(&mut self, index: u8, value: u64) {
        if index != 0 {
            self.regs[usize::from(index)] = self.narrow(value);
        }
    }
    fn control(&self, index: u16) -> Option<u64> {
        self.csr(index)
    }
    fn set_control(&mut self, index: u16, value: u64) -> bool {
        self.set_csr(index, value)
    }
    fn controls(&self) -> Vec<(u16, String)> {
        // The read-only ones show other registers or never change, and event
        // counters count nothing.
        let events = |csr| matches!(csr, 0x323..=0x33f | 0xb03..=0xb1f | 0xb83..=0xb9f);
        (0..0xc00)
            .filter(|&csr| self.csr(csr).is_some() && !events(csr))
            .filter_map(|csr| Some((csr, csr_name(csr)?)))
            .collect()
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let found = self
            .ram
            .iter()
            .find_map(|ram| Some((ram, ram.offset(addr, buf.len())?)));
        found.map(|(ram, offset)| ram.read(offset, buf)).is_some()
    }
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool {
        let mut ram = self.ram.iter_mut();
        let found = ram.find_map(|ram| {
            let offset = ram.offset(addr, bytes.len())?;
            Some((ram, offset))
        });
        found
            .map(|(ram, offset)| ram.write(offset, bytes))
            .is_some()
    }
    fn send(&mut self, input: Input) -> bool {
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
            Input::Interrupt(cause) => {
                let bit = 1u64.checked_shl(cause.into()).unwrap_or(0) & INTERRUPTS;
                self.injected |= bit;
                bit != 0
            }
        };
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
                .chunks_exact(4)
                .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0]))
                .collect(),
            frames: display.frames,
        })
    }
    fn freeze(&mut self) {
        self.ram.iter_mut().for_each(Ram::freeze);
    }
    fn differing(&self, other: &Self) -> Vec<Range<u64>> {
        let mut found: Vec<Range<u64>> = if self.memory().eq(other.memory()) {
            let ram = self.ram.iter().zip(&other.ram);
            ram.flat_map(|(a, b)| {
                let end = a.range().end;
                let pages = a.differing(b);
                pages.map(move |page| page..end.min(page + PAGE as u64))
            })
            .collect()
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
    fn unshared(&self, other: &Self) -> u64 {
        let ram = self.ram.iter().zip(&other.ram);
        size_of::<Self>() as u64 + ram.map(|(a, b)| a.unshared(b)).sum::<u64>()
    }
}
