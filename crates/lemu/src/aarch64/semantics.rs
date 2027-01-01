//! What the instructions mean, stated once.
//!
//! [`execute`] is written against [`Hart`], which does not say what a value is.
//! With numbers it is the interpreter; with values that know their origin it
//! tells what a result depends on. So analyses cannot disagree with execution
//! about what an instruction does.

use super::{
    inst::{
        Accumulation, Alu, Arithmetic, Choice, Exception, Float, Inst, Jump, Lanes, Mode, Modifier,
        Narrowing, NewSign, OfNumber, Op, Other, Part, Permutation, ROWS, Relation, Rest, Second,
        Shift, Structure, Update, Vector, Width,
    },
    lanes,
    sysreg::{DAIF, SPSEL},
};
use crate::float::{
    self, Flags, Format, HalfPrecision, Integer, NanResult, NanToInteger, Rounded, Rounding, Rules,
    Subnormals, Tininess,
};
use std::cmp::Ordering;

/// What an analysis can take a computed value for. It makes no difference to
/// the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Made {
    /// Something new.
    Computed,
    /// The first operand, perhaps extended or cut to its low bytes.
    Copied,
    /// The first operand with another half of a constant put in. If an
    /// instruction before made the first half, the whole is a constant.
    Completed,
}

/// What a load or store asks for besides its bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Nothing.
    Plain,
    /// The address has to be aligned in any memory.
    Ordered,
    /// It is allowed what EL0 is allowed.
    Unprivileged,
}

/// The elements of a structure as they follow each other in memory, and zeros behind them.
/// There are at most 64: the bytes of four registers.
pub type Elements<V> = [V; 64];

/// What instructions act on.
pub trait Hart {
    /// The contents of a register, of 64 bits.
    type Value: Clone;
    /// Why an instruction did not complete.
    type Stop;

    /// A number that is part of the instruction.
    fn constant(&mut self, value: u64) -> Self::Value;
    /// Number 31 reads as zero.
    fn register(&mut self, index: u8) -> Self::Value;
    /// A write to number 31 has no effect.
    fn set_register(&mut self, index: u8, value: Self::Value);
    /// Half of a vector register: number 2 *n* has the low bits of V*n*, and the next one
    /// the high ones.
    fn vector(&mut self, half: u8) -> Self::Value;
    /// Changes such a half.
    fn set_vector(&mut self, half: u8, value: Self::Value);
    /// Fails if the program may not use floating point and vectors now.
    fn need_vectors(&mut self) -> Result<(), Self::Stop>;
    /// The stack pointer in use.
    fn stack_pointer(&mut self) -> Self::Value;
    /// Changes the stack pointer in use.
    fn set_stack_pointer(&mut self, value: Self::Value);
    /// The same as the base of an access, for which it may have to be aligned.
    fn stack_base(&mut self) -> Result<Self::Value, Self::Stop>;
    /// The flags N, Z, C and V in bits 31 to 28.
    fn flags(&mut self) -> Self::Value;
    /// Replaces all flags.
    fn set_flags(&mut self, value: Self::Value);
    /// `base` plus `offset`, where the base is the address of the instruction, or
    /// of the 4 KiB that it is in.
    fn relative(&mut self, page: bool, offset: u64) -> Self::Value;

    /// The result of `f` for the low bits of `a` and `b` that `width` names.
    fn alu(&mut self, f: Alu, width: Width, a: Self::Value, b: Self::Value) -> Self::Value;
    /// The result of any other function of values and nothing else.
    fn compute<const N: usize>(
        &mut self,
        made: Made,
        operands: [Self::Value; N],
        f: impl FnOnce([u64; N]) -> u64,
    ) -> Self::Value;
    /// The result of `f`, which also gets `FPCR`, and gives the bits that it sets in `FPSR`
    /// besides a number. No bit there is cleared.
    fn compute_float<const N: usize>(
        &mut self,
        operands: [Self::Value; N],
        f: impl FnOnce([u64; N], u64) -> (u64, u64),
    ) -> Self::Value;
    /// The results of `f` for some halves of a vector register, each with the operands that it
    /// is made from. `f` also gets the number of the half, from 0 on: two halves can need
    /// different lanes of the same operands. Where it says that a lane has saturated, QC is set
    /// in `FPSR`. It is never cleared. None of this depends on `FPCR`.
    fn compute_saturated<const N: usize, const M: usize>(
        &mut self,
        operands: [[Self::Value; N]; M],
        f: impl Fn(u8, [u64; N]) -> (u64, bool),
    ) -> [Self::Value; M];
    /// The same for numbers for floating point: `f` also gets `FPCR`, and gives the bits that it
    /// sets in `FPSR` for a half. Those of all halves are set together.
    fn compute_float_halves<const N: usize, const M: usize>(
        &mut self,
        operands: [[Self::Value; N]; M],
        f: impl Fn(u8, [u64; N], u64) -> (u64, u64),
    ) -> [Self::Value; M];
    /// Where execution goes on: at `offset` from this instruction if `taken` is
    /// not zero, or behind it.
    fn branch(&mut self, taken: Self::Value, offset: u64) -> Option<Self::Value>;

    /// Loads `size` bytes, zero-extended.
    fn load(&mut self, addr: Self::Value, size: u8, way: Way) -> Result<Self::Value, Self::Stop>;
    /// Stores the low `size` bytes of `value`.
    fn store(
        &mut self,
        addr: Self::Value,
        size: u8,
        way: Way,
        value: Self::Value,
    ) -> Result<(), Self::Stop>;
    /// Loads numbers of `size` bytes that follow each other, all of them or none. Where
    /// it has to be aligned, the address is a multiple of `unit` bytes: a register that
    /// is loaded as several numbers is one access.
    fn load_several<const N: usize>(
        &mut self,
        addr: Self::Value,
        size: u8,
        unit: u8,
    ) -> Result<[Self::Value; N], Self::Stop>;
    /// The same for a store.
    fn store_several<const N: usize>(
        &mut self,
        addr: Self::Value,
        size: u8,
        unit: u8,
        values: [Self::Value; N],
    ) -> Result<(), Self::Stop>;
    /// Loads `count` elements of a structure, all of them or none. Each is an access of
    /// `size` bytes, and aligned by that.
    ///
    /// The number is no constant, unlike that of [`load_several`](Self::load_several): with
    /// a copy for each of them the compiler inlines less of the integer instructions.
    fn load_elements(
        &mut self,
        addr: Self::Value,
        size: u8,
        count: usize,
    ) -> Result<Elements<Self::Value>, Self::Stop>;
    /// The same for a store.
    fn store_elements(
        &mut self,
        addr: Self::Value,
        size: u8,
        count: usize,
        elements: Elements<Self::Value>,
    ) -> Result<(), Self::Stop>;
    /// Loads one number, or two that are aligned together, and marks the place.
    /// Without a second one its value is zero.
    fn load_exclusive(
        &mut self,
        addr: Self::Value,
        size: u8,
        pair: bool,
    ) -> Result<[Self::Value; 2], Self::Stop>;
    /// Stores if the mark is still there, and removes it. Gives 0 on success,
    /// else 1.
    fn store_exclusive(
        &mut self,
        addr: Self::Value,
        size: u8,
        pair: bool,
        values: [Self::Value; 2],
    ) -> Result<Self::Value, Self::Stop>;
    /// Removes the mark.
    fn clear_exclusive(&mut self);
    /// Replaces memory by `f(memory, value)` and gives the old contents.
    fn atomic(
        &mut self,
        f: Update,
        addr: Self::Value,
        size: u8,
        value: Self::Value,
    ) -> Result<Self::Value, Self::Stop>;
    /// Replaces one or two numbers in memory by `new` if they are the `expected`
    /// ones, and gives what was there.
    fn compare_swap(
        &mut self,
        addr: Self::Value,
        size: u8,
        pair: bool,
        expected: [Self::Value; 2],
        new: [Self::Value; 2],
    ) -> Result<[Self::Value; 2], Self::Stop>;

    /// Reads a system register, if the program may.
    fn control(&mut self, number: u16) -> Result<Self::Value, Self::Stop>;
    /// Changes one, if the program may.
    fn set_control(&mut self, number: u16, value: Self::Value) -> Result<(), Self::Stop>;
    /// An operation on caches or translations.
    fn maintain(&mut self, number: u16, operand: Self::Value) -> Result<(), Self::Stop>;
    /// An instruction that asks for an exception. The machine may do what the
    /// handler would, and then the instruction completes.
    fn exception(&mut self, kind: Exception, number: u16) -> Result<(), Self::Stop>;
    /// Waits for an interrupt or an event, or sends one, for the hints that do.
    fn hint(&mut self, number: u16) -> Result<(), Self::Stop>;
    /// What the architecture calls UNDEFINED.
    fn undefined(&mut self) -> Self::Stop;
    /// Goes back to where an exception came from, and says where that is.
    fn exception_return(&mut self) -> Result<Self::Value, Self::Stop>;
}

