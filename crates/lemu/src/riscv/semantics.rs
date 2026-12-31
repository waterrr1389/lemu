//! What the instructions mean, stated once.
//!
//! [`execute`] is written against [`Hart`], which does not say what a value
//! is. With numbers it is the interpreter; with text it describes an
//! instruction; with sets of locations it tells what a result depends on. So
//! analyses cannot disagree with execution about what an instruction does.

use super::{
    fpu::{self, FLOAT_RULES},
    inst::{Alu, CsrOp, Fpu, Inst, Op, ROWS, Sources, System, Test, Width},
};
use crate::float::{
    self, Flags, Format, Integer, Rounded, Rounding,
    host::{self, value},
};

/// What instructions act on.
pub trait Hart {
    /// The contents of a register.
    type Value: Clone;
    /// Why an instruction did not complete.
    type Stop;

    /// A number that is part of the instruction, sign-extended.
    fn constant(&mut self, value: i64) -> Self::Value;
    /// `x0` reads as zero.
    fn register(&mut self, index: u8) -> Self::Value;
    /// A write to `x0` has no effect.
    fn set_register(&mut self, index: u8, value: Self::Value);
    /// Address of the instruction plus `offset`.
    fn relative(&mut self, offset: i64) -> Self::Value;
    /// The result of `f` for the low bits of `a` and `b` that `width` names.
    fn compute(&mut self, f: Alu, width: Width, a: Self::Value, b: Self::Value) -> Self::Value;

    /// Where execution goes on: at `offset` from this instruction if the
    /// condition holds, or behind it.
    fn branch(
        &mut self,
        test: Test,
        a: Self::Value,
        b: Self::Value,
        offset: i64,
    ) -> Result<Option<Self::Value>, Self::Stop>;
    /// `target` without its lowest bit, if execution can go on there.
    fn jump(&mut self, target: Self::Value) -> Result<Self::Value, Self::Stop>;

    /// Loads `size` bytes, filled up with their sign or with zeros.
    fn load(
        &mut self,
        addr: Self::Value,
        size: u8,
        signed: bool,
    ) -> Result<Self::Value, Self::Stop>;
    /// Stores the low `size` bytes of `value`.
    fn store(&mut self, addr: Self::Value, size: u8, value: Self::Value) -> Result<(), Self::Stop>;
    /// A sign-extended load that also reserves the address.
    fn load_reserved(&mut self, addr: Self::Value, size: u8) -> Result<Self::Value, Self::Stop>;
    /// Stores if the reservation still holds. Gives 0 on success, else 1.
    fn store_conditional(
        &mut self,
        addr: Self::Value,
        size: u8,
        value: Self::Value,
    ) -> Result<Self::Value, Self::Stop>;
    /// Replaces memory by `f(memory, value)` and gives the old contents.
    fn amo(
        &mut self,
        f: Alu,
        addr: Self::Value,
        size: u8,
        value: Self::Value,
    ) -> Result<Self::Value, Self::Stop>;

    /// Reads a control register and then changes it. Without a `change` it is
    /// only read, which is also allowed for read-only registers.
    fn csr(
        &mut self,
        csr: u16,
        change: Option<(CsrOp, Self::Value)>,
    ) -> Result<Self::Value, Self::Stop>;
    /// Something about the hart itself. Without an error, it goes on with the
    /// next instruction unless this has said otherwise.
    fn system(&mut self, system: System) -> Result<Option<Self::Value>, Self::Stop>;

    /// Stops unless floating point is there and turned on.
    fn need_floats(&mut self) -> Result<(), Self::Stop>;
    /// All 64 bits of a floating point register.
    fn float(&mut self, index: u8) -> Self::Value;
    /// Fills the bits above a number of this format with ones.
    fn set_float(&mut self, index: u8, format: Format, value: Self::Value);
    /// Applies `f` to the contents of registers and raises its flags. The
    /// `rounding` mode is as in the instruction, `None` if it has none.
    fn calculate<const N: usize>(
        &mut self,
        f: Fpu,
        format: Format,
        rounding: Option<u8>,
        operands: [Self::Value; N],
    ) -> Result<Self::Value, Self::Stop>;
}

