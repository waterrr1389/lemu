//! Instructions as the programs write them. What it does not know is `None`.

use lemu::aarch64::inst::{Op, TABLE};

/// Splits at commas that are not in brackets.
fn operands(text: &str) -> Vec<&str> {
    let mut depth = 0;
    let parts = text.split(|c: char| {
        depth += i32::from(c == '[') - i32::from(c == ']');
        c == ',' && depth == 0
    });
    parts
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// The number of a register, and whether all of its 64 bits are meant.
pub fn register(name: &str) -> Option<(u32, bool)> {
    let name = name.to_ascii_uppercase();
    let (kind, number) = name.split_at_checked(1)?;
    let wide = match kind {
        "X" => true,
        "W" => false,
        _ => return None,
    };
    let number = if number == "ZR" {
        31
    } else {
        number.parse().ok()?
    };
    (number < 32).then_some((number, wide))
}

pub fn number(text: &str) -> Option<i64> {
    let text = text.trim_start_matches('#');
    let (sign, digits) = match text.strip_prefix('-') {
        Some(digits) => (-1, digits),
        None => (1, text),
    };
    let value = match digits.to_ascii_lowercase().strip_prefix("0x") {
        Some(digits) => u64::from_str_radix(digits, 16).ok()?,
        None => digits.parse::<u64>().ok()?,
    };
    Some((value as i64).wrapping_mul(sign))
}

fn condition(name: &str) -> Option<u32> {
    let name = match name {
        "HS" => "CS",
        "LO" => "CC",
        name => name,
    };
    let all = [
        "EQ", "NE", "CS", "CC", "MI", "PL", "VS", "VC", "HI", "LS", "GE", "LT", "GT", "LE", "AL",
    ];
    all.iter()
        .position(|&other| other == name)
        .map(|at| at as u32)
}

/// N, immr and imms of a logical immediate, found by trying all of them.
fn mask(value: u64, wide: bool) -> Option<u32> {
    let size = if wide { 64 } else { 32 };
    let value = if wide {
        value
    } else {
        value << 32 | value & 0xffff_ffff
    };
    for period in [2u32, 4, 8, 16, 32, 64] {
        for ones in 1..period {
            let element = u64::MAX >> (64 - ones);
            for rotation in 0..period {
                let limit = u64::MAX >> (64 - period);
                let rotated = match rotation {
                    0 => element,
                    _ => (element >> rotation | element << (period - rotation)) & limit,
                };
                let repeated = (0..64 / period).fold(0, |all, i| all | rotated << (i * period));
                if period <= size && repeated == value {
                    let n = u32::from(period == 64);
                    let imms = (!(2 * period - 1) | (ones - 1)) & 0x3f;
                    return Some(n << 22 | rotation << 16 | imms << 10);
                }
            }
        }
    }
    None
}

/// `LSL #3` and the like: the kind and the amount.
fn shift(text: Option<&&str>) -> Option<(u32, u32)> {
    let Some(text) = text else {
        return Some((0, 0));
    };
    let (kind, amount) = text.split_once(' ').unwrap_or((text, "#0"));
    let kind = ["LSL", "LSR", "ASR", "ROR"]
        .iter()
        .position(|&k| k == kind)?;
    Some((kind as u32, number(amount.trim())? as u32))
}

/// `SXTW #2`: the option, and the amount.
fn extend(text: &str) -> Option<(u32, u32)> {
    let (kind, amount) = text.split_once(' ').unwrap_or((text, "#0"));
    let kinds = [
        "UXTB", "UXTH", "UXTW", "LSL", "SXTB", "SXTH", "SXTW", "SXTX",
    ];
    let kind = kinds.iter().position(|&other| other == kind)?;
    Some((kind as u32, number(amount.trim())? as u32))
}

/// The registers of a memory operand, its immediate, and what comes behind the bracket.
struct Address<'a> {
    base: u32,
    inner: Vec<&'a str>,
    before: bool,
    after: Option<i64>,
}

