//! The interpreter as traces see it, with 64-bit addresses and values. Nothing
//! else in traces, programs and comparisons knows how wide it really is.

use crate::{BASE, INPUT, Machine, OUTPUT, SIZE};
use std::ops::Range;

#[derive(Clone)]
pub(crate) struct Backend(pub Machine);

pub(crate) const RESET: u64 = BASE as u64;
pub(crate) const RAM: Range<u64> = RESET..RESET + SIZE as u64;
pub(crate) const INPUT_PORT: u64 = INPUT as u64;
pub(crate) const OUTPUT_PORT: u64 = OUTPUT as u64;

/// Callers validate values against the target's word first.
fn narrow(value: u64) -> u32 {
    value.try_into().expect("value fits the machine's word")
}

impl Backend {
    pub fn load(file: &[u8]) -> Result<Self, String> {
        Machine::load(file).map(Self)
    }

    pub fn pc(&self) -> u64 {
        self.0.pc().into()
    }

    pub fn set_pc(&mut self, pc: u64) {
        self.0.set_pc(narrow(pc));
    }

    pub fn reg(&self, index: u8) -> u64 {
        self.0.registers()[usize::from(index)].into()
    }

    pub fn set_reg(&mut self, index: u8, value: u64) {
        self.0.set_register(index.into(), narrow(value));
    }

    /// Completes a restored machine: its position in the run, the character it
    /// just printed, and whether it halted there.
    pub fn set_progress(&mut self, steps: usize, output: Option<u8>, halted: bool) {
        self.0.steps = steps as u64;
        self.0.output = output;
        self.0.halted = halted;
    }

    pub fn halted(&self) -> bool {
        self.0.halted()
    }

    /// False if any byte is outside RAM.
    pub fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        u32::try_from(addr).is_ok_and(|addr| self.0.read(addr, buf).is_ok())
    }

    /// False, without any change, if any byte is outside RAM.
    pub fn write(&mut self, addr: u64, bytes: &[u8]) -> bool {
        u32::try_from(addr).is_ok_and(|addr| self.0.patch(addr, bytes).is_ok())
    }

    /// Executes one instruction. `input` is for a read of the input port.
    pub fn step(&mut self, input: Option<u64>) -> Result<(), String> {
        self.0
            .step_with(input.map(narrow))
            .map_err(|e| e.to_string())
    }

    /// Addresses of the bytes that differ.
    pub fn differing(&self, other: &Self) -> Vec<u64> {
        let diff = self.0.memory_diff(&other.0);
        diff.into_iter().map(|(addr, ..)| addr.into()).collect()
    }
}

impl PartialEq for Backend {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
