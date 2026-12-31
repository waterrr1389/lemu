//! Shortcuts through the arithmetic of the host.
//!
//! IEEE 754 defines the basic operations, rounded to the nearest even number,
//! completely, and Rust promises them for every host with exceptions that are
//! left out here. NaNs are not among the operands or results. Flags are never
//! read from the host: whether a result is inexact follows from the numbers. A
//! function gives `None` where it cannot prove its answer, because a number is
//! too large, too small or special, and then the exact way is taken.
//!
//! The error of a sum is found by Knuth's method and that of a product by
//! Dekker's. Both are exact while nothing overflows or underflows, which the
//! ranges here exclude.

use std::hint::black_box;

use super::{Flags, Format, Integer, Rounded, Rounding};

/// Whether the host computes with the precision of the type.
const RELIABLE: bool = cfg!(not(all(target_arch = "x86", not(target_feature = "sse2"))));

/// Whether this thread computes as IEEE 754 says by default. Rust takes that for
/// granted, but a program in another language that calls the library may have
/// chosen another rounding, or zeros instead of subnormal numbers. The other
/// functions here are only right if this is true.
#[cold]
#[inline(never)]
pub fn is_usable() -> bool {
    /// Computes with values that the compiler does not know.
    macro_rules! right {
        ($type:ty) => {{
            let one: $type = black_box(1.0);
            // The distance from 1 to the next number.
            let next: $type = black_box(<$type>::EPSILON);
            let least: $type = black_box(<$type>::MIN_POSITIVE);
            let subnormal: $type = black_box(<$type>::from_bits(1));
            // Below, at and above the middle between two numbers.
            one + next / 4.0 == 1.0
                && one + next / 2.0 == 1.0
                && one + next * 0.75 == 1.0 + <$type>::EPSILON
                // A result, and then an operand, that is subnormal.
                && (least / 3.0).to_bits() != 0
                && subnormal / <$type>::EPSILON != 0.0
        }};
    }
    RELIABLE && right!(f32) && right!(f64)
}

fn applies(rounding: Rounding) -> bool {
    RELIABLE && rounding == Rounding::NearestEven
}

fn single(bits: u64) -> f32 {
    f32::from_bits(bits as u32)
}

fn give(value: f64, inexact: bool) -> Option<Rounded> {
    Some((value.to_bits(), Flags::INEXACT.when(inexact)))
}

/// Rounds a number to a single, unless it is outside the normal ones.
fn narrow(value: f64, inexact: bool) -> Option<Rounded> {
    let result = value as f32;
    let size = result.abs();
    let normal = size > f32::MIN_POSITIVE && size <= f32::MAX;
    let exact = f64::from(result) == value;
    let flags = Flags::INEXACT.when(inexact || !exact);
    normal.then(|| (result.to_bits().into(), flags))
}

/// Between 2^-400 and 2^400, so that products of two such numbers, and the
/// errors of those, are far from every limit.
fn ordinary(value: f64) -> bool {
    let field = value.to_bits() >> 52 & 0x7ff;
    (1023 - 400..1023 + 400).contains(&field)
}

/// A rounded sum, and what is missing from it.
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let sum = a + b;
    let from_b = sum - a;
    let from_a = sum - from_b;
    (sum, (a - from_a) + (b - from_b))
}

/// A rounded product, and what is missing from it.
fn two_product(a: f64, b: f64) -> (f64, f64) {
    // Halves of the digits, whose products are exact.
    let split = |x: f64| {
        let scaled = x * 134_217_729.0; // 2^27 + 1
        let high = scaled - (scaled - x);
        (high, x - high)
    };
    let product = a * b;
    let ((ah, al), (bh, bl)) = (split(a), split(b));
    let error = ((ah * bh - product) + ah * bl + al * bh) + al * bl;
    (product, error)
}

/// A sum whose lowest bit is set if anything is missing from it. Rounding that
/// to at least two bits less gives what rounding the exact sum gives.
fn sum_to_odd(a: f64, b: f64) -> (f64, bool) {
    let (sum, error) = two_sum(a, b);
    let bits = sum.to_bits();
    if error == 0.0 || bits & 1 == 1 {
        return (sum, error != 0.0);
    }
    let away = (error > 0.0) == (sum > 0.0);
    let odd = if away { bits + 1 } else { bits - 1 };
    (f64::from_bits(odd), true)
}

/// The result alone, if at most the flag for inexact ones is to be raised. That
/// is enough while the flag is raised already, which it is soon in most
/// programs. What the host has rounded is right if it is a finite number, and
/// did not become too small.
pub mod value {
    use super::*;

    /// A number of full precision. The smallest one may have been rounded up to
    /// that, which would raise a flag.
    macro_rules! normal {
        ($type:ty, $value:expr) => {{
            let value: $type = $value;
            let size = value.abs();
            (size > <$type>::MIN_POSITIVE && size <= <$type>::MAX).then(|| value.to_bits().into())
        }};
    }

