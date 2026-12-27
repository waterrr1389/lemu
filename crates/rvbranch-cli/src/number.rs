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
