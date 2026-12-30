//! One AArch64 computer.

use super::{
    cache::Caches,
    sysreg::{
        self, COUNT, CURRENT_EL, DAIF, ELR, ESR, FAR, FLAGS, IL, MASKS, NZCV, SP_EL0, SP_EL1,
        SPSEL, SPSR, SPSR_IL, TABLE, VBAR,
    },
};
use crate::{
    Computer, Explanation, Flow, Isa, Observer, Snapshot, Step, Stop, Trap, aside::Aside,
    memory::Ram,
};
use std::{fmt, ops::Range};

/// Where the RAM of every board begins.
pub const RAM_BASE: u64 = 0x4000_0000;
/// Largest RAM. A machine keeps a table of the pages it owns, eight bytes each.
const RAM_LIMIT: u64 = 1 << 36;
/// Bits of a physical address, as `ID_AA64MMFR0_EL1.PARange` tells.
pub(super) const PHYSICAL_BITS: u32 = 40;

/// The registers that instructions name, `x0` to `x30`, and the stack pointer
/// in use.
static REGISTERS: [&str; 32] = [
    "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13", "x14",
    "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27",
    "x28", "x29", "x30", "sp",
];
/// The number of the stack pointer among them.
pub(super) const SP: u8 = 31;

/// What a machine is made of.
#[derive(Clone, Debug)]
pub struct Config {
    /// Address and size of each RAM. Execution begins at the start of the first
    /// one.
    pub ram: Vec<(u64, u64)>,
}

impl Default for Config {
    /// 128 MiB of RAM.
    fn default() -> Self {
        Self {
            ram: vec![(RAM_BASE, 128 << 20)],
        }
    }
}

/// Something that arrives from outside the machine. It has no device that takes
/// anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {}

/// A [`Trap`] of this machine, described in words. Its cause is the value of
/// `ESR_EL1`, and its value that of `FAR_EL1` if the exception has an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Exception(pub Trap);

impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Trap { cause, value, .. } = self.0;
        let (class, status) = (cause >> 26 & 0x3f, cause & 0x3f);
        let access = if cause >> 6 & 1 == 1 {
            "store to"
        } else {
            "load from"
        };
        match (class, status) {
            (0x00, _) => write!(f, "undefined instruction"),
            (0x0e, _) => write!(f, "illegal execution state"),
            (0x15, _) => write!(f, "system call without a handler"),
            (0x18, _) => write!(f, "access to a system register that EL0 may not use"),
            (0x20 | 0x21, _) => write!(f, "no instruction can be fetched from {value:#x}"),
            (0x22, _) => write!(f, "misaligned program counter {value:#x}"),
            (0x24 | 0x25, 0x21) => write!(f, "misaligned {access} {value:#x}"),
            (0x24 | 0x25, _) => write!(f, "{access} {value:#x}, where there is no memory"),
            (0x26, _) => write!(f, "misaligned stack pointer"),
            (0x3c, _) => write!(f, "breakpoint {}", cause & 0xffff),
            _ => write!(f, "exception with the syndrome {cause:#x}"),
        }
    }
}

/// What an exception leaves in the registers for its handler.
#[derive(Clone, Copy)]
pub(super) struct Syndrome {
    pub esr: u64,
    /// The address at fault, if the exception has one.
    pub far: Option<u64>,
    /// Whether the handler returns behind the instruction, or to it.
    pub after: bool,
}

impl Syndrome {
    pub fn trap(self) -> Trap {
        Trap {
            interrupt: false,
            cause: self.esr,
            value: self.far.unwrap_or(0),
        }
    }
}

/// Bytes that an exclusive load has marked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    /// Where they are in RAM.
    pub place: usize,
    pub size: u8,
}

impl Mark {
    /// Bytes that are watched together, as `CTR_EL0.ERG` tells.
    const GRANULE: usize = 64;

    /// Whether somebody else ends it by storing `len` bytes at `place`.
    pub fn is_near(&self, place: usize, len: usize) -> bool {
        let first = self.place / Self::GRANULE * Self::GRANULE;
        place < first + Self::GRANULE && first < place + len
    }
}

/// What a processor has besides the memory.
#[derive(Clone, PartialEq)]
pub(super) struct Core {
    pub pc: u64,
    /// `x0` to `x30`, and the stack pointer in use.
    pub regs: [u64; 32],
    /// The one of `SP_EL0` and `SP_EL1` that is not in use.
    pub other_sp: u64,
    /// The exception level, 0 or 1.
    pub el: u8,
    /// Whether the stack pointer is `SP_EL1`. At EL0 it never is.
    pub spsel: u8,
    /// The flags, where `NZCV` has them.
    pub nzcv: u64,
    /// The interrupt masks, where `DAIF` has them.
    pub daif: u64,
    /// The next instruction is an exception, whatever it is.
    pub il: bool,
    /// System registers by their place in the [table](TABLE). Those that have a
    /// place of their own above are zero.
    controls: [u64; COUNT],
    /// What the last exclusive load has marked. An exception ends it, so that no
    /// other context can use it by accident.
    pub mark: Option<Mark>,
}

