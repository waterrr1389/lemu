//! Numbers as people write them on a command line.

/// A count or size such as `5000`, `0x100`, `64K` or `2G`. Letters multiply by
/// powers of `unit`.
fn scaled(text: &str, unit: u64) -> Result<u64, String> {
    let (digits, factor) = match text.char_indices().next_back() {
        Some((at, letter)) if !text.starts_with("0x") => match letter.to_ascii_uppercase() {
            'K' => (&text[..at], Some(unit)),
            'M' => (&text[..at], unit.checked_pow(2)),
            'G' => (&text[..at], unit.checked_pow(3)),
            'T' => (&text[..at], unit.checked_pow(4)),
            _ => (text, Some(1)),
        },
        _ => (text, Some(1)),
    };
    let digits = digits.replace('_', "");
    let number = match digits.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => digits.parse(),
    };
    let number = number.map_err(|_| "expected a number such as 5000, 0x100, 64K or 2G")?;
    factor
        .and_then(|factor| number.checked_mul(factor))
        .ok_or_else(|| "the number is too large".into())
}

/// A number of steps: `2M` is two million.
pub fn count(text: &str) -> Result<u64, String> {
    scaled(text, 1000)
}

/// A size in bytes: `2M` is two mebibytes.
pub fn size(text: &str) -> Result<u64, String> {
    scaled(text, 1024)
}

/// What is added to addresses, perhaps negative: `0x2aaaaaa000`, `-0x1000`.
pub fn offset(text: &str) -> Result<u64, String> {
    match text.strip_prefix('-') {
        Some(size) => scaled(size, 1024).map(u64::wrapping_neg),
        None => scaled(text, 1024),
    }
}

/// The contents of a floating point register for a decimal number: a double, or
/// with the suffix `f` a single, which has ones above it.
pub fn float(text: &str) -> Option<u64> {
    let mut text = text.trim().to_ascii_lowercase();
    // Within digits it separates them, and elsewhere it belongs to a name.
    let unsigned = text.trim_start_matches(['+', '-']);
    if unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        text = text.replace('_', "");
    }
    // `inf` and `nan` end in no digit, but `0xf` does not begin a number.
    if text.starts_with("0x") || text.starts_with("0b") {
        return None;
    }
    let single = text.strip_suffix('f').filter(|rest| !rest.ends_with("in"));
    match single {
        Some(single) => {
            let number: f32 = single.parse().ok()?;
            Some(u64::from(number.to_bits()) | 0xffff_ffff << 32)
        }
        None => Some(text.parse::<f64>().ok()?.to_bits()),
    }
}

/// Digits in groups of three.
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_point_numbers_are_told_from_expressions() {
        assert_eq!(float("1.5"), Some(1.5_f64.to_bits()));
        assert_eq!(float("-2"), Some((-2_f64).to_bits()));
        assert_eq!(float("1.5f"), Some(0xffff_ffff_3fc0_0000));
        assert_eq!(float("inf"), Some(f64::INFINITY.to_bits()));
        assert_eq!(float("-inf"), Some(f64::NEG_INFINITY.to_bits()));
        assert_eq!(float("inff"), Some(0xffff_ffff_7f80_0000));
        assert_eq!(float("1_000"), Some(1000_f64.to_bits()));
        assert_eq!(float("-Inf"), Some(f64::NEG_INFINITY.to_bits()));
        assert_eq!(float("-1_0.5f"), Some(0xffff_ffff_c128_0000));
        // The last two are names that programs have.
        for expression in ["0x3f", "a0", "fa0", "1 + 1", "", "f", "_1", "__infinity"] {
            assert_eq!(float(expression), None, "{expression}");
        }
    }

    #[test]
    fn numbers_are_read_as_written() {
        assert_eq!(count("5_000"), Ok(5000));
        assert_eq!(count("2M"), Ok(2_000_000));
        assert_eq!(size("2m"), Ok(2 << 20));
        assert_eq!(size("0x1c"), Ok(0x1c));
        assert_eq!(offset("-0x1000"), Ok(0xffff_ffff_ffff_f000));
        for wrong in ["", "M", "-1", "1.5M", "0x", "20000000T"] {
            assert!(count(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn long_numbers_are_grouped() {
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
