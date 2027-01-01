//! Operands for instructions that compute with vector registers, and what a comparison has
//! to have seen of them.

use crate::{
    program::{FPCR, FPSR},
    random::Random,
};
use lemu::{
    aarch64::{
        Machine,
        inst::{Arithmetic, Encoding, Float, Inst, LongOfTwo, OfOne, OfTwo, Op, TABLE, Vector},
    },
    float::Format,
};
use std::collections::BTreeMap;

const IOC: u64 = 1;
const UFC: u64 = 1 << 3;
const IXC: u64 = 1 << 4;
/// Whether a lane has saturated.
const QC: u64 = 1 << 27;
/// The flags of `FPSR` that arithmetic with floating point sets.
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

/// A random half of a vector register: a number for floating point, or lanes.
pub fn random_half(random: &mut Random) -> u64 {
    match random.one_in(2) {
        true => random_number(random),
        false => {
            let size = random.pick(&[1, 2, 4, 8]);
            random_lanes(random, size)
        }
    }
}

/// The signed number of this many bytes that is the least one: only its highest bit is 1.
fn least(size: u8) -> u64 {
    1 << (8 * size - 1)
}

/// The low lane of a number in every lane of a half.
fn repeated(size: u8, lane: u64) -> u64 {
    (0..64)
        .step_by(8 * usize::from(size))
        .fold(0, |half, place| half | low(size, lane) << place)
}

fn low(size: u8, value: u64) -> u64 {
    value & u64::MAX >> (64 - 8 * size)
}

/// An integer of this many bytes near which mistakes live, with anything above it.
fn random_lane(random: &mut Random, size: u8) -> u64 {
    let (least, small) = (least(size), random.below(16));
    match random.below(9) {
        0 => 0,
        1 => 1,
        2 => u64::MAX,
        3 => least,
        4 => least - 1,
        5 => random.pick(&[least + 1, least - 2]),
        6 => small,
        7 => small.wrapping_neg(),
        _ => random.next(),
    }
}

/// Such lanes, which are sometimes all equal.
fn random_lanes(random: &mut Random, size: u8) -> u64 {
    let first = random_lane(random, size);
    if random.one_in(4) {
        return repeated(size, first);
    }
    (0..8 / size).fold(0, |half, i| {
        half | low(size, random_lane(random, size)) << (8 * size * i)
    })
}

