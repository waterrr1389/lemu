//! Machines and steps as JSON. Addresses and values are hexadecimal strings,
//! since JSON numbers lose the low bits of large ones; counts are numbers.

use crate::{
    debug::{
        describe,
        session::{Done, Subject, Writer},
    },
    load::Target,
};
use lemu::{
    Access, AccessKind, Idle, Location, OnHart, Scope, WrittenBy,
    history::{Comparison, Difference},
};
use serde_json::{Map, Value, json};

/// Longest output that is passed on whole, in characters.
const OUTPUT: usize = 4000;

pub fn hex(value: u64) -> Value {
    format!("{value:#x}").into()
}

pub fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let all = group
            .iter()
            .fold(0, |all, byte| all << 8 | u32::from(*byte));
        let all = all << (8 * (3 - group.len()));
        for place in 0..4 {
            text.push(if place <= group.len() {
                DIGITS[(all >> (18 - 6 * place) & 63) as usize].into()
            } else {
                '='
            });
        }
    }
    text
}

/// Where a machine is.
pub fn here<C: Target>(subject: &Subject<C>) -> Map<String, Value> {
    let machine = subject.machine();
    let mut here = Map::new();
    here.insert("machine".into(), subject.name.clone().into());
    here.insert("position".into(), subject.timeline.position().into());
    if subject.timeline.is_past() {
        here.insert("end".into(), subject.timeline.end().into());
    }
    of_hart(&mut here, machine);
    here.extend(place(machine.pc(), &subject.scope()));
    let next = describe::instruction(machine, machine.pc(), &subject.scope());
    here.insert("next".into(), next.map(|instruction| instruction.2).into());
    here
}

/// Says which hart it is, if there are several.
fn of_hart<C: Target>(to: &mut Map<String, Value>, machine: OnHart<C>) {
    if machine.harts() > 1 {
        to.insert("hart".into(), machine.hart().into());
    }
}

/// Where each hart of a machine is.
pub fn harts<C: Target>(subject: &Subject<C>) -> Value {
    let computer = subject.machine().computer();
    let harts = (0..computer.harts()).map(|hart| {
        let machine = OnHart::new(computer, hart);
        let mut here = Map::new();
        of_hart(&mut here, machine);
        here.extend(place(machine.pc(), &machine.scope(subject.symbols())));
        let idle = computer.idle_of(hart);
        here.insert(
            "steps_next".into(),
            (hart == computer.hart() && idle.is_none()).into(),
        );
        let state = idle.map(|idle| match idle {
            Idle::Interrupt => "asleep",
            Idle::Event => "waits_for_event",
            Idle::Off => "off",
        });
        if let Some(state) = state {
            here.insert(state.into(), true.into());
        }
        Value::Object(here)
    });
    harts.collect::<Vec<_>>().into()
}

fn place<C: Target>(pc: u64, symbols: &Scope<C>) -> Map<String, Value> {
    let mut place = Map::new();
    place.insert("pc".into(), hex(pc));
    if let Some(label) = symbols.label(pc) {
        place.insert("in".into(), label.into());
    }
    place
}

/// Adds output, if there is any; of a long one the end.
pub fn output(to: &mut Map<String, Value>, output: &[u8]) {
    if output.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(output);
    let characters = text.chars().count();
    let tail: String = text
        .chars()
        .skip(characters.saturating_sub(OUTPUT))
        .collect();
    if characters > OUTPUT {
        to.insert("output_left_out".into(), (characters - OUTPUT).into());
    }
    to.insert("output".into(), tail.into());
}

fn access<C: Target>(access: &Access, symbols: &Scope<C>) -> Value {
    let what = match access.kind {
        AccessKind::Load => "read",
        AccessKind::Store => "wrote",
        AccessKind::PageTable => "wrote_page_table",
        AccessKind::Transfer => "device_wrote_memory",
        AccessKind::DeviceLoad => "read_device",
        AccessKind::DeviceStore => "wrote_device",
        AccessKind::Input => "input",
        AccessKind::Output => "printed",
    };
    // What is printed without a device has no address.
    if access.size == 0 {
        return json!({what: hex(access.value)});
    }
    let mut result =
        json!({what: hex(access.value), "address": hex(access.virt), "size": access.size});
    if access.virt != access.addr {
        result["physical"] = hex(access.addr);
    }
    if symbols.object_at(access.virt).is_some() {
        result["in"] = symbols.label(access.virt).into();
    }
    result
}

