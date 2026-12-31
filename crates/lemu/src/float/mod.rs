//! Arithmetic of IEEE 754 on the bits of numbers, in software.
//!
//! `exact` has the definition of everything, with integers alone, so the
//! functions of this module give the same on every host. `host` has shortcuts
//! through the arithmetic of the host, for the interpreter, which asks first
//! whether that can be relied on.
//!
//! What IEEE 754 leaves open is decided by the [`Rules`] that every operation
//! takes. The shortcuts take none, so only a machine for whose rules they are
//! right may use them.

mod exact;
pub(crate) mod host;

pub use exact::{
    add, convert, divide, from_fixed, from_integer, multiply, multiply_add, multiply_extended,
    reciprocal_estimate, reciprocal_estimate_of_integer, reciprocal_exponent,
    reciprocal_square_root_estimate, reciprocal_square_root_estimate_of_integer,
    reciprocal_square_root_step, reciprocal_step, round_to_integral, square_root, to_fixed,
    to_integer,
};
use std::cmp::Ordering;

/// A binary interchange format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// `binary16`, only for [`convert`]. The other functions are neither specified
    /// nor tested for it.
    Half,
    /// `binary32`, a `float` in C.
    Single,
    /// `binary64`, a `double` in C.
    Double,
}

/// What to do with a result between two numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rounding {
    /// To the nearest, and from the middle to the even one.
    NearestEven,
    /// To the one closer to zero.
    TowardZero,
    /// To the smaller one.
    Down,
    /// To the larger one.
    Up,
    /// To the nearest, and from the middle away from zero.
    NearestAway,
    /// To the one whose lowest bit is set. Rounding that once more, to at least two
    /// bits less, gives what rounding the exact result gives.
    Odd,
}

/// How a machine decides what IEEE 754 leaves open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rules {
    /// The result if an operand is a NaN.
    pub nan_result: NanResult,
    /// Which results are too small for full precision.
    pub tininess: Tininess,
    /// What a NaN is as an integer.
    pub nan_to_integer: NanToInteger,
    /// Whether there are numbers below those of full precision.
    pub subnormals: Subnormals,
    /// What the largest exponent of a half means.
    pub half: HalfPrecision,
}

/// The NaN that an operation gives because one of its operands is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NanResult {
    /// The [canonical](Format::nan) one, whatever the operands are.
    Canonical,
    /// The first operand that is a signaling NaN, made quiet, or else the first
    /// that is a quiet one. For `a * b + c`, `c` counts as the first operand.
    Propagated,
}

/// When a result is compared with the smallest number of full precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tininess {
    /// After it was rounded as if exponents had no limit.
    AfterRounding,
    /// Before it is rounded.
    BeforeRounding,
}

/// The integer that a NaN is converted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NanToInteger {
    /// The largest one of the type.
    Largest,
    /// Zero.
    Zero,
}

/// What becomes of singles and doubles that are too small for full precision.
/// Halves are always kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subnormals {
    /// They are numbers like all others.
    Kept,
    /// They become zeros of their sign. An operand raises [`Flags::FLUSHED`]. A
    /// result, which is compared before it is rounded, raises
    /// [`Flags::UNDERFLOW`] alone, even if it is exact.
    Flushed,
}

/// The meaning of the largest exponent of [`Format::Half`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HalfPrecision {
    /// Infinities and NaNs, as in the other formats.
    Ieee,
    /// Numbers, as for every other exponent. A NaN becomes a zero of its sign, and
    /// what is too large the largest number, which is invalid and nothing else.
    Alternative,
}

/// Exceptions that an operation raised, a bit for each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags(pub u8);

