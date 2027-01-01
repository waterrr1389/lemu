//! The system registers: one table that tells what each is called, holds after
//! a reset, keeps of what is written, and who may use it.
//!
//! Numbers are op0, op1, CRn, CRm and op2 in 16 bits, as instructions have them.

use super::{machine::Core, paging};
use crate::device::TICKS_PER_SECOND;

const fn number(op0: u16, op1: u16, crn: u16, crm: u16, op2: u16) -> u16 {
    op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2
}

/// `PSTATE.IL`, which makes the next instruction an exception. The architecture
/// gives it no number, so it has one here that no instruction can name.
pub const IL: u16 = 0;
pub const SPSEL: u16 = number(3, 0, 4, 2, 0);
pub const CURRENT_EL: u16 = number(3, 0, 4, 2, 2);
pub const NZCV: u16 = number(3, 3, 4, 2, 0);
pub const DAIF: u16 = number(3, 3, 4, 2, 1);
pub const SP_EL0: u16 = number(3, 0, 4, 1, 0);
pub const SP_EL1: u16 = number(3, 4, 4, 1, 0);
pub const FPCR: u16 = number(3, 3, 4, 4, 0);
pub const FPSR: u16 = number(3, 3, 4, 4, 1);
pub const SCTLR: u16 = number(3, 0, 1, 0, 0);
const CPACR: u16 = number(3, 0, 1, 0, 2);
pub const TTBR0: u16 = number(3, 0, 2, 0, 0);
pub const TTBR1: u16 = number(3, 0, 2, 0, 1);
pub const TCR: u16 = number(3, 0, 2, 0, 2);
pub const PAR: u16 = number(3, 0, 7, 4, 0);
pub const MAIR: u16 = number(3, 0, 10, 2, 0);
pub const SPSR: u16 = number(3, 0, 4, 0, 0);
pub const ELR: u16 = number(3, 0, 4, 0, 1);
pub const ESR: u16 = number(3, 0, 5, 2, 0);
pub const FAR: u16 = number(3, 0, 6, 0, 0);
pub const VBAR: u16 = number(3, 0, 12, 0, 0);
const MIDR: u16 = number(3, 0, 0, 0, 0);
/// Which core this is.
const MPIDR: u16 = number(3, 0, 0, 0, 5);
/// What the processor has. Field GIC tells of the system registers of a GICv3.
pub const PFR0: u16 = number(3, 0, 0, 4, 0);
const DCZID: u16 = number(3, 3, 0, 0, 7);
pub const ISR: u16 = number(3, 0, 12, 1, 0);
// The CPU interface of a GICv3. No other register has a number between those of the
// second and of the last one.
pub const ICC_PMR: u16 = number(3, 0, 4, 6, 0);
pub const ICC_IAR0: u16 = number(3, 0, 12, 8, 0);
pub const ICC_EOIR0: u16 = number(3, 0, 12, 8, 1);
pub const ICC_HPPIR0: u16 = number(3, 0, 12, 8, 2);
pub const ICC_BPR0: u16 = number(3, 0, 12, 8, 3);
pub const ICC_AP0R0: u16 = number(3, 0, 12, 8, 4);
pub const ICC_AP1R0: u16 = number(3, 0, 12, 9, 0);
pub const ICC_DIR: u16 = number(3, 0, 12, 11, 1);
pub const ICC_RPR: u16 = number(3, 0, 12, 11, 3);
pub const ICC_SGI1R: u16 = number(3, 0, 12, 11, 5);
pub const ICC_ASGI1R: u16 = number(3, 0, 12, 11, 6);
pub const ICC_SGI0R: u16 = number(3, 0, 12, 11, 7);
pub const ICC_IAR1: u16 = number(3, 0, 12, 12, 0);
pub const ICC_EOIR1: u16 = number(3, 0, 12, 12, 1);
pub const ICC_HPPIR1: u16 = number(3, 0, 12, 12, 2);
pub const ICC_BPR1: u16 = number(3, 0, 12, 12, 3);
pub const ICC_CTLR: u16 = number(3, 0, 12, 12, 4);
pub const ICC_SRE: u16 = number(3, 0, 12, 12, 5);
pub const ICC_IGRPEN0: u16 = number(3, 0, 12, 12, 6);
pub const ICC_IGRPEN1: u16 = number(3, 0, 12, 12, 7);
/// Those of them that keep something.
pub const INTERFACE_STATE: [u16; 8] = [
    ICC_PMR,
    ICC_BPR0,
    ICC_AP0R0,
    ICC_AP1R0,
    ICC_BPR1,
    ICC_CTLR,
    ICC_IGRPEN0,
    ICC_IGRPEN1,
];
pub const CNTKCTL: u16 = number(3, 0, 14, 1, 0);
pub const CNTPCT: u16 = number(3, 3, 14, 0, 1);
pub const CNTVCT: u16 = number(3, 3, 14, 0, 2);
pub const CNTP_TVAL: u16 = number(3, 3, 14, 2, 0);
pub const CNTP_CTL: u16 = number(3, 3, 14, 2, 1);
pub const CNTP_CVAL: u16 = number(3, 3, 14, 2, 2);
pub const CNTV_TVAL: u16 = number(3, 3, 14, 3, 0);
pub const CNTV_CTL: u16 = number(3, 3, 14, 3, 1);
pub const CNTV_CVAL: u16 = number(3, 3, 14, 3, 2);

