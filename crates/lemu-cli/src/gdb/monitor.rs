//! `monitor` in GDB: the commands of `lemu debug` that GDB does not have itself.

use super::packet::{LARGEST, hex, unhex};
use crate::debug::{Debugger, commands};
use crate::load::Target;
use lemu::history::compare_machines;

/// What to do after a command that has led elsewhere.
pub const ARRIVAL: &str = "GDB follows with its next movement: `stepi` ends right there.";

/// What becomes of a call that GDB has not finished when a command leads
/// elsewhere.
pub const ABANDONED: &str = "The call that GDB made is not undone any more: its future stays.";

/// What GDB shows when a command ends everything.
pub const END: &str = "this ends LeMU, and the recording with it";

const HELP: &str = "\
Move and stop with GDB's own commands, without `monitor`:
  Forwards   stepi, nexti, continue, advance, finish
  Backwards  reverse-stepi, reverse-nexti, reverse-continue, reverse-finish
  Stopping   break, watch, awatch, rwatch, info breakpoints, delete
  Harts      info threads, thread; hart 0 is thread 1
  Leaving    detach, quit, kill; the machine is kept with its past after each

`monitor quit` ends LeMU, and the recording with it.

GDB notices only when it moves that `goto`, `switch` or a change has led
elsewhere. So its next movement ends there; use `stepi`.

Ctrl+C does not end a command here. `stack` looks at the whole past if it has to,
which can take many seconds after a long run; `backtrace` is GDB's own.

Names here are those of symbols and registers. GDB can fill in what else it
knows: eval \"monitor last u32[%p]\", &p->pid";

/// Commands of the debugger that GDB has itself, with its names for them. It has
/// to know about every movement and stop, and so has to make them.
const OWN: &[(&str, &[&str])] = &[
    ("step", &["stepi"]),
    ("continue", &["continue"]),
    ("next", &["nexti"]),
    ("out", &["finish"]),
    ("until", &["advance", "watch"]),
    ("back", &["reverse-stepi"]),
    ("back-next", &["reverse-nexti"]),
    ("back-out", &["reverse-finish"]),
    ("reverse", &["reverse-continue"]),
    ("break", &["break"]),
    ("when", &["watch"]),
    ("watch", &["watch"]),
    ("access", &["awatch"]),
    ("rwatch", &["rwatch"]),
    ("stops", &["info breakpoints"]),
    ("delete", &["delete"]),
    ("info", &["info"]),
    ("harts", &["info threads"]),
    ("hart", &["thread"]),
];

fn own(name: &str) -> Option<&'static [&'static str]> {
    let found = OWN.iter().find(|own| own.0 == name);
    found.map(|own| own.1)
}

fn help<C: Target>() -> String {
    let commands = commands::overview::<C>(|name| own(name).is_none());
    format!("{HELP}\n\n{commands}")
}

/// Whether a packet has the command that ends LeMU.
pub fn is_quit<C: Target>(packet: &[u8]) -> bool {
    let line = packet.strip_prefix(b"qRcmd,").and_then(unhex);
    let line = line.and_then(|line| String::from_utf8(line).ok());
    line.is_some_and(|line| commands::name::<C>(&line) == Some("quit"))
}

/// Executes a command and returns what it has to say.
pub fn execute<C: Target>(debugger: &mut Debugger<C>, line: &str) -> Result<String, String> {
    // GDB sends nothing at all for `monitor` alone.
    let line = if line.trim().is_empty() { "help" } else { line };
    let mut name = commands::name::<C>(line);
    if name == Some("help") {
        match line.split_whitespace().nth(1) {
            Some(about) => name = commands::name::<C>(about),
            None => return Ok(help::<C>()),
        }
    }
    if let Some(own) = name.and_then(own) {
        let own = own.join("` or `");
        return Err(format!("use `{own}` of GDB, without `monitor`"));
    }
    Ok(commands::execute(debugger, line)?.unwrap_or_default())
}

/// Whether a command does more than look.
pub fn may_change<C: Target>(line: &str) -> bool {
    matches!(
        commands::name::<C>(line),
        Some("goto" | "switch" | "fork" | "set" | "send" | "answer" | "key" | "interrupt")
    )
}

/// Whether a command is about being somewhere. GDB always arrives after such a
/// one, even where it was before, so that a script can rely on it.
pub fn names_a_place<C: Target>(line: &str) -> bool {
    matches!(commands::name::<C>(line), Some("goto" | "switch"))
}

/// Whether what GDB has read of the machine `before` may be wrong now.
pub fn differs<C: Target>(before: &C, now: &C) -> bool {
    let difference = compare_machines(before, now);
    !difference.harts.is_empty() || !difference.memory.is_empty()
}

/// Text for the user of GDB: as many packets of output as it needs, and the
/// reply that ends them. That has the rest of the text: Ctrl-C makes GDB leave
/// between two packets, and it would take the second for a later answer.
pub fn packets(text: &str) -> (Vec<Vec<u8>>, Vec<u8>) {
    let text = text.trim_end();
    if text.is_empty() {
        return (vec![], b"OK".into());
    }
    let text = format!("{text}\n").into_bytes();
    let mut parts: Vec<_> = text.chunks(LARGEST / 2 - 1).map(hex).collect();
    let last = parts.pop().unwrap_or_default();
    let parts = parts.iter().map(|part| format!("O{part}").into());
    (parts.collect(), last.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::riscv::Machine;

    #[test]
    fn the_help_lists_what_is_accepted_and_names_the_rest() {
        let help = help::<Machine>();
        let listed = |name: &str| {
            let start = format!("  {name} ");
            help.lines().any(|line| line.starts_with(&start))
        };
        for name in commands::names::<Machine>() {
            assert_eq!(listed(name), own(name).is_none(), "{name} in:\n{help}");
        }
        let words: Vec<_> = HELP.split([' ', ',', '\n']).collect();
        for (name, own) in OWN {
            assert_eq!(commands::name::<Machine>(name), Some(*name));
            for own in *own {
                let own: Vec<_> = own.split(' ').collect();
                assert!(words.windows(own.len()).any(|part| part == own), "{own:?}");
            }
        }
    }

    #[test]
    fn long_text_fits_into_packets_and_ends_with_a_reply() {
        assert_eq!(packets("\n"), (vec![], b"OK".to_vec()));
        assert_eq!(packets("a"), (vec![], b"610a".to_vec()));
        let (parts, last) = packets(&"a".repeat(LARGEST));
        assert_eq!(parts.len(), 2);
        assert!(
            parts
                .iter()
                .all(|part| part.starts_with(b"O61") && part.len() <= LARGEST)
        );
        assert_eq!(last, b"61610a");
    }
}
