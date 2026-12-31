//! An operating system that uses paging, interrupts and a disk: xv6, as the web
//! page includes it.

use lemu::{
    Computer, Execution, Program, Saved, Source, Stop, Turns,
    riscv::{Config, Input, Machine},
};
use std::sync::Arc;

fn source() -> Source {
    let read = |name: &str| {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/programs/xv6");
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
    let mut output = String::new();
    // While one hart prepares the machine, the others wait and take turns.
    for _ in 0..1000 * u64::from(run.machine().harts()) {
        assert_eq!(run.run(200_000), Stop::Limit);
        output += &String::from_utf8(run.take_output()).unwrap();
        if output.ends_with("\n$ ") {
            return output;
        }
    }
    panic!("no prompt after {line:?}: {output}");
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn it_boots_and_every_future_has_its_own_files() {
    let source = source();
    let mut run = Execution::new(source.machine().unwrap().1);
    assert!(enter(&mut run, "").contains("init: starting sh"));
    let files = enter(&mut run, "ls\n");
    assert!(files.contains("README         2 2 2441\n"), "{files}");

    let mut other = run.fork_at(run.position()).unwrap();
    enter(&mut run, "echo one > note\n");
    enter(&mut other, "echo two > note\n");
    assert_eq!(enter(&mut run, "cat note\n"), "cat note\none\n$ ");
    assert_eq!(enter(&mut other, "cat note\n"), "cat note\ntwo\n$ ");

    // Whoever gets the file has the same machine.
    let saved = Saved::new(source, &other, other.position()).to_bytes();
    let (_, mut opened) = Saved::from_bytes(&saved).unwrap().open(u64::MAX).unwrap();
    assert!(opened.machine() == other.machine());
    // It has printed everything again, too.
    let output = enter(&mut opened, "cat note\n");
    assert!(output.contains("init: starting sh"));
    assert!(output.ends_with("$ cat note\ntwo\n$ cat note\ntwo\n$ "));
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn it_boots_on_several_harts() {
    for (harts, mean, seed) in [
        (3, 1000, Some(0)),
        (2, 50, Some(1)),
        (8, 300, Some(2)),
        (3, 1000, None),
    ] {
        let (_, mut run) = on_harts(harts, Turns { mean, seed });
        let output = enter(&mut run, "");
        for hart in 1..harts {
            assert!(
                output.contains(&format!("hart {hart} starting")),
                "{output}"
            );
        }
        let output = enter(&mut run, "forktest\n");
        assert!(output.contains("fork test OK"), "{output}");
        // The whole run follows from the state at the start.
        let again = run.recording().at(run.position()).unwrap();
        assert!(again == *run.machine());
    }
}

/// xv6 on several harts.
fn on_harts(harts: u8, turns: Turns) -> (Program, Execution<Machine>) {
    let (program, config) = source().config().unwrap();
    let config = Config {
        harts,
        turns,
        ..config
    };
    let machine = program.machine_with(config).unwrap();
    (program, Execution::new(machine))
}

/// Names of the functions of the kernel that wait for each other on a hart, the
/// innermost first, as the frame pointers on the kernel's stack tell.
fn frame_pointers(
    machine: &Machine,
    hart: u8,
    name: &dyn Fn(u64) -> Option<String>,
) -> Vec<String> {
    let word = |addr: u64| {
        let mut bytes = [0; 8];
        let place = machine.translate_of(hart, addr)?;
        machine
            .read(place, &mut bytes)
            .then(|| u64::from_le_bytes(bytes))
    };
    let mut names = vec![name(machine.pc_of(hart)).unwrap()];
    let mut frame = machine.register_of(hart, 8);
    while let (Some(returns_to), Some(outer)) =
        (word(frame.wrapping_sub(8)), word(frame.wrapping_sub(16)))
    {
        let Some(name) = name(returns_to) else { break };
        names.push(name);
        if outer <= frame {
            break;
        }
        frame = outer;
    }
    names
}

/// Compares the calls at some positions with the stacks, on every hart. Tells how
/// many there were in the kernel, how many of them in the scheduler, and how many
/// calls of a thread another hart had made.
fn compare_calls(harts: u8) -> (u32, u32, u32) {
    let (program, mut run) = on_harts(harts, Turns::default());
    enter(&mut run, "");
    let start = run.position();
    enter(&mut run, "echo hello > note\n");
    enter(&mut run, "cat note | wc\n");
    let symbols = &program.symbols;
    let name = |pc: u64| symbols.function_at(pc).map(|f| f.name.to_string());
    let past = run.recording();
    let (mut compared, mut idle, mut carried) = (0, 0, 0);
    let spread = (0..20).map(|i| start + (run.position() - start) * i / 20);
    let scheduler = symbols.find("scheduler").unwrap();
    let idles = |machine: &Machine| {
        (scheduler.addr..scheduler.addr + scheduler.size).contains(&machine.pc())
    };
    let before = |end: &u64| past.rfind(end - 100_000, idles);
    let last = past.rfind(run.position(), idles);
    let positions = spread.chain(std::iter::successors(last, before).take(4));
    let ask = |position| {
        // Once it is there, it answers for each hart at once.
        let mut search = past.calls_at(position, symbols);
        let machine = Arc::new(past.at(position).unwrap());
        let mut answers = vec![];
        for hart in 0..harts {
            search = search.of(hart);
            let frames = std::iter::repeat_with(|| search.run(1 << 24))
                .flatten()
                .next();
            answers.push((position, hart, machine.clone(), frames.unwrap()));
        }
        answers
    };
    for (position, hart, machine, frames) in positions.flat_map(ask) {
        if name(machine.pc_of(hart)).is_none() {
            continue; // in a user program
        }
        for call in frames.iter().filter_map(|frame| frame.call) {
            carried += u32::from(past.at(call).unwrap().hart() != hart);
        }
        let calls = frames.iter().rev().map_while(|frame| name(frame.func));
        // What starts the machine never returns and is not on the stack.
        let of_interest = |name: &String| !["_entry", "start", "spin"].contains(&&**name);
        let calls: Vec<_> = calls.filter(of_interest).collect();
        let stack = frame_pointers(&machine, hart, &name).into_iter();
        let stack: Vec<_> = stack.filter(of_interest).collect();
        // A function that has not made its frame yet hides its caller, and one
        // that was interrupted then does the same.
        let mut rest = calls.iter().peekable();
        for (i, name) in stack.iter().enumerate() {
            let hidden = i == 1 || i > 1 && stack[i - 1] == "kernelvec";
            if hidden && rest.peek() != Some(&name) {
                rest.next();
            }
            let what = format!("hart {hart} at {position}: {calls:?} {stack:?}");
            assert_eq!(rest.next(), Some(name), "{what}");
        }
        assert_eq!(rest.next(), None, "{position}: {calls:?} {stack:?}");
        compared += 1;
        idle += u32::from(calls.iter().any(|name| name == "scheduler"));
    }
    (compared, idle, carried)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn the_calls_are_those_on_the_stacks_of_its_threads() {
    let (compared, idle, carried) = compare_calls(1);
    assert!(compared > 10 && idle >= 4 && idle < compared);
    assert_eq!(carried, 0);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn the_calls_of_a_process_go_on_when_another_hart_runs_it() {
    let (compared, idle, carried) = compare_calls(3);
    assert!(compared > 40 && idle >= 4 && idle < compared);
    assert!(carried > 0);
    println!("{compared} compared, {idle} idle, {carried} calls made by another hart");
}
