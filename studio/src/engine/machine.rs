//! Questions a window asks a RISC-V machine.

use rvbranch::{
    Computer, Machine, Symbols,
    riscv::{self, Asm, Device},
};
use std::time::Duration;

/// An instruction in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub raw: u32,
    pub len: u8,
    pub asm: Asm,
}

/// Time inside the machine since it was made.
pub fn elapsed(machine: &Machine) -> Duration {
    Duration::from_nanos(machine.time().saturating_mul(100))
}

/// The value of the machine's clock after this time.
pub fn ticks(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos() / 100).unwrap_or(u64::MAX)
}

/// Whether typed characters go anywhere.
pub fn has_console(machine: &Machine) -> bool {
    let mut devices = machine.devices();
    devices.any(|(_, device)| matches!(device, Device::Uart(_)))
}

pub fn has_keyboard(machine: &Machine) -> bool {
    let mut devices = machine.devices();
    devices.any(|(_, device)| matches!(device, Device::Keyboard(_)))
}

/// Length of the instruction at `addr`, if there is memory.
pub fn instruction_len(machine: &Machine, addr: u64) -> Option<u8> {
    let mut first = [0; 2];
    machine
        .read(addr, &mut first)
        .then(|| if first[0] & 3 == 3 { 4 } else { 2 })
}

pub fn line(machine: &Machine, addr: u64, symbols: &Symbols) -> Option<Line> {
    let len = instruction_len(machine, addr)?;
    let mut bytes = [0; 4];
    if !machine.read(addr, &mut bytes[..usize::from(len)]) {
        return None;
    }
    let raw = u32::from_le_bytes(bytes);
    let asm = riscv::disassemble(raw, addr, machine.xlen(), |to| symbols.label(to));
    Some(Line { raw, len, asm })
}
