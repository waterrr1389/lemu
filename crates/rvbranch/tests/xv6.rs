//! An operating system that uses paging, interrupts and a disk: xv6, as the web
//! page includes it.

use rvbranch::{Execution, Input, Machine, Saved, Source, Stop};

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
    for _ in 0..1000 {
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
