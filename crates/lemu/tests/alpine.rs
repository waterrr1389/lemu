//! Alpine Linux from its own packages. `alpine/README.md` says how to build it.

use lemu::{
    Computer, Execution, Observer, Source, Stop, Turns,
    riscv::{Device, Input, Machine},
};
use std::process::Command;

const LOGIN: &str = "localhost login: ";
const PROMPT: &str = "localhost:~# ";
/// The shell asks the terminal where the cursor is after each prompt.
const QUESTION: &str = "\x1b[6n";

/// Types a line, unless it is empty, and gives what is printed until something
/// asks for the next one. An error if the machine ends instead.
fn enter(run: &mut Execution<Machine>, line: &str) -> Result<String, String> {
    if !line.is_empty() {
        for byte in line.bytes().chain(*b"\r") {
            assert!(run.send(Input::Serial(byte)));
        }
    }
    let mut output = String::new();
    for _ in 0..40_000 {
        let stop = run.run(200_000);
        output += &String::from_utf8_lossy(&run.take_output());
        let shown = output.trim_end_matches(QUESTION);
        match stop {
            Stop::Limit if shown.ends_with(PROMPT) || shown.ends_with(LOGIN) => {
                return Ok(output);
            }
            Stop::Limit => {}
            Stop::Halted(0) => return Err(output),
            other => panic!("{other:?} after {line:?}: {output}"),
        }
    }
    panic!("no prompt after {line:?}: {output}");
}

fn boot(disk: Vec<u8>, harts: u8) -> Execution<Machine> {
    let source = Source {
        name: "linux.elf".into(),
        file: std::fs::read(folder() + "/linux.elf").unwrap(),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: Some(disk),
        initrd: None,
        arguments: None,
        harts,
        turns: Turns::default(),
    };
    Execution::new(source.machine().unwrap().1)
}

fn folder() -> String {
    std::env::var("LEMU_ALPINE").expect("LEMU_ALPINE names a folder")
}

fn new_disk() -> Vec<u8> {
    std::fs::read(folder() + "/disk.img").unwrap()
}

fn contents(machine: &Machine) -> Vec<u8> {
    let disk = machine.devices().find_map(|(_, device)| match device {
        Device::Disk(disk) => Some(disk),
        _ => None,
    });
    let disk = disk.unwrap();
    let mut image = vec![0; disk.size().unwrap() as usize];
    assert!(disk.read(0, &mut image));
    image
}

#[test]
#[ignore = "needs python3 and openssl"]
fn the_recipe_refuses_forged_packages() {
    let test = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/alpine/test_verify.py");
    let output = Command::new("python3").args(["-I", test]).output().unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
}

#[test]
#[ignore = "needs an Alpine Linux that alpine/build.sh has built"]
fn a_distribution_boots_works_and_keeps_its_files() {
    for harts in [1, 4] {
        a_distribution_works(harts);
    }
}