/// Executes one instruction. When it stops, no register has been written.
/// Otherwise it says where to go on, if that is not behind the instruction.
#[inline(always)]
pub fn execute<H: Hart>(hart: &mut H, inst: &Inst) -> Result<Option<H::Value>, H::Stop> {
    /// Compiles [`perform`] for each row, with its operation as a constant.
    macro_rules! rows {
        ($($row:literal)*) => {
            match inst.row {
                $($row => perform(hart, inst, const { &ROWS[$row].op }),)*
                // Atomic instructions, of which there are many and few are
                // executed, and those with vector registers.
                _ => execute_any(hart, inst),
            }
        };
    }
    rows!(
        0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95 96 97 98 99 100 101 102 103 104 105 106 107 108 109 110 111 112 113 114 115 116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131 132 133 134 135 136 137 138 139 140 141 142 143 144 145 146 147 148 149 150 151 152 153 154 155 156 157 158 159 160 161 162 163 164 165 166 167 168 169 170 171 172 173 174 175 176 177 178 179 180 181 182 183 184 185 186 187 188 189 190 191 192 193 194 195 196 197 198 199 200 201 202 203 204 205 206 207 208 209 210 211 212 213 214 215 216 217 218 219 220 221 222 223 224 225 226 227 228 229 230 231 232 233 234 235 236 237 238 239 240 241 242 243 244 245 246 247 248 249 250 251 252 253 254 255 256 257 258 259 260
    )
}

/// The same for an instruction that is not worth a copy of its own.
#[inline(never)]
pub fn execute_any<H: Hart>(hart: &mut H, inst: &Inst) -> Result<Option<H::Value>, H::Stop> {
    perform(hart, inst, &inst.op)
}

