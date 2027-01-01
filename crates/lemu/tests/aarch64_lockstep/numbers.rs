//! Operands for instructions that compute with floating point, and what a comparison has
//! to have seen of them.

use crate::{
    program::{FPCR, FPSR},
    random::Random,
};
use lemu::{
    aarch64::{
        Machine,
        inst::{Arithmetic, Float, Inst, Op},
    },
    float::Format,
};
use std::collections::BTreeMap;

const IOC: u64 = 1;
const UFC: u64 = 1 << 3;
const IXC: u64 = 1 << 4;
/// The flags of `FPSR` that arithmetic sets.
const FLAGS: [(&str, u64); 6] = [
    ("IOC", IOC),
    ("DZC", 1 << 1),
    ("OFC", 1 << 2),
    ("UFC", UFC),
    ("IXC", IXC),
    ("IDC", 1 << 7),
];

/// Bits of the fraction, and bits of the exponent.
fn widths(format: Format) -> (u32, u32) {
    match format {
        Format::Half => (10, 5),
        Format::Single => (23, 8),
        Format::Double => (52, 11),
    }
}

/// The number in the low bits of a register.
fn cut(format: Format, value: u64) -> u64 {
    value & u64::MAX >> (64 - 8 * format.size())
}

/// A random half of a vector register with a number near which mistakes live. Above a
/// small one is anything.
pub fn random_half(random: &mut Random) -> u64 {
    let format = match random.below(8) {
        0 => Format::Half,
        1..=4 => Format::Single,
        _ => Format::Double,
    };
    let (digits, exponent) = widths(format);
    let (ones, largest) = ((1 << digits) - 1, (1 << exponent) - 1);
    let (quiet, one) = (1 << (digits - 1), largest >> 1);
    let parts = |exponent: u64, fraction: u64| exponent << digits | fraction;
    let fraction = random.next() & ones;
    let magnitude = match random.below(12) {
        0 | 1 => 0,
        // Subnormal ones, with the first and the last of them.
        2 => random.pick(&[fraction, fraction, 1, ones]),
        // The ends of the normal ones.
        3 => random.pick(&[parts(1, 0), parts(1, fraction), parts(largest - 1, ones)]),
        4 => parts(random.pick(&[1, 2, largest - 1]), fraction),
        // Powers of two and their neighbours, many of them about as large as integers.
        5 | 6 => {
            let power = match random.one_in(4) {
                true => 1 + random.below(largest - 1),
                false => (one + random.below(70)).saturating_sub(3).min(largest - 1),
            };
            parts(power, 0) + random.below(3) - 1
        }
        // Integers and halves of them, and what is as large and has a fraction.
        7 => parts(one + random.below(8) - 1, fraction & !(ones >> 4)),
        8 => parts(one + random.below(8) - 1, fraction),
        9 => parts(largest, 0),
        // NaNs, of which a signaling one has at least one bit.
        10 => parts(
            largest,
            random.pick(&[fraction | quiet, fraction & !quiet | 1]),
        ),
        _ => random.next(),
    };
    let sign = random.next() << (digits + exponent);
    let above = match format {
        Format::Double => 0,
        _ => random.next() << (8 * format.size()),
    };
    cut(format, sign | magnitude) | above
}

/// Whether an instruction reads `FPCR` and may set flags of `FPSR`.
fn is_arithmetic(float: Float) -> bool {
    !matches!(
        float,
        Float::Move { .. }
            | Float::Constant(_)
            | Float::Select(_)
            | Float::ToGeneral(_)
            | Float::FromGeneral(_)
    )
}

/// Whether the flags of `FPSR` are to be cleared before an instruction. They accumulate,
/// so one that is set already hides whether the instruction sets it. Every other time it
/// shows that they stay.
pub fn clears_status(random: &mut Random, inst: &Inst) -> bool {
    matches!(inst.op, Op::Float(float) if is_arithmetic(float)) && random.one_in(2)
}

/// Something that instructions have to do now and then. A flag counts if it was not set
/// before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Case {
    /// This one of [`FLAGS`] was set. The format is that of the first operand, or of the
    /// result if that operand is an integer.
    Flag {
        flag: &'static str,
        of: &'static str,
    },
    /// IXC was set by an instruction that uses RMode, which was this.
    Inexact { rmode: u64 },
    /// The result was a NaN because an operand was one: a signaling one, or only quiet ones.
    Nan { dn: u64, signaling: bool },
    /// UFC was set with FZ, while IXC was clear and stayed clear.
    Flushed,
    /// A conversion from half precision completed, or one to it.
    Half { ahp: u64, to: bool },
    /// One to it set IOC, with AHP.
    InvalidHalf,
}