fn a_distribution_works(harts: u8) {
    let start = std::time::Instant::now();
    let mut run = boot(new_disk(), harts);
    let output = enter(&mut run, "").unwrap();
    assert!(output.contains("Welcome to Alpine Linux"), "{output}");
    enter(&mut run, "root").unwrap();
    println!(
        "{harts} harts: a shell after {} steps and {:.1} s",
        run.position(),
        start.elapsed().as_secs_f64()
    );
    let mut check = |line: &str, expected: &str| {
        let from = run.position();
        let output = enter(&mut run, line).unwrap();
        println!("{} steps: {line}", run.position() - from);
        assert!(output.contains(expected), "{line}: {output}");
    };
    check("cat /etc/alpine-release; id", "uid=0(root)");
    check("nproc", &format!("{harts}\r\n"));
    check("rc-status -a | grep syslog", "started");
    check(
        "seq 1000 | awk '{ s += $1 / 8 } END { print s }'",
        "62562.5",
    );
    check("apk info -W /usr/bin/python3", "is owned by python3-");
    check(
        "apk verify --help >/dev/null 2>&1; apk audit --system | grep -c /usr/",
        "0\r\n",
    );

    // Square roots and sums are the same wherever they are rounded correctly.
    let sum = (1..=20_000).fold(0.0, |sum, i| sum + f64::from(i).sqrt() / 3.0);
    let program =
        "import math; s = 0.0\nfor i in range(1, 20001): s += math.sqrt(i) / 3.0\nprint(s)";
    check(
        &format!("printf '{}' > sum.py", program.replace('\n', "\\n")),
        "",
    );
    check("python3 sum.py", &format!("{sum:?}\r\n"));
    // Four at a time do not disturb each other.
    check(
        "for i in 1 2 3 4; do python3 sum.py & done > sums; wait; sort -u sums | wc -l; wc -l < sums",
        "1\r\n4\r\n",
    );
    check(
        "sqlite3 -list data.db 'create table t(x real); with recursive n(i) as \
         (select 1 union all select i + 1 from n where i < 5000) \
         insert into t select i / 4.0 from n; select avg(x), count(*) from t; \
         pragma integrity_check;'",
        "625.125|5000\r\nok\r\n",
    );
    check(
        "sync; sha256sum data.db | cut -c1-64 > data.sum; cat data.sum",
        "",
    );
    let end = enter(&mut run, "poweroff").unwrap();
    println!("{end}");
    let end = enter(&mut run, "").unwrap_err();
    assert!(end.contains("reboot: Power down"), "{end}");

    // Another judge finds the disk in order, with the same files.
    let image = contents(run.machine());
    let path = std::env::temp_dir().join(format!("lemu-alpine-{}", std::process::id()));
    std::fs::write(&path, &image).unwrap();
    let check = Command::new("e2fsck").arg("-fn").arg(&path).output();
    let output = check.expect("e2fsck is installed");
    std::fs::remove_file(&path).unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");

    // The next machine goes on with them.
    let mut again = boot(image, harts);
    enter(&mut again, "").unwrap();
    enter(&mut again, "root").unwrap();
    let same = "[ $(sha256sum data.db | cut -c1-64) = $(cat data.sum) ] && echo unchanged";
    let output = enter(&mut again, same).unwrap();
    assert!(
        output.ends_with(&format!("unchanged\r\n{PROMPT}{QUESTION}")),
        "{output}"
    );
}

struct Nothing;
impl Observer<Machine> for Nothing {}

#[test]
#[ignore = "needs an Alpine Linux that alpine/build.sh has built"]
fn a_copied_and_observed_machine_boots_the_same_way() {
    for harts in [1, 4] {
        a_copied_machine_boots_the_same_way(harts);
    }
}

fn a_copied_machine_boots_the_same_way(harts: u8) {
    const PART: u64 = 50_000_000;
    let mut machine = boot(new_disk(), harts).machine().clone();
    let mut other = machine.clone();
    let mut piece = 1;
    // Past the login, with a program that calculates.
    for (part, line) in (0..36).map(|part| match part {
        20 => (part, "root\r"),
        21 => (
            part,
            "python3 -c 'print(sum(i / 3 for i in range(100000)))'\r",
        ),
        _ => (part, ""),
    }) {
        for byte in line.bytes() {
            assert!(machine.send(Input::Serial(byte)) && other.send(Input::Serial(byte)));
        }
        machine.run(PART);
        while other.position() < machine.position() {
            piece = (piece * 48_271) % 0x7fff_ffff;
            let steps = (1 + piece % 2_000_000).min(machine.position() - other.position());
            if piece % 2 == 0 {
                other.run(steps);
            } else {
                other.run_with(steps, &mut Nothing);
            }
            other = other.clone();
        }
        assert!(other == machine, "they differ in part {part}");
    }
    let output = machine.take_output();
    let output = String::from_utf8_lossy(&output);
    assert!(output.contains("1666650000.0"), "{output}");
}