fn address<'a>(operands: &[&'a str]) -> Option<Address<'a>> {
    let (first, rest) = operands.split_first()?;
    let (inner, before) = match first.strip_suffix('!') {
        Some(inner) => (inner, true),
        None => (*first, false),
    };
    let inner = inner.strip_prefix('[')?.strip_suffix(']')?;
    let mut inner = self::operands(inner);
    let (base, true) = register(inner.remove(0))? else {
        return None;
    };
    let after = match rest {
        [] => None,
        [one] => Some(number(one)?),
        _ => return None,
    };
    Some(Address {
        base,
        inner,
        before,
        after,
    })
}

/// A load or store of one register.
fn access(name: &str, operands: &[&str]) -> Option<u32> {
    let (value, wide) = register(operands.first()?)?;
    let address = address(&operands[1..])?;
    let unscaled = name.contains("DUR") || name.contains("TUR");
    let kind = name.replacen("UR", "R", usize::from(unscaled));
    // The size, and which kind of load or store.
    let (size, op) = match (&*kind, wide) {
        ("LDR", _) => (2 + u32::from(wide), 1),
        ("STR", _) => (2 + u32::from(wide), 0),
        ("LDRB", false) => (0, 1),
        ("LDRH", false) => (1, 1),
        ("STRB", false) => (0, 0),
        ("STRH", false) => (1, 0),
        ("LDRSB", _) => (0, 3 - u32::from(wide)),
        ("LDRSH", _) => (1, 3 - u32::from(wide)),
        ("LDRSW", true) => (2, 2),
        _ => return None,
    };
    let raw = 0x3800_0000 | size << 30 | op << 22 | address.base << 5 | value;
    let near = |value: i64, mode: u32| {
        let small = (-256..256).contains(&value);
        small.then_some(raw | (value as u32 & 0x1ff) << 12 | mode << 10)
    };
    match (&address.inner[..], address.before, address.after) {
        ([], false, Some(value)) => near(value, 1),
        ([value], true, None) => near(number(value)?, 3),
        ([], false, None) if unscaled => near(0, 0),
        ([], false, None) => Some(raw | 1 << 24),
        ([value], false, None) if number(value).is_some() => {
            let value = number(value)?;
            let scaled = value >> size;
            if !unscaled && value >= 0 && scaled << size == value && scaled < 0x1000 {
                Some(raw | 1 << 24 | (scaled as u32) << 10)
            } else {
                near(value, 0)
            }
        }
        ([index, rest @ ..], false, None) => {
            let (index, _) = register(index)?;
            let (option, amount) = match rest {
                [] => (3, 0),
                [text] => extend(text)?,
                _ => return None,
            };
            let scaled = match amount {
                0 => 0,
                amount if amount == size => 1,
                _ => return None,
            };
            Some(raw | 1 << 21 | index << 16 | option << 13 | scaled << 12 | 2 << 10)
        }
        _ => None,
    }
}

fn pair(name: &str, operands: &[&str]) -> Option<u32> {
    let (first, wide) = register(operands.first()?)?;
    let (second, _) = register(operands.get(1)?)?;
    let address = address(operands.get(2..)?)?;
    let load = u32::from(name.starts_with('L'));
    let (kind, value) = match (&address.inner[..], address.before, address.after) {
        ([], false, None) => (2, 0),
        ([value], false, None) => (2, number(value)?),
        ([value], true, None) => (3, number(value)?),
        ([], false, Some(value)) => (1, value),
        _ => return None,
    };
    let kind = if name.contains("NP") { 0 } else { kind };
    let scale = 2 + u32::from(wide);
    let value = (value >> scale) as u32 & 0x7f;
    let registers = second << 10 | address.base << 5 | first;
    Some(0x2800_0000 | u32::from(wide) << 31 | kind << 23 | load << 22 | value << 15 | registers)
}

