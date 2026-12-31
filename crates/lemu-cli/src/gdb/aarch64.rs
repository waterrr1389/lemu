//! The registers of AArch64 as GDB numbers and describes them.

use super::{
    registers::{Remote, begin, describe},
    server::signal,
};
use lemu::{
    Computer, Edit, OnHart,
    aarch64::{Exception, Machine},
};

/// `x0` to `x30`, and the stack pointer.
const REGISTERS: std::ops::Range<u32> = 0..32;
const STACK: u32 = 31;
const PC: u32 = 32;
/// PSTATE, where `SPSR_EL1` would have it. It is part of what GDB expects, under
/// the name that it has for 32 bits.
const CPSR: u32 = 33;
/// `V0` to `V31`, each of which is two registers here, the low half first.
const VECTORS: std::ops::Range<u32> = 34..66;
/// The state of floating point, of which GDB knows the lower 32 bits.
const FPSR: u32 = 66;
const FPCR: u32 = 67;
/// The system registers, by their places in [`Computer::controls`]. The numbers
/// before belong to registers for longer vectors in GDB.
const FIRST_CONTROL: u32 = 0x100;
/// Those that the packet for all registers has.
const GENERAL: std::ops::RangeInclusive<u32> = 0..=CPSR;

/// The registers that PSTATE is made of: where each begins there, and the bits
/// that it has, in its own place. The level comes before the choice of the stack
/// pointer, which EL0 does not have.
const STATE: [(&str, u32, u64); 5] = [
    ("currentel", 0, 0b11 << 2),
    ("spsel", 0, 1),
    ("daif", 0, 0xf << 6),
    ("nzcv", 0, 0xf << 28),
    ("il", 20, 1),
];
/// The names of its bits, and of the field for the level.
const STATE_FIELDS: [(&str, u32, u32); 11] = [
    ("SP", 0, 0),
    ("EL", 2, 3),
    ("F", 6, 6),
    ("I", 7, 7),
    ("A", 8, 8),
    ("D", 9, 9),
    ("IL", 20, 20),
    ("V", 28, 28),
    ("C", 29, 29),
    ("Z", 30, 30),
    ("N", 31, 31),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Register(u8),
    Pc,
    State,
    /// The number of the low half.
    Vector(u8),
    /// A system register of which there are 32 bits.
    Short(u16),
    Control(u16),
}

fn place(machine: OnHart<Machine>, number: u32) -> Option<Place> {
    match number {
        _ if REGISTERS.contains(&number) => Some(Place::Register(number as u8)),
        PC => Some(Place::Pc),
        CPSR => Some(Place::State),
        _ if VECTORS.contains(&number) => {
            let first = machine.isa().first_float;
            Some(Place::Vector(first + 2 * (number - VECTORS.start) as u8))
        }
        FPSR => Some(Place::Short(control(machine, "fpsr"))),
        FPCR => Some(Place::Short(control(machine, "fpcr"))),
        _ => {
            let index = number.checked_sub(FIRST_CONTROL)?;
            let controls = machine.controls();
            Some(Place::Control(controls.get(index as usize)?.0))
        }
    }
}

fn size(place: Place) -> usize {
    match place {
        Place::State | Place::Short(_) => 4,
        Place::Vector(_) => 16,
        _ => 8,
    }
}

/// The number of a system register that every machine has.
fn control(machine: OnHart<Machine>, name: &str) -> u16 {
    let controls = machine.controls();
    let found = controls.iter().find(|control| control.1 == name);
    found.expect("it is in the table").0
}

fn value(machine: OnHart<Machine>, place: Place) -> u128 {
    match place {
        Place::Register(register) => machine.register(register).into(),
        Place::Pc => machine.pc().into(),
        Place::Vector(low) => {
            let [low, high] = [low, low + 1].map(|half| u128::from(machine.register(half)));
            high << 64 | low
        }
        Place::Short(control) | Place::Control(control) => {
            machine.control(control).unwrap_or(0).into()
        }
        Place::State => STATE.iter().fold(0, |state, &(name, at, _)| {
            state | value(machine, Place::Control(control(machine, name))) << at
        }),
    }
}

fn read(machine: OnHart<Machine>, number: u32) -> Option<Vec<u8>> {
    let place = place(machine, number)?;
    Some(value(machine, place).to_le_bytes()[..size(place)].into())
}