// Bits of SCTLR_EL1.
/// Addresses are translated.
pub const SCTLR_M: u64 = 1;
/// Data accesses have to be aligned.
pub const SCTLR_A: u64 = 1 << 1;
/// Data is cached.
pub const SCTLR_C: u64 = 1 << 2;
/// The stack pointer has to be aligned at EL1 where it is the base of an access.
pub const SCTLR_SA: u64 = 1 << 3;
/// The same at EL0.
pub const SCTLR_SA0: u64 = 1 << 4;
/// EL0 may use `DAIF`.
const SCTLR_UMA: u64 = 1 << 9;
/// EL0 may use `DC ZVA`.
const SCTLR_DZE: u64 = 1 << 14;
/// EL0 may read `CTR_EL0`.
const SCTLR_UCT: u64 = 1 << 15;
/// `WFI` may wait at EL0.
pub const SCTLR_NTWI: u64 = 1 << 16;
/// `WFE` may wait at EL0.
pub const SCTLR_NTWE: u64 = 1 << 18;
/// What can be written cannot be executed.
pub const SCTLR_WXN: u64 = 1 << 19;
/// EL0 may maintain caches by address.
const SCTLR_UCI: u64 = 1 << 26;
/// Bits that are 1 where the features that gave them a meaning are absent.
const SCTLR_ONES: u64 = 1 << 29 | 1 << 28 | 1 << 23 | 1 << 22 | 1 << 20 | 1 << 11 | 3 << 7;
/// The bits above and I.
const SCTLR_KEPT: u64 = SCTLR_M
    | SCTLR_A
    | SCTLR_C
    | SCTLR_SA
    | SCTLR_SA0
    | SCTLR_UMA
    | 1 << 12
    | SCTLR_DZE
    | SCTLR_UCT
    | SCTLR_NTWI
    | SCTLR_NTWE
    | SCTLR_WXN
    | SCTLR_UCI;

/// The bits of `FPCR` that have a meaning without optional features: AHP, DN, FZ and
/// RMode. No exception for floating point can be trapped, and there are no vectors of
/// AArch32 whose length could be told.
const FPCR_KEPT: u64 = 0x1f << 22;
/// The same for `FPSR`: QC, and what has happened, IDC, IXC, UFC, OFC, DZC and IOC.
const FPSR_KEPT: u64 = 1 << 27 | 1 << 7 | 0x1f;
/// ID_AA64PFR0_EL1.GIC: there are the system registers of a GICv3.
pub const PFR0_GIC: u64 = 1 << 24;

// Bits of CNTKCTL_EL1, which let EL0 use the physical and virtual counters and
// timers.
const EL0PCTEN: u64 = 1;
const EL0VCTEN: u64 = 1 << 1;
const EL0VTEN: u64 = 1 << 8;
const EL0PTEN: u64 = 1 << 9;

