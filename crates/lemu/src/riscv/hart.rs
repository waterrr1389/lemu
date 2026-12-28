//! What one hart has for itself, besides the memory and the devices that all
//! of them share.

use super::csr::{Csrs, MACHINE};

/// The state of a hart.
#[derive(Clone, PartialEq)]
pub(super) struct HartState {
    pub pc: u64,
    /// On RV32 the upper halves are zero.
    pub regs: [u64; 32],
    /// Narrower numbers have ones above them.
    pub floats: [u64; 32],
    pub privilege: u8,
    pub csrs: Csrs,
    /// What the last load-reserved has reserved. A trap ends it, so that no
    /// other context can use it by accident.
    pub reservation: Option<Reservation>,
    /// Interrupts sent from outside and not taken yet, as bits of `mip`.
    pub injected: u64,
    /// `WFI` has completed, and only something from outside can wake the hart.
    pub asleep: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Reservation {
    /// The address the program used.
    pub virt: u64,
    /// Where that is in RAM.
    pub place: usize,
    pub size: u8,
}

impl HartState {
    /// A hart at reset.
    pub fn new(pc: u64, csrs: Csrs) -> Self {
        Self {
            pc,
            regs: [0; 32],
            floats: [0; 32],
            privilege: MACHINE,
            csrs,
            reservation: None,
            injected: 0,
            asleep: false,
        }
    }

    /// `x0` to `x31`, and from 32 on the floating point registers. Panics if
    /// there is no such register.
    pub fn register(&self, index: u8) -> u64 {
        match index {
            0..32 => self.regs[usize::from(index)],
            _ => self.floats[usize::from(index - 32)],
        }
    }
}
