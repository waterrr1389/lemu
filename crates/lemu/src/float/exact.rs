//! Every operation in every case, from its definition.
//!
//! An operation finds its result exactly, or exactly enough to round it, and
//! then [`round`] is the only place that rounds and raises flags.
//!
//! Operations are inlined with the reading and the rounding of numbers, so that a
//! caller whose rules are a constant pays nothing for the others. Such a caller puts
//! each into a function that is not inlined.

use super::{
    Flags, Format, HalfPrecision, Integer, NanResult, NanToInteger, Rounded, Rounding, Rules,
    Subnormals, Tininess, nan_from, operands,
};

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

/// Whether the largest exponent of this format is one of numbers.
fn has_only_numbers(rules: Rules, format: Format) -> bool {
    format == Format::Half && rules.half == HalfPrecision::Alternative
}

#[inline(always)]
fn unpack(rules: Rules, format: Format, bits: u64) -> Number {
    let negative = format.is_negative(bits);
    let magnitude = bits & (format.sign_bit() - 1);
    let field = (magnitude >> (format.precision() - 1)) as u32;
    let fraction = magnitude & (format.quiet_bit() * 2 - 1);
    if field == format.special() && !has_only_numbers(rules, format) {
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
        Rounding::Odd => lost != 0 && kept & 1 == 0,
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
#[inline(always)]
fn round(rules: Rules, format: Format, rounding: Rounding, value: Exact) -> Rounded {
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
    let below = unbounded < format.lowest();
    if below && rules.subnormals == Subnormals::Flushed && format != Format::Half {
        return (format.signed(negative, 0), Flags::UNDERFLOW);
    }
    let mut lowest = unbounded.max(format.lowest());
    let (mut kept, inexact) = to_multiple(rounding, value, lowest);
    let tiny = below
        && match rules.tininess {
            Tininess::BeforeRounding => true,
            // One that rounds up to the smallest normal number is not tiny if it
            // would do that without the limit on exponents.
            Tininess::AfterRounding => {
                let (free, _) = to_multiple(rounding, value, unbounded);
                unbounded + 1 < format.lowest() || free >> precision == 0
            }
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
    if has_only_numbers(rules, format) {
        if field > format.special() {
            return (
                format.signed(negative, format.sign_bit() - 1),
                Flags::INVALID,
            );
        }
    } else if field >= format.special() {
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

/// The same result with the flags that its operands raised.
fn with(raised: Flags, (bits, flags): Rounded) -> Rounded {
    (bits, flags.and(raised))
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

/// `a + b`.
#[inline(always)]
pub fn add(rules: Rules, format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let result = match (unpack(rules, format, a), unpack(rules, format, b)) {
        (Number::Nan, _) | (_, Number::Nan) => nan_from(rules, format, &[a, b]),
        (Number::Infinite { negative: x }, Number::Infinite { negative: y }) if x != y => {
            invalid(format)
        }
        (Number::Infinite { negative }, _) | (_, Number::Infinite { negative }) => {
            infinity(format, negative)
        }
        (Number::Finite(x), Number::Finite(y)) => {
            round(rules, format, rounding, sum(rounding, x, y))
        }
    };
    with(raised, result)
}

fn product(a: Exact, b: Exact) -> Exact {
    Exact {
        negative: a.negative != b.negative,
        significand: a.significand * b.significand,
        exponent: a.exponent + b.exponent,
    }
}

/// `a * b`.
#[inline(always)]
pub fn multiply(rules: Rules, format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let negative = format.is_negative(a) != format.is_negative(b);
    let result = match (unpack(rules, format, a), unpack(rules, format, b)) {
        (Number::Nan, _) | (_, Number::Nan) => nan_from(rules, format, &[a, b]),
        (Number::Finite(x), Number::Finite(y)) => round(rules, format, rounding, product(x, y)),
        (Number::Finite(x), _) | (_, Number::Finite(x)) if x.significand == 0 => invalid(format),
        _ => infinity(format, negative),
    };
    with(raised, result)
}

/// Whether these are infinity and zero, whose product is not defined.
fn is_undefined(factors: (Number, Number)) -> bool {
    match factors {
        (Number::Infinite { .. }, Number::Finite(x))
        | (Number::Finite(x), Number::Infinite { .. }) => x.significand == 0,
        _ => false,
    }
}

/// `a * b + c`, rounded once.
#[inline(always)]
pub fn multiply_add(
    rules: Rules,
    format: Format,
    rounding: Rounding,
    a: u64,
    b: u64,
    c: u64,
) -> Rounded {
    let ([a, b, c], raised) = operands(rules, format, [a, b, c]);
    let negative = format.is_negative(a) != format.is_negative(b);
    let factors = (unpack(rules, format, a), unpack(rules, format, b));
    let result = match (factors, unpack(rules, format, c)) {
        // This is invalid even if `c` is a quiet NaN, which is not the result then.
        _ if is_undefined(factors) => match format.is_signaling(c) {
            true => nan_from(rules, format, &[c]),
            false => invalid(format),
        },
        ((Number::Nan, _) | (_, Number::Nan), _) | (_, Number::Nan) => {
            nan_from(rules, format, &[c, a, b])
        }
        ((Number::Finite(x), Number::Finite(y)), Number::Finite(z)) => {
            round(rules, format, rounding, sum(rounding, product(x, y), z))
        }
        ((Number::Finite(_), Number::Finite(_)), Number::Infinite { negative }) => {
            infinity(format, negative)
        }
        (_, Number::Infinite { negative: other }) if other != negative => invalid(format),
        _ => infinity(format, negative),
    };
    with(raised, result)
}

/// `a / b`.
#[inline(always)]
pub fn divide(rules: Rules, format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let negative = format.is_negative(a) != format.is_negative(b);
    let zero = (format.signed(negative, 0), Flags::NONE);
    let result = match (unpack(rules, format, a), unpack(rules, format, b)) {
        (Number::Nan, _) | (_, Number::Nan) => nan_from(rules, format, &[a, b]),
        (Number::Infinite { .. }, Number::Infinite { .. }) => invalid(format),
        (Number::Infinite { .. }, _) => infinity(format, negative),
        (_, Number::Infinite { .. }) => zero,
        (Number::Finite(x), Number::Finite(y)) => match (x.significand, y.significand) {
            (0, 0) => invalid(format),
            (_, 0) => (infinity(format, negative).0, Flags::DIVIDE_BY_ZERO),
            (0, _) => zero,
            (dividend, divisor) => {
                // The divisor has at most 53 bits, which leaves 74 for the result.
                let by = dividend.leading_zeros();
                let dividend = dividend << by;
                let quotient = dividend / divisor;
                let rest = dividend - quotient * divisor;
                let value = Exact {
                    negative,
                    significand: quotient | u128::from(rest != 0),
                    exponent: x.exponent - by as i32 - y.exponent,
                };
                round(rules, format, rounding, value)
            }
        },
    };
    with(raised, result)
}

/// The square root, which is invalid for numbers below zero.
#[inline(always)]
pub fn square_root(rules: Rules, format: Format, rounding: Rounding, a: u64) -> Rounded {
    let ([a], raised) = operands(rules, format, [a]);
    let result = match unpack(rules, format, a) {
        Number::Nan => nan_from(rules, format, &[a]),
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
            round(rules, format, rounding, value)
        }
    };
    with(raised, result)
}

/// The number in another format. A NaN that is [kept](NanResult::Propagated)
/// has as many of its upper bits as there is room for.
#[inline(always)]
pub fn convert(rules: Rules, from: Format, to: Format, rounding: Rounding, a: u64) -> Rounded {
    let ([a], raised) = operands(rules, from, [a]);
    let negative = from.is_negative(a);
    let result = match unpack(rules, from, a) {
        Number::Nan if has_only_numbers(rules, to) => (to.signed(negative, 0), Flags::INVALID),
        Number::Nan => {
            let (nan, flags) = nan_from(rules, from, &[a]);
            let result = match rules.nan_result {
                NanResult::Canonical => to.nan(),
                NanResult::Propagated => {
                    let fraction = nan & (from.quiet_bit() * 2 - 1);
                    let aligned = fraction << (64 - from.precision());
                    let magnitude = to.infinity() | aligned >> (64 - to.precision());
                    to.signed(negative, magnitude)
                }
            };
            (result, flags)
        }
        Number::Infinite { .. } if has_only_numbers(rules, to) => {
            (to.signed(negative, to.sign_bit() - 1), Flags::INVALID)
        }
        Number::Infinite { negative } => infinity(to, negative),
        Number::Finite(x) => round(rules, to, rounding, x),
    };
    with(raised, result)
}

/// The number for an integer in the low bits of a register.
#[inline(always)]
pub fn from_integer(
    rules: Rules,
    format: Format,
    rounding: Rounding,
    from: Integer,
    bits: u64,
) -> Rounded {
    let value = from.value(bits);
    let exact = Exact {
        negative: value < 0,
        significand: value.unsigned_abs(),
        exponent: 0,
    };
    round(rules, format, rounding, exact)
}

/// The integer, with zeros above one of 32 bits. What does not fit becomes the
/// closest one that does, and a NaN what the rules say. That is invalid, and then
/// inexact is not raised.
#[inline(always)]
pub fn to_integer(
    rules: Rules,
    format: Format,
    rounding: Rounding,
    to: Integer,
    a: u64,
) -> Rounded {
    let ([a], raised) = operands(rules, format, [a]);
    let (least, most) = to.range();
    let (value, inexact) = match unpack(rules, format, a) {
        Number::Nan => {
            let value = match rules.nan_to_integer {
                NanToInteger::Largest => most,
                NanToInteger::Zero => 0,
            };
            return (to.register(value), Flags::INVALID);
        }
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
    let flags = match fitting == value {
        true => Flags::INEXACT.when(inexact),
        false => Flags::INVALID,
    };
    with(raised, (to.register(fitting), flags))
}
