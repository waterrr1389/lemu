//! Floating point with the rules of Arm, where Berkeley TestFloat has no answer. The
//! values were computed by hand from Arm's pseudocode, and each test names the
//! functions there that they come from.

use Rounding::{Down, NearestEven, Odd, TowardZero, Up};
use lemu::{
    float::{
        self, Flags, Format, HalfPrecision, Integer, NanResult, NanToInteger, Rounded, Rounding,
        Rules, Subnormals, Tininess,
    },
    riscv::FLOAT_RULES,
};
use std::cmp::Ordering;

const ARM: Rules = Rules {
    nan_result: NanResult::Propagated,
    tininess: Tininess::BeforeRounding,
    nan_to_integer: NanToInteger::Zero,
    subnormals: Subnormals::Kept,
    half: HalfPrecision::Ieee,
};
/// With `FPCR.FZ`, `FPCR.DN` and `FPCR.AHP`.
const FZ: Rules = Rules {
    subnormals: Subnormals::Flushed,
    ..ARM
};
const DN: Rules = Rules {
    nan_result: NanResult::Canonical,
    ..ARM
};
const AHP: Rules = Rules {
    half: HalfPrecision::Alternative,
    ..ARM
};

const H: Format = Format::Half;
const S: Format = Format::Single;
const D: Format = Format::Double;

const MINUS: u64 = 0x8000_0000;
const ONE: u64 = 0x3f80_0000;
const TWO: u64 = 0x4000_0000;
const INFINITY: u64 = 0x7f80_0000;
const LARGEST: u64 = 0x7f7f_ffff;
const NORMAL: u64 = 0x0080_0000;
const DEFAULT: u64 = 0x7fc0_0000;
/// A signaling NaN, the same made quiet, and two quiet ones.
const SIGNALING: u64 = 0x7f80_0001;
const QUIETED: u64 = 0x7fc0_0001;
const Q: u64 = 0xffc0_0011;
const R: u64 = 0x7fc0_0022;

const NONE: Flags = Flags::NONE;
const INEXACT: Flags = Flags::INEXACT;
const UNDERFLOW: Flags = Flags::UNDERFLOW;
const INVALID: Flags = Flags::INVALID;
const BY_ZERO: Flags = Flags::DIVIDE_BY_ZERO;
const FLUSHED: Flags = Flags::FLUSHED;
const TINY: Flags = both(UNDERFLOW, INEXACT);
const HUGE: Flags = both(Flags::OVERFLOW, INEXACT);

const fn both(a: Flags, b: Flags) -> Flags {
    Flags(a.0 | b.0)
}

#[track_caller]
fn check(found: Rounded, bits: u64, flags: Flags) {
    assert_eq!(found, (bits, flags), "{:#x}, not {bits:#x}", found.0);
}

/// `FPProcessNaNs` and `FPProcessNaN`.
#[test]
fn the_first_nan_is_the_result_but_a_signaling_one_goes_first() {
    let add = |rules, a, b| float::add(rules, S, NearestEven, a, b);
    check(add(ARM, Q, SIGNALING), QUIETED, INVALID);
    check(add(ARM, SIGNALING, Q), QUIETED, INVALID);
    check(add(ARM, Q, R), Q, NONE);
    check(add(ARM, R, Q), R, NONE);
    check(add(DN, Q, SIGNALING), DEFAULT, INVALID);
    check(add(DN, Q, R), DEFAULT, NONE);
    // It is not negated by a subtraction.
    let subtract = |a, b| float::subtract(ARM, S, NearestEven, a, b);
    check(subtract(ONE, R), R, NONE);
    check(subtract(ONE, Q), Q, NONE);
    check(subtract(ONE, SIGNALING), QUIETED, INVALID);
}