/// The interrupt masks D, A, I and F, as `DAIF` and `SPSR_EL1` have them.
pub const MASKS: u64 = 0xf << 6;
/// The one for IRQ, which is also where `ISR_EL1` tells of one.
pub const MASK_I: u64 = 1 << 7;
/// The same for FIQ.
pub const MASK_F: u64 = 1 << 6;
/// The flags N, Z, C and V, as `NZCV` and `SPSR_EL1` have them.
pub const FLAGS: u64 = 0xf << 28;
/// Where `PSTATE.IL` is in `SPSR_EL1`.
pub const SPSR_IL: u64 = 1 << 20;

/// What instructions at EL1 can do with a register.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Read and write.
    Both,
    Read,
    Write,
    /// Neither. It is only a place in the machine.
    None,
}

/// What instructions at EL0 can do with it. What they cannot is UNDEFINED.
#[derive(Clone, Copy, PartialEq, Eq)]
enum El0 {
    Nothing,
    Read,
    /// The same as at EL1.
    Same,
    /// The same as at EL1 if this bit of `SCTLR_EL1` is set. Otherwise the access
    /// is trapped.
    If(u64),
    /// Read, if one of these bits of `CNTKCTL_EL1` is set. Otherwise that is
    /// trapped.
    Counter(u64),
    /// The same as at EL1 if this bit of `CNTKCTL_EL1` is set. Otherwise the
    /// access is trapped.
    Timer(u64),
}

/// A row of the table.
pub struct Register {
    pub number: u16,
    pub name: &'static str,
    usage: Use,
    el0: El0,
    /// Its value after a reset, which also has the bits that never change.
    pub reset: u64,
    /// The bits that a write changes.
    pub kept: u64,
}

const fn row(
    (op0, op1, crn, crm, op2): (u16, u16, u16, u16, u16),
    name: &'static str,
    usage: Use,
    el0: El0,
    reset: u64,
    kept: u64,
) -> Register {
    Register {
        number: number(op0, op1, crn, crm, op2),
        name,
        usage,
        el0,
        reset,
        kept,
    }
}

/// Every system register of the machine, by number. Values that the
/// architecture leaves UNKNOWN after a reset are zero.
#[rustfmt::skip]
pub static TABLE: &[Register] = ROWS;