/// A random half with a number near which mistakes live. Above a small one is anything.
fn random_number(random: &mut Random) -> u64 {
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

/// What the lanes of the operands are that an instruction gets.
#[derive(Clone, Copy)]
enum Operands {
    /// The least number in each of them.
    Least,
    /// An end of the range of numbers, or 0, for each operand.
    Ends,
    /// Numbers that are far from every end but 0.
    Small,
    /// The same for each operand, often 0.
    Equal,
    Any,
}

/// Changes a machine before about half of the instructions that can set a flag of `FPSR`, and
/// before two of three on lanes, which have more cases to show. The vector registers that were
/// changed, or `None` if the whole machine is as it was.
///
/// The flags are cleared, since they accumulate: one that is set already hides whether the
/// instruction sets it. The other instructions show that they stay. One that can saturate also
/// gets new operands, as few numbers do that. So does a comparison of lanes, though it has no
/// flag: a large one is seldom equal to another one or to 0.
pub fn prepare(random: &mut Random, machine: &mut Machine, inst: &Inst) -> Option<Vec<u8>> {
    let operands = match inst.op {
        Op::Float(float) if is_arithmetic(float) => vec![],
        Op::Vector(vector) if vector.saturates() || is_comparison(inst.op) => {
            inst.vectors_read().collect()
        }
        _ => return None,
    };
    let changes = match inst.op {
        Op::Vector(_) => !random.one_in(3),
        _ => random.one_in(2),
    };
    if !changes {
        return None;
    }
    assert!(machine.set_control(FPSR, 0));
    if operands.is_empty() {
        return Some(operands);
    }
    let size = match inst.op {
        Op::Vector(Vector::Narrow { .. }) => 2 * inst.lane_size(),
        _ => inst.lane_size(),
    };
    // The sum of products is twice as large as their factors.
    let size_of = |register| match inst.op {
        Op::Vector(Vector::Long { .. }) if ![inst.rn, inst.rm].contains(&register) => 2 * size,
        _ => size,
    };
    let kinds = match inst.op {
        op if is_comparison(op) => [
            Operands::Equal,
            Operands::Equal,
            Operands::Ends,
            Operands::Any,
        ],
        // These saturate only if each operand is the least number.
        Op::Vector(
            Vector::One { .. }
            | Vector::Two {
                f: OfTwo::DoubledHigh { .. },
                ..
            }
            | Vector::ByElement { .. },
        ) => [
            Operands::Least,
            Operands::Least,
            Operands::Ends,
            Operands::Any,
        ],
        // So does a product here, and a sum at an end of the range. A single one seldom does.
        Op::Vector(Vector::Long {
            f: LongOfTwo::DoubledMul,
            scalar,
            ..
        }) => [
            Operands::Least,
            if scalar {
                Operands::Least
            } else {
                Operands::Ends
            },
            Operands::Small,
            Operands::Any,
        ],
        // Of many lanes one saturates nearly always.
        Op::Vector(Vector::Narrow { .. } | Vector::ShiftLeft { .. }) => [
            Operands::Ends,
            Operands::Small,
            Operands::Small,
            Operands::Any,
        ],
        _ => [
            Operands::Ends,
            Operands::Ends,
            Operands::Ends,
            Operands::Any,
        ],
    };
    let kind = random.pick(&kinds);
    let equal = match random.one_in(2) {
        true => 0,
        false => random_lanes(random, size),
    };
    for &register in &operands {
        let size = size_of(register);
        let end = random.pick(&[0, u64::MAX, least(size), least(size), least(size) - 1]);
        for half in [0, 1] {
            let value = match kind {
                Operands::Least => repeated(size, least(size)),
                Operands::Ends => repeated(size, end),
                Operands::Equal => equal,
                Operands::Small => repeated(size, random.below(32)),
                Operands::Any => random_lanes(random, size),
            };
            machine.set_register(32 + 2 * register + half, value);
        }
    }
    if let Op::Vector(Vector::Two {
        f: OfTwo::Shift { .. },
        ..
    }) = inst.op
    {
        // Distances that leave something of a lane, and some that do not. Only those to the left
        // saturate.
        let most = 8 * u64::from(size) + 2;
        for half in [0, 1] {
            let distance = random.below(most);
            let distance = match random.one_in(3) {
                true => distance.wrapping_neg(),
                false => distance,
            };
            machine.set_register(32 + 2 * inst.rm + half, repeated(size, distance));
        }
    }
    Some(operands)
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
    /// An instruction that can saturate, by its name and bits, set QC, or left it clear. It was
    /// clear before.
    Saturated {
        name: &'static str,
        bits: u32,
        sets: bool,
    },
    /// A comparison of lanes gave one with these bits, which are all the same.
    Compared {
        name: &'static str,
        bits: u32,
        ones: bool,
    },
}

/// Whether an instruction gives ones or zeros for each lane.
fn is_comparison(op: Op) -> bool {
    match op {
        Op::Vector(Vector::One { f, .. }) => matches!(
            f,
            OfOne::IsZero
                | OfOne::IsPositive
                | OfOne::IsNotNegative
                | OfOne::IsNegative
                | OfOne::IsNotPositive
        ),
        Op::Vector(Vector::Two { f, .. }) => matches!(
            f,
            OfTwo::Equal | OfTwo::Greater | OfTwo::GreaterOrEqual | OfTwo::AnyCommonBit
        ),
        _ => false,
    }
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
        let float = match inst.op {
            Op::Float(float) => float,
            Op::Vector(vector) => return self.count_lanes(before, after, inst, vector),
            _ => return,
        };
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

    fn count_lanes(&mut self, before: &Machine, after: &Machine, inst: &Inst, vector: Vector) {
        let mut add = |case| *self.0.entry(case).or_default() += 1;
        let &Encoding { name, bits, .. } = inst.encoding();
        let has_saturated = |machine: &Machine| machine.control(FPSR).unwrap() & QC != 0;
        if vector.saturates() && !has_saturated(before) {
            let sets = has_saturated(after);
            add(Case::Saturated { name, bits, sets });
        }
        if is_comparison(inst.op) {
            // Every form has results in the low half.
            let size = inst.lane_size();
            let count = if vector.is_scalar() { 1 } else { 8 / size };
            let half = after.register(32 + 2 * inst.rd);
            let lanes = (0..count).map(|i| low(size, half >> (8 * size * i)));
            let lanes: Vec<_> = lanes.collect();
            for (ones, lane) in [(true, low(size, u64::MAX)), (false, 0)] {
                if lanes.contains(&lane) {
                    add(Case::Compared { name, bits, ones });
                }
            }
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

    /// The counts of what lanes did: saturation, and each result of a comparison.
    pub fn lanes(&self) -> Vec<(Case, usize)> {
        let cases = TABLE.iter().flat_map(|&Encoding { name, bits, op, .. }| {
            let saturates = matches!(op, Op::Vector(vector) if vector.saturates());
            let both = [true, false].into_iter();
            let saturated = both
                .clone()
                .map(move |sets| Case::Saturated { name, bits, sets })
                .filter(move |_| saturates);
            let compared = both
                .map(move |ones| Case::Compared { name, bits, ones })
                .filter(move |_| is_comparison(op));
            saturated.chain(compared)
        });
        self.of(cases)
    }

    /// Those of the other cases with floating point.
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

/// The counts of [`Happened::lanes`] in words, a line for each instruction.
pub fn lines(lanes: &[(Case, usize)]) -> String {
    let line = |both: &[(Case, usize)]| {
        let (count, other) = (both[0].1, both[1].1);
        match both[0].0 {
            Case::Saturated { name, bits, .. } => {
                format!("  {name} {bits:#010x} saturated {count} times and did not {other} times")
            }
            Case::Compared { name, bits, .. } => {
                format!("  {name} {bits:#010x} gave ones {count} times and zeros {other} times")
            }
            other => unreachable!("{other:?} is not about lanes"),
        }
    };
    lanes.chunks(2).map(line).collect::<Vec<_>>().join("\n")
}

/// Those that happened less often than that, in words.
pub fn rare(counts: &[(Case, usize)], least: usize) -> Vec<String> {
    let rare = counts.iter().filter(|(_, count)| *count < least);
    rare.map(|(case, count)| format!("{case:x?}: {count}"))
        .collect()
}