/// Exclusive, ordered and atomic instructions have a row of the table for each size,
/// and differ in the registers that they have.
fn atomic(name: &str, operands: &[&str]) -> Option<u32> {
    let (_, wide) = register(operands.first()?)?;
    let base = operands.last()?.strip_prefix('[')?.strip_suffix(']')?;
    let (base, true) = register(base.trim_end_matches(",#0"))? else {
        return None;
    };
    let registers = operands[..operands.len() - 1].iter();
    let registers: Option<Vec<_>> = registers.map(|name| register(name)).collect();
    let registers = registers?;
    // The status of an exclusive store has 32 bits, whatever is stored.
    let wide = registers.last().map_or(wide, |last| last.1);
    let at = |i: usize| registers[i].0;
    let (name, stores) = match name.strip_prefix("STADD") {
        Some(rest) => (format!("LDADD{rest}"), true),
        None => (name.to_string(), false),
    };
    let name = name.to_ascii_lowercase();
    let rows = TABLE.iter().filter(|row| row.name == name);
    for row in rows {
        let is_wide = |size: u8| size == 8;
        let (fits, fields) = match (row.op, registers.len()) {
            (
                Op::LoadExclusive {
                    size, pair: false, ..
                },
                1,
            )
            | (Op::LoadAcquire { size, .. }, 1)
            | (Op::StoreRelease { size, .. }, 1) => {
                (is_wide(size) == wide, 31 << 16 | 31 << 10 | at(0))
            }
            (
                Op::LoadExclusive {
                    size, pair: true, ..
                },
                2,
            ) => (is_wide(size) == wide, 31 << 16 | at(1) << 10 | at(0)),
            (
                Op::StoreExclusive {
                    size, pair: false, ..
                },
                2,
            ) => (is_wide(size) == wide, at(0) << 16 | 31 << 10 | at(1)),
            (
                Op::StoreExclusive {
                    size, pair: true, ..
                },
                3,
            ) => (is_wide(size) == wide, at(0) << 16 | at(2) << 10 | at(1)),
            (
                Op::CompareSwap {
                    size, pair: false, ..
                },
                2,
            ) => (is_wide(size) == wide, at(0) << 16 | at(1)),
            (
                Op::CompareSwap {
                    size, pair: true, ..
                },
                4,
            ) => (is_wide(size) == wide, at(0) << 16 | at(2)),
            (Op::Atomic { size, .. }, 1) if stores => (is_wide(size) == wide, at(0) << 16 | 31),
            (Op::Atomic { size, .. }, 2) => (is_wide(size) == wide, at(0) << 16 | at(1)),
            _ => continue,
        };
        if fits {
            return Some(row.bits | fields & !row.mask | base << 5);
        }
    }
    None
}

