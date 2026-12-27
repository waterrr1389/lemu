//! `rvbranch run` as a user calls it.

use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

/// Prints the characters it receives, until a `.`, and ends with code 3.
const ECHO: [u32; 9] = [
    0x1000_02b7, // lui t0, 0x10000
    0x02e0_0313, // li t1, '.'
    0x0052_c383, // wait: lbu t2, 5(t0)
    0x0013_f393, // andi t2, t2, 1
    0xfe03_8ce3, // beqz t2, wait
    0x0002_c503, // lbu a0, 0(t0)
    0x00a2_8023, // sb a0, 0(t0)
    0xfe65_16e3, // bne a0, t1, wait
    0x0000_0000,
];

/// Writes a program that ends with `li a0, code; ebreak`, and returns its path.
fn program(name: &str, body: &[u32], code: u32) -> PathBuf {
    let end = [code << 20 | 0x513, 0x0010_0073];
    let image = body.iter().chain(&end).flat_map(|word| word.to_le_bytes());
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    path
}

fn run(path: &PathBuf, options: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rvbranch"))
        .arg("run")
        .arg(path)
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A program that ends early closes the pipe.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn the_serial_line_is_the_terminal_and_the_exit_code_is_passed_on() {
    let path = program("echo-npc.bin", &ECHO[..8], 3);
    let output = run(&path, &[], "hello.");
    assert_eq!(text(&output.stdout), "hello.");
    assert_eq!(text(&output.stderr), "");
    assert_eq!(output.status.code(), Some(3));

    let input = path.with_extension("txt");
    std::fs::write(&input, "from a file.").unwrap();
    let output = run(&path, &["--input", input.to_str().unwrap()], "");
    assert_eq!(text(&output.stdout), "from a file.");
}

#[test]
fn a_limit_ends_a_program_that_waits_forever() {
    let path = program("wait-npc.bin", &ECHO[..8], 0);
    let output = run(&path, &["--limit", "10K"], "no end");
    assert_eq!(output.status.code(), Some(124));
    assert!(text(&output.stderr).contains("after 10,000 steps"));
}

#[test]
fn an_error_names_the_machine_that_would_work() {
    // lui t0, 0xa0000; sb t0, 0x3f8(t0)
    let path = program("serial.bin", &[0xa000_02b7, 0x3e52_8c23], 0);
    let output = run(&path, &[], "");
    assert_eq!(output.status.code(), Some(125));
    let error = text(&output.stderr);
    assert!(
        error.contains("0xa00003f8") && error.contains("--machine nemu"),
        "{error}"
    );
    let output = run(&path, &["--machine", "nemu"], "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn numbers_answer_the_port() {
    // lui t0, 0x10000; lw a1, 0(t0); lw a2, 0(t0); add a0, a1, a2; ebreak
    let body = [
        0x1000_02b7,
        0x0002_a583,
        0x0002_a603,
        0x00c5_8533,
        0x0010_0073,
    ];
    let output = run(&program("add.bin", &body, 0), &[], "40\n0x2");
    assert_eq!(output.status.code(), Some(42), "{}", text(&output.stderr));
}

#[test]
fn a_file_that_cannot_run_is_explained() {
    let missing = run(&PathBuf::from("missing.elf"), &[], "");
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).starts_with("rvbranch: missing.elf: "));
}

#[test]
fn nemu_scripts_get_what_they_expect() {
    let path = program("quit-nemu.bin", &[], 7);
    let log = path.with_extension("log");
    let nemu = |code| {
        let path = program("quit-nemu.bin", &[], code);
        let log = format!("--log={}", log.display());
        let mut command = Command::new(env!("CARGO_BIN_EXE_rvbranch"));
        command
            .args(["nemu", "-b", &log])
            .arg(path)
            .output()
            .unwrap()
    };
    let good = nemu(0);
    assert_eq!(good.status.code(), Some(0));
    assert!(text(&good.stdout).contains("HIT GOOD TRAP"));
    let bad = nemu(7);
    assert_eq!(bad.status.code(), Some(1));
    assert!(text(&bad.stdout).contains("HIT BAD TRAP"));
    let log = std::fs::read_to_string(log).unwrap();
    assert_eq!(
        log,
        "0x80000000: 00 70 05 13 li a0, 7\n0x80000004: 00 10 00 73 ebreak\n"
    );
}