/// `FPMulAdd` with `FPProcessNaNs3`.
#[test]
fn the_addend_is_the_first_operand_of_a_fused_operation() {
    let fused = |rules, a, b, c| float::multiply_add(rules, S, NearestEven, a, b, c);
    // What the comparison with TestFloat leaves out.
    check(fused(ARM, Q, ONE, R), R, NONE);
    check(fused(ARM, ONE, Q, R), R, NONE);
    check(fused(ARM, Q, SIGNALING, R), QUIETED, INVALID);
    for (a, b) in [(INFINITY, 0), (0, INFINITY)] {
        check(fused(ARM, a, b, R), DEFAULT, INVALID);
        check(fused(ARM, a, b, ONE), DEFAULT, INVALID);
        check(fused(ARM, a, b, SIGNALING), QUIETED, INVALID);
        check(fused(DN, a, b, SIGNALING), DEFAULT, INVALID);
    }
    // A subnormal factor is a zero as well when it is flushed.
    check(fused(ARM, INFINITY, 1, R), R, NONE);
    check(fused(FZ, INFINITY, 1, R), DEFAULT, both(INVALID, FLUSHED));
}

/// `FPRoundBase`: tininess, and results that are flushed.
#[test]
fn a_result_is_tiny_before_it_is_rounded() {
    // Rounds up to the smallest normal number.
    let close = |rules| float::multiply_add(rules, S, NearestEven, 1 | MINUS, 0x3080_0000, NORMAL);
    check(close(ARM), NORMAL, TINY);
    check(close(FLOAT_RULES), NORMAL, INEXACT);
    let halved = |rules, a| float::multiply(rules, S, NearestEven, a, 0x3f00_0000);
    check(halved(ARM, NORMAL), 0x0040_0000, NONE);
    check(halved(FZ, NORMAL), 0, UNDERFLOW);
    check(halved(FZ, NORMAL | MINUS), MINUS, UNDERFLOW);
    // Below the smallest normal number, but would be rounded to it.
    check(halved(ARM, 0x00ff_ffff), NORMAL, TINY);
    check(halved(FZ, 0x00ff_ffff), 0, UNDERFLOW);
    check(halved(FZ, 0x0100_0000), NORMAL, NONE);
}

/// `FPUnpackBase`: operands that are flushed.
#[test]
fn a_subnormal_operand_is_flushed_when_it_is_read() {
    let add = |rules, a, b| float::add(rules, S, NearestEven, a, b);
    check(add(ARM, 1, R), R, NONE);
    check(add(FZ, 1, R), R, FLUSHED);
    check(add(FZ, 1 | MINUS, MINUS), MINUS, FLUSHED);
    check(add(FZ, NORMAL - 1, 0), 0, FLUSHED);
    check(add(FZ, NORMAL, 0), NORMAL, NONE);
    check(float::subtract(FZ, S, NearestEven, ONE, 1), ONE, FLUSHED);
    let divide = |rules, a, b| float::divide(rules, S, NearestEven, a, b);
    check(divide(ARM, ONE, 1), INFINITY, HUGE);
    check(divide(FZ, ONE, 1), INFINITY, both(BY_ZERO, FLUSHED));
    check(divide(FZ, 1, 1), DEFAULT, both(INVALID, FLUSHED));
}

/// `FPSqrt`.
#[test]
fn the_root_of_a_flushed_number_is_a_zero_of_its_sign() {
    let root = |rules, a| float::square_root(rules, S, NearestEven, a);
    check(root(ARM, 1 | MINUS), DEFAULT, INVALID);
    check(root(FZ, 1 | MINUS), MINUS, FLUSHED);
    check(root(ARM, Q), Q, NONE);
}

/// `FPCompare`, `FPCompareEQ` and `FPCompareGT`.
#[test]
fn a_comparison_sees_flushed_operands() {
    for compare in [float::compare_quiet, float::compare_signaling] {
        assert_eq!(compare(ARM, S, 1, MINUS), (Some(Ordering::Greater), NONE));
        assert_eq!(compare(FZ, S, 1, MINUS), (Some(Ordering::Equal), FLUSHED));
        assert_eq!(compare(ARM, S, 1, SIGNALING), (None, INVALID));
        let expected = (None, both(INVALID, FLUSHED));
        assert_eq!(compare(FZ, S, 1, SIGNALING), expected);
    }
    assert_eq!(float::compare_quiet(FZ, S, 1, Q), (None, FLUSHED));
    assert_eq!(
        float::compare_signaling(FZ, S, 1, Q),
        (None, both(INVALID, FLUSHED))
    );
    assert_eq!(float::equal(FZ, S, 1, MINUS), (true, FLUSHED));
    assert_eq!(float::less(FZ, S, 1 | MINUS, 0), (false, FLUSHED));
    assert_eq!(float::less_or_equal(FZ, S, 1, 0), (true, FLUSHED));
}