impl Core {
    /// A processor after a reset, about to execute the instruction at `pc`.
    fn new(pc: u64) -> Self {
        let mut core = Self {
            pc,
            regs: [0; 32],
            other_sp: 0,
            el: 1,
            spsel: 1,
            nzcv: 0,
            daif: MASKS,
            il: false,
            controls: [0; COUNT],
            mark: None,
        };
        for (value, row) in core.controls.iter_mut().zip(TABLE) {
            let elsewhere = [SPSEL, CURRENT_EL, DAIF].contains(&row.number);
            *value = if elsewhere { 0 } else { row.reset };
        }
        core
    }

    /// The value of a register that has to be in the table, and has no other
    /// place.
    #[inline(always)]
    pub fn control<const NUMBER: u16>(&self) -> u64 {
        self.controls[const { sysreg::place(NUMBER) }]
    }

    #[inline(always)]
    fn control_mut<const NUMBER: u16>(&mut self) -> &mut u64 {
        &mut self.controls[const { sysreg::place(NUMBER) }]
    }

    /// The value of any system register. `None` if there is none with this
    /// number.
    pub fn read(&self, number: u16) -> Option<u64> {
        Some(match number {
            NZCV => self.nzcv,
            DAIF => self.daif,
            SPSEL => self.spsel.into(),
            CURRENT_EL => u64::from(self.el) << 2,
            IL => self.il.into(),
            SP_EL0 | SP_EL1 if (number == SP_EL1) == (self.spsel == 1) => self.regs[31],
            SP_EL0 | SP_EL1 => self.other_sp,
            _ if sysreg::is_reserved(number) && sysreg::find(number).is_none() => 0,
            _ => self.controls[sysreg::find(number)?] | sysreg::present(self, number),
        })
    }

    /// Changes the bits of a system register that can change. False if there is
    /// none with this number.
    pub fn write(&mut self, number: u16, value: u64) -> bool {
        match number {
            NZCV => self.nzcv = value & FLAGS,
            DAIF => self.daif = value & MASKS,
            SPSEL => self.select(self.el, value as u8 & 1),
            CURRENT_EL => self.select(value as u8 >> 2 & 1, self.spsel),
            IL => self.il = value & 1 == 1,
            SP_EL0 | SP_EL1 if (number == SP_EL1) == (self.spsel == 1) => self.regs[31] = value,
            SP_EL0 | SP_EL1 => self.other_sp = value,
            _ if sysreg::is_reserved(number) => {}
            _ => {
                let Some(place) = sysreg::find(number) else {
                    return false;
                };
                let kept = TABLE[place].kept;
                self.controls[place] = self.controls[place] & !kept | value & kept;
            }
        }
        true
    }

    /// Changes the exception level and the stack pointer in use. EL0 has only
    /// one.
    pub fn select(&mut self, el: u8, spsel: u8) {
        let spsel = spsel & el;
        if spsel != self.spsel {
            std::mem::swap(&mut self.regs[31], &mut self.other_sp);
        }
        (self.el, self.spsel) = (el, spsel);
    }

    /// Which of the stack pointers the return from the present exception brings
    /// back.
    fn resumed_stack_pointer(&self) -> u64 {
        let spsel = match self.control::<SPSR>() & 0x1f {
            0b0_0101 => 1,
            0b0_0100 | 0b0_0000 => 0,
            // Such a return is illegal and changes nothing.
            _ => self.spsel,
        };
        if spsel == self.spsel {
            self.regs[31]
        } else {
            self.other_sp
        }
    }
}

/// One computer: its processor, its memory, and its position in time. Any
/// number of them can exist, and copies share nothing observable.
#[derive(Clone, PartialEq)]
pub struct Machine {
    pub(super) core: Core,
    pub(super) ram: Ram,
    pub(super) steps: u64,
    pub(super) caches: Aside<Caches>,
}