#[rustfmt::skip]
const ROWS: &[Register] = {
    use {El0::*, Use::{Both, Write}};
    const RO: Use = Use::Read;
    const ALL: u64 = u64::MAX;
    const LOW: u64 = 0xffff_ffff;
    // Type, linked breakpoint, SSC, HMC, BAS, PMC and E.
    const BREAKPOINT: u64 = 0x00ff_e1e7;
    // Mask, type, linked breakpoint, SSC, HMC, BAS, LSC, PAC and E.
    const WATCHPOINT: u64 = 0x1f1f_ffff;
    &[
        row((0, 0, 0, 0, 0),   "il", Use::None, Nothing, 0, 1),
        // Kernels touch these when they start. There is no self-hosted debug, so
        // breakpoints and watchpoints only keep what is written. What a breakpoint
        // compares depends on its type, so all bits of it are kept.
        row((2, 0, 0, 0, 4),   "dbgbvr0_el1", Both, Nothing, 0, ALL),
        row((2, 0, 0, 0, 5),   "dbgbcr0_el1", Both, Nothing, 0, BREAKPOINT),
        row((2, 0, 0, 0, 6),   "dbgwvr0_el1", Both, Nothing, 0, ALL << 2),
        row((2, 0, 0, 0, 7),   "dbgwcr0_el1", Both, Nothing, 0, WATCHPOINT),
        row((2, 0, 0, 1, 4),   "dbgbvr1_el1", Both, Nothing, 0, ALL),
        row((2, 0, 0, 1, 5),   "dbgbcr1_el1", Both, Nothing, 0, BREAKPOINT),
        row((2, 0, 0, 1, 6),   "dbgwvr1_el1", Both, Nothing, 0, ALL << 2),
        row((2, 0, 0, 1, 7),   "dbgwcr1_el1", Both, Nothing, 0, WATCHPOINT),
        row((2, 0, 0, 2, 2),   "mdscr_el1", Both, Nothing, 0, 0),
        row((2, 0, 1, 0, 4),   "oslar_el1", Write, Nothing, 0, 0),
        row((2, 0, 1, 1, 4),   "oslsr_el1", RO, Nothing, 0, 0),
        row((2, 0, 1, 3, 4),   "osdlr_el1", Both, Nothing, 0, 0),
        // Implementer 0 is for software, so that nobody takes this for a
        // processor whose errata need workarounds. The part is 1, revision r0p0.
        row((3, 0, 0, 0, 0),   "midr_el1", RO, Nothing, 0xf << 16 | 1 << 4, 0),
        row((3, 0, 0, 0, 5),   "mpidr_el1", RO, Nothing, 1 << 31, 0),
        row((3, 0, 0, 0, 6),   "revidr_el1", RO, Nothing, 0, 0),
        // EL0 and EL1 in AArch64 only. Floating point and Advanced SIMD are there,
        // without half precision. CSV2 and CSV3: there is no speculation that could
        // leak anything.
        row((3, 0, 0, 4, 0),   "id_aa64pfr0_el1", RO, Nothing, 1 << 60 | 1 << 56 | 0x11, 0),
        row((3, 0, 0, 4, 1),   "id_aa64pfr1_el1", RO, Nothing, 0, 0),
        // Two breakpoints and two watchpoints, the least number there can be, by the
        // debug architecture of Armv8.0.
        row((3, 0, 0, 5, 0),   "id_aa64dfr0_el1", RO, Nothing, 1 << 20 | 1 << 12 | 6, 0),
        // FEAT_LSE and FEAT_CRC32.
        row((3, 0, 0, 6, 0),   "id_aa64isar0_el1", RO, Nothing, 2 << 20 | 1 << 16, 0),
        row((3, 0, 0, 6, 1),   "id_aa64isar1_el1", RO, Nothing, 0, 0),
        row((3, 0, 0, 6, 2),   "id_aa64isar2_el1", RO, Nothing, 0, 0),
        // The 4 KiB granule only, 16 bits of ASID, 40 of physical addresses.
        row((3, 0, 0, 7, 0),   "id_aa64mmfr0_el1", RO, Nothing, 0xf << 24 | 2 << 4 | 2, 0),
        row((3, 0, 0, 7, 1),   "id_aa64mmfr1_el1", RO, Nothing, 0, 0),
        row((3, 0, 0, 7, 2),   "id_aa64mmfr2_el1", RO, Nothing, 0, 0),
        row((3, 0, 1, 0, 0),   "sctlr_el1", Both, Nothing, SCTLR_ONES, SCTLR_KEPT),
        row((3, 0, 1, 0, 1),   "actlr_el1", Both, Nothing, 0, 0),
        row((3, 0, 1, 0, 2),   "cpacr_el1", Both, Nothing, 0, 3 << 20),
        row((3, 0, 2, 0, 0),   "ttbr0_el1", Both, Nothing, 0, ALL << 1),
        row((3, 0, 2, 0, 1),   "ttbr1_el1", Both, Nothing, 0, ALL << 1),
        row((3, 0, 2, 0, 2),   "tcr_el1", Both, Nothing, 0, 0x77 << 32 | LOW & !(1 << 6)),
        row((3, 0, 4, 0, 0),   "spsr_el1", Both, Nothing, 0, FLAGS | 1 << 21 | SPSR_IL | MASKS | 0x1f),
        row((3, 0, 4, 0, 1),   "elr_el1", Both, Nothing, 0, ALL),
        row((3, 0, 4, 1, 0),   "sp_el0", Both, Nothing, 0, ALL),
        row((3, 0, 4, 2, 0),   "spsel", Both, Nothing, 1, 1),
        row((3, 0, 4, 2, 2),   "currentel", RO, Nothing, 1 << 2, 1 << 2),
        row((3, 0, 4, 6, 0),   "icc_pmr_el1", Both, Nothing, 0, 0xf8),
        row((3, 0, 5, 1, 0),   "afsr0_el1", Both, Nothing, 0, 0),
        row((3, 0, 5, 1, 1),   "afsr1_el1", Both, Nothing, 0, 0),
        row((3, 0, 5, 2, 0),   "esr_el1", Both, Nothing, 0, LOW),
        row((3, 0, 6, 0, 0),   "far_el1", Both, Nothing, 0, ALL),
        // What its bits mean depends on the lowest one, so all of them are kept.
        row((3, 0, 7, 4, 0),   "par_el1", Both, Nothing, 0, ALL),
        row((3, 0, 10, 2, 0),  "mair_el1", Both, Nothing, 0, ALL),
        row((3, 0, 10, 3, 0),  "amair_el1", Both, Nothing, 0, 0),
        row((3, 0, 12, 0, 0),  "vbar_el1", Both, Nothing, 0, ALL << 11),
        row((3, 0, 12, 1, 0),  "isr_el1", RO, Nothing, 0, 0),
        // The interrupt controller has the values of these and of `icc_pmr_el1`, also
        // those after a reset. A machine without a GICv3 does not have them at all.
        row((3, 0, 12, 8, 0),  "icc_iar0_el1", RO, Nothing, 0, 0),
        row((3, 0, 12, 8, 1),  "icc_eoir0_el1", Write, Nothing, 0, 0),
        row((3, 0, 12, 8, 2),  "icc_hppir0_el1", RO, Nothing, 0, 0),
        row((3, 0, 12, 8, 3),  "icc_bpr0_el1", Both, Nothing, 0, 7),
        row((3, 0, 12, 8, 4),  "icc_ap0r0_el1", Both, Nothing, 0, LOW),
        row((3, 0, 12, 9, 0),  "icc_ap1r0_el1", Both, Nothing, 0, LOW),
        row((3, 0, 12, 11, 1), "icc_dir_el1", Write, Nothing, 0, 0),
        row((3, 0, 12, 11, 3), "icc_rpr_el1", RO, Nothing, 0, 0),
        row((3, 0, 12, 11, 5), "icc_sgi1r_el1", Write, Nothing, 0, 0),
        row((3, 0, 12, 11, 6), "icc_asgi1r_el1", Write, Nothing, 0, 0),
        row((3, 0, 12, 11, 7), "icc_sgi0r_el1", Write, Nothing, 0, 0),
        row((3, 0, 12, 12, 0), "icc_iar1_el1", RO, Nothing, 0, 0),
        row((3, 0, 12, 12, 1), "icc_eoir1_el1", Write, Nothing, 0, 0),
        row((3, 0, 12, 12, 2), "icc_hppir1_el1", RO, Nothing, 0, 0),
        row((3, 0, 12, 12, 3), "icc_bpr1_el1", Both, Nothing, 0, 7),
        row((3, 0, 12, 12, 4), "icc_ctlr_el1", Both, Nothing, 0, 3),
        row((3, 0, 12, 12, 5), "icc_sre_el1", Both, Nothing, 0, 0),
        row((3, 0, 12, 12, 6), "icc_igrpen0_el1", Both, Nothing, 0, 1),
        row((3, 0, 12, 12, 7), "icc_igrpen1_el1", Both, Nothing, 0, 1),
        row((3, 0, 13, 0, 1),  "contextidr_el1", Both, Nothing, 0, LOW),
        row((3, 0, 13, 0, 4),  "tpidr_el1", Both, Nothing, 0, ALL),
        // The event stream ends the wait of a `WFE`.
        row((3, 0, 14, 1, 0),  "cntkctl_el1", Both, Nothing, 0, 0x3ff),
        // There are no caches, so there is nothing to select.
        row((3, 1, 0, 0, 0),   "ccsidr_el1", RO, Nothing, 0, 0),
        row((3, 1, 0, 0, 1),   "clidr_el1", RO, Nothing, 0, 0),
        row((3, 2, 0, 0, 0),   "csselr_el1", Both, Nothing, 0, 0xf),
        // New code needs no maintenance. Lines and granules have 64 bytes.
        row((3, 3, 0, 0, 1),   "ctr_el0", RO, If(SCTLR_UCT), 1 << 31 | 3 << 28 | 0x444 << 16 | 3 << 14 | 4, 0),
        row((3, 3, 0, 0, 7),   "dczid_el0", RO, Read, 4, 0),
        row((3, 3, 4, 2, 0),   "nzcv", Both, Same, 0, FLAGS),
        row((3, 3, 4, 2, 1),   "daif", Both, If(SCTLR_UMA), MASKS, MASKS),
        row((3, 3, 4, 4, 0),   "fpcr", Both, Same, 0, FPCR_KEPT),
        row((3, 3, 4, 4, 1),   "fpsr", Both, Same, 0, FPSR_KEPT),
        row((3, 3, 13, 0, 2),  "tpidr_el0", Both, Same, 0, ALL),
        row((3, 3, 13, 0, 3),  "tpidrro_el0", Both, Read, 0, ALL),
        // The counters and what is left of a timer follow from the clock.
        row((3, 3, 14, 0, 0),  "cntfrq_el0", Both, Counter(EL0PCTEN | EL0VCTEN), TICKS_PER_SECOND as u64, LOW),
        row((3, 3, 14, 0, 1),  "cntpct_el0", RO, Counter(EL0PCTEN), 0, 0),
        row((3, 3, 14, 0, 2),  "cntvct_el0", RO, Counter(EL0VCTEN), 0, 0),
        row((3, 3, 14, 2, 0),  "cntp_tval_el0", Both, Timer(EL0PTEN), 0, 0),
        row((3, 3, 14, 2, 1),  "cntp_ctl_el0", Both, Timer(EL0PTEN), 0, 3),
        row((3, 3, 14, 2, 2),  "cntp_cval_el0", Both, Timer(EL0PTEN), 0, ALL),
        row((3, 3, 14, 3, 0),  "cntv_tval_el0", Both, Timer(EL0VTEN), 0, 0),
        row((3, 3, 14, 3, 1),  "cntv_ctl_el0", Both, Timer(EL0VTEN), 0, 3),
        row((3, 3, 14, 3, 2),  "cntv_cval_el0", Both, Timer(EL0VTEN), 0, ALL),
        row((3, 4, 4, 1, 0),   "sp_el1", Use::None, Nothing, 0, ALL),
    ]
};

