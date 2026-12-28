//! Where the results of an instruction come from, found by executing it with
//! values that know their origin instead of numbers.

use super::{
    csr::FCSR,
    float::Format,
    inst::{Alu, CsrOp, Fpu, Inst, Op, System, Test, Width, Xlen},
    semantics::{Hart, execute_any},
};
use crate::{Access, AccessKind, Derivation, Explanation, Flow, Location, Step};
use std::convert::Infallible;

/// Registers that calls leave their return address in, by ABI convention.
const LINKS: [u8; 2] = [1, 5];

pub(super) fn flow(raw: u32, xlen: Xlen) -> Flow {
    let Some(inst) = Inst::decode(raw, xlen) else {
        return Flow::Next;
    };
    match inst.op {
        Op::Jal | Op::Jalr if LINKS.contains(&inst.rd) => Flow::Call,
        Op::Jal => Flow::Jump { indirect: false },
        Op::Jalr if LINKS.contains(&inst.rs1) => Flow::Return,
        Op::Jalr => Flow::Jump { indirect: true },
        Op::System(System::Mret | System::Sret) => Flow::TrapReturn,
        _ => Flow::Next,
    }
}

/// See [`Computer::explain`](crate::Computer::explain).
pub(super) fn explain(step: &Step, xlen: Xlen, maker: &dyn Fn(u8) -> Option<u32>) -> Explanation {
    let inst = step.inst.and_then(|(raw, _)| Inst::decode(raw, xlen));
    let Some(inst) = inst.filter(|_| step.trap.is_none()) else {
        return Explanation::default();
    };
    // Marks in page tables come between the accesses that the instruction means.
    let accesses = step.accesses.iter().copied();
    let accesses: Vec<_> = accesses.filter(|a| a.kind.by_instruction()).collect();
    let mut tracker = Tracker {
        hart: step.hart,
        accesses: &accesses,
        raises: step.controls.iter().any(|c| c.0 == FCSR),
        gives_nan: step.registers.iter().any(|r| r.1 == NAN),
        xlen,
        maker,
        found: Explanation::default(),
    };
    let Ok(_) = execute_any(&mut tracker, &inst);
    tracker.found
}

/// What a register holds after an operation on singles, one of which was none.
const NAN: u64 = Format::Single.boxed(Format::Single.nan());

struct Tracker<'a> {
    /// Whose registers the instruction means.
    hart: u8,
    /// Those that no operation has claimed yet.
    accesses: &'a [Access],
    /// Whether the instruction raised a floating point flag.
    raises: bool,
    /// Whether its result is [`NAN`].
    gives_nan: bool,
    xlen: Xlen,
    maker: &'a dyn Fn(u8) -> Option<u32>,
    found: Explanation,
}

/// An origin, with the number if it is part of the instruction.
#[derive(Clone)]
struct Value {
    origin: Derivation,
    number: Option<i64>,
}

impl From<Derivation> for Value {
    fn from(origin: Derivation) -> Self {
        Self {
            origin,
            number: None,
        }
    }
}

fn place(access: &Access) -> Location {
    Location::Memory {
        addr: access.addr,
        size: access.size,
    }
}

/// The locations a value was made from.
fn sources(value: &Value) -> Vec<Location> {
    match &value.origin {
        Derivation::Copy(from) => vec![*from],
        Derivation::Computed(from) => from.clone(),
        _ => vec![],
    }
}

