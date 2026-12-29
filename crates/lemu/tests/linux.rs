//! Linux behind OpenSBI, with a disk. `linux/README.md` says how to build it.

use lemu::{Computer, Execution, Input, Machine, Observer, Source, Stop, riscv::Turns};

/// Lets the shell carry out a line, or start if there is none, and gives what
/// was printed. Without a prompt afterwards, the machine has ended.
fn enter(run: &mut Execution<Machine>, line: &str) -> String {
    for byte in line.bytes() {
        assert!(run.send(Input::Serial(byte)));
    }
    let mut output = String::new();
    for _ in 0..5000 {
        let stop = run.run(200_000);
        output += &String::from_utf8(run.take_output()).unwrap();
        match stop {
            Stop::Limit if output.ends_with("\n$ ") => return output,
            Stop::Limit => {}
            Stop::Halted(0) => return output,
            other => panic!("{other:?} after {line:?}: {output}"),
        }
    }
    panic!("no prompt after {line:?}: {output}");
}

fn boot() -> Execution<Machine> {
    let folder = std::env::var("LEMU_LINUX").expect("LEMU_LINUX names a folder");
    let read = |name: &str| std::fs::read(format!("{folder}/{name}")).unwrap();
    let source = Source {
        name: "linux.elf".into(),
        file: read("linux.elf"),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: Some(read("disk.img")),
        harts: 1,
        turns: Turns::default(),
    };
    Execution::new(source.machine().unwrap().1)
}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn it_boots_and_uses_the_disk_and_every_future_is_its_own() {
    let mut run = boot();
    assert!(enter(&mut run, "").contains("Run /init as init process"));
    assert!(enter(&mut run, "mount\r").contains("mount: 0"));
    assert!(enter(&mut run, "cat /disk/hello\r").contains("hello from the disk"));
    // 25 times the sum of 0 to 7.
    let children = enter(&mut run, "fork 200\r");
    assert!(
        children.contains("sum of their exit codes 700"),
        "{children}"
    );

    let mut other = run.fork_at(run.position()).unwrap();
    enter(&mut run, "write one\r");
    enter(&mut other, "write two\r");
    for (run, here, there) in [(&mut run, "one", "two"), (&mut other, "two", "one")] {
        let files = enter(run, "cat /disk/new\r");
        assert!(files.contains(here) && !files.contains(there), "{files}");
        assert!(enter(run, "poweroff\r").contains("reboot: Power down"));
    }
}

/// The address spaces that code of user mode ran in, one after the other.
#[derive(Default)]
struct Spaces(Vec<u64>);

impl Observer<Machine> for Spaces {
    fn stop(&mut self, machine: &Machine) -> bool {
        if machine.privilege() == 0 {
            let space = machine.control(0x180).unwrap();
            if self.0.last() != Some(&space) {
                self.0.push(space);
            }
        }
        false
    }
}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn processes_keep_their_floating_point_registers() {
    let mut run = boot();
    enter(&mut run, "");
    let start = run.machine().clone();
    let output = enter(&mut run, "compute 12\r");
    assert!(
        output.contains("12 of 12 processes computed right"),
        "{output}"
    );

    // They did run at the same time.
    let mut again = start;
    for byte in b"compute 12\r" {
        assert!(again.send(Input::Serial(*byte)));
    }
    let mut spaces = Spaces::default();
    again.run_with(run.position() - again.position(), &mut spaces);
    assert!(again == *run.machine());
    let switches = spaces.0.len();
    assert!(switches > 100, "only {switches} switches");
    println!("{switches} switches between processes");
}

struct Nothing;
impl Observer<Machine> for Nothing {}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn copies_and_observed_machines_go_the_same_way() {
    let mut machine = boot().machine().clone();
    let mut other = machine.clone();
    let mut piece = 1;
    // Lines, and how long they take in parts of 200,000 steps.
    for (line, parts) in [
        ("", 100),
        ("mount\r", 20),
        ("fork 20\r", 20),
        ("compute 5\r", 250),
        ("write x\r", 20),
        ("poweroff\r", 20),
    ] {
        for byte in line.bytes() {
            assert!(machine.send(Input::Serial(byte)) && other.send(Input::Serial(byte)));
        }
        for _ in 0..parts {
            machine.run(200_000);
            while other.position() < machine.position() {
                piece = (piece * 48_271) % 0x7fff_ffff;
                let steps = (1 + piece % 60_000).min(machine.position() - other.position());
                if piece % 2 == 0 {
                    other.run(steps);
                } else {
                    other.run_with(steps, &mut Nothing);
                }
                other = other.clone();
            }
            assert!(other == machine, "they differ at {}", machine.position());
        }
    }
    assert_eq!(machine.run(1), Stop::Halted(0));
}
