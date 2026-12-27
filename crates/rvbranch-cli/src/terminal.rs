//! The terminal as the console, keyboard and screen of a machine.

use rvbranch::{Screen, riscv::nemu::key_code};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

/// Becomes true when the user presses Ctrl+C or the process is asked to end.
pub fn interruption() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    for signal in [2, 15] {
        // Without a handler the signal ends the process, as it always does.
        let _ = signal_hook::flag::register(signal, flag.clone());
    }
    flag
}

/// The exit code of a process that was asked to end.
pub const ENDED: u8 = 128 + 15;

/// A request to end the process, for a program that is not to stop at once
/// everywhere: it would leave the terminal as the guest needs it.
#[derive(Default)]
pub struct Ending {
    asked: Arc<AtomicBool>,
    /// Whether the process may end at any moment.
    waiting: Arc<AtomicBool>,
}

impl Ending {
    pub fn new() -> Self {
        let ending = Self::default();
        let waiting = Arc::clone(&ending.waiting);
        // Without handlers the signal ends the process, as it always does.
        let _ = signal_hook::flag::register_conditional_shutdown(15, ENDED.into(), waiting);
        let _ = signal_hook::flag::register(15, Arc::clone(&ending.asked));
        ending
    }

    pub fn is_asked(&self) -> bool {
        self.asked.load(Relaxed)
    }

    /// Waits for something, during which the process may end.
    pub fn wait<T>(&self, wait: impl FnOnce() -> T) -> T {
        self.waiting.store(true, Relaxed);
        let result = wait();
        self.waiting.store(false, Relaxed);
        result
    }
}

/// While this exists, keys arrive as they are pressed and are not echoed:
/// the program in the machine decides what to do with them.
pub struct Raw {
    #[cfg(unix)]
    before: rustix::termios::Termios,
}

#[cfg(unix)]
impl Raw {
    /// `None` if standard input is not a terminal.
    pub fn enter() -> Option<Self> {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
        let before = tcgetattr(rustix::stdio::stdin()).ok()?;
        let mut raw = before.clone();
        raw.local_modes -= LocalModes::ECHO | LocalModes::ICANON;
        tcsetattr(rustix::stdio::stdin(), OptionalActions::Now, &raw).ok()?;
        Some(Self { before })
    }
}

#[cfg(not(unix))]
impl Raw {
    pub fn enter() -> Option<Self> {
        None
    }
}

#[cfg(unix)]
impl Drop for Raw {
    fn drop(&mut self) {
        use rustix::termios::{OptionalActions, tcsetattr};
        let _ = tcsetattr(rustix::stdio::stdin(), OptionalActions::Now, &self.before);
    }
}

pub enum Typed {
    Bytes(Vec<u8>),
    Nothing,
    /// No more will come.
    Closed,
}

/// What arrived on standard input, waiting at most `milliseconds` for it.
#[cfg(unix)]
pub fn typed(milliseconds: u32) -> Typed {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let stdin = rustix::stdio::stdin();
    let timeout = Timespec {
        tv_sec: (milliseconds / 1000).into(),
        tv_nsec: (milliseconds % 1000 * 1_000_000).into(),
    };
    match poll(&mut [PollFd::new(&stdin, PollFlags::IN)], Some(&timeout)) {
        Ok(0) | Err(_) => return Typed::Nothing,
        Ok(_) => {}
    }
    let mut buffer = [0; 4096];
    match rustix::io::read(stdin, &mut buffer) {
        Ok(0) => Typed::Closed,
        Ok(n) => Typed::Bytes(buffer[..n].to_vec()),
        Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => Typed::Nothing,
        Err(_) => Typed::Closed,
    }
}

/// Where a terminal cannot be polled, only redirected input is read.
#[cfg(not(unix))]
pub fn typed(_: u32) -> Typed {
    use std::io::Read;
    let mut bytes = vec![];
    if io::stdin().is_terminal() {
        return Typed::Closed;
    }
    match io::stdin().read_to_end(&mut bytes) {
        Ok(n) if n > 0 => Typed::Bytes(bytes),
        _ => Typed::Closed,
    }
}

#[cfg(unix)]
fn size() -> (usize, usize) {
    match rustix::termios::tcgetwinsize(rustix::stdio::stdout()) {
        Ok(size) if size.ws_col > 0 && size.ws_row > 0 => (size.ws_col.into(), size.ws_row.into()),
        _ => (80, 24),
    }
}