/// Arithmetic with two or three registers, or an immediate.
fn arithmetic(name: &str, operands: &[&str]) -> Option<u32> {
    let zero = |wide| if wide { "XZR" } else { "WZR" };
    let (target, wide) = register(operands.first()?)?;
    let sf = u32::from(wide) << 31;
    let first = operands.get(1).and_then(|name| register(name));
    // Those that are another one with the register that is always 0.
    match name {
        "CMP" | "CMN" | "TST" => {
            let full = match name {
                "CMP" => "SUBS",
                "CMN" => "ADDS",
                _ => "ANDS",
            };
            return arithmetic(full, &[&[zero(wide)], operands].concat());
        }
        "NEG" | "MVN" => {
            let full = if name == "NEG" { "SUB" } else { "ORN" };
            return arithmetic(full, &[&[operands[0], zero(wide)], &operands[1..]].concat());
        }
        "MOV" => {
            if first.is_some() {
                return arithmetic("ORR", &[operands[0], zero(wide), operands[1]]);
            }
            let value = number(operands.get(1)?)?;
            let value = if wide {
                value as u64
            } else {
                value as u32 as u64
            };
            let inverse = if wide {
                !value
            } else {
                u64::from(!value as u32)
            };
            for half in 0..if wide { 4 } else { 2 } {
                for (value, opcode) in [(value, 2), (inverse, 0)] {
                    if value & !(0xffff << (16 * half)) == 0 {
                        let part = (value >> (16 * half)) as u32;
                        let raw = 0x1280_0000 | sf | opcode << 29;
                        return Some(raw | half << 21 | part << 5 | target);
                    }
                }
            }
            return Some(0x3200_03e0 | sf | mask(value, wide)? | target);
        }
        "MOVZ" | "MOVK" | "MOVN" => {
            let opcode = ["MOVN", "", "MOVZ", "MOVK"]
                .iter()
                .position(|&n| n == name)?;
            let (_, amount) = shift(operands.get(2))?;
            let part = number(operands.get(1)?)? as u32;
            let raw = 0x1280_0000 | sf | (opcode as u32) << 29;
            return Some(raw | (amount / 16) << 21 | part << 5 | target);
        }
        _ => {}
    }
    let (first, _) = first?;
    let raw = sf | first << 5 | target;
    let sums = ["ADD", "ADDS", "SUB", "SUBS"];
    let logic = ["AND", "BIC", "ORR", "ORN", "EOR", "EON", "ANDS", "BICS"];
    if let Some(op) = sums.iter().position(|&other| other == name) {
        let opcode = |op: usize| (op as u32) << 29;
        let second = operands.get(2)?;
        if let Some((second, _)) = register(second) {
            if let Some((option, amount)) = operands.get(3).and_then(|text| extend(text))
                && option != 3
            {
                return Some(
                    raw | opcode(op) | 0x0b20_0000 | second << 16 | option << 13 | amount << 10,
                );
            }
            let (kind, amount) = shift(operands.get(3))?;
            return Some(raw | opcode(op) | 0x0b00_0000 | kind << 22 | second << 16 | amount << 10);
        }
        let (value, high) = match (number(second)?, operands.get(3)) {
            (value, Some(&"LSL #12")) => (value, 1),
            (value, None | Some(&"LSL #0")) => (value, 0),
            _ => return None,
        };
        // To add a negative number is to subtract.
        let op = if value < 0 { op ^ 2 } else { op };
        let part = u32::try_from(value.abs()).ok()?;
        (part < 0x1000).then_some(())?;
        return Some(raw | opcode(op) | 0x1100_0000 | high << 22 | part << 10);
    }
    if let Some(op) = logic.iter().position(|&other| other == name) {
        let (opcode, inverted) = (op as u32 / 2, op as u32 % 2);
        let raw = raw | opcode << 29;
        let second = operands.get(2)?;
        if let Some((second, _)) = register(second) {
            let (kind, amount) = shift(operands.get(3))?;
            let raw = raw | 0x0a00_0000 | inverted << 21 | kind << 22;
            return Some(raw | second << 16 | amount << 10);
        }
        let value = number(second)? as u64;
        return (inverted == 0).then_some(raw | 0x1200_0000 | mask(value, wide)?);
    }
    let n = u32::from(wide) << 22;
    let last = if wide { 63 } else { 31 };
    let third = |i: usize| {
        operands
            .get(i)
            .and_then(|text| number(text))
            .map(|v| v as u32)
    };
    let field = |opcode: u32, from: u32, to: u32| {
        Some(raw | 0x1300_0000 | opcode << 29 | n | (from & last) << 16 | (to & last) << 10)
    };
    let registers = || {
        let get = |i: usize| operands.get(i).and_then(|name| register(name)).map(|r| r.0);
        Some((get(2)?, get(3)))
    };
    match name {
        "UBFM" => field(2, third(2)?, third(3)?),
        "SBFM" => field(0, third(2)?, third(3)?),
        "LSR" => field(2, third(2)?, last),
        "ASR" => field(0, third(2)?, last),
        "LSL" => field(2, third(2)?.wrapping_neg(), last - third(2)?),
        "UXTB" => field(2, 0, 7),
        "UXTH" => field(2, 0, 15),
        "SXTW" => field(0, 0, 31),
        "RBIT" => Some(raw | 0x5ac0_0000),
        "REV16" => Some(raw | 0x5ac0_0400),
        "REV32" => Some(raw | 0x5ac0_0800),
        "REV" => Some(raw | 0x5ac0_0800 | u32::from(wide) << 10),
        "REV64" if wide => Some(raw | 0x5ac0_0c00),
        "MUL" | "MADD" | "MNEG" | "MSUB" | "SMULL" | "SMADDL" | "SMNEGL" | "SMSUBL" | "UMULL"
        | "UMADDL" | "UMNEGL" | "UMSUBL" => {
            let (second, last) = registers()?;
            let kind = match name.as_bytes() {
                [b'S', ..] => 1 << 21,
                [b'U', ..] => 5 << 21,
                _ => 0,
            };
            let minus = u32::from(name.contains("NEG") || name.contains("SUB")) << 15;
            let last = last.unwrap_or(31) << 10;
            Some(raw | 0x1b00_0000 | kind | second << 16 | minus | last)
        }
        _ => None,
    }
}

