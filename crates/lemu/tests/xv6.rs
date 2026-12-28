//! An operating system that uses paging, interrupts and a disk: xv6, as the web
//! page includes it.

use lemu::{
    Computer, Config, Execution, Input, Machine, Program, Saved, Source, Stop,
    riscv::{Turns, Xlen},
};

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
    let source = source();
    let program = Program::load(&source.name, &source.file).unwrap();
    for (harts, mean, seed) in [
        (3, 1000, Some(0)),
        (2, 50, Some(1)),
        (8, 300, Some(2)),
        (3, 1000, None),
    ] {
        let mut config = program.adapt(Config {
            harts,
            turns: Turns { mean, seed },
            ..Config::virt()
        });
        assert_eq!(config.xlen, Xlen::Rv64);
        assert!(config.insert_disk(source.disk.as_ref().unwrap()));
        let mut run = Execution::new(program.machine_with(config).unwrap());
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

/// Names of the functions of the kernel that wait for each other, the innermost
/// first, as the frame pointers on the kernel's stack tell.
fn frame_pointers(machine: &Machine, name: &dyn Fn(u64) -> Option<String>) -> Vec<String> {
    let word = |addr: u64| {
        let mut bytes = [0; 8];
        let place = machine.translate(addr)?;
        machine
            .read(place, &mut bytes)
            .then(|| u64::from_le_bytes(bytes))
    };
    let mut names = vec![name(machine.pc()).unwrap()];
    let mut frame = machine.register(8);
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

#[test]
#[cfg_attr(debug_assertions, ignore = "takes a minute without optimization")]
fn the_calls_are_those_on_the_stacks_of_its_threads() {
    let (program, machine) = source().machine().unwrap();
    let mut run = Execution::new(machine);
    enter(&mut run, "");
    let start = run.position();
    enter(&mut run, "echo hello > note\n");
    enter(&mut run, "cat note | wc\n");
    let symbols = &program.symbols;
    let name = |pc: u64| symbols.function_at(pc).map(|f| f.name.to_string());
    let past = run.recording();
    let (mut compared, mut idle) = (0, 0);
    let spread = (0..20).map(|i| start + (run.position() - start) * i / 20);
    let scheduler = symbols.find("scheduler").unwrap();
    let idles = |machine: &Machine| {
        (scheduler.addr..scheduler.addr + scheduler.size).contains(&machine.pc())
    };
    let before = |end: &u64| past.rfind(end - 100_000, idles);
    let last = past.rfind(run.position(), idles);
    for position in spread.chain(std::iter::successors(last, before).take(4)) {
        let machine = past.at(position).unwrap();
        if name(machine.pc()).is_none() {
            continue; // in a user program
        }
        let calls = past.call_stack(position, symbols).unwrap();
        let calls = calls.iter().rev().map_while(|frame| name(frame.func));
        // What starts the machine never returns and is not on the stack.
        let of_interest = |name: &String| !["_entry", "start", "spin"].contains(&&**name);
        let calls: Vec<_> = calls.filter(of_interest).collect();
        let stack = frame_pointers(&machine, &name).into_iter();
        let stack: Vec<_> = stack.filter(of_interest).collect();
        // A function that has not made its frame yet hides its caller, and one
        // that was interrupted then does the same.
        let mut rest = calls.iter().peekable();
        for (i, name) in stack.iter().enumerate() {
            let hidden = i == 1 || i > 1 && stack[i - 1] == "kernelvec";
            if hidden && rest.peek() != Some(&name) {
                rest.next();
            }
            assert_eq!(rest.next(), Some(name), "{position}: {calls:?} {stack:?}");
        }
        assert_eq!(rest.next(), None, "{position}: {calls:?} {stack:?}");
        compared += 1;
        idle += usize::from(calls.iter().any(|name| name == "scheduler"));
    }
    assert!(
        compared > 10 && idle >= 4 && idle < compared,
        "{compared} {idle}"
    );
}