#[cfg(not(unix))]
fn size() -> (usize, usize) {
    (80, 24)
}

/// A key that went down or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub code: u8,
    /// Terminals that only report characters say nothing about releases.
    pub down: Option<bool>,
}

/// Splits what a terminal sent into keys.
pub fn keys(bytes: &[u8]) -> Vec<Key> {
    let mut keys = vec![];
    let mut rest = bytes;
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        let press = |name: &str| key_code(name).map(|code| Key { code, down: None });
        if first != 0x1b {
            keys.extend(character(u32::from(first)).and_then(press));
            continue;
        }
        let Some((b'[' | b'O', sequence)) = rest.split_first() else {
            keys.extend(press("ESCAPE"));
            continue;
        };
        let end = sequence.iter().position(|b| (0x40..=0x7e).contains(b));
        let Some(end) = end else {
            break;
        };
        rest = &sequence[end + 1..];
        // Numbers are separated by `;`, their variants by `:`. The variant of
        // the second one tells whether the key was pressed, held or released.
        let text = std::str::from_utf8(&sequence[..end]).unwrap_or("");
        let mut numbers = text.split(';').map(|part| {
            let mut variants = part.split(':').map(|n| n.parse::<u32>().ok());
            (variants.next().flatten(), variants.next().flatten())
        });
        let number = numbers.next().and_then(|n| n.0).unwrap_or(0);
        let event = numbers.next().and_then(|n| n.1);
        let name = match (sequence[end], number) {
            (b'A', _) => Some("UP"),
            (b'B', _) => Some("DOWN"),
            (b'C', _) => Some("RIGHT"),
            (b'D', _) => Some("LEFT"),
            (b'H', _) => Some("HOME"),
            (b'F', _) => Some("END"),
            (b'u', 57441) => Some("LSHIFT"),
            (b'u', 57442) => Some("LCTRL"),
            (b'u', 57443) => Some("LALT"),
            (b'u', 57447) => Some("RSHIFT"),
            (b'u', 57448) => Some("RCTRL"),
            (b'u', 57449) => Some("RALT"),
            (b'u', character_code) => character(character_code),
            (b'~', 2) => Some("INSERT"),
            (b'~', 3) => Some("DELETE"),
            (b'~', 5) => Some("PAGEUP"),
            (b'~', 6) => Some("PAGEDOWN"),
            _ => None,
        };
        let Some(code) = name.and_then(key_code) else {
            continue;
        };
        let down = match event {
            // Repetition: the key is still down.
            Some(2) => continue,
            Some(3) => Some(false),
            _ if sequence[end] == b'u' || event.is_some() => Some(true),
            _ => None,
        };
        keys.push(Key { code, down });
    }
    keys
}

/// The key that types a character on a US keyboard.
fn character(code: u32) -> Option<&'static str> {
    let character = char::from_u32(code)?;
    Some(match character {
        '\r' | '\n' => "RETURN",
        '\t' => "TAB",
        '\x1b' => "ESCAPE",
        '\x7f' | '\x08' => "BACKSPACE",
        ' ' => "SPACE",
        '`' | '~' => "GRAVE",
        '-' | '_' => "MINUS",
        '=' | '+' => "EQUALS",
        '[' | '{' => "LEFTBRACKET",
        ']' | '}' => "RIGHTBRACKET",
        '\\' | '|' => "BACKSLASH",
        ';' | ':' => "SEMICOLON",
        '\'' | '"' => "APOSTROPHE",
        ',' | '<' => "COMMA",
        '.' | '>' => "PERIOD",
        '/' | '?' => "SLASH",
        _ => {
            let upper = character.to_ascii_uppercase();
            let is = |key: &&&str| key.len() == 1 && key.starts_with(upper);
            return rvbranch::riscv::nemu::KEYS.iter().find(is).copied();
        }
    })
}

/// Shows a machine's screen in the terminal until it is dropped.
pub struct Display {
    shown: Option<Shown>,
}

struct Shown {
    /// Columns and rows of the terminal.
    size: (usize, usize),
    line: String,
    screen: Screen,
}

impl Display {
    pub fn open() -> Result<Self, String> {
        if !io::stdout().is_terminal() {
            return Err("--screen needs a terminal; --screenshot writes a file".into());
        }
        // Another page of the terminal, no cursor, and reports of key releases
        // from terminals that have them.
        print!("\x1b[?1049h\x1b[?25l\x1b[>11u\x1b[2J");
        Ok(Self { shown: None })
    }

