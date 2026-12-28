//! As much JSON as the page needs to be told something.

use std::fmt::{Display, Write};

/// Builds an object or an array from values that are JSON already.
pub struct Json(String);

impl Json {
    pub fn object() -> Self {
        Self("{".into())
    }

    fn separate(&mut self) {
        if !self.0.ends_with('{') {
            self.0.push(',');
        }
    }

    /// Adds a member whose text is JSON: a number, a boolean, `null`, or what
    /// one of the functions here returned.
    pub fn raw(mut self, name: &str, value: impl Display) -> Self {
        self.separate();
        let _ = write!(self.0, "\"{name}\":{value}");
        self
    }

    pub fn text(self, name: &str, value: &str) -> Self {
        let value = quote(value);
        self.raw(name, value)
    }

    /// Adds a text, or `null`.
    pub fn maybe(self, name: &str, value: Option<&str>) -> Self {
        match value {
            Some(value) => self.text(name, value),
            None => self.raw(name, "null"),
        }
    }

    /// Adds a number of 64 bits, which JSON readers would round, as a text in
    /// hexadecimal.
    pub fn hex(self, name: &str, value: u64) -> Self {
        self.raw(name, hex(value))
    }

    pub fn end(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

pub fn hex(value: u64) -> String {
    format!("\"{value:x}\"")
}

pub fn array(items: impl IntoIterator<Item = String>) -> String {
    let items: Vec<_> = items.into_iter().collect();
    format!("[{}]", items.join(","))
}

pub fn quote(text: &str) -> String {
    let mut quoted = String::from('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            c if c < ' ' => {
                let _ = write!(quoted, "\\u{:04x}", u32::from(c));
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}
