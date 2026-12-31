//! Floating point against two judges: the arithmetic of the host, and Berkeley
//! TestFloat where it is installed.

use lemu::{
    float::{
        self, Flags, Format, HalfPrecision, Integer, NanResult, NanToInteger, Rounding, Rules,
        Subnormals, Tininess,
    },
    riscv::FLOAT_RULES,
};
use std::{
    cmp::Ordering,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
};

const FORMATS: [(&str, Format); 2] = [("f32", Format::Single), ("f64", Format::Double)];
const ROUNDINGS: [(&str, Rounding); 5] = [
    ("-rnear_even", Rounding::NearestEven),
    ("-rminMag", Rounding::TowardZero),
    ("-rmin", Rounding::Down),
    ("-rmax", Rounding::Up),
    ("-rnear_maxMag", Rounding::NearestAway),
];
const INTEGERS: [(&str, Integer); 4] = [
    ("i32", Integer::I32),
    ("ui32", Integer::U32),
    ("i64", Integer::I64),
    ("ui64", Integer::U64),
];

type Function = Box<dyn Fn(Rounding, &[u64]) -> (u64, Flags) + Sync>;

/// Each function of TestFloat that has a counterpart, by its name there.
fn functions() -> Vec<(String, Function)> {
    let mut all: Vec<(String, Function)> = vec![];
    let mut push = |name: String, f: Function| all.push((name, f));
    for (name, x) in FORMATS {
        push(
            format!("{name}_add"),
            Box::new(move |r, v| float::add(FLOAT_RULES, x, r, v[0], v[1])),
        );
        push(
            format!("{name}_sub"),
            Box::new(move |r, v| float::subtract(FLOAT_RULES, x, r, v[0], v[1])),
        );
        push(
            format!("{name}_mul"),
            Box::new(move |r, v| float::multiply(FLOAT_RULES, x, r, v[0], v[1])),
        );
        push(
            format!("{name}_div"),
            Box::new(move |r, v| float::divide(FLOAT_RULES, x, r, v[0], v[1])),
        );
        push(
            format!("{name}_sqrt"),
            Box::new(move |r, v| float::square_root(FLOAT_RULES, x, r, v[0])),
        );
        push(
            format!("{name}_mulAdd"),
            Box::new(move |r, v| float::multiply_add(FLOAT_RULES, x, r, v[0], v[1], v[2])),
        );
        let compare = |f: fn(Rules, Format, u64, u64) -> (bool, Flags)| {
            Box::new(move |_: Rounding, v: &[u64]| {
                let (holds, flags) = f(FLOAT_RULES, x, v[0], v[1]);
                (u64::from(holds), flags)
            })
        };
        push(format!("{name}_eq"), compare(float::equal));
        push(format!("{name}_lt"), compare(float::less));
        push(format!("{name}_le"), compare(float::less_or_equal));
        for (other, to) in FORMATS.into_iter().filter(|f| f.1 != x) {
            push(
                format!("{name}_to_{other}"),
                Box::new(move |r, v| float::convert(FLOAT_RULES, x, to, r, v[0])),
            );
        }
        for (integer, i) in INTEGERS {
            let narrow = matches!(i, Integer::I32 | Integer::U32);
            push(
                format!("{integer}_to_{name}"),
                Box::new(move |r, v| float::from_integer(FLOAT_RULES, x, r, i, v[0])),
            );
            push(
                format!("{name}_to_{integer}"),
                Box::new(move |r, v| {
                    let (value, flags) = float::to_integer(FLOAT_RULES, x, r, i, v[0]);
                    assert!(!narrow || value >> 32 == 0, "{value:#x}");
                    (value, flags)
                }),
            );
        }
    }
    all
}

/// What to compare: a function by its name in TestFloat, in some roundings, which go
/// by their options, with a `testfloat_gen`.
struct Case<'a> {
    program: &'a str,
    name: &'a str,
    function: &'a Function,
    roundings: &'a [(&'a str, Rounding)],
    skip: Skip,
}