// Without optimization every copy would have its own place on the stack, which
// takes more than a megabyte.
//
// The operation is a reference to a constant. By value, WebAssembly would get it as a copy in
// memory. The compiler does not see through that while it inlines, so every copy would have
// what all other operations do, and the web page would take many minutes to compile.
#[cfg_attr(not(debug_assertions), inline(always))]
fn perform<H: Hart>(hart: &mut H, inst: &Inst, op: &Op) -> Result<Option<H::Value>, H::Stop> {
    let Inst { rd, rn, rm, ra, .. } = *inst;
    let (imm, amount) = (inst.imm, inst.amount);
    match *op {
        Op::Adr { page } => {
            let value = hart.relative(page, imm);
            hart.set_register(rd, value);
        }
        Op::Move(_) => {
            let value = hart.constant(imm);
            hart.set_register(rd, value);
        }
        Op::MoveKeep(width) => {
            let old = hart.register(rd);
            let value = hart.compute(Made::Completed, [old], |[old]| {
                width.cut(old & !(0xffff << amount) | imm)
            });
            hart.set_register(rd, value);
        }
        Op::Alu {
            f,
            second,
            flags,
            width,
        } => {
            let a = if op.rn_is_sp() && rn == 31 {
                hart.stack_pointer()
            } else {
                hart.register(rn)
            };
            let b = match second {
                Second::Immediate => hart.constant(imm),
                Second::Register | Second::Extension => modified(hart, inst, width),
            };
            if flags {
                let operands = [a.clone(), b.clone()];
                let nzcv = hart.compute(Made::Computed, operands, |[a, b]| f.flags(width, a, b));
                hart.set_flags(nzcv);
            }
            let value = hart.alu(f, width, a, b);
            if op.rd_is_sp() && rd == 31 {
                hart.set_stack_pointer(value);
            } else {
                hart.set_register(rd, value);
            }
        }
        Op::Carry { sub, flags, width } => {
            let operands = [hart.register(rn), hart.register(rm), hart.flags()];
            let add = move |[a, b, nzcv]: [u64; 3]| {
                let b = if sub { !b } else { b };
                add_with_carry(width, a, b, nzcv & CARRY != 0)
            };
            if flags {
                let nzcv = hart.compute(Made::Computed, operands.clone(), |all| add(all).1);
                hart.set_flags(nzcv);
            }
            let value = hart.compute(Made::Computed, operands, |all| add(all).0);
            hart.set_register(rd, value);
        }
        Op::CompareIf {
            sub,
            immediate,
            width,
        } => {
            let b = match immediate {
                true => hart.constant(imm),
                false => hart.register(rm),
            };
            let operands = [hart.flags(), hart.register(rn), b];
            let (f, cond) = (if sub { Alu::Sub } else { Alu::Add }, inst.cond);
            let nzcv = hart.compute(Made::Computed, operands, |[nzcv, a, b]| {
                match holds(cond, nzcv) {
                    true => f.flags(width, a, b),
                    false => u64::from(amount) << 28,
                }
            });
            hart.set_flags(nzcv);
        }
        Op::Select { other, width } => {
            let operands = [hart.flags(), hart.register(rn), hart.register(rm)];
            let cond = inst.cond;
            let value = hart.compute(Made::Computed, operands, |[nzcv, a, b]| {
                let b = match other {
                    Other::Same => b,
                    Other::PlusOne => b.wrapping_add(1),
                    Other::Inverted => !b,
                    Other::Negated => b.wrapping_neg(),
                };
                width.cut(if holds(cond, nzcv) { a } else { b })
            });
            hart.set_register(rd, value);
        }
        Op::Bitfield { rest, width } => {
            let source = hart.register(rn);
            let (r, s) = (imm as u8, amount);
            let value = if rest == Rest::Kept {
                let old = hart.register(rd);
                hart.compute(Made::Computed, [source, old], |[source, old]| {
                    let (moved, field) = move_field(width, source, r, s);
                    old & !field & width.cut(u64::MAX) | moved
                })
            } else {
                let made = match (r, s) {
                    (0, 7 | 15 | 31 | 63) => Made::Copied,
                    _ => Made::Computed,
                };
                hart.compute(made, [source], |[source]| {
                    let (moved, field) = move_field(width, source, r, s);
                    let sign = rest == Rest::Sign && source >> s & 1 == 1;
                    // Above the highest bit of the field.
                    let above = !(field | field.wrapping_sub(1));
                    width.cut(if sign { moved | above } else { moved })
                })
            };
            hart.set_register(rd, value);
        }
        Op::Extract(width) => {
            let operands = [hart.register(rn), hart.register(rm)];
            let value = hart.compute(Made::Computed, operands, |[high, low]| match width {
                Width::W => {
                    let both = high << 32 | low & 0xffff_ffff;
                    width.cut(both >> amount)
                }
                Width::X => {
                    let both = u128::from(high) << 64 | u128::from(low);
                    (both >> amount) as u64
                }
            });
            hart.set_register(rd, value);
        }
        Op::ShiftBy(shift, width) => {
            let operands = [hart.register(rn), hart.register(rm)];
            let value = hart.compute(Made::Computed, operands, |[a, b]| {
                shift.on(width, a, b as u8 % width.bits())
            });
            hart.set_register(rd, value);
        }
        Op::Multiply { sub, width } => {
            let operands = [hart.register(rn), hart.register(rm), hart.register(ra)];
            let value = hart.compute(Made::Computed, operands, |[a, b, c]| {
                let product = a.wrapping_mul(b);
                width.cut(accumulate(sub, c, product))
            });
            hart.set_register(rd, value);
        }
        Op::MultiplyLong { signed, sub } => {
            let operands = [hart.register(rn), hart.register(rm), hart.register(ra)];
            let value = hart.compute(Made::Computed, operands, |[a, b, c]| {
                let wide = |value| extend(value, 4, signed);
                accumulate(sub, c, wide(a).wrapping_mul(wide(b)))
            });
            hart.set_register(rd, value);
        }
        Op::MultiplyHigh { signed } => {
            let operands = [hart.register(rn), hart.register(rm)];
            let value = hart.compute(Made::Computed, operands, |[a, b]| match signed {
                true => ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64,
                false => ((u128::from(a) * u128::from(b)) >> 64) as u64,
            });
            hart.set_register(rd, value);
        }
        Op::Divide { signed, width } => {
            let operands = [hart.register(rn), hart.register(rm)];
            let value = hart.compute(Made::Computed, operands, |[a, b]| {
                let size = width.bits() / 8;
                let (a, b) = (extend(a, size, signed), extend(b, size, signed));
                width.cut(match (b, signed) {
                    (0, _) => 0,
                    (_, true) => (a as i64).wrapping_div(b as i64) as u64,
                    (_, false) => a / b,
                })
            });
            hart.set_register(rd, value);
        }
        Op::Crc32 { castagnoli, size } => {
            let operands = [hart.register(rn), hart.register(rm)];
            let value = hart.compute(Made::Computed, operands, |[sum, data]| {
                crc32(castagnoli, sum as u32, data, size).into()
            });
            hart.set_register(rd, value);
        }
        Op::ReverseBits(width) => {
            let operand = hart.register(rn);
            let value = hart.compute(Made::Computed, [operand], |[a]| {
                a.reverse_bits() >> (64 - width.bits())
            });
            hart.set_register(rd, value);
        }
        Op::ReverseBytes { size, width } => {
            let operand = hart.register(rn);
            let value = hart.compute(Made::Computed, [operand], |[a]| {
                width.cut(match size {
                    2 => (a & 0x00ff_00ff_00ff_00ff) << 8 | a >> 8 & 0x00ff_00ff_00ff_00ff,
                    4 => a.swap_bytes().rotate_left(32),
                    _ => a.swap_bytes(),
                })
            });
            hart.set_register(rd, value);
        }
        Op::CountZeros(width) => {
            let operand = hart.register(rn);
            let value = hart.compute(Made::Computed, [operand], |[a]| {
                let a = width.cut(a);
                u64::from(a.leading_zeros()) - u64::from(64 - width.bits())
            });
            hart.set_register(rd, value);
        }
        Op::CountSigns(width) => {
            let operand = hart.register(rn);
            let value = hart.compute(Made::Computed, [operand], |[a]| {
                let a = extend(a, width.bits() / 8, true) as i64;
                let equal = (a ^ a >> 1).leading_zeros();
                // The highest bit is always equal to itself.
                u64::from(equal - 1) - u64::from(64 - width.bits())
            });
            hart.set_register(rd, value);
        }

        Op::Branch { link } => {
            let target = hart.relative(false, imm);
            if link {
                let link = hart.relative(false, 4);
                hart.set_register(30, link);
            }
            return Ok(Some(target));
        }
        Op::BranchIf => {
            let cond = inst.cond;
            // The last two always hold.
            let taken = if cond >= 14 {
                hart.constant(1)
            } else {
                let flags = hart.flags();
                hart.compute(Made::Computed, [flags], |[nzcv]| holds(cond, nzcv).into())
            };
            return Ok(hart.branch(taken, imm));
        }
        Op::BranchOnZero { zero, width } => {
            let value = hart.register(rd);
            let taken = hart.compute(Made::Computed, [value], |[value]| {
                u64::from((width.cut(value) == 0) == zero)
            });
            return Ok(hart.branch(taken, imm));
        }
        Op::BranchOnBit { set } => {
            let value = hart.register(rd);
            let taken = hart.compute(Made::Computed, [value], |[value]| {
                u64::from((value >> amount & 1 == 1) == set)
            });
            return Ok(hart.branch(taken, imm));
        }
        Op::BranchRegister(jump) => {
            let target = hart.register(rn);
            if jump == Jump::Call {
                let link = hart.relative(false, 4);
                hart.set_register(30, link);
            }
            return Ok(Some(target));
        }

        Op::Exception(kind) => hart.exception(kind, imm as u16)?,
        Op::ExceptionReturn => return hart.exception_return().map(Some),
        Op::Hint => hart.hint(imm as u16)?,
        // One processor that executes instructions one after another needs no
        // barriers.
        Op::Barrier(_) | Op::Prefetch => {}
        Op::ClearExclusive => hart.clear_exclusive(),
        Op::SetState => match amount {
            // SPSel
            0o05 => {
                let value = hart.constant(imm);
                hart.set_control(SPSEL, value)?;
            }
            // DAIFSet and DAIFClr
            0o36 | 0o37 => {
                let old = hart.control(DAIF)?;
                let bits = imm << 6;
                let value = hart.compute(Made::Computed, [old], |[old]| match amount {
                    0o36 => old | bits,
                    _ => old & !bits,
                });
                hart.set_control(DAIF, value)?;
            }
            _ => return Err(hart.undefined()),
        },
        Op::System => {
            let operand = hart.register(rd);
            hart.maintain(imm as u16, operand)?;
        }
        // None of them exists without optional features.
        Op::SystemResult => return Err(hart.undefined()),
        Op::ReadControl => {
            let value = hart.control(imm as u16)?;
            hart.set_register(rd, value);
        }
        Op::WriteControl => {
            let value = hart.register(rd);
            hart.set_control(imm as u16, value)?;
        }

        Op::Load {
            size,
            signed,
            width,
            mode,
            unprivileged,
        } => {
            if mode.writes_back() && rn == rd && rn != 31 {
                return Err(hart.undefined());
            }
            let (addr, base) = address(hart, inst, mode)?;
            let mut value = hart.load(addr, size, way(unprivileged))?;
            if signed {
                value = hart.compute(Made::Copied, [value], |[value]| {
                    width.cut(extend(value, size, true))
                });
            }
            hart.set_register(rd, value);
            set_base(hart, rn, base);
        }
        Op::Store {
            size,
            mode,
            unprivileged,
        } => {
            if mode.writes_back() && rn == rd && rn != 31 {
                return Err(hart.undefined());
            }
            let (addr, base) = address(hart, inst, mode)?;
            let value = hart.register(rd);
            hart.store(addr, size, way(unprivileged), value)?;
            set_base(hart, rn, base);
        }
        Op::LoadPair { size, signed, mode } => {
            if rd == ra || mode.writes_back() && (rn == rd || rn == ra) && rn != 31 {
                return Err(hart.undefined());
            }
            let (addr, base) = address(hart, inst, mode)?;
            let mut values = hart.load_several(addr, size, size)?;
            if signed {
                values = values.map(|value| {
                    hart.compute(Made::Copied, [value], |[value]| extend(value, size, true))
                });
            }
            let [first, second] = values;
            hart.set_register(rd, first);
            hart.set_register(ra, second);
            set_base(hart, rn, base);
        }
        Op::StorePair { size, mode } => {
            if mode.writes_back() && (rn == rd || rn == ra) && rn != 31 {
                return Err(hart.undefined());
            }
            let (addr, base) = address(hart, inst, mode)?;
            let values = [hart.register(rd), hart.register(ra)];
            hart.store_several(addr, size, size, values)?;
            set_base(hart, rn, base);
        }
        // The number of a vector register has nothing to do with that of the base, so
        // writeback is always defined.
        Op::LoadVector { size, mode } => {
            hart.need_vectors()?;
            let (addr, base) = address(hart, inst, mode)?;
            let value = match size {
                16 => hart.load_several(addr, 8, 16)?,
                _ => [hart.load(addr, size, Way::Plain)?, hart.constant(0)],
            };
            set_vectors(hart, rd, value);
            set_base(hart, rn, base);
        }
        Op::StoreVector { size, mode } => {
            hart.need_vectors()?;
            let (addr, base) = address(hart, inst, mode)?;
            let [low, high] = vector(hart, rd, size);
            match size {
                16 => hart.store_several(addr, 8, 16, [low, high])?,
                _ => hart.store(addr, size, Way::Plain, low)?,
            }
            set_base(hart, rn, base);
        }
        Op::LoadVectorPair { size, mode } => {
            if rd == ra {
                return Err(hart.undefined());
            }
            hart.need_vectors()?;
            let (addr, base) = address(hart, inst, mode)?;
            let [first, second] = match size {
                16 => {
                    let [a, b, c, d] = hart.load_several(addr, 8, 16)?;
                    [[a, b], [c, d]]
                }
                _ => {
                    let values: [_; 2] = hart.load_several(addr, size, size)?;
                    values.map(|low| [low, hart.constant(0)])
                }
            };
            set_vectors(hart, rd, first);
            set_vectors(hart, ra, second);
            set_base(hart, rn, base);
        }
        Op::StoreVectorPair { size, mode } => {
            hart.need_vectors()?;
            let (addr, base) = address(hart, inst, mode)?;
            let [[a, b], [c, d]] = [rd, ra].map(|register| vector(hart, register, size));
            match size {
                16 => hart.store_several(addr, 8, 16, [a, b, c, d])?,
                _ => hart.store_several(addr, size, size, [a, c])?,
            }
            set_base(hart, rn, base);
        }
        Op::LoadStructure(structure) => {
            hart.need_vectors()?;
            let (addr, base) = structure_address(hart, inst, structure)?;
            load_structure(hart, inst, structure, addr)?;
            set_base(hart, rn, base);
        }
        Op::StoreStructure(structure) => {
            hart.need_vectors()?;
            let (addr, base) = structure_address(hart, inst, structure)?;
            store_structure(hart, inst, structure, addr)?;
            set_base(hart, rn, base);
        }
        Op::Float(float) => compute_numbers(hart, inst, float)?,
        Op::Vector(vector) => compute_lanes(hart, inst, vector)?,
        Op::LoadAcquire { size } => {
            let addr = base(hart, rn)?;
            let value = hart.load(addr, size, Way::Ordered)?;
            hart.set_register(rd, value);
        }
        Op::StoreRelease { size } => {
            let addr = base(hart, rn)?;
            let value = hart.register(rd);
            hart.store(addr, size, Way::Ordered, value)?;
        }
        Op::LoadExclusive { size, pair, .. } => {
            if pair && rd == ra {
                return Err(hart.undefined());
            }
            let addr = base(hart, rn)?;
            let [first, second] = hart.load_exclusive(addr, size, pair)?;
            hart.set_register(rd, first);
            if pair {
                hart.set_register(ra, second);
            }
        }
        Op::StoreExclusive { size, pair, .. } => {
            if rm == rd || pair && rm == ra || rm == rn && rn != 31 {
                return Err(hart.undefined());
            }
            let addr = base(hart, rn)?;
            let values = pair_of(hart, pair, rd, ra);
            let failed = hart.store_exclusive(addr, size, pair, values)?;
            hart.set_register(rm, failed);
        }
        Op::CompareSwap { size, pair, .. } => {
            let addr = base(hart, rn)?;
            let expected = pair_of(hart, pair, rm, rm + 1);
            let new = pair_of(hart, pair, rd, rd + 1);
            let [first, second] = hart.compare_swap(addr, size, pair, expected, new)?;
            hart.set_register(rm, first);
            if pair {
                hart.set_register(rm + 1, second);
            }
        }
        Op::Atomic { f, size, .. } => {
            let addr = base(hart, rn)?;
            let value = hart.register(rm);
            let old = hart.atomic(f, addr, size, value)?;
            hart.set_register(rd, old);
        }
    }
    Ok(None)
}

/// How a load or store that is not ordered is done.
#[inline(always)]
fn way(unprivileged: bool) -> Way {
    match unprivileged {
        true => Way::Unprivileged,
        false => Way::Plain,
    }
}

/// One register, or two for an instruction that has a `pair`.
#[inline(always)]
fn pair_of<H: Hart>(hart: &mut H, pair: bool, first: u8, second: u8) -> [H::Value; 2] {
    let value = hart.register(first);
    let second = match pair {
        true => hart.register(second),
        false => hart.constant(0),
    };
    [value, second]
}

/// Both halves of a vector register. The high one is only read if the low `size` bytes
/// reach into it, and otherwise zero.
#[inline(always)]
fn vector<H: Hart>(hart: &mut H, register: u8, size: u8) -> [H::Value; 2] {
    let low = hart.vector(2 * register);
    let high = match size {
        16 => hart.vector(2 * register + 1),
        _ => hart.constant(0),
    };
    [low, high]
}