    #[inline(always)]
    pub fn add(format: Format, rounding: Rounding, a: u64, b: u64) -> Option<u64> {
        if !applies(rounding) {
            return None;
        }
        // Sums that are small are exact.
        match format {
            Format::Half => None,
            Format::Single => {
                let sum = single(a) + single(b);
                sum.is_finite().then(|| sum.to_bits().into())
            }
            Format::Double => {
                let sum = f64::from_bits(a) + f64::from_bits(b);
                sum.is_finite().then(|| sum.to_bits())
            }
        }
    }

    #[inline(always)]
    pub fn multiply(format: Format, rounding: Rounding, a: u64, b: u64) -> Option<u64> {
        if !applies(rounding) {
            return None;
        }
        match format {
            Format::Half => None,
            Format::Single => normal!(f32, single(a) * single(b)),
            Format::Double => normal!(f64, f64::from_bits(a) * f64::from_bits(b)),
        }
    }

    /// Whether `mul_add` rounds only once: in hardware, or in the C library of
    /// GNU. Some others are known not to.
    const FUSED: bool = cfg!(any(
        target_arch = "aarch64",
        target_feature = "fma",
        all(target_os = "linux", target_env = "gnu")
    ));

    #[inline(always)]
    pub fn multiply_add(format: Format, rounding: Rounding, a: u64, b: u64, c: u64) -> Option<u64> {
        if !FUSED || !applies(rounding) {
            return None;
        }
        match format {
            Format::Half => None,
            Format::Single => normal!(f32, single(a).mul_add(single(b), single(c))),
            Format::Double => {
                let [a, b, c] = [a, b, c].map(f64::from_bits);
                normal!(f64, a.mul_add(b, c))
            }
        }
    }

    #[inline(always)]
    pub fn divide(format: Format, rounding: Rounding, a: u64, b: u64) -> Option<u64> {
        if !applies(rounding) {
            return None;
        }
        match format {
            Format::Half => None,
            Format::Single => normal!(f32, single(a) / single(b)),
            Format::Double => normal!(f64, f64::from_bits(a) / f64::from_bits(b)),
        }
    }

    #[inline(always)]
    pub fn square_root(format: Format, rounding: Rounding, a: u64) -> Option<u64> {
        if !applies(rounding) {
            return None;
        }
        match format {
            Format::Half => None,
            Format::Single => normal!(f32, single(a).sqrt()),
            Format::Double => normal!(f64, f64::from_bits(a).sqrt()),
        }
    }
}

pub fn add(format: Format, rounding: Rounding, a: u64, b: u64) -> Option<Rounded> {
    if !applies(rounding) {
        return None;
    }
    match format {
        Format::Half => None,
        Format::Single => {
            let (a, b) = (single(a), single(b));
            // Sums of small numbers are exact, so only large ones matter.
            let small = |x: f32| x.abs() < 1e37;
            if !small(a) || !small(b) {
                return None;
            }
            let sum = a + b;
            // The exponents of singles can be too far apart for a sum that is
            // exact as a double, but then the error is not zero there.
            let (wide, error) = two_sum(a.into(), b.into());
            let inexact = error != 0.0 || f64::from(sum) != wide;
            Some((sum.to_bits().into(), Flags::INEXACT.when(inexact)))
        }
        Format::Double => {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            let small = |x: f64| x.abs() < 1e300;
            if !small(a) || !small(b) {
                return None;
            }
            let (sum, error) = two_sum(a, b);
            give(sum, error != 0.0)
        }
    }
}

pub fn multiply(format: Format, rounding: Rounding, a: u64, b: u64) -> Option<Rounded> {
    if !applies(rounding) {
        return None;
    }
    match format {
        Format::Half => None,
        // A double has room for every product of singles.
        Format::Single => narrow(f64::from(single(a)) * f64::from(single(b)), false),
        Format::Double => {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            if !ordinary(a) || !ordinary(b) {
                return None;
            }
            let (product, error) = two_product(a, b);
            give(product, error != 0.0)
        }
    }
}

pub fn multiply_add(format: Format, rounding: Rounding, a: u64, b: u64, c: u64) -> Option<Rounded> {
    if !applies(rounding) {
        return None;
    }
    match format {
        Format::Half => None,
        Format::Single => {
            let product = f64::from(single(a)) * f64::from(single(b));
            let (sum, inexact) = sum_to_odd(product, single(c).into());
            narrow(sum, inexact)
        }
        // After Boldo and Melquiond, "Emulation of FMA and correctly rounded
        // sums: proved algorithms using rounding to odd", 2008.
        Format::Double => {
            let (a, b, c) = (f64::from_bits(a), f64::from_bits(b), f64::from_bits(c));
            if !ordinary(a) || !ordinary(b) || !(ordinary(c) || c == 0.0) {
                return None;
            }
            let (high, low) = two_product(a, b);
            let (middle, rest) = two_sum(c, low);
            let (sum, error) = two_sum(high, middle);
            let (correction, lost) = sum_to_odd(rest, error);
            let (result, error) = two_sum(sum, correction);
            give(result, lost || error != 0.0)
        }
    }
}

