//! Machines and steps in words.

use super::{memory, session::Subject};
use crate::{load, number::grouped};
use rvbranch::{
    Access, AccessKind, Computer, Location, Machine, Step, Stop, Symbols, Wait,
    history::{Comparison, Via},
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
    if !memory::read(machine, addr, &mut bytes[..2]) {
        return None;
    }
    let len = if bytes[0] & 3 == 3 { 4 } else { 2 };
    if len == 4 && !memory::read(machine, addr, &mut bytes) {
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
    let Access { value, size, .. } = access;
    let addr = access.virt;
    let text = match access.kind {
        AccessKind::Load => format!("read {value:#x} from {addr:#x}"),
        AccessKind::Store => format!("wrote {value:#x} to {addr:#x} ({})", bytes((*size).into())),
        AccessKind::Transfer => format!(
            "a device wrote {value:#x} to {addr:#x} ({})",
            bytes((*size).into())
        ),
        AccessKind::PageTable => format!(
            "marked the page table entry at {:#x}: {value:#x}",
            access.addr
        ),
        AccessKind::DeviceLoad => format!("read {value:#x} from the device at {addr:#x}"),
        AccessKind::DeviceStore => format!("wrote {value:#x} to the device at {addr:#x}"),
        AccessKind::Input => format!("got {value:#x} from outside at {addr:#x}"),
        AccessKind::Output => format!("printed {:?}", char::from(*value as u8)),
    };
    if access.virt == access.addr {
        text
    } else {
        format!("{text}, physical {:#x}", access.addr)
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

/// One line for a step: position, place, instruction and effects.
pub fn step(position: u64, step: &Step, machine: &Machine, symbols: &Symbols) -> String {
    let asm = step.inst.map_or(String::new(), |(raw, _)| {
        disassemble(raw, step.pc, machine.xlen(), |to| symbols.label(to)).to_string()
    });
    let place = place(step.pc, symbols);
    let effects = effects(step, machine);
    let line = format!("{position:>8}  {place:<34} {asm:<28} {effects}");
    line.trim_end().into()
}

pub fn location(location: Location, machine: &Machine, symbols: &Symbols) -> String {
    match location {
        Location::Register(index) => machine.isa().registers[usize::from(index)].into(),
        Location::Control(index) => {
            let controls = machine.controls();
            let name = controls.into_iter().find(|control| control.0 == index);
            name.map_or_else(
                || format!("control register {index:#x}"),
                |control| control.1,
            )
        }
        Location::Memory { addr, size } => {
            let bytes = bytes(size.into());
            // Names are for the addresses that the program uses.
            if machine.translate(addr) == Some(addr) {
                format!("{bytes} at {}", place(addr, symbols))
            } else {
                format!("{bytes} at physical {addr:#x}")
            }
        }
    }
}

/// How a value got to a place.
pub fn via(via: &Via, machine: &Machine, symbols: &Symbols) -> String {
    match via {
        Via::Copy => "copied from the next".into(),
        Via::Input { .. } => "came from outside".into(),
        Via::Device => "read from a device".into(),
        Via::Constant => "a constant in the program".into(),
        Via::Computed { sources, .. } => {
            let sources = sources.iter().map(|(place, value)| {
                format!("{} = {value:#x}", location(*place, machine, symbols))
            });
            let sources: Vec<_> = sources.collect();
            if sources.is_empty() {
                "computed".into()
            } else {
                format!("computed from {}", sources.join(", "))
            }
        }
        Via::Initial => "there from the start".into(),
        Via::Earlier => "older than what was looked at".into(),
        Via::Edited => "changed by hand".into(),
        Via::Machine => "changed by the machine itself".into(),
    }
}

/// Where two machines parted, and what differs at their ends.
pub fn comparison(result: &Comparison, (a, b): (&Subject, &Subject)) -> String {
    const MOST: usize = 16;
    let mut text = String::new();
    let mut say = |line: String| text += &(line + "\n");
    if result.end.equal {
        return format!("{} and {} are the same.", a.name, b.name);
    }
    match result.shared {
        Some(position) => say(format!("The same history up to {}.", grouped(position))),
        None => say("They differ from the start.".into()),
    }
    let step_of = |subject: &Subject, position: u64| {
        let step = subject.step_at(position)?;
        let line = self::step(position, &step, subject.machine(), subject.symbols());
        Some(format!("  {:<10} {line}", subject.name))
    };
    for (position, what) in [
        (result.diverged, "First step with another effect:"),
        (result.split, "Last step before they go different ways:"),
    ] {
        if let Some(position) = position {
            say(what.into());
            for subject in [a, b] {
                if let Some(line) = step_of(subject, position) {
                    say(line);
                }
            }
        }
    }
    if result.output {
        say("They printed different things.".into());
    }
    let end = &result.end;
    let (machine, symbols) = (a.machine(), a.symbols());
    say(format!("At their ends ({}, {}):", a.name, b.name));
    let pair = |(x, y): (u64, u64)| format!("{x:#x}, {y:#x}");
    if let Some((x, y)) = end.position {
        say(format!("  position: {}, {}", grouped(x), grouped(y)));
    }
    if let Some(values) = end.pc {
        say(format!("  pc: {}", pair(values)));
    }
    for (index, x, y) in &end.registers {
        let name = machine.isa().registers[usize::from(*index)];
        say(format!("  {name}: {}", pair((*x, *y))));
    }
    for (index, x, y) in &end.controls {
        let name = location(Location::Control(*index), machine, symbols);
        say(format!("  {name}: {}", pair((*x, *y))));
    }
    for range in end.memory.iter().take(MOST) {
        let size = range.end - range.start;
        say(format!(
            "  memory: {} at {}",
            bytes(size),
            place(range.start, symbols)
        ));
    }
    if end.memory.len() > MOST {
        let left = end.memory.len() - MOST;
        say(format!("  and {left} more ranges of memory"));
    }
    text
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
        Stop::Fault(trap) => {
            let board = load::board_for(trap);
            let hint = board.map(|board| format!("; the machine `{board}` has a device there"));
            format!(
                "{trap}, and there is no handler{}",
                hint.unwrap_or_default()
            )
        }
    }
}

fn bytes(count: u64) -> String {
    format!("{count} {}", if count == 1 { "byte" } else { "bytes" })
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