fn write(machine: OnHart<Machine>, number: u32, bytes: &[u8]) -> Result<Vec<Edit>, String> {
    let place = place(machine, number).ok_or("there is no such register")?;
    if bytes.len() != size(place) {
        return Err("the value has another size than the register".into());
    }
    let mut wide = [0; 16];
    wide[..bytes.len()].copy_from_slice(bytes);
    let whole = u128::from_le_bytes(wide);
    if whole == self::value(machine, place) {
        return Ok(vec![]);
    }
    let value = whole as u64;
    let hart = machine.hart();
    let control = |index, value| Edit::Control { hart, index, value };
    Ok(match place {
        Place::Register(index) => vec![Edit::Register { hart, index, value }],
        Place::Pc => vec![Edit::Pc { hart, value }],
        Place::Vector(low) => {
            let halves = [(low, value), (low + 1, (whole >> 64) as u64)].into_iter();
            let changed = halves.filter(|&(index, value)| machine.register(index) != value);
            changed
                .map(|(index, value)| Edit::Register { hart, index, value })
                .collect()
        }
        Place::Short(index) | Place::Control(index) => vec![control(index, value)],
        Place::State => {
            // EL0, and EL1 with either stack pointer.
            if ![0b0000, 0b0100, 0b0101].contains(&(value & 0x1f)) {
                return Err("there is no such exception level here".into());
            }
            let parts = STATE.iter().map(|&(name, at, bits)| {
                let index = self::control(machine, name);
                control(index, value >> at & bits)
            });
            parts.collect()
        }
    })
}

/// The type of a V register, `aarch64v`: numbers of each size with and without a sign,
/// and of floating point. GDB has this name for it and makes `$q0` and the like of it.
fn describe_vector_type(text: &mut String) {
    // The number of a part has as many bits.
    const PARTS: [(&str, u32, Option<&str>); 5] = [
        ("d", 64, Some("ieee_double")),
        ("s", 32, Some("ieee_single")),
        ("h", 16, None),
        ("b", 8, None),
        ("q", 128, None),
    ];
    let mut whole = String::new();
    for (part, bits, float) in PARTS {
        let count = 128 / bits;
        let mut fields = String::new();
        let kinds = [
            ("f", float.map(String::from)),
            ("u", Some(format!("uint{bits}"))),
            ("s", Some(format!("int{bits}"))),
        ];
        for (kind, element) in kinds {
            let Some(element) = element else { continue };
            *text +=
                &format!("<vector id=\"{part}_{kind}\" type=\"{element}\" count=\"{count}\"/>\n");
            fields += &format!("<field name=\"{kind}\" type=\"{part}_{kind}\"/>\n");
        }
        *text += &format!("<union id=\"{part}_parts\">\n{fields}</union>\n");
        whole += &format!("<field name=\"{part}\" type=\"{part}_parts\"/>\n");
    }
    *text += &format!("<union id=\"aarch64v\">\n{whole}</union>\n");
}

impl Remote for Machine {
    fn read_register(machine: OnHart<Self>, number: u32) -> Option<Vec<u8>> {
        read(machine, number)
    }

    fn read_general(machine: OnHart<Self>) -> Vec<u8> {
        let values = GENERAL.filter_map(|number| read(machine, number));
        values.flatten().collect()
    }

    fn expedited(machine: OnHart<Self>) -> Vec<(u32, Vec<u8>)> {
        const FRAME: u32 = 29;
        let numbers = [PC, STACK, FRAME, CPSR].into_iter();
        let registers = numbers.filter_map(|number| Some((number, read(machine, number)?)));
        registers.collect()
    }

    fn write_register(
        machine: OnHart<Self>,
        number: u32,
        bytes: &[u8],
    ) -> Result<Vec<Edit>, String> {
        write(machine, number, bytes)
    }

    fn write_general(machine: OnHart<Self>, mut bytes: &[u8]) -> Result<Vec<Edit>, String> {
        let missing = "registers are missing";
        let state = bytes
            .get(8 * CPSR as usize..)
            .and_then(|rest| rest.get(..4));
        // PSTATE first: it decides which stack pointer the value is for.
        let mut edits = write(machine, CPSR, state.ok_or(missing)?)?;
        let selects = !edits.is_empty();
        for number in 0..CPSR {
            let part = bytes.split_off(..8).ok_or(missing)?;
            if number == STACK && selects {
                let value = part.as_array().map(|part| u64::from_le_bytes(*part));
                edits.push(Edit::Register {
                    hart: machine.hart(),
                    index: STACK as u8,
                    value: value.ok_or(missing)?,
                });
            } else {
                edits.extend(write(machine, number, part)?);
            }
        }
        Ok(edits)
    }