impl Flags {
    /// Nothing happened.
    pub const NONE: Self = Self(0);
    /// The result was rounded.
    pub const INEXACT: Self = Self(1);
    /// It was rounded, and is too small for full precision. Or it was
    /// [flushed](Subnormals::Flushed).
    pub const UNDERFLOW: Self = Self(2);
    /// It was too large for the format.
    pub const OVERFLOW: Self = Self(4);
    /// A number other than zero was divided by zero.
    pub const DIVIDE_BY_ZERO: Self = Self(8);
    /// There is no meaningful result.
    pub const INVALID: Self = Self(16);
    /// An operand was subnormal and counted as zero, which only
    /// [`Subnormals::Flushed`] does.
    pub const FLUSHED: Self = Self(32);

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
    /// Signed, 32 bits.
    I32,
    /// Unsigned, 32 bits.
    U32,
    /// Signed, 64 bits.
    I64,
    /// Unsigned, 64 bits.
    U64,
}

/// A result, and what was raised on the way to it.
pub type Rounded = (u64, Flags);

impl Format {
    /// Bits of a significand, with the first one that is not stored.
    const fn precision(self) -> u32 {
        match self {
            Self::Half => 11,
            Self::Single => 24,
            Self::Double => 53,
        }
    }

    /// Bits of the whole number.
    const fn bits(self) -> u32 {
        match self {
            Self::Half => 16,
            Self::Single => 32,
            Self::Double => 64,
        }
    }

