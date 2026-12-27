//! `rvbranch debug` with commands from a script.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// Doubles the number it reads twice, prints a character, and ends with it.
const PROGRAM: [u32; 7] = [
    0x1000_02b7, // lui t0, 0x10000
    0x0002_a503, // lw a0, 0(t0)
    0x00a5_0533, // add a0, a0, a0
    0x00a5_0533, // add a0, a0, a0
    0x0410_0593, // li a1, 'A'
    0x00b2_8023, // sb a1, 0(t0)
    0x0010_0073, // ebreak
];

fn file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

fn program(name: &str) -> PathBuf {
    let path = file(name);
    let image = PROGRAM.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    path
}

fn debug(path: &Path, commands: &str) -> (String, Output) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rvbranch"))
        .arg("debug")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(commands.as_bytes());
    let output = child.wait_with_output().unwrap();
    (String::from_utf8(output.stdout.clone()).unwrap(), output)
}

/// The texts appear in this order.
#[track_caller]
fn assert_order(text: &str, expected: &[&str]) {
    let mut rest = text;
    for part in expected {
        let at = rest.find(part);
        let at = at.unwrap_or_else(|| panic!("`{part}` is missing or misplaced in:\n{text}"));
        rest = &rest[at + part.len()..];
    }
}

#[test]
fn a_program_is_followed_back_and_given_another_future() {
    let path = program("doubling.bin");
    let (text, output) = debug(
        &path,
        "continue\nanswer 3\nwatch a0\ncontinue\ncontinue\ndelete\ncontinue\nprint a0\n\
         last a0\ngoto last\nset a0 = 100\ncontinue\nprint a0\nmachines\nswitch main.2\n\
         goto end\nprint a0\noutput\n",
    );
    assert_order(
        &text,
        &[
            "reads a number of 4 bytes from 0x10000000",
            "a0 went from 0x0 to 0x3 in step 1",
            "a0 went from 0x3 to 0x6 in step 2",
            "A",
            "ended with exit code 12",
            "0xc = 12",
            "At 3: 0x8000000c",
            "add a0, a0, a0",
            "a0 = 0xc",
            "a0 = 0x64 = 100",
            "The one before the change is `main.2`",
            "ended with exit code 200",
            "= 200",
            "* main ",
            "shares the past of main.2 up to 3",
            "> goto end",
            "0xc = 12",
            "> output\nA",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{text}");
}

#[test]
fn a_saved_run_opens_where_it_was_left_with_its_past() {
    let path = program("saving.bin");
    let saved = file("saving.rvbranch");
    let save = format!(
        "continue\nanswer 5\ncontinue\ngoto 3\nsave {}\n",
        saved.display()
    );
    debug(&path, &save);
    let (text, _) = debug(&saved, "print a0\nback\nprint a0\ngoto end\nprint a0\n");
    assert_order(&text, &["= 10", "= 5", "= 20"]);

    // Running it goes on from its end.
    let run = Command::new(env!("CARGO_BIN_EXE_rvbranch"))
        .arg("run")
        .arg(&saved)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(20));
}

#[test]
fn a_mistake_is_explained_and_makes_a_script_fail() {
    let path = program("mistakes.bin");
    let (text, output) = debug(
        &path,
        "brek 1\nbreak nowhere\ngoto 9\nset 5 = 4\nkey A\nx/3q pc\nwatch 7\ndelete 4\nsend \\q\n",
    );
    assert_order(
        &text,
        &[
            "no command `brek`",
            "no register or symbol called nowhere",
            "position 9 has not been executed; there are 0 to 0",
            "does not name a place that holds a value",
            "has no keyboard",
            "no format `q`",
            "`7` never changes",
            "no stop 4",
            "there are \\n",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn nemu_without_batch_takes_the_commands_of_its_debugger() {
    let path = program("sdb.bin");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rvbranch"))
        .args(["nemu", "--machine", "basic"])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let commands = "si\ninfo r\np $t0 + 1\nx 2 0x80000000\nw $a0\ninfo w\nd 1\nc\nq\n";
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(commands.as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_order(
        &text,
        &[
            "t0 = 0x10000000",
            "sp ",
            "0x10000001",
            "0x80000000  100002b7 0002a503",
            "1: watch $a0",
            "1: watch $a0",
            "reads a number",
        ],
    );
}