/// How many registers there are.
pub const COUNT: usize = ROWS.len();

/// The place in the table of a register that has to be there.
pub const fn place(number: u16) -> usize {
    let mut place = 0;
    while ROWS[place].number != number {
        place += 1;
    }
    place
}

/// The place in the table of a register, if there is one with this number.
pub fn find(number: u16) -> Option<usize> {
    TABLE.binary_search_by_key(&number, |row| row.number).ok()
}

/// Whether a register has a part in what addresses mean.
pub fn is_for_translation(number: u16) -> bool {
    matches!(number, SCTLR | TTBR0 | TTBR1 | TCR | MAIR)
}

/// Whether a register belongs to the CPU interface of a GICv3.
pub fn is_of_interface(number: u16) -> bool {
    let is_one = number == ICC_PMR || (ICC_IAR0..=ICC_IGRPEN1).contains(&number);
    is_one && find(number).is_some()
}

/// Whether a number is one that later versions of the architecture may give to
/// another identification register. Until then it reads as zero. The first
/// eight, next to `MIDR_EL1`, are no such numbers.
pub fn is_reserved(number: u16) -> bool {
    (MIDR + 8..MIDR + 64).contains(&number)
}

/// Why an instruction may not use a register or an operation.
pub enum Refusal {
    Undefined,
    /// EL1 has not allowed EL0 to.
    Trapped,
    /// It belongs to floating point and vectors, which are [off](has_vectors).
    NoVectors,
}