    /// Draws the screen, with the end of the program's output below.
    pub fn draw(&mut self, screen: Screen, output: &[u8]) -> io::Result<()> {
        let size = size();
        let text = String::from_utf8_lossy(output);
        let line = text.lines().rfind(|line| !line.trim().is_empty());
        let line = line.unwrap_or("").chars().filter(|c| !c.is_control());
        let next = Shown {
            size,
            line: line.take(size.0).collect(),
            screen,
        };
        let old = self.shown.as_ref();
        let resized = old.is_none_or(|old| old.size != next.size);
        let mut out = io::stdout().lock();
        if resized {
            out.write_all(b"\x1b[2J")?;
        }
        if resized || old.is_none_or(|old| old.screen != next.screen) {
            let picture = blocks(&next.screen, size.0, size.1.saturating_sub(1));
            out.write_all(picture.as_bytes())?;
        }
        if resized || old.is_none_or(|old| old.line != next.line) {
            write!(out, "\x1b[{};1H{}\x1b[K", size.1, next.line)?;
        }
        self.shown = Some(next);
        out.flush()
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        print!("\x1b[<u\x1b[?25h\x1b[?1049l");
        let _ = io::stdout().flush();
    }
}

/// The picture in characters whose upper and lower halves have two colours,
/// scaled to fit. Each half shows the average of the pixels it covers.
fn blocks(screen: &Screen, columns: usize, rows: usize) -> String {
    use std::fmt::Write;
    let (w, h) = (screen.width as usize, screen.height as usize);
    if w == 0 || h == 0 || columns == 0 || rows == 0 {
        return String::new();
    }
    // The size in half characters, which are about square.
    let (columns, halves) = if columns * h <= 2 * rows * w {
        (columns, (columns * h / w).max(1))
    } else {
        ((2 * rows * w / h).max(1), 2 * rows)
    };
    let average = |column: usize, half: usize| {
        let span = |i: usize, n: usize, size: usize| {
            let start = i * size / n;
            start..((i + 1) * size / n).max(start + 1)
        };
        let (mut sums, mut count) = ([0u32; 3], 0);
        for y in span(half, halves, h) {
            for x in span(column, columns, w) {
                let [_, rgb @ ..] = screen.pixels[y * w + x].to_be_bytes();
                (0..3).for_each(|i| sums[i] += u32::from(rgb[i]));
                count += 1;
            }
        }
        sums.map(|sum| sum / count)
    };
    let mut text = String::from("\x1b[H");
    for row in 0..halves.div_ceil(2) {
        let mut colours = None;
        for column in 0..columns {
            let upper = average(column, 2 * row);
            let lower = if 2 * row + 1 < halves {
                average(column, 2 * row + 1)
            } else {
                [0; 3]
            };
            if colours != Some((upper, lower)) {
                let ([r, g, b], [x, y, z]) = (upper, lower);
                let _ = write!(text, "\x1b[38;2;{r};{g};{b};48;2;{x};{y};{z}m");
                colours = Some((upper, lower));
            }
            text.push('▀');
        }
        text.push_str("\x1b[0m\r\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_of_plain_and_reporting_terminals() {
        let key = |name, down| Key {
            code: key_code(name).unwrap(),
            down,
        };
        assert_eq!(
            keys(b"a\r\x1b[A\x1b"),
            [
                key("A", None),
                key("RETURN", None),
                key("UP", None),
                key("ESCAPE", None)
            ]
        );
        assert_eq!(
            keys(b"\x1b[97;1:1u\x1b[97;1:2u\x1b[97;1:3u\x1b[1;1:3D\x1b[32u"),
            [
                key("A", Some(true)),
                key("A", Some(false)),
                key("LEFT", Some(false)),
                key("SPACE", Some(true))
            ]
        );
    }

    #[test]
    fn a_picture_keeps_its_shape_and_colours() {
        let screen = Screen {
            width: 4,
            height: 2,
            pixels: vec![0xff0000; 8],
            frames: 0,
        };
        let text = blocks(&screen, 80, 1);
        assert_eq!(text.matches('▀').count(), 4);
        assert_eq!(text.matches("38;2;255;0;0;48;2;255;0;0").count(), 1);
        // One line of half characters, though the terminal has more.
        assert_eq!(blocks(&screen, 2, 24).matches('▀').count(), 2);
    }
}
