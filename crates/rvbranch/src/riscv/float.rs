//! Arithmetic of IEEE 754 on the bits of numbers, in software.
//!
//! The host's own arithmetic is not used: its rounding mode, flags and NaNs
//! differ from host to host, and a run has to be the same everywhere.
//!
//! Every operation first finds its result exactly, or exactly enough to round
//! it, and then [`round`] is the only place that rounds and raises flags. What
//! IEEE 754 leaves open is decided as RISC-V does: a NaN result is always the
//! canonical one, and a number is tiny if it is so after rounding.

use std::cmp::Ordering;

/// A binary interchange format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Single,
    Double,
}

/// What to do with a result between two numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rounding {
    /// To the nearest, and from the middle to the even one.
    NearestEven,
    TowardZero,
    Down,
    Up,
    /// To the nearest, and from the middle away from zero.
    NearestAway,
}

/// Exceptions that an operation raised, as bits of `fflags`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags(pub u8);

impl Flags {
    pub const NONE: Self = Self(0);
    pub const INEXACT: Self = Self(1);
    pub const UNDERFLOW: Self = Self(2);
    pub const OVERFLOW: Self = Self(4);
    pub const DIVIDE_BY_ZERO: Self = Self(8);
    pub const INVALID: Self = Self(16);

    fn when(self, raised: bool) -> Self {
        if raised { self } else { Self::NONE }
    }

    fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Integers that a number can be converted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Integer {
    I32,
    U32,
    I64,
    U64,
}

/// A result, and what was raised on the way to it.
pub type Rounded = (u64, Flags);

impl Format {
    /// Bits of a significand, with the first one that is not stored.
    const fn precision(self) -> u32 {
        match self {
            Self::Single => 24,
            Self::Double => 53,
        }
    }

    /// Bits of the whole number.
    const fn bits(self) -> u32 {
        match self {
            Self::Single => 32,
            Self::Double => 64,
        }
    }

    /// The largest exponent field, which infinities and NaNs have.
    const fn special(self) -> u32 {
        (1 << (self.bits() - self.precision())) - 1
    }

    /// Exponent of the lowest bit of the smallest numbers.
    const fn lowest(self) -> i32 {
        // The bias is half of `special`, and the exponent field starts at 1.
        1 - (self.special() / 2) as i32 - (self.precision() as i32 - 1)
    }

    const fn sign_bit(self) -> u64 {
        1 << (self.bits() - 1)
    }

    const fn infinity(self) -> u64 {
        (self.special() as u64) << (self.precision() - 1)
    }

    /// The NaN that every operation gives.
    pub const fn nan(self) -> u64 {
        self.infinity() | self.quiet_bit()
    }

    const fn quiet_bit(self) -> u64 {
        1 << (self.precision() - 2)
    }

    const fn signed(self, negative: bool, magnitude: u64) -> u64 {
        if negative {
            self.sign_bit() | magnitude
        } else {
            magnitude
        }
    }

    pub const fn is_nan(self, bits: u64) -> bool {
        bits & (self.sign_bit() - 1) > self.infinity()
    }

    const fn is_signaling(self, bits: u64) -> bool {
        self.is_nan(bits) && bits & self.quiet_bit() == 0
    }

    const fn is_negative(self, bits: u64) -> bool {
        bits & self.sign_bit() != 0
    }

    /// What a register holds that has this number: a narrower one has ones
    /// above it.
    pub const fn boxed(self, bits: u64) -> u64 {
        match self {
            Self::Single => bits | 0xffff_ffff_0000_0000,
            Self::Double => bits,
        }
    }

