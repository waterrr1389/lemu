//! Linux behind OpenSBI, with a disk. `linux/README.md` says how to build it.

use lemu::{
    Access, AccessKind, Computer, Execution, Location, Observer, Source, Stop, Turns, WrittenBy,
    riscv::{Input, Machine},
};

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

fn boot(harts: u8) -> Execution<Machine> {
    let folder = std::env::var("LEMU_LINUX").expect("LEMU_LINUX names a folder");
    let read = |name: &str| std::fs::read(format!("{folder}/{name}")).unwrap();
    let source = Source {
        name: "linux.elf".into(),
        file: read("linux.elf"),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: Some(read("disk.img")),
        initrd: None,
        arguments: None,
        harts,
        turns: Turns::default(),
    };
    Execution::new(source.machine().unwrap().1)
}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn it_boots_and_uses_the_disk_and_every_future_is_its_own() {
    let mut run = boot(1);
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

/// How often each hart went on in user mode in another address space.
#[derive(Default)]
struct Switches {
    spaces: [u64; 4],
    count: [usize; 4],
}

impl Observer<Machine> for Switches {
    fn stop(&mut self, machine: &Machine) -> bool {
        if machine.privilege() == 0 {
            let space = machine.control(0x180).unwrap();
            let hart = usize::from(machine.hart());
            if self.spaces[hart] != space {
                self.spaces[hart] = space;
                self.count[hart] += 1;
            }
        }
        false
    }
}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn processes_keep_their_floating_point_registers() {
    for harts in [1, 4] {
        processes_compute(harts);
    }
}

fn processes_compute(harts: u8) {
    let mut run = boot(harts);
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
    let mut switches = Switches::default();
    again.run_with(run.position() - again.position(), &mut switches);
    assert!(again == *run.machine());
    let count = &switches.count[..usize::from(harts)];
    assert!(count.iter().sum::<usize>() > 100, "only {count:?} switches");
    assert!(count.iter().all(|&count| count > 10), "{count:?} switches");
    println!("switches between processes on each hart: {count:?}");
}

struct Nothing;
impl Observer<Machine> for Nothing {}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn copies_and_observed_machines_go_the_same_way() {
    for harts in [1, 4] {
        copies_go_the_same_way(harts);
    }
}

fn copies_go_the_same_way(harts: u8) {
    let mut machine = boot(harts).machine().clone();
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

/// The last store of each hart in user mode that changed memory.
struct Stores {
    /// The hart that makes this step, if it is in user mode, and the step.
    now: Option<(u8, u64)>,
    before: Machine,
    last: Vec<Option<Access>>,
}

impl Observer<Machine> for Stores {
    fn stop(&mut self, machine: &Machine) -> bool {
        self.now = (machine.privilege() == 0).then(|| (machine.hart(), machine.position()));
        false
    }
    fn access(&mut self, access: Access) {
        if let Some((hart, _)) = self.now
            && access.kind == AccessKind::Store
            && value(&self.before, access) != access.value
        {
            self.last[usize::from(hart)] = Some(access);
        }
    }
}

fn value(machine: &Machine, place: Access) -> u64 {
    let mut bytes = [0; 8];
    assert!(machine.read(place.addr, &mut bytes[..usize::from(place.size)]));
    u64::from_le_bytes(bytes)
}

/// Every write to some places: its step, the hart, and which place.
struct Watch {
    places: Vec<Access>,
    now: (u64, u8),
    writes: Vec<(u64, u8, usize)>,
}

impl Observer<Machine> for Watch {
    fn stop(&mut self, machine: &Machine) -> bool {
        self.now = (machine.position(), machine.hart());
        false
    }
    fn access(&mut self, access: Access) {
        for (i, place) in self.places.iter().enumerate() {
            let apart = access.addr >= place.addr + u64::from(place.size)
                || place.addr >= access.addr + u64::from(access.size);
            if access.kind.writes() && !apart {
                self.writes.push((self.now.0, self.now.1, i));
            }
        }
    }
}

#[test]
#[ignore = "needs a Linux that linux/build.sh has built"]
fn what_a_process_wrote_is_found_with_the_hart_that_did() {
    let mut run = boot(4);
    assert!(enter(&mut run, "").contains("Brought up 1 node, 4 CPUs"));
    let processors = enter(&mut run, "cat /proc/cpuinfo\r");
    assert_eq!(processors.matches("processor\t").count(), 4, "{processors}");
    let start = run.position();
    assert!(enter(&mut run, "compute 8\r").contains("8 of 8"));
    let recording = run.recording();
    let end = recording.end();

    // In the middle of the work, places that each hart writes for a process.
    let middle = start + (end - start) / 2;
    let from = middle - 5_000_000;
    let mut stores = Stores {
        now: None,
        before: recording.at(from).unwrap(),
        last: vec![None; 4],
    };
    recording.replay(from, middle, &mut stores).unwrap();
    let places: Vec<Access> = stores.last.into_iter().flatten().collect();
    assert_eq!(places.len(), 4, "every hart runs a process");

    // Who writes there, found by looking at every step from the start on.
    let mut watch = Watch {
        places: places.clone(),
        now: (0, 0),
        writes: vec![],
    };
    let watched = recording.replay(recording.start(), end, &mut watch);
    assert!(watched.unwrap() == *run.machine());

    let mut found = vec![false; 4];
    for (i, &place) in places.iter().enumerate() {
        let location = Location::Memory {
            addr: place.addr,
            size: place.size,
        };
        // From the end, where the search is long, and from the middle, and from
        // there on back through what was written before.
        for mut before in [end, middle] {
            for _ in 0..3 {
                let mut writes = watch.writes.iter().rev();
                let last = writes.find(|write| write.2 == i && write.0 < before);
                let &(step, hart, _) = last.expect("the process wrote there");
                let answer = recording.last_write(location, before);
                assert_eq!(answer, Some(WrittenBy::Step(step)), "{place:x?}");

                // The step is one of that hart, and leaves the value there.
                let mut machine = recording.at(step).unwrap();
                assert_eq!(machine.hart(), hart);
                let old = value(&machine, place);
                machine.step().unwrap();
                let new = value(&machine, place);
                assert_eq!(new, value(&recording.at(before).unwrap(), place));
                found[usize::from(hart)] |= new != old;
                before = step;
            }
        }
    }
    assert_eq!(found, [true; 4], "a value changed by each hart");
}