/// `FPToFixed`.
#[test]
fn numbers_become_fixed_point() {
    use Integer::{I32, I64, U32, U64};
    let up = |rules, a| float::to_integer(rules, S, Up, I32, a);
    check(up(ARM, 1), 1, INEXACT);
    check(up(FZ, 1), 0, FLUSHED);
    check(up(ARM, Q), 0, INVALID);
    check(up(ARM, SIGNALING), 0, INVALID);
    let fixed = |to, bits, a| float::to_fixed(ARM, S, NearestEven, to, bits, a);
    check(fixed(I32, 8, 0x3fc0_0000), 384, NONE);
    check(fixed(U64, 64, 0x3f00_0000), 1 << 63, NONE);
    check(fixed(U64, 64, ONE), u64::MAX, INVALID);
    check(fixed(I64, 64, 0x3f00_0000), i64::MAX as u64, INVALID);
    check(fixed(I64, 64, 0xbf00_0000), i64::MIN as u64, NONE);
    check(fixed(U32, 32, ONE | MINUS), 0, INVALID);
    check(fixed(U64, 64, LARGEST), u64::MAX, INVALID);
    check(fixed(U64, 64, 1), 0, INEXACT);
    check(fixed(U64, 64, 0), 0, NONE);
    check(fixed(I32, 64, INFINITY | MINUS), 0x8000_0000, INVALID);
}

/// `FixedToFP`.
#[test]
fn fixed_point_becomes_numbers() {
    let number = |from, bits, a| float::from_fixed(ARM, S, NearestEven, from, bits, a);
    check(number(Integer::I32, 4, 24), 0x3fc0_0000, NONE);
    check(number(Integer::I32, 4, 0xffff_ffe8), 0xbfc0_0000, NONE);
    check(number(Integer::U64, 64, 1), 0x1f80_0000, NONE);
    check(number(Integer::U64, 64, u64::MAX), ONE, INEXACT);
    check(number(Integer::I64, 64, 0), 0, NONE);
}

/// `FPConvert`, `FPUnpackCV` and `FPRoundCV`.
#[test]
fn a_conversion_flushes_everything_but_halves() {
    let convert = |rules, from, to, a| float::convert(rules, from, to, NearestEven, a);
    for rules in [ARM, FZ] {
        check(convert(rules, H, S, 1), 0x3380_0000, NONE);
        check(convert(rules, S, H, 0x3380_0000), 1, NONE);
        check(convert(rules, S, H, 0x3300_0001), 1, TINY);
    }
    check(convert(ARM, S, H, 1), 0, TINY);
    check(convert(FZ, S, H, 1), 0, FLUSHED);
    // 2^-127.
    let small = (1023 - 127) << 52;
    check(convert(ARM, D, S, small), 0x0040_0000, NONE);
    check(convert(FZ, D, S, small), 0, UNDERFLOW);
    check(convert(FZ, S, D, 1), 0, FLUSHED);
}

/// `FPConvert` with `FPConvertNaN`.
#[test]
fn a_nan_keeps_its_sign_and_its_upper_bits_in_another_format() {
    let convert = |rules, from, to, a| float::convert(rules, from, to, NearestEven, a);
    check(convert(ARM, S, D, Q), 0xfff8_0002_2000_0000, NONE);
    check(convert(ARM, D, S, 0xfff8_0002_3fff_ffff), Q, NONE);
    check(convert(ARM, S, H, 0xff80_2000), 0xfe01, INVALID);
    check(convert(ARM, H, S, 0xfc01), 0xffc0_2000, INVALID);
    check(convert(ARM, H, D, 0x7e01), 0x7ff8_0400_0000_0000, NONE);
    check(convert(DN, S, D, Q), D.nan(), NONE);
    check(convert(DN, S, H, SIGNALING), 0x7e00, INVALID);
}

