//! Conditions of breakpoints, as GDB translates them for whoever stops the machine:
//! the agent expressions of its manual.
//!
//! GDB asks again after a stop, so one too many only takes time. One that is missing
//! would never be noticed. So whatever cannot be computed exactly counts as a reason
//! to stop, and GDB finds out what it means.

use super::{memory, packet::unhex, registers::Remote};
use crate::debug::stops::Condition;
use lemu::OnHart;

/// The bits of what these compute with, whatever the machine has.
const BITS: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Add,
    Subtract,
    Multiply,
    DivideSigned,
    Divide,
    RemainderSigned,
    Remainder,
    ShiftLeft,
    ShiftRightSigned,
    ShiftRight,
    Not,
    And,
    Or,
    Xor,
    Invert,
    Equal,
    LessSigned,
    Less,
    /// Of so many bits.
    SignExtend(u32),
    ZeroExtend(u32),
    /// So many bytes of memory.
    Load(u8),
    /// To the operation with this index, which comes later.
    JumpIf(usize),
    Jump(usize),
    Constant(u64),
    /// With this number for GDB.
    Register(u32),
    End,
    Duplicate,
    Pop,
    Swap,
}

/// One condition.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Code(Vec<Op>);

impl Code {
    /// `None` if there is something in it that GDB does not need for a condition.
    fn new<C: Remote>(bytes: &[u8]) -> Option<Self> {
        /// The number that follows an operation, the highest byte first.
        fn number(rest: &mut &[u8], size: usize) -> Option<u64> {
            let (number, after) = rest.split_at_checked(size)?;
            *rest = after;
            Some(
                number
                    .iter()
                    .fold(0, |all, byte| all << 8 | u64::from(*byte)),
            )
        }
        let mut ops = vec![];
        // Where each begins, as jumps say it.
        let mut starts = vec![];
        let mut rest = bytes;
        while let Some((&byte, after)) = rest.split_first() {
            starts.push(bytes.len() - rest.len());
            rest = after;
            ops.push(match byte {
                0x02 => Op::Add,
                0x03 => Op::Subtract,
                0x04 => Op::Multiply,
                0x05 => Op::DivideSigned,
                0x06 => Op::Divide,
                0x07 => Op::RemainderSigned,
                0x08 => Op::Remainder,
                0x09 => Op::ShiftLeft,
                0x0a => Op::ShiftRightSigned,
                0x0b => Op::ShiftRight,
                0x0e => Op::Not,
                0x0f => Op::And,
                0x10 => Op::Or,
                0x11 => Op::Xor,
                0x12 => Op::Invert,
                0x13 => Op::Equal,
                0x14 => Op::LessSigned,
                0x15 => Op::Less,
                0x16 => Op::SignExtend(number(&mut rest, 1)? as u32),
                0x17 => Op::Load(1),
                0x18 => Op::Load(2),
                0x19 => Op::Load(4),
                0x1a => Op::Load(8),
                0x20 => Op::JumpIf(number(&mut rest, 2)? as usize),
                0x21 => Op::Jump(number(&mut rest, 2)? as usize),
                0x22 => Op::Constant(number(&mut rest, 1)?),
                0x23 => Op::Constant(number(&mut rest, 2)?),
                0x24 => Op::Constant(number(&mut rest, 4)?),
                0x25 => Op::Constant(number(&mut rest, 8)?),
                0x26 => match number(&mut rest, 2)? as u32 {
                    // For `(int)x == 1` GDB means the number, but asks for its bits.
                    float if C::is_float(float) => return None,
                    register => Op::Register(register),
                },
                0x27 => Op::End,
                0x28 => Op::Duplicate,
                0x29 => Op::Pop,
                0x2a => Op::ZeroExtend(number(&mut rest, 1)? as u32),
                0x2b => Op::Swap,
                _ => return None,
            });
        }
        for (index, op) in ops.iter_mut().enumerate() {
            match op {
                Op::JumpIf(to) | Op::Jump(to) => {
                    *to = starts.binary_search(to).ok()?;
                    // Only so does it certainly end.
                    if *to <= index {
                        return None;
                    }
                }
                Op::SignExtend(0) | Op::ZeroExtend(0) => return None,
                _ => {}
            }
        }
        Some(Self(ops))
    }