    fn is_float(_: u32) -> bool {
        false
    }

    fn description(machine: OnHart<Self>) -> String {
        let mut text = begin("aarch64", "org.gnu.gdb.aarch64.core");
        text += "<flags id=\"cpsr_flags\" size=\"4\">\n";
        for (name, start, end) in STATE_FIELDS {
            text += &format!("<field name=\"{name}\" start=\"{start}\" end=\"{end}\"/>\n");
        }
        text += "</flags>\n";
        for (name, number) in machine.isa().registers.iter().zip(REGISTERS) {
            let more = match *name {
                "x30" => " type=\"code_ptr\"",
                "sp" => " type=\"data_ptr\"",
                _ => "",
            };
            describe(&mut text, name, 64, number, more);
        }
        describe(&mut text, "pc", 64, PC, " type=\"code_ptr\"");
        describe(&mut text, "cpsr", 32, CPSR, " type=\"cpsr_flags\"");
        text += "</feature>\n<feature name=\"org.gnu.gdb.aarch64.fpu\">\n";
        describe_vector_type(&mut text);
        for (index, number) in VECTORS.enumerate() {
            describe(
                &mut text,
                &format!("v{index}"),
                128,
                number,
                " type=\"aarch64v\"",
            );
        }
        describe(&mut text, "fpsr", 32, FPSR, "");
        describe(&mut text, "fpcr", 32, FPCR, "");
        text += "</feature>\n<feature name=\"org.lemu.aarch64.system\">\n";
        for ((_, name), number) in machine.controls().iter().zip(FIRST_CONTROL..) {
            // `cpsr` shows the parts of the state, and the feature before has the others.
            let is_there = STATE.iter().any(|part| part.0 == name)
                || ["fpsr", "fpcr"].contains(&name.as_str());
            if !is_there {
                describe(&mut text, name, 64, number, "");
            }
        }
        text + "</feature>\n</target>\n"
    }

    fn signal(trap: &Exception) -> u8 {
        const ALIGNMENT: u64 = 0x21;
        let syndrome = trap.0.cause;
        match (syndrome >> 26, syndrome & 0x3f) {
            // Undefined, floating point and vectors that are turned off, the illegal state,
            // and a system register for EL1.
            (0x00 | 0x07 | 0x0e | 0x18, _) => signal::ILLEGAL,
            (0x3c, _) => signal::TRAP,
            // The program counter, the stack pointer and data.
            (0x22 | 0x26, _) | (0x24 | 0x25, ALIGNMENT) => signal::BUS,
            _ => signal::SEGMENT,
        }
    }