/// A step and everything it did.
pub fn step<C: Target>(subject: &Subject<C>, done: &Done<C>) -> Value {
    let (step, machine) = (&done.step, done.machine());
    let symbols = machine.scope(subject.symbols());
    let mut result = Map::new();
    result.insert("position".into(), done.position.into());
    of_hart(&mut result, machine);
    result.extend(place(step.pc, &symbols));
    if let Some((raw, _)) = step.inst {
        let label = |to| symbols.label(to);
        let text = machine.disassemble(raw, step.pc, label);
        result.insert("instruction".into(), text.to_string().into());
    }
    let values = |values: Vec<(String, u64)>| -> Value {
        let values = values.into_iter().map(|(name, value)| (name, hex(value)));
        Value::Object(values.collect())
    };
    if !step.registers.is_empty() {
        let written = step.registers.iter().map(|(register, value)| {
            let name = machine.isa().registers[usize::from(*register)];
            let value = describe::held(*register, *value, machine);
            (name.into(), value.into())
        });
        result.insert("registers".into(), Value::Object(written.collect()));
    }
    let accesses = describe::other_accesses(step).map(|a| access(a, &symbols));
    let accesses: Vec<_> = accesses.collect();
    if !accesses.is_empty() {
        result.insert("memory".into(), accesses.into());
    }
    if !step.disk.is_empty() {
        let moved = step.disk.iter().map(|moved| {
            json!({
                "to_disk": moved.to_disk,
                "offset": hex(moved.offset),
                "physical": hex(moved.addr),
                "size": moved.len,
            })
        });
        result.insert("disk".into(), moved.collect::<Vec<_>>().into());
    }
    if !step.controls.is_empty() {
        let written = step.controls.iter().map(|(number, value)| {
            let location = Location::Control {
                hart: step.hart,
                index: *number,
            };
            (
                describe::location(location, None, machine, &symbols),
                *value,
            )
        });
        result.insert("csrs".into(), values(written.collect()));
    }
    if let Some(trap) = step.trap {
        let text = if trap.interrupt {
            format!("interrupt {}", trap.cause)
        } else {
            C::fault(trap).to_string()
        };
        result.insert("trap".into(), text.into());
        result.insert("continues_at".into(), hex(step.next));
    }
    if let Some((hart, pc)) = step.started {
        let mut started = Map::new();
        started.insert("hart".into(), hart.into());
        started.extend(place(pc, &symbols));
        result.insert("started".into(), started.into());
    }
    result.into()
}

pub fn writer<C: Target>(subject: &Subject<C>, writer: &Writer<C>) -> Value {
    match (writer.write, &writer.done) {
        (WrittenBy::Step(_), Some(done)) => json!({"step": step(subject, done)}),
        (WrittenBy::Step(position), None) => json!({"step": {"position": position}}),
        (WrittenBy::Edit(position), _) => json!({"changed_by_hand_at": position}),
        (WrittenBy::Initial | WrittenBy::Earlier, _) => {
            json!({"never": "it has had this value since the start of the recording"})
        }
    }
}

pub fn comparison<C: Target>(result: &Comparison, a: &Subject<C>, b: &Subject<C>) -> Value {
    let mut out = Map::new();
    out.insert("same".into(), result.end.equal.into());
    if result.end.equal {
        return out.into();
    }
    out.insert("same_until".into(), result.shared.into());
    let both = |position: u64| {
        let of = |subject: &Subject<C>| {
            let done = subject.step_at(position);
            (
                subject.name.clone(),
                done.map(|done| step(subject, &done)).into(),
            )
        };
        Value::Object([of(a), of(b)].into_iter().collect())
    };
    if let Some(position) = result.diverged {
        out.insert("first_step_with_another_effect".into(), both(position));
    }
    if let Some(position) = result.split.filter(|split| result.diverged != Some(*split)) {
        out.insert("last_step_on_the_same_path".into(), both(position));
    }
    out.insert("printed_the_same".into(), (!result.output).into());
    out.insert("at_the_ends".into(), difference(&result.end, a, b));
    out.into()
}

/// Pairs of values, in the order in which the machines were named.
fn difference<C: Target>(end: &Difference, a: &Subject<C>, b: &Subject<C>) -> Value {
    const MOST: usize = 32;
    let (machine, symbols) = (a.machine(), a.scope());
    let mut out = Map::new();
    out.insert("values_of".into(), json!([a.name, b.name]));
    if let Some((x, y)) = end.position {
        out.insert("position".into(), json!([x, y]));
    }
    for differs in &end.harts {
        let of = describe::of_hart(differs.hart, machine);
        if let Some((x, y)) = differs.pc {
            out.insert(format!("{of}pc"), json!([hex(x), hex(y)]));
        }
        for (index, x, y) in &differs.registers {
            let name = machine.isa().registers[usize::from(*index)];
            let held = |value| describe::held(*index, value, machine);
            out.insert(format!("{of}{name}"), json!([held(*x), held(*y)]));
        }
        for (index, x, y) in &differs.controls {
            let control = Location::Control {
                hart: differs.hart,
                index: *index,
            };
            let name = describe::location(control, None, machine, &symbols);
            out.insert(format!("{of}{name}"), json!([hex(*x), hex(*y)]));
        }
    }
    let ranges = end.memory.iter().take(MOST).map(|range| {
        // These are physical addresses.
        let same = machine.translate(range.start) == Some(range.start);
        let label = symbols.label(range.start).filter(|_| same);
        json!({"address": hex(range.start), "in": label, "size": range.end - range.start})
    });
    let ranges: Vec<_> = ranges.collect();
    if !ranges.is_empty() {
        out.insert("memory".into(), ranges.into());
    }
    if end.memory.len() > MOST {
        out.insert("more_ranges".into(), (end.memory.len() - MOST).into());
    }
    if let Some(what) = describe::elsewhere(end) {
        out.insert("elsewhere".into(), what.into());
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_is_padded() {
        // From RFC 4648.
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }
}
