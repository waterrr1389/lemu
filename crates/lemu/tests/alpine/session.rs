//! What Alpine Linux has to do on a machine of any kind. The disk is one that
//! `disk.sh` has made.

use lemu::{Boot, Execution, Inspect, Observer, Source, Stop};
use std::{process::Command, time::Instant};

const LOGIN: &str = "localhost login: ";
const PROMPT: &str = "localhost:~# ";
/// The shell asks the terminal where the cursor is after each prompt.
const QUESTION: &str = "\x1b[6n";

/// A machine with somebody at its terminal.
struct Session<M: Boot + Inspect> {
    run: Execution<M>,
    /// Everything that was printed so far.
    printed: String,
}

impl<M: Boot + Inspect> Session<M> {
    fn new(source: &Source) -> Self {
        Self {
            run: Execution::new(source.machine().unwrap().1),
            printed: String::new(),
        }
    }

    /// Types a line, unless it is empty, and gives what is printed until something
    /// asks for the next one. An error if the machine ends instead.
    fn enter(&mut self, line: &str) -> Result<String, String> {
        if !line.is_empty() {
            for byte in line.bytes().chain(*b"\r") {
                assert!(self.run.send(M::serial(byte)));
            }
        }
        let mut output = String::new();
        for _ in 0..40_000 {
            let stop = self.run.run(200_000);
            let new = self.run.take_output();
            let new = String::from_utf8_lossy(&new);
            output += &new;
            self.printed += &new;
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

    #[track_caller]
    fn check(&mut self, line: &str, expected: &str) {
        let from = self.run.position();
        let output = self.enter(line).unwrap();
        println!("{} steps: {line}", self.run.position() - from);
        assert!(output.contains(expected), "{line}: {output}");
    }
}

fn contents(machine: &impl Inspect) -> Vec<u8> {
    let disk = machine.disk().unwrap();
    let mut image = vec![0; disk.size().unwrap() as usize];
    assert!(disk.read(0, &mut image));
    image
}

/// Logs in, works, switches the machine off and boots another one from its disk.
/// `architecture` is what Linux calls it. Gives what each of the two boots printed.
pub fn it_works_and_keeps_its_files<M: Boot + Inspect>(
    source: Source,
    architecture: &str,
) -> [String; 2] {
    let start = Instant::now();
    let harts = source.harts;
    let mut first = Session::<M>::new(&source);
    let output = first.enter("").unwrap();
    assert!(output.contains("Welcome to Alpine Linux"), "{output}");
    first.enter("root").unwrap();
    println!(
        "{}, harts: {harts}: a shell after {} steps and {:.1} s",
        source.board,
        first.run.position(),
        start.elapsed().as_secs_f64()
    );
    first.check("cat /etc/alpine-release; id", "uid=0(root)");
    first.check("uname -m", &format!("\n{architecture}\r\n"));
    first.check("nproc", &format!("{harts}\r\n"));
    first.check("cat /proc/cpuinfo", &format!("processor\t: {}", harts - 1));
    first.check("rc-status -a | grep syslog", "started");
    first.check(
        "seq 1000 | awk '{ s += $1 / 8 } END { print s }'",
        "62562.5",
    );
    first.check("apk info -W /usr/bin/python3", "is owned by python3-");
    first.check(
        "apk verify --help >/dev/null 2>&1; apk audit --system | grep -c /usr/",
        "0\r\n",
    );

    // Square roots and sums are the same wherever they are rounded correctly.
    let sum = (1..=20_000).fold(0.0, |sum, i| sum + f64::from(i).sqrt() / 3.0);
    let program =
        "import math; s = 0.0\nfor i in range(1, 20001): s += math.sqrt(i) / 3.0\nprint(s)";
    first.check(
        &format!("printf '{}' > sum.py", program.replace('\n', "\\n")),
        "",
    );
    first.check("python3 sum.py", &format!("{sum:?}\r\n"));
    // Four at a time do not disturb each other.
    first.check(
        "for i in 1 2 3 4; do python3 sum.py & done > sums; wait; sort -u sums | wc -l; wc -l < sums",
        "1\r\n4\r\n",
    );
    first.check(
        "sqlite3 -list data.db 'create table t(x real); with recursive n(i) as \
         (select 1 union all select i + 1 from n where i < 5000) \
         insert into t select i / 4.0 from n; select avg(x), count(*) from t; \
         pragma integrity_check;'",
        "625.125|5000\r\nok\r\n",
    );
    first.check(
        "sync; sha256sum data.db | cut -c1-64 > data.sum; cat data.sum",
        "",
    );
    first.enter("poweroff").unwrap();
    let end = first.enter("").unwrap_err();
    assert!(end.contains("reboot: Power down"), "{end}");

    // Another judge finds the disk in order, with the same files.
    let image = contents(first.run.machine());
    let path = std::env::temp_dir().join(format!("lemu-alpine-{}", std::process::id()));
    std::fs::write(&path, &image).unwrap();
    let check = Command::new("e2fsck").arg("-fn").arg(&path).output();
    let output = check.expect("e2fsck is installed");
    std::fs::remove_file(&path).unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");

    // The next machine goes on with them.
    let mut second = Session::<M>::new(&Source {
        disk: Some(image),
        ..source
    });
    second.enter("").unwrap();
    second.enter("root").unwrap();
    let same = "[ $(sha256sum data.db | cut -c1-64) = $(cat data.sum) ] && echo unchanged";
    let output = second.enter(same).unwrap();
    assert!(
        output.ends_with(&format!("unchanged\r\n{PROMPT}{QUESTION}")),
        "{output}"
    );
    [first.printed, second.printed]
}

struct Nothing;
impl<M: Inspect> Observer<M> for Nothing {}

/// Runs a machine next to one that is copied at irregular places and observed half of
/// the time, and compares them after each of `parts`. At the beginning of the part
/// `login` somebody logs in, and in the next one starts a program that calculates.
pub fn a_copied_and_observed_machine_boots_the_same_way<M: Boot + Inspect>(
    source: &Source,
    parts: u64,
    login: u64,
) {
    const PART: u64 = 50_000_000;
    let mut machine: M = source.machine().unwrap().1;
    let mut other = machine.clone();
    let mut piece = 1;
    for part in 0..parts {
        let line = if part == login {
            "root\r"
        } else if part == login + 1 {
            "python3 -c 'print(sum(i / 3 for i in range(100000)))'\r"
        } else {
            ""
        };
        for byte in line.bytes() {
            assert!(machine.send(M::serial(byte)) && other.send(M::serial(byte)));
        }
        machine.run_with(PART, &mut ());
        while other.position() < machine.position() {
            piece = (piece * 48_271) % 0x7fff_ffff;
            let steps = (1 + piece % 2_000_000).min(machine.position() - other.position());
            if piece % 2 == 0 {
                other.run_with(steps, &mut ());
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
