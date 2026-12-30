//! The registers as GDB numbers and describes them: the feature names and the
//! registers in each are those that its manual asks for. Those of RISC-V are here.

use super::server::signal;
use crate::load::Target;
use lemu::{
    Computer, Edit, OnHart,
    riscv::{Exception, Machine, csr_name},
};
use std::fmt::Write;

/// What GDB has to be told about a kind of machine: its registers by the
/// numbers that GDB has for them, and what its faults are there.
pub trait Remote: Target {
    /// The bytes of a register, the lowest first. `None` if there is none with
    /// this number.
    fn read_register(machine: OnHart<Self>, number: u32) -> Option<Vec<u8>>;

    /// Those that the packet for all registers has, one after another.
    fn read_general(machine: OnHart<Self>) -> Vec<u8>;

    /// The registers that a stop is reported with: GDB asks for them next.
    fn expedited(machine: OnHart<Self>) -> Vec<(u32, Vec<u8>)>;

    /// The edits that give a register a value, or none if it has that already.
    fn write_register(
        machine: OnHart<Self>,
        number: u32,
        bytes: &[u8],
    ) -> Result<Vec<Edit>, String>;

    /// The same for all in the packet of [`Remote::read_general`].
    fn write_general(machine: OnHart<Self>, bytes: &[u8]) -> Result<Vec<Edit>, String>;

    /// Whether a number is that of a register for floating point.
    fn is_float(number: u32) -> bool;

    /// The description of the machine, as an XML document.
    fn description(machine: OnHart<Self>) -> String;

    /// The signal that GDB is told for a fault.
    fn signal(trap: &Self::Trap) -> u8;

    /// Where a function that was called returns to, before it has begun.
    fn return_address(machine: OnHart<Self>) -> u64;
}

impl Remote for Machine {
    fn read_register(machine: OnHart<Self>, number: u32) -> Option<Vec<u8>> {
        read(machine, number)
    }

    fn read_general(machine: OnHart<Self>) -> Vec<u8> {
        read_general(machine)
    }

    fn expedited(machine: OnHart<Self>) -> Vec<(u32, Vec<u8>)> {
        const STACK: u32 = 2;
        const FRAME: u32 = 8;
        let numbers = [PC, STACK, FRAME].into_iter();
        let registers = numbers.filter_map(|number| Some((number, read(machine, number)?)));
        registers.collect()
    }

    fn write_register(
        machine: OnHart<Self>,
        number: u32,
        bytes: &[u8],
    ) -> Result<Vec<Edit>, String> {
        write(machine, number, bytes).map(Vec::from_iter)
    }

    fn write_general(machine: OnHart<Self>, bytes: &[u8]) -> Result<Vec<Edit>, String> {
        write_general(machine, bytes)
    }

    fn is_float(number: u32) -> bool {
        (FIRST_FLOAT..FIRST_CONTROL).contains(&number)
    }

    fn description(machine: OnHart<Self>) -> String {
        description(machine)
    }

    fn signal(trap: &Exception) -> u8 {
        match trap.0.cause {
            2 => signal::ILLEGAL,
            3 => signal::TRAP,
            0 | 4 | 6 => signal::BUS,
            _ => signal::SEGMENT,
        }
    }

    fn return_address(machine: OnHart<Self>) -> u64 {
        const RETURN_ADDRESS: u8 = 1;
        machine.register(RETURN_ADDRESS)
    }
}

const PC: u32 = 32;
const FIRST_FLOAT: u32 = 33;
const FIRST_CONTROL: u32 = 65;
const PRIVILEGE: u32 = FIRST_CONTROL + 0x1000;
/// Those that the packet for all registers has. GDB asks for each of the others
/// when it needs it.
const GENERAL: std::ops::RangeInclusive<u32> = 0..=PC;
/// The numbers of `fflags`, `frm` and `fcsr`, which belong to floating point.
const FLOAT_CONTROLS: std::ops::RangeInclusive<u16> = 1..=3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Register(u8),
    Pc,
    Control(u16),
    Privilege,
}

fn place(machine: OnHart<Machine>, number: u32) -> Option<Place> {
    let registers = machine.isa().registers.len() as u32;
    match number {
        0..PC => Some(Place::Register(number as u8)),
        PC => Some(Place::Pc),
        FIRST_FLOAT..FIRST_CONTROL => {
            let register = number - 1;
            (register < registers).then_some(Place::Register(register as u8))
        }
        FIRST_CONTROL..PRIVILEGE => {
            let control = (number - FIRST_CONTROL) as u16;
            machine.control(control)?;
            Some(Place::Control(control))
        }
        PRIVILEGE => Some(Place::Privilege),
        _ => None,
    }
}

/// How many bytes GDB is told that a register has.
fn size(machine: OnHart<Machine>, place: Place) -> usize {
    match place {
        Place::Register(register) if machine.isa().is_float(register) => 8,
        Place::Control(control) if FLOAT_CONTROLS.contains(&control) => 4,
        Place::Privilege => 1,
        _ => machine.isa().word.into(),
    }
}