/// Whether a line, with these operands, is left out.
type Skip = fn(&str, &[u64]) -> bool;

/// Part `number`, counted from 1, of `count` consecutive parts of what TestFloat prints
/// for a function. The first parts have a line more if they cannot all be equal.
#[derive(Clone, Copy)]
struct Shard {
    number: u64,
    count: u64,
}

impl Shard {
    fn parse(text: &str) -> Option<Shard> {
        let (number, count) = text.split_once('/')?;
        let (number, count) = (number.parse().ok()?, count.parse().ok()?);
        (1..=count)
            .contains(&number)
            .then_some(Shard { number, count })
    }

    fn lines(self, all: u64) -> u64 {
        all / self.count + u64::from(self.number <= all % self.count)
    }
}

fn level() -> String {
    std::env::var("TESTFLOAT_LEVEL").unwrap_or("1".into())
}

/// Compares every line that the programs print, or those of the shard. Gives for each
/// case the number of lines, and how many of them were left out.
fn compare(tininess: &str, cases: &[Case], shard: Option<Shard>) -> Vec<(u64, u64)> {
    let level = level();
    let part = shard.map(|shard| format!("{}/{}", shard.number, shard.count));
    let part: Vec<&str> = part.iter().flat_map(|part| ["-shard", part]).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work: Vec<_> = cases
        .iter()
        .enumerate()
        .flat_map(|(i, case)| case.roundings.iter().map(move |r| (i, case, r)))
        .collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    std::thread::scope(|scope| {
        let check = || {
            let mut counts = vec![(0, 0); cases.len()];
            loop {
                let next = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((i, case, (option, rounding))) = work.get(next) else {
                    return counts;
                };
                let name = case.name;
                let mut child = Command::new(case.program)
                    .args(["-level", &level, tininess, "-exact", option])
                    .args(&part)
                    .arg(name)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let (lines, skipped) = &mut counts[*i];
                let before = *lines;
                let mut output = BufReader::with_capacity(1 << 16, child.stdout.take().unwrap());
                let mut line = vec![];
                while output.read_until(b'\n', &mut line).unwrap() != 0 {
                    let mut numbers = [0; 5];
                    let count = parse(&line, &mut numbers);
                    let text = || String::from_utf8_lossy(&line);
                    let [operands @ .., result, flags] = &numbers[..count] else {
                        panic!("{}", text());
                    };
                    *lines += 1;
                    if (case.skip)(name, operands) {
                        *skipped += 1;
                    } else {
                        let found = (case.function)(*rounding, operands);
                        let expected = (*result, Flags(*flags as u8));
                        assert_eq!(found, expected, "{name} {option}: {}", text());
                    }
                    line.clear();
                }
                let complete = child.wait().unwrap().success() && *lines > before;
                assert!(complete, "{name} {option}");
            }
        };
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(check)).collect();
        let mut all = vec![(0, 0); cases.len()];
        for thread in threads {
            for (all, (lines, skipped)) in all.iter_mut().zip(thread.join().unwrap()) {
                *all = (all.0 + lines, all.1 + skipped);
            }
        }
        all
    })
}

/// Reads the hexadecimal numbers of a line, and gives how many there are.
fn parse(line: &[u8], numbers: &mut [u64; 5]) -> usize {
    let mut count = 0;
    for number in line.trim_ascii_end().split(|&byte| byte == b' ') {
        assert!((1..=16).contains(&number.len()), "{line:?}");
        numbers[count] = number.iter().fold(0, |value, byte| {
            let digit = char::from(*byte).to_digit(16).expect("a digit");
            value << 4 | u64::from(digit)
        });
        count += 1;
    }
    count
}

