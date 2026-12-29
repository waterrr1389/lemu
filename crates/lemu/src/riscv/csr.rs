//! Control and status registers.

use super::{Machine, Xlen, hart::HartState, paging::MODE_BITS, pmp::Pmp};

/// Bits of `mstatus`.
pub(super) const SIE: u64 = 1 << 1;
pub(super) const MIE: u64 = 1 << 3;
pub(super) const SPIE: u64 = 1 << 5;
pub(super) const MPIE: u64 = 1 << 7;
pub(super) const SPP: u64 = 1 << 8;
pub(super) const MPP: u64 = 3 << 11;
/// Floating point: 0 if it is off, 3 if its registers have changed.
pub(super) const FS: u64 = 3 << 13;
pub(super) const MPRV: u64 = 1 << 17;
pub(super) const SUM: u64 = 1 << 18;
pub(super) const MXR: u64 = 1 << 19;
pub(super) const TVM: u64 = 1 << 20;
pub(super) const TW: u64 = 1 << 21;
pub(super) const TSR: u64 = 1 << 22;
/// What `sstatus` shows and changes of it.
const SSTATUS: u64 = SIE | SPIE | SPP | FS | SUM | MXR;
/// UXL and SXL: lower levels are as wide as machine mode.
const UXL: u64 = 2 << 32;
const SXL: u64 = 2 << 34;

/// Numbers of the registers that traps write and returns read.
pub(super) const FCSR: u16 = 0x003;
pub(super) const MSTATUS: u16 = 0x300;
pub(super) const MEPC: u16 = 0x341;
pub(super) const MCAUSE: u16 = 0x342;
pub(super) const MTVAL: u16 = 0x343;
pub(super) const SEPC: u16 = 0x141;
pub(super) const SCAUSE: u16 = 0x142;
pub(super) const STVAL: u16 = 0x143;
pub(super) const SATP: u16 = 0x180;
pub(super) const MIP: u16 = 0x344;
pub(super) const SIP: u16 = 0x144;

/// Privilege levels.
pub(super) const USER: u8 = 0;
pub(super) const SUPERVISOR: u8 = 1;
pub(super) const MACHINE: u8 = 3;

/// Software, timer and external interrupts, as bits of `mip`.
pub(super) const SSI: u64 = 1 << 1;
pub(super) const MSI: u64 = 1 << 3;
pub(super) const STI: u64 = 1 << 5;
pub(super) const MTI: u64 = 1 << 7;
pub(super) const SEI: u64 = 1 << 9;
pub(super) const MEI: u64 = 1 << 11;
/// Those that machine mode can leave to supervisor mode, and raise for it.
const DELEGATED: u64 = SSI | STI | SEI;
/// Exceptions that can be left to supervisor mode: all that lower levels can
/// raise.
const EXCEPTIONS: u64 = 0xb3ff;

/// TM: whether lower levels may read `time`.
const TM: u64 = 1 << 1;
/// STCE in `menvcfg`: supervisor mode has a timer of its own.
const STCE: u64 = 1 << 63;
/// ADUE in `menvcfg`: the hart sets the accessed and dirty bits in page tables
/// itself, instead of leaving it to software by a page fault.
const ADUE: u64 = 1 << 61;
/// FIOM, which makes fences stronger. Ours are as strong as possible.
const FIOM: u64 = 1;

#[derive(Clone, PartialEq, Eq, Default)]
pub(super) struct Csrs {
    pub mstatus: u64,
    pub medeleg: u64,
    pub mideleg: u64,
    pub mtvec: u64,
    pub mepc: u64,
    pub mcause: u64,
    pub mtval: u64,
    pub mie: u64,
    /// The interrupts that software has made pending for supervisor mode.
    pub mip: u64,
    pub mscratch: u64,
    pub mcounteren: u64,
    /// `menvcfgh` is the upper half.
    pub menvcfg: u64,
    /// `mcycle` less the step count.
    pub cycle: u64,
    /// `minstret`, for the hart that steps less the step count; steps that trap do
    /// not count.
    pub instret: u64,
    pub stvec: u64,
    pub sepc: u64,
    pub scause: u64,
    pub stval: u64,
    pub sscratch: u64,
    pub scounteren: u64,
    pub senvcfg: u64,
    pub stimecmp: u64,
    pub satp: u64,
    /// Flags that were raised, and above them the rounding mode.
    pub fcsr: u64,
    pub pmp: Pmp,
}

impl Csrs {
    /// `pmp` is the number of entries for protected memory.
    pub fn new(pmp: u8, supervisor: bool) -> Self {
        Self {
            mstatus: MPP,
            // Programs that do not know of the bit get along with this.
            menvcfg: if supervisor { ADUE } else { 0 },
            stimecmp: u64::MAX,
            pmp: Pmp::new(pmp),
            ..Self::default()
        }
    }

