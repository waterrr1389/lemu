//! Operands for instructions that compute with vector registers, and what a comparison has
//! to have seen of them.

use crate::{
    program::{FPCR, FPSR},
    random::Random,
};
use lemu::{
    aarch64::{
        Machine,
        inst::{
            Arithmetic, Encoding, Float, Inst, LongOfTwo, OfNumber, OfNumbers, OfOne, OfTwo, Op,
            TABLE, Vector,
        },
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
    let above = match format {
        Format::Double => 0,
        _ => random.next() << (8 * format.size()),
    };
    random_number_of(random, format) | above
}

/// Such a number of one format.
fn random_number_of(random: &mut Random, format: Format) -> u64 {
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
    cut(format, sign | magnitude)
}

/// A random signaling NaN.
fn signaling(random: &mut Random, format: Format) -> u64 {
    let (digits, exponent) = widths(format);
    let fraction = random.next() & ((1 << (digits - 1)) - 1);
    let sign = random.next() << (digits + exponent);
    cut(
        format,
        sign | ((1 << exponent) - 1) << digits | fraction | 1,
    )
}

/// The number 2 to the power of `power`.
fn power_of_two(format: Format, power: i32) -> u64 {
    let (digits, exponent) = widths(format);
    let bias = (1 << (exponent - 1)) - 1;
    ((bias + power) as u64) << digits
}

/// The format of the numbers in lanes of this size.
fn format_of(size: u8) -> Format {
    match size {
        2 => Format::Half,
        4 => Format::Single,
        _ => Format::Double,
    }
}

/// The size of the lanes that an instruction reads from `rn`.
fn size_read(inst: &Inst) -> u8 {
    match inst.op {
        Op::Vector(Vector::Narrow { .. } | Vector::NarrowNumbers { .. }) => 2 * inst.lane_size(),
        _ => inst.lane_size(),
    }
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

/// What the lanes of the operands are that an instruction with numbers for floating point gets.
#[derive(Clone, Copy)]
enum Numbers {
    /// Powers of 4, for which every function here is exact, and zeros for a comparison.
    Exact,
    /// Any, and a signaling NaN in a lane that counts whichever half is used.
    Signaling,
    /// The least numbers of full precision, a half, by which their product is less, and zeros.
    Least,
    Any,
}

/// Whether an instruction raises nothing for most operands, as it only looks for a signaling
/// NaN.
fn seldom_raises(vector: Vector) -> bool {
    match vector {
        Vector::OneNumber { f, .. } => matches!(
            f,
            OfNumber::ReciprocalExponent
                | OfNumber::Round {
                    raises_inexact: false,
                    ..
                }
        ),
        Vector::TwoNumbers {
            f: OfNumbers::Arithmetic(f),
            ..
        }
        | Vector::NumberPairs(f)
        | Vector::ReduceNumbers { f, .. } => !rounds(f),
        _ => false,
    }
}

/// Gives the operands of an instruction on lanes numbers for floating point, or integers if it
/// converts these. Of many lanes one raises something nearly always if they are random, and a
/// single one seldom does.
fn give_numbers(random: &mut Random, machine: &mut Machine, inst: &Inst, vector: Vector) {
    use Numbers::{Any, Exact, Least, Signaling};
    let size = size_read(inst);
    let format = format_of(size);
    let function = match vector {
        Vector::OneNumber { f, .. } => Some(f),
        _ => None,
    };
    let takes_integers = matches!(function, Some(OfNumber::FromInteger { .. }));
    // Of these a negative number is invalid.
    let is_unsigned = matches!(
        function,
        Some(
            OfNumber::SquareRoot
                | OfNumber::ReciprocalSquareRoot
                | OfNumber::ToInteger { signed: false, .. }
        )
    );
    // Only a small number fits an integer of which these bits are behind the binary point.
    let fraction_bits = match function {
        Some(OfNumber::ToInteger { .. }) => inst.imm as i32,
        _ => 0,
    };
    let compares = is_comparison(inst.op);
    let kind = if compares {
        random.pick(&[Exact, Exact, Exact, Signaling, Signaling, Any])
    } else if seldom_raises(vector) {
        random.pick(&[Exact, Signaling, Signaling, Any])
    } else if vector.is_scalar() {
        random.pick(&[Exact, Signaling, Signaling, Least, Any, Any])
    } else {
        random.pick(&[Exact, Exact, Exact, Signaling, Least, Any])
    };
    // Equal ones are compared, too.
    let is_equal = compares && random.one_in(3);
    let mut number = |register: u8, lane: u8| match kind {
        Exact if takes_integers => random.below(64),
        _ if takes_integers => random.next(),
        Exact if compares && random.one_in(2) => 0,
        Exact => {
            let number = power_of_two(format, 2 * random.below(3) as i32 - fraction_bits);
            let sign = random.next() << (8 * size - 1);
            if is_unsigned { number } else { number | sign }
        }
        Signaling if lane == 0 && register == inst.rn => signaling(random, format),
        Least => {
            let digits = widths(format).0;
            let least = 1 << digits;
            random.pick(&[least, least | least >> 1, power_of_two(format, -1), 0])
        }
        Signaling | Any => random_number_of(random, format),
    };
    let mut half_of = |register| {
        (0..8 / size).fold(0, |half, lane| {
            half | low(size, number(register, lane)) << (8 * size * lane)
        })
    };
    let equal = [half_of(inst.rn), half_of(inst.rn)];
    for register in inst.vectors_read() {
        for (half, equal) in (0..).zip(equal) {
            let value = match is_equal {
                true => equal,
                false => half_of(register),
            };
            machine.set_register(32 + 2 * register + half, value);
        }
    }
}

/// Changes a machine before about half of the instructions that can set a flag of `FPSR`, and
/// before more of those on lanes, which have more cases to show. The vector registers that were
/// changed, or `None` if the whole machine is as it was.
///
/// The flags are cleared, since they accumulate: one that is set already hides whether the
/// instruction sets it. The other instructions show that they stay. One that can saturate also
/// gets new operands, as few numbers do that. So does a comparison of lanes, though it has no
/// flag: a large one is seldom equal to another one or to 0. Numbers for floating point in lanes
/// are seldom special ones otherwise, as half a register begins with one of any format.
pub fn prepare(random: &mut Random, machine: &mut Machine, inst: &Inst) -> Option<Vec<u8>> {
    let operands = match inst.op {
        Op::Float(float) if is_arithmetic(float) => vec![],
        Op::Vector(vector)
            if vector.saturates() || vector.depends_on_settings() || is_comparison(inst.op) =>
        {
            inst.vectors_read().collect()
        }
        _ => return None,
    };
    let changes = match inst.op {
        Op::Vector(vector) if vector.depends_on_settings() => !random.one_in(6),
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
    if let Op::Vector(vector) = inst.op
        && vector.depends_on_settings()
    {
        give_numbers(random, machine, inst, vector);
        return Some(operands);
    }
    let size = size_read(inst);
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
/// before. Those with `lanes` are counted apart for instructions on lanes and for the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Case {
    /// This one of [`FLAGS`] was set. The format is that of the first operand, or of the
    /// result if that operand is an integer.
    Flag {
        lanes: bool,
        flag: &'static str,
        of: &'static str,
    },
    /// IXC was set by an instruction that uses RMode, which was this.
    Inexact { lanes: bool, rmode: u64 },
    /// The result was a NaN because an operand was one: a signaling one, or only quiet ones.
    /// A lane counts with those in the same place.
    Nan {
        lanes: bool,
        dn: u64,
        signaling: bool,
    },
    /// UFC was set with FZ, while IXC was clear and stayed clear.
    Flushed { lanes: bool },
    /// A conversion from half precision completed, or one to it.
    Half { lanes: bool, ahp: u64, to: bool },
    /// One to it set IOC, with AHP.
    InvalidHalf { lanes: bool },
    /// An instruction on lanes with numbers for floating point, by its name and bits, set a flag,
    /// or `FPSR` was 0 before and after it.
    Raised {
        name: &'static str,
        bits: u32,
        sets: bool,
    },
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
        Op::Vector(Vector::OneNumber { f, .. }) => matches!(f, OfNumber::CompareZero(_)),
        Op::Vector(Vector::TwoNumbers { f, .. }) => {
            matches!(f, OfNumbers::Compare(_) | OfNumbers::CompareMagnitudes(_))
        }
        _ => false,
    }
}

/// Whether a number is a NaN of any kind.
fn is_nan(&(format, value): &(Format, u64)) -> bool {
    format.is_nan(value)
}

fn is_signaling(&(format, value): &(Format, u64)) -> bool {
    format.is_nan(value) && value >> (widths(format).0 - 1) & 1 == 0
}

/// What counts of an instruction with numbers for floating point.
struct Used {
    lanes: bool,
    /// The format of its first operand, or of the result if that is an integer.
    first: Option<Format>,
    /// From which format to which one, if it only does that.
    conversion: Option<(Format, Format)>,
    uses_rmode: bool,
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
        let numbers = float.numbers();
        let conversion = match float {
            Float::Convert { from, to } => Some((from, to)),
            _ => None,
        };
        self.count_flags(
            before,
            after,
            Used {
                lanes: false,
                first: numbers[1].or(numbers[0]),
                conversion,
                uses_rmode: uses_rmode(float),
            },
        );

        let number = |machine: &Machine, format, register: u8| {
            (format, cut(format, machine.register(32 + 2 * register)))
        };
        let result = numbers[0].map(|format| number(after, format, inst.rd));
        if !result.is_some_and(|result| is_nan(&result)) {
            return;
        }
        let operands = numbers[1..].iter().zip([inst.rn, inst.rm, inst.ra]);
        let operands: Vec<_> = operands
            .filter_map(|(format, register)| Some(number(before, (*format)?, register)))
            .collect();
        self.count_nan(before, after, false, &operands);
    }

    /// Counts a result that is a NaN if one of these operands is the reason.
    fn count_nan(
        &mut self,
        before: &Machine,
        after: &Machine,
        lanes: bool,
        operands: &[(Format, u64)],
    ) {
        let signaling = operands.iter().any(is_signaling);
        // With a quiet one and IOC, an invalid operation may have made the NaN.
        let is_valid = after.control(FPSR).unwrap() & IOC == 0;
        if signaling || operands.iter().any(is_nan) && is_valid {
            let dn = before.control(FPCR).unwrap() >> 25 & 1;
            let case = Case::Nan {
                lanes,
                dn,
                signaling,
            };
            *self.0.entry(case).or_default() += 1;
        }
    }

    /// Counts the flags that an instruction with numbers for floating point has set.
    fn count_flags(&mut self, before: &Machine, after: &Machine, used: Used) {
        let Used {
            lanes,
            first,
            conversion,
            uses_rmode,
        } = used;
        let mut add = |case| *self.0.entry(case).or_default() += 1;
        let status = after.control(FPSR).unwrap();
        let set = status & !before.control(FPSR).unwrap();
        let settings = before.control(FPCR).unwrap();
        let (ahp, fz) = (settings >> 26 & 1, settings >> 24 & 1);
        let of = match first {
            Some(Format::Single) => Some("single"),
            Some(Format::Double) => Some("double"),
            _ => None,
        };
        for (flag, bit) in FLAGS {
            if let Some(of) = of.filter(|_| set & bit != 0) {
                add(Case::Flag { lanes, flag, of });
            }
        }
        if set & IXC != 0 && uses_rmode {
            let rmode = settings >> 22 & 3;
            add(Case::Inexact { lanes, rmode });
        }
        if fz == 1 && set & UFC != 0 && status & IXC == 0 {
            add(Case::Flushed { lanes });
        }
        if let Some((from, to)) = conversion {
            for (format, to) in [(from, false), (to, true)] {
                if format == Format::Half {
                    add(Case::Half { lanes, ahp, to });
                }
            }
            if to == Format::Half && ahp == 1 && set & IOC != 0 {
                add(Case::InvalidHalf { lanes });
            }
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
        if vector.depends_on_settings() {
            let [old, new] = [before, after].map(|machine| machine.control(FPSR).unwrap());
            if new != old || new == 0 {
                let sets = new != 0;
                add(Case::Raised { name, bits, sets });
            }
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
        if vector.depends_on_settings() {
            self.count_numbers(before, after, inst, vector);
        }
    }

    /// Counts what an instruction did with numbers for floating point in lanes.
    fn count_numbers(&mut self, before: &Machine, after: &Machine, inst: &Inst, vector: Vector) {
        let size = inst.lane_size();
        let (narrow, wide) = (format_of(size), format_of(2 * size));
        let conversion = match vector {
            Vector::WidenNumbers => Some((narrow, wide)),
            Vector::NarrowNumbers { .. } => Some((wide, narrow)),
            _ => None,
        };
        self.count_flags(
            before,
            after,
            Used {
                lanes: true,
                first: Some(format_of(size_read(inst))),
                conversion,
                uses_rmode: lanes_use_rmode(vector),
            },
        );

        // Those whose lanes are made from the ones in the same place, and are numbers, too.
        let operands = match vector {
            Vector::OneNumber { f, .. } => match f {
                OfNumber::SquareRoot
                | OfNumber::Round { .. }
                | OfNumber::Reciprocal
                | OfNumber::ReciprocalSquareRoot
                | OfNumber::ReciprocalExponent => vec![inst.rn],
                OfNumber::Sign(_)
                | OfNumber::ToInteger { .. }
                | OfNumber::FromInteger { .. }
                | OfNumber::CompareZero(_) => return,
            },
            Vector::TwoNumbers {
                f: OfNumbers::Arithmetic(_),
                by_element: false,
                ..
            } => vec![inst.rn, inst.rm],
            Vector::MultiplyAddNumbers {
                by_element: false, ..
            } => vec![inst.rd, inst.rn, inst.rm],
            _ => return,
        };
        let number = |machine: &Machine, register: u8, half: u8, i: u8| {
            let half = machine.register(32 + 2 * register + half);
            (narrow, low(size, half >> (8 * size * i)))
        };
        // Above the operands are zeros, which are no NaN.
        let count = if vector.is_scalar() { 1 } else { 8 / size };
        for (half, i) in [0, 1]
            .into_iter()
            .flat_map(|h| (0..count).map(move |i| (h, i)))
        {
            if is_nan(&number(after, inst.rd, half, i)) {
                let operands = operands.iter();
                let operands = operands.map(|&register| number(before, register, half, i));
                self.count_nan(before, after, true, &operands.collect::<Vec<_>>());
            }
        }
    }

    fn of(&self, cases: impl Iterator<Item = Case>) -> Vec<(Case, usize)> {
        let count = |case| (case, self.0.get(&case).copied().unwrap_or(0));
        cases.map(count).collect()
    }

    /// The counts of the flags for each format, by instructions on lanes or by others.
    pub fn flags(&self, lanes: bool) -> Vec<(Case, usize)> {
        let formats = |flag| ["single", "double"].map(|of| Case::Flag { lanes, flag, of });
        self.of(FLAGS.into_iter().flat_map(|(flag, _)| formats(flag)))
    }

    /// The counts of what each instruction on lanes did: saturation, flags for floating point,
    /// and each result of a comparison.
    pub fn lanes(&self) -> Vec<(Case, usize)> {
        let cases = TABLE.iter().flat_map(|&Encoding { name, bits, op, .. }| {
            let saturates = matches!(op, Op::Vector(vector) if vector.saturates());
            let raises = matches!(op, Op::Vector(vector) if vector.depends_on_settings());
            let both = [true, false].into_iter();
            let saturated = both
                .clone()
                .map(move |sets| Case::Saturated { name, bits, sets })
                .filter(move |_| saturates);
            let raised = both
                .clone()
                .map(move |sets| Case::Raised { name, bits, sets })
                .filter(move |_| raises);
            let compared = both
                .map(move |ones| Case::Compared { name, bits, ones })
                .filter(move |_| is_comparison(op));
            saturated.chain(raised).chain(compared)
        });
        self.of(cases)
    }

    /// Those of the other cases with floating point, by instructions on lanes or by others.
    pub fn others(&self, lanes: bool) -> Vec<(Case, usize)> {
        let both = [(0, false), (0, true), (1, false), (1, true)].into_iter();
        let cases = (0..4).map(|rmode| Case::Inexact { lanes, rmode });
        let cases = cases.chain(both.clone().map(|(dn, signaling)| Case::Nan {
            lanes,
            dn,
            signaling,
        }));
        let cases = cases.chain(both.map(|(ahp, to)| Case::Half { lanes, ahp, to }));
        self.of(cases.chain([Case::Flushed { lanes }, Case::InvalidHalf { lanes }]))
    }
}

/// Whether a function of two numbers rounds.
fn rounds(f: Arithmetic) -> bool {
    !matches!(
        f,
        Arithmetic::Max | Arithmetic::Min | Arithmetic::MaxNum | Arithmetic::MinNum
    )
}

/// Whether an instruction on lanes rounds as RMode says.
fn lanes_use_rmode(vector: Vector) -> bool {
    match vector {
        Vector::OneNumber { f, .. } => match f {
            OfNumber::SquareRoot | OfNumber::Reciprocal | OfNumber::FromInteger { .. } => true,
            OfNumber::Round { rounding, .. } => rounding.is_none(),
            OfNumber::Sign(_)
            | OfNumber::ReciprocalSquareRoot
            | OfNumber::ReciprocalExponent
            | OfNumber::ToInteger { .. }
            | OfNumber::CompareZero(_) => false,
        },
        Vector::TwoNumbers {
            f: OfNumbers::Arithmetic(f),
            ..
        }
        | Vector::NumberPairs(f)
        | Vector::ReduceNumbers { f, .. } => rounds(f),
        Vector::MultiplyAddNumbers { .. } => true,
        Vector::NarrowNumbers { to_odd, .. } => !to_odd,
        _ => false,
    }
}

/// Whether an instruction rounds as RMode says.
fn uses_rmode(float: Float) -> bool {
    match float {
        Float::Arithmetic { f, .. } => rounds(f),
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
            Case::Raised { name, bits, .. } => {
                format!("  {name} {bits:#010x} raised {count} times and did not {other} times")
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
