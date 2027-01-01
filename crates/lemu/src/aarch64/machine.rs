//! One AArch64 computer.

use super::{
    Board, Device,
    assembly::disassemble,
    cache::Caches,
    device::Accessor,
    device_tree::device_tree,
    gic3::Gic3,
    interrupts::{Controller, SPIS, Signal},
    paging::{EXTERNAL, Leaf, Use},
    sysreg::{
        self, CNTP_CVAL, CNTP_TVAL, CNTV_CVAL, CNTV_TVAL, COUNT, CURRENT_EL, DAIF, ELR, ESR, FAR,
        FLAGS, IL, MASK_F, MASK_I, MASKS, NZCV, SCTLR, SCTLR_M, SP_EL0, SP_EL1, SPSEL, SPSR,
        SPSR_IL, TABLE, TTBR0, VBAR,
    },
};
use crate::{
    Asm, Boot, Computer, Disk, Explanation, Flow, Idle, Inspect, InstructionSet, Isa, Observer,
    Page, Program, STEPS_PER_TICK, SavedInput, Snapshot, Source, Step, Stop, Trap, Turns,
    aside::Aside,
    memory::Ram,
    turns::{HARTS, Order},
};
use std::{collections::VecDeque, fmt, ops::Range};

/// Where the RAM of every board begins.
pub const RAM_BASE: u64 = 0x4000_0000;
/// Largest RAM. A machine keeps a table of the pages it owns, eight bytes each.
const RAM_LIMIT: u64 = 1 << 36;
/// Bits of a physical address, as `ID_AA64MMFR0_EL1.PARange` tells.
pub(super) const PHYSICAL_BITS: u32 = 40;

/// The registers that instructions name, `x0` to `x30`, the stack pointer in use,
/// and `V0` to `V31`, each as two halves.
pub(super) static REGISTERS: [&str; 96] = [
    "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13", "x14",
    "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27",
    "x28", "x29", "x30", "sp", "v0.lo", "v0.hi", "v1.lo", "v1.hi", "v2.lo", "v2.hi", "v3.lo",
    "v3.hi", "v4.lo", "v4.hi", "v5.lo", "v5.hi", "v6.lo", "v6.hi", "v7.lo", "v7.hi", "v8.lo",
    "v8.hi", "v9.lo", "v9.hi", "v10.lo", "v10.hi", "v11.lo", "v11.hi", "v12.lo", "v12.hi",
    "v13.lo", "v13.hi", "v14.lo", "v14.hi", "v15.lo", "v15.hi", "v16.lo", "v16.hi", "v17.lo",
    "v17.hi", "v18.lo", "v18.hi", "v19.lo", "v19.hi", "v20.lo", "v20.hi", "v21.lo", "v21.hi",
    "v22.lo", "v22.hi", "v23.lo", "v23.hi", "v24.lo", "v24.hi", "v25.lo", "v25.hi", "v26.lo",
    "v26.hi", "v27.lo", "v27.hi", "v28.lo", "v28.hi", "v29.lo", "v29.hi", "v30.lo", "v30.hi",
    "v31.lo", "v31.hi",
];
/// The number of the stack pointer among them.
pub(super) const SP: u8 = 31;
/// The number of the first half of a vector register.
pub(super) const FIRST_VECTOR: u8 = 32;

/// What a machine is made of.
#[derive(Clone, Debug)]
pub struct Config {
    /// How many cores share the memory and the devices, from 1 to 8. The first one
    /// begins with the program. The others are off until it starts them by
    /// [PSCI](Self::psci), or until somebody [sets](Computer::set_pc_of) where they
    /// go on.
    pub harts: u8,
    /// How they take turns.
    pub turns: Turns,
    /// Address and size of each RAM. Execution begins at the start of the first
    /// one, or where the program says.
    pub ram: Vec<(u64, u64)>,
    /// Address, size and kind of each device.
    pub devices: Vec<(u64, u64, Device)>,
    /// Puts a devicetree into the first RAM, whose address is in `x0` at the
    /// start. It is where that RAM begins if the program leaves the place free,
    /// or else near its end, at a multiple of 2 MiB. For a kernel image it is always
    /// there.
    pub device_tree: bool,
    /// What the devicetree tells an operating system of as its RAM disk. It is put
    /// into the first RAM at the start of a page: behind the first half of it or the
    /// first 128 MiB, whichever is less, or behind the program if that ends later.
    pub initrd: Option<Vec<u8>>,
    /// What the devicetree has as the command line of an operating system.
    pub arguments: Option<String>,
    /// Whether `HVC` at EL1 calls the firmware, by the Power State Coordination
    /// Interface: `PSCI_VERSION`, `PSCI_FEATURES`, `CPU_ON`, `CPU_OFF`,
    /// `AFFINITY_INFO`, `MIGRATE_INFO_TYPE`, `SYSTEM_OFF` and `SYSTEM_RESET`. The last
    /// one ends the program as `SYSTEM_OFF` does.
    pub psci: bool,
    /// Whether `HLT #0xF000` at EL1 calls a debugger, by the semihosting of the
    /// Arm ABI: `SYS_WRITEC` and `SYS_WRITE0` print, `SYS_EXIT` and
    /// `SYS_EXIT_EXTENDED` end the program.
    pub semihosting: bool,
}