    /// When the timer of supervisor mode goes off, if it is in use.
    pub fn supervisor_timer(&self) -> Option<u64> {
        (self.menvcfg & STCE != 0).then_some(self.stimecmp)
    }

    pub fn marks_pages(&self) -> bool {
        self.menvcfg & ADUE != 0
    }
}

impl Machine {
    /// Every interrupt that the hart has.
    pub(super) fn interrupts(&self) -> u64 {
        let supervisor = if self.supervisor { DELEGATED } else { 0 };
        MSI | MTI | MEI | supervisor
    }

    /// The value of a CSR, or `None` if this hart does not have it.
    pub(super) fn csr(&self, hart: &HartState, csr: u16) -> Option<u64> {
        let c = &hart.csrs;
        let rv32 = self.xlen == Xlen::Rv32;
        let low = |counter: u64| if rv32 { counter & 0xffff_ffff } else { counter };
        // That of a parked hart does not go on.
        let own_steps = if hart.id == self.hart.id {
            self.steps
        } else {
            0
        };
        let completed = own_steps.wrapping_add(c.instret);
        if !self.supervisor && matches!(csr, 0x100..=0x1ff | 0x302 | 0x303) {
            return None;
        }
        if !self.float && matches!(csr, 0x001..=0x003) {
            return None;
        }
        // SD, the highest bit, says that something is to be saved.
        let dirty = u64::from(c.mstatus & FS == FS) << (self.bits() - 1);
        Some(match csr {
            0x001 => c.fcsr & 0x1f,
            0x002 => c.fcsr >> 5,
            FCSR => c.fcsr,

            0x300 if rv32 => c.mstatus | dirty,
            0x300 => c.mstatus | dirty | UXL | if self.supervisor { SXL } else { 0 },
            0x310 if rv32 => 0,
            0x301 => {
                let mut extensions = 1 << 20 | 1 << 12 | 1 << 8 | 1; // U, M, I, A
                extensions |= u64::from(self.compressed) << 2 | u64::from(self.supervisor) << 18;
                extensions |= if self.float { 1 << 5 | 1 << 3 } else { 0 }; // F and D
                extensions | if rv32 { 1 << 30 } else { 2 << 62 }
            }
            0x302 => c.medeleg,
            0x303 => c.mideleg,
            0x304 => c.mie,
            0x305 => c.mtvec,
            0x306 => c.mcounteren,
            0x30a => low(c.menvcfg),
            0x31a if rv32 => c.menvcfg >> 32,
            0x340 => c.mscratch,
            0x341 => c.mepc,
            0x342 => c.mcause,
            0x343 => c.mtval,
            MIP => self.pending(hart),

            0x100 if rv32 => c.mstatus & SSTATUS | dirty,
            0x100 => c.mstatus & SSTATUS | dirty | UXL,
            0x104 => c.mie & c.mideleg,
            0x105 => c.stvec,
            0x106 => c.scounteren,
            0x10a => c.senvcfg,
            0x140 => c.sscratch,
            0x141 => c.sepc,
            0x142 => c.scause,
            0x143 => c.stval,
            SIP => self.pending(hart) & c.mideleg,
            0x14d => low(c.stimecmp),
            0x15d if rv32 => c.stimecmp >> 32,
            SATP => c.satp,

            0x3a0..=0x3af => c.pmp.config(csr - 0x3a0, rv32)?,
            0x3b0..=0x3ef => c.pmp.address(csr - 0x3b0)?,

            0xb00 | 0xc00 => low(self.steps.wrapping_add(c.cycle)),
            0xb02 | 0xc02 => low(completed),
            0xc01 => low(self.time()),
            0xb80 | 0xc80 if rv32 => self.steps.wrapping_add(c.cycle) >> 32,
            0xb82 | 0xc82 if rv32 => completed >> 32,
            0xc81 if rv32 => self.time() >> 32,
            // Event counters and their selectors count nothing.
            0x320 | 0x323..=0x33f | 0xb03..=0xb1f => 0,
            0xb83..=0xb9f if rv32 => 0,
            0xf14 => hart.id.into(),
            // Vendor, architecture, implementation and configuration.
            0xf11..=0xf15 => 0,
            // The selected debug trigger, which is of type 0: there is none.
            0x7a0..=0x7a3 => 0,
            // TINFO: only type 0.
            0x7a4 => 1,
            _ => return None,
        })
    }