/// Whether the present exception level may use floating point and vectors, as
/// `CPACR_EL1.FPEN` says: `AArch64.CheckFPEnabled`.
pub fn has_vectors(core: &Core) -> bool {
    match core.control::<CPACR>() >> 20 & 3 {
        0b01 => core.el == 1,
        0b11 => true,
        _ => false,
    }
}

/// Lets EL0 do what one of these bits of a register, such as `SCTLR_EL1`, allows it.
fn allowed<const NUMBER: u16>(core: &Core, bits: u64) -> Result<(), Refusal> {
    if core.el == 0 && core.control::<NUMBER>() & bits == 0 {
        return Err(Refusal::Trapped);
    }
    Ok(())
}

/// Whether the present exception level may read or write a register. `has_interface`
/// tells whether the machine has the CPU interface of a GICv3. It is asked only for
/// those registers, because it takes a search.
pub fn check(
    core: &Core,
    number: u16,
    writes: bool,
    has_interface: impl FnOnce() -> bool,
) -> Result<(), Refusal> {
    let Some(place) = find(number) else {
        return match is_reserved(number) && core.el == 1 && !writes {
            true => Ok(()),
            false => Err(Refusal::Undefined),
        };
    };
    let row = &TABLE[place];
    let exists = match row.usage {
        Use::Both => true,
        Use::Read => !writes,
        Use::Write => writes,
        Use::None => false,
    };
    // The stack pointer in use has no other name.
    if !exists || number == SP_EL0 && core.spsel == 0 || is_of_interface(number) && !has_interface()
    {
        return Err(Refusal::Undefined);
    }
    if matches!(number, FPCR | FPSR) && !has_vectors(core) {
        return Err(Refusal::NoVectors);
    }
    match row.el0 {
        El0::If(bit) => allowed::<SCTLR>(core, bit),
        El0::Timer(bit) => allowed::<CNTKCTL>(core, bit),
        El0::Counter(bits) if !writes => allowed::<CNTKCTL>(core, bits),
        El0::Same => Ok(()),
        El0::Read if !writes => Ok(()),
        _ if core.el == 1 => Ok(()),
        _ => Err(Refusal::Undefined),
    }
}