/// Set `TESTFLOAT_GEN` to the absolute path of the program that
/// `float/build-testfloat.sh` builds, `testfloat_gen` with the rules of RISC-V,
/// and `TESTFLOAT_LEVEL` to 2 for its long run.
#[test]
#[ignore = "needs Berkeley TestFloat"]
fn results_and_flags_are_those_of_testfloat() {
    let program = std::env::var("TESTFLOAT_GEN").expect("TESTFLOAT_GEN names the program");
    let functions = functions();
    let cases: Vec<Case> = functions
        .iter()
        .map(|(name, function)| Case {
            program: &program,
            name,
            function,
            roundings: &ROUNDINGS,
            skip: |_, _| false,
        })
        .collect();
    let counts = compare("-tininessafter", &cases, None);
    let count: u64 = counts.iter().map(|c| c.0).sum();
    println!("{count} cases of {} functions", functions.len());
}

/// The rules of Arm that SoftFloat has as well: a NaN is propagated, or is the default
/// one. The variable names the program with the same choice.
const ARM: [(&str, NanResult); 2] = [
    ("TESTFLOAT_GEN_ARM", NanResult::Propagated),
    ("TESTFLOAT_GEN_ARM_DN", NanResult::Canonical),
];

fn arm(nan_result: NanResult) -> Rules {
    Rules {
        nan_result,
        tininess: Tininess::BeforeRounding,
        nan_to_integer: NanToInteger::Zero,
        subnormals: Subnormals::Kept,
        half: HalfPrecision::Ieee,
    }
}

const TO_ODD: [(&str, Rounding); 5] = {
    let mut roundings = ROUNDINGS;
    roundings[4] = ("-rodd", Rounding::Odd);
    roundings
};

/// The functions of TestFloat that instructions of Arm have, but for `mulAdd`, with
/// the number of roundings that they have, in the order of [`ROUNDINGS`]. The last of
/// five is to odd for the one function that has that, by [`TO_ODD`].
fn functions_for_arm(rules: Rules) -> Vec<(String, usize, Function)> {
    let mut all: Vec<(String, usize, Function)> = vec![];
    for (name, x) in FORMATS {
        let mut push = |f: String, roundings, function| all.push((f, roundings, function));
        type Two = fn(Rules, Format, Rounding, u64, u64) -> (u64, Flags);
        for (f, function) in [
            ("add", float::add as Two),
            ("sub", float::subtract),
            ("mul", float::multiply),
            ("div", float::divide),
        ] {
            push(
                format!("{name}_{f}"),
                4,
                Box::new(move |r, v| function(rules, x, r, v[0], v[1])),
            );
        }
        push(
            format!("{name}_sqrt"),
            4,
            Box::new(move |r, v| float::square_root(rules, x, r, v[0])),
        );
        push(
            format!("{name}_roundToInt"),
            5,
            Box::new(move |r, v| float::round_to_integral(rules, x, r, v[0])),
        );
        type Compare = fn(Rules, Format, u64, u64) -> (Option<Ordering>, Flags);
        type Holds = fn(Ordering) -> bool;
        let (quiet, signaling) = (float::compare_quiet as Compare, float::compare_signaling);
        for (f, compare, holds) in [
            ("eq", quiet, Ordering::is_eq as Holds),
            ("lt_quiet", quiet, Ordering::is_lt),
            ("le_quiet", quiet, Ordering::is_le),
            ("eq_signaling", signaling, Ordering::is_eq),
            ("lt", signaling, Ordering::is_lt),
            ("le", signaling, Ordering::is_le),
        ] {
            let function = move |_: Rounding, v: &[u64]| {
                let (order, flags) = compare(rules, x, v[0], v[1]);
                (order.is_some_and(holds).into(), flags)
            };
            push(format!("{name}_{f}"), 1, Box::new(function));
        }
        for (integer, i) in INTEGERS {
            push(
                format!("{name}_to_{integer}"),
                5,
                Box::new(move |r, v| float::to_integer(rules, x, r, i, v[0])),
            );
            push(
                format!("{integer}_to_{name}"),
                4,
                Box::new(move |r, v| float::from_integer(rules, x, r, i, v[0])),
            );
        }
    }
    let formats = [("f16", Format::Half), FORMATS[0], FORMATS[1]];
    for (name, from) in formats {
        for (other, to) in formats.into_iter().filter(|f| f.1 != from) {
            // Only an instruction from a double to a single rounds to odd.
            let odd = usize::from((from, to) == (Format::Double, Format::Single));
            let function = move |r, v: &[u64]| float::convert(rules, from, to, r, v[0]);
            all.push((format!("{name}_to_{other}"), 4 + odd, Box::new(function)));
        }
    }
    all
}