    /// Whether code at the current level may use a CSR, if there is one.
    pub(super) fn may_access(&self, csr: u16, writes: bool) -> bool {
        let c = &self.hart.csrs;
        let level = self.hart.privilege;
        let read_only = csr >> 10 == 3;
        if u16::from(level) < csr >> 8 & 3 || read_only && writes {
            return false;
        }
        if matches!(csr, 0x001..=0x003) && c.mstatus & FS == 0 {
            return false;
        }
        if level == MACHINE {
            return true;
        }
        match csr {
            // Each level sees the counters that the levels above share.
            0xc00..=0xc9f => {
                let shared = match (level, self.supervisor) {
                    (USER, true) => c.mcounteren & c.scounteren,
                    _ => c.mcounteren,
                };
                shared >> (csr & 0x1f) & 1 == 1
            }
            SATP => c.mstatus & TVM == 0,
            0x14d | 0x15d => c.menvcfg & STCE != 0 && c.mcounteren & TM != 0,
            _ => true,
        }
    }

    /// Writes a CSR; bits it does not have are dropped. False if this hart
    /// does not have it.
    pub(super) fn set_csr(&mut self, csr: u16, value: u64) -> bool {
        self.set_csr_at(self.steps, csr, value)
    }

    /// As [`set_csr`](Self::set_csr), for a counter to have the value at the
    /// position `next`.
    pub(super) fn set_csr_at(&mut self, next: u64, csr: u16, value: u64) -> bool {
        if self.csr(&self.hart, csr).is_none() {
            return false;
        }
        let value = self.narrow(value);
        let rv32 = self.xlen == Xlen::Rv32;
        let supervisor = self.supervisor;
        let without_float = if self.float { 0 } else { FS };
        let interrupts = self.interrupts();
        // A write takes the place of the count of the writing instruction, for
        // the half that is not written too.
        let now = self.steps;
        let before = self.hart.csrs.mstatus;
        let set_low = |old: u64| {
            if rv32 {
                old >> 32 << 32 | value & 0xffff_ffff
            } else {
                value
            }
        };
        let set_high = |old: u64| old & 0xffff_ffff | value << 32;
        let replace = |old: u64, mask: u64| old & !mask | value & mask;
        let instruction = if self.compressed { !1 } else { !3 };
        // Direct or vectored; the other modes are reserved.
        let vector = value & !2;
        let c = &mut self.hart.csrs;
        match csr {
            MSTATUS => {
                let mut kept = MIE | MPIE | MPRV | TW;
                if supervisor {
                    kept |= SSTATUS | TVM | TSR;
                }
                kept = (kept | FS) & !without_float;
                // Only levels that exist can be stored.
                let level = ((value & MPP) >> 11) as u8;
                if level == USER || level == MACHINE || level == SUPERVISOR && supervisor {
                    kept |= MPP;
                }
                c.mstatus = replace(c.mstatus, kept);
            }
            0x100 => c.mstatus = replace(c.mstatus, SSTATUS & !without_float),
            0x001 => c.fcsr = replace(c.fcsr, 0x1f),
            0x002 => c.fcsr = c.fcsr & 0x1f | (value & 7) << 5,
            FCSR => c.fcsr = value & 0xff,
            0x302 => c.medeleg = value & EXCEPTIONS,
            0x303 => c.mideleg = value & DELEGATED,
            0x304 => c.mie = value & interrupts,
            0x104 => c.mie = replace(c.mie, c.mideleg),
            MIP | SIP => {
                let mut writable = if supervisor { DELEGATED } else { 0 };
                if c.supervisor_timer().is_some() {
                    writable &= !STI;
                }
                if csr == SIP {
                    writable &= SSI & c.mideleg;
                }
                c.mip = replace(c.mip, writable);
                self.hart.injected &= value | !writable;
            }
            0x305 => c.mtvec = vector,
            0x105 => c.stvec = vector,
            0x306 => c.mcounteren = value & 7,
            0x106 => c.scounteren = value & 7,
            0x340 => c.mscratch = value,
            0x140 => c.sscratch = value,
            MEPC => c.mepc = value & instruction,
            SEPC => c.sepc = value & instruction,
            MCAUSE => c.mcause = value,
            SCAUSE => c.scause = value,
            MTVAL => c.mtval = value,
            STVAL => c.stval = value,
            0x30a | 0x31a => {
                let wanted = if csr == 0x30a {
                    set_low(c.menvcfg)
                } else {
                    set_high(c.menvcfg)
                };
                c.menvcfg = wanted & (FIOM | if supervisor { STCE | ADUE } else { 0 });
            }
            0x10a => c.senvcfg = value & FIOM,
            0x14d => c.stimecmp = set_low(c.stimecmp),
            0x15d => c.stimecmp = set_high(c.stimecmp),
            // A mode that does not exist makes the whole write do nothing.
            SATP if rv32 || matches!(value >> 60, 0 | 8) => c.satp = value,
            0x3a0..=0x3af => c.pmp.set_config(csr - 0x3a0, value, rv32),
            0x3b0..=0x3ef => c.pmp.set_address(csr - 0x3b0, value, rv32),
            0xb00 => c.cycle = set_low(now.wrapping_add(c.cycle)).wrapping_sub(next),
            0xb02 => c.instret = set_low(now.wrapping_add(c.instret)).wrapping_sub(next),
            0xb80 => c.cycle = set_high(now.wrapping_add(c.cycle)).wrapping_sub(next),
            0xb82 => c.instret = set_high(now.wrapping_add(c.instret)).wrapping_sub(next),
            _ => {}
        }
        match csr {
            0x3a0..=0x3ef => self.protection_changed(),
            SATP => self.caches.forget_mode(),
            // Kernels switch interrupts all the time, which addresses do not
            // depend on.
            MSTATUS | 0x100 if (before ^ self.hart.csrs.mstatus) & MODE_BITS != 0 => {
                self.caches.forget_mode();
            }
            _ => {}
        }
        self.reconsider_interrupts();
        true
    }
}

