//! `lemu run` as a user calls it.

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
    let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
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

/// Runs a program with this file as its standard input.
fn run_from(arguments: &[&str], program: &PathBuf, input: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lemu"))
        .args(arguments)
        .arg(program)
        .stdin(std::fs::File::open(input).unwrap())
        .output()
        .unwrap()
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
    assert!(text(&missing.stderr).starts_with("lemu: missing.elf: "));
}

#[test]
fn nemu_scripts_get_what_they_expect() {
    let path = program("quit-nemu.bin", &[], 7);
    let log = path.with_extension("log");
    let nemu = |code| {
        let path = program("quit-nemu.bin", &[], code);
        let log = format!("--log={}", log.display());
        let mut command = Command::new(env!("CARGO_BIN_EXE_lemu"));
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

/// Sleeps three times for 100 ms with WFI, or as often as `s0` is set to.
const SLEEP: [u32; 13] = [
    0x0200_42b7, // lui t0, 0x2004
    0x0200_c337, // lui t1, 0x200c
    0x0800_0393, // li t2, 0x80
    0x3043_9073, // csrw mie, t2
    0x0030_0413, // li s0, 3
    0x0002_a223, // sw zero, 4(t0)
    0xff83_2583, // again: lw a1, -8(t1)
    0x000f_4637, // lui a2, 0xf4
    0x00c5_85b3, // add a1, a1, a2
    0x00b2_a023, // sw a1, 0(t0)
    0x1050_0073, // wfi
    0xfff4_0413, // addi s0, s0, -1
    0xfe04_14e3, // bnez s0, again
];

#[test]
fn real_time_also_holds_for_a_program_that_sleeps() {
    let path = program("sleep.bin", &SLEEP, 0);
    let timed = |options: &[&str]| {
        let started = std::time::Instant::now();
        assert_eq!(run(&path, options, "").status.code(), Some(0));
        started.elapsed().as_millis()
    };
    assert!(timed(&["--realtime"]) >= 290);
}

#[cfg(unix)]
#[test]
fn ctrl_c_ends_a_long_pause() {
    let mut body = SLEEP;
    body[4] = 0x7ff0_0413; // li s0, 2047
    let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .args(["run", "--realtime"])
        .arg(program("sleep-long.bin", &body, 0))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let interrupt = |id: u32| {
        Command::new("kill")
            .args(["-INT", &id.to_string()])
            .status()
    };
    assert!(interrupt(child.id()).unwrap().success());
    let started = std::time::Instant::now();
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(started.elapsed().as_secs() < 5);
}

#[test]
fn logging_does_not_change_when_input_arrives() {
    // Ends with 0 if a character is there at once:
    // lui t0, 0xa0000; lbu a0, 0x3fd(t0); andi a0, a0, 1; xori a0, a0, 1; ebreak
    let body = [
        0xa000_02b7,
        0x3fd2_c503,
        0x0015_7513,
        0x0015_4513,
        0x0010_0073,
    ];
    let path = program("ready-nemu.bin", &body, 0);
    let input = path.with_extension("txt");
    std::fs::write(&input, "x").unwrap();
    let input = input.to_str().unwrap();
    let log = format!("--log={}", path.with_extension("log").display());
    for arguments in [&["nemu", "-b"][..], &["nemu", "-b", &log]] {
        let output = run_from(arguments, &path, input);
        assert_eq!(output.status.code(), Some(0), "{arguments:?}");
    }
}

#[test]
fn text_for_a_program_that_reads_numbers_is_refused() {
    // lui t0, 0x10000; lw a0, 0(t0); ebreak
    let path = program("number.bin", &[0x1000_02b7, 0x0002_a503, 0x0010_0073], 0);
    let output = run(&path, &[], "five 5\n");
    assert_eq!(output.status.code(), Some(5));
    assert!(text(&output.stderr).contains("`five` is not a number"));
}

#[test]
fn an_elf_file_keeps_its_width() {
    // The headers of a 32-bit program with one segment, which holds an EBREAK.
    let mut elf = b"\x7fELF\x01\x01\x01".to_vec();
    elf.resize(16, 0);
    elf.extend([2u8, 0, 243, 0]);
    let header = [1, 0x8000_0000u32, 52, 0, 0, 52 | 32 << 16, 1 | 40 << 16, 0];
    let segment = [1u32, 84, 0x8000_0000, 0x8000_0000, 4, 4, 5, 4, 0x0010_0073];
    elf.extend(
        header
            .iter()
            .chain(&segment)
            .flat_map(|word| word.to_le_bytes()),
    );
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("width.elf");
    std::fs::write(&path, elf).unwrap();
    assert_eq!(run(&path, &[], "").status.code(), Some(0));
    let output = run(&path, &["--rv64"], "");
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("--rv64 is for flat images"));
}

#[test]
fn a_machine_that_has_what_is_missing_is_named() {
    let on_basic = |name: &str, instruction| {
        let ended = run(&program(name, &[instruction], 0), &["-m", "basic"], "");
        assert_eq!(ended.status.code(), Some(125));
        text(&ended.stderr).to_owned()
    };
    // csrw satp, x15; sret; sfence.vma
    for instruction in [0x1807_9073, 0x1020_0073, 0x1200_0073] {
        let said = on_basic("needs-supervisor.bin", instruction);
        assert!(
            said.contains("--machine virt has supervisor mode"),
            "{said}"
        );
    }
    // An instruction that no machine has, and a register that none has.
    for instruction in [0xffff_ffff, 0x7c07_9073] {
        let said = on_basic("needs-nothing.bin", instruction);
        assert!(!said.contains("--machine"), "{said}");
    }
}

#[test]
fn floating_point_that_was_not_turned_on_is_explained() {
    // fadd.d fa0, fa0, fa1; csrr t0, fcsr
    for instruction in [0x02b5_7553, 0x0030_22f3] {
        let ended = run(
            &program("float-off.bin", &[instruction], 0),
            &["-m", "virt"],
            "",
        );
        let said = text(&ended.stderr);
        assert!(said.contains("floating point is off"), "{said}");
    }
    // Turned on, but there is no such instruction.
    let code = [0x0000_22b7, 0x3002_a073, 0xffff_ffff];
    let ended = run(&program("float-on.bin", &code, 0), &["-m", "virt"], "");
    assert!(!text(&ended.stderr).contains("floating point"));
}

/// Each hart prints its number. Hart 0 ends the program once all three have.
#[rustfmt::skip]
const HARTS: [u32; 10] = [
    0x1000_02b7, // lui t0, 0x10000
    0x0305_0313, // addi t1, a0, 48
    0x0062_8023, // sb t1, 0(t0)
    0x8000_13b7, // lui t2, 0x80001
    0x0010_0e13, // li t3, 1
    0x01c3_a02f, // amoadd.w zero, t3, (t2)
    0x0030_0e93, // li t4, 3
    0x0005_1063, // 1: bnez a0, 1b
    0x0003_ae03, // lw t3, 0(t2)
    0xffde_1ce3, // bne t3, t4, 1b
];

#[test]
fn several_harts_share_a_machine() {
    let program = program("harts.bin", &HARTS, 0);
    // Also where the clock of the machine follows the real one.
    for options in [&["--harts", "3"][..], &["--harts", "3", "--realtime"]] {
        let output = run(&program, options, "");
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), "012");
    }
    // One alone waits for the others in vain.
    let output = run(&program, &["--limit", "10000"], "");
    assert_eq!(
        (output.status.code(), text(&output.stdout)),
        (Some(124), "0")
    );

    for refused in [
        &["--harts", "0"][..],
        &["--harts", "9"],
        &["--turns", "30"],
        &["--harts", "1", "--seed", "7"],
    ] {
        let output = run(&program, refused, "");
        assert_ne!(output.status.code(), Some(0), "{refused:?}");
        assert!(text(&output.stderr).contains("hart"), "{refused:?}");
    }
}