    fn value<C: Remote>(&self, machine: OnHart<C>) -> Result<u64, String> {
        const EMPTY: &str = "the condition uses a value that it has not computed";
        let mut stack: Vec<u64> = vec![];
        let mut next = 0;
        loop {
            let op = *self.0.get(next).ok_or("the condition has no end")?;
            next += 1;
            let mut pop = || stack.pop().ok_or(EMPTY);
            let value = match op {
                Op::End => return Ok(pop()?),
                Op::Jump(to) => {
                    next = to;
                    continue;
                }
                Op::JumpIf(to) => {
                    if pop()? != 0 {
                        next = to;
                    }
                    continue;
                }
                Op::Pop => {
                    pop()?;
                    continue;
                }
                Op::Duplicate => {
                    let value = pop()?;
                    stack.push(value);
                    value
                }
                Op::Swap => {
                    let (b, a) = (pop()?, pop()?);
                    stack.push(b);
                    a
                }
                Op::Constant(value) => value,
                Op::Register(number) => {
                    let bytes = C::read_register(machine, number);
                    little(&bytes.ok_or_else(|| format!("there is no register {number}"))?)
                }
                Op::Load(size) => load(machine, pop()?, size)?,
                Op::Not => u64::from(pop()? == 0),
                Op::Invert => !pop()?,
                Op::SignExtend(bits) => {
                    let above = BITS.saturating_sub(bits);
                    ((pop()? << above) as i64 >> above) as u64
                }
                Op::ZeroExtend(bits) => {
                    let above = BITS.saturating_sub(bits);
                    pop()? << above >> above
                }
                _ => {
                    let (b, a) = (pop()?, pop()?);
                    binary(op, a, b)?
                }
            };
            stack.push(value);
        }
    }
}

fn binary(op: Op, a: u64, b: u64) -> Result<u64, String> {
    let (a_signed, b_signed) = (a as i64, b as i64);
    // GDB says what a shift by more bits than there are means.
    let shift = || match u32::try_from(b) {
        Ok(bits) if bits < BITS => Ok(bits),
        _ => Err(format!("a shift by {b_signed} bits")),
    };
    let divides = matches!(
        op,
        Op::Divide | Op::DivideSigned | Op::Remainder | Op::RemainderSigned
    );
    if divides && b == 0 {
        return Err("a division by zero".into());
    }
    Ok(match op {
        Op::Add => a.wrapping_add(b),
        Op::Subtract => a.wrapping_sub(b),
        Op::Multiply => a.wrapping_mul(b),
        Op::DivideSigned => a_signed.wrapping_div(b_signed) as u64,
        Op::Divide => a / b,
        Op::RemainderSigned => a_signed.wrapping_rem(b_signed) as u64,
        Op::Remainder => a % b,
        Op::ShiftLeft => a << shift()?,
        Op::ShiftRightSigned => (a_signed >> shift()?) as u64,
        Op::ShiftRight => a >> shift()?,
        Op::And => a & b,
        Op::Or => a | b,
        Op::Xor => a ^ b,
        Op::Equal => (a == b).into(),
        Op::LessSigned => (a_signed < b_signed).into(),
        Op::Less => (a < b).into(),
        _ => unreachable!("{op:?} does not take two values"),
    })
}

fn little(bytes: &[u8]) -> u64 {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |all, byte| all << 8 | u64::from(*byte))
}

/// What GDB would get if it asked for this memory.
fn load<C: Remote>(machine: OnHart<C>, addr: u64, size: u8) -> Result<u64, String> {
    // What was computed with more bits may have left the address space.
    let addr = match machine.isa().word {
        4 => u64::from(addr as u32),
        _ => addr,
    };
    let bytes = memory::read(machine, addr, size.into());
    if bytes.len() < size.into() {
        return Err(format!("there is no memory at {addr:#x}"));
    }
    Ok(little(&bytes))
}

/// The conditions of all breakpoints at one address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conditions(Vec<Code>);

impl Conditions {
    /// Of what follows the address in a packet. `None` if every hit counts: without
    /// conditions, and with one that is not understood.
    pub fn new<C: Remote>(text: &[u8]) -> Option<Self> {
        let mut rest = text;
        let mut all = vec![];
        while let Some(after) = rest.strip_prefix(b"X") {
            let comma = after.iter().position(|byte| *byte == b',')?;
            let size = std::str::from_utf8(&after[..comma]).ok()?;
            let size = usize::from_str_radix(size, 16).ok()?;
            let code = &after[comma + 1..];
            let (code, after) = code.split_at_checked(size.checked_mul(2)?)?;
            all.push(Code::new::<C>(&unhex(code)?)?);
            rest = after;
        }
        (rest.is_empty() && !all.is_empty()).then_some(Self(all))
    }
}