fn value(machine: OnHart<Machine>, place: Place) -> u64 {
    match place {
        Place::Register(register) => machine.register(register),
        Place::Pc => machine.pc(),
        Place::Control(control) => machine.control(control).unwrap_or(0),
        Place::Privilege => machine.privilege().into(),
    }
}

fn read(machine: OnHart<Machine>, number: u32) -> Option<Vec<u8>> {
    let place = place(machine, number)?;
    let bytes = value(machine, place).to_le_bytes();
    Some(bytes[..size(machine, place)].into())
}

fn read_general(machine: OnHart<Machine>) -> Vec<u8> {
    GENERAL
        .filter_map(|number| read(machine, number))
        .flatten()
        .collect()
}

fn write(machine: OnHart<Machine>, number: u32, bytes: &[u8]) -> Result<Option<Edit>, String> {
    let place = place(machine, number).ok_or("there is no such register")?;
    if bytes.len() != size(machine, place) {
        return Err("the value has another size than the register".into());
    }
    let mut wide = [0; 8];
    wide[..bytes.len()].copy_from_slice(bytes);
    let new = u64::from_le_bytes(wide);
    if new == value(machine, place) {
        return Ok(None);
    }
    let hart = machine.hart();
    match place {
        Place::Register(register) => Ok(Some(Edit::Register {
            hart,
            index: register,
            value: new,
        })),
        Place::Pc => Ok(Some(Edit::Pc { hart, value: new })),
        // The upper two bits of the number say that nobody can write it.
        Place::Control(control) if control >> 10 == 3 => {
            Err("this control register cannot be written".into())
        }
        Place::Control(control) => Ok(Some(Edit::Control {
            hart,
            index: control,
            value: new,
        })),
        Place::Privilege => Err("the privilege level cannot be changed from here".into()),
    }
}

fn write_general(machine: OnHart<Machine>, bytes: &[u8]) -> Result<Vec<Edit>, String> {
    let mut parts = bytes.chunks(machine.isa().word.into());
    let mut edits = vec![];
    for number in GENERAL {
        let part = parts.next().ok_or("registers are missing")?;
        edits.extend(write(machine, number, part)?);
    }
    Ok(edits)
}

/// Control registers that show something and cannot be written, which
/// [`Computer::controls`] leaves out.
const READ_ONLY: [u16; 10] = [
    0xc00, 0xc01, 0xc02, 0xc80, 0xc81, 0xc82, 0xf11, 0xf12, 0xf13, 0xf14,
];

/// How the description of a machine begins, with the name of its first feature.
pub fn begin(architecture: &str, feature: &str) -> String {
    // Without a system of its own, a GDB that is made for Linux would take the
    // program for one of Linux, and not let the machine step.
    format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE target SYSTEM \"gdb-target.dtd\">\n\
         <target version=\"1.0\">\n<architecture>{architecture}</architecture>\n\
         <osabi>none</osabi>\n\
         <feature name=\"{feature}\">\n"
    )
}

pub fn describe(text: &mut String, name: &str, bits: u32, number: u32, more: &str) {
    let _ = writeln!(
        text,
        "<reg name=\"{name}\" bitsize=\"{bits}\" regnum=\"{number}\"{more}/>"
    );
}

fn description(machine: OnHart<Machine>) -> String {
    let isa = machine.isa();
    let bits = u32::from(isa.word) * 8;
    let mut text = begin(&format!("riscv:rv{bits}"), "org.gnu.gdb.riscv.cpu");
    let next_feature = |text: &mut String, name: &str| {
        let _ = writeln!(
            text,
            "</feature>\n<feature name=\"org.gnu.gdb.riscv.{name}\">"
        );
    };
    let names = isa.registers.iter().zip(0..);
    let (floats, general): (Vec<_>, Vec<_>) = names.partition(|(_, i)| isa.is_float(*i));
    for (name, index) in general {
        let more = match *name {
            "ra" => " type=\"code_ptr\"",
            "sp" | "gp" | "tp" => " type=\"data_ptr\"",
            _ => "",
        };
        describe(&mut text, name, bits, index.into(), more);
    }
    describe(&mut text, "pc", bits, PC, " type=\"code_ptr\"");
    if !floats.is_empty() {
        next_feature(&mut text, "fpu");
        for (name, index) in floats {
            let more = " type=\"ieee_double\" group=\"float\"";
            describe(&mut text, name, 64, u32::from(index) + 1, more);
        }
        for control in FLOAT_CONTROLS {
            let name = csr_name(control).unwrap_or_default();
            let number = FIRST_CONTROL + u32::from(control);
            describe(&mut text, &name, 32, number, " group=\"float\"");
        }
    }
    next_feature(&mut text, "virtual");
    describe(&mut text, "priv", 8, PRIVILEGE, " type=\"uint8\"");
    next_feature(&mut text, "csr");
    let read_only = READ_ONLY
        .into_iter()
        .filter(|&control| machine.control(control).is_some())
        .filter_map(|control| Some((control, csr_name(control)?)));
    let controls = machine.controls().into_iter().chain(read_only);
    for (control, name) in controls.filter(|control| !FLOAT_CONTROLS.contains(&control.0)) {
        let number = FIRST_CONTROL + u32::from(control);
        describe(&mut text, &name, bits, number, "");
    }
    text + "</feature>\n</target>\n"
}