/// Names of the registers that are not part of a numbered family.
#[rustfmt::skip]
const NAMES: &[(u16, &str)] = &[
    (0x001, "fflags"), (0x002, "frm"), (0x003, "fcsr"),
    (0xc00, "cycle"), (0xc01, "time"), (0xc02, "instret"),
    (0xc80, "cycleh"), (0xc81, "timeh"), (0xc82, "instreth"),
    (0x100, "sstatus"), (0x104, "sie"), (0x105, "stvec"), (0x106, "scounteren"),
    (0x10a, "senvcfg"), (0x120, "scountinhibit"), (0x140, "sscratch"), (0x141, "sepc"),
    (0x142, "scause"), (0x143, "stval"), (0x144, "sip"), (0x14d, "stimecmp"),
    (0x15d, "stimecmph"), (0x180, "satp"), (0x5a8, "scontext"), (0xda0, "scountovf"),
    (0xf11, "mvendorid"), (0xf12, "marchid"), (0xf13, "mimpid"), (0xf14, "mhartid"),
    (0xf15, "mconfigptr"),
    (0x300, "mstatus"), (0x301, "misa"), (0x302, "medeleg"), (0x303, "mideleg"),
    (0x304, "mie"), (0x305, "mtvec"), (0x306, "mcounteren"), (0x310, "mstatush"),
    (0x312, "medelegh"), (0x320, "mcountinhibit"), (0x340, "mscratch"), (0x341, "mepc"),
    (0x342, "mcause"), (0x343, "mtval"), (0x344, "mip"), (0x34a, "mtinst"), (0x34b, "mtval2"),
    (0x30a, "menvcfg"), (0x31a, "menvcfgh"), (0x747, "mseccfg"), (0x757, "mseccfgh"),
    (0xb00, "mcycle"), (0xb02, "minstret"), (0xb80, "mcycleh"), (0xb82, "minstreth"),
    (0x7a0, "tselect"), (0x7a1, "tdata1"), (0x7a2, "tdata2"), (0x7a3, "tdata3"),
    (0x7a4, "tinfo"), (0x7a5, "tcontrol"), (0x7a8, "mcontext"), (0x7aa, "mscontext"),
    (0x7b0, "dcsr"), (0x7b1, "dpc"), (0x7b2, "dscratch0"), (0x7b3, "dscratch1"),
];

/// First register, first index, how many, and the text around the index.
const FAMILIES: &[(u16, u16, u16, &str, &str)] = &[
    (0x3a0, 0, 16, "pmpcfg", ""),
    (0x3b0, 0, 64, "pmpaddr", ""),
    (0xc03, 3, 29, "hpmcounter", ""),
    (0xc83, 3, 29, "hpmcounter", "h"),
    (0xb03, 3, 29, "mhpmcounter", ""),
    (0xb83, 3, 29, "mhpmcounter", "h"),
    (0x323, 3, 29, "mhpmevent", ""),
    (0x723, 3, 29, "mhpmevent", "h"),
];

/// The name the ISA manual gives a CSR, whether or not a machine has it.
pub fn csr_name(csr: u16) -> Option<String> {
    if let Some((_, name)) = NAMES.iter().find(|(number, _)| *number == csr) {
        return Some((*name).into());
    }
    let within = |f: &&(u16, u16, u16, _, _)| (f.0..f.0 + f.2).contains(&csr);
    let (first, index, _, before, after) = FAMILIES.iter().find(within)?;
    Some(format!("{before}{}{after}", csr - first + index))
}

/// The CSR with this name.
pub fn csr_number(name: &str) -> Option<u16> {
    let numbers = 0..0x1000;
    let single = NAMES.iter().find(|(_, known)| *known == name);
    single.map(|(number, _)| *number).or_else(|| {
        numbers
            .into_iter()
            .find(|&n| csr_name(n).as_deref() == Some(name))
    })
}
