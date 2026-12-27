//! From the keys of a window to those of a machine.

use rvbranch::riscv::nemu::key_code;

/// The machine's code for a key that the window calls `key`.
pub fn machine_key(key: &str) -> Option<u8> {
    key_code(match key {
        "enter" => "RETURN",
        "-" => "MINUS",
        "=" => "EQUALS",
        "`" => "GRAVE",
        "[" => "LEFTBRACKET",
        "]" => "RIGHTBRACKET",
        "\\" => "BACKSLASH",
        ";" => "SEMICOLON",
        "'" => "APOSTROPHE",
        "," => "COMMA",
        "." => "PERIOD",
        "/" => "SLASH",
        "shift" => "LSHIFT",
        "control" => "LCTRL",
        "alt" => "LALT",
        other => other,
    })
}

/// Bytes a terminal sends for a key. `typed` is the character it stands for.
pub fn terminal_bytes(key: &str, typed: Option<&str>, control: bool) -> Vec<u8> {
    if control {
        return match key.as_bytes() {
            [letter @ b'a'..=b'z'] => vec![letter - b'a' + 1],
            [b'['] => vec![0x1b],
            _ => vec![],
        };
    }
    match key {
        "enter" => b"\n".into(),
        "backspace" => vec![0x7f],
        "tab" => b"\t".into(),
        "escape" => vec![0x1b],
        "up" => b"\x1b[A".into(),
        "down" => b"\x1b[B".into(),
        "right" => b"\x1b[C".into(),
        "left" => b"\x1b[D".into(),
        "home" => b"\x1b[H".into(),
        "end" => b"\x1b[F".into(),
        "delete" => b"\x1b[3~".into(),
        _ => typed.unwrap_or_default().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ordinary_key_exists_on_the_machine() {
        let named = [
            "a",
            "z",
            "0",
            "9",
            "f1",
            "f12",
            "enter",
            "space",
            "escape",
            "backspace",
            "tab",
            "up",
            "down",
            "left",
            "right",
            "home",
            "end",
            "pageup",
            "pagedown",
            "insert",
            "delete",
            "-",
            "=",
            "`",
            "[",
            "]",
            "\\",
            ";",
            "'",
            ",",
            ".",
            "/",
            "shift",
            "control",
            "alt",
        ];
        for key in named {
            assert!(machine_key(key).is_some(), "{key}");
        }
    }

    #[test]
    fn typing_gives_what_a_terminal_would_send() {
        assert_eq!(terminal_bytes("a", Some("A"), false), b"A");
        assert_eq!(terminal_bytes("e", Some("é"), false), "é".as_bytes());
        assert_eq!(terminal_bytes("c", None, true), [3]);
        assert_eq!(terminal_bytes("enter", Some("\n"), false), b"\n");
        assert_eq!(terminal_bytes("f5", None, false), b"");
    }
}
