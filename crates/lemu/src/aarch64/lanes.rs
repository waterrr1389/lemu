//! Arithmetic on the lanes of vector registers, half a register at a time.
//!
//! It knows no [`Hart`](super::semantics::Hart), so there is one copy of it for all kinds of
//! them. The functions that [`semantics`](super::semantics) calls are not inlined, so that
//! nothing of them gets into the loop of the interpreter.
//!
//! A half is a number of 64 bits with the lowest lane in the lowest bits. Sizes are in bytes.
//! A function that can saturate also tells whether it did, in any lane.

use super::{
    inst::{OfOne, OfTwo, Permutation},
    semantics::extend,
};
use crate::float;

/// All bits of a lane.
const fn ones(size: u8) -> u64 {
    u64::MAX >> (64 - 8 * size)
}

/// Lane number `i` of a half, with zeros above it.
pub fn lane(half: u64, size: u8, i: u8) -> u64 {
    half >> (8 * size * i) & ones(size)
}

/// A half made of its first `count` lanes, of which the bits that do not fit are left out.
fn join(size: u8, count: u8, mut lane: impl FnMut(u8) -> u64) -> u64 {
    (0..count).fold(0, |half, i| half | (lane(i) & ones(size)) << (8 * size * i))
}

/// The same where a lane can saturate.
fn join_saturated(size: u8, count: u8, mut lane: impl FnMut(u8) -> (u64, bool)) -> (u64, bool) {
    let mut saturated = false;
    let half = join(size, count, |i| {
        let (value, is_saturated) = lane(i);
        saturated |= is_saturated;
        value
    });
    (half, saturated)
}

/// The number in the low `size` bytes. Any sum or product of two of them fits, except for a
/// product of two unsigned ones of 64 bits, which no instruction needs.
fn number(value: u64, size: u8, signed: bool) -> i128 {
    match (extend(value, size, signed), signed) {
        (value, true) => (value as i64).into(),
        (value, false) => value.into(),
    }
}

/// The nearest number of a lane, and whether that is another one: `SatQ` in the manual.
fn saturate(value: i128, size: u8, signed: bool) -> (u64, bool) {
    let (least, largest) = match signed {
        true => (-(1 << (8 * size - 1)), (1 << (8 * size - 1)) - 1),
        false => (0, (1 << (8 * size)) - 1),
    };
    let nearest = value.clamp(least, largest);
    (nearest as u64, nearest != value)
}

/// Ones in all bits, or none.
fn mask(holds: bool) -> u64 {
    if holds { u64::MAX } else { 0 }
}

/// Half of the function `f` of one operand. `count` says how many of its lanes are used.
#[inline(never)]
pub fn of_one(f: OfOne, size: u8, count: u8, a: u64) -> (u64, bool) {
    join_saturated(size, count, |i| {
        let bits = lane(a, size, i);
        let value = number(bits, size, true);
        let unused = 64 - 8 * u32::from(size);
        let result = match f {
            OfOne::Abs => value.unsigned_abs() as u64,
            OfOne::SaturatedAbs => return saturate(value.abs(), size, true),
            OfOne::Neg => -value as u64,
            OfOne::SaturatedNeg => return saturate(-value, size, true),
            OfOne::Not => !bits,
            OfOne::ReverseBits => bits.reverse_bits() >> unused,
            // Exchanges lanes whose numbers differ in all bits that count them in a part.
            OfOne::Reverse { size: part } => lane(a, size, i ^ (part / size - 1)),
            OfOne::CountOnes => bits.count_ones().into(),
            OfOne::CountZeros => (bits.leading_zeros() - unused).into(),
            OfOne::CountSigns => {
                let equal = (value ^ value >> 1) as u64;
                // The sign is always equal to itself.
                (equal.leading_zeros() - unused - 1).into()
            }
            OfOne::IsZero => mask(value == 0),
            OfOne::IsPositive => mask(value > 0),
            OfOne::IsNotNegative => mask(value >= 0),
            OfOne::IsNegative => mask(value < 0),
            OfOne::IsNotPositive => mask(value <= 0),
            OfOne::Reciprocal => float::reciprocal_estimate_of_integer(bits as u32).into(),
            OfOne::ReciprocalSquareRoot => {
                float::reciprocal_square_root_estimate_of_integer(bits as u32).into()
            }
        };
        (result, false)
    })
}