/// Set `TESTFLOAT_GEN_ARM` and `TESTFLOAT_GEN_ARM_DN` to the absolute paths of the
/// programs with the rules `ARM-VFPv2` and `ARM-VFPv2-defaultNaN`, which
/// `float/build-testfloat.sh` builds as well. `TESTFLOAT_LEVEL` is as above.
#[test]
#[ignore = "needs Berkeley TestFloat"]
fn results_and_flags_are_those_of_testfloat_for_arm() {
    let sets = ARM.map(|(variable, nan_result)| {
        let program = std::env::var(variable).expect(variable);
        (program, functions_for_arm(arm(nan_result)))
    });
    let cases: Vec<Case> = sets
        .iter()
        .flat_map(|(program, functions)| {
            functions.iter().map(move |(name, roundings, function)| {
                let options = match &name[..] {
                    "f64_to_f32" => &TO_ODD,
                    _ => &ROUNDINGS,
                };
                Case {
                    program,
                    name,
                    function,
                    roundings: &options[..*roundings],
                    skip: |_, _| false,
                }
            })
        })
        .collect();
    let counts = compare("-tininessbefore", &cases, None);
    let count: u64 = counts.iter().map(|c| c.0).sum();
    println!("{count} cases of {} functions", sets[0].1.len());
}

/// Whether SoftFloat takes the NaN of a factor where Arm takes that of the addend:
/// both are quiet, and no operand is a signaling one.
fn takes_a_factor(name: &str, operands: &[u64]) -> bool {
    let format = FORMATS.iter().find(|f| name.starts_with(f.0)).unwrap().1;
    let quiet_bit = format.nan() & !(format.nan() << 1);
    let is_signaling = |&bits: &u64| format.is_nan(bits) && bits & quiet_bit == 0;
    let [a, b, c] = operands.try_into().unwrap();
    format.is_nan(c) && (format.is_nan(a) || format.is_nan(b)) && !operands.iter().any(is_signaling)
}