#[inline(always)]
fn set_vectors<H: Hart>(hart: &mut H, register: u8, [low, high]: [H::Value; 2]) {
    hart.set_vector(2 * register, low);
    hart.set_vector(2 * register + 1, high);
}

/// The register that an address begins with.
#[inline(always)]
fn base<H: Hart>(hart: &mut H, rn: u8) -> Result<H::Value, H::Stop> {
    match rn {
        31 => hart.stack_base(),
        _ => Ok(hart.register(rn)),
    }
}

/// An address, and what the base register gets after the access.
type Address<V> = (V, Option<V>);

/// The address of a load or store.
#[inline(always)]
fn address<H: Hart>(hart: &mut H, inst: &Inst, mode: Mode) -> Result<Address<H::Value>, H::Stop> {
    if mode == Mode::Literal {
        return Ok((hart.relative(false, inst.imm), None));
    }
    let base = base(hart, inst.rn)?;
    let offset = match mode {
        Mode::Indexed => modified(hart, inst, Width::X),
        _ => hart.constant(inst.imm),
    };
    let sum = hart.alu(Alu::Add, Width::X, base.clone(), offset);
    Ok(match mode {
        Mode::Before => (sum.clone(), Some(sum)),
        Mode::After => (base, Some(sum)),
        _ => (sum, None),
    })
}

/// The address of a structure. A register is added to the base behind it, or the size.
fn structure_address<H: Hart>(
    hart: &mut H,
    inst: &Inst,
    structure: Structure,
) -> Result<Address<H::Value>, H::Stop> {
    let base = base(hart, inst.rn)?;
    if !structure.moves_base {
        return Ok((base, None));
    }
    let offset = match inst.rm {
        31 => hart.constant(inst.imm),
        rm => hart.register(rm),
    };
    let sum = hart.alu(Alu::Add, Width::X, base.clone(), offset);
    Ok((base, Some(sum)))
}

/// Half of a vector register, made of the elements in its lanes, the lowest one first.
fn joined<H: Hart>(hart: &mut H, size: u8, element: impl Fn(u8) -> H::Value) -> H::Value {
    fn join<H: Hart, const N: usize>(hart: &mut H, element: impl Fn(u8) -> H::Value) -> H::Value {
        let elements = std::array::from_fn(|i| element(i as u8));
        hart.compute(Made::Computed, elements, |elements: [u64; N]| {
            let lanes = elements.into_iter().rev();
            lanes.fold(0, |above, element| above << (64 / N) | element)
        })
    }
    match size {
        1 => join::<H, 8>(hart, element),
        2 => join::<H, 4>(hart, element),
        4 => join::<H, 2>(hart, element),
        _ => hart.compute(Made::Copied, [element(0)], |[element]| element),
    }
}

/// Loads a structure into its registers, or changes none of them.
fn load_structure<H: Hart>(
    hart: &mut H,
    inst: &Inst,
    structure: Structure,
    addr: H::Value,
) -> Result<(), H::Stop> {
    let size = inst.element_size();
    let count = usize::from(inst.structure_size() / size);
    let elements = hart.load_elements(addr, size, count)?;
    let ones = u64::MAX >> (64 - 8 * size);
    for (i, register) in (0..).zip(inst.structure_registers()) {
        let first = elements[usize::from(i)].clone();
        let halves = match structure.lanes {
            Lanes::InOrder | Lanes::InTurns => [0, 1].map(|half| {
                if 8 * half >= inst.register_size() {
                    return hart.constant(0);
                }
                let first = half * (8 / size);
                let element = |lane| elements[element_of(inst, structure, i, first + lane)].clone();
                joined(hart, size, element)
            }),
            Lanes::One { .. } => [0, 1].map(|half| {
                let (changed, shift) = place_of(inst.lane(), size);
                let index = 2 * register + half;
                if half != changed {
                    return hart.vector(index);
                }
                // Nothing is left of the old one.
                if size == 8 {
                    return hart.compute(Made::Copied, [first.clone()], |[element]| element);
                }
                let operands = [first.clone(), hart.vector(index)];
                hart.compute(Made::Computed, operands, |[element, old]| {
                    old & !(ones << shift) | element << shift
                })
            }),
            Lanes::Every => {
                let made = match size {
                    8 => Made::Copied,
                    _ => Made::Computed,
                };
                let value = hart.compute(made, [first], |[element]| element * (u64::MAX / ones));
                let high = match inst.register_size() {
                    16 => value.clone(),
                    _ => hart.constant(0),
                };
                [value, high]
            }
        };
        set_vectors(hart, register, halves);
    }
    Ok(())
}

/// Stores a structure from its registers, or nothing of it.
fn store_structure<H: Hart>(
    hart: &mut H,
    inst: &Inst,
    structure: Structure,
    addr: H::Value,
) -> Result<(), H::Stop> {
    let mut elements = std::array::from_fn(|_| hart.constant(0));
    let size = inst.element_size();
    let count = usize::from(inst.structure_size() / size);
    for (i, register) in (0..).zip(inst.structure_registers()) {
        let lanes = match structure.lanes {
            Lanes::One { .. } => inst.lane()..inst.lane() + 1,
            _ => 0..inst.register_size() / size,
        };
        for lane in lanes {
            let (half, shift) = place_of(lane, size);
            let value = hart.vector(2 * register + half);
            // A store only takes the low bytes.
            let made = match shift {
                0 => Made::Copied,
                _ => Made::Computed,
            };
            elements[element_of(inst, structure, i, lane)] =
                hart.compute(made, [value], |[v]| v >> shift);
        }
    }
    hart.store_elements(addr, size, count, elements)
}

/// Which element in memory belongs to a lane of register number `i` of a structure.
fn element_of(inst: &Inst, structure: Structure, i: u8, lane: u8) -> usize {
    usize::from(match structure.lanes {
        Lanes::InOrder => i * (inst.register_size() / inst.element_size()) + lane,
        Lanes::InTurns => lane * structure.registers + i,
        Lanes::One { .. } | Lanes::Every => i,
    })
}

/// The half of a vector register that has a lane, and the place of its lowest bit there.
fn place_of(lane: u8, size: u8) -> (u8, u32) {
    let byte = lane * size;
    (byte / 8, 8 * u32::from(byte % 8))
}

/// Executes an instruction on one number in each vector register.
fn compute_numbers<H: Hart>(hart: &mut H, inst: &Inst, float: Float) -> Result<(), H::Stop> {
    hart.need_vectors()?;
    let Inst { rd, rn, rm, ra, .. } = *inst;
    let (amount, cond) = (inst.amount, inst.cond);
    // Number 31 is a vector register like the others.
    let low = |register| 2 * register;
    let result = match float {
        Float::Move { sign, format } => {
            let made = match sign {
                NewSign::Kept => Made::Copied,
                _ => Made::Computed,
            };
            let operand = hart.vector(low(rn));
            hart.compute(made, [operand], |[a]| {
                let a = cut(format, a);
                match sign {
                    NewSign::Kept => a,
                    NewSign::Cleared => a & !format.sign_bit(),
                    NewSign::Inverted => float::negate(format, a),
                }
            })
        }
        Float::Constant(_) => hart.constant(inst.imm),
        Float::Select(format) => {
            let operands = [hart.flags(), hart.vector(low(rn)), hart.vector(low(rm))];
            hart.compute(Made::Computed, operands, |[nzcv, a, b]| {
                cut(format, if holds(cond, nzcv) { a } else { b })
            })
        }
        Float::ToGeneral(part) => {
            let (half, width) = match part {
                Part::Low(width) => (low(rn), width),
                Part::High => (low(rn) + 1, Width::X),
            };
            let operand = hart.vector(half);
            let value = hart.compute(Made::Copied, [operand], |[a]| width.cut(a));
            hart.set_register(rd, value);
            return Ok(());
        }
        Float::FromGeneral(part) => {
            let operand = hart.register(rn);
            match part {
                Part::Low(width) => hart.compute(Made::Copied, [operand], |[a]| width.cut(a)),
                Part::High => {
                    let kept = hart.vector(low(rd));
                    set_vectors(hart, rd, [kept, operand]);
                    return Ok(());
                }
            }
        }
        Float::Arithmetic { f, format } => {
            let operands = [hart.vector(low(rn)), hart.vector(low(rm))];
            hart.compute_float(operands, |[a, b], fpcr| {
                arithmetic(f, format, fpcr, cut(format, a), cut(format, b))
            })
        }
        Float::MultiplyAdd {
            negates_factor,
            negates_addend,
            format,
        } => {
            let operands = [rn, rm, ra].map(|register| hart.vector(low(register)));
            hart.compute_float(operands, |numbers, fpcr| {
                let [a, b, c] = numbers.map(|number| cut(format, number));
                let negated = |number, negates| match negates {
                    true => float::negate(format, number),
                    false => number,
                };
                let (a, c) = (negated(a, negates_factor), negated(c, negates_addend));
                multiply_add(format, fpcr, a, b, c)
            })
        }
        Float::SquareRoot(format) => {
            let operand = hart.vector(low(rn));
            hart.compute_float([operand], |[a], fpcr| {
                square_root(format, fpcr, cut(format, a))
            })
        }
        Float::Round {
            rounding,
            raises_inexact,
            format,
        } => {
            let operand = hart.vector(low(rn));
            hart.compute_float([operand], |[a], fpcr| {
                let rounding = rounding.unwrap_or(rounding_of(fpcr));
                let (value, status) = round(format, fpcr, rounding, cut(format, a));
                let silent = if raises_inexact { 0 } else { IXC };
                (value, status & !silent)
            })
        }
        Float::Convert { from, to } => {
            let operand = hart.vector(low(rn));
            hart.compute_float([operand], |[a], fpcr| {
                convert(from, to, fpcr, rounding_of(fpcr), cut(from, a))
            })
        }
        Float::Compare {
            zero,
            signaling,
            format,
        } => {
            let b = match zero {
                true => hart.constant(0),
                false => hart.vector(low(rm)),
            };
            let operands = [hart.vector(low(rn)), b];
            let nzcv = hart.compute_float(operands, |[a, b], fpcr| {
                compare(signaling, format, fpcr, cut(format, a), cut(format, b))
            });
            hart.set_flags(nzcv);
            return Ok(());
        }
        Float::CompareIf { signaling, format } => {
            let operands = [hart.flags(), hart.vector(low(rn)), hart.vector(low(rm))];
            let nzcv = hart.compute_float(operands, |[nzcv, a, b], fpcr| match holds(cond, nzcv) {
                true => compare(signaling, format, fpcr, cut(format, a), cut(format, b)),
                false => (u64::from(amount) << 28, 0),
            });
            hart.set_flags(nzcv);
            return Ok(());
        }
        Float::ToInteger {
            rounding,
            signed,
            width,
            format,
        } => {
            let operand = hart.vector(low(rn));
            let value = hart.compute_float([operand], |[a], fpcr| {
                let to = integer(signed, width);
                to_fixed(format, fpcr, rounding, to, amount, cut(format, a))
            });
            hart.set_register(rd, value);
            return Ok(());
        }
        Float::FromInteger {
            signed,
            width,
            format,
        } => {
            let operand = hart.register(rn);
            hart.compute_float([operand], |[a], fpcr| {
                from_fixed(format, fpcr, integer(signed, width), amount, a)
            })
        }
    };
    let above = hart.constant(0);
    set_vectors(hart, rd, [result, above]);
    Ok(())
}