fn choice(name: &str, operands: &[&str]) -> Option<u32> {
    let (target, wide) = register(operands.first()?)?;
    let condition = condition(operands.last()?)?;
    let raw = 0x1a80_0000 | u32::from(wide) << 31 | target;
    let registers = |raw: u32, condition: u32| {
        let (first, second) = (register(operands.get(1)?)?.0, register(operands.get(2)?)?.0);
        Some(raw | second << 16 | condition << 12 | first << 5)
    };
    let zeros = 31 << 16 | (condition ^ 1) << 12 | 31 << 5;
    match name {
        "CSEL" => registers(raw, condition),
        "CSINC" => registers(raw | 1 << 10, condition),
        "CSINV" => registers(raw | 1 << 30, condition),
        "CSNEG" => registers(raw | 1 << 30 | 1 << 10, condition),
        "CSET" => Some(raw | 1 << 10 | zeros),
        "CSETM" => Some(raw | 1 << 30 | zeros),
        _ => None,
    }
}

fn barrier(kind: u32, domain: &str) -> Option<u32> {
    let all = [
        "", "OSHLD", "OSHST", "OSH", "", "NSHLD", "NSHST", "NSH", "", "ISHLD", "ISHST", "ISH", "",
        "LD", "ST", "SY",
    ];
    let domain = all.iter().position(|&other| other == domain)?;
    Some(kind | (domain as u32) << 8)
}

/// `distance` has the bytes from here to a label.
pub fn instruction(text: &str, distance: &dyn Fn(&str) -> Option<i64>) -> Option<u32> {
    let text = text.trim();
    let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let name = name.to_ascii_uppercase();
    // Labels keep their case.
    let all = operands(rest);
    let upper: Vec<String> = all.iter().map(|text| text.to_ascii_uppercase()).collect();
    let upper: Vec<&str> = upper.iter().map(|text| &**text).collect();
    let to = |bits: u32, at: u32| {
        let words = distance(all.last()?)? / 4;
        Some((words as u32 & ((1 << bits) - 1)) << at)
    };
    let tested = || {
        let (register, wide) = register(upper.first()?)?;
        Some(u32::from(wide) << 31 | register)
    };
    let jump = |raw: u32| Some(raw | register(upper.first()?)?.0 << 5);
    match &*name {
        "NOP" => Some(0xd503_201f),
        "ISB" => Some(0xd503_3fdf),
        "DMB" => barrier(0xd503_30bf, upper.first()?),
        "DSB" => barrier(0xd503_309f, upper.first()?),
        "B" => Some(0x1400_0000 | to(26, 0)?),
        "BL" => Some(0x9400_0000 | to(26, 0)?),
        "BR" => jump(0xd61f_0000),
        "BLR" => jump(0xd63f_0000),
        "RET" if upper.is_empty() => Some(0xd65f_03c0),
        "RET" => jump(0xd65f_0000),
        "CBZ" => Some(0x3400_0000 | tested()? | to(19, 5)?),
        "CBNZ" => Some(0x3500_0000 | tested()? | to(19, 5)?),
        "TBZ" | "TBNZ" => {
            let bit = number(upper.get(1)?)? as u32;
            let raw = 0x3600_0000 | u32::from(name == "TBNZ") << 24;
            Some(raw | bit >> 5 << 31 | (bit & 31) << 19 | to(14, 5)? | register(upper[0])?.0)
        }
        "ADR" => {
            let bytes = distance(all.last()?)? as u32;
            let (target, _) = register(upper.first()?)?;
            Some(0x1000_0000 | (bytes & 3) << 29 | (bytes >> 2 & 0x7_ffff) << 5 | target)
        }
        _ if name.starts_with("B.") => Some(0x5400_0000 | condition(&name[2..])? | to(19, 5)?),
        "LDP" | "STP" | "LDNP" | "STNP" => pair(&name, &upper),
        _ if name.starts_with("CS") => choice(&name, &upper),
        _ => access(&name, &upper)
            .or_else(|| atomic(&name, &upper))
            .or_else(|| arithmetic(&name, &upper)),
    }
}