/// With the variables of the test above. `TESTFLOAT_ROUNDING` is an option of
/// TestFloat, such as `-rmin`, to run only that mode: at level 2, one takes days.
/// `TESTFLOAT_SHARD` is `K/N`, from `1/N` to `N/N`, to compare only the Kth of N parts
/// of the lines of each function; together the parts are all lines.
#[test]
#[ignore = "needs Berkeley TestFloat"]
fn fused_results_and_flags_are_those_of_testfloat_for_arm() {
    let only = std::env::var("TESTFLOAT_ROUNDING").ok();
    let roundings: Vec<_> = ROUNDINGS[..4]
        .iter()
        .copied()
        .filter(|(option, _)| only.as_ref().is_none_or(|only| only == option))
        .collect();
    assert!(!roundings.is_empty(), "{only:?} is no mode of Arm");
    let shard = std::env::var("TESTFLOAT_SHARD").ok().map(|text| {
        Shard::parse(&text)
            .unwrap_or_else(|| panic!("TESTFLOAT_SHARD is {text:?}, not K/N with K from 1 to N"))
    });
    let sets = ARM.map(|(variable, nan_result)| {
        let program = std::env::var(variable).expect(variable);
        let rules = arm(nan_result);
        let functions = FORMATS.map(|(name, x)| {
            let function = move |r, v: &[u64]| float::multiply_add(rules, x, r, v[0], v[1], v[2]);
            (format!("{name}_mulAdd"), Box::new(function) as Function)
        });
        // With the default NaN there is nothing to choose.
        let skip: Skip = match nan_result {
            NanResult::Propagated => takes_a_factor,
            NanResult::Canonical => |_, _| false,
        };
        (program, functions, skip)
    });
    let cases: Vec<Case> = sets
        .iter()
        .flat_map(|(program, functions, skip)| {
            functions.iter().map(|(name, function)| Case {
                program,
                name,
                function,
                roundings: &roundings,
                skip: *skip,
            })
        })
        .collect();
    let counts = compare("-tininessbefore", &cases, shard);
    let sum = |counts: &[(u64, u64)]| {
        let counts = counts.iter();
        counts.fold((0, 0), |all, some| (all.0 + some.0, all.1 + some.1))
    };
    // TestFloat takes each operand from 22 exponents with 4 fractions, or with 88 or 204
    // at level 2, and adds random cases: 8 to each of these at level 1, 1 at level 2.
    let all = match &level()[..] {
        "1" => [9 * 88u64.pow(3); 2],
        _ => [88, 204].map(|fractions| 2 * (22u64 * fractions).pow(3)),
    };
    for ((lines, _), all) in counts.iter().zip(all.into_iter().cycle()) {
        let expected = shard.map_or(all, |shard| shard.lines(all));
        assert_eq!(*lines, expected * roundings.len() as u64, "lines");
    }
    let (propagated, default) = counts.split_at(FORMATS.len());
    // A small shard may have no such line.
    let some = shard.is_some() || sum(propagated).1 > 0;
    assert!(some, "SoftFloat has the same rule now");
    assert_eq!(sum(default).1, 0, "lines skipped");
    let (count, skipped) = sum(&counts);
    println!("{count} cases of 2 functions, {skipped} lines skipped");
}

/// A small generator, so that every failure can be repeated.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    /// Numbers of all kinds, often close to a limit or to `other`.
    fn number(&mut self, format: Format, other: u64) -> u64 {
        let (bits, fraction) = match format {
            Format::Half => (16, 10),
            Format::Single => (32, 23),
            Format::Double => (64, 52),
        };
        let all = u64::MAX >> (64 - bits);
        let special = format.nan() >> fraction;
        let field = match self.next() % 8 {
            0 => 0,
            1 => 1 + self.next() % 3,
            2 => special,
            3 => special - 1 - self.next() % 3,
            4 | 5 => {
                let near = (other >> fraction & special) + self.next() % 5;
                near.saturating_sub(2).min(special)
            }
            _ => self.next() % special,
        };
        let low = u64::MAX >> (64 - fraction);
        let digits = match self.next() % 5 {
            0 => 0,
            1 => low,
            2 => 1 << (self.next() % fraction),
            3 => low ^ (low >> (self.next() % fraction)),
            _ => self.next() & low,
        };
        (self.next() << (bits - 1) | field << fraction | digits) & all
    }
}