    /// The number in a register, which is a NaN if it was not
    /// [boxed](Self::boxed).
    pub const fn unboxed(self, register: u64) -> u64 {
        match self {
            Self::Single if register >> 32 == 0xffff_ffff => register & 0xffff_ffff,
            Self::Single => self.nan(),
            Self::Double => register,
        }
    }
}

/// `significand * 2^exponent`, with a sign. Zero has a sign, too.
#[derive(Clone, Copy)]
struct Exact {
    negative: bool,
    significand: u128,
    exponent: i32,
}

#[derive(Clone, Copy)]
enum Number {
    Finite(Exact),
    Infinite { negative: bool },
    Nan,
}

fn unpack(format: Format, bits: u64) -> Number {
    let negative = format.is_negative(bits);
    let magnitude = bits & (format.sign_bit() - 1);
    let field = (magnitude >> (format.precision() - 1)) as u32;
    let fraction = magnitude & (format.quiet_bit() * 2 - 1);
    if field == format.special() {
        return match fraction {
            0 => Number::Infinite { negative },
            _ => Number::Nan,
        };
    }
    // Numbers with field 0 have the exponent of field 1, but no hidden bit.
    let hidden = u64::from(field != 0) << (format.precision() - 1);
    Number::Finite(Exact {
        negative,
        significand: (fraction | hidden).into(),
        exponent: format.lowest() + field.max(1) as i32 - 1,
    })
}

/// Shifts right. If a bit is lost, the lowest one is set, so that the result
/// still lies on the same side of everything it may be compared with.
fn shift_right_sticky(value: u128, by: u32) -> u128 {
    let shifted = value.checked_shr(by).unwrap_or(0);
    let back = shifted.checked_shl(by).unwrap_or(0);
    shifted | u128::from(back != value)
}

/// Whether to go to the next larger magnitude from `kept`, when `lost` of
/// `one` was cut off.
fn rounds_up(rounding: Rounding, negative: bool, kept: u128, lost: u128, one: u128) -> bool {
    let half = one / 2;
    match rounding {
        Rounding::NearestEven => lost > half || lost == half && lost != 0 && kept & 1 == 1,
        Rounding::NearestAway => lost >= half && lost != 0,
        Rounding::TowardZero => false,
        Rounding::Down => negative && lost != 0,
        Rounding::Up => !negative && lost != 0,
    }
}

/// `value` as a multiple of `2^lowest`, rounded, and whether that is inexact.
/// There must be room for it.
fn to_multiple(rounding: Rounding, value: Exact, lowest: i32) -> (u128, bool) {
    let Ok(by) = u32::try_from(lowest - value.exponent) else {
        return (value.significand << (value.exponent - lowest), false);
    };
    // Far below the lowest bit only the fact that there is something matters.
    let (significand, by) = match by {
        0..=126 => (value.significand, by),
        _ => (shift_right_sticky(value.significand, by - 126), 126),
    };
    let one = 1 << by;
    let (kept, lost) = (significand >> by, significand & (one - 1));
    let up = rounds_up(rounding, value.negative, kept, lost, one);
    (kept + u128::from(up), lost != 0)
}

/// The number of the format for `value`. If the lowest bit of the significand
/// stands for something inexact, there must be at least two more bits than the
/// format has.
fn round(format: Format, rounding: Rounding, value: Exact) -> Rounded {
    let Exact {
        negative,
        significand,
        exponent,
    } = value;
    if significand == 0 {
        return (format.signed(negative, 0), Flags::NONE);
    }
    let precision = format.precision();
    // Exponent of the lowest bit that a result of any size would have.
    let unbounded = exponent + 127 - significand.leading_zeros() as i32 - (precision as i32 - 1);
    let mut lowest = unbounded.max(format.lowest());
    let (mut kept, inexact) = to_multiple(rounding, value, lowest);
    let tiny = unbounded < format.lowest() && {
        // One that rounds up to the smallest normal number is not tiny if it
        // would do that without the limit on exponents.
        let (free, _) = to_multiple(rounding, value, unbounded);
        unbounded + 1 < format.lowest() || free >> precision == 0
    };
    if kept >> precision != 0 {
        kept >>= 1;
        lowest += 1;
    }
    let hidden = 1 << (precision - 1);
    let field = match kept < hidden {
        true => 0,
        false => (lowest - format.lowest()) as u32 + 1,
    };
    if field >= format.special() {
        // To infinity, or to the largest number if that is where it rounds.
        let up = rounds_up(rounding, negative, 1, 3, 4);
        let magnitude = format.infinity() - u64::from(!up);
        let flags = Flags::OVERFLOW.and(Flags::INEXACT);
        return (format.signed(negative, magnitude), flags);
    }
    let magnitude = u64::from(field) << (precision - 1) | (kept & (hidden - 1)) as u64;
    let flags = Flags::INEXACT
        .when(inexact)
        .and(Flags::UNDERFLOW.when(tiny && inexact));
    (format.signed(negative, magnitude), flags)
}

/// A NaN because one of the operands is one.
fn nan_from(format: Format, operands: &[u64]) -> Rounded {
    let signaling = operands.iter().any(|&bits| format.is_signaling(bits));
    (format.nan(), Flags::INVALID.when(signaling))
}

fn invalid(format: Format) -> Rounded {
    (format.nan(), Flags::INVALID)
}

fn infinity(format: Format, negative: bool) -> Rounded {
    (format.signed(negative, format.infinity()), Flags::NONE)
}

/// Exact, except that the lowest bit may stand for something smaller.
fn sum(rounding: Rounding, a: Exact, b: Exact) -> Exact {
    // Two bits remain for the carry and the sign.
    let align = |x: Exact| {
        let by = x.significand.leading_zeros() as i32 - 2;
        match x.significand {
            0 => x,
            _ => Exact {
                significand: x.significand << by,
                exponent: x.exponent - by,
                ..x
            },
        }
    };
    let (a, b) = (align(a), align(b));
    if a.significand == 0 && b.significand == 0 {
        let negative = match a.negative == b.negative {
            true => a.negative,
            false => rounding == Rounding::Down,
        };
        return Exact { negative, ..a };
    }
    if a.significand == 0 {
        return b;
    }
    if b.significand == 0 {
        return a;
    }
    let (large, small) = if a.exponent >= b.exponent {
        (a, b)
    } else {
        (b, a)
    };
    // Operands have at most 106 bits, so nothing is lost by a short shift. After
    // a longer one, so much of the larger operand remains that the lowest bit
    // is far below what is kept.
    let shifted = shift_right_sticky(small.significand, (large.exponent - small.exponent) as u32);
    let signed = |negative: bool, value: u128| match negative {
        true => -(value as i128),
        false => value as i128,
    };
    let total = signed(large.negative, large.significand) + signed(small.negative, shifted);
    Exact {
        negative: match total {
            0 => rounding == Rounding::Down,
            _ => total < 0,
        },
        significand: total.unsigned_abs(),
        exponent: large.exponent,
    }
}

/// The same number with the other sign, also for NaNs.
pub fn negate(format: Format, a: u64) -> u64 {
    a ^ format.sign_bit()
}

pub fn add(format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    match (unpack(format, a), unpack(format, b)) {
        (Number::Nan, _) | (_, Number::Nan) => nan_from(format, &[a, b]),
        (Number::Infinite { negative: x }, Number::Infinite { negative: y }) if x != y => {
            invalid(format)
        }
        (Number::Infinite { negative }, _) | (_, Number::Infinite { negative }) => {
            infinity(format, negative)
        }
        (Number::Finite(x), Number::Finite(y)) => round(format, rounding, sum(rounding, x, y)),
    }
}

pub fn subtract(format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    add(format, rounding, a, negate(format, b))
}

fn product(a: Exact, b: Exact) -> Exact {
    Exact {
        negative: a.negative != b.negative,
        significand: a.significand * b.significand,
        exponent: a.exponent + b.exponent,
    }
}

pub fn multiply(format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    let negative = format.is_negative(a) != format.is_negative(b);
    match (unpack(format, a), unpack(format, b)) {
        (Number::Nan, _) | (_, Number::Nan) => nan_from(format, &[a, b]),
        (Number::Finite(x), Number::Finite(y)) => round(format, rounding, product(x, y)),
        (Number::Finite(x), _) | (_, Number::Finite(x)) if x.significand == 0 => invalid(format),
        _ => infinity(format, negative),
    }
}

/// `a * b + c`, rounded once.
pub fn multiply_add(format: Format, rounding: Rounding, a: u64, b: u64, c: u64) -> Rounded {
    let negative = format.is_negative(a) != format.is_negative(b);
    let factors = (unpack(format, a), unpack(format, b));
    // Infinity times zero is invalid even if `c` is a quiet NaN.
    let undefined = match factors {
        (Number::Infinite { .. }, Number::Finite(x))
        | (Number::Finite(x), Number::Infinite { .. }) => x.significand == 0,
        _ => false,
    };
    if undefined {
        return invalid(format);
    }
    match (factors, unpack(format, c)) {
        ((Number::Nan, _) | (_, Number::Nan), _) | (_, Number::Nan) => nan_from(format, &[a, b, c]),
        ((Number::Finite(x), Number::Finite(y)), Number::Finite(z)) => {
            round(format, rounding, sum(rounding, product(x, y), z))
        }
        ((Number::Finite(_), Number::Finite(_)), Number::Infinite { negative }) => {
            infinity(format, negative)
        }
        (_, Number::Infinite { negative: other }) if other != negative => invalid(format),
        _ => infinity(format, negative),
    }
}

pub fn divide(format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    let negative = format.is_negative(a) != format.is_negative(b);
    match (unpack(format, a), unpack(format, b)) {
        (Number::Nan, _) | (_, Number::Nan) => nan_from(format, &[a, b]),
        (Number::Infinite { .. }, Number::Infinite { .. }) => invalid(format),
        (Number::Infinite { .. }, _) => infinity(format, negative),
        (_, Number::Infinite { .. }) => (format.signed(negative, 0), Flags::NONE),
        (Number::Finite(x), Number::Finite(y)) => {
            if y.significand == 0 {
                return match x.significand {
                    0 => invalid(format),
                    _ => (infinity(format, negative).0, Flags::DIVIDE_BY_ZERO),
                };
            }
            if x.significand == 0 {
                return (format.signed(negative, 0), Flags::NONE);
            }
            // The divisor has at most 53 bits, which leaves 74 for the result.
            let by = x.significand.leading_zeros();
            let dividend = x.significand << by;
            let quotient = dividend / y.significand;
            let rest = dividend - quotient * y.significand;
            let value = Exact {
                negative,
                significand: quotient | u128::from(rest != 0),
                exponent: x.exponent - by as i32 - y.exponent,
            };
            round(format, rounding, value)
        }
    }
}

pub fn square_root(format: Format, rounding: Rounding, a: u64) -> Rounded {
    match unpack(format, a) {
        Number::Nan => nan_from(format, &[a]),
        Number::Finite(x) if x.significand == 0 => (a, Flags::NONE),
        Number::Finite(Exact { negative: true, .. }) | Number::Infinite { negative: true } => {
            invalid(format)
        }
        Number::Infinite { .. } => (a, Flags::NONE),
        Number::Finite(x) => {
            // With an even exponent and at least 126 bits, the root has 63.
            let by = x.significand.leading_zeros() as i32 - 1;
            let by = by - (x.exponent - by).rem_euclid(2);
            let square = x.significand << by;
            let root = square.isqrt();
            let value = Exact {
                negative: false,
                significand: root | u128::from(root * root != square),
                exponent: (x.exponent - by) / 2,
            };
            round(format, rounding, value)
        }
    }
}

/// How `a` compares with `b`, which nothing does with a NaN.
fn compare(format: Format, a: u64, b: u64) -> Option<Ordering> {
    if format.is_nan(a) || format.is_nan(b) {
        return None;
    }
    // Both zeros become 0.
    let ordered = |bits: u64| {
        let magnitude = (bits & (format.sign_bit() - 1)) as i64;
        if format.is_negative(bits) {
            -magnitude
        } else {
            magnitude
        }
    };
    Some(ordered(a).cmp(&ordered(b)))
}

/// Only a signaling NaN is invalid here.
pub fn equal(format: Format, a: u64, b: u64) -> (bool, Flags) {
    let equal = compare(format, a, b) == Some(Ordering::Equal);
    (equal, nan_from(format, &[a, b]).1)
}

/// Any NaN is invalid here.
pub fn less(format: Format, a: u64, b: u64) -> (bool, Flags) {
    let order = compare(format, a, b);
    (
        order.is_some_and(Ordering::is_lt),
        Flags::INVALID.when(order.is_none()),
    )
}

/// Any NaN is invalid here.
pub fn less_or_equal(format: Format, a: u64, b: u64) -> (bool, Flags) {
    let order = compare(format, a, b);
    (
        order.is_some_and(Ordering::is_le),
        Flags::INVALID.when(order.is_none()),
    )
}

/// The smaller number; one that is a number, if there is one. -0 is smaller
/// than +0.
pub fn minimum(format: Format, a: u64, b: u64) -> Rounded {
    choose(format, a, b, Ordering::Less)
}

/// The larger number, like [`minimum`].
pub fn maximum(format: Format, a: u64, b: u64) -> Rounded {
    choose(format, a, b, Ordering::Greater)
}

fn choose(format: Format, a: u64, b: u64, wanted: Ordering) -> Rounded {
    let (nan, flags) = nan_from(format, &[a, b]);
    let chosen = match compare(format, a, b) {
        Some(Ordering::Equal) => {
            // They differ at most in the sign of zero.
            let first = format.is_negative(a) == (wanted == Ordering::Less);
            if first { a } else { b }
        }
        Some(order) if order == wanted => a,
        Some(_) => b,
        None if !format.is_nan(a) => a,
        None if !format.is_nan(b) => b,
        None => nan,
    };
    (chosen, flags)
}

/// One bit for the kind of number, as FCLASS gives it.
pub fn classify(format: Format, a: u64) -> u64 {
    let negative = format.is_negative(a);
    let magnitude = a & (format.sign_bit() - 1);
    let signed = |if_negative: u32, if_positive: u32| match negative {
        true => if_negative,
        false => if_positive,
    };
    let kind = if format.is_signaling(a) {
        8
    } else if format.is_nan(a) {
        9
    } else if magnitude == format.infinity() {
        signed(0, 7)
    } else if magnitude >= format.quiet_bit() * 2 {
        signed(1, 6)
    } else if magnitude != 0 {
        signed(2, 5)
    } else {
        signed(3, 4)
    };
    1 << kind
}

/// The number in another format.
pub fn convert(from: Format, to: Format, rounding: Rounding, a: u64) -> Rounded {
    match unpack(from, a) {
        Number::Nan => (to.nan(), nan_from(from, &[a]).1),
        Number::Infinite { negative } => infinity(to, negative),
        Number::Finite(x) => round(to, rounding, x),
    }
}

impl Integer {
    /// The value of an integer in the low bits of a register.
    fn value(self, bits: u64) -> i128 {
        match self {
            Self::I32 => (bits as i32).into(),
            Self::U32 => (bits as u32).into(),
            Self::I64 => (bits as i64).into(),
            Self::U64 => bits.into(),
        }
    }