/// Executes an instruction on the lanes of vector registers. A result of 16 bytes is two
/// computations, and both are made before either half is written: the destination can be one
/// of the operands.
fn compute_lanes<H: Hart>(hart: &mut H, inst: &Inst, vector: Vector) -> Result<(), H::Stop> {
    hart.need_vectors()?;
    let Inst {
        rd, rn, rm, imm, ..
    } = *inst;
    let (size, lane, distance) = (inst.lane_size(), inst.lane(), imm as u8);
    let is_whole = inst.register_size() == 16;
    // How many lanes of a half are used.
    let count = if vector.is_scalar() { 1 } else { 8 / size };
    let result = match vector {
        Vector::One { f, .. } => either_half(hart, vector, is_whole, same([rn]), |_, [a]| {
            lanes::of_one(f, size, count, a)
        }),
        Vector::Two { f, signed, .. } => {
            either_half(hart, vector, is_whole, same([rn, rm]), |_, [a, b]| {
                lanes::of_two(f, signed, size, count, a, b)
            })
        }
        Vector::Accumulate { f, signed, sub } => halves(hart, inst, [rn, rm, rd], |operands| {
            lanes::accumulate(f, signed, sub, size, operands)
        }),
        Vector::AddOther { signed, .. } => {
            either_half(hart, vector, is_whole, same([rd, rn]), |_, [a, other]| {
                lanes::add_other(signed, size, count, a, other)
            })
        }
        Vector::Pairs { f, signed } => each_half(hart, is_whole, |hart, half| {
            let operands = neighbours(inst, half).map(|half| hart.vector(half));
            hart.compute(Made::Computed, operands, |[a, b]| {
                lanes::pairs(f, signed, size, a, b)
            })
        }),
        Vector::PairSums {
            signed,
            accumulates: true,
        } => halves(hart, inst, [rn, rd], |[a, old]| {
            lanes::pair_sums(signed, size, a, old)
        }),
        Vector::PairSums { signed, .. } => {
            halves(hart, inst, [rn], |[a]| lanes::pair_sums(signed, size, a, 0))
        }
        Vector::Reduce { f, signed, long } => {
            let low = hart.vector(2 * rn);
            let value = if is_whole {
                let operands = [low, hart.vector(2 * rn + 1)];
                hart.compute(Made::Computed, operands, |halves| {
                    lanes::reduce(f, signed, long, size, &halves)
                })
            } else {
                hart.compute(Made::Computed, [low], |halves| {
                    lanes::reduce(f, signed, long, size, &halves)
                })
            };
            [value, hart.constant(0)]
        }
        Vector::AddHalves => {
            let operands = [0, 1].map(|half| hart.vector(2 * rn + half));
            let sum = hart.compute(Made::Computed, operands, |[a, b]| a.wrapping_add(b));
            [sum, hart.constant(0)]
        }
        // A move.
        Vector::Bitwise(Alu::Or) if rn == rm => {
            each_half(hart, is_whole, |hart, half| hart.vector(2 * rn + half))
        }
        Vector::Bitwise(f) => halves(hart, inst, [rn, rm], |[a, b]| f.on(Width::X, a, b)),
        Vector::Choose(choice) => halves(hart, inst, [rd, rn, rm], |[d, n, m]| {
            let (a, b, selector) = match choice {
                Choice::ByTarget => (n, m, d),
                Choice::IfSet => (n, d, m),
                Choice::IfClear => (d, n, m),
            };
            a & selector | b & !selector
        }),
        Vector::Narrow {
            how,
            rounds,
            scalar,
        } => {
            let low = hart.vector(2 * rn);
            let high = match scalar {
                true => hart.constant(0),
                false => hart.vector(2 * rn + 1),
            };
            let operands = [low, high];
            let f = |halves| lanes::narrow(how, rounds, distance, size, count, halves);
            let value = match vector.saturates() {
                true => {
                    let [value] = hart.compute_saturated([operands], |_, halves| f(halves));
                    value
                }
                false => hart.compute(Made::Computed, operands, |halves| f(halves).0),
            };
            in_one_half(hart, inst, value)
        }
        Vector::HighHalf { sub, rounds } => {
            let operands = [2 * rn, 2 * rn + 1, 2 * rm, 2 * rm + 1].map(|half| hart.vector(half));
            let value = hart.compute(Made::Computed, operands, |halves| {
                lanes::high_half(sub, rounds, size, halves)
            });
            in_one_half(hart, inst, value)
        }
        Vector::Widen { signed } => {
            let source = 2 * rn + u8::from(is_whole);
            each_half(hart, true, |hart, half| {
                let operand = hart.vector(source);
                // The low lane with its sign or zeros above it.
                let made = copied_if(half == 0 && size == 4 && distance == 0);
                hart.compute(made, [operand], |[a]| {
                    lanes::widen(signed, distance, size, half == 1, a)
                })
            })
        }
        Vector::Long {
            f,
            signed,
            accumulation,
            by_element,
            scalar,
        } => {
            // Both halves of the result come from the same one of each operand.
            let source = u8::from(is_whole);
            let (second, place) = match by_element {
                true => place_of(lane, size),
                false => (source, 0),
            };
            let operands = |hart: &mut H, half| {
                let [a, b] = [2 * rn + source, 2 * rm + second].map(|half| hart.vector(half));
                [a, b, accumulated(hart, accumulation, 2 * rd + half)]
            };
            let count = if scalar { 1 } else { 4 / size };
            either_half(hart, vector, !scalar, operands, |half, [a, b, old]| {
                let b = if by_element {
                    lanes::repeat(size, b >> place)
                } else {
                    b
                };
                let halves = [a, b, old];
                lanes::long((f, signed), accumulation, size, half == 1, count, halves)
            })
        }
        Vector::Wide { signed, sub } => {
            let source = 2 * rm + u8::from(is_whole);
            each_half(hart, true, |hart, half| {
                let operands = [2 * rn + half, source].map(|half| hart.vector(half));
                hart.compute(Made::Computed, operands, |[a, b]| {
                    lanes::wide(signed, sub, size, half == 1, a, b)
                })
            })
        }
        Vector::ByElement {
            f, accumulation, ..
        } => {
            let (second, place) = place_of(lane, size);
            let operands = |hart: &mut H, half| {
                let [a, b] = [2 * rn + half, 2 * rm + second].map(|half| hart.vector(half));
                [a, b, accumulated(hart, accumulation, 2 * rd + half)]
            };
            either_half(hart, vector, is_whole, operands, |_, [a, b, old]| {
                let b = lanes::repeat(size, b >> place);
                if accumulation == Accumulation::None {
                    return lanes::of_two(f, true, size, count, a, b);
                }
                let sub = accumulation == Accumulation::Sub;
                (lanes::accumulate(f, true, sub, size, [a, b, old]), false)
            })
        }
        // A move.
        Vector::ShiftLeft {
            how: Narrowing::Cut,
            ..
        } if distance == 0 => each_half(hart, is_whole, |hart, half| hart.vector(2 * rn + half)),
        Vector::ShiftLeft { how, .. } => {
            either_half(hart, vector, is_whole, same([rn]), |_, [a]| {
                lanes::shift_left(how, distance, size, count, a)
            })
        }
        Vector::ShiftRight {
            signed,
            rounds,
            accumulates,
            ..
        } => each_half(hart, is_whole, |hart, half| {
            let old = match accumulates {
                true => hart.vector(2 * rd + half),
                false => hart.constant(0),
            };
            let operands = [hart.vector(2 * rn + half), old];
            hart.compute(Made::Computed, operands, |halves| {
                lanes::shift_right(signed, rounds, distance, size, count, halves)
            })
        }),
        Vector::ShiftInsert { right, .. } => halves(hart, inst, [rn, rd], |halves| {
            lanes::shift_insert(right, distance, size, count, halves)
        }),
        // Each of them takes the same lanes of 64 bits.
        Vector::Permute { second, .. } if size == 8 => {
            [rn, rm].map(|register| hart.vector(2 * register + u8::from(second)))
        }
        Vector::Permute { how, second } => each_half(hart, is_whole, |hart, half| {
            let (sources, second) = match how {
                Permutation::Unzip => (neighbours(inst, half), second),
                Permutation::Transpose => ([rn, rm].map(|i| 2 * i + half), second),
                Permutation::Zip if is_whole => {
                    ([rn, rm].map(|i| 2 * i + u8::from(second)), half == 1)
                }
                Permutation::Zip => ([2 * rn, 2 * rm], second),
            };
            let operands = sources.map(|half| hart.vector(half));
            hart.compute(Made::Computed, operands, |[a, b]| {
                lanes::permute(how, second, size, a, b)
            })
        }),
        Vector::Extract => {
            let all = match is_whole {
                true => [2 * rn, 2 * rn + 1, 2 * rm, 2 * rm + 1],
                // The last two are not used.
                false => [2 * rn, 2 * rm, 0, 0],
            };
            let (first, shift) = (lane / 8, 8 * (lane % 8));
            each_half(hart, is_whole, |hart, half| {
                let at = usize::from(first + half);
                let low = hart.vector(all[at]);
                if shift == 0 {
                    return low;
                }
                let operands = [low, hart.vector(all[at + 1])];
                hart.compute(Made::Computed, operands, |[low, high]| {
                    low >> shift | high << (64 - shift)
                })
            })
        }
        Vector::Table { registers, keeps } => each_half(hart, is_whole, |hart, half| {
            let indexes = hart.vector(2 * rm + half);
            let other = match keeps {
                true => hart.vector(2 * rd + half),
                false => hart.constant(0),
            };
            let [a, b, c, d, e, f, g, h] = std::array::from_fn(|i| {
                let i = i as u8;
                match i < 2 * registers {
                    true => hart.vector(2 * ((rn + i / 2) % 32) + i % 2),
                    false => hart.constant(0),
                }
            });
            let operands = [indexes, other, a, b, c, d, e, f, g, h];
            hart.compute(Made::Computed, operands, |[indexes, other, table @ ..]| {
                lanes::look_up(indexes, other, registers, &table)
            })
        }),
        Vector::Duplicate { scalar } => {
            let (half, shift) = place_of(lane, size);
            let operand = hart.vector(2 * rn + half);
            if scalar {
                let made = copied_if(shift == 0);
                let value = hart.compute(made, [operand], |[a]| extend(a >> shift, size, false));
                [value, hart.constant(0)]
            } else {
                repeated(hart, inst, shift, operand)
            }
        }
        Vector::DuplicateGeneral => {
            let operand = hart.register(rn);
            repeated(hart, inst, 0, operand)
        }
        Vector::Insert => {
            let (half, shift) = place_of(imm as u8, size);
            let operand = hart.vector(2 * rn + half);
            with_lane(hart, inst, shift, operand)
        }
        Vector::InsertGeneral => {
            let operand = hart.register(rn);
            with_lane(hart, inst, 0, operand)
        }
        Vector::ToGeneral { signed, width } => {
            let (half, shift) = place_of(lane, size);
            let operand = hart.vector(2 * rn + half);
            let value = hart.compute(copied_if(shift == 0), [operand], |[a]| {
                width.cut(extend(a >> shift, size, signed))
            });
            hart.set_register(rd, value);
            return Ok(());
        }
        Vector::Constant { inverted } => each_half(hart, is_whole, |hart, _| {
            hart.constant(if inverted { !imm } else { imm })
        }),
        Vector::BitwiseConstant(f) => halves(hart, inst, [rd], |[old]| f.on(Width::X, old, imm)),
        Vector::OneNumber {
            f: OfNumber::Sign(sign),
            ..
        } => halves(hart, inst, [rn], |[a]| {
            lanes::new_signs(sign, size, count, a)
        }),
        Vector::OneNumber { f, .. } => {
            let fraction_bits = distance;
            float_halves(hart, is_whole, same([rn]), |_, [a], fpcr| {
                lanes::of_number(f, fraction_bits, size, count, fpcr, a)
            })
        }
        Vector::TwoNumbers { f, by_element, .. } => {
            let element = by_element.then(|| place_of(lane, size));
            let operands = |hart: &mut H, half| {
                let second = element.map_or(half, |(half, _)| half);
                [2 * rn + half, 2 * rm + second].map(|half| hart.vector(half))
            };
            float_halves(hart, is_whole, operands, |_, [a, b], fpcr| {
                let b = element.map_or(b, |(_, place)| lanes::repeat(size, b >> place));
                lanes::of_numbers(f, size, count, fpcr, a, b)
            })
        }
        Vector::MultiplyAddNumbers {
            negates_factor,
            by_element,
            ..
        } => {
            let element = by_element.then(|| place_of(lane, size));
            let operands = |hart: &mut H, half| {
                let second = element.map_or(half, |(half, _)| half);
                [2 * rn + half, 2 * rm + second, 2 * rd + half].map(|half| hart.vector(half))
            };
            float_halves(hart, is_whole, operands, |_, [a, b, old], fpcr| {
                let b = element.map_or(b, |(_, place)| lanes::repeat(size, b >> place));
                lanes::multiply_add_numbers(negates_factor, size, count, fpcr, [a, b, old])
            })
        }
        Vector::NumberPairs(f) => {
            let operands =
                |hart: &mut H, half| neighbours(inst, half).map(|half| hart.vector(half));
            float_halves(hart, is_whole, operands, |_, halves, fpcr| {
                lanes::number_pairs(f, size, fpcr, halves)
            })
        }
        Vector::ReduceNumbers { f, .. } => {
            let low = hart.vector(2 * rn);
            let value = if is_whole {
                let operands = [low, hart.vector(2 * rn + 1)];
                hart.compute_float(operands, |halves, fpcr| {
                    lanes::reduce_numbers(f, size, fpcr, &halves)
                })
            } else {
                hart.compute_float([low], |halves, fpcr| {
                    lanes::reduce_numbers(f, size, fpcr, &halves)
                })
            };
            [value, hart.constant(0)]
        }
        Vector::WidenNumbers => {
            // Both halves of the result come from the same one.
            let source = 2 * rn + u8::from(is_whole);
            let operands = |hart: &mut H, _| [hart.vector(source)];
            float_halves(hart, true, operands, |half, [a], fpcr| {
                lanes::widen_numbers(size, half == 1, fpcr, a)
            })
        }
        Vector::NarrowNumbers { to_odd, scalar } => {
            let low = hart.vector(2 * rn);
            let high = match scalar {
                true => hart.constant(0),
                false => hart.vector(2 * rn + 1),
            };
            let value = hart.compute_float([low, high], |halves, fpcr| {
                lanes::narrow_numbers(to_odd, size, count, fpcr, halves)
            });
            in_one_half(hart, inst, value)
        }
    };
    set_vectors(hart, rd, result);
    Ok(())
}

