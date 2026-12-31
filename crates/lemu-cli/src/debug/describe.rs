//! Machines and steps in words.

use super::{
    memory,
    session::{Done, Origins, Subject},
};
use crate::{
    load::{Hint, Target},
    number::grouped,
};
use lemu::{
    Access, AccessKind, DiskTransfer, Idle, Location, OnHart, Scope, Step, Stop, Symbols, Wait,
    history::{Comparison, Difference, Via},
};

/// An address with its name, if it has one.
pub fn place<C: Target>(addr: u64, symbols: &Scope<C>) -> String {
    match symbols.label(addr) {
        Some(label) => format!("{addr:#010x} <{label}>"),
        None => format!("{addr:#010x}"),
    }
}

/// First bytes, length and text of the instruction at an address. `None` where
/// there is no memory.
pub fn instruction<C: Target>(
    machine: OnHart<C>,
    addr: u64,
    symbols: &Scope<C>,
) -> Option<(u32, u8, String)> {
    let mut bytes = [0; 4];
    if !memory::read_code(machine, addr, &mut bytes[..2]) {
        return None;
    }
    let len = machine.instruction_len(u16::from_le_bytes([bytes[0], bytes[1]]));
    if len == 4 && !memory::read_code(machine, addr, &mut bytes) {
        return None;
    }
    let raw = u32::from_le_bytes(bytes);
    let asm = machine.disassemble(raw, addr, |to| symbols.label(to));
    Some((raw, len, asm.to_string()))
}

/// `0x80000010 <main+0x4>  addi sp, sp, -16`
pub fn line<C: Target>(machine: OnHart<C>, addr: u64, symbols: &Scope<C>) -> String {
    let text = instruction(machine, addr, symbols);
    let text = text.map_or("no memory here".into(), |instruction| instruction.2);
    format!("{:<34} {text}", place(addr, symbols))
}

/// An access, with the names for its address in the state that it was made in.
pub fn access<C: Target>(access: &Access, symbols: Option<&Scope<C>>) -> String {
    let Access { value, size, .. } = access;
    let label = symbols.and_then(|symbols| symbols.object_at(access.virt));
    let label = label.and_then(|_| symbols?.label(access.virt));
    let label = label.map_or(String::new(), |label| format!(" <{label}>"));
    let addr = format!("{:#x}{label}", access.virt);
    let text = match access.kind {
        AccessKind::Load => format!("read {value:#x} from {addr}"),
        AccessKind::Store => format!("wrote {value:#x} to {addr} ({})", bytes((*size).into())),
        AccessKind::Transfer => format!(
            "a device wrote {value:#x} to {addr} ({})",
            bytes((*size).into())
        ),
        AccessKind::PageTable => format!(
            "marked the page table entry at {:#x}: {value:#x}",
            access.addr
        ),
        AccessKind::DeviceLoad => format!("read {value:#x} from the device at {addr}"),
        AccessKind::DeviceStore => format!("wrote {value:#x} to the device at {addr}"),
        AccessKind::Input => format!("got {value:#x} from outside at {addr}"),
        AccessKind::Output => format!("printed {:?}", char::from(*value as u8)),
    };
    if access.virt == access.addr {
        text
    } else {
        format!("{text}, physical {:#x}", access.addr)
    }
}

/// The accesses of a step without those that its disk transfers consist of,
/// which may be hundreds.
pub fn other_accesses(step: &Step) -> impl Iterator<Item = &Access> {
    let of_disk = |access: &Access| {
        let mut moved = step.disk.iter().filter(|moved| !moved.to_disk);
        access.kind == AccessKind::Transfer
            && moved.any(|moved| access.addr.wrapping_sub(moved.addr) < moved.len)
    };
    step.accesses.iter().filter(move |access| !of_disk(access))
}

/// Whether a register is there for numbers of floating point.
pub fn is_number<C: Target>(register: u8, machine: OnHart<C>) -> bool {
    C::FLOATS_ARE_NUMBERS && machine.isa().is_float(register)
}

