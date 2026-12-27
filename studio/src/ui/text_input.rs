//! A one-line field for short values. Text is edited at its end, which is
//! enough for numbers and names; the platform's input methods are not used.

use gpui::{App, KeyDownEvent};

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

#[cfg(test)]
mod tests {
    use super::parse_value;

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
}