/// `FPConvert`, `FPUnpackBase` and `FPRoundBase` with `FPCR.AHP`.
#[test]
fn an_alternative_half_has_a_larger_range_and_no_specials() {
    let narrow = |rules, a: f32| {
        let bits = u64::from(a.to_bits());
        float::convert(rules, S, H, NearestEven, bits)
    };
    check(narrow(AHP, f32::INFINITY), 0x7fff, INVALID);
    check(narrow(AHP, -f32::INFINITY), 0xffff, INVALID);
    check(narrow(AHP, 131_072.0), 0x7fff, INVALID);
    check(narrow(AHP, -131_072.0), 0xffff, INVALID);
    check(narrow(AHP, 65536.0), 0x7c00, NONE);
    check(narrow(AHP, 131_008.0), 0x7fff, NONE);
    // The middle between the largest number and the next one, and a bit less.
    check(narrow(AHP, 131_040.0), 0x7fff, INVALID);
    check(narrow(AHP, 131_039.0), 0x7fff, INEXACT);
    check(narrow(ARM, 65536.0), 0x7c00, HUGE);
    let default = Rules {
        nan_result: NanResult::Canonical,
        ..AHP
    };
    for rules in [AHP, default] {
        let nan = |a| float::convert(rules, S, H, NearestEven, a);
        check(nan(Q), 0x8000, INVALID);
        check(nan(R), 0, INVALID);
        check(nan(SIGNALING), 0, INVALID);
        let widen = |to, a| float::convert(rules, H, to, NearestEven, a);
        check(widen(S, 0x7c00), 0x4780_0000, NONE);
        check(widen(S, 0xffff), 0xc7ff_e000, NONE);
        check(widen(D, 0x7c00), 65536f64.to_bits(), NONE);
        // Only halves have another range.
        let infinity = float::convert(rules, D, S, NearestEven, f64::INFINITY.to_bits());
        check(infinity, INFINITY, NONE);
    }
    let flushed = Rules {
        subnormals: Subnormals::Flushed,
        ..AHP
    };
    check(
        float::convert(flushed, S, H, NearestEven, 0x3380_0000),
        1,
        NONE,
    );
}

/// `FPMax` and `FPMin`.
#[test]
fn a_nan_wins_over_every_number() {
    let (max, min) = (float::maximum_or_nan, float::minimum_or_nan);
    for (a, b) in [(0, MINUS), (MINUS, 0)] {
        check(max(ARM, S, a, b), 0, NONE);
        check(min(ARM, S, a, b), MINUS, NONE);
    }
    for f in [max, min] {
        check(f(ARM, S, ONE, Q), Q, NONE);
        check(f(ARM, S, Q, ONE), Q, NONE);
        check(f(ARM, S, SIGNALING, ONE), QUIETED, INVALID);
        check(f(DN, S, ONE, Q), DEFAULT, NONE);
        check(f(FZ, S, 1, Q), Q, FLUSHED);
    }
    check(max(ARM, S, ONE, TWO), TWO, NONE);
    check(min(ARM, S, ONE, TWO), ONE, NONE);
    check(max(FZ, S, 1, MINUS), 0, FLUSHED);
    check(max(ARM, S, 1, MINUS), 1, NONE);
}

/// `FPMaxNum` and `FPMinNum`.
#[test]
fn a_number_wins_over_a_quiet_nan() {
    let (max, min) = (float::max_num, float::min_num);
    for f in [max, min] {
        check(f(ARM, S, ONE, Q), ONE, NONE);
        check(f(ARM, S, Q, ONE), ONE, NONE);
        check(f(ARM, S, SIGNALING, ONE), QUIETED, INVALID);
        check(f(ARM, S, ONE, SIGNALING), QUIETED, INVALID);
        check(f(ARM, S, Q, SIGNALING), QUIETED, INVALID);
        check(f(ARM, S, SIGNALING, Q), QUIETED, INVALID);
        check(f(ARM, S, Q, R), Q, NONE);
        check(f(DN, S, Q, R), DEFAULT, NONE);
        check(f(FZ, S, Q, 1 | MINUS), MINUS, FLUSHED);
        for infinity in [INFINITY, INFINITY | MINUS] {
            check(f(ARM, S, infinity, Q), infinity, NONE);
        }
    }
    for (a, b) in [(0, MINUS), (MINUS, 0)] {
        check(max(ARM, S, a, b), 0, NONE);
        check(min(ARM, S, a, b), MINUS, NONE);
    }
    check(max(ARM, S, ONE, TWO), TWO, NONE);
    check(min(ARM, S, ONE, TWO), ONE, NONE);
}

