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
