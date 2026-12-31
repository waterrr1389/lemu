//! Floating point against two judges: the arithmetic of the host, and Berkeley
//! TestFloat where it is installed.

use lemu::riscv::float::{self, Flags, Format, Integer, Rounding};
use std::{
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
            Box::new(move |r, v| float::add(x, r, v[0], v[1])),
        );
        push(
            format!("{name}_sub"),
            Box::new(move |r, v| float::subtract(x, r, v[0], v[1])),
        );
        push(
            format!("{name}_mul"),
            Box::new(move |r, v| float::multiply(x, r, v[0], v[1])),
        );
        push(
            format!("{name}_div"),
            Box::new(move |r, v| float::divide(x, r, v[0], v[1])),
        );
        push(
            format!("{name}_sqrt"),
            Box::new(move |r, v| float::square_root(x, r, v[0])),
        );
        push(
            format!("{name}_mulAdd"),
            Box::new(move |r, v| float::multiply_add(x, r, v[0], v[1], v[2])),
        );
        let compare = |f: fn(Format, u64, u64) -> (bool, Flags)| {
            Box::new(move |_: Rounding, v: &[u64]| {
                let (holds, flags) = f(x, v[0], v[1]);
                (u64::from(holds), flags)
            })
        };
        push(format!("{name}_eq"), compare(float::equal));
        push(format!("{name}_lt"), compare(float::less));
        push(format!("{name}_le"), compare(float::less_or_equal));
        for (other, to) in FORMATS.into_iter().filter(|f| f.1 != x) {
            push(
                format!("{name}_to_{other}"),
                Box::new(move |r, v| float::convert(x, to, r, v[0])),
            );
        }
        for (integer, i) in INTEGERS {
            // Registers have 32-bit integers sign-extended.
            let narrow = matches!(i, Integer::I32 | Integer::U32);
            push(
                format!("{integer}_to_{name}"),
                Box::new(move |r, v| float::from_integer(x, r, i, v[0])),
            );
            push(
                format!("{name}_to_{integer}"),
                Box::new(move |r, v| {
                    let (value, flags) = float::to_integer(x, r, i, v[0]);
                    if narrow {
                        assert_eq!(value, value as i32 as u64);
                    }
                    (if narrow { value & 0xffff_ffff } else { value }, flags)
                }),
            );
        }
    }
    all
}

/// Set `TESTFLOAT_GEN` to the absolute path of the program that
/// `float/build-testfloat.sh` builds, `testfloat_gen` with the rules of RISC-V,
/// and `TESTFLOAT_LEVEL` to 2 for its long run.
#[test]
#[ignore = "needs Berkeley TestFloat"]
fn results_and_flags_are_those_of_testfloat() {
    let program = std::env::var("TESTFLOAT_GEN").expect("TESTFLOAT_GEN names the program");
    let level = std::env::var("TESTFLOAT_LEVEL").unwrap_or("1".into());
    let functions = functions();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work: Vec<_> = functions
        .iter()
        .flat_map(|f| ROUNDINGS.map(|rounding| (f, rounding)))
        .collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    let count: u64 = std::thread::scope(|scope| {
        let check = || {
            let mut count = 0;
            loop {
                let next = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(((name, function), (option, rounding))) = work.get(next) else {
                    return count;
                };
                let mut child = Command::new(&program)
                    .args(["-level", &level, "-tininessafter", "-exact", option, name])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let mut cases = 0;
                for line in BufReader::new(child.stdout.take().unwrap()).lines() {
                    let line = line.unwrap();
                    let numbers = line.split(' ').map(|n| u64::from_str_radix(n, 16).unwrap());
                    let numbers: Vec<_> = numbers.collect();
                    let [operands @ .., result, flags] = &numbers[..] else {
                        panic!("{line}");
                    };
                    let found = function(*rounding, operands);
                    let expected = (*result, Flags(*flags as u8));
                    assert_eq!(found, expected, "{name} {option}: {line}");
                    cases += 1;
                }
                assert!(child.wait().unwrap().success() && cases > 0, "{name}");
                count += cases;
            }
        };
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(check)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    });
    println!("{count} cases of {} functions", functions.len());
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
                (Format::Single, Integer::I32) => (bits as i32 as f32).to_bits().into(),
                (Format::Single, Integer::U32) => (bits as u32 as f32).to_bits().into(),
                (Format::Single, Integer::I64) => (bits as i64 as f32).to_bits().into(),
                (Format::Single, Integer::U64) => (bits as f32).to_bits().into(),
                (Format::Double, Integer::I32) => f64::from(bits as i32).to_bits(),
                (Format::Double, Integer::U32) => f64::from(bits as u32).to_bits(),
                (Format::Double, Integer::I64) => (bits as i64 as f64).to_bits(),
                (Format::Double, Integer::U64) => (bits as f64).to_bits(),
            };
            let found = float::from_integer(format, Rounding::NearestEven, i, bits).0;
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
        let double = |a| float::add(S, rounding, a, a);
        assert_eq!(double(largest), (positive, overflow));
        assert_eq!(double(largest | NEGATIVE), (negative | NEGATIVE, overflow));
    }
    // Half of the smallest number, and half of the smallest normal one, which
    // is small as well but exact.
    let half = 0x3f00_0000;
    assert_eq!(float::multiply(S, NearestEven, 1, half), (0, underflow));
    assert_eq!(float::multiply(S, Up, 1, half), (1, underflow));
    assert_eq!(
        float::multiply(S, NearestEven, 0x0080_0000, half),
        (0x0040_0000, Flags::NONE)
    );
    // Both round up to the smallest normal number. Only the first needs a bit
    // more than there is below it; the second is so close that it would round
    // up even if smaller exponents existed, so it is not tiny.
    let product = float::multiply(S, NearestEven, 0x00ff_ffff, half);
    assert_eq!(product, (0x0080_0000, underflow));
    let close = float::multiply_add(S, NearestEven, 1 | NEGATIVE, 0x3080_0000, 0x0080_0000);
    assert_eq!(close, (0x0080_0000, Flags::INEXACT));
    let fused = float::multiply_add(S, NearestEven, 1, 0x3e80_0000, 0x007f_ffff);
    assert_eq!(fused, (0x007f_ffff, underflow));

    assert_eq!(
        float::divide(S, Down, ONE, 0),
        (INFINITY, Flags::DIVIDE_BY_ZERO)
    );
    assert_eq!(float::divide(S, Down, 0, 0), (S.nan(), Flags::INVALID));
    let undefined = float::multiply_add(S, Down, INFINITY, 0, S.nan());
    assert_eq!(undefined, (S.nan(), Flags::INVALID));
    assert_eq!(float::subtract(S, Down, ONE, ONE), (NEGATIVE, Flags::NONE));
    assert_eq!(float::subtract(S, Up, ONE, ONE), (0, Flags::NONE));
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
        assert_eq!(float::minimum(S, a, b), (small, flags));
        assert_eq!(float::maximum(S, a, b), (large, flags));
    }
}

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
            assert_eq!(float::classify(format, number), 1 << bit, "{number:#x}");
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
    for (register, text) in [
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
        assert_eq!(float::text(register), text);
    }
}