impl Machine {
    /// A machine after a reset: at the start of RAM, at EL1 with its own stack
    /// pointer and interrupts masked. Registers and memory are zero.
    pub fn new(config: Config) -> Result<Self, String> {
        let first = config.ram.first().ok_or("the machine has no RAM")?.0;
        let limit = RAM_LIMIT.min(usize::MAX as u64);
        if config.ram.iter().any(|&(_, size)| size > limit) {
            return Err(format!("a RAM is larger than {limit:#x} bytes"));
        }
        let mut ram = config.ram;
        for &(base, size) in &ram {
            let end = base.checked_add(size).filter(|_| size > 0);
            if end.is_none_or(|end| end > 1 << PHYSICAL_BITS) {
                return Err(format!("the range at {base:#x} is empty or too large"));
            }
        }
        ram.sort_unstable();
        if let Some(pair) = ram
            .windows(2)
            .find(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return Err(format!("two ranges overlap at {:#x}", pair[1].0));
        }
        // Adjoining RAMs are one, so that an access may span them.
        ram.dedup_by(|next, last| {
            let adjoin = last.0 + last.1 == next.0;
            last.1 += if adjoin { next.1 } else { 0 };
            adjoin
        });
        let program = ram.iter().rposition(|r| r.0 <= first).expect("a RAM");
        ram.swap(0, program);
        Ok(Self {
            core: Core::new(first),
            ram: Ram::new(ram),
            steps: 0,
            caches: Aside::default(),
        })
    }

    /// The exception level: 0 for programs, 1 for the operating system.
    pub fn exception_level(&self) -> u8 {
        self.core.el
    }

    /// Addresses of each RAM.
    pub fn memory(&self) -> impl Iterator<Item = Range<u64>> {
        self.ram.ranges()
    }

    /// A copy to start other machines from. It shares memory with this one
    /// until either writes to it, so it costs little.
    pub fn snapshot(&mut self) -> Snapshot<Self> {
        Snapshot::of(self)
    }

    /// Executes one instruction.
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

    /// Whether instructions can be fetched from an address, or why not.
    pub(super) fn fetch_place(&self, pc: u64) -> Result<usize, Syndrome> {
        let abort = |status| Syndrome {
            esr: (0x20 | u64::from(self.core.el)) << 26 | ONE_WORD | status,
            far: Some(pc),
            after: false,
        };
        if !pc.is_multiple_of(4) {
            return Err(Syndrome {
                esr: 0x22 << 26 | ONE_WORD,
                far: Some(pc),
                after: false,
            });
        }
        if pc >> PHYSICAL_BITS != 0 {
            return Err(abort(ADDRESS_SIZE));
        }
        self.ram.offset(pc, 4).ok_or(abort(EXTERNAL))
    }

    /// Enters the handler for an exception. False, without any change, if none
    /// could run: the exceptions of the attempt would never end.
    pub(super) fn enter_exception(&mut self, syndrome: Syndrome) -> bool {
        let core = &self.core;
        let vectors = core.control::<VBAR>();
        // The handler for an exception at EL1 with its own stack pointer.
        const NESTED: u64 = 0x200;
        let offset = match (core.el, core.spsel) {
            (0, _) => 0x400,
            (_, 0) => 0,
            _ => NESTED,
        };
        let handler = vectors.wrapping_add(offset);
        // What prevents a fetch from the first is an exception for the second.
        let can = |addr: u64| self.fetch_place(addr).is_ok();
        if !can(handler) && !can(vectors.wrapping_add(NESTED)) {
            return false;
        }
        let core = &mut self.core;
        let state = core.nzcv
            | u64::from(core.il) << SPSR_IL.trailing_zeros()
            | core.daif
            | u64::from(core.el) << 2
            | u64::from(core.spsel);
        *core.control_mut::<SPSR>() = state;
        *core.control_mut::<ELR>() = core.pc.wrapping_add(if syndrome.after { 4 } else { 0 });
        *core.control_mut::<ESR>() = syndrome.esr;
        if let Some(addr) = syndrome.far {
            *core.control_mut::<FAR>() = addr;
        }
        core.daif = MASKS;
        core.il = false;
        core.select(1, 1);
        core.mark = None;
        core.pc = handler;
        self.caches.forget_mode();
        true
    }

    /// Returns from an exception, as `ERET` does. False if there is nothing to
    /// return to, which the next instruction will find out.
    pub(super) fn leave_exception(&mut self) -> bool {
        let core = &mut self.core;
        let state = core.control::<SPSR>();
        // EL1 with either stack pointer, or EL0. The others are not there.
        let legal = matches!(state & 0x1f, 0b0101 | 0b0100 | 0b0000);
        if legal {
            core.select(state as u8 >> 2 & 1, state as u8 & 1);
        }
        core.il = !legal || state & SPSR_IL != 0;
        core.nzcv = state & FLAGS;
        core.daif = state & MASKS;
        core.mark = None;
        core.pc = core.control::<ELR>();
        self.caches.forget_mode();
        legal
    }
}