/// Executes one instruction. When it stops, no register has been written.
/// Otherwise it says where to go on, if that is not behind the instruction.
#[inline(always)]
pub fn execute<H: Hart>(hart: &mut H, inst: &Inst) -> Result<Option<H::Value>, H::Stop> {
    /// Compiles [`perform`] for each row, with its operation as a constant.
    macro_rules! rows {
        ($($row:literal)*) => {{
            const COUNT: usize = [$($row),*].len();
            const { assert!(COUNT == ROWS.len()) };
            match inst.row {
                $($row => perform(hart, inst, const { ROWS[$row].op }),)*
                _ => unreachable!("decoding gives only rows of the table"),
            }
        }};
    }
    rows!(
        0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95 96 97 98 99 100 101 102 103 104 105 106 107 108 109 110 111 112 113 114 115 116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131 132 133 134 135 136 137 138 139 140 141 142 143 144 145 146 147 148 149 150 151 152 153 154 155 156 157 158 159 160 161 162
    )
}

/// The same for an instruction that is not worth a copy of its own.
#[inline(never)]
pub fn execute_any<H: Hart>(hart: &mut H, inst: &Inst) -> Result<Option<H::Value>, H::Stop> {
    perform(hart, inst, inst.op)
}

// Without optimization every copy would have its own place on the stack, which
// takes more than a megabyte.
#[cfg_attr(not(debug_assertions), inline(always))]
fn perform<H: Hart>(hart: &mut H, inst: &Inst, op: Op) -> Result<Option<H::Value>, H::Stop> {
    let imm = i64::from(inst.imm);
    let link = i64::from(inst.len);
    match op {
        Op::Lui => {
            let value = hart.constant(imm);
            hart.set_register(inst.rd, value);
        }
        Op::Auipc => {
            let value = hart.relative(imm);
            hart.set_register(inst.rd, value);
        }
        Op::Jal => {
            let target = hart.relative(imm);
            let target = hart.jump(target)?;
            let link = hart.relative(link);
            hart.set_register(inst.rd, link);
            return Ok(Some(target));
        }
        Op::Jalr => {
            let target = address(hart, inst);
            let target = hart.jump(target)?;
            let link = hart.relative(link);
            hart.set_register(inst.rd, link);
            return Ok(Some(target));
        }
        Op::Branch(test) => {
            let (a, b) = (hart.register(inst.rs1), hart.register(inst.rs2));
            return hart.branch(test, a, b, imm);
        }
        Op::Load { size, signed } => {
            let addr = address(hart, inst);
            let value = hart.load(addr, size, signed)?;
            hart.set_register(inst.rd, value);
        }
        Op::Store { size } => {
            let addr = address(hart, inst);
            let value = hart.register(inst.rs2);
            hart.store(addr, size, value)?;
        }
        Op::Imm(f, width) => {
            let (a, b) = (hart.register(inst.rs1), hart.constant(imm));
            let value = hart.compute(f, width, a, b);
            hart.set_register(inst.rd, value);
        }
        Op::Reg(f, width) => {
            let (a, b) = (hart.register(inst.rs1), hart.register(inst.rs2));
            let value = hart.compute(f, width, a, b);
            hart.set_register(inst.rd, value);
        }
        Op::LoadReserved { size } => {
            let addr = hart.register(inst.rs1);
            let value = hart.load_reserved(addr, size)?;
            hart.set_register(inst.rd, value);
        }
        Op::StoreConditional { size } => {
            let (addr, value) = (hart.register(inst.rs1), hart.register(inst.rs2));
            let failed = hart.store_conditional(addr, size, value)?;
            hart.set_register(inst.rd, failed);
        }
        Op::Amo(f, size) => {
            let (addr, value) = (hart.register(inst.rs1), hart.register(inst.rs2));
            let old = hart.amo(f, addr, size, value)?;
            hart.set_register(inst.rd, old);
        }
        Op::Csr(op) => {
            // Setting or clearing the bits of x0 does not count as a write.
            let writes = op == CsrOp::Write || inst.rs1 != 0;
            let change = writes.then(|| (op, hart.register(inst.rs1)));
            let old = hart.csr(inst.imm as u16, change)?;
            hart.set_register(inst.rd, old);
        }
        Op::CsrImm(op) => {
            let writes = op == CsrOp::Write || inst.rs1 != 0;
            let change = writes.then(|| (op, hart.constant(inst.rs1.into())));
            let old = hart.csr(inst.imm as u16, change)?;
            hart.set_register(inst.rd, old);
        }
        Op::System(system) => return hart.system(system),
        Op::FloatLoad(format) => {
            hart.need_floats()?;
            let addr = address(hart, inst);
            let value = hart.load(addr, format.size(), false)?;
            hart.set_float(inst.rd, format, value);
        }
        Op::FloatStore(format) => {
            hart.need_floats()?;
            let addr = address(hart, inst);
            let value = hart.float(inst.rs2);
            hart.store(addr, format.size(), value)?;
        }
        Op::Float(f, format) => {
            hart.need_floats()?;
            let rounding = f.rounds().then_some(inst.imm as u8 & 7);
            let value = match f.sources() {
                Sources::Integer => {
                    let operands = [hart.register(inst.rs1)];
                    hart.calculate(f, format, rounding, operands)?
                }
                Sources::One => {
                    let operands = [hart.float(inst.rs1)];
                    hart.calculate(f, format, rounding, operands)?
                }
                Sources::Two => {
                    let operands = [inst.rs1, inst.rs2].map(|r| hart.float(r));
                    hart.calculate(f, format, rounding, operands)?
                }
                Sources::Three => {
                    let third = (inst.imm >> 3) as u8;
                    let operands = [inst.rs1, inst.rs2, third].map(|r| hart.float(r));
                    hart.calculate(f, format, rounding, operands)?
                }
            };
            if f.gives_integer() {
                hart.set_register(inst.rd, value);
            } else {
                hart.set_float(inst.rd, format, value);
            }
        }
    }
    Ok(None)
}