/// A function of two lanes, which have zeros above them. What does not fit a lane is still
/// in the result.
fn on_lanes(f: OfTwo, signed: bool, size: u8, a: u64, b: u64) -> (u64, bool) {
    let (x, y) = (number(a, size, signed), number(b, size, signed));
    let result = match f {
        OfTwo::Add => x + y,
        OfTwo::Sub => x - y,
        OfTwo::Mul => x * y,
        OfTwo::MulPolynomials => {
            let bits = (0..8 * size).filter(|bit| b >> bit & 1 == 1);
            return (bits.fold(0, |product, bit| product ^ a << bit), false);
        }
        OfTwo::SaturatedAdd => return saturate(x + y, size, signed),
        OfTwo::SaturatedSub => return saturate(x - y, size, signed),
        OfTwo::HalvedAdd => (x + y) >> 1,
        OfTwo::RoundedHalvedAdd => (x + y + 1) >> 1,
        OfTwo::HalvedSub => (x - y) >> 1,
        OfTwo::Max => x.max(y),
        OfTwo::Min => x.min(y),
        OfTwo::Distance => (x - y).abs(),
        OfTwo::Shift { rounds, saturates } => {
            let shifted = shift(x, b as i8, rounds);
            if saturates {
                return saturate(shifted, size, signed);
            }
            shifted
        }
        OfTwo::DoubledHigh { rounds } => {
            let bits = 8 * size;
            let half = if rounds { 1 << (bits - 1) } else { 0 };
            return saturate((2 * x * y + half) >> bits, size, signed);
        }
        OfTwo::Equal => return (mask(x == y), false),
        OfTwo::Greater => return (mask(x > y), false),
        OfTwo::GreaterOrEqual => return (mask(x >= y), false),
        OfTwo::AnyCommonBit => return (mask(a & b != 0), false),
    };
    (result as u64, false)
}

/// A number of at most 64 bits shifted left by `amount`, or right if that is negative. A
/// result beyond 64 bits is right in those, and beyond them on the right side of all numbers
/// that fit.
fn shift(value: i128, amount: i8, rounds: bool) -> i128 {
    let distance = amount.unsigned_abs();
    if amount >= 0 {
        return match distance {
            0..64 => value << distance,
            // Nothing is left in a lane, and all but 0 is too large for one.
            _ => value.signum() << 64,
        };
    }
    match (rounds, distance) {
        // Less than half of the last place, whatever the number is.
        (true, 65..) => 0,
        (true, _) => (value + (1 << (distance - 1))) >> distance,
        (false, _) => value >> distance.min(64),
    }
}

/// Half of the function `f` of two operands. `count` says how many of its lanes are used.
#[inline(never)]
pub fn of_two(f: OfTwo, signed: bool, size: u8, count: u8, a: u64, b: u64) -> (u64, bool) {
    join_saturated(size, count, |i| {
        on_lanes(f, signed, size, lane(a, size, i), lane(b, size, i))
    })
}

/// Half of a sum or difference of `c` and the function `f` of two operands.
#[inline(never)]
pub fn accumulate(f: OfTwo, signed: bool, sub: bool, size: u8, [a, b, c]: [u64; 3]) -> u64 {
    join(size, 8 / size, |i| {
        let (value, _) = on_lanes(f, signed, size, lane(a, size, i), lane(b, size, i));
        match sub {
            true => lane(c, size, i).wrapping_sub(value),
            false => lane(c, size, i).wrapping_add(value),
        }
    })
}

/// The saturated sums of numbers that are signed or not and others that are the opposite.
#[inline(never)]
pub fn add_other(signed: bool, size: u8, count: u8, a: u64, other: u64) -> (u64, bool) {
    join_saturated(size, count, |i| {
        let a = number(lane(a, size, i), size, signed);
        let other = number(lane(other, size, i), size, !signed);
        saturate(a + other, size, signed)
    })
}

/// Lane number `i` of two halves, where those of `second` follow those of `first`.
fn lane_of_both(first: u64, second: u64, size: u8, i: u8) -> u64 {
    match i < 8 / size {
        true => lane(first, size, i),
        false => lane(second, size, i - 8 / size),
    }
}

