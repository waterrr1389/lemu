//! Control and status registers of a hart with machine and user mode.

use super::{Machine, Xlen};

pub(super) const MIE: u64 = 1 << 3;
pub(super) const MPIE: u64 = 1 << 7;
pub(super) const MPP: u64 = 3 << 11;
const MPRV: u64 = 1 << 17;
const TW: u64 = 1 << 21;

/// Privilege levels.
pub(super) const USER: u8 = 0;
pub(super) const MACHINE: u8 = 3;

/// Software, timer and external interrupts of machine mode, as bits of `mip`.
pub(super) const MSI: u64 = 1 << 3;
pub(super) const MTI: u64 = 1 << 7;
pub(super) const MEI: u64 = 1 << 11;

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
        if self.csr(csr).is_none() {
            return false;
        }
        let rv32 = self.xlen == Xlen::Rv32;
        // During the writing instruction the count is one short of what the
        // next instruction reads.
        let next = self.steps + 1;
        let set_low = |offset: u64| {
            let old = next.wrapping_add(offset);
            let new = if rv32 {
                old >> 32 << 32 | value & 0xffff_ffff
            } else {
                value
            };
            new.wrapping_sub(next)
        };
        let set_high = |offset: u64| {
            let old = next.wrapping_add(offset);
            (old & 0xffff_ffff | value << 32).wrapping_sub(next)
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
            0x304 => c.mie = value & (MSI | MTI | MEI),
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
        self.reconsider_interrupts();
        true
    }
}