#[inline(always)]
fn address<H: Hart>(hart: &mut H, inst: &Inst) -> H::Value {
    let base = hart.register(inst.rs1);
    let offset = hart.constant(inst.imm.into());
    hart.compute(Alu::Add, Width::Full, base, offset)
}

impl Alu {
    /// The result for numbers of 32 bits, in the low half; the rest is zero.
    #[inline(always)]
    pub fn on_u32(self, a: u32, b: u32) -> u32 {
        let (sa, sb) = (a as i32, b as i32);
        match self {
            Self::Add => a.wrapping_add(b),
            Self::Sub => a.wrapping_sub(b),
            Self::Sll => a.wrapping_shl(b),
            Self::Slt => u32::from(sa < sb),
            Self::Sltu => u32::from(a < b),
            Self::Xor => a ^ b,
            Self::Srl => a.wrapping_shr(b),
            Self::Sra => sa.wrapping_shr(b) as u32,
            Self::Or => a | b,
            Self::And => a & b,
            Self::Mul => a.wrapping_mul(b),
            Self::Mulh => ((i64::from(sa) * i64::from(sb)) >> 32) as u32,
            Self::Mulhsu => ((i64::from(sa) * i64::from(b)) >> 32) as u32,
            Self::Mulhu => ((u64::from(a) * u64::from(b)) >> 32) as u32,
            Self::Div if b == 0 => u32::MAX,
            Self::Div => sa.wrapping_div(sb) as u32,
            Self::Divu => a.checked_div(b).unwrap_or(u32::MAX),
            Self::Rem if b == 0 => a,
            Self::Rem => sa.wrapping_rem(sb) as u32,
            Self::Remu => a.checked_rem(b).unwrap_or(a),
            Self::Second => b,
            Self::Min => sa.min(sb) as u32,
            Self::Max => sa.max(sb) as u32,
            Self::Minu => a.min(b),
            Self::Maxu => a.max(b),
        }
    }