/// `FPMulX`.
#[test]
fn infinity_times_zero_is_two_in_an_extended_product() {
    let multiply = |rules, a, b| float::multiply_extended(rules, S, NearestEven, a, b);
    check(multiply(ARM, INFINITY, MINUS), TWO | MINUS, NONE);
    check(multiply(ARM, MINUS, INFINITY | MINUS), TWO, NONE);
    check(multiply(ARM, 0x3fc0_0000, TWO), 0x4040_0000, NONE);
    check(multiply(ARM, INFINITY, 1), INFINITY, NONE);
    check(multiply(FZ, INFINITY, 1), TWO, FLUSHED);
    check(multiply(FZ, ONE, 1), 0, FLUSHED);
    check(multiply(ARM, INFINITY, Q), Q, NONE);
}

/// `FPRecipEstimate`.
#[test]
fn reciprocals_are_estimated() {
    let estimate = |rules, a| float::reciprocal_estimate(rules, S, NearestEven, a);
    check(estimate(ARM, ONE), 0x3f7f_8000, NONE);
    let double = float::reciprocal_estimate(ARM, D, NearestEven, 1f64.to_bits());
    check(double, 0x3fef_f000_0000_0000, NONE);
    check(estimate(ARM, MINUS), INFINITY | MINUS, BY_ZERO);
    check(estimate(ARM, INFINITY | MINUS), MINUS, NONE);
    check(estimate(ARM, SIGNALING), QUIETED, INVALID);
    check(estimate(FZ, 1), INFINITY, both(BY_ZERO, FLUSHED));
    for (rounding, positive, negative) in [
        (NearestEven, INFINITY, INFINITY),
        (Up, INFINITY, LARGEST),
        (Down, LARGEST, INFINITY),
        (TowardZero, LARGEST, LARGEST),
    ] {
        let estimate = |a| float::reciprocal_estimate(ARM, S, rounding, a);
        check(estimate(1), positive, HUGE);
        check(estimate(1 | MINUS), negative | MINUS, HUGE);
        // The largest number whose reciprocal is too large, and the next one.
        check(estimate(0x001f_ffff), positive, HUGE);
        check(estimate(0x0020_0000), 0x7f7f_8000, NONE);
        let double = |a| float::reciprocal_estimate(ARM, D, rounding, a);
        assert_eq!(double(0x0003_ffff_ffff_ffff).1, HUGE);
        check(double(0x0004_0000_0000_0000), 0x7fef_f000_0000_0000, NONE);
    }
    // Subnormal results, by one and by two bits.
    check(estimate(ARM, 0x7e80_0000), 0x007f_c000, NONE);
    check(estimate(ARM, 0x7f00_0000), 0x003f_e000, NONE);
    check(estimate(FZ, 0x7e80_0000), 0, UNDERFLOW);
    check(estimate(FZ, 0x7f00_0000 | MINUS), MINUS, UNDERFLOW);
    check(estimate(FZ, 0x7e7f_ffff), 0x0080_0000, NONE);
}

/// `FPRSqrtEstimate`.
#[test]
fn reciprocals_of_roots_are_estimated() {
    let estimate = |rules, a| float::reciprocal_square_root_estimate(rules, S, a);
    check(estimate(ARM, ONE), 0x3f7f_8000, NONE);
    check(estimate(ARM, TWO), 0x3f34_8000, NONE);
    check(estimate(ARM, 1), 0x64b4_8000, NONE);
    check(estimate(FZ, 1), INFINITY, both(BY_ZERO, FLUSHED));
    check(estimate(ARM, 0), INFINITY, BY_ZERO);
    check(estimate(ARM, MINUS), INFINITY | MINUS, BY_ZERO);
    check(estimate(ARM, ONE | MINUS), DEFAULT, INVALID);
    check(estimate(ARM, INFINITY | MINUS), DEFAULT, INVALID);
    check(estimate(ARM, INFINITY), 0, NONE);
    check(estimate(ARM, Q), Q, NONE);
    let double = float::reciprocal_square_root_estimate(ARM, D, 1f64.to_bits());
    check(double, 0x3fef_f000_0000_0000, NONE);
}