#[test]
fn turns_and_their_seed_can_be_chosen() {
    let program = program("turns.bin", &HARTS, 0);
    // How long hart 0 waits for the others depends on the order.
    let steps = |options: &[&str]| {
        let output = run(&program, &[&["--harts", "3", "-v"], options].concat(), "");
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let report = text(&output.stderr);
        let (_, rest) = report.split_once("after ").unwrap();
        rest.split_once(" steps").unwrap().0.to_string()
    };
    let usual = steps(&[]);
    assert_eq!(usual, steps(&["--turns", "300", "--seed", "0"]));
    assert_ne!(usual, steps(&["--turns", "30"]));
    assert_ne!(usual, steps(&["--seed", "1"]));
    assert_eq!(steps(&["--seed", "1"]), steps(&["--seed", "1"]));

    let output = run(&program, &["--harts", "2", "--turns", "0"], "");
    assert_ne!(output.status.code(), Some(0));
    assert!(text(&output.stderr).contains("--turns"));
}

#[test]
fn a_run_of_several_harts_is_saved() {
    let program = program("harts-saved.bin", &HARTS, 0);
    let saved = program.with_extension("lemu");
    // Not the usual turns, which a file without them would get as well.
    let turns = ["--harts", "3", "--turns", "30", "--seed", "3"];
    let options = [&turns[..], &["--save", saved.to_str().unwrap()]].concat();
    assert_eq!(run(&program, &options, "").status.code(), Some(0));
    // Opening executes it again and compares the end.
    let output = run(&saved, &[], "");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    // The debugger takes it over with all its harts.
    let output = run(&saved, &["--debug"], "harts\n");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("\n  2  0x"));
}