/// The bits of a register that depend on who asks. Aff0 in `MPIDR_EL1` is the number
/// of the core, and DZP in `DCZID_EL0` says that `DC ZVA` is prohibited.
pub fn present(core: &Core, number: u16) -> u64 {
    match number {
        MPIDR => core.id.into(),
        DCZID if allowed::<SCTLR>(core, SCTLR_DZE).is_err() => 1 << 4,
        _ => 0,
    }
}

/// What an operation of `SYS` does.
pub enum Operation {
    /// Nothing: there are no caches, and translations are always as in memory.
    Nothing,
    /// Nothing but to translate its operand, for somebody who may load from there.
    Address,
    /// The same for somebody who may store there: the contents may get lost.
    Invalidate,
    /// Fills a block of 64 bytes with zeros.
    Zero,
    /// Translates its operand for an access from this exception level.
    Translate { el: u8, usage: paging::Use },
}

/// An operation of `SYS`, if the present exception level may use it.
pub fn operation(core: &Core, number: u16) -> Result<Operation, Refusal> {
    // op1, CRn, CRm and op2.
    let parts = (number >> 11, number >> 7 & 15, number >> 3 & 15, number & 7);
    let found = match parts {
        (0o13, 7, 4, 1) => (Operation::Zero, Some(SCTLR_DZE)),
        (0o13, 7, 5 | 10 | 11 | 14, 1) => (Operation::Address, Some(SCTLR_UCI)),
        // IC IALLUIS, IC IALLU, DC ISW, DC CSW, DC CISW
        (0o10, 7, 1 | 5, 0) | (0o10, 7, 6 | 10 | 14, 2) => (Operation::Nothing, None),
        // DC IVAC
        (0o10, 7, 6, 1) => (Operation::Invalidate, None),
        // AT S1E1R, S1E1W, S1E0R and S1E0W
        (0o10, 7, 8, op2 @ 0..=3) => {
            let el = if op2 < 2 { 1 } else { 0 };
            let usage = match op2 & 1 {
                0 => paging::Use::Load,
                _ => paging::Use::Store,
            };
            (Operation::Translate { el, usage }, None)
        }
        // TLBI for EL1
        (0o10, 8, 3 | 7, 0..=3 | 5 | 7) => (Operation::Nothing, None),
        _ => return Err(Refusal::Undefined),
    };
    match found {
        (operation, Some(bit)) => allowed::<SCTLR>(core, bit).map(|()| operation),
        (operation, None) if core.el == 1 => Ok(operation),
        _ => Err(Refusal::Undefined),
    }
}

/// The name of a register, if the machine has it.
pub fn name(number: u16) -> Option<&'static str> {
    find(number).map(|place| TABLE[place].name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_are_in_the_order_of_their_numbers() {
        assert!(TABLE.is_sorted_by(|a, b| a.number < b.number));
    }

    #[test]
    fn a_reset_changes_no_bit_that_is_fixed_at_another_value() {
        for row in TABLE {
            assert_eq!(
                find(row.number).map(|place| TABLE[place].name),
                Some(row.name)
            );
            // Kept bits begin at zero but for PSTATE, whose reset is defined, and
            // the frequency, which the firmware would have set.
            let defined =
                [SPSEL, CURRENT_EL, DAIF].contains(&row.number) || row.name == "cntfrq_el0";
            assert!(row.reset & row.kept == 0 || defined, "{}", row.name);
        }
    }
}