/// What a register holds: its bits, and for floating point the number.
pub fn held<C: Target>(register: u8, value: u64, machine: OnHart<C>) -> String {
    if is_number(register, machine) {
        format!("{value:#x} = {}", C::float_text(value))
    } else {
        format!("{value:#x}")
    }
}

/// What a step did: `a0 = 0x5, wrote 0x5 to 0x80000100 (4 bytes)`.
pub fn effects<C: Target>(step: &Step, machine: OnHart<C>, symbols: &Scope<C>) -> String {
    let isa = machine.isa();
    let controls = machine.controls();
    let name = |number: u16| {
        let found = controls.iter().find(|control| control.0 == number);
        found.map_or(format!("control register {number:#x}"), |c| c.1.clone())
    };
    let accesses = other_accesses(step);
    let mut parts: Vec<_> = accesses.map(|a| access(a, Some(symbols))).collect();
    for moved in &step.disk {
        let DiskTransfer {
            offset, addr, len, ..
        } = moved;
        let (size, addr) = (bytes(*len), format!("physical {addr:#x}"));
        parts.push(if moved.to_disk {
            format!("the disk got {size} at {offset:#x} from {addr}")
        } else {
            format!("the disk gave {size} at {offset:#x} to {addr}")
        });
    }
    for (number, value) in &step.controls {
        parts.push(format!("{} = {value:#x}", name(*number)));
    }
    for (index, value) in &step.registers {
        parts.push(format!(
            "{} = {}",
            isa.registers[usize::from(*index)],
            held(*index, *value, machine)
        ));
    }
    if let Some(trap) = step.trap {
        parts.push(if trap.interrupt {
            format!("interrupt {}", trap.cause)
        } else {
            C::fault(trap).to_string()
        });
    }
    if let Some((hart, pc)) = step.started {
        parts.push(format!("started hart {hart} at {}", place(pc, symbols)));
    }
    parts.join(", ")
}

/// One line for a step: position, place, instruction and effects.
pub fn step<C: Target>(done: &Done<C>, symbols: &Symbols) -> String {
    let Done { position, step, .. } = done;
    let machine = done.machine();
    let symbols = machine.scope(symbols);
    let asm = step.inst.map_or(String::new(), |(raw, _)| {
        let asm = machine.disassemble(raw, step.pc, |to| symbols.label(to));
        asm.to_string()
    });
    let place = place(step.pc, &symbols);
    let effects = effects(step, machine, &symbols);
    let hart = of_hart(machine.hart(), machine);
    let line = format!("{position:>8}  {hart}{place:<34} {asm:<28} {effects}");
    line.trim_end().into()
}

/// Where a value has been, the value, and how it got there, with the names of
/// the time.
pub fn origin<C: Target>(origin: &Origins<C>, subject: &Subject<C>) -> (String, String, String) {
    let hop = &origin.hop;
    let (machine, step) = match &origin.done {
        Some(done) => (done.machine(), Some(&done.step)),
        None => (subject.machine(), None),
    };
    let symbols = machine.scope(subject.symbols());
    (
        location(hop.location, step, machine, &symbols),
        held_at(hop.location, hop.value, machine),
        via(&hop.via, step, machine, &symbols),
    )
}

fn held_at<C: Target>(location: Location, value: u64, machine: OnHart<C>) -> String {
    match location {
        Location::Register {
            index: register, ..
        } => held(register, value, machine),
        _ => format!("{value:#x}"),
    }
}

/// The address by which a step used a place in memory.
fn used_as(step: &Step, addr: u64) -> Option<u64> {
    let mut accesses = step.accesses.iter();
    let access = accesses.find(|a| addr.wrapping_sub(a.addr) < a.size.into())?;
    Some(access.virt.wrapping_add(addr - access.addr))
}