/// In a syndrome: the instruction has 32 bits.
pub(super) const ONE_WORD: u64 = 1 << 25;
// Why there is an abort.
/// The address has more bits than a physical address, found before any
/// translation.
pub(super) const ADDRESS_SIZE: u64 = 0b00_0000;
/// Nothing answers at the address.
pub(super) const EXTERNAL: u64 = 0b01_0000;
/// The address is not a multiple of the size, and has to be.
pub(super) const ALIGNMENT: u64 = 0b10_0001;

/// Short forms of what [`Computer`] has for each hart.
impl Machine {
    /// Address of the instruction that executes next.
    pub fn pc(&self) -> u64 {
        self.core.pc
    }

    /// Lets execution go on at `pc`.
    pub fn set_pc(&mut self, pc: u64) {
        self.set_pc_of(0, pc);
    }

    /// The value of a register: `x0` to `x30`, and with number 31 the stack
    /// pointer in use. Panics if there is no such register.
    pub fn register(&self, index: u8) -> u64 {
        self.register_of(0, index)
    }

    /// Changes a register. Panics if there is no such register.
    pub fn set_register(&mut self, index: u8, value: u64) {
        self.set_register_of(0, index, value);
    }

    /// A system register. `None` if there is none with this number, which is
    /// op0, op1, CRn, CRm and op2 in 16 bits.
    pub fn control(&self, index: u16) -> Option<u64> {
        self.control_of(0, index)
    }

    /// Changes a system register, which may keep only some of the bits. False if
    /// there is none with this number.
    pub fn set_control(&mut self, index: u16, value: u64) -> bool {
        self.set_control_of(0, index, value)
    }
}

fn only(hart: u8) {
    assert_eq!(hart, 0, "there is no hart {hart}");
}

impl Computer for Machine {
    type Input = Input;
    type Trap = Exception;

    fn isa(&self) -> &'static Isa {
        static AARCH64: Isa = Isa {
            name: "AArch64",
            word: 8,
            registers: &REGISTERS,
            first_float: 32,
            stack_pointer: SP,
        };
        &AARCH64
    }
    fn position(&self) -> u64 {
        self.steps
    }
    // Whoever stops at places asks this before every step.
    #[inline]
    fn pc_of(&self, hart: u8) -> u64 {
        only(hart);
        self.core.pc
    }
    fn set_pc_of(&mut self, hart: u8, pc: u64) {
        only(hart);
        self.core.pc = pc;
    }
    fn register_of(&self, hart: u8, index: u8) -> u64 {
        only(hart);
        self.core.regs[usize::from(index)]
    }
    fn set_register_of(&mut self, hart: u8, index: u8, value: u64) {
        only(hart);
        self.core.regs[usize::from(index)] = value;
    }
    fn resumed_stack_pointer_of(&self, hart: u8) -> u64 {
        only(hart);
        self.core.resumed_stack_pointer()
    }
    fn control_of(&self, hart: u8, index: u16) -> Option<u64> {
        only(hart);
        self.core.read(index)
    }
    fn set_control_of(&mut self, hart: u8, index: u16, value: u64) -> bool {
        only(hart);
        self.caches.forget_mode();
        self.core.write(index, value)
    }
    fn controls(&self) -> Vec<(u16, String)> {
        // The others never change.
        let rows = TABLE.iter().filter(|row| row.kept != 0);
        rows.map(|row| (row.number, row.name.into())).collect()
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let place = self.ram.offset(addr, buf.len());
        place.map(|place| self.ram.read(place, buf)).is_some()
    }
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool {
        let Some(place) = self.ram.offset(addr, bytes.len()) else {
            return false;
        };
        // Whoever writes this is not the processor.
        let mark = &mut self.core.mark;
        mark.take_if(|mark| mark.is_near(place, bytes.len()));
        if self.ram.write(place, bytes) {
            *self.caches = Caches::default();
        }
        true
    }
    fn send(&mut self, input: Input) -> bool {
        match input {}
    }
    fn flow(&self, raw: u32) -> Flow {
        super::explain::flow(raw)
    }
    fn explain(&self, step: &Step, maker: &dyn Fn(u8) -> Option<u32>) -> Explanation {
        super::explain::explain(step, maker)
    }
    fn run_with<O: Observer<Self>>(&mut self, limit: u64, observer: &mut O) -> Stop<Exception> {
        self.interpret(limit, observer)
    }
    fn take_output(&mut self) -> Vec<u8> {
        vec![]
    }
    fn freeze(&mut self) {
        self.ram.freeze();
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
    fn unshared(&self, other: &Self) -> u64 {
        size_of::<Self>() as u64 + self.ram.unshared(&other.ram)
    }
}
