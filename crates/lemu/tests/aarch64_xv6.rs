//! An operating system for AArch64 that uses paging, interrupts, a timer and a
//! disk: a port of xv6.

use lemu::{
    Computer, Execution, Location, Saved, Source, Stop, Turns, WrittenBy,
    aarch64::{Input, Machine},
};
use std::collections::BTreeMap;

fn source() -> Source {
    let read = |name: &str| {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/aarch64-xv6");
        std::fs::read(format!("{root}/{name}")).unwrap()
    };
    Source {
        name: "kernel".into(),
        file: read("kernel"),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: Some(read("fs.img")),
        initrd: None,
        arguments: None,
        harts: 1,
        turns: Turns::default(),
    }
}

/// Types a line and runs until the shell asks for the next one. Gives what was
/// printed.
fn enter(run: &mut Execution<Machine>, line: &str) -> String {
    for byte in line.bytes() {
        assert!(run.send(Input::Serial(byte)));
    }
    settle(run, |_| {})
}

/// Runs until the shell asks for the next line. `look` sees the machine now and then.
fn settle(run: &mut Execution<Machine>, mut look: impl FnMut(&Machine)) -> String {
    let mut output = String::new();
    for _ in 0..5000 {
        assert_eq!(run.run(200_000), Stop::Limit);
        look(run.machine());
        output += &String::from_utf8(run.take_output()).unwrap();
        if output.ends_with("\n$ ") {
            return output;
        }
    }
    panic!("no prompt: {output}");
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn it_boots_and_runs_its_programs() {
    let mut run = Execution::new(source().machine::<Machine>().unwrap().1);
    assert!(enter(&mut run, "").contains("init: starting sh"));
    let files = enter(&mut run, "ls\n");
    assert!(files.contains("\nREADME         2 2 2425\n"), "{files}");
    let output = enter(&mut run, "forktest\n");
    assert_eq!(output, "forktest\nfork test\nfork test OK\n$ ");
    let output = enter(&mut run, "stressfs\n");
    check_stressfs(&mut run, &output);
}

fn check_stressfs(run: &mut Execution<Machine>, output: &str) {
    // Five processes write at once, so their letters may be mixed.
    let mut letters = BTreeMap::new();
    for letter in output.chars() {
        *letters.entry(letter).or_insert(0) += 1;
    }
    assert!(output.starts_with("stressfs\nstressfs starting\n"));
    let digits = ('0'..='9').map(|digit| letters.get(&digit).copied().unwrap_or(0));
    assert_eq!(digits.sum::<u32>(), 5, "{output}");
    let files = enter(run, "ls\n");
    for i in 0..5 {
        assert!(files.contains(&format!("\nstressfs{i}      2 ")), "{files}");
    }
}

/// Boots with several cores and runs two programs that keep all of them busy. The same
/// seed gives the same run, and another one another order.
fn it_runs_on(harts: u8) {
    let session = |seed| {
        let turns = Turns {
            seed: Some(seed),
            ..Turns::default()
        };
        let source = Source {
            harts,
            turns,
            ..source()
        };
        let mut run = Execution::new(source.machine::<Machine>().unwrap().1);
        // Which core has the turn, and where each of them is.
        let mut order = vec![];
        let mut look = |machine: &Machine| {
            order.push(machine.hart().into());
            order.extend((0..harts).map(|hart| machine.pc_of(hart)));
        };
        let output = settle(&mut run, &mut look);
        for hart in 1..harts {
            let starts = output.matches(&format!("hart {hart} starting\n")).count();
            assert_eq!(starts, 1, "{output}");
        }
        for (line, expected) in [("forktest\n", "fork test OK\n$ "), ("stressfs\n", "\n$ ")] {
            for byte in line.bytes() {
                assert!(run.send(Input::Serial(byte)));
            }
            let output = settle(&mut run, &mut look);
            assert!(
                output.starts_with(line) && output.ends_with(expected),
                "{output}"
            );
            if line == "stressfs\n" {
                check_stressfs(&mut run, &output);
            }
        }
        (run, order)
    };
    let (run, order) = session(1);
    let steps = order.chunks(1 + usize::from(harts)).map(|now| now[0]);
    let steps: Vec<_> = steps.collect();
    for hart in 0..harts {
        assert!(
            steps.contains(&hart.into()),
            "core {hart} has no part in it"
        );
    }
    let (again, same) = session(1);
    assert!(again.machine() == run.machine() && same == order);
    let (_, other) = session(2);
    assert!(other != order);
    // The run follows from the state at the start, and from any on the way. Each of
    // these machines has remembered nothing about the ones before.
    let end = run.position();
    for from in [0, end / 3, end / 2 + 1234] {
        let mut later = run.fork_at(from).unwrap();
        assert_eq!(later.run(end - from), Stop::Limit);
        assert!(later.machine() == run.machine(), "from {from}");
    }
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn it_runs_on_two_cores() {
    it_runs_on(2);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn it_runs_on_four_cores() {
    it_runs_on(4);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn it_runs_on_eight_cores() {
    it_runs_on(8);
}

/// A session that is left, gone back in, and saved.
#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn a_session_repeats_exactly_from_wherever_it_is_left() {
    let source = source();
    let (program, machine) = source.machine::<Machine>().unwrap();
    let mut run = Execution::new(machine);
    enter(&mut run, "");
    let start = run.position();
    enter(&mut run, "echo one > note\n");
    let asking = run.position();
    enter(&mut run, "forktest\n");

    // The kernel counts processes. The last one was made by `fork`.
    let next = program.symbols.find("nextpid").unwrap();
    let read = |machine: &Machine| {
        let mut bytes = [0; 4];
        let place = machine.translate_of(0, next.addr).unwrap();
        assert!(machine.read(place, &mut bytes));
        (place, u32::from_le_bytes(bytes))
    };
    let past = run.recording();
    let (addr, last) = read(run.machine());
    assert!(last > 60);
    let writer = past.last_write(Location::Memory { addr, size: 4 }, run.position());
    let Some(WrittenBy::Step(position)) = writer else {
        panic!("{writer:?}");
    };
    assert!(position > asking);
    assert_eq!(read(&past.at(position).unwrap()).1, last - 1);
    let after = past.at(position + 1).unwrap();
    assert_eq!(read(&after).1, last);
    let function = program.symbols.function_at(after.pc()).unwrap();
    assert_eq!(&*function.name, "allocpid");

    // Wherever it is entered again, with what is typed from there on, the same
    // follows.
    let end = run.position();
    for i in 0..5 {
        let from = start + (end - start) * i / 5 + 12_345 * i;
        let mut again = run.fork_at(from).unwrap();
        assert_eq!(again.run(end - from), Stop::Limit);
        assert!(again.machine() == run.machine(), "from {from}");
    }

    // Another future from before `forktest`, with files of its own.
    let mut other = run.fork_at(asking).unwrap();
    other.forget_schedule();
    enter(&mut other, "echo two > note\n");
    assert_eq!(enter(&mut other, "cat note\n"), "cat note\ntwo\n$ ");
    assert_eq!(enter(&mut run, "cat note\n"), "cat note\none\n$ ");

    // Whoever gets the file has the same machine.
    let saved = Saved::new(source, &other, other.position()).to_bytes();
    let (_, opened) = Saved::from_bytes(&saved)
        .unwrap()
        .open::<Machine>(u64::MAX)
        .unwrap();
    assert!(opened.machine() == other.machine());
}