    /// Bytes that a number takes in memory.
    pub const fn size(self) -> u8 {
        (self.bits() / 8) as u8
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

    pub(crate) const fn sign_bit(self) -> u64 {
        1 << (self.bits() - 1)
    }

    pub(crate) const fn infinity(self) -> u64 {
        (self.special() as u64) << (self.precision() - 1)
    }

    /// The canonical NaN: quiet, without a sign, and with zeros below.
    pub const fn nan(self) -> u64 {
        self.infinity() | self.quiet_bit()
    }

    pub(crate) const fn quiet_bit(self) -> u64 {
        1 << (self.precision() - 2)
    }

    const fn signed(self, negative: bool, magnitude: u64) -> u64 {
        if negative {
            self.sign_bit() | magnitude
        } else {
            magnitude
        }
    }

    /// Whether these bits are a NaN of either kind.
    pub const fn is_nan(self, bits: u64) -> bool {
        bits & (self.sign_bit() - 1) > self.infinity()
    }

    pub(crate) const fn is_signaling(self, bits: u64) -> bool {
        self.is_nan(bits) && bits & self.quiet_bit() == 0
    }

    pub(crate) const fn is_negative(self, bits: u64) -> bool {
        bits & self.sign_bit() != 0
    }
}

/// The same number with the other sign, also for NaNs.
pub fn negate(format: Format, a: u64) -> u64 {
    a ^ format.sign_bit()
}

/// A NaN because one of the operands is one, of which the first counts most.
fn nan_from(rules: Rules, format: Format, operands: &[u64]) -> Rounded {
    let first = |is: fn(Format, u64) -> bool| {
        let mut operands = operands.iter().copied();
        operands.find(|&bits| is(format, bits))
    };
    let signaling = first(Format::is_signaling);
    let result = match rules.nan_result {
        NanResult::Canonical => format.nan(),
        NanResult::Propagated => match signaling.or_else(|| first(Format::is_nan)) {
            Some(nan) => nan | format.quiet_bit(),
            None => format.nan(),
        },
    };
    (result, Flags::INVALID.when(signaling.is_some()))
}

/// The operands as an operation sees them, and the flag if one was flushed.
fn operands<const N: usize>(
    rules: Rules,
    format: Format,
    mut operands: [u64; N],
) -> ([u64; N], Flags) {
    let mut raised = Flags::NONE;
    if rules.subnormals == Subnormals::Flushed && format != Format::Half {
        for bits in &mut operands {
            let sign = *bits & format.sign_bit();
            // Below the lowest bit of the exponent.
            if (1..format.quiet_bit() * 2).contains(&(*bits ^ sign)) {
                *bits = sign;
                raised = Flags::FLUSHED;
            }
        }
    }
    (operands, raised)
}

/// `a - b`.
pub fn subtract(rules: Rules, format: Format, rounding: Rounding, a: u64, b: u64) -> Rounded {
    // A NaN keeps its sign, for it is not subtracted.
    let b = match format.is_nan(b) {
        true => b,
        false => negate(format, b),
    };
    add(rules, format, rounding, a, b)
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

/// How `a` compares with `b`, and nothing if one of them is a NaN. Only a
/// signaling one is invalid.
#[inline(always)]
pub fn compare_quiet(rules: Rules, format: Format, a: u64, b: u64) -> (Option<Ordering>, Flags) {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let signaling = format.is_signaling(a) || format.is_signaling(b);
    (
        compare(format, a, b),
        Flags::INVALID.when(signaling).and(raised),
    )
}

/// Like [`compare_quiet`], but any NaN is invalid.
#[inline(always)]
pub fn compare_signaling(
    rules: Rules,
    format: Format,
    a: u64,
    b: u64,
) -> (Option<Ordering>, Flags) {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let order = compare(format, a, b);
    (order, Flags::INVALID.when(order.is_none()).and(raised))
}

/// Whether `a` equals `b`. Only a signaling NaN is invalid here.
pub fn equal(rules: Rules, format: Format, a: u64, b: u64) -> (bool, Flags) {
    let (order, flags) = compare_quiet(rules, format, a, b);
    (order == Some(Ordering::Equal), flags)
}

/// Any NaN is invalid here.
pub fn less(rules: Rules, format: Format, a: u64, b: u64) -> (bool, Flags) {
    let (order, flags) = compare_signaling(rules, format, a, b);
    (order.is_some_and(Ordering::is_lt), flags)
}

/// Any NaN is invalid here.
pub fn less_or_equal(rules: Rules, format: Format, a: u64, b: u64) -> (bool, Flags) {
    let (order, flags) = compare_signaling(rules, format, a, b);
    (order.is_some_and(Ordering::is_le), flags)
}

/// The smaller number; one that is a number, if there is one. -0 is smaller
/// than +0.
pub fn minimum(rules: Rules, format: Format, a: u64, b: u64) -> Rounded {
    choose(rules, format, a, b, Ordering::Less)
}

/// The larger number, like [`minimum`].
pub fn maximum(rules: Rules, format: Format, a: u64, b: u64) -> Rounded {
    choose(rules, format, a, b, Ordering::Greater)
}

fn choose(rules: Rules, format: Format, a: u64, b: u64, wanted: Ordering) -> Rounded {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let (nan, flags) = nan_from(rules, format, &[a, b]);
    let chosen = match (format.is_nan(a), format.is_nan(b)) {
        (false, false) => closest(format, a, b, wanted),
        (false, true) => a,
        (true, false) => b,
        (true, true) => nan,
    };
    (chosen, flags.and(raised))
}

/// The one of two numbers, neither of them a NaN, that is on the `wanted` side.
fn closest(format: Format, a: u64, b: u64, wanted: Ordering) -> u64 {
    let first = match compare(format, a, b) {
        // They differ at most in the sign of zero.
        Some(Ordering::Equal) => format.is_negative(a) == (wanted == Ordering::Less),
        order => order == Some(wanted),
    };
    if first { a } else { b }
}

/// The smaller number, or a NaN if one of the two is one. -0 is smaller than +0.
pub fn minimum_or_nan(rules: Rules, format: Format, a: u64, b: u64) -> Rounded {
    choose_or_nan(rules, format, a, b, Ordering::Less)
}

/// The larger number, like [`minimum_or_nan`].
pub fn maximum_or_nan(rules: Rules, format: Format, a: u64, b: u64) -> Rounded {
    choose_or_nan(rules, format, a, b, Ordering::Greater)
}

fn choose_or_nan(rules: Rules, format: Format, a: u64, b: u64, wanted: Ordering) -> Rounded {
    let ([a, b], raised) = operands(rules, format, [a, b]);
    let (chosen, flags) = match format.is_nan(a) || format.is_nan(b) {
        true => nan_from(rules, format, &[a, b]),
        false => (closest(format, a, b, wanted), Flags::NONE),
    };
    (chosen, flags.and(raised))
}

/// The smaller number, also if the other operand is a quiet NaN. A signaling one
/// makes the result a NaN. -0 is smaller than +0.
pub fn min_num(rules: Rules, format: Format, a: u64, b: u64) -> Rounded {
    choose_number(rules, format, a, b, Ordering::Less)
}

/// The larger number, like [`min_num`].
pub fn max_num(rules: Rules, format: Format, a: u64, b: u64) -> Rounded {
    choose_number(rules, format, a, b, Ordering::Greater)
}

fn choose_number(rules: Rules, format: Format, a: u64, b: u64, wanted: Ordering) -> Rounded {
    let is_quiet = |bits| format.is_nan(bits) && !format.is_signaling(bits);
    // Whatever wins over a quiet NaN is compared with itself.
    let (a, b) = match (is_quiet(a), is_quiet(b)) {
        (true, false) => (b, b),
        (false, true) => (a, a),
        _ => (a, b),
    };
    choose_or_nan(rules, format, a, b, wanted)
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

    /// The register that holds a value of this type, with zeros above one of
    /// 32 bits.
    fn register(self, value: i128) -> u64 {
        match self {
            Self::I32 | Self::U32 => (value as u32).into(),
            Self::I64 | Self::U64 => value as u64,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The rules that the shortcuts are right for.
    const RULES: Rules = Rules {
        nan_result: NanResult::Canonical,
        tininess: Tininess::AfterRounding,
        nan_to_integer: NanToInteger::Largest,
        subnormals: Subnormals::Kept,
        half: HalfPrecision::Ieee,
    };

    /// A small generator, so that every failure can be repeated.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ z >> 31
        }

        /// A number whose exponent is anywhere, at an end of the ranges that
        /// shortcuts have, or close to that of `other`, and whose digits are
        /// often few, so that results are exact now and then.
        fn number(&mut self, format: Format, other: u64) -> u64 {
            let digits = format.precision() - 1;
            let near = |center: u64, by: u64| (center + by % 9).saturating_sub(4);
            let field = match self.next() % 6 {
                0 => self.next(),
                1 => near(1023 - 400, self.next()),
                2 => near(1023 + 400, self.next()),
                3 => near(0, self.next()),
                _ => near(other >> digits, self.next()),
            };
            let field = field & u64::from(format.special());
            let fraction = self.next() & (format.quiet_bit() * 2 - 1);
            let few = match self.next() % 3 {
                0 => fraction,
                1 => fraction >> (digits / 2) << (digits / 2),
                _ => fraction >> (digits - 3) << (digits - 3),
            };
            format.signed(self.next() & 1 == 0, field << digits | few)
        }
    }

    /// All of them, with the number that the test counts conversions to integers by.
    const MODES: [(usize, Rounding); 6] = [
        (7, Rounding::TowardZero),
        (12, Rounding::NearestEven),
        (13, Rounding::Down),
        (14, Rounding::Up),
        (15, Rounding::NearestAway),
        (17, Rounding::Odd),
    ];

    /// Where rounding to an integer is decided: zeros, halves and the ends of the ranges,
    /// with the numbers next to each of them.
    #[test]
    fn integers_are_rounded_alike_where_it_is_decided() {
        use Format::{Double, Single};
        let mut fractions = [0u32; 6];
        for to in [Integer::I32, Integer::U32, Integer::I64, Integer::U64] {
            let (least, most) = to.range();
            let ends = [least, most].map(|end| end as f64);
            let small = (-4..=4).map(f64::from);
            for middle in small.chain(ends).chain([1e18, -1e18]) {
                for by in [-1.5, -1.0, -0.5, -0.0, 0.5, 1.0, 1.5] {
                    let double = (middle + by).to_bits();
                    let single = ((middle + by) as f32).to_bits();
                    for (x, bits) in [(Double, double), (Single, single.into())] {
                        // The sign turned around gives the other zero as well.
                        for a in [bits.wrapping_sub(1), bits, bits + 1, negate(x, bits)] {
                            // There is nothing below zero.
                            let a = if a == u64::MAX { 1 } else { a };
                            for ((_, r), found) in MODES.into_iter().zip(&mut fractions) {
                                let exact = exact::to_integer(RULES, x, r, to, a);
                                if let Some(host) = host::to_integer(x, r, to, a) {
                                    assert_eq!(host, exact, "{a:#x} {r:?} {to:?}");
                                    *found += u32::from(host.1 == Flags::INEXACT);
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(fractions.iter().all(|&n| n > 100), "{fractions:?}");
    }

    #[test]
    fn shortcuts_agree_with_the_exact_way() {
        use Format::{Double, Single};
        let mut random = Random(3);
        // How often each function took its shortcut, of how many tries.
        let mut taken = [(0u32, 0u32); 18];
        let mut check = |i: usize, host: Option<Rounded>, exact: Rounded, of: [u64; 3]| {
            taken[i].1 += 1;
            if let Some(host) = host {
                taken[i].0 += 1;
                assert_eq!(host, exact, "function {i} of {of:#x?}");
            }
        };
        for _ in 0..100_000 {
            for (x, other) in [(Single, Double), (Double, Single)] {
                let r = Rounding::NearestEven;
                let a = random.number(x, 0);
                let b = random.number(x, a);
                // Often close to the product, so that most digits cancel.
                let product = exact::multiply(RULES, x, r, a, b);
                let c = match random.next() % 3 {
                    0 => random.number(x, a),
                    1 => random.number(x, product.0),
                    _ => negate(x, product.0) ^ (random.next() % 4),
                };
                let of = [a, b, c];
                check(0, host::add(x, r, a, b), exact::add(RULES, x, r, a, b), of);
                check(1, host::multiply(x, r, a, b), product, of);
                let fused = exact::multiply_add(RULES, x, r, a, b, c);
                check(2, host::multiply_add(x, r, a, b, c), fused, of);
                check(
                    3,
                    host::divide(x, r, a, b),
                    exact::divide(RULES, x, r, a, b),
                    of,
                );
                check(
                    4,
                    host::square_root(x, r, a),
                    exact::square_root(RULES, x, r, a),
                    of,
                );
                check(
                    5,
                    host::convert(x, other, r, a),
                    exact::convert(RULES, x, other, r, a),
                    of,
                );
                // The same without the flag, of which nothing else may be raised.
                let mut value = |i: usize, host: Option<u64>, exact: Rounded| {
                    let known = exact.1.and(Flags::INEXACT) == Flags::INEXACT;
                    assert!(host.is_none() || known, "function {i} of {of:#x?}");
                    check(i, host.map(|bits| (bits, exact.1)), exact, of);
                };
                value(
                    8,
                    host::value::add(x, r, a, b),
                    exact::add(RULES, x, r, a, b),
                );
                value(9, host::value::multiply(x, r, a, b), product);
                // Not every host has a shortcut for this one.
                if let Some(host) = host::value::multiply_add(x, r, a, b, c) {
                    value(2, Some(host), fused);
                }
                value(
                    10,
                    host::value::divide(x, r, a, b),
                    exact::divide(RULES, x, r, a, b),
                );
                value(
                    11,
                    host::value::square_root(x, r, a),
                    exact::square_root(RULES, x, r, a),
                );
                let bits = random.next() >> (random.next() % 64);
                for i in [Integer::I32, Integer::U32, Integer::I64, Integer::U64] {
                    let number = exact::from_integer(RULES, x, r, i, bits);
                    check(6, host::from_integer(x, r, i, bits), number, [bits; 3]);
                    for (_, r) in MODES {
                        for bits in [bits, 0] {
                            let exact = exact::from_integer(RULES, x, r, i, bits);
                            check(16, host::from_integer(x, r, i, bits), exact, [bits; 3]);
                        }
                    }
                    // An eighth of an integer often has a fraction.
                    let eight = exact::from_integer(RULES, x, r, i, 8).0;
                    let eighth = exact::divide(RULES, x, r, number.0, eight).0;
                    for (function, r) in MODES {
                        for a in [eighth, a] {
                            let exact = exact::to_integer(RULES, x, r, i, a);
                            check(function, host::to_integer(x, r, i, a), exact, [a; 3]);
                        }
                    }
                }
            }
        }
        for (i, (taken, tries)) in taken.into_iter().enumerate() {
            assert!(taken > tries / 10, "function {i} took {taken} of {tries}");
        }
    }
}