    fn range(self) -> (i128, i128) {
        match self {
            Self::I32 => (i32::MIN.into(), i32::MAX.into()),
            Self::U32 => (0, u32::MAX.into()),
            Self::I64 => (i64::MIN.into(), i64::MAX.into()),
            Self::U64 => (0, u64::MAX.into()),
        }
    }
}

/// Integers in registers are sign-extended from their own size, also unsigned
/// ones.
pub fn from_integer(format: Format, rounding: Rounding, from: Integer, bits: u64) -> Rounded {
    let value = from.value(bits);
    let exact = Exact {
        negative: value < 0,
        significand: value.unsigned_abs(),
        exponent: 0,
    };
    round(format, rounding, exact)
}

/// What does not fit becomes the closest integer that does, and a NaN the
/// largest one. That is invalid, and then nothing else is raised.
pub fn to_integer(format: Format, rounding: Rounding, to: Integer, a: u64) -> Rounded {
    let (least, most) = to.range();
    let (value, inexact) = match unpack(format, a) {
        Number::Nan => (i128::MAX, false),
        Number::Infinite { negative } => (if negative { i128::MIN } else { i128::MAX }, false),
        // At least 2^64, too large for each of them.
        Number::Finite(x) if x.significand != 0 && x.exponent > 64 => {
            (if x.negative { i128::MIN } else { i128::MAX }, false)
        }
        Number::Finite(x) => {
            let (magnitude, inexact) = to_multiple(rounding, x, 0);
            let magnitude = magnitude as i128;
            (if x.negative { -magnitude } else { magnitude }, inexact)
        }
    };
    let fitting = value.clamp(least, most);
    let result = match to {
        Integer::I32 | Integer::U32 => fitting as i32 as u64,
        Integer::I64 | Integer::U64 => fitting as u64,
    };
    match fitting == value {
        true => (result, Flags::INEXACT.when(inexact)),
        false => (result, Flags::INVALID),
    }
}