/// The function `f` of each two neighbours in two halves.
#[inline(never)]
pub fn pairs(f: OfTwo, signed: bool, size: u8, first: u64, second: u64) -> u64 {
    join(size, 8 / size, |i| {
        let [a, b] = [2 * i, 2 * i + 1].map(|i| lane_of_both(first, second, size, i));
        on_lanes(f, signed, size, a, b).0
    })
}

/// The sum of each two neighbours of `size` bytes and a lane of `old`, which is as large as
/// both.
#[inline(never)]
pub fn pair_sums(signed: bool, size: u8, a: u64, old: u64) -> u64 {
    join(2 * size, 4 / size, |i| {
        let [low, high] = [2 * i, 2 * i + 1].map(|i| number(lane(a, size, i), size, signed));
        lane(old, 2 * size, i).wrapping_add((low + high) as u64)
    })
}

/// The function `f` of all lanes of the halves that are used. A `long` result has twice the
/// size of a lane.
#[inline(never)]
pub fn reduce(f: OfTwo, signed: bool, long: bool, size: u8, halves: &[u64]) -> u64 {
    let to = if long { 2 * size } else { size };
    let lanes = halves
        .iter()
        .flat_map(|&half| (0..8 / size).map(move |i| lane(half, size, i)));
    let numbers = lanes.map(|lane| extend(lane, size, signed));
    // A number that is extended to all bits is the same in a lane of any size.
    let all = numbers.reduce(|a, b| on_lanes(f, signed, 8, a, b).0);
    all.expect("there are lanes") & ones(to)
}

/// The first `count` of the lanes of `2 * size` bytes of two halves, each as one of `size`
/// bytes. `from` and `to` say whether they are signed before and after.
#[inline(never)]
pub fn narrow(from: bool, to: bool, size: u8, count: u8, [first, second]: [u64; 2]) -> (u64, bool) {
    join_saturated(size, count, |i| {
        let wide = lane_of_both(first, second, 2 * size, i);
        saturate(number(wide, 2 * size, from), size, to)
    })
}

/// The same lanes without their upper halves.
#[inline(never)]
pub fn cut(size: u8, first: u64, second: u64) -> u64 {
    join(size, 8 / size, |i| lane_of_both(first, second, 2 * size, i))
}

/// The lanes of the lower or upper half of `a`, each shifted left into one of twice the size.
#[inline(never)]
pub fn widen(size: u8, upper: bool, a: u64) -> u64 {
    let first = if upper { 4 / size } else { 0 };
    join(2 * size, 4 / size, |i| {
        lane(a, size, first + i) << (8 * size)
    })
}

/// Half of a permutation of lanes of less than 8 bytes. For [`Permutation::Unzip`] the two
/// halves are what it takes every other lane of, and for the others those of `rn` and `rm` in
/// the same place. `second` is that of the instruction, except for [`Permutation::Zip`]:
/// there it is whether the upper lanes are taken of these two.
#[inline(never)]
pub fn permute(how: Permutation, second: bool, size: u8, a: u64, b: u64) -> u64 {
    let (count, second) = (8 / size, u8::from(second));
    join(size, count, |i| match how {
        Permutation::Unzip => lane_of_both(a, b, size, 2 * i + second),
        Permutation::Transpose => lane(if i % 2 == 0 { a } else { b }, size, i & !1 | second),
        Permutation::Zip => {
            let from = if i % 2 == 0 { a } else { b };
            lane(from, size, second * (count / 2) + i / 2)
        }
    })
}

/// The bytes that `indexes` names in the first registers of `table`, whose halves follow
/// each other, and for a number without one the byte of `other`.
#[inline(never)]
pub fn look_up(indexes: u64, other: u64, registers: u8, table: &[u64; 8]) -> u64 {
    join(1, 8, |i| {
        let index = lane(indexes, 1, i) as u8;
        match index < 16 * registers {
            true => lane(table[usize::from(index / 8)], 1, index % 8),
            false => lane(other, 1, i),
        }
    })
}

/// The low lane of `a` in every lane.
pub fn repeat(size: u8, a: u64) -> u64 {
    (a & ones(size)) * (u64::MAX / ones(size))
}

/// `old` with the low lane of `a` at bit `place`.
pub fn insert(size: u8, place: u32, a: u64, old: u64) -> u64 {
    old & !(ones(size) << place) | (a & ones(size)) << place
}
