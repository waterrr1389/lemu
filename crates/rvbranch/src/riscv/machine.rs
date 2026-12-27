//! One RISC-V computer.

use super::{
    csr::{Csrs, MACHINE, MEI, MIE, MPIE, MPP, MSI, MTI},
    device::{Clint, Device, STEPS_PER_TICK},
    inst::{Inst, Xlen},
};
use crate::{Computer, Observer, Screen, Snapshot, Stop, Trap, memory::Ram};
use std::{
    collections::VecDeque,
    fmt,
    ops::{Deref, DerefMut, Range},
};

pub const RAM_BASE: u64 = 0x8000_0000;

/// What EBREAK does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ebreak {
    /// Ends the run with the exit code in `a0`, as programs for AM and many
    /// other bare-metal environments expect.
    Halt,
    /// Raises a breakpoint exception, as the ISA says.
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
            ebreak: Ebreak::Halt,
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
    /// A character for the serial line.
    Serial(u8),
    /// A key was pressed or released. The code is AM's, see
    /// [`KEYS`](super::nemu::KEYS).
    Key { code: u8, down: bool },
    /// Makes an interrupt pending until the hart takes it. The number is its
    /// cause, such as 7 for the machine timer.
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
    pub(super) pc: u64,
    /// On RV32 the upper halves are zero.
    pub(super) regs: [u64; 32],
    pub(super) privilege: u8,
    pub(super) csrs: Csrs,
    /// Address reserved by the last load-reserved.
    pub(super) reservation: Option<u64>,
    pub(super) ram: Vec<Ram>,
    pub(super) devices: Vec<(Range<u64>, Device)>,
    /// Values for loads from outside that have not happened yet.
    pub(super) answers: VecDeque<u64>,
    /// Interrupts sent from outside and not taken yet, as bits of `mip`.
    pub(super) injected: u64,
    pub(super) steps: u64,
    /// The clock less what follows from the step count: sleeping moves it on.
    pub(super) clock: u64,
    pub(super) halted: Option<u64>,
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
        let ram: Vec<_> = config
            .ram
            .iter()
            .map(|&(base, size)| Ram::new(base, size))
            .collect();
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
        Ok(Self {
            xlen: config.xlen,
            compressed: config.compressed,
            ebreak: config.ebreak,
            pc: first.0,
            regs: [0; 32],
            privilege: MACHINE,
            csrs: Csrs::default(),
            reservation: None,
            ram,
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

    /// The step at which the timer goes off, if it is set.
    pub(super) fn alarm(&self) -> Option<u64> {
        let compare = self.devices.iter().find_map(|(_, device)| match device {
            Device::Clint(clint) => Some(clint.compare),
            _ => None,
        })?;
        compare.checked_sub(self.clock)?.checked_mul(STEPS_PER_TICK)
    }

    /// To be called when anything that decides about interrupts has changed.
    pub(super) fn reconsider_interrupts(&mut self) {
        *self.quiet_until = 0;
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
                .filter(|&at| at > self.steps)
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
        self.pc = base + if vectored { 4 * trap.cause } else { 0 };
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

    fn narrow(&self, value: u64) -> u64 {
        value & u64::MAX >> (64 - self.bits())
    }
}

impl Computer for Machine {
    type Input = Input;
    type Trap = Exception;

    fn position(&self) -> u64 {
        self.steps
    }
    fn pc(&self) -> u64 {
        self.pc
    }
    /// Execution continues at `pc`, also after the program had ended.
    fn set_pc(&mut self, pc: u64) {
        self.pc = self.narrow(pc);
        self.halted = None;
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
    fn send(&mut self, input: Input) {
        match input {
            Input::Answer(value) => self.answers.push_back(value),
            Input::Serial(byte) => {
                for (_, device) in &mut self.devices {
                    if let Device::Uart(uart) = device {
                        uart.received.push_back(byte);
                        break;
                    }
                }
            }
            Input::Key { code, down } => {
                let event = u16::from(code) | u16::from(down) << 15;
                let mut devices = self.devices.iter_mut();
                if let Some(events) = devices.find_map(|(_, device)| match device {
                    Device::Keyboard(events) => Some(events),
                    _ => None,
                }) {
                    events.push_back(event);
                }
            }
            Input::Interrupt(cause) => self.injected |= 1u64.checked_shl(cause.into()).unwrap_or(0),
        }
        self.reconsider_interrupts();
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
}