    /// The result for numbers of 64 bits.
    #[inline(always)]
    pub fn on_u64(self, a: u64, b: u64) -> u64 {
        let (sa, sb) = (a as i64, b as i64);
        match self {
            Self::Add => a.wrapping_add(b),
            Self::Sub => a.wrapping_sub(b),
            Self::Sll => a.wrapping_shl(b as u32),
            Self::Slt => u64::from(sa < sb),
            Self::Sltu => u64::from(a < b),
            Self::Xor => a ^ b,
            Self::Srl => a.wrapping_shr(b as u32),
            Self::Sra => sa.wrapping_shr(b as u32) as u64,
            Self::Or => a | b,
            Self::And => a & b,
            Self::Mul => a.wrapping_mul(b),
            Self::Mulh => ((i128::from(sa) * i128::from(sb)) >> 64) as u64,
            Self::Mulhsu => ((i128::from(sa) * i128::from(b)) >> 64) as u64,
            Self::Mulhu => ((u128::from(a) * u128::from(b)) >> 64) as u64,
            Self::Div if b == 0 => u64::MAX,
            Self::Div => sa.wrapping_div(sb) as u64,
            Self::Divu => a.checked_div(b).unwrap_or(u64::MAX),
            Self::Rem if b == 0 => a,
            Self::Rem => sa.wrapping_rem(sb) as u64,
            Self::Remu => a.checked_rem(b).unwrap_or(a),
            Self::Second => b,
            Self::Min => sa.min(sb) as u64,
            Self::Max => sa.max(sb) as u64,
            Self::Minu => a.min(b),
            Self::Maxu => a.max(b),
        }
    }
}

/// The integer for a number, as a register holds it: all of 32 bits are
/// sign-extended, also unsigned ones. Not inlined, so that the loop of the interpreter
/// stays small.
#[inline(never)]
fn to_integer(format: Format, rounding: Rounding, to: Integer, number: u64, host: bool) -> Rounded {
    let shortcut = if host {
        host::to_integer(format, rounding, to, number)
    } else {
        None
    };
    let (bits, flags) = match shortcut {
        Some(result) => result,
        None => float::to_integer(FLOAT_RULES, format, rounding, to, number),
    };
    let bits = match to {
        Integer::I32 | Integer::U32 => bits as i32 as u64,
        Integer::I64 | Integer::U64 => bits,
    };
    (bits, flags)
}

impl Fpu {
    /// The result by the arithmetic of the host, if there is a shortcut for it.
    /// Flags that are `raised` already may be missing. The one for integers is in
    /// [`to_integer`].
    #[inline(always)]
    fn shortcut(
        self,
        format: Format,
        rounding: Rounding,
        raised: Flags,
        operands: &[u64],
    ) -> Option<Rounded> {
        let number = |i: usize| format.unboxed(operands[i]);
        let sign = float::negate(format, 0);
        if raised.0 & Flags::INEXACT.0 != 0 {
            let value = match self {
                Self::Add => value::add(format, rounding, number(0), number(1)),
                Self::Sub => {
                    let subtrahend = float::negate(format, number(1));
                    value::add(format, rounding, number(0), subtrahend)
                }
                Self::Mul => value::multiply(format, rounding, number(0), number(1)),
                Self::Div => value::divide(format, rounding, number(0), number(1)),
                Self::Sqrt => value::square_root(format, rounding, number(0)),
                Self::MulAdd {
                    negate_product,
                    negate_sum,
                } => {
                    let a = number(0) ^ if negate_product { sign } else { 0 };
                    let c = number(2) ^ if negate_sum { sign } else { 0 };
                    value::multiply_add(format, rounding, a, number(1), c)
                }
                _ => None,
            };
            if let Some(value) = value {
                return Some((value, Flags::NONE));
            }
        }
        match self {
            Self::Add => host::add(format, rounding, number(0), number(1)),
            Self::Sub => {
                let subtrahend = float::negate(format, number(1));
                host::add(format, rounding, number(0), subtrahend)
            }
            Self::Mul => host::multiply(format, rounding, number(0), number(1)),
            Self::Div => host::divide(format, rounding, number(0), number(1)),
            Self::Sqrt => host::square_root(format, rounding, number(0)),
            Self::MulAdd {
                negate_product,
                negate_sum,
            } => {
                let a = number(0) ^ if negate_product { sign } else { 0 };
                let c = number(2) ^ if negate_sum { sign } else { 0 };
                host::multiply_add(format, rounding, a, number(1), c)
            }
            Self::Convert(from) => host::convert(from, format, rounding, from.unboxed(operands[0])),
            Self::FromInteger(from) => host::from_integer(format, rounding, from, operands[0]),
            _ => None,
        }
    }