#[test]
fn a_damaged_saved_run_is_not_taken_for_a_program() {
    let program = program("damaged.bin", &HARTS, 0);
    let saved = program.with_extension("lemu");
    let options = ["--harts", "3", "--save", saved.to_str().unwrap()];
    run(&program, &options, "");
    let whole = std::fs::read(&saved).unwrap();
    let mut newer = whole.clone();
    newer[4] = 0x7f;
    for (bytes, why) in [(&whole[..whole.len() - 1], "damaged"), (&newer, "newer")] {
        std::fs::write(&saved, bytes).unwrap();
        let output = run(&saved, &[], "");
        assert!(
            text(&output.stderr).contains(why),
            "{}",
            text(&output.stderr)
        );
    }
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn xv6_boots_on_three_harts() {
    let xv6 = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/programs/xv6");
    let kernel = PathBuf::from(format!("{xv6}/kernel"));
    let disk = format!("{xv6}/fs.img");
    let options = ["--machine", "virt", "--disk", &disk, "--harts", "3"];
    let options = [&options[..], &["--limit", "1G"]].concat();
    let output = run(&kernel, &options, "echo from the shell\n");
    let printed = text(&output.stdout);
    for expected in ["hart 1 starting", "hart 2 starting", "$ from the shell\n$ "] {
        assert!(printed.contains(expected), "{printed}");
    }
}

/// A run of some steps opens again however many they were.
#[cfg(unix)]
#[test]
fn a_very_long_saved_run_opens_until_ctrl_c_ends_that() {
    let program = program("endless.bin", &[0x0000_006f], 0); // j .
    let path = program.with_extension("lemu");
    let options = ["--limit", "100", "--save", path.to_str().unwrap()];
    assert_eq!(run(&program, &options, "").status.code(), Some(124));
    // As if it had run for as long as a big test of an operating system.
    let mut saved = lemu::Saved::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
    saved.end = 200_000_000_000;
    std::fs::write(&path, saved.to_bytes()).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .arg("run")
        .arg(&path)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(child.try_wait().unwrap().is_none(), "it was refused");
    let interrupt = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    assert!(interrupt.unwrap().success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130));
    let message = text(&output.stderr);
    assert!(message.contains("interrupted while repeating"), "{message}");
    assert!(message.contains("of 200,000,000,000"), "{message}");
}

#[test]
fn a_program_for_aarch64_uses_the_terminal_and_can_be_saved() {
    let programs = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs"
    );
    let program = |name: &str| PathBuf::from(format!("{programs}/{name}.elf"));
    let output = run(&program("echo"), &[], "hello, you.");
    assert_eq!(text(&output.stdout), "HELLO, YOU");
    assert_eq!(output.status.code(), Some(10));

    let saved = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("exceptions.lemu");
    let options = ["--machine", "virt", "--save", saved.to_str().unwrap()];
    let output = run(&program("exceptions"), &options, "");
    let printed = std::fs::read_to_string(format!("{programs}/exceptions.txt")).unwrap();
    assert_eq!(
        (text(&output.stdout), output.status.code()),
        (&*printed, Some(7))
    );
    let output = run(&saved, &[], "");
    assert_eq!(
        (text(&output.stdout), output.status.code()),
        (&*printed, Some(7))
    );

    // The same with several cores, whose turns are part of the saved run.
    let printed = std::fs::read_to_string(format!("{programs}/cores.txt")).unwrap();
    let saved = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cores.lemu");
    let options = ["--harts", "3", "--turns", "9", "--seed", "4"];
    let save = ["--save", saved.to_str().unwrap()];
    let output = run(&program("cores"), &[&options[..], &save].concat(), "");
    assert_eq!(text(&output.stdout), printed);
    let output = run(&saved, &[], "");
    assert_eq!(
        (text(&output.stdout), output.status.code()),
        (&*printed, Some(0))
    );

    for (options, reason) in [
        (["--machine", "nemu"], "no board for AArch64 called nemu"),
        (["--memory", "2T"], "too many"),
        (["--args", "x"], "not an AM program"),
    ] {
        let output = run(&program("serial"), &options, "");
        assert!(
            text(&output.stderr).contains(reason),
            "{options:?}: {output:?}"
        );
    }
    let output = run(&program("serial"), &["--rv64"], "");
    assert!(text(&output.stderr).contains("says its width itself"));
}

