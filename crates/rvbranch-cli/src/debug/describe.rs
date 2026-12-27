//! Machines and steps in words.

use crate::number::grouped;
use rvbranch::{
    Access, AccessKind, Computer, Machine, Step, Stop, Symbols, Wait,
    riscv::{Exception, disassemble},
};

/// An address with its name, if it has one.
pub fn place(addr: u64, symbols: &Symbols) -> String {
    match symbols.label(addr) {
        Some(label) => format!("{addr:#010x} <{label}>"),
        None => format!("{addr:#010x}"),
    }
}

/// First bytes, length and text of the instruction at an address. `None` where
/// there is no memory.
pub fn instruction(machine: &Machine, addr: u64, symbols: &Symbols) -> Option<(u32, u8, String)> {
    let mut bytes = [0; 4];
    if !machine.read(addr, &mut bytes[..2]) {
        return None;
    }
    let len = if bytes[0] & 3 == 3 { 4 } else { 2 };
    if len == 4 && !machine.read(addr, &mut bytes) {
        return None;
    }
    let raw = u32::from_le_bytes(bytes);
    let asm = disassemble(raw, addr, machine.xlen(), |to| symbols.label(to));
    Some((raw, len, asm.to_string()))
}

/// `0x80000010 <main+0x4>  addi sp, sp, -16`
pub fn line(machine: &Machine, addr: u64, symbols: &Symbols) -> String {
    let text = instruction(machine, addr, symbols);
    let text = text.map_or("no memory here".into(), |instruction| instruction.2);
    format!("{:<34} {text}", place(addr, symbols))
}

pub fn access(access: &Access) -> String {
    let Access {
        addr, value, size, ..
    } = access;
    match access.kind {
        AccessKind::Load => format!("read {value:#x} from {addr:#x}"),
        AccessKind::Store => format!("wrote {value:#x} to {addr:#x} ({size} bytes)"),
        AccessKind::DeviceLoad => format!("read {value:#x} from the device at {addr:#x}"),
        AccessKind::DeviceStore => format!("wrote {value:#x} to the device at {addr:#x}"),
        AccessKind::Input => format!("got {value:#x} from outside at {addr:#x}"),
        AccessKind::Output => format!("printed {:?}", char::from(*value as u8)),
    }
}

/// What a step did: `a0 = 0x5, wrote 0x5 to 0x80000100 (4 bytes)`.
pub fn effects(step: &Step, machine: &Machine) -> String {
    let isa = machine.isa();
    let controls = machine.controls();
    let name = |number: u16| {
        let found = controls.iter().find(|control| control.0 == number);
        found.map_or(format!("control register {number:#x}"), |c| c.1.clone())
    };
    let mut parts: Vec<_> = step.accesses.iter().map(access).collect();
    for (number, value) in &step.controls {
        parts.push(format!("{} = {value:#x}", name(*number)));
    }
    for (index, value) in &step.registers {
        parts.push(format!(
            "{} = {value:#x}",
            isa.registers[usize::from(*index)]
        ));
    }
    if let Some(trap) = step.trap {
        parts.push(if trap.interrupt {
            format!("interrupt {}", trap.cause)
        } else {
            Exception(trap).to_string()
        });
    }
    parts.join(", ")
}

/// Why a machine does not go on by itself.
pub fn stop(stop: &Stop<Exception>) -> String {
    match stop {
        Stop::Met => "stopped".into(),
        Stop::Limit => "the step limit was reached".into(),
        Stop::Halted(code) => format!("the program ended with exit code {code}"),
        Stop::Waiting(Wait::Interrupt) => "the program sleeps until an interrupt".into(),
        Stop::Waiting(Wait::Answer { addr, size }) => {
            format!("the program reads a number of {size} bytes from {addr:#x} and waits for it")
        }
        Stop::Fault(trap) => format!("{trap}, and there is no handler"),
    }
}

pub fn steps(count: u64) -> String {
    let unit = if count == 1 { "step" } else { "steps" };
    format!("{} {unit}", grouped(count))
}

/// A value in the notations people look for.
pub fn value(value: u64, machine: &Machine, symbols: &Symbols) -> String {
    let bits = machine.bits();
    let signed = (value << (64 - bits)) as i64 >> (64 - bits);
    let mut text = format!("{value:#x} = {value}");
    if signed < 0 {
        text += &format!(" = {signed}");
    }
    if let Ok(character @ b' '..=b'~') = u8::try_from(value) {
        text += &format!(" = {:?}", char::from(character));
    }
    if let Some(label) = symbols.label(value) {
        text += &format!(" <{label}>");
    }
    text
}