impl Default for Config {
    /// 128 MiB of RAM and nothing else.
    fn default() -> Self {
        Self {
            harts: 1,
            turns: Turns::default(),
            ram: vec![(RAM_BASE, 128 << 20)],
            devices: vec![],
            device_tree: false,
            initrd: None,
            arguments: None,
            psci: false,
            semihosting: false,
        }
    }
}

/// Something that arrives from outside the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    /// The value for a load that waits, or for the next one that would.
    Answer(u64),
    /// In place of an answer: the device reports an error, and the load ends
    /// with an external abort. If this is the next answer when the program
    /// stores to an [external device](Device::External), it is for the store.
    BusError,
    /// A character for the serial line.
    Serial(u8),
    /// A key was pressed or released. No device of this machine takes it.
    Key {
        /// Which key.
        code: u8,
        /// Whether it was pressed.
        down: bool,
    },
    /// Makes a shared peripheral interrupt pending until the program acknowledges
    /// it, as a program does through `GICD_ISPENDR`. Which hart it is for is up to
    /// the interrupt controller.
    Interrupt {
        /// Its number among them, from 0 to 63. Its INTID is greater by 32.
        spi: u8,
    },
    /// Gives the turn to a core. After it, the turns go on with the core that comes
    /// next. For one that is off or sleeps this has no effect, and one that waits
    /// for an event waits no longer. A machine with one core does not take it, nor
    /// the following one.
    Turn {
        /// Which core.
        hart: u8,
        /// How many steps it makes, unless it sleeps, waits or goes off before, as
        /// [`Turns`] tells. If another core has ended the mark of its exclusive store,
        /// it gets time for another attempt. With `u64::MAX` it has the turn until it
        /// sleeps or goes off.
        steps: u64,
    },
    /// Lets the cores take turns in another way from now on, beginning with a
    /// new turn of the present one.
    Turns(Turns),
}

/// A [`Trap`] of this machine, described in words. Its cause is the value of
/// `ESR_EL1`, and its value that of `FAR_EL1` if the exception has an address. For
/// an interrupt they are its INTID, and 1 for an FIQ or 0 for an IRQ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Exception(pub Trap);

impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Trap {
            interrupt,
            cause,
            value,
        } = self.0;
        if interrupt {
            return write!(f, "interrupt {cause} without a handler");
        }
        let (class, status) = (cause >> 26 & 0x3f, cause & 0x3f);
        let access = if cause >> 6 & 1 == 1 {
            "store to"
        } else {
            "load from"
        };
        let data = matches!(class, 0x24 | 0x25);
        // Tables have forbidden it. Without them there is only the size of an
        // address, whose status has no level.
        let paged = matches!(status, 0b00_0001..0b01_0000);
        match (class, status) {
            (0x00, _) => write!(f, "undefined instruction"),
            (0x01, _) => write!(f, "instruction that EL0 may not wait with"),
            (0x07, _) => write!(
                f,
                "use of floating point or vectors that FPEN in CPACR_EL1 does not allow"
            ),
            (0x0e, _) => write!(f, "illegal execution state"),
            (0x15, _) => write!(f, "system call without a handler"),
            (0x18, _) => write!(f, "access to a system register that EL0 may not use"),
            (0x20 | 0x21, _) if paged => write!(f, "page fault: instruction at {value:#x}"),
            (0x20 | 0x21, _) => write!(f, "no instruction can be fetched from {value:#x}"),
            (0x22, _) => write!(f, "misaligned program counter {value:#x}"),
            (0x24 | 0x25, 0x21) => write!(f, "misaligned {access} {value:#x}"),
            _ if data && paged => write!(f, "page fault: {access} {value:#x}"),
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
    /// The address that the program used. A store finds the mark only by the same.
    pub virt: u64,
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

/// What one core has for itself, besides the memory and the devices that all of them
/// share.
#[derive(Clone, PartialEq)]
pub(super) struct Core {
    /// Its number.
    pub id: u8,
    pub pc: u64,
    /// `x0` to `x30`, and the stack pointer in use.
    pub regs: [u64; 32],
    /// The halves of `V0` to `V31`, the low one of each first.
    pub vectors: [u64; 64],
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
    /// Somebody else has ended the mark by a store, and no exclusive store has
    /// found that out yet.
    pub has_lost_mark: bool,
    /// The event register, which `WFE` looks at.
    pub event: bool,
    /// It has been started, and has not turned itself off.
    pub on: bool,
    /// `WFI` has completed, and no interrupt was there yet.
    pub asleep: bool,
    /// `WFE` has completed, and the core gives way to others until an event, or until
    /// this time.
    pub waits_until: Option<u64>,
}

impl Core {
    /// A core after a reset, about to execute the instruction at `pc` once it is on.
    pub fn new(id: u8, pc: u64) -> Self {
        let mut core = Self {
            id,
            pc,
            regs: [0; 32],
            vectors: [0; 64],
            other_sp: 0,
            el: 1,
            spsel: 1,
            nzcv: 0,
            daif: MASKS,
            il: false,
            controls: [0; COUNT],
            mark: None,
            has_lost_mark: false,
            event: false,
            on: false,
            asleep: false,
            waits_until: None,
        };
        for (value, row) in core.controls.iter_mut().zip(TABLE) {
            let elsewhere = [SPSEL, CURRENT_EL, DAIF].contains(&row.number);
            *value = if elsewhere { 0 } else { row.reset };
        }
        core
    }

    /// The value of a register by its number in [`REGISTERS`]. Panics if there is
    /// none.
    #[inline]
    fn register(&self, index: u8) -> u64 {
        match index.checked_sub(FIRST_VECTOR) {
            None => self.regs[usize::from(index)],
            Some(half) => self.vectors[usize::from(half)],
        }
    }

    fn register_mut(&mut self, index: u8) -> &mut u64 {
        match index.checked_sub(FIRST_VECTOR) {
            None => &mut self.regs[usize::from(index)],
            Some(half) => &mut self.vectors[usize::from(half)],
        }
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

/// One computer: its cores, memory, devices, and its position in time. Any
/// number of them can exist, and copies share nothing observable.
#[derive(Clone, PartialEq)]
pub struct Machine {
    /// The core that makes the next step.
    pub(super) core: Core,
    /// The others by number, with nothing in the place of that one. Empty if
    /// there is only one core.
    pub(super) parked: Vec<Option<Box<Core>>>,
    pub(super) order: Order,
    pub(super) ram: Ram,
    pub(super) steps: u64,
    /// The clock less what follows from the step count: sleeping moves it on.
    pub(super) clock: u64,
    pub(super) devices: Vec<(Range<u64>, Device)>,
    /// What has arrived for loads from outside. `None` is an error.
    pub(super) answers: VecDeque<Option<u64>>,
    pub(super) output: Vec<u8>,
    pub(super) psci: bool,
    pub(super) semihosting: bool,
    /// The exit code, once the program has ended.
    pub(super) halted: Option<u64>,
    /// Step before which no interrupt can be taken unless something changes.
    pub(super) quiet_until: Aside<u64>,
    pub(super) caches: Aside<Caches>,
}

impl Machine {
    /// A machine after a reset: at the start of RAM, at EL1 with its own stack
    /// pointer and interrupts masked. Registers and memory are zero, but for the
    /// [devicetree](Config::device_tree) and the [RAM disk](Config::initrd).
    pub fn new(config: Config) -> Result<Self, String> {
        Self::beside(config, None)
    }

    /// A machine about to execute a program.
    pub fn with_program(config: Config, program: &Program) -> Result<Self, String> {
        if program.instruction_set() != InstructionSet::Aarch64 {
            return Err("the program is not for AArch64".into());
        }
        let mut machine = Self::beside(config, Some(program))?;
        let ram: Vec<_> = machine.memory().collect();
        program.fill(&mut machine, &ram)?;
        if !program.entry.is_multiple_of(4) || !machine.read(program.entry, &mut [0; 4]) {
            return Err(program.wrong_entry());
        }
        machine.set_pc(program.entry);
        Ok(machine)
    }

    /// A new machine, whose RAM disk and devicetree lie beside a program, which is
    /// not in memory yet.
    fn beside(config: Config, program: Option<&Program>) -> Result<Self, String> {
        let first = config.ram.first().ok_or("the machine has no RAM")?.0;
        let limit = RAM_LIMIT.min(usize::MAX as u64);
        if config.ram.iter().any(|&(_, size)| size > limit) {
            return Err(format!("a RAM is larger than {limit:#x} bytes"));
        }
        let devices = config.devices.iter().map(|&(base, size, _)| (base, size));
        let mut all: Vec<_> = config.ram.iter().copied().chain(devices).collect();
        for &(base, size) in &all {
            let end = base.checked_add(size).filter(|_| size > 0);
            if end.is_none_or(|end| end > 1 << PHYSICAL_BITS) {
                return Err(format!("the range at {base:#x} is empty or too large"));
            }
        }
        all.sort_unstable();
        if let Some(pair) = all
            .windows(2)
            .find(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return Err(format!("two ranges overlap at {:#x}", pair[1].0));
        }
        check_interrupts(&config)?;
        let order = Order::new(config.harts, config.turns)?;
        let mut ram = config.ram.clone();
        ram.sort_unstable();
        // Adjoining RAMs are one, so that an access may span them.
        ram.dedup_by(|next, last| {
            let adjoin = last.0 + last.1 == next.0;
            last.1 += if adjoin { next.1 } else { 0 };
            adjoin
        });
        let main = ram.iter().rposition(|r| r.0 <= first).expect("a RAM");
        ram.swap(0, main);
        let ram = Ram::new(ram);
        if let Some(program) = program {
            program.check_place(&ram.ranges().collect::<Vec<_>>())?;
        }
        check_arguments(&config)?;
        let mut taken = program.map_or(vec![], |program| program.taken(first));
        let initrd = match &config.initrd {
            Some(contents) => Some(place_initrd(&config, contents.len() as u64, &taken)?),
            None => None,
        };
        // The tree tells where the RAM disk is, so that one is placed first.
        if let Some(place) = &initrd {
            taken.push((place.start, place.end - place.start));
        }
        let tree = match config.device_tree {
            true => Some(place_tree(&config, initrd.as_ref(), &taken)?),
            false => None,
        };
        let devices = config.devices.into_iter();
        let others = if config.harts > 1 { config.harts } else { 0 };
        let mut core = Core::new(0, first);
        core.on = true;
        let mut machine = Self {
            core,
            parked: (0..others)
                .map(|id| (id > 0).then(|| Box::new(Core::new(id, 0))))
                .collect(),
            order,
            ram,
            steps: 0,
            clock: 0,
            devices: devices
                .map(|(base, size, mut device)| {
                    device.connect(config.harts);
                    (base..base + size, device)
                })
                .collect(),
            answers: VecDeque::new(),
            output: vec![],
            psci: config.psci,
            semihosting: config.semihosting,
            halted: None,
            quiet_until: Aside::default(),
            caches: Aside::default(),
        };
        if let (Some(place), Some(contents)) = (initrd, &config.initrd) {
            machine.write(place.start, contents);
        }
        if let Some((addr, tree)) = tree {
            machine.write(addr, &tree);
            machine.core.regs[0] = addr;
        }
        Ok(machine)
    }

    /// The devices and their addresses.
    pub fn devices(&self) -> impl Iterator<Item = (Range<u64>, &Device)> {
        let devices = self.devices.iter();
        devices.map(|(range, device)| (range.clone(), device))
    }

    /// The device that has all these bytes, and the offset in it.
    pub(super) fn device(&mut self, addr: u64, size: u8) -> Option<(&mut Device, u64)> {
        let mut devices = self.devices.iter_mut();
        let (range, device) = devices
            .find(|(range, _)| range.contains(&addr) && u64::from(size) <= range.end - addr)?;
        Some((device, addr - range.start))
    }

    /// The exception level of the core that makes the next step: 0 for programs, 1
    /// for the operating system.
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

    /// Where in RAM an exception level fetches an instruction from, or why it
    /// cannot.
    pub(super) fn fetch_place(&self, pc: u64, el: u8) -> Result<(usize, Leaf), Syndrome> {
        let abort = |status| Syndrome {
            esr: (0x20 | u64::from(el)) << 26 | ONE_WORD | status,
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
        let leaf = self.translate(pc, &self.core.mode(el)).map_err(abort)?;
        leaf.check(Use::Fetch, el).map_err(abort)?;
        let place = self.ram.offset(leaf.phys, 4).ok_or(abort(EXTERNAL))?;
        Ok((place, leaf))
    }

    /// Enters the handler for an exception. False, without any change, if none
    /// could run.
    pub(super) fn enter_exception(&mut self, syndrome: Syndrome) -> bool {
        let back = self
            .core
            .pc
            .wrapping_add(if syndrome.after { 4 } else { 0 });
        if !self.enter(0, back) {
            return false;
        }
        *self.core.control_mut::<ESR>() = syndrome.esr;
        if let Some(addr) = syndrome.far {
            *self.core.control_mut::<FAR>() = addr;
        }
        true
    }

    /// The same for an interrupt that comes before the next instruction.
    pub(super) fn enter_interrupt(&mut self, fast: bool) -> bool {
        self.enter(if fast { 0x100 } else { 0x80 }, self.core.pc)
    }

    /// Enters the handler at an offset among those for the present state, which
    /// returns to `back`. False, without any change, if none could run: the
    /// exceptions of the attempt would never end.
    fn enter(&mut self, kind: u64, back: u64) -> bool {
        let core = &self.core;
        let vectors = core.control::<VBAR>();
        // The handler for an exception at EL1 with its own stack pointer.
        const NESTED: u64 = 0x200;
        let offset = match (core.el, core.spsel) {
            (0, _) => 0x400,
            (_, 0) => 0,
            _ => NESTED,
        };
        let handler = core.branch_target(vectors.wrapping_add(offset + kind));
        // What prevents a fetch from the first is an exception for the second.
        let can = |addr: u64| self.fetch_place(addr, 1).is_ok();
        let nested = core.branch_target(vectors.wrapping_add(NESTED));
        if !can(handler) && !can(nested) {
            return false;
        }
        let core = &mut self.core;
        let state = core.nzcv
            | u64::from(core.il) << SPSR_IL.trailing_zeros()
            | core.daif
            | u64::from(core.el) << 2
            | u64::from(core.spsel);
        *core.control_mut::<SPSR>() = state;
        *core.control_mut::<ELR>() = back;
        core.daif = MASKS;
        core.il = false;
        core.select(1, 1);
        core.clear_mark();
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
        core.clear_mark();
        core.event = true;
        core.pc = core.control::<ELR>();
        self.caches.forget_mode();
        self.reconsider_interrupts();
        legal
    }
}

/// Interrupts.
impl Machine {
    /// The interrupt controller, of whatever version.
    pub(super) fn gic(&self) -> Option<&dyn Controller> {
        let mut devices = self.devices.iter();
        devices.find_map(|(_, device)| device.controller())
    }

    /// The controller if it is a GICv3, whose CPU interface is in system registers.
    pub(super) fn gic3(&self) -> Option<&Gic3> {
        self.devices.iter().find_map(|(_, device)| match device {
            Device::Gic3(gic) => Some(gic),
            _ => None,
        })
    }

    pub(super) fn gic3_mut(&mut self) -> Option<&mut Gic3> {
        let mut devices = self.devices.iter_mut();
        devices.find_map(|(_, device)| match device {
            Device::Gic3(gic) => Some(gic),
            _ => None,
        })
    }

    fn gic_mut(&mut self) -> Option<&mut dyn Controller> {
        let mut devices = self.devices.iter_mut();
        devices.find_map(|(_, device)| device.controller_mut())
    }

    /// What a device may want to know about the core that accesses it.
    pub(super) fn accessor(&self) -> Accessor {
        let time = self.time();
        let mut timers = [0; HARTS as usize];
        for core in self.cores() {
            timers[usize::from(core.id)] = core.lines(time);
        }
        Accessor {
            core: self.core.id.into(),
            timers,
        }
    }

    /// The interrupt that the controller signals to the core that makes the next
    /// step, whether or not that takes it now.
    pub(super) fn signal(&self) -> Option<Signal> {
        self.signal_at(&self.core, self.time())
    }

    /// The same for any core and time.
    pub(super) fn signal_at(&self, core: &Core, time: u64) -> Option<Signal> {
        self.gic()?.signal(core.id.into(), core.lines(time))
    }

    /// To be called when a device has changed: those that ask for an interrupt
    /// tell the controller that they are connected to.
    pub(super) fn devices_changed(&mut self) {
        let devices = &self.devices;
        let asks = |addr: u64| {
            let mut devices = devices.iter();
            devices.any(|(range, device)| range.start == addr && device.interrupt())
        };
        let wires = self.gic().map_or(&[][..], |gic| gic.wires());
        let asking = wires.iter().filter(|wire| asks(wire.1));
        let asking = asking.fold(0, |all: u64, wire| all | 1 << wire.0);
        if let Some(gic) = self.gic_mut() {
            gic.look(asking);
        }
        self.reconsider_interrupts();
    }

    /// To be called when anything that decides about interrupts or turns has changed.
    pub(super) fn reconsider_interrupts(&mut self) {
        *self.quiet_until = 0;
    }

    /// The interrupt to take now. If there is none, notes when to look again.
    pub(super) fn due_interrupt(&mut self) -> Option<Signal> {
        let now = self.time();
        let masks = self.core.daif & (MASK_I | MASK_F);
        let mut alarm = None;
        if masks != MASK_I | MASK_F {
            let due = self.signal_at(&self.core, now).filter(|signal| {
                let mask = if signal.fast { MASK_F } else { MASK_I };
                masks & mask == 0
            });
            if due.is_some() {
                return due;
            }
            alarm = self.core.alarms(now).next();
        }
        *self.quiet_until = alarm.map_or(u64::MAX, |alarm| {
            let tick = (self.steps / STEPS_PER_TICK).saturating_add(alarm - now);
            tick.saturating_mul(STEPS_PER_TICK)
        });
        None
    }
}

/// Whether the interrupt controller of a machine can be made as asked for.
fn check_interrupts(config: &Config) -> Result<(), String> {
    let devices = config.devices.iter();
    let mut gics = devices.filter_map(|(_, _, device)| device.controller());
    let wires = gics.next().map_or(&[][..], |gic| gic.wires());
    if wires.iter().any(|wire| wire.0 >= SPIS) {
        return Err(format!("a GIC has the SPIs 0 to {}", SPIS - 1));
    }
    if gics.next().is_some() {
        return Err("a machine has one GIC at most".into());
    }
    Ok(())
}

/// Whether what a machine should pass on to an operating system can be.
fn check_arguments(config: &Config) -> Result<(), String> {
    let (initrd, arguments) = (&config.initrd, &config.arguments);
    if !config.device_tree && (initrd.is_some() || arguments.is_some()) {
        return Err("only a devicetree can tell of a RAM disk or a command line".into());
    }
    if initrd.as_ref().is_some_and(Vec::is_empty) {
        return Err("the RAM disk is empty".into());
    }
    if arguments.as_ref().is_some_and(|text| text.contains('\0')) {
        return Err("a command line cannot have a NUL character".into());
    }
    Ok(())
}

/// Where a RAM disk of `len` bytes is, behind what is taken.
fn place_initrd(config: &Config, len: u64, taken: &[(u64, u64)]) -> Result<Range<u64>, String> {
    const PAGE: u64 = 4096;
    // Room for a kernel that needs more than it says.
    const FROM_START: u64 = 128 << 20;
    let (base, size) = config.ram[0];
    let end = base + size;
    // A program can begin in another RAM that is next to this one.
    let ends = taken.iter().filter(|range| range.0 < end);
    let program = ends.map(|range| range.0 + range.1).max().unwrap_or(base);
    let start = program.max(base + FROM_START.min(size / 2));
    let start = start.next_multiple_of(PAGE);
    match end.checked_sub(start) {
        Some(room) if len <= room => Ok(start..start + len),
        _ => Err(format!(
            "there is no room for the {len} bytes of the RAM disk at {start:#x}"
        )),
    }
}

/// The devicetree of a machine and its address, beside what is taken.
fn place_tree(
    config: &Config,
    initrd: Option<&Range<u64>>,
    taken: &[(u64, u64)],
) -> Result<(u64, Vec<u8>), String> {
    /// Operating systems map the tree by blocks of this size.
    const ALIGNED: u64 = 2 << 20;
    let tree = device_tree(config, initrd);
    let len = tree.len() as u64;
    let (base, size) = config.ram[0];
    let end = base + size;
    let is_free = |addr: u64| {
        let fits = base <= addr && addr <= end && len <= end - addr;
        fits && taken
            .iter()
            .all(|&(other, size)| addr + len <= other || other.saturating_add(size) <= addr)
    };
    let last = end.saturating_sub(len) / ALIGNED * ALIGNED;
    match [base, last].into_iter().find(|&addr| is_free(addr)) {
        Some(addr) => Ok((addr, tree)),
        None => Err(format!(
            "there is no room for the {len} bytes of the devicetree at {base:#x} or {last:#x}"
        )),
    }
}

/// In a syndrome: the instruction has 32 bits.
pub(super) const ONE_WORD: u64 = 1 << 25;

/// Short forms of what [`Computer`] has for each core. They mean the core that makes
/// the next step; [`OnHart`](crate::OnHart) has them for any.
impl Machine {
    /// Address of the instruction that executes next.
    pub fn pc(&self) -> u64 {
        self.core.pc
    }

    /// Lets execution go on at `pc`.
    pub fn set_pc(&mut self, pc: u64) {
        self.set_pc_of(self.core.id, pc);
    }

    /// The value of a register: `x0` to `x30`, with number 31 the stack pointer in
    /// use, and from 32 on the halves of `V0` to `V31`, the low one of each first.
    /// Panics if there is no such register.
    pub fn register(&self, index: u8) -> u64 {
        self.register_of(self.core.id, index)
    }

    /// Changes a register. Panics if there is no such register.
    pub fn set_register(&mut self, index: u8, value: u64) {
        self.set_register_of(self.core.id, index, value);
    }

    /// A system register. `None` if there is none with this number, which is
    /// op0, op1, CRn, CRm and op2 in 16 bits.
    pub fn control(&self, index: u16) -> Option<u64> {
        self.control_of(self.core.id, index)
    }

    /// Changes a system register, which may keep only some of the bits. False if
    /// there is none with this number.
    pub fn set_control(&mut self, index: u16, value: u64) -> bool {
        self.set_control_of(self.core.id, index, value)
    }
}

impl Computer for Machine {
    type Input = Input;
    type Trap = Exception;

    fn isa(&self) -> &'static Isa {
        static AARCH64: Isa = Isa {
            name: "AArch64",
            word: 8,
            registers: &REGISTERS,
            first_float: FIRST_VECTOR,
            stack_pointer: SP,
        };
        &AARCH64
    }
    fn position(&self) -> u64 {
        self.steps
    }
    fn harts(&self) -> u8 {
        self.order.harts()
    }
    fn hart(&self) -> u8 {
        self.core.id
    }
    // Whoever stops at places asks this before every step.
    #[inline]
    fn pc_of(&self, hart: u8) -> u64 {
        self.state(hart).pc
    }
    /// A core that is off is on afterwards.
    fn set_pc_of(&mut self, hart: u8, pc: u64) {
        self.change(hart, |machine| {
            let core = &mut machine.core;
            core.pc = pc;
            core.on = true;
            core.asleep = false;
            core.waits_until = None;
            machine.halted = None;
        });
    }
    fn register_of(&self, hart: u8, index: u8) -> u64 {
        self.state(hart).register(index)
    }
    fn set_register_of(&mut self, hart: u8, index: u8, value: u64) {
        self.change(hart, |machine| {
            *machine.core.register_mut(index) = value;
        });
    }
    fn resumed_stack_pointer_of(&self, hart: u8) -> u64 {
        self.state(hart).resumed_stack_pointer()
    }
    fn control_of(&self, hart: u8, index: u16) -> Option<u64> {
        self.read_control(self.state(hart), index)
    }
    fn whole(&self, control: u16) -> u16 {
        match control {
            CNTP_TVAL => CNTP_CVAL,
            CNTV_TVAL => CNTV_CVAL,
            _ => control,
        }
    }
    fn set_control_of(&mut self, hart: u8, index: u16, value: u64) -> bool {
        self.change(hart, |machine| {
            machine.caches.forget_mode();
            let exists = machine.write_control(index, value);
            machine.reconsider_interrupts();
            exists
        })
    }
    fn controls(&self) -> Vec<(u16, String)> {
        // The others never change or show something else.
        let has_interface = self.gic3().is_some();
        let rows = TABLE
            .iter()
            .filter(|row| row.kept != 0 && (has_interface || !sysreg::is_of_interface(row.number)));
        rows.map(|row| (row.number, row.name.into())).collect()
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let place = self.ram.offset(addr, buf.len());
        place.map(|place| self.ram.read(place, buf)).is_some()
    }
    fn translate_of(&self, hart: u8, addr: u64) -> Option<u64> {
        let core = self.state(hart);
        let mode = core.mode(core.el);
        // Code may be executable but not readable.
        let usages = [Use::Load, Use::Fetch].into_iter();
        let mut found = usages.filter_map(|usage| self.physical(addr, usage, &mode).ok());
        found.next()
    }
    fn page_of(&self, hart: u8, addr: u64) -> Option<Page> {
        let core = self.state(hart);
        let leaf = self.walk(addr, &core.mode(core.el)).ok()?;
        Some(Page {
            addr: leaf.phys,
            user: leaf.is_for_el0(),
        })
    }
    fn address_space_of(&self, hart: u8) -> Option<u64> {
        // The lower half of all addresses is what processes have of their own.
        let core = self.state(hart);
        let on = core.control::<SCTLR>() & SCTLR_M != 0;
        on.then(|| core.control::<TTBR0>())
    }
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool {
        let Some(place) = self.ram.offset(addr, bytes.len()) else {
            return false;
        };
        // Whoever writes this is not one of the cores.
        self.core.notice_store(place, bytes.len());
        self.end_parked_marks(place, bytes.len());
        if self.ram.write(place, bytes) {
            *self.caches = Caches::default();
        }
        true
    }
    fn send(&mut self, input: Input) -> bool {
        let mut devices = self.devices.iter_mut().map(|(_, device)| device);
        let taken = match input {
            Input::Answer(_) | Input::BusError => {
                let asks = devices.any(|device| matches!(device, Device::External));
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
                .map(|uart| uart.receive(byte))
                .is_some(),
            Input::Interrupt { spi } => {
                let gic = self.gic_mut().filter(|_| spi < SPIS);
                gic.map(|gic| gic.raise(spi)).is_some()
            }
            Input::Key { .. } => false,
            Input::Turn { hart, steps } => self.turn_to(hart, steps),
            Input::Turns(turns) => {
                let possible = self.harts() > 1 && turns.mean > 0;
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
        super::explain::flow(raw)
    }
    fn explain(&self, step: &Step, maker: &dyn Fn(u8) -> Option<u32>) -> Explanation {
        super::explain::explain(step, maker)
    }
    fn run_with<O: Observer<Self>>(&mut self, limit: u64, observer: &mut O) -> Stop<Exception> {
        self.interpret(limit, observer)
    }
    fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }
    fn freeze(&mut self) {
        self.ram.freeze();
        // Translations know where the machine's own pages were.
        self.caches.forget_translations();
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
                (Device::Disk(now), Device::Disk(then)) if now.size().is_some() => {
                    now.unwritten_since(then, offset, len)
                }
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
        let cores = self.parked.iter().flatten().count() * size_of::<Core>();
        let own =
            size_of::<Self>() + cores + self.devices.len() * size_of::<(Range<u64>, Device)>();
        own as u64 + self.ram.unshared(&other.ram) + disks.sum::<u64>()
    }
}

impl From<Input> for SavedInput {
    fn from(input: Input) -> Self {
        match input {
            Input::Answer(value) => Self::Answer(value),
            Input::BusError => Self::BusError,
            Input::Serial(byte) => Self::Serial(byte),
            Input::Key { code, down } => Self::Key { code, down },
            Input::Interrupt { spi } => Self::Interrupt {
                hart: 0,
                number: spi,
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
            SavedInput::Interrupt { number, .. } => Self::Interrupt { spi: number },
            SavedInput::Turn { hart, steps } => Self::Turn { hart, steps },
            SavedInput::Turns(turns) => Self::Turns(turns),
        }
    }
}

impl Boot for Machine {
    const INSTRUCTION_SET: &str = "aarch64";

    fn boot(program: &Program, source: &Source) -> Result<Self, String> {
        let name = &source.board;
        let board = Board::find(name)
            .ok_or_else(|| format!("there is no board for AArch64 called {name}"))?;
        let mut config = Config {
            harts: source.harts,
            turns: source.turns,
            initrd: source.initrd.clone(),
            arguments: source.arguments.clone(),
            ..board.config()
        };
        if let Some(disk) = &source.disk
            && !config.insert_disk(disk)
        {
            return Err(format!("the board {name} has no place for a disk"));
        }
        if let Some(memory) = source.checked_memory()? {
            config.ram[0].1 = memory;
        }
        Self::with_program(config, program)
    }
}

impl Inspect for Machine {
    const FLOATS_ARE_NUMBERS: bool = false;

    fn instruction_len(&self, _: u16) -> u8 {
        4
    }

    fn disassemble(&self, raw: u32, pc: u64, name: impl FnOnce(u64) -> Option<String>) -> Asm {
        disassemble(raw, pc, name)
    }

    // Register 31 is the stack pointer here; where an instruction means zero
    // by that number, no register is read.
    fn zero_register(&self) -> Option<u8> {
        None
    }

    fn level_of(&self, hart: u8) -> u8 {
        self.state(hart).el
    }

    fn idle_of(&self, hart: u8) -> Option<Idle> {
        Self::idle_of(self, hart)
    }

    // Half of a vector register, of which nothing tells what its bits stand for.
    fn float_text(bits: u64) -> String {
        format!("{bits:#x}")
    }

    fn fault(trap: Trap) -> Exception {
        Exception(trap)
    }

    #[inline]
    fn time(&self) -> u64 {
        Self::time(self)
    }

    fn has_serial(&self) -> bool {
        let mut devices = self.devices();
        devices.any(|(_, device)| matches!(device, Device::Uart(_)))
    }

    fn disk(&self) -> Option<&Disk> {
        let mut devices = self.devices();
        devices.find_map(|(_, device)| match device {
            Device::Disk(disk) if disk.size().is_some() => Some(disk),
            _ => None,
        })
    }

    fn memory(&self) -> impl Iterator<Item = Range<u64>> {
        Self::memory(self)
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

    fn interrupt(_: u8, number: u8) -> Input {
        Input::Interrupt { spi: number }
    }

    fn turn(hart: u8, steps: u64) -> Input {
        Input::Turn { hart, steps }
    }

    fn sets_turns(input: &Input) -> bool {
        matches!(input, Input::Turn { .. } | Input::Turns(_))
    }

    fn refusal(&self, input: &Input) -> String {
        let harts = self.harts();
        let reason = match input {
            Input::Answer(_) | Input::BusError => "nothing in this machine asks for numbers",
            Input::Serial(_) => "this machine has no serial line",
            Input::Key { .. } => "this machine has no keyboard",
            Input::Interrupt { .. } if self.gic().is_none() => "this machine has no GIC",
            Input::Interrupt { .. } => "there are the shared peripheral interrupts 0 to 63",
            Input::Turn { .. } | Input::Turns(_) if harts == 1 => "this machine has only one hart",
            Input::Turn { hart, .. } => return format!("there is no hart {hart}"),
            Input::Turns(_) => "a turn has at least one step",
        };
        reason.into()
    }
}