#[test]
fn each_board_has_a_name_that_can_be_asked_for() {
    let programs = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs"
    );
    let calls = PathBuf::from(format!("{programs}/calls.elf"));
    let output = run(&calls, &["--machine", "virt-gicv3"], "");
    let printed = std::fs::read_to_string(format!("{programs}/calls.txt")).unwrap();
    assert_eq!(
        (text(&output.stdout), output.status.code()),
        (&*printed, Some(31))
    );
    let riscv = program("no-gic", &[], 0);
    let output = run(&riscv, &["--machine", "virt-gicv3"], "");
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("virt-gicv3"), "{output:?}");

    let help = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .args(["run", "--help"])
        .output()
        .unwrap();
    let help = text(&help.stdout);
    let riscv = lemu::riscv::Board::ALL.iter().map(|b| (b.name, b.about));
    let aarch64 = lemu::aarch64::Board::ALL.iter().map(|b| (b.name, b.about));
    let mut lines = help.lines();
    for (name, about) in riscv.chain(aarch64) {
        // A terminal of a common width does not have all of the text in one line.
        let first = about.split(' ').next().unwrap();
        let is_line = |line: &&str| {
            let mut words = line.split_whitespace();
            line.starts_with("  ") && words.next() == Some(name) && words.next() == Some(first)
        };
        assert!(lines.any(|line| is_line(&line)), "{name}: {help}");
    }
}

#[test]
fn a_ram_disk_and_a_command_line_are_for_new_machines_of_aarch64() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let write = |name: &str, contents: &[u8]| {
        let path = folder.join(name);
        std::fs::write(&path, contents).unwrap();
        path
    };
    let refused = |program: &PathBuf, options: &[&str], reason: &str| {
        let output = run(program, options, "");
        assert_eq!(output.status.code(), Some(1), "{options:?}");
        let error = text(&output.stderr);
        assert!(error.contains(reason), "{options:?}: {error}");
    };
    let (disk, empty) = (write("initrd", b"abc"), write("empty", b""));
    let initrd = ["--initrd", disk.to_str().unwrap()];
    let append = ["--append", "quiet"];

    let serial = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs/serial.elf"
    ));
    let saved = folder.join("initrd.lemu");
    let save = ["--save", saved.to_str().unwrap()];
    let output = run(&serial, &[initrd, append, save].concat(), "");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(run(&saved, &[], "").stdout, output.stdout);
    refused(&saved, &initrd, "has its machine and arguments already");
    refused(&saved, &append, "has its machine and arguments already");
    refused(&serial, &["--initrd", empty.to_str().unwrap()], "is empty");
    refused(&serial, &["--initrd", "missing"], "missing: ");

    let riscv = program("no-kernel.bin", &[], 0);
    refused(&riscv, &initrd, "takes no RAM disk");
    refused(&riscv, &append, "takes no command line");
}

#[test]
fn a_kernel_is_given_a_ram_disk_and_a_command_line() {
    let programs = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs"
    );
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let kernel = PathBuf::from(format!("{programs}/image.bin"));
    let printed = std::fs::read_to_string(format!("{programs}/image.txt")).unwrap();
    let (disk, saved) = (folder.join("image.initrd"), folder.join("image.lemu"));
    std::fs::write(&disk, "a text from the RAM disk\nand its last line\n").unwrap();
    let options = [
        "--initrd",
        disk.to_str().unwrap(),
        "--append",
        "console=ttyAMA0 name=\"two words\"",
    ];
    let output = run(&kernel, &options, "");
    assert_eq!(text(&output.stdout), printed);
    assert_eq!(output.status.code(), Some(0), "{output:?}");

    let save = ["--save", saved.to_str().unwrap()];
    let output = run(&kernel, &[&options[..], &save].concat(), "");
    assert_eq!(text(&output.stdout), printed);
    let output = run(&saved, &[], "");
    assert_eq!(text(&output.stdout), printed);
    assert_eq!(output.status.code(), Some(0), "{output:?}");

    for (program, options, reason) in [
        (&saved, &options[..2], "has its machine and arguments"),
        (&saved, &options[2..], "has its machine and arguments"),
        (&kernel, &["--rv64"], "this is a kernel for AArch64"),
    ] {
        let output = run(program, options, "");
        assert_eq!(output.status.code(), Some(1));
        let error = text(&output.stderr);
        assert!(error.contains(reason), "{options:?}: {error}");
    }
}