/// The host rounds to the nearest even one, and says nothing about flags.
#[test]
fn results_are_those_of_the_host() {
    fn single(f: impl Fn(f32, f32, f32) -> f32) -> impl Fn([u64; 3]) -> u64 {
        move |[a, b, c]| {
            let [a, b, c] = [a, b, c].map(|x| f32::from_bits(x as u32));
            let result = f(a, b, c);
            let bits = u64::from(result.to_bits());
            if result.is_nan() {
                Format::Single.nan()
            } else {
                bits
            }
        }
    }
    fn double(f: impl Fn(f64, f64, f64) -> f64) -> impl Fn([u64; 3]) -> u64 {
        move |numbers| {
            let [a, b, c] = numbers.map(f64::from_bits);
            let result = f(a, b, c);
            if result.is_nan() {
                Format::Double.nan()
            } else {
                result.to_bits()
            }
        }
    }
    let functions = functions();
    let check = |name: &str, host: &dyn Fn([u64; 3]) -> u64| {
        let format = FORMATS.iter().find(|f| name.starts_with(f.0)).unwrap().1;
        let function = &functions.iter().find(|f| f.0 == name).unwrap().1;
        let mut random = Random(7);
        for _ in 0..100_000 {
            let a = random.number(format, 0);
            let b = random.number(format, a);
            let c = random.number(format, b);
            let found = function(Rounding::NearestEven, &[a, b, c]).0;
            assert_eq!(found, host([a, b, c]), "{name} {a:#x} {b:#x} {c:#x}");
        }
    };
    check("f32_add", &single(|a, b, _| a + b));
    check("f64_add", &double(|a, b, _| a + b));
    check("f32_sub", &single(|a, b, _| a - b));
    check("f64_sub", &double(|a, b, _| a - b));
    check("f32_mul", &single(|a, b, _| a * b));
    check("f64_mul", &double(|a, b, _| a * b));
    check("f32_div", &single(|a, b, _| a / b));
    check("f64_div", &double(|a, b, _| a / b));
    check("f32_sqrt", &single(|a, _, _| a.sqrt()));
    check("f64_sqrt", &double(|a, _, _| a.sqrt()));
    check("f32_mulAdd", &single(f32::mul_add));
    check("f64_mulAdd", &double(f64::mul_add));
    check("f32_to_f64", &|[a, ..]| {
        let wide = f64::from(f32::from_bits(a as u32));
        if wide.is_nan() {
            Format::Double.nan()
        } else {
            wide.to_bits()
        }
    });
    check("f64_to_f32", &|[a, ..]| {
        let narrow = f64::from_bits(a) as f32;
        let bits = u64::from(narrow.to_bits());
        if narrow.is_nan() {
            Format::Single.nan()
        } else {
            bits
        }
    });
    for ((name, format), (integer, i)) in FORMATS.into_iter().flat_map(|f| INTEGERS.map(|i| (f, i)))
    {
        let mut random = Random(9);
        for _ in 0..50_000 {
            let bits = random.next() >> (random.next() % 64);
            let expected = match (format, i) {
                (Format::Half, _) => unreachable!("not among the formats here"),
                (Format::Single, Integer::I32) => (bits as i32 as f32).to_bits().into(),
                (Format::Single, Integer::U32) => (bits as u32 as f32).to_bits().into(),
                (Format::Single, Integer::I64) => (bits as i64 as f32).to_bits().into(),
                (Format::Single, Integer::U64) => (bits as f32).to_bits().into(),
                (Format::Double, Integer::I32) => f64::from(bits as i32).to_bits(),
                (Format::Double, Integer::U32) => f64::from(bits as u32).to_bits(),
                (Format::Double, Integer::I64) => (bits as i64 as f64).to_bits(),
                (Format::Double, Integer::U64) => (bits as f64).to_bits(),
            };
            let found = float::from_integer(FLOAT_RULES, format, Rounding::NearestEven, i, bits).0;
            assert_eq!(found, expected, "{integer} {bits:#x} to {name}");
        }
    }
}

const ONE: u64 = 0x3f80_0000;
const INFINITY: u64 = 0x7f80_0000;
const SIGNALING: u64 = 0x7f80_0001;
const NEGATIVE: u64 = 0x8000_0000;