/// `UnsignedRecipEstimate` and `UnsignedRSqrtEstimate`.
#[test]
fn estimates_of_integers_have_ends() {
    let reciprocal = float::reciprocal_estimate_of_integer;
    assert_eq!(reciprocal(0), u32::MAX);
    assert_eq!(reciprocal(0x7fff_ffff), u32::MAX);
    assert_eq!(reciprocal(0x8000_0000), 0xff80_0000);
    assert_eq!(reciprocal(0xffff_ffff), 0x8000_0000);
    let root = float::reciprocal_square_root_estimate_of_integer;
    assert_eq!(root(0), u32::MAX);
    assert_eq!(root(0x3fff_ffff), u32::MAX);
    assert_eq!(root(0x4000_0000), 0xff80_0000);
    assert_eq!(root(0x8000_0000), 0xb480_0000);
    assert_eq!(root(0xffff_ffff), 0x8000_0000);
}

/// `RecipEstimate`: the bounds that define the integer which its division gives.
#[test]
fn every_estimate_of_a_reciprocal_is_the_closest() {
    for a in 256..512u64 {
        let number = ONE | (a - 256) << 15;
        let (bits, flags) = float::reciprocal_estimate(ARM, S, NearestEven, number);
        assert_eq!((bits & 0x7fff, flags), (0, NONE), "{a}");
        let r = ((bits - 0x3f00_0000) >> 15) + 256;
        assert!((256..512).contains(&r), "{a}: {bits:#x}");
        let middle = 2 * a + 1;
        assert!((2 * r - 1) * middle <= 1 << 19, "{a}: {r}");
        assert!((2 * r + 1) * middle > 1 << 19, "{a}: {r}");
        let integer = float::reciprocal_estimate_of_integer((a << 23) as u32);
        assert_eq!(u64::from(integer), r << 23, "{a}");
    }
}

/// `RecipSqrtEstimate`: the bounds where its loop ends.
#[test]
fn every_estimate_of_a_reciprocal_root_is_the_closest() {
    for a in 128..512u64 {
        let integer = float::reciprocal_square_root_estimate_of_integer((a << 23) as u32);
        let r = u64::from(integer >> 23);
        assert_eq!(integer << 9, 0, "{a}");
        assert!((256..512).contains(&r), "{a}: {r}");
        let middle = match a {
            ..256 => 2 * a + 1,
            _ => 2 * ((a & !1) + 1),
        };
        assert!(middle * (2 * r - 1).pow(2) < 1 << 28, "{a}: {r}");
        assert!(middle * (2 * r + 1).pow(2) >= 1 << 28, "{a}: {r}");
        // `a / 512`, a number from 1/4 to 1.
        let number = match a {
            ..256 => 0x3e80_0000 | (a - 128) << 16,
            _ => 0x3f00_0000 | (a - 256) << 15,
        };
        let expected = ONE | (r - 256) << 15;
        // Four times as much has half the reciprocal root.
        for by in [0, 1, 30] {
            let number = number + ((2 * by) << 23);
            let found = float::reciprocal_square_root_estimate(ARM, S, number);
            check(found, expected - (by << 23), NONE);
        }
    }
}

