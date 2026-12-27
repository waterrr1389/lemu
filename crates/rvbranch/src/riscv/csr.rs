//! Control and status registers of a hart with machine and user mode.

use super::{Machine, Xlen};

pub(super) const MIE: u64 = 1 << 3;
pub(super) const MPIE: u64 = 1 << 7;
pub(super) const MPP: u64 = 3 << 11;
const MPRV: u64 = 1 << 17;
const TW: u64 = 1 << 21;

/// Numbers of the registers that a trap writes.
pub(super) const MSTATUS: u16 = 0x300;
pub(super) const MEPC: u16 = 0x341;
pub(super) const MCAUSE: u16 = 0x342;
pub(super) const MTVAL: u16 = 0x343;

/// Privilege levels.
pub(super) const USER: u8 = 0;
pub(super) const MACHINE: u8 = 3;

/// Software, timer and external interrupts of machine mode, as bits of `mip`.
pub(super) const MSI: u64 = 1 << 3;
pub(super) const MTI: u64 = 1 << 7;
pub(super) const MEI: u64 = 1 << 11;
/// Every interrupt that the hart has.
pub(super) const INTERRUPTS: u64 = MSI | MTI | MEI;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Csrs {
    pub mstatus: u64,
    pub mtvec: u64,
    pub mepc: u64,
    pub mcause: u64,
    pub mtval: u64,
    pub mie: u64,
    pub mscratch: u64,
    pub mcounteren: u64,
    /// `mcycle` less the step count.
    pub cycle: u64,
    /// `minstret` less the step count; steps that trap do not count.
    pub instret: u64,
}

impl Default for Csrs {
    fn default() -> Self {
        Self {
            mstatus: MPP,
            mtvec: 0,
            mepc: 0,
            mcause: 0,
            mtval: 0,
            mie: 0,
            mscratch: 0,
            mcounteren: 0,
            cycle: 0,
            instret: 0,
        }
    }
}

impl Machine {
    /// The value of a CSR, or `None` if this hart does not have it.
    pub fn csr(&self, csr: u16) -> Option<u64> {
        let c = &self.csrs;
        let rv32 = self.xlen == Xlen::Rv32;
        let low = |counter: u64| if rv32 { counter & 0xffff_ffff } else { counter };
        Some(match csr {
            0x300 if rv32 => c.mstatus,
            // UXL: user mode is 64 bits wide too.
            0x300 => c.mstatus | 2 << 32,
            0x310 if rv32 => 0,
            // I, M, A, C and U.
            0x301 => {
                let extensions = 1 << 20 | 1 << 12 | 1 << 8 | u64::from(self.compressed) << 2 | 1;
                extensions | if rv32 { 1 << 30 } else { 2 << 62 }
            }
            0x304 => c.mie,
            0x305 => c.mtvec,
            0x306 => c.mcounteren,
            0x340 => c.mscratch,
            0x341 => c.mepc,
            0x342 => c.mcause,
            0x343 => c.mtval,
            0x344 => self.pending(),
            0xb00 | 0xc00 => low(self.steps.wrapping_add(c.cycle)),
            0xb02 | 0xc02 => low(self.steps.wrapping_add(c.instret)),
            0xc01 => low(self.time()),
            0xb80 | 0xc80 if rv32 => self.steps.wrapping_add(c.cycle) >> 32,
            0xb82 | 0xc82 if rv32 => self.steps.wrapping_add(c.instret) >> 32,
            0xc81 if rv32 => self.time() >> 32,
            // Event counters and their selectors count nothing.
            0x320 | 0x323..=0x33f | 0xb03..=0xb1f => 0,
            0xb83..=0xb9f if rv32 => 0,
            // Vendor, architecture, implementation, hart and configuration.
            0xf11..=0xf15 => 0,
            // No environment settings beyond the defaults.
            0x30a => 0,
            0x31a if rv32 => 0,
            _ => return None,
        })
    }

    /// Writes a CSR; bits it does not have are dropped. False if this hart
    /// does not have it.
    pub fn set_csr(&mut self, csr: u16, value: u64) -> bool {
        self.set_csr_at(self.steps, csr, value)
    }

    /// As [`set_csr`](Self::set_csr), for a counter to have the value at the
    /// position `next`.
    pub(super) fn set_csr_at(&mut self, next: u64, csr: u16, value: u64) -> bool {
        if self.csr(csr).is_none() {
            return false;
        }
        let value = self.narrow(value);
        let rv32 = self.xlen == Xlen::Rv32;
        // A write takes the place of the count of the writing instruction, for
        // the half that is not written too.
        let now = self.steps;
        let set_low = |offset: u64| {
            let new = if rv32 {
                now.wrapping_add(offset) >> 32 << 32 | value & 0xffff_ffff
            } else {
                value
            };
            new.wrapping_sub(next)
        };
        let set_high = |offset: u64| {
            let low = now.wrapping_add(offset) & 0xffff_ffff;
            (low | value << 32).wrapping_sub(next)
        };
        let instruction = if self.compressed { !1 } else { !3 };
        let c = &mut self.csrs;
        match csr {
            0x300 => {
                let mut kept = MIE | MPIE | MPRV | TW;
                // Only levels that exist can be stored.
                if matches!(value & MPP, 0 | MPP) {
                    kept |= MPP;
                }
                c.mstatus = c.mstatus & !kept | value & kept;
            }
            0x304 => c.mie = value & INTERRUPTS,
            // Direct or vectored; the other modes are reserved.
            0x305 => c.mtvec = value & !2,
            0x306 => c.mcounteren = value & 7,
            0x340 => c.mscratch = value,
            0x341 => c.mepc = value & instruction,
            0x342 => c.mcause = value,
            0x343 => c.mtval = value,
            0xb00 => c.cycle = set_low(c.cycle),
            0xb02 => c.instret = set_low(c.instret),
            0xb80 => c.cycle = set_high(c.cycle),
            0xb82 => c.instret = set_high(c.instret),
            _ => {}
        }
        self.changed();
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