impl Tracker<'_> {
    fn reads(&mut self, location: Location) {
        if !self.found.reads.contains(&location) {
            self.found.reads.push(location);
        }
    }

    /// The accesses of the next load or store. There are several if it crosses
    /// a page.
    fn claim(&mut self, reads: bool) -> &[Access] {
        let accesses = self.accesses.iter();
        let count = accesses.take_while(|a| a.kind.writes() != reads).count();
        let (claimed, rest) = self.accesses.split_at(count);
        self.accesses = rest;
        claimed
    }

    /// What the instruction that made a register did, if it has one source
    /// register and a constant.
    fn made(&self, value: &Value) -> Option<Inst> {
        let Derivation::Copy(Location::Register { index, .. }) = value.origin else {
            return None;
        };
        Inst::decode((self.maker)(index)?, self.xlen)
    }

    /// Recognizes results that are a value or a constant in disguise.
    fn simplify(&self, f: Alu, width: Width, a: &Value, b: &Value) -> Option<Value> {
        let (x, y) = (a.number, b.number);
        match (f, x, y) {
            (Alu::Second, ..) => Some(b.clone()),
            (_, Some(_), Some(_)) => Some(Derivation::Constant.into()),
            (Alu::Add | Alu::Sub | Alu::Or | Alu::Xor, _, Some(0)) => Some(a.clone()),
            (Alu::Add | Alu::Or | Alu::Xor, Some(0), _) => Some(b.clone()),
            (Alu::And, _, Some(0xff)) => Some(a.clone()),
            // The two halves of a constant or address.
            (Alu::Add, _, Some(_)) => {
                matches!(self.made(a)?.op, Op::Lui | Op::Auipc).then(|| Derivation::Constant.into())
            }
            // Extension from 8, 16 or 32 bits by a pair of shifts.
            (Alu::Srl | Alu::Sra, _, Some(amount)) => {
                let first = self.made(a)?;
                let bits = match (width, self.xlen) {
                    (Width::Full, Xlen::Rv64) => 64,
                    _ => 32,
                };
                let pair = first.op == Op::Imm(Alu::Sll, width) && i64::from(first.imm) == amount;
                let Derivation::Copy(Location::Register { index: shifted, .. }) = a.origin else {
                    return None;
                };
                (pair && matches!(bits - amount, 8 | 16 | 32)).then(|| {
                    Derivation::CopyBefore {
                        shifted,
                        from: first.rs1,
                    }
                    .into()
                })
            }
            _ => None,
        }
    }
}