/// A place by its name. Places in memory are physical ones; the address that the
/// program has for them is known if a `step` is given that used it.
pub fn location<C: Target>(
    location: Location,
    step: Option<&Step>,
    machine: OnHart<C>,
    symbols: &Scope<C>,
) -> String {
    match location {
        Location::Register { index, .. } => machine.isa().registers[usize::from(index)].into(),
        Location::Control { index, .. } => {
            let controls = machine.controls();
            let name = controls.into_iter().find(|control| control.0 == index);
            name.map_or_else(
                || format!("control register {index:#x}"),
                |control| control.1,
            )
        }
        Location::Memory { addr, size } => {
            let bytes = bytes(size.into());
            let same = || machine.translate(addr).filter(|to| *to == addr);
            match step.and_then(|step| used_as(step, addr)).or_else(same) {
                Some(addr) => format!("{bytes} at {}", place(addr, symbols)),
                None => format!("{bytes} at physical {addr:#x}"),
            }
        }
    }
}

/// How a value got to a place.
fn via<C: Target>(
    via: &Via,
    step: Option<&Step>,
    machine: OnHart<C>,
    symbols: &Scope<C>,
) -> String {
    match via {
        Via::Copy => "copied from the next".into(),
        Via::Input { .. } => "came from outside".into(),
        Via::Device => "read from a device".into(),
        Via::Constant => "a constant in the program".into(),
        Via::Computed { sources, .. } => {
            let sources = sources.iter().map(|(place, value)| {
                let value = held_at(*place, *value, machine);
                format!("{} = {value}", location(*place, step, machine, symbols))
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
pub fn comparison<C: Target>(result: &Comparison, (a, b): (&Subject<C>, &Subject<C>)) -> String {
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
    let step_of = |subject: &Subject<C>, position: u64| {
        let line = self::step(&subject.step_at(position)?, subject.symbols());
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
    let (machine, symbols) = (a.machine(), &a.scope());
    say(format!("At their ends ({}, {}):", a.name, b.name));
    let pair = |(x, y): (u64, u64)| format!("{x:#x}, {y:#x}");
    if let Some((x, y)) = end.position {
        say(format!("  position: {}, {}", grouped(x), grouped(y)));
    }
    for differs in &end.harts {
        let of = of_hart(differs.hart, machine);
        if let Some((x, y)) = differs.pc {
            let (x, y) = (place(x, symbols), place(y, &b.scope()));
            say(format!("  {of}pc: {x}, {y}"));
        }
        for (index, x, y) in &differs.registers {
            let name = machine.isa().registers[usize::from(*index)];
            let (x, y) = (held(*index, *x, machine), held(*index, *y, machine));
            say(format!("  {of}{name}: {x}, {y}"));
        }
        for (index, x, y) in &differs.controls {
            let control = Location::Control {
                hart: differs.hart,
                index: *index,
            };
            let name = location(control, None, machine, symbols);
            say(format!("  {of}{name}: {}", pair((*x, *y))));
        }
    }
    for range in end.memory.iter().take(MOST) {
        let size = range.end - range.start;
        say(format!(
            "  memory: {} at {}",
            bytes(size),
            physical(range.start, symbols, machine)
        ));
    }
    if end.memory.len() > MOST {
        let left = end.memory.len() - MOST;
        say(format!("  and {left} more ranges of memory"));
    }
    if let Some(what) = elsewhere(end) {
        say(format!("  {what}"));
    }
    text
}

/// Where two machines differ if it is in nothing that a [`Difference`] lists.
pub fn elsewhere(end: &Difference) -> Option<&'static str> {
    let listed = end.position.is_some() || !end.harts.is_empty() || !end.memory.is_empty();
    (!end.equal && !listed).then_some(
        "registers and memory are the same; what differs is in a device, an input that was \
         not read yet, or whose turn it is",
    )
}

/// What goes before the name of a register to tell whose it is, if there are
/// several harts.
pub fn of_hart<C: Target>(hart: u8, machine: OnHart<C>) -> String {
    match machine.harts() {
        1 => String::new(),
        _ => format!("hart {hart} "),
    }
}

/// A place in memory, with a name if the program uses the same address for it.
fn physical<C: Target>(addr: u64, symbols: &Scope<C>, machine: OnHart<C>) -> String {
    if machine.translate(addr) == Some(addr) {
        place(addr, symbols)
    } else {
        format!("physical {addr:#x}")
    }
}

/// Why a machine does not go on by itself.
pub fn stop<C: Target>(stop: &Stop<C::Trap>, machine: OnHart<C>) -> String {
    match stop {
        Stop::Met => "stopped".into(),
        Stop::Limit => "the step limit was reached".into(),
        Stop::Halted(code) => format!("the program ended with exit code {code}"),
        Stop::Waiting(Wait::Interrupt) if is_off(&*machine) => match machine.harts() {
            1 => "the program has turned the hart off".into(),
            _ => "the program has turned all harts off".into(),
        },
        Stop::Waiting(Wait::Interrupt) => "the program sleeps until an interrupt".into(),
        Stop::Waiting(Wait::Answer { addr, size }) => {
            format!("the program reads a number of {size} bytes from {addr:#x} and waits for it")
        }
        Stop::Fault(trap) => {
            let hint = match C::hint(trap, machine) {
                Some(Hint::Board { name, has }) => format!("; the machine `{name}` has {has}"),
                Some(Hint::Program(advice)) => format!("; {advice}"),
                None => String::new(),
            };
            format!("{trap}, and there is no handler{hint}")
        }
    }
}

fn bytes(count: u64) -> String {
    format!("{count} {}", if count == 1 { "byte" } else { "bytes" })
}

/// Why a hart makes no step while others do.
pub fn why_idle<C: Target>(machine: &C, hart: u8) -> &'static str {
    match machine.idle_of(hart) {
        Some(Idle::Interrupt) => "is asleep and waits for an interrupt",
        Some(Idle::Event) => "waits for an event from another hart",
        Some(Idle::Off) => "is off",
        None => "gets no turn",
    }
}

/// Whether all harts are off, so that nothing from outside lets the machine go on.
pub fn is_off<C: Target>(machine: &C) -> bool {
    (0..machine.harts()).all(|hart| machine.idle_of(hart) == Some(Idle::Off))
}

/// How many bits its registers and addresses have.
pub fn bits<C: Target>(machine: &C) -> u32 {
    u32::from(machine.isa().word) * 8
}

pub fn steps(count: u64) -> String {
    let unit = if count == 1 { "step" } else { "steps" };
    format!("{} {unit}", grouped(count))
}

/// A value of so many bits in the notations people look for.
pub fn value<C: Target>(value: u64, bits: u32, symbols: &Scope<C>) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::riscv::{Config, Machine};

    #[test]
    fn what_a_disk_moves_is_told_once() {
        let machine = Machine::new(Config::default()).unwrap();
        let machine = OnHart::next(&machine);
        let transfer = |addr| Access {
            addr,
            virt: addr,
            value: 1,
            size: 8,
            kind: AccessKind::Transfer,
        };
        let step = Step {
            // The last one tells the driver that the disk is done.
            accesses: vec![
                transfer(0x8000_1000),
                transfer(0x8000_1008),
                transfer(0x8000_2000),
            ],
            disk: vec![DiskTransfer {
                offset: 0x400,
                addr: 0x8000_1000,
                len: 16,
                to_disk: false,
            }],
            ..Step::default()
        };
        let symbols = Symbols::default();
        assert_eq!(
            effects(&step, machine, &machine.scope(&symbols)),
            "a device wrote 0x1 to 0x80002000 (8 bytes), \
             the disk gave 16 bytes at 0x400 to physical 0x80001000"
        );
    }
}