/// How often each case happened.
#[derive(Default)]
pub struct Happened(BTreeMap<Case, usize>);

impl Happened {
    pub fn add(&mut self, other: &Self) {
        for (&case, count) in &other.0 {
            *self.0.entry(case).or_default() += count;
        }
    }

    /// Counts an instruction that completed.
    pub fn count(&mut self, before: &Machine, after: &Machine, inst: &Inst) {
        let Op::Float(float) = inst.op else { return };
        if !is_arithmetic(float) {
            return;
        }
        let mut add = |case| *self.0.entry(case).or_default() += 1;
        let status = after.control(FPSR).unwrap();
        let set = status & !before.control(FPSR).unwrap();
        let settings = before.control(FPCR).unwrap();
        let (ahp, dn, fz) = (settings >> 26 & 1, settings >> 25 & 1, settings >> 24 & 1);

        let numbers = float.numbers();
        let of = match numbers[1].or(numbers[0]) {
            Some(Format::Single) => Some("single"),
            Some(Format::Double) => Some("double"),
            _ => None,
        };
        for (flag, bit) in FLAGS {
            if let Some(of) = of.filter(|_| set & bit != 0) {
                add(Case::Flag { flag, of });
            }
        }
        if set & IXC != 0 && uses_rmode(float) {
            let rmode = settings >> 22 & 3;
            add(Case::Inexact { rmode });
        }
        if fz == 1 && set & UFC != 0 && status & IXC == 0 {
            add(Case::Flushed);
        }
        if let Float::Convert { from, to } = float {
            for (format, to) in [(from, false), (to, true)] {
                if format == Format::Half {
                    add(Case::Half { ahp, to });
                }
            }
            if to == Format::Half && ahp == 1 && set & IOC != 0 {
                add(Case::InvalidHalf);
            }
        }

        let number = |machine: &Machine, format, register: u8| {
            (format, cut(format, machine.register(32 + 2 * register)))
        };
        let is_nan = |&(format, value): &(Format, u64)| format.is_nan(value);
        let is_signaling = |&(format, value): &(Format, u64)| {
            format.is_nan(value) && value >> (widths(format).0 - 1) & 1 == 0
        };
        let result = numbers[0].map(|format| number(after, format, inst.rd));
        if !result.is_some_and(|result| is_nan(&result)) {
            return;
        }
        let operands = numbers[1..].iter().zip([inst.rn, inst.rm, inst.ra]);
        let operands: Vec<_> = operands
            .filter_map(|(format, register)| Some(number(before, (*format)?, register)))
            .collect();
        let signaling = operands.iter().any(is_signaling);
        // With a quiet one and IOC, an invalid operation may have made the NaN.
        if signaling || operands.iter().any(is_nan) && status & IOC == 0 {
            add(Case::Nan { dn, signaling });
        }
    }

    fn of(&self, cases: impl Iterator<Item = Case>) -> Vec<(Case, usize)> {
        let count = |case| (case, self.0.get(&case).copied().unwrap_or(0));
        cases.map(count).collect()
    }

    /// The counts of the flags for each format.
    pub fn flags(&self) -> Vec<(Case, usize)> {
        let all = FLAGS.into_iter();
        self.of(all.flat_map(|(flag, _)| ["single", "double"].map(|of| Case::Flag { flag, of })))
    }

    /// Those of the other cases.
    pub fn others(&self) -> Vec<(Case, usize)> {
        let both = [(0, false), (0, true), (1, false), (1, true)].into_iter();
        let cases = (0..4).map(|rmode| Case::Inexact { rmode });
        let cases = cases.chain(
            both.clone()
                .map(|(dn, signaling)| Case::Nan { dn, signaling }),
        );
        let cases = cases.chain(both.map(|(ahp, to)| Case::Half { ahp, to }));
        self.of(cases.chain([Case::Flushed, Case::InvalidHalf]))
    }
}

/// Whether an instruction rounds as RMode says.
fn uses_rmode(float: Float) -> bool {
    match float {
        Float::Arithmetic { f, .. } => !matches!(
            f,
            Arithmetic::Max | Arithmetic::Min | Arithmetic::MaxNum | Arithmetic::MinNum
        ),
        Float::Round { rounding, .. } => rounding.is_none(),
        Float::MultiplyAdd { .. }
        | Float::SquareRoot(_)
        | Float::Convert { .. }
        | Float::FromInteger { .. } => true,
        _ => false,
    }
}

/// Those that happened less often than that, in words.
pub fn rare(counts: &[(Case, usize)], least: usize) -> Vec<String> {
    let rare = counts.iter().filter(|(_, count)| *count < least);
    rare.map(|(case, count)| format!("{case:?}: {count}"))
        .collect()
}