impl Hart for Tracker<'_> {
    type Value = Value;
    type Stop = Infallible;

    fn constant(&mut self, value: i64) -> Value {
        Value {
            origin: Derivation::Constant,
            number: Some(value),
        }
    }
    fn register(&mut self, index: u8) -> Value {
        if index == 0 {
            return self.constant(0);
        }
        self.reads(Location::Register {
            hart: self.hart,
            index,
        });
        Derivation::Copy(Location::Register {
            hart: self.hart,
            index,
        })
        .into()
    }
    fn set_register(&mut self, index: u8, value: Value) {
        if index != 0 {
            self.found.results.push((
                Location::Register {
                    hart: self.hart,
                    index,
                },
                value.origin,
            ));
        }
    }
    fn relative(&mut self, _: i64) -> Value {
        Derivation::Constant.into()
    }
    fn compute(&mut self, f: Alu, width: Width, a: Value, b: Value) -> Value {
        self.simplify(f, width, &a, &b).unwrap_or_else(|| {
            let mut from = sources(&a);
            for source in sources(&b) {
                if !from.contains(&source) {
                    from.push(source);
                }
            }
            Derivation::Computed(from).into()
        })
    }

    fn branch(&mut self, _: Test, _: Value, _: Value, _: i64) -> Result<Option<Value>, Infallible> {
        Ok(None)
    }
    fn jump(&mut self, target: Value) -> Result<Value, Infallible> {
        Ok(target)
    }

    fn load(&mut self, _: Value, _: u8, _: bool) -> Result<Value, Infallible> {
        let accesses = self.claim(true).to_vec();
        for access in accesses.iter().filter(|a| a.kind == AccessKind::Load) {
            self.reads(place(access));
        }
        let origin = match &accesses[..] {
            [one] => match one.kind {
                AccessKind::Input => Derivation::Input,
                AccessKind::DeviceLoad => Derivation::Device,
                _ => Derivation::Copy(place(one)),
            },
            parts => Derivation::Computed(parts.iter().map(place).collect()),
        };
        Ok(origin.into())
    }
    fn store(&mut self, _: Value, _: u8, value: Value) -> Result<(), Infallible> {
        let places: Vec<_> = self.claim(false).iter().map(place).collect();
        for (i, place) in places.into_iter().enumerate() {
            // Only the first one gets the low bytes of the value.
            let origin = match (&value.origin, i) {
                (Derivation::Constant, _) | (_, 0) => value.origin.clone(),
                _ => Derivation::Computed(sources(&value)),
            };
            self.found.results.push((place, origin));
        }
        Ok(())
    }
    fn load_reserved(&mut self, addr: Value, size: u8) -> Result<Value, Infallible> {
        self.load(addr, size, true)
    }
    fn store_conditional(
        &mut self,
        addr: Value,
        size: u8,
        value: Value,
    ) -> Result<Value, Infallible> {
        self.store(addr, size, value)?;
        // Whether it succeeded is up to the reservation, which has no name.
        Ok(Derivation::Computed(vec![]).into())
    }
    fn amo(&mut self, f: Alu, addr: Value, size: u8, value: Value) -> Result<Value, Infallible> {
        let old = self.load(addr.clone(), size, true)?;
        let new = self.compute(f, Width::Full, old.clone(), value);
        self.store(addr, size, new)?;
        Ok(old)
    }

    fn csr(&mut self, csr: u16, change: Option<(CsrOp, Value)>) -> Result<Value, Infallible> {
        self.reads(Location::Control {
            hart: self.hart,
            index: csr,
        });
        let old = Value::from(Derivation::Copy(Location::Control {
            hart: self.hart,
            index: csr,
        }));
        if let Some((op, value)) = change {
            let new = match op {
                CsrOp::Write => value,
                CsrOp::Set => self.compute(Alu::Or, Width::Full, old.clone(), value),
                CsrOp::Clear => self.compute(Alu::Sub, Width::Full, old.clone(), value),
            };
            self.found.results.push((
                Location::Control {
                    hart: self.hart,
                    index: csr,
                },
                new.origin,
            ));
        }
        Ok(old)
    }
    fn system(&mut self, _: System) -> Result<Option<Value>, Infallible> {
        Ok(None)
    }

    fn need_floats(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
    fn float(&mut self, index: u8) -> Value {
        let location = Location::Register {
            hart: self.hart,
            index: 32 + index,
        };
        self.reads(location);
        Derivation::Copy(location).into()
    }
    fn set_float(&mut self, index: u8, _: Format, value: Value) {
        let location = Location::Register {
            hart: self.hart,
            index: 32 + index,
        };
        self.found.results.push((location, value.origin));
    }
    fn calculate<const N: usize>(
        &mut self,
        f: Fpu,
        format: Format,
        rounding: Option<u8>,
        operands: [Value; N],
    ) -> Result<Value, Infallible> {
        // The mode in FCSR counts like a condition, not like a source.
        if rounding == Some(7) {
            self.reads(Location::Control {
                hart: self.hart,
                index: FCSR,
            });
        }
        let mut from = vec![];
        for source in operands.iter().flat_map(sources) {
            if !from.contains(&source) {
                from.push(source);
            }
        }
        if self.raises {
            let flags = from.iter().copied().chain([Location::Control {
                hart: self.hart,
                index: FCSR,
            }]);
            let flags = Derivation::Computed(flags.collect());
            self.found.results.push((
                Location::Control {
                    hart: self.hart,
                    index: FCSR,
                },
                flags,
            ));
        }
        let copies = match f {
            Fpu::BitsToInteger | Fpu::BitsFromInteger => true,
            // The sign of a number itself: a move between registers. But what is
            // no single becomes a NaN in it, which is not what was there.
            Fpu::Sign => from.len() == 1 && !(format == Format::Single && self.gives_nan),
            _ => false,
        };
        let [first, ..] = &operands[..] else {
            unreachable!("every function has an operand");
        };
        Ok(match copies {
            true => first.clone(),
            false => Derivation::Computed(from).into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A register of the only hart.
    fn register(index: u8) -> Location {
        Location::Register { hart: 0, index }
    }

    /// Derivation of the only result of an instruction that accesses no memory.
    fn origin(raw: u32, xlen: Xlen, maker: Option<u32>) -> Derivation {
        let step = Step {
            inst: Some((raw, 4)),
            ..Step::default()
        };
        let mut results = explain(&step, xlen, &|_| maker).results;
        assert_eq!(results.len(), 1);
        results.remove(0).1
    }

    #[test]
    fn copies_keep_the_value_and_name_its_source() {
        let copy = Derivation::Copy(register(11));
        for raw in [
            0x0005_8513, // mv a0, a1
            0x00b0_0533, // add a0, zero, a1
            0x4005_8533, // sub a0, a1, zero
            0x0ff5_f513, // zext.b a0, a1
            0x852e,      // c.mv a0, a1
        ] {
            assert_eq!(origin(raw, Xlen::Rv32, None), copy, "{raw:#x}");
        }
        for raw in [
            0x40b0_0533, // neg a0, a1
            0x0005_f513, // andi a0, a1, 0
            0x0015_8513, // addi a0, a1, 1
        ] {
            let computed = Derivation::Computed(vec![register(11)]);
            assert_eq!(origin(raw, Xlen::Rv32, None), computed, "{raw:#x}");
        }
        assert_eq!(origin(0x0005_851b, Xlen::Rv64, None), copy); // sext.w a0, a1
    }

    #[test]
    fn pairs_of_instructions_make_one_value() {
        let lui = Some(0x1234_55b7); // lui a1, 0x12345
        assert_eq!(origin(0x6785_8513, Xlen::Rv32, lui), Derivation::Constant);
        assert_eq!(origin(0x6785_851b, Xlen::Rv64, lui), Derivation::Constant);
        let extended = Derivation::CopyBefore {
            shifted: 11,
            from: 12,
        };
        let shifts = Some(0x0186_1593); // slli a1, a2, 24
        assert_eq!(origin(0x4185_d513, Xlen::Rv32, shifts), extended);
        // The same amount leaves 40 bits here.
        let computed = Derivation::Computed(vec![register(11)]);
        assert_eq!(origin(0x4185_d513, Xlen::Rv64, shifts), computed);
    }

    #[test]
    fn control_registers_carry_values() {
        // csrrw sp, mscratch, sp
        let step = Step {
            inst: Some((0x3401_1173, 4)),
            ..Step::default()
        };
        let results = explain(&step, Xlen::Rv32, &|_| None).results;
        let (sp, mscratch) = (
            register(2),
            Location::Control {
                hart: 0,
                index: 0x340,
            },
        );
        assert_eq!(
            results,
            [
                (mscratch, Derivation::Copy(sp)),
                (sp, Derivation::Copy(mscratch))
            ]
        );
    }

    #[test]
    fn calls_and_returns_follow_the_abi() {
        for (raw, expected) in [
            (0x0ec0_00ef, Flow::Call),                    // jal
            (0x0000_8067, Flow::Return),                  // ret
            (0x8082, Flow::Return),                       // c.ret
            (0x9582, Flow::Call),                         // c.jalr a1
            (0x0005_8067, Flow::Jump { indirect: true }), // jr a1
            (0xffdf_f06f, Flow::Jump { indirect: false }),
            (0x3020_0073, Flow::TrapReturn),
            (0x0005_0463, Flow::Next), // beqz
        ] {
            assert_eq!(flow(raw, Xlen::Rv64), expected, "{raw:#x}");
        }
    }

    #[test]
    fn a_nan_made_from_a_double_is_no_copy() {
        let fmv = |raw, result| {
            let step = Step {
                inst: Some((raw, 4)),
                registers: vec![(42, result)],
                ..Step::default()
            };
            explain(&step, Xlen::Rv64, &|_| None).results.remove(0).1
        };
        let source = register(43);
        let (single, double) = (0x20b5_8553, 0x22b5_8553); // fmv.s, fmv.d fa0, fa1
        assert_eq!(fmv(single, NAN), Derivation::Computed(vec![source]));
        assert_eq!(fmv(double, NAN), Derivation::Copy(source));
        let one = Format::Single.boxed(0x3f80_0000);
        assert_eq!(fmv(single, one), Derivation::Copy(source));
    }

    #[test]
    fn locations_are_those_of_the_hart_that_made_the_step() {
        let step = Step {
            hart: 2,
            inst: Some((0x3400_9573, 4)), // csrrw a0, mscratch, ra
            ..Step::default()
        };
        let found = explain(&step, Xlen::Rv64, &|_| None);
        let register = |index| Location::Register { hart: 2, index };
        let mscratch = Location::Control {
            hart: 2,
            index: 0x340,
        };
        assert_eq!(found.reads, [register(1), mscratch]);
        let results = [
            (mscratch, Derivation::Copy(register(1))),
            (register(10), Derivation::Copy(mscratch)),
        ];
        assert_eq!(found.results, results);
    }
}