#[test]
fn flags_tell_what_was_lost() {
    use Rounding::{Down, NearestAway, NearestEven, TowardZero, Up};
    const S: Format = Format::Single;
    let both = |a: Flags, b: Flags| Flags(a.0 | b.0);
    let overflow = both(Flags::OVERFLOW, Flags::INEXACT);
    let underflow = both(Flags::UNDERFLOW, Flags::INEXACT);
    let largest = INFINITY - 1;
    for (rounding, positive, negative) in [
        (NearestEven, INFINITY, INFINITY),
        (NearestAway, INFINITY, INFINITY),
        (TowardZero, largest, largest),
        (Down, largest, INFINITY),
        (Up, INFINITY, largest),
    ] {
        let double = |a| float::add(FLOAT_RULES, S, rounding, a, a);
        assert_eq!(double(largest), (positive, overflow));
        assert_eq!(double(largest | NEGATIVE), (negative | NEGATIVE, overflow));
    }
    // Half of the smallest number, and half of the smallest normal one, which
    // is small as well but exact.
    let half = 0x3f00_0000;
    assert_eq!(
        float::multiply(FLOAT_RULES, S, NearestEven, 1, half),
        (0, underflow)
    );
    assert_eq!(float::multiply(FLOAT_RULES, S, Up, 1, half), (1, underflow));
    assert_eq!(
        float::multiply(FLOAT_RULES, S, NearestEven, 0x0080_0000, half),
        (0x0040_0000, Flags::NONE)
    );
    // Both round up to the smallest normal number. Only the first needs a bit
    // more than there is below it; the second is so close that it would round
    // up even if smaller exponents existed, so it is not tiny.
    let product = float::multiply(FLOAT_RULES, S, NearestEven, 0x00ff_ffff, half);
    assert_eq!(product, (0x0080_0000, underflow));
    let close = float::multiply_add(
        FLOAT_RULES,
        S,
        NearestEven,
        1 | NEGATIVE,
        0x3080_0000,
        0x0080_0000,
    );
    assert_eq!(close, (0x0080_0000, Flags::INEXACT));
    let fused = float::multiply_add(FLOAT_RULES, S, NearestEven, 1, 0x3e80_0000, 0x007f_ffff);
    assert_eq!(fused, (0x007f_ffff, underflow));

    assert_eq!(
        float::divide(FLOAT_RULES, S, Down, ONE, 0),
        (INFINITY, Flags::DIVIDE_BY_ZERO)
    );
    assert_eq!(
        float::divide(FLOAT_RULES, S, Down, 0, 0),
        (S.nan(), Flags::INVALID)
    );
    let undefined = float::multiply_add(FLOAT_RULES, S, Down, INFINITY, 0, S.nan());
    assert_eq!(undefined, (S.nan(), Flags::INVALID));
    assert_eq!(
        float::subtract(FLOAT_RULES, S, Down, ONE, ONE),
        (NEGATIVE, Flags::NONE)
    );
    assert_eq!(
        float::subtract(FLOAT_RULES, S, Up, ONE, ONE),
        (0, Flags::NONE)
    );
}

#[test]
fn the_smaller_and_the_larger_number_are_found() {
    const S: Format = Format::Single;
    let nan = S.nan();
    for (a, b, small, large, flags) in [
        (0, NEGATIVE, NEGATIVE, 0, Flags::NONE),
        (NEGATIVE, 0, NEGATIVE, 0, Flags::NONE),
        (ONE, ONE | NEGATIVE, ONE | NEGATIVE, ONE, Flags::NONE),
        (ONE, nan, ONE, ONE, Flags::NONE),
        (SIGNALING, ONE, ONE, ONE, Flags::INVALID),
        (nan, nan | NEGATIVE, nan, nan, Flags::NONE),
        (SIGNALING, nan, nan, nan, Flags::INVALID),
        (INFINITY | NEGATIVE, 1, INFINITY | NEGATIVE, 1, Flags::NONE),
    ] {
        assert_eq!(float::minimum(FLOAT_RULES, S, a, b), (small, flags));
        assert_eq!(float::maximum(FLOAT_RULES, S, a, b), (large, flags));
    }
}

#[test]
fn an_integer_of_32_bits_has_zeros_above_it() {
    for (integer, number, expected) in [
        (Integer::I32, -2.0f64, 0xffff_fffe),
        (Integer::U32, 3e9, 0xb2d0_5e00),
    ] {
        let found = float::to_integer(
            FLOAT_RULES,
            Format::Double,
            Rounding::NearestEven,
            integer,
            number.to_bits(),
        );
        assert_eq!(found, (expected, Flags::NONE), "{number}");
    }
}
