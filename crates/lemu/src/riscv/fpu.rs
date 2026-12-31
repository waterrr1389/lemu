//! Floating point as only RISC-V has it: its rules for what IEEE 754 leaves open,
//! singles in registers of 64 bits, and the numbers that its instructions have for
//! rounding modes and kinds of numbers.

use crate::float::{
    self, Format, HalfPrecision, Integer, NanResult, NanToInteger, Rounded, Rounding, Rules,
    Subnormals, Tininess,
};

/// How RISC-V decides what IEEE 754 leaves open.
pub const FLOAT_RULES: Rules = Rules {
    nan_result: NanResult::Canonical,
    tininess: Tininess::AfterRounding,
    nan_to_integer: NanToInteger::Largest,
    subnormals: Subnormals::Kept,
    half: HalfPrecision::Ieee,
};

/// Operations of the core with the rules of RISC-V. The core inlines them, so that
/// each is compiled here for these rules alone. They are not inlined any further,
/// because the loop of the interpreter has to stay small.
macro_rules! operations {
    ($($name:ident($($operand:ident: $type:ty),*);)*) => {$(
        #[inline(never)]
        pub(super) fn $name($($operand: $type),*) -> Rounded {
            float::$name(FLOAT_RULES, $($operand),*)
        }
    )*};
}
operations! {
    add(format: Format, rounding: Rounding, a: u64, b: u64);
    subtract(format: Format, rounding: Rounding, a: u64, b: u64);
    multiply(format: Format, rounding: Rounding, a: u64, b: u64);
    multiply_add(format: Format, rounding: Rounding, a: u64, b: u64, c: u64);
    divide(format: Format, rounding: Rounding, a: u64, b: u64);
    square_root(format: Format, rounding: Rounding, a: u64);
    convert(from: Format, to: Format, rounding: Rounding, a: u64);
    from_integer(format: Format, rounding: Rounding, from: Integer, bits: u64);
}

impl Format {
    /// What a register holds that has this number: a narrower one has ones
    /// above it.
    pub(super) const fn boxed(self, bits: u64) -> u64 {
        match self {
            Self::Half => bits | 0xffff_ffff_ffff_0000,
            Self::Single => bits | 0xffff_ffff_0000_0000,
            Self::Double => bits,
        }
    }

    /// The number in a register, which is a NaN if it was not
    /// [boxed](Self::boxed).
    pub(super) const fn unboxed(self, register: u64) -> u64 {
        match self {
            Self::Half if register >> 16 == 0xffff_ffff_ffff => register & 0xffff,
            Self::Single if register >> 32 == 0xffff_ffff => register & 0xffff_ffff,
            Self::Half | Self::Single => self.nan(),
            Self::Double => register,
        }
    }
}

impl Rounding {
    /// The mode with this number in an instruction or in `frm`.
    pub(super) const fn numbered(number: u8) -> Option<Self> {
        Some(match number {
            0 => Self::NearestEven,
            1 => Self::TowardZero,
            2 => Self::Down,
            3 => Self::Up,
            4 => Self::NearestAway,
            _ => return None,
        })
    }
}

/// The number in a floating point register, for people: a double, or with the
/// suffix `f` a single, which has ones above it. The digits are as many as it
/// takes to tell the number from others.
pub(super) fn text(register: u64) -> String {
    /// `{:?}` compares the number with others, and a host that takes subnormal
    /// ones for zero would choose the long form for them.
    macro_rules! shortest {
        ($number:expr) => {{
            let number = $number;
            if number.is_subnormal() {
                format!("{number:e}")
            } else {
                format!("{number:?}")
            }
        }};
    }
    if Format::Single.boxed(register) == register {
        let number = f32::from_bits(register as u32);
        let suffix = if number.is_finite() { "f" } else { "" };
        shortest!(number) + suffix
    } else {
        shortest!(f64::from_bits(register))
    }
}

/// One bit for the kind of number, as FCLASS gives it.
pub(super) fn classify(format: Format, a: u64) -> u64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: u64 = 0x3f80_0000;

    #[test]
    fn every_kind_of_number_has_its_bit() {
        for (format, one) in [(Format::Single, ONE), (Format::Double, 1.0f64.to_bits())] {
            let sign = float::negate(format, 0);
            let infinity = format.nan() & (format.nan() << 1);
            let kinds = [
                infinity | sign,
                one | sign,
                1 | sign,
                sign,
                0,
                1,
                one,
                infinity,
                infinity | 1,
                format.nan(),
            ];
            for (bit, number) in kinds.into_iter().enumerate() {
                assert_eq!(classify(format, number), 1 << bit, "{number:#x}");
            }
        }
    }

    #[test]
    fn a_single_in_a_register_has_ones_above_it() {
        const S: Format = Format::Single;
        assert_eq!(S.boxed(ONE), 0xffff_ffff_3f80_0000);
        assert_eq!(S.unboxed(S.boxed(ONE)), ONE);
        assert_eq!(S.unboxed(ONE), S.nan());
        assert_eq!(S.unboxed(0xffff_fffe_3f80_0000), S.nan());
        assert_eq!(Format::Double.unboxed(ONE), ONE);
    }

    #[test]
    fn a_register_is_shown_as_the_number_it_holds() {
        let single = |number: f32| Format::Single.boxed(number.to_bits().into());
        for (register, expected) in [
            (0, "0.0"),
            ((-0.0f64).to_bits(), "-0.0"),
            (2f64.sqrt().to_bits(), "1.4142135623730951"),
            (1e300f64.to_bits(), "1e300"),
            (f64::NEG_INFINITY.to_bits(), "-inf"),
            (f64::NAN.to_bits(), "NaN"),
            (single(1.5), "1.5f"),
            (single(0.1), "0.1f"),
            (single(f32::INFINITY), "inf"),
        ] {
            assert_eq!(text(register), expected);
        }
    }
}