/// Both halves of a result, of which the high one is zero if only 8 bytes of a register are
/// used.
fn each_half<H: Hart>(
    hart: &mut H,
    is_whole: bool,
    mut half: impl FnMut(&mut H, u8) -> H::Value,
) -> [H::Value; 2] {
    let low = half(hart, 0);
    let high = match is_whole {
        true => half(hart, 1),
        false => hart.constant(0),
    };
    [low, high]
}

/// The same where each half is made from the same one of some registers.
fn halves<H: Hart, const N: usize>(
    hart: &mut H,
    inst: &Inst,
    registers: [u8; N],
    f: impl Fn([u64; N]) -> u64,
) -> [H::Value; 2] {
    each_half(hart, inst.register_size() == 16, |hart, half| {
        let operands = same(registers)(hart, half);
        hart.compute(Made::Computed, operands, &f)
    })
}

/// The operands of a half that is made from the same one of some registers.
fn same<H: Hart, const N: usize>(registers: [u8; N]) -> impl Fn(&mut H, u8) -> [H::Value; N] {
    move |hart, half| registers.map(|register| hart.vector(2 * register + half))
}

/// Both halves of a result, as [`each_half`] gives them, of an instruction that may be one
/// that can saturate. `f` gets the number of a half and its operands. For one that can, both
/// halves are one computation, as they change one register besides their own.
fn either_half<H: Hart, const N: usize>(
    hart: &mut H,
    vector: Vector,
    is_whole: bool,
    mut operands: impl FnMut(&mut H, u8) -> [H::Value; N],
    f: impl Fn(u8, [u64; N]) -> (u64, bool),
) -> [H::Value; 2] {
    if !vector.saturates() {
        return each_half(hart, is_whole, |hart, half| {
            let operands = operands(hart, half);
            hart.compute(Made::Computed, operands, |all| f(half, all).0)
        });
    }
    let low = operands(hart, 0);
    if is_whole {
        let high = operands(hart, 1);
        return hart.compute_saturated([low, high], f);
    }
    let [low] = hart.compute_saturated([low], f);
    [low, hart.constant(0)]
}

/// The same for an instruction on numbers for floating point. `f` also gets `FPCR`, and gives
/// the bits of `FPSR` that it sets. Both halves are one computation here, too.
fn float_halves<H: Hart, const N: usize>(
    hart: &mut H,
    is_whole: bool,
    mut operands: impl FnMut(&mut H, u8) -> [H::Value; N],
    f: impl Fn(u8, [u64; N], u64) -> (u64, u64),
) -> [H::Value; 2] {
    let low = operands(hart, 0);
    if is_whole {
        let high = operands(hart, 1);
        return hart.compute_float_halves([low, high], f);
    }
    let [low] = hart.compute_float_halves([low], f);
    [low, hart.constant(0)]
}

