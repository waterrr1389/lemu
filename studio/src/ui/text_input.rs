//! A one-line field for short values. Text is edited at its end, which is
//! enough for numbers and names; the platform's input methods are not used.

use gpui::{App, KeyDownEvent};
use lemu::Inspect;

#[derive(Default)]
pub struct TextInput {
    text: String,
    /// The next character replaces everything.
    selected: bool,
}

impl TextInput {
    pub fn selected(text: String) -> Self {
        Self {
            text,
            selected: true,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_selected(&self) -> bool {
        self.selected && !self.text.is_empty()
    }

    pub fn key(&mut self, event: &KeyDownEvent, cx: &App) {
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "backspace" if self.selected || modifiers.secondary(cx) || modifiers.alt => {
                self.text.clear();
            }
            "backspace" => {
                self.text.pop();
            }
            "a" if modifiers.secondary(cx) => {
                self.selected = true;
                return;
            }
            "v" if modifiers.secondary(cx) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.insert(text.lines().next().unwrap_or("").trim());
                }
            }
            _ if modifiers.secondary(cx) || modifiers.alt => return,
            _ => match &event.keystroke.key_char {
                Some(typed) if !typed.chars().any(char::is_control) => self.insert(typed),
                _ => {}
            },
        }
        self.selected = false;
    }

    fn insert(&mut self, text: &str) {
        if self.selected {
            self.text.clear();
        }
        self.text.push_str(text);
        self.selected = false;
    }
}

/// Accepts what people type: hexadecimal, signed or unsigned decimal.
pub fn parse_value(text: &str, bits: u32) -> Result<u64, String> {
    let text = text.trim().replace('_', "").to_lowercase();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.as_str()),
    };
    let magnitude = match digits.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => digits.parse(),
    }
    .map_err(|_| "Type a number such as 42, -1 or 0x2a.".to_string())?;
    let mask = u64::MAX >> (64 - bits);
    let fits = if negative {
        magnitude <= 1 << (bits - 1)
    } else {
        magnitude <= mask
    };
    if !fits {
        return Err(format!("The value does not fit in {bits} bits."));
    }
    Ok(if negative {
        magnitude.wrapping_neg() & mask
    } else {
        magnitude
    })
}

/// What [`parse_float`] understands as this value of a register of `C`.
pub fn float_text<C: Inspect>(value: u64) -> String {
    // Infinities look the same in both widths, and there are many NaNs.
    let text = C::float_text(value);
    match parse_float(&text) {
        Ok(same) if same == value => text,
        _ => format!("{value:#x}"),
    }
}

/// The contents of a floating point register: a decimal number for a double,
/// with the suffix `f` for a single, or the bits in hexadecimal.
pub fn parse_float(text: &str) -> Result<u64, String> {
    let text = text.trim();
    if text.starts_with("0x") {
        return parse_value(text, 64);
    }
    let bits = match text.strip_suffix('f').filter(|rest| !rest.ends_with("in")) {
        // Singles have ones above them.
        Some(single) => {
            let number = single.parse::<f32>().map(f32::to_bits);
            number.map(|bits| u64::from(bits) | 0xffff_ffff << 32)
        }
        None => text.parse::<f64>().map(f64::to_bits),
    };
    bits.map_err(|_| "Type a number such as 1.5, 1.5f or 0x3ff8000000000000.".into())
}

#[cfg(test)]
mod tests {
    use super::{float_text, parse_float, parse_value};
    use lemu::riscv::Machine;

    #[test]
    fn values_are_checked_against_the_location_width() {
        assert_eq!(parse_value("0x2A", 32), Ok(42));
        assert_eq!(parse_value(" -1 ", 32), Ok(0xffff_ffff));
        assert_eq!(parse_value("-1", 64), Ok(u64::MAX));
        assert_eq!(parse_value("-128", 8), Ok(0x80));
        assert_eq!(parse_value("0xffff_ffff", 32), Ok(0xffff_ffff));
        for (text, bits) in [("", 32), ("0x", 32), ("ten", 32), ("256", 8), ("-129", 8)] {
            assert!(parse_value(text, bits).is_err(), "{text}");
        }
    }

    #[test]
    fn a_floating_point_value_is_offered_so_that_it_stays_the_same() {
        let single = |number: f32| u64::from(number.to_bits()) | 0xffff_ffff << 32;
        for value in [
            0,
            1.5_f64.to_bits(),
            f64::NEG_INFINITY.to_bits(),
            f64::NAN.to_bits(),
            0x7ff0_0000_0000_0001,
            single(-0.1),
            single(f32::MIN_POSITIVE / 2.),
            single(f32::INFINITY),
            single(f32::NEG_INFINITY),
            single(f32::NAN),
            u64::MAX,
        ] {
            let text = float_text::<Machine>(value);
            assert_eq!(parse_float(&text), Ok(value), "{text}");
        }
        assert_eq!(float_text::<Machine>(single(1.5)), "1.5f");
    }

    #[test]
    fn floating_point_numbers_have_two_widths() {
        assert_eq!(parse_float("1.5"), Ok(1.5_f64.to_bits()));
        assert_eq!(parse_float(" -2 "), Ok((-2_f64).to_bits()));
        assert_eq!(parse_float("1.5f"), Ok(0xffff_ffff_3fc0_0000));
        assert_eq!(parse_float("1e3f"), Ok(0xffff_ffff_447a_0000));
        assert_eq!(parse_float("-inf"), Ok(f64::NEG_INFINITY.to_bits()));
        assert_eq!(parse_float("0x3f"), Ok(0x3f));
        for text in ["", "f", "one", "1.5.1", "0x1ffffffffffffffff"] {
            assert!(parse_float(text).is_err(), "{text}");
        }
    }
}