    fn return_address(machine: OnHart<Self>) -> u64 {
        const LINK: u8 = 30;
        machine.register(LINK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::aarch64::{Config, RAM_BASE};
    use std::collections::HashSet;

    fn apply(machine: &mut Machine, edits: Vec<Edit>) {
        for edit in edits {
            match edit {
                Edit::Register { index, value, .. } => machine.set_register(index, value),
                Edit::Control { index, value, .. } => {
                    assert!(machine.set_control(index, value));
                }
                Edit::Pc { value, .. } => machine.set_pc(value),
                Edit::Memory { .. } => unreachable!(),
            }
        }
    }

    #[test]
    fn the_state_of_the_processor_is_one_register() {
        let mut machine = Machine::new(Config::default()).unwrap();
        let state = |machine: &Machine| read(OnHart::next(machine), CPSR).unwrap();
        assert_eq!(state(&machine), 0x3c5_u32.to_le_bytes());
        // EL0 with flags, and back to each of the stack pointers of EL1.
        machine.set_register(31, 1);
        for (value, sp) in [(0xa000_0000_u32, 0), (0x5010_0005, 1), (0x4, 0)] {
            let edits = write(OnHart::next(&machine), CPSR, &value.to_le_bytes()).unwrap();
            apply(&mut machine, edits);
            assert_eq!(state(&machine), value.to_le_bytes(), "{value:#x}");
            assert_eq!(machine.register(31), sp, "{value:#x}");
        }
        for value in [0x9_u32, 0x10, 0x1] {
            let written = write(OnHart::next(&machine), CPSR, &value.to_le_bytes());
            assert!(written.is_err(), "{value:#x}");
        }
        let same = state(&machine);
        assert_eq!(write(OnHart::next(&machine), CPSR, &same), Ok(vec![]));
    }

    #[test]
    fn a_vector_register_is_changed_by_halves() {
        let mut machine = Machine::new(Config::default()).unwrap();
        let v3 = VECTORS.start + 3;
        let value = 0x99_1122_3344_5566_7788_u128;
        let edits = write(OnHart::next(&machine), v3, &value.to_le_bytes()).unwrap();
        assert_eq!(edits.len(), 2);
        apply(&mut machine, edits);
        assert_eq!(machine.register(38), 0x1122_3344_5566_7788);
        assert_eq!(machine.register(39), 0x99);
        assert_eq!(
            read(OnHart::next(&machine), v3),
            Some(value.to_le_bytes().into())
        );
        for (new, count) in [(value, 0), (value ^ 1, 1), (value ^ 1 << 64, 1)] {
            let edits = write(OnHart::next(&machine), v3, &new.to_le_bytes()).unwrap();
            assert_eq!(edits.len(), count, "{new:#x}");
        }
        assert!(write(OnHart::next(&machine), v3, &[0; 8]).is_err());

        for (number, value) in [(FPSR, 0x0800_009f_u32), (FPCR, 0x07c0_0000)] {
            let edits = write(OnHart::next(&machine), number, &value.to_le_bytes()).unwrap();
            apply(&mut machine, edits);
            let bytes = read(OnHart::next(&machine), number).unwrap();
            assert_eq!(bytes, value.to_le_bytes());
        }
    }

    #[test]
    fn each_register_has_a_name_and_a_number_of_its_own() {
        let machine = Machine::new(Config::default()).unwrap();
        let machine = OnHart::next(&machine);
        let text = Machine::description(machine);
        let attribute = |line: &str, name: &str| {
            let (_, rest) = line.split_once(&format!(" {name}=\"")).unwrap();
            rest.split_once('"').unwrap().0.to_owned()
        };
        let (mut names, mut numbers) = (HashSet::new(), HashSet::new());
        for line in text.lines().filter(|line| line.starts_with("<reg ")) {
            let number: u32 = attribute(line, "regnum").parse().unwrap();
            let bits: usize = attribute(line, "bitsize").parse().unwrap();
            let bytes = Machine::read_register(machine, number).unwrap();
            assert_eq!(bytes.len() * 8, bits, "{line}");
            assert!(names.insert(attribute(line, "name")), "{line}");
            assert!(numbers.insert(number), "{line}");
        }
        for (name, number) in [
            ("sp", 31),
            ("v0", 34),
            ("v31", 65),
            ("fpsr", 66),
            ("fpcr", 67),
        ] {
            let line = format!("<reg name=\"{name}\" ");
            let line = text.lines().find(|found| found.starts_with(&line)).unwrap();
            assert_eq!(attribute(line, "regnum"), number.to_string());
        }
    }

    #[test]
    fn vectors_that_are_turned_off_are_an_illegal_instruction() {
        let trap = Exception(lemu::Trap {
            interrupt: false,
            cause: 0x1fe0_0000,
            value: 0,
        });
        assert_eq!(Machine::signal(&trap), signal::ILLEGAL);
    }

    #[test]
    fn all_registers_can_be_written_back() {
        let mut machine = Machine::new(Config::default()).unwrap();
        for index in 0..32 {
            machine.set_register(index, 0x1_0000_0000 + u64::from(index));
        }
        let old = Machine::read_general(OnHart::next(&machine));
        assert_eq!(old.len(), 33 * 8 + 4);
        let mut other = Machine::new(Config::default()).unwrap();
        other.set_pc(RAM_BASE + 8);
        // The stack pointer of EL0 is another one, and has this value already.
        let sp = machine.register(31);
        let edits = write(OnHart::next(&other), CPSR, &0_u32.to_le_bytes()).unwrap();
        apply(&mut other, edits);
        other.set_register(31, sp);
        let edits = Machine::write_general(OnHart::next(&other), &old).unwrap();
        apply(&mut other, edits);
        assert_eq!(Machine::read_general(OnHart::next(&other)), old);
        assert!(Machine::write_general(OnHart::next(&other), &old[1..]).is_err());
        assert!(Machine::write_general(OnHart::next(&other), &[]).is_err());
    }
}