/// `FPRecipStepFused`.
#[test]
fn a_step_to_a_reciprocal_is_rounded_once() {
    let step = |rounding, a, b| float::reciprocal_step(ARM, S, rounding, a, b);
    check(step(Up, ONE, TWO), 0, NONE);
    check(step(NearestEven, ONE, TWO), 0, NONE);
    check(step(Down, ONE, TWO), MINUS, NONE);
    check(step(NearestEven, INFINITY, 0), TWO, NONE);
    check(step(NearestEven, MINUS, INFINITY), TWO, NONE);
    check(step(NearestEven, INFINITY, ONE), INFINITY | MINUS, NONE);
    check(step(NearestEven, ONE, ONE), ONE, NONE);
    // The first operand is negated, also if it is a NaN.
    check(step(NearestEven, R, ONE), R | MINUS, NONE);
    check(step(NearestEven, ONE, R), R, NONE);
    check(step(NearestEven, SIGNALING, ONE), QUIETED | MINUS, INVALID);
    // 2 - (1 + 2^-23)^2 = 1 - 2^-22 - 2^-46.
    let next = ONE + 1;
    check(step(NearestEven, next, next), 0x3f7f_fffc, INEXACT);
    check(step(Down, next, next), 0x3f7f_fffb, INEXACT);
    let flushed = float::reciprocal_step(FZ, S, NearestEven, INFINITY, 1);
    check(flushed, TWO, FLUSHED);
}

/// `FPRSqrtStepFused`.
#[test]
fn a_step_to_a_reciprocal_root_is_rounded_once() {
    let step = |rounding, a, b| float::reciprocal_square_root_step(ARM, S, rounding, a, b);
    let three = 0x4040_0000;
    check(step(Up, ONE, three), 0, NONE);
    check(step(Down, ONE, three), MINUS, NONE);
    check(step(NearestEven, INFINITY, 0), 0x3fc0_0000, NONE);
    check(step(NearestEven, INFINITY, ONE), INFINITY | MINUS, NONE);
    check(step(NearestEven, ONE, ONE), ONE, NONE);
    check(step(NearestEven, R, ONE), R | MINUS, NONE);
    // The difference is too large for the format, and its half is not: 3 + 2^128 (1 -
    // 2^-24) is rounded only after it was halved.
    let half = 0x3f00_0000;
    check(step(NearestEven, LARGEST | MINUS, TWO), LARGEST, INEXACT);
    check(step(NearestEven, ONE, half), 0x3fa0_0000, NONE);
}

/// `FPRecpX`.
#[test]
fn an_exponent_is_inverted() {
    let exponent = |rules, a| float::reciprocal_exponent(rules, S, a);
    check(exponent(ARM, ONE), TWO, NONE);
    check(exponent(ARM, 0x3fff_ffff), TWO, NONE);
    check(exponent(ARM, INFINITY | MINUS), MINUS, NONE);
    check(exponent(ARM, MINUS), 0xff00_0000, NONE);
    check(exponent(ARM, 1), 0x7f00_0000, NONE);
    check(exponent(FZ, 1), 0x7f00_0000, FLUSHED);
    check(exponent(ARM, SIGNALING), QUIETED, INVALID);
    let double = float::reciprocal_exponent(ARM, D, 1f64.to_bits());
    check(double, 2f64.to_bits(), NONE);
}

/// `FPRoundInt`.
#[test]
fn rounding_to_an_integer_flushes_the_operand() {
    let round = |rules, rounding, a| float::round_to_integral(rules, S, rounding, a);
    check(round(ARM, Up, 1), ONE, INEXACT);
    check(round(FZ, Up, 1), 0, FLUSHED);
    check(round(ARM, Up, 1 | MINUS), MINUS, INEXACT);
    check(round(ARM, Down, Q), Q, NONE);
}

/// `FPRoundBase` with `FPRounding_ODD`.
#[test]
fn an_inexact_result_is_rounded_to_odd() {
    let narrow = |rules, a| float::convert(rules, D, S, Odd, a);
    check(narrow(ARM, 1f64.to_bits() + 1), ONE + 1, INEXACT);
    check(narrow(ARM, 1f64.to_bits()), ONE, NONE);
    // 1 + 2^-23 + 2^-52 is odd already.
    let odd = 1f64.to_bits() + (1 << 29) + 1;
    check(narrow(ARM, odd), ONE + 1, INEXACT);
    check(narrow(ARM, f64::MAX.to_bits()), LARGEST, HUGE);
    check(narrow(ARM, f64::MIN.to_bits()), LARGEST | MINUS, HUGE);
    check(narrow(ARM, 1), 1, TINY);
    check(narrow(FZ, 1), 0, FLUSHED);
    check(narrow(FZ, f64::MIN_POSITIVE.to_bits()), 0, UNDERFLOW);
}