    /// The result for the contents of registers, as many as the function has.
    /// Integers are sign-extended to 64 bits. Flags that are `raised` already may
    /// be missing. `host` says that shortcuts through its arithmetic
    /// can be taken, which makes no other difference.
    #[inline(always)]
    pub fn on(
        self,
        format: Format,
        rounding: Rounding,
        raised: Flags,
        operands: &[u64],
        host: bool,
    ) -> Rounded {
        if host && let Some(result) = self.shortcut(format, rounding, raised, operands) {
            return result;
        }
        let number = |i: usize| format.unboxed(operands[i]);
        let sign = float::negate(format, 0);
        let exact = |bits: u64| (bits, Flags::NONE);
        let signed = |by: u64| exact(number(0) & !sign | by & sign);
        let truth = |(holds, flags): (bool, Flags)| (u64::from(holds), flags);
        match self {
            Self::Add => float::add(FLOAT_RULES, format, rounding, number(0), number(1)),
            Self::Sub => float::subtract(FLOAT_RULES, format, rounding, number(0), number(1)),
            Self::Mul => float::multiply(FLOAT_RULES, format, rounding, number(0), number(1)),
            Self::Div => float::divide(FLOAT_RULES, format, rounding, number(0), number(1)),
            Self::Sqrt => float::square_root(FLOAT_RULES, format, rounding, number(0)),
            Self::MulAdd {
                negate_product,
                negate_sum,
            } => {
                let a = number(0) ^ if negate_product { sign } else { 0 };
                let c = number(2) ^ if negate_sum { sign } else { 0 };
                float::multiply_add(FLOAT_RULES, format, rounding, a, number(1), c)
            }
            Self::Sign => signed(number(1)),
            Self::SignNot => signed(!number(1)),
            Self::SignXor => signed(number(0) ^ number(1)),
            Self::Min => float::minimum(FLOAT_RULES, format, number(0), number(1)),
            Self::Max => float::maximum(FLOAT_RULES, format, number(0), number(1)),
            Self::Equal => truth(float::equal(FLOAT_RULES, format, number(0), number(1))),
            Self::Less => truth(float::less(FLOAT_RULES, format, number(0), number(1))),
            Self::LessOrEqual => truth(float::less_or_equal(
                FLOAT_RULES,
                format,
                number(0),
                number(1),
            )),
            Self::Classify => exact(fpu::classify(format, number(0))),
            Self::Convert(from) => float::convert(
                FLOAT_RULES,
                from,
                format,
                rounding,
                from.unboxed(operands[0]),
            ),
            Self::ToInteger(to) => to_integer(format, rounding, to, number(0), host),
            Self::FromInteger(from) => {
                float::from_integer(FLOAT_RULES, format, rounding, from, operands[0])
            }
            // Whatever the register holds, boxed or not.
            Self::BitsToInteger | Self::BitsFromInteger => exact(match format {
                Format::Single => operands[0] as i32 as u64,
                Format::Double => operands[0],
            }),
        }
    }
}

impl Test {
    /// For 64-bit numbers. Narrower ones must be sign-extended, which keeps
    /// their unsigned order too.
    #[inline(always)]
    pub fn holds(self, a: u64, b: u64) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => (a as i64) < b as i64,
            Self::Ge => a as i64 >= b as i64,
            Self::Ltu => a < b,
            Self::Geu => a >= b,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_of_32_bits_are_sign_extended_with_and_without_the_host() {
        for (to, number, expected) in [
            (Integer::U32, 3e9, 0xffff_ffff_b2d0_5e00),
            (Integer::I32, -2.0, 0xffff_ffff_ffff_fffe),
        ] {
            let single = Format::Single.boxed((number as f32).to_bits().into());
            let double = f64::to_bits(number);
            for (format, operand) in [(Format::Single, single), (Format::Double, double)] {
                for host in [true, false] {
                    let f = Fpu::ToInteger(to);
                    let found = f.on(format, Rounding::TowardZero, Flags::NONE, &[operand], host);
                    assert_eq!(found, (expected, Flags::NONE), "{to:?} {format:?} {host}");
                }
            }
        }
    }
}