impl<C: Remote> Condition<C> for Conditions {
    /// One that holds is enough.
    fn holds(&self, machine: OnHart<C>) -> Result<bool, String> {
        for code in &self.0 {
            if code.value(machine)? != 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::{
        Edit, Execution, Program,
        riscv::{Config, Machine, Xlen},
    };

    const MINUS_ONE: u64 = u64::MAX;
    const LOWEST: u64 = 1 << 63;
    const STACK: u64 = 0x8000_0100;

    fn machine(xlen: Xlen) -> Machine {
        let config = Config {
            xlen,
            ..Config::default()
        };
        let program = Program::load("test", &[0; 4]).unwrap();
        let mut run = Execution::new(program.machine_with(config).unwrap());
        for edit in [
            Edit::Register {
                hart: 0,
                index: 2,
                value: STACK,
            },
            Edit::Memory {
                addr: STACK,
                bytes: vec![0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x91],
            },
        ] {
            run.edit(edit).unwrap();
        }
        run.machine().clone()
    }

    /// `const64`
    fn constant(value: u64) -> Vec<u8> {
        [&[0x25][..], &value.to_be_bytes()].concat()
    }

    fn value(code: &[u8]) -> Result<u64, String> {
        let machine = machine(Xlen::Rv64);
        let code = Code::new::<Machine>(code).expect("this is understood");
        code.value(OnHart::next(&machine))
    }

    #[test]
    fn operations_compute_what_the_manual_of_gdb_says() {
        for (op, a, b, expected) in [
            (0x02, 7, MINUS_ONE, 6),
            (0x03, 5, 7, MINUS_ONE - 1),
            (0x04, MINUS_ONE, 3, MINUS_ONE - 2),
            (0x05, MINUS_ONE - 6, 2, MINUS_ONE - 2),
            (0x05, LOWEST, MINUS_ONE, LOWEST),
            (0x06, MINUS_ONE, 2, MINUS_ONE >> 1),
            (0x07, MINUS_ONE - 6, 2, MINUS_ONE),
            (0x07, LOWEST, MINUS_ONE, 0),
            (0x08, MINUS_ONE, 10, 5),
            (0x09, 3, 62, 3 << 62),
            (0x0a, LOWEST, 63, MINUS_ONE),
            (0x0b, LOWEST, 63, 1),
            (0x0f, 0b1100, 0b1010, 0b1000),
            (0x10, 0b1100, 0b1010, 0b1110),
            (0x11, 0b1100, 0b1010, 0b0110),
            (0x13, 4, 4, 1),
            (0x13, 4, 5, 0),
            (0x14, MINUS_ONE, 0, 1),
            (0x14, 0, MINUS_ONE, 0),
            (0x14, 0, 0, 0),
            (0x15, MINUS_ONE, 0, 0),
            (0x15, 0, MINUS_ONE, 1),
            // The one on top is the result, so these say in which order they are.
            (0x2b, 1, 2, 1),
            (0x29, 1, 2, 1),
            (0x28, 1, 2, 2),
        ] {
            let code = [constant(a), constant(b), vec![op, 0x27]].concat();
            assert_eq!(value(&code), Ok(expected), "{op:#x} {a:#x} {b:#x}");
        }
        for (code, a, expected) in [
            (vec![0x0e], 0, 1),
            (vec![0x0e], LOWEST, 0),
            (vec![0x12], 5, !5),
            (vec![0x16, 8], 0x180, MINUS_ONE - 127),
            (vec![0x16, 8], 0x17f, 127),
            (vec![0x16, 64], LOWEST, LOWEST),
            (vec![0x2a, 3], 0xff, 7),
            (vec![0x2a, 64], LOWEST, LOWEST),
            (vec![0x17], STACK, 0x88),
            (vec![0x18], STACK, 0x7788),
            (vec![0x19], STACK, 0x5566_7788),
            (vec![0x1a], STACK, 0x9122_3344_5566_7788),
        ] {
            let all = [constant(a), code.clone(), vec![0x27]].concat();
            assert_eq!(value(&all), Ok(expected), "{code:x?} {a:#x}");
        }
        assert_eq!(value(&[0x22, 0xfe, 0x27]), Ok(0xfe));
        assert_eq!(value(&[0x23, 0xfe, 1, 0x27]), Ok(0xfe01));
        assert_eq!(value(&[0x24, 0xfe, 1, 2, 3, 0x27]), Ok(0xfe01_0203));
        assert_eq!(value(&[0x26, 0, 2, 0x27]), Ok(STACK));
        assert_eq!(value(&[0x26, 0, 32, 0x27]), Ok(0x8000_0000));
    }

    #[test]
    fn jumps_lead_to_what_was_chosen() {
        for (chosen, expected) in [(0, 20), (1, 10), (LOWEST, 10)] {
            let choice = [
                constant(chosen),
                vec![0x20, 0, 17], // if_goto 17
                vec![0x22, 20],    // const8 20
                vec![0x21, 0, 19], // goto 19
                vec![0x22, 10],    // 17: const8 10
                vec![0x27],        // 19: end
            ];
            assert_eq!(value(&choice.concat()), Ok(expected), "{chosen}");
        }
    }

    #[test]
    fn what_cannot_be_computed_is_an_error() {
        for op in [0x05, 0x06, 0x07, 0x08] {
            let code = [constant(1), constant(0), vec![op, 0x27]].concat();
            assert_eq!(value(&code), Err("a division by zero".into()), "{op:#x}");
        }
        for op in [0x09, 0x0a, 0x0b] {
            for bits in [64, MINUS_ONE] {
                let code = [constant(1), constant(bits), vec![op, 0x27]].concat();
                assert!(value(&code).is_err(), "{op:#x} {bits}");
            }
        }
        // Partly outside of memory, outside, and at the end of all addresses.
        for addr in [0x8000_0000 - 4, 0x10, MINUS_ONE] {
            let code = [constant(addr), vec![0x1a, 0x27]].concat();
            assert!(value(&code).is_err(), "{addr:#x}");
        }
        for (code, why) in [
            (&[0x27][..], "nothing on the stack"),
            (&[0x22, 1, 0x02, 0x27], "one value for two"),
            // What GDB makes of `a, b` if `a` is in a register.
            (&[0x29, 0x22, 1, 0x27], "nothing to drop"),
            (&[0x22, 1], "no end"),
            (&[0x26, 0xff, 0xff, 0x27], "no such register"),
        ] {
            assert!(value(code).is_err(), "{why}");
        }
    }

    #[test]
    fn what_is_not_understood_is_no_condition() {
        assert!(Conditions::new::<Machine>(b"X3,220127").is_some());
        assert!(Conditions::new::<Machine>(b"X3,220127X3,220027").is_some());
        for text in [
            "",
            "cmds:0,X3,220127",
            "X3,220127;cmds:0,X3,220127",
            "X4,220127",
            "X3,2201",
            "X3,2201zz",
            "X,220127",
            "Xffffffffffffffff,220127",
            // Operations that are not there, or not whole.
            "X1,00",
            "X1,30",
            "X1,25",
            "X2,2600",
            // One of two.
            "X3,220127X1,30",
            // To itself, back, into an operation and behind the last.
            "X6,220120000227",
            "X6,220120000027",
            "X6,220120000427",
            "X6,220120000627",
            // Extending from no bits.
            "X5,2201160027",
            // Those for floating point, `fa0` for example.
            "X4,26002127",
            "X4,26002b27",
            "X4,26004027",
        ] {
            assert_eq!(Conditions::new::<Machine>(text.as_bytes()), None, "{text}");
        }
    }

    #[test]
    fn one_condition_that_holds_is_enough() {
        let machine = machine(Xlen::Rv64);
        for (text, expected) in [
            ("X3,220027", Ok(false)),
            ("X3,220027X3,220027", Ok(false)),
            ("X3,220027X3,220127", Ok(true)),
            ("X3,220127X3,220027", Ok(true)),
        ] {
            let conditions = Conditions::new::<Machine>(text.as_bytes()).unwrap();
            assert_eq!(conditions.holds(OnHart::next(&machine)), expected, "{text}");
        }
        // The second says nothing about the first.
        let unknown = Conditions::new::<Machine>(b"X3,220027X1,27").unwrap();
        assert!(unknown.holds(OnHart::next(&machine)).is_err());
    }

    #[test]
    fn addresses_of_32_bits_do_not_leave_the_address_space() {
        let machine = machine(Xlen::Rv32);
        for addr in [STACK, STACK | 0xffff_ffff_0000_0000, STACK + (1 << 32)] {
            let code = [constant(addr), vec![0x19, 0x27]].concat();
            let value = Code::new::<Machine>(&code)
                .unwrap()
                .value(OnHart::next(&machine));
            assert_eq!(value, Ok(0x5566_7788), "{addr:#x}");
        }
        let code = Code::new::<Machine>(&[0x26, 0, 2, 0x27]).unwrap();
        assert_eq!(code.value(OnHart::next(&machine)), Ok(STACK));
    }
}