/// The old value of half of `rd` if a result changes it. One that replaces it does not depend
/// on it.
fn accumulated<H: Hart>(hart: &mut H, accumulation: Accumulation, half: u8) -> H::Value {
    match accumulation {
        Accumulation::None => hart.constant(0),
        Accumulation::Add | Accumulation::Sub => hart.vector(half),
    }
}

/// `rd` with a result of 8 bytes: in its high half if the instruction uses all 16 bytes, where
/// the low one stays, else with zeros above it.
fn in_one_half<H: Hart>(hart: &mut H, inst: &Inst, value: H::Value) -> [H::Value; 2] {
    match inst.register_size() {
        16 => [hart.vector(2 * inst.rd), value],
        _ => [value, hart.constant(0)],
    }
}

/// The two halves whose neighbouring lanes give half of a result: both of `rn` or both of `rm`,
/// or the low ones of both if only those are used.
fn neighbours(inst: &Inst, half: u8) -> [u8; 2] {
    match (inst.register_size(), half) {
        (16, 0) => [2 * inst.rn, 2 * inst.rn + 1],
        (16, _) => [2 * inst.rm, 2 * inst.rm + 1],
        _ => [2 * inst.rn, 2 * inst.rm],
    }
}

/// How a value is made that is the whole operand or its low bytes, and if not, a new one.
fn copied_if(is_low: bool) -> Made {
    match is_low {
        true => Made::Copied,
        false => Made::Computed,
    }
}

/// A register whose lanes all have the one at bit `shift` of a value.
fn repeated<H: Hart>(hart: &mut H, inst: &Inst, shift: u32, value: H::Value) -> [H::Value; 2] {
    let size = inst.lane_size();
    let value = hart.compute(copied_if(size == 8), [value], |[a]| {
        lanes::repeat(size, a >> shift)
    });
    each_half(hart, inst.register_size() == 16, |_, _| value.clone())
}

/// `rd` with the lane at bit `shift` of a value in place of the one that the instruction names.
fn with_lane<H: Hart>(hart: &mut H, inst: &Inst, shift: u32, value: H::Value) -> [H::Value; 2] {
    let size = inst.lane_size();
    let (changed, place) = place_of(inst.lane(), size);
    // Nothing is left of the old half.
    let fills = size == 8;
    let mut value = Some(value);
    [0, 1].map(|half| {
        let index = 2 * inst.rd + half;
        match value.take_if(|_| half == changed) {
            None => hart.vector(index),
            Some(value) if fills => value,
            Some(value) => {
                let operands = [value, hart.vector(index)];
                hart.compute(Made::Computed, operands, |[a, old]| {
                    lanes::insert(size, place, a >> shift, old)
                })
            }
        }
    })
}

#[inline(always)]
fn set_base<H: Hart>(hart: &mut H, rn: u8, value: Option<H::Value>) {
    match value {
        Some(value) if rn == 31 => hart.set_stack_pointer(value),
        Some(value) => hart.set_register(rn, value),
        None => {}
    }
}

/// `rm`, shifted or extended as the instruction says.
#[inline(always)]
fn modified<H: Hart>(hart: &mut H, inst: &Inst, width: Width) -> H::Value {
    let value = hart.register(inst.rm);
    let (modifier, amount) = (inst.modifier, inst.amount);
    if amount == 0 && matches!(modifier, Modifier::Shift(_)) {
        return value;
    }
    let made = match amount {
        0 => Made::Copied,
        _ => Made::Computed,
    };
    hart.compute(made, [value], |[value]| match modifier {
        Modifier::Shift(shift) => shift.on(width, value, amount),
        Modifier::Extend { size, signed } => width.cut(extend(value, size, signed) << amount),
    })
}

/// Fills a number of `size` bytes up to 64 bits with its sign or with zeros.
#[inline(always)]
pub fn extend(value: u64, size: u8, signed: bool) -> u64 {
    match (size, signed) {
        (1, true) => value as i8 as u64,
        (1, false) => value as u8 as u64,
        (2, true) => value as i16 as u64,
        (2, false) => value as u16 as u64,
        (4, true) => value as i32 as u64,
        (4, false) => value as u32 as u64,
        _ => value,
    }
}

/// `c` plus or minus a product.
#[inline(always)]
fn accumulate(sub: bool, c: u64, product: u64) -> u64 {
    match sub {
        true => c.wrapping_sub(product),
        false => c.wrapping_add(product),
    }
}

/// The part of a bit field move that takes bits from the source: these bits in
/// their new places, and which places these are.
#[inline(always)]
fn move_field(width: Width, source: u64, r: u8, s: u8) -> (u64, u64) {
    let ones = |count: u8| u64::MAX >> (64 - count);
    if s >= r {
        let field = ones(s - r + 1);
        (source >> r & field, field)
    } else {
        let up = width.bits() - r;
        let field = ones(s + 1);
        ((source & field) << up, field << up)
    }
}

/// The number in the low bits of a register. What is above has no influence on it.
fn cut(format: Format, value: u64) -> u64 {
    extend(value, format.size(), false)
}

// Bits of `FPCR`, where RMode is bits 23 and 22.
/// Alternative half precision.
const AHP: u64 = 1 << 26;
/// The result of a NaN is always the same one.
const DN: u64 = 1 << 25;
/// Flush to zero.
const FZ: u64 = 1 << 24;

// Bits of `FPSR`.
/// Invalid operation.
const IOC: u64 = 1;
/// Division by zero.
const DZC: u64 = 1 << 1;
/// Overflow.
const OFC: u64 = 1 << 2;
/// Underflow.
const UFC: u64 = 1 << 3;
/// Inexact.
pub const IXC: u64 = 1 << 4;
/// A subnormal operand was flushed to zero.
const IDC: u64 = 1 << 7;
/// A lane has saturated.
pub const QC: u64 = 1 << 27;

/// What `FPCR` leaves of the choices of IEEE 754.
fn rules_of(fpcr: u64) -> Rules {
    Rules {
        nan_result: match fpcr & DN {
            0 => NanResult::Propagated,
            _ => NanResult::Canonical,
        },
        tininess: Tininess::BeforeRounding,
        nan_to_integer: NanToInteger::Zero,
        subnormals: match fpcr & FZ {
            0 => Subnormals::Kept,
            _ => Subnormals::Flushed,
        },
        half: match fpcr & AHP {
            0 => HalfPrecision::Ieee,
            _ => HalfPrecision::Alternative,
        },
    }
}

/// The rounding that RMode tells.
pub fn rounding_of(fpcr: u64) -> Rounding {
    match fpcr >> 22 & 3 {
        0 => Rounding::NearestEven,
        1 => Rounding::Up,
        2 => Rounding::Down,
        _ => Rounding::TowardZero,
    }
}

/// What was raised, as `FPSR` has it.
fn status_of(raised: Flags) -> u64 {
    let bits = [
        (Flags::INVALID, IOC),
        (Flags::DIVIDE_BY_ZERO, DZC),
        (Flags::OVERFLOW, OFC),
        (Flags::UNDERFLOW, UFC),
        (Flags::INEXACT, IXC),
        (Flags::FLUSHED, IDC),
    ];
    let bits = bits.into_iter().filter(|(flag, _)| raised.0 & flag.0 != 0);
    bits.fold(0, |status, (_, bit)| status | bit)
}

fn with_status((value, raised): Rounded) -> (u64, u64) {
    (value, status_of(raised))
}

// The arithmetic itself, with `FPCR`. Each gives a number and the bits that it sets in
// `FPSR`. They know no `Hart`, so there is one copy of them for all kinds of it, and
// nothing of them gets into the loop of the interpreter.

#[inline(never)]
pub fn arithmetic(f: Arithmetic, format: Format, fpcr: u64, a: u64, b: u64) -> (u64, u64) {
    let (rules, rounding) = (rules_of(fpcr), rounding_of(fpcr));
    with_status(match f {
        Arithmetic::Add => float::add(rules, format, rounding, a, b),
        Arithmetic::Sub => float::subtract(rules, format, rounding, a, b),
        Arithmetic::Mul => float::multiply(rules, format, rounding, a, b),
        Arithmetic::NegMul => {
            let (product, raised) = float::multiply(rules, format, rounding, a, b);
            (float::negate(format, product), raised)
        }
        Arithmetic::Div => float::divide(rules, format, rounding, a, b),
        Arithmetic::Max => float::maximum_or_nan(rules, format, a, b),
        Arithmetic::Min => float::minimum_or_nan(rules, format, a, b),
        Arithmetic::MaxNum => float::max_num(rules, format, a, b),
        Arithmetic::MinNum => float::min_num(rules, format, a, b),
        Arithmetic::Distance => {
            let (difference, raised) = float::subtract(rules, format, rounding, a, b);
            (difference & !format.sign_bit(), raised)
        }
        Arithmetic::MulExtended => float::multiply_extended(rules, format, rounding, a, b),
        Arithmetic::ReciprocalStep => float::reciprocal_step(rules, format, rounding, a, b),
        Arithmetic::ReciprocalSquareRootStep => {
            float::reciprocal_square_root_step(rules, format, rounding, a, b)
        }
    })
}

/// `a * b + c`, rounded once.
#[inline(never)]
pub fn multiply_add(format: Format, fpcr: u64, a: u64, b: u64, c: u64) -> (u64, u64) {
    let (rules, rounding) = (rules_of(fpcr), rounding_of(fpcr));
    with_status(float::multiply_add(rules, format, rounding, a, b, c))
}