pub fn divide(format: Format, rounding: Rounding, a: u64, b: u64) -> Option<Rounded> {
    if !applies(rounding) {
        return None;
    }
    match format {
        Format::Half => None,
        Format::Single => {
            let (a, b) = (single(a), single(b));
            let result = a / b;
            let size = result.abs();
            let normal = size > f32::MIN_POSITIVE && size <= f32::MAX && b.is_finite();
            let exact = f64::from(result) * f64::from(b) == f64::from(a);
            normal.then(|| (result.to_bits().into(), Flags::INEXACT.when(!exact)))
        }
        Format::Double => {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            if !ordinary(a) || !ordinary(b) {
                return None;
            }
            let result = a / b;
            // The quotient may leave the range by a factor of 2^400, which the
            // product with the divisor takes back.
            let exact = two_product(result, b) == (a, 0.0);
            give(result, !exact)
        }
    }
}

pub fn square_root(format: Format, rounding: Rounding, a: u64) -> Option<Rounded> {
    if !applies(rounding) {
        return None;
    }
    match format {
        Format::Half => None,
        Format::Single => {
            let a = single(a);
            if !(a > 0.0 && a.is_finite()) {
                return None;
            }
            let root = a.sqrt();
            let exact = f64::from(root) * f64::from(root) == f64::from(a);
            Some((root.to_bits().into(), Flags::INEXACT.when(!exact)))
        }
        Format::Double => {
            let a = f64::from_bits(a);
            if !(a > 0.0 && ordinary(a)) {
                return None;
            }
            let root = a.sqrt();
            give(root, two_product(root, root) != (a, 0.0))
        }
    }
}

pub fn convert(from: Format, to: Format, rounding: Rounding, a: u64) -> Option<Rounded> {
    match (from, to) {
        (Format::Single, Format::Double) => {
            let a = single(a);
            (RELIABLE && a.is_finite()).then(|| (f64::from(a).to_bits(), Flags::NONE))
        }
        (Format::Double, Format::Single) if applies(rounding) => narrow(f64::from_bits(a), false),
        _ => None,
    }
}

pub fn from_integer(
    format: Format,
    rounding: Rounding,
    from: Integer,
    bits: u64,
) -> Option<Rounded> {
    let value = i64::try_from(from.value(bits)).ok()?;
    // Those are exact as doubles, so that no mode makes a difference.
    if !RELIABLE || value.unsigned_abs() >= 1 << 53 {
        return None;
    }
    let value = value as f64;
    match format {
        Format::Half => None,
        Format::Double => give(value, false),
        Format::Single if value == 0.0 => Some((0, Flags::NONE)),
        Format::Single if applies(rounding) => narrow(value, false),
        Format::Single => None,
    }
}

/// How far the rounded integer is from `cut`, the number without its fraction `rest`.
fn step(rounding: Rounding, cut: i64, rest: f64) -> i64 {
    let away = match rounding {
        Rounding::TowardZero => false,
        Rounding::Down => rest < 0.0,
        Rounding::Up => rest > 0.0,
        Rounding::NearestEven => rest.abs() > 0.5 || rest.abs() == 0.5 && cut & 1 == 1,
        Rounding::NearestAway => rest.abs() >= 0.5,
        Rounding::Odd => rest != 0.0 && cut & 1 == 0,
    };
    match away {
        true if rest < 0.0 => -1,
        true => 1,
        false => 0,
    }
}

/// In every mode. The C library rounds a number down, up or to the nearest integer by
/// converting it, and back with [`from_integer`].
pub fn to_integer(format: Format, rounding: Rounding, to: Integer, a: u64) -> Option<Rounded> {
    let a = match format {
        Format::Half => return None,
        Format::Single => single(a).into(),
        Format::Double => f64::from_bits(a),
    };
    if !RELIABLE || a.is_nan() || a.abs() >= 1e18 {
        return None;
    }
    let cut = a as i64;
    let whole = cut as f64;
    let value = match rounding {
        // What C does with `(int)x`, so by far the most common one.
        Rounding::TowardZero => cut,
        // The rest is exact: a number that has one is so small that all its digits fit.
        _ => cut + step(rounding, cut, a - whole),
    };
    let (least, most) = to.range();
    let fits = (least..=most).contains(&value.into());
    fits.then(|| (to.register(value.into()), Flags::INEXACT.when(whole != a)))
}