#[inline(never)]
pub fn square_root(format: Format, fpcr: u64, a: u64) -> (u64, u64) {
    let (rules, rounding) = (rules_of(fpcr), rounding_of(fpcr));
    with_status(float::square_root(rules, format, rounding, a))
}

/// An estimate of `1 / a`.
#[inline(never)]
pub fn reciprocal(format: Format, fpcr: u64, a: u64) -> (u64, u64) {
    let (rules, rounding) = (rules_of(fpcr), rounding_of(fpcr));
    with_status(float::reciprocal_estimate(rules, format, rounding, a))
}

/// An estimate of the reciprocal of the square root of `a`.
#[inline(never)]
pub fn reciprocal_square_root(format: Format, fpcr: u64, a: u64) -> (u64, u64) {
    let rules = rules_of(fpcr);
    with_status(float::reciprocal_square_root_estimate(rules, format, a))
}

/// `a` with every bit of its exponent inverted, and no fraction.
#[inline(never)]
pub fn reciprocal_exponent(format: Format, fpcr: u64, a: u64) -> (u64, u64) {
    with_status(float::reciprocal_exponent(rules_of(fpcr), format, a))
}

/// To an integer that is a number of the same format. Another number is inexact.
#[inline(never)]
pub fn round(format: Format, fpcr: u64, rounding: Rounding, a: u64) -> (u64, u64) {
    with_status(float::round_to_integral(
        rules_of(fpcr),
        format,
        rounding,
        a,
    ))
}

#[inline(never)]
pub fn convert(from: Format, to: Format, fpcr: u64, rounding: Rounding, a: u64) -> (u64, u64) {
    with_status(float::convert(rules_of(fpcr), from, to, rounding, a))
}

/// Ones in all bits if `a` compares with `b` like this, else 0. A quiet NaN is invalid if the
/// order of the numbers counts.
#[inline(never)]
pub fn related(relation: Relation, format: Format, fpcr: u64, a: u64, b: u64) -> (u64, u64) {
    let rules = rules_of(fpcr);
    let (order, raised) = match relation {
        Relation::Equal => float::compare_quiet(rules, format, a, b),
        _ => float::compare_signaling(rules, format, a, b),
    };
    let holds = order.is_some_and(|order| match relation {
        Relation::Equal => order.is_eq(),
        Relation::Greater => order.is_gt(),
        Relation::GreaterOrEqual => order.is_ge(),
        Relation::Less => order.is_lt(),
        Relation::LessOrEqual => order.is_le(),
    });
    (if holds { u64::MAX } else { 0 }, status_of(raised))
}

/// The flags N, Z, C and V for two numbers. A quiet NaN is only invalid if `signaling`.
#[inline(never)]
fn compare(signaling: bool, format: Format, fpcr: u64, a: u64, b: u64) -> (u64, u64) {
    let rules = rules_of(fpcr);
    let (order, raised) = match signaling {
        true => float::compare_signaling(rules, format, a, b),
        false => float::compare_quiet(rules, format, a, b),
    };
    let nzcv = match order {
        Some(Ordering::Less) => 0b1000,
        Some(Ordering::Equal) => 0b0110,
        Some(Ordering::Greater) => 0b0010,
        None => 0b0011,
    };
    (nzcv << 28, status_of(raised))
}

/// The integer of which `fraction_bits` are behind the binary point.
#[inline(never)]
pub fn to_fixed(
    format: Format,
    fpcr: u64,
    rounding: Rounding,
    to: Integer,
    fraction_bits: u8,
    a: u64,
) -> (u64, u64) {
    let rules = rules_of(fpcr);
    with_status(float::to_fixed(
        rules,
        format,
        rounding,
        to,
        fraction_bits.into(),
        a,
    ))
}

/// The number for such an integer.
#[inline(never)]
pub fn from_fixed(
    format: Format,
    fpcr: u64,
    from: Integer,
    fraction_bits: u8,
    bits: u64,
) -> (u64, u64) {
    let (rules, rounding) = (rules_of(fpcr), rounding_of(fpcr));
    with_status(float::from_fixed(
        rules,
        format,
        rounding,
        from,
        fraction_bits.into(),
        bits,
    ))
}

/// The integers of a general register, or of a lane that is as large as one.
pub fn integer(signed: bool, width: Width) -> Integer {
    match (signed, width) {
        (true, Width::W) => Integer::I32,
        (false, Width::W) => Integer::U32,
        (true, Width::X) => Integer::I64,
        (false, Width::X) => Integer::U64,
    }
}

/// Continues a checksum with the low `size` bytes of `data`, the lowest first.
fn crc32(castagnoli: bool, sum: u32, data: u64, size: u8) -> u32 {
    // The polynomials with the highest power in the lowest bit.
    let polynomial = if castagnoli { 0x82f6_3b78 } else { 0xedb8_8320 };
    let mut rest = u64::from(sum) ^ extend(data, size, false);
    for _ in 0..8 * size {
        let low = rest & 1;
        rest = rest >> 1 ^ (polynomial * low);
    }
    rest as u32
}

/// Flag C.
const CARRY: u64 = 1 << 29;

/// The flags for a result, of which only N and Z follow from it.
#[inline(always)]
fn nzcv(width: Width, result: u64, carry: bool, overflow: bool) -> u64 {
    let negative = result >> (width.bits() - 1) & 1;
    let zero = u64::from(width.cut(result) == 0);
    (negative << 3 | zero << 2 | u64::from(carry) << 1 | u64::from(overflow)) << 28
}

/// The sum and its flags.
#[inline(always)]
fn add_with_carry(width: Width, a: u64, b: u64, carry: bool) -> (u64, u64) {
    let (sum, over) = match width {
        Width::W => {
            let sum = (a & 0xffff_ffff) + (b & 0xffff_ffff) + u64::from(carry);
            (sum & 0xffff_ffff, sum >> 32 != 0)
        }
        Width::X => {
            let (sum, first) = a.overflowing_add(b);
            let (sum, second) = sum.overflowing_add(carry.into());
            (sum, first || second)
        }
    };
    let overflow = ((a ^ sum) & (b ^ sum)) >> (width.bits() - 1) & 1 == 1;
    (sum, nzcv(width, sum, over, overflow))
}

/// Whether a condition holds for the flags.
#[inline(always)]
pub fn holds(cond: u8, flags: u64) -> bool {
    let flag = |bit: u32| flags >> bit & 1 == 1;
    let (n, z, c, v) = (flag(31), flag(30), flag(29), flag(28));
    let holds = match cond >> 1 {
        0 => z,
        1 => c,
        2 => n,
        3 => v,
        4 => c && !z,
        5 => n == v,
        6 => n == v && !z,
        _ => return true,
    };
    holds != (cond & 1 == 1)
}

impl Width {
    /// The value without the bits that a register of this width does not have.
    #[inline(always)]
    pub(super) fn cut(self, value: u64) -> u64 {
        match self {
            Self::W => value & 0xffff_ffff,
            Self::X => value,
        }
    }
}

impl Mode {
    /// Whether the base register changes.
    #[inline(always)]
    fn writes_back(self) -> bool {
        matches!(self, Self::Before | Self::After)
    }
}

impl Alu {
    /// The result for numbers of this width.
    #[inline(always)]
    pub fn on(self, width: Width, a: u64, b: u64) -> u64 {
        width.cut(match self {
            Self::Add => a.wrapping_add(b),
            Self::Sub => a.wrapping_sub(b),
            Self::And => a & b,
            Self::Or => a | b,
            Self::Xor => a ^ b,
            Self::AndNot => a & !b,
            Self::OrNot => a | !b,
            Self::XorNot => a ^ !b,
        })
    }

    /// The flags that belong to it, as `NZCV` has them.
    #[inline(always)]
    pub fn flags(self, width: Width, a: u64, b: u64) -> u64 {
        match self {
            Self::Add => add_with_carry(width, a, b, false).1,
            Self::Sub => add_with_carry(width, a, !b, true).1,
            _ => nzcv(width, self.on(width, a, b), false, false),
        }
    }
}

impl Shift {
    /// The value shifted by less than the width.
    #[inline(always)]
    pub fn on(self, width: Width, value: u64, amount: u8) -> u64 {
        let amount = u32::from(amount);
        match (width, self) {
            (Width::W, Self::Lsl) => ((value as u32) << amount).into(),
            (Width::W, Self::Lsr) => (value as u32 >> amount).into(),
            (Width::W, Self::Asr) => (value as i32 >> amount) as u32 as u64,
            (Width::W, Self::Ror) => (value as u32).rotate_right(amount).into(),
            (Width::X, Self::Lsl) => value << amount,
            (Width::X, Self::Lsr) => value >> amount,
            (Width::X, Self::Asr) => (value as i64 >> amount) as u64,
            (Width::X, Self::Ror) => value.rotate_right(amount),
        }
    }
}

impl Update {
    /// What memory gets, for numbers of `size` bytes. Bits above them are not
    /// defined.
    #[inline(always)]
    pub fn on(self, size: u8, old: u64, value: u64) -> u64 {
        let signed = |value| extend(value, size, true) as i64;
        let unsigned = |value| extend(value, size, false);
        match self {
            Self::Add => old.wrapping_add(value),
            Self::Clear => old & !value,
            Self::Xor => old ^ value,
            Self::Set => old | value,
            Self::Smax => signed(old).max(signed(value)) as u64,
            Self::Smin => signed(old).min(signed(value)) as u64,
            Self::Umax => unsigned(old).max(unsigned(value)),
            Self::Umin => unsigned(old).min(unsigned(value)),
            Self::Swap => value,
        }
    }
}
