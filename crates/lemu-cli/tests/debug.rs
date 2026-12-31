//! `lemu debug` with commands from a script.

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
    debug_with(&[], path, commands)
}

fn debug_with(options: &[&str], path: &Path, commands: &str) -> (String, Output) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .arg("debug")
        .args(options)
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
    let saved = file("saving.lemu");
    let save = format!(
        "continue\nanswer 5\ncontinue\ngoto 3\nsave {}\n",
        saved.display()
    );
    debug(&path, &save);
    let (text, _) = debug(&saved, "print a0\nback\nprint a0\ngoto end\nprint a0\n");
    assert_order(&text, &["= 10", "= 5", "= 20"]);

    // Running it goes on from its end.
    let run = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .arg("run")
        .arg(&saved)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(20));
}

#[test]
fn a_variable_is_watched_in_its_own_size() {
    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../studio/demo/monitor.elf"
    ));
    let (text, _) = debug(
        path,
        "watch alarms\nwatch window\nwatch window + 4\nwatch *(window + 4)\nwatch 7\n",
    );
    assert_order(
        &text,
        &[
            "`watch u32[alarms]` follows the value there",
            "`watch *window` follows the value there",
            "`watch *(window + 4)` follows the value there",
            "1: watch *(window + 4)",
            "`7` never changes",
        ],
    );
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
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

/// `main` calls `twice` with 21, which calls `add`; the sum is stored and
/// loaded again.
const CALLS: [u32; 19] = [
    0x8000_1137, // 00: lui sp, 0x80001
    0x0100_00ef, // 04: jal main
    0x0000_0013, // 08: nop
    0x0010_0073, // 0c: ebreak
    0x0000_0013, // 10: nop
    0xff01_0113, // 14: main: addi sp, sp, -16
    0x0011_2623, // 18: sw ra, 12(sp)
    0x0150_0513, // 1c: li a0, 21
    0x0140_00ef, // 20: jal twice
    0x00a1_2423, // 24: sw a0, 8(sp)
    0x0081_2503, // 28: lw a0, 8(sp)
    0x00c1_2083, // 2c: lw ra, 12(sp)
    0x0000_8067, // 30: ret
    0x0000_8293, // 34: twice: mv t0, ra
    0x0005_0593, // 38: mv a1, a0
    0x0080_00ef, // 3c: jal add
    0x0002_8067, // 40: jr t0
    0x00b5_0533, // 44: add: add a0, a0, a1
    0x0000_8067, // 48: ret
];

#[test]
fn calls_are_steps_and_values_have_origins() {
    let path = file("calls.bin");
    // The jump to main lands on its nop.
    let image = CALLS.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    let (text, output) = debug(
        &path,
        "break 0x80000044\ncontinue\nstack\nout\nout\nstep 2\norigin a0\nback-next 3\n\
         back-out\ngoto 0\nnext 2\nout\n",
    );
    assert_order(
        &text,
        &[
            "Stopped at 1",
            "> stack\n#0 ",
            "0x80000044",
            "#1 ",
            "0x8000003c",
            "#2 ",
            "0x80000020",
            "#3 ",
            "0x80000004",
            "> out\n0x80000040",
            "> out\n0x80000024",
            "> origin a0\na0 = 0x2a: copied",
            "lw a0, 8(sp)",
            "= 0x2a: copied",
            "sw a0, 8(sp)",
            "a0 = 0x2a: computed from a0 = 0x15, a1 = 0x15",
            "add a0, a0, a1",
            // Over the call of twice, to where it is made.
            "> back-next 3\n0x80000020",
            "> back-out\n0x80000004",
            "> next 2\nStopped at 1",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{text}");
}

#[test]
fn two_futures_are_compared_where_they_part() {
    let (text, _) = debug(
        &program("comparing.bin"),
        "continue\nanswer 3\nstep\nfork other\nset a0 = 1\ncontinue\nswitch main\ncontinue\ncompare\n\
         compare main\nlast sp + 0x80000004\nset sp + 0x80000004 = 77\nset pc = 0x80000004\n",
    );
    assert_order(
        &text,
        &[
            "The same history up to 2.",
            "First step with another effect:",
            "main ",
            "a0 = 0x6",
            "other ",
            "a0 = 0x2",
            "At their ends (main, other):",
            "a0: 0xc, 0x4",
            "`main` is this machine itself; its other future is `other`",
            "sp + 0x80000004 has had its value since the start",
            "sp + 0x80000004 = 0x4d",
            "pc = 0x80000004",
        ],
    );
}

#[test]
fn a_comparison_says_so_if_nothing_that_it_lists_differs() {
    let (text, _) = debug(
        &program("comparing-inputs.bin"),
        "fork other\nanswer 3\ncompare main\n",
    );
    assert_order(
        &text,
        &[
            "At their ends (other, main):",
            "registers and memory are the same",
        ],
    );
}

#[test]
fn a_call_that_took_long_is_still_one_step_back() {
    const LONG: [u32; 9] = [
        0x8000_1137, // 00: lui sp, 0x80001
        0x0080_00ef, // 04: jal start
        0x0010_0073, // 08: ebreak
        0x0010_0337, // 0c: start: lui t1, 0x100
        0x0080_02ef, // 10: jal t0, 0x18
        0x0010_0073, // 14: ebreak
        0xfff3_0313, // 18: addi t1, t1, -1
        0xfe03_1ee3, // 1c: bnez t1, 0x18
        0x0002_8067, // 20: jr t0
    ];
    let path = file("long.bin");
    let image = LONG.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    let (text, _) = debug(
        &path,
        "break 0x80000014\ncontinue\nstack\nback-next\nback-next\ngoto end\nback-out\n",
    );
    assert_order(
        &text,
        &[
            "Stopped at 1",
            "#0 ",
            "at 2,097,157",
            "#1 ",
            "0x80000004",
            "at 1",
            "> back-next\n0x80000010",
            "> back-next\n0x8000000c",
            "> back-out\n0x80000004",
        ],
    );
}

/// Listens to interrupts, whose handler only counts them.
const INTERRUPTED: [u32; 12] = [
    0x0000_0297, // 00: auipc t0, 0
    0x0282_8293, // 04: addi t0, t0, 0x28
    0x3052_9073, // 08: csrw mtvec, t0
    0xfff0_0293, // 0c: li t0, -1
    0x3042_a073, // 10: csrs mie, t0
    0x3004_6073, // 14: csrsi mstatus, 8
    0x0000_0013, // 18: nop
    0x0000_0013, // 1c: nop
    0x0000_0013, // 20: nop
    0x0000_006f, // 24: j 0x24
    0x0015_0513, // 28: handler: addi a0, a0, 1
    0x3020_0073, // 2c: mret
];

/// As a step forward goes over it, and a step back in GDB.
#[test]
fn a_step_back_over_calls_goes_over_an_interrupt_too() {
    let path = file("interrupted.bin");
    let image = INTERRUPTED.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    // Two interrupts come one after the other, at 0x1c.
    let (text, _) = debug(
        &path,
        "step 7\ninterrupt 7\ninterrupt 3\nmark before\nnext\nprint a0\nprint step\n\
         back-next\nprint step\nback-next\nprint step\n\
         goto 13\nback-next 2\nprint step\n\
         goto 13\nback\nback\nprint step\nback-next\nprint step\nback-next\nprint step\n\
         goto 12\nback-out\nprint step\n",
    );
    assert_order(
        &text,
        &[
            "> next\n0x80000020",
            "> print a0\n0x2",
            "> print step\n0xe = 14",
            // The instruction before, with both handlers behind it.
            "> back-next\n0x8000001c",
            "> print step\n0xd = 13",
            "> back-next\n0x80000018",
            "> print step\n0x6 = 6",
            "> back-next 2\n0x80000014",
            "> print step\n0x5 = 5",
            // `back` goes into the handler, and from its first instruction the
            // place that it interrupted is one step away.
            "> back\n0x8000002c",
            "> back\n0x80000028",
            "> print step\n0xb = 11",
            "> back-next\n0x8000001c",
            "> print step\n0xa = 10",
            "> back-next\n0x80000018",
            "> print step\n0x6 = 6",
            "> back-out\n0x8000001c",
            "> print step\n0xa = 10",
        ],
    );
}

#[test]
fn options_that_the_debugger_would_ignore_are_refused() {
    let output = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .args(["nemu", "--limit", "5"])
        .arg(program("ignored.bin"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("need --batch"));
}

#[test]
fn code_is_what_is_fetched_even_if_loads_go_elsewhere() {
    let path = file("firmware.bin");
    let image: Vec<u8> = [0x0000_0013_u32, 0x0010_0513, 0x0000_006f]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    std::fs::write(&path, image).unwrap();
    // Loads are those of supervisor mode, which has other memory at the start of
    // RAM. Its page tables follow the program.
    let (text, _) = debug_with(
        &["--machine", "virt"],
        &path,
        "set *0x80001010 = 0x20000801\nset *0x80002000 = 0x201000c7\n\
         set *0x80400004 = 0x00200513\nset pmpaddr0 = -1\nset pmpcfg0 = 31\n\
         set satp = 8 << 60 | 0x80001\nset mstatus = 1 << 17 | 1 << 11\n\
         step\nx/i pc\nx/w pc\nstep\n",
    );
    assert_order(
        &text,
        &[
            "> step\n",
            "li a0, 1",
            "> x/i pc\n",
            "li a0, 1",
            "> x/w pc\n",
            "00200513",
            "> step\n",
            "a0 = 0x1",
        ],
    );
}

#[test]
fn addresses_are_those_of_the_program() {
    let path = file("paged.bin");
    let image: Vec<u8> = [
        0x4000_1537_u32, // lui a0, 0x40001
        0x0050_0593,     // li a1, 5
        0x08b5_3023,     // sd a1, 128(a0)
        0x0000_006f,     // j .
    ]
    .iter()
    .flat_map(|word| word.to_le_bytes())
    .collect();
    std::fs::write(&path, image).unwrap();
    // Loads and stores as in supervisor mode, where the second gigabyte is RAM.
    // Instructions are still fetched without translation.
    let (text, _) = debug_with(
        &["--machine", "virt"],
        &path,
        "set pmpaddr0 = -1\nset pmpcfg0 = 31\nset *0x80001008 = 0x200000c7\n\
         set satp = 8 << 60 | 0x80001\nset mstatus = 1 << 17 | 1 << 11\n\
         print *0x40001008\nprint p64[0x80001008]\nprint *0x7fffffff8\n\
         watch *0x40001080\ncontinue\nlast p64[0x80001080]\norigin 0x40001080\n\
         delete\nreverse\naccess 0x40001080\ncontinue\nset *0x40001080 = 6\nprint p8[0x80001080]\n",
    );
    assert_order(
        &text,
        &[
            "> print *0x40001008\n0x200000c7",
            "> print p64[0x80001008]\n0x200000c7",
            "there is no memory at 0x7fffffff8",
            "*0x40001080 went from 0x0 to 0x5",
            "sd a1, 128(a0)",
            "wrote 0x5 to 0x40001080 (8 bytes), physical 0x80001080",
            "a constant in the program",
            "wrote 0x5 to 0x40001080",
            "> set *0x40001080 = 6",
            "> print p8[0x80001080]\n0x6",
        ],
    );
}

#[test]
fn a_frame_never_has_the_name_of_other_code() {
    let monitor = concat!(env!("CARGO_MANIFEST_DIR"), "/../../studio/demo/monitor.elf");
    // `main` returns to a place that called nothing, as a new process does from
    // the function that made it.
    let (text, _) = debug_with(
        &["--machine", "virt"],
        Path::new(monitor),
        "set u32[main] = 0x8067\nset *0x80300000 = 0x13\nset ra = 0x80300000\n\
         set pc = main\nstack\nstep 2\nstack\n",
    );
    let (before, after) = text.rsplit_once("> stack").unwrap();
    assert!(before.contains("#0   main "), "{before}");
    assert!(after.contains("#0   0x80300004 "), "{after}");
}

#[test]
fn a_value_may_be_wider_than_the_registers() {
    let monitor = concat!(env!("CARGO_MANIFEST_DIR"), "/../../studio/demo/monitor.elf");
    let (text, _) = debug_with(
        &["--machine", "virt"],
        Path::new(monitor),
        "set fa0 = 1.5\nprint fa0 >> 32\nprint fa0 + 0xffffffff\nprint a0 - 1\n\
         set u64[0x80300000] = 0xffffffff\nprint u64[0x80300000]\n",
    );
    assert_order(
        &text,
        &[
            "> print fa0 >> 32\n0x3ff80000 = 1073217536\n",
            "> print fa0 + 0xffffffff\n0x3ff80000ffffffff = 4609434222908669951\n",
            "> print a0 - 1\n0xffffffff = 4294967295 = -1\n",
            // It is negative only as a number of 32 bits.
            "u64[0x80300000] = 0xffffffff = 4294967295\n",
            "> print u64[0x80300000]\n0xffffffff = 4294967295\n",
        ],
    );
}

#[test]
fn a_stop_never_asks_about_the_memory_of_another_process() {
    let demo = concat!(env!("CARGO_MANIFEST_DIR"), "/../../studio/demo");
    let monitor = format!("{demo}/monitor.elf");
    // Both at 0x10000. Memory gets the first page of one of them.
    let programs = ["monitor", "race"].map(|name| format!("{demo}/{name}.elf@-0x7fff0000"));
    let [first, second] = &programs;
    let options = ["--user-symbols", first, "--user-symbols", second];
    let (text, _) = debug_with(
        &[&["--machine", "virt"], &options[..]].concat(),
        Path::new(&monitor),
        "set u32[0x80301000] = 0x200c0801\nset u32[0x80302040] = 0x200000df\n\
         set pmpaddr0 = -1\nset pmpcfg0 = 31\nset satp = 1 << 31 | 0x80301\n\
         set mstatus = 0\nset mepc = 0x10000\nset u32[0x80300000] = 0x30200073\n\
         set pc = 0x80300000\nstep\n\
         break monitor.elf:main if *monitor.elf:limit == 0 && *race.elf:_start == 1\n\
         watch *(monitor.elf:stack + 0x1000)\n\
         watch *monitor.elf:limit\n",
    );
    assert_order(
        &text,
        &[
            "0x00010000 <_start>",
            "_start is in the program race.elf, which this process does not run",
            "needs a variable of monitor.elf that is in memory now",
            "1: watch *monitor.elf:limit",
        ],
    );
}

#[test]
fn a_stop_is_not_missed_or_repeated_where_its_memory_is_out_of_view() {
    let monitor = concat!(env!("CARGO_MANIFEST_DIR"), "/../../studio/demo/monitor.elf");
    // A system that only enters a process, and gets its first page fault. The process
    // does not see the memory of the system.
    let user = format!("{monitor}@-0x7fff0000");
    let (text, _) = debug_with(
        &["--machine", "virt", "--user-symbols", &user],
        Path::new(monitor),
        "set u32[0x80300000] = 0x30200073\nset u32[0x80300010] = 0x0000006f\n\
         set u32[0x80301000] = 0x200c0801\nset u32[0x80302040] = 0x200000df\n\
         set pmpaddr0 = -1\nset pmpcfg0 = 31\n\
         set satp = 1 << 31 | 0x80301\nset mstatus = 0\nset mepc = 0x10000\n\
         set mtvec = 0x80300010\nset pc = 0x80300000\n\
         when u32[0x80300010] != 0\ncontinue 200\ngoto start\n\
         break monitor.elf:_start if u32[0x80300010] != 0\ncontinue 200\n\
         when u32[0x80300010] == 0\n",
    );
    assert_order(
        &text,
        &[
            // It held from the beginning.
            "> continue 200\n0x80300010 ",
            "> goto start",
            "> continue 200\nStopped at 2: monitor.elf:_start if u32[0x80300010] != 0, \
             whose condition cannot be asked here: there is no memory at 0x80300010\n",
            "0x00010000 <_start> ",
            "Error: `u32[0x80300010] == 0` needs memory at 0x80300010, which is not there now",
        ],
    );
}

#[test]
fn a_user_program_has_names_in_its_own_process_only() {
    let monitor = concat!(env!("CARGO_MANIFEST_DIR"), "/../../studio/demo/monitor.elf");
    // The program runs a second time, in user mode at 0x10000. An mret goes
    // there.
    let user = format!("{monitor}@-0x7fff0000");
    let (text, _) = debug_with(
        &["--machine", "virt", "--user-symbols", &user],
        Path::new(monitor),
        "print monitor.elf:_start\nbreak monitor.elf:_start\n\
         set u32[0x80300000] = 0x30200073\nset u32[0x80301000] = 0x200c0801\n\
         set u32[0x80302040] = 0x200000df\nset pmpaddr0 = -1\nset pmpcfg0 = 31\n\
         set satp = 1 << 31 | 0x80301\nset mstatus = 0\nset mepc = 0x10000\n\
         set pc = 0x80300000\ncontinue\nstack\nprint monitor.elf:_start\nprint _start\n\
         break _start\nstep\ntrace 1\nreverse\nback\nx/1i 0x80000000\nhelp add-user-symbols\n",
    );
    assert_order(
        &text,
        &[
            "_start is in the program monitor.elf, which this process does not run",
            "0x00010000 <_start> in processes of monitor.elf",
            "Stopped at 1: monitor.elf:_start\n0x00010000 <_start> ",
            "#0   _start               0x00010000 <_start>",
            "> print monitor.elf:_start\n0x10000",
            // The name alone is that of the system.
            "> print _start\n0x80000000",
            "2: break _start, 0x80000000 <_start>\n",
            "0x00010000 <_start> ",
            "Stopped at 1: monitor.elf:_start",
            "0x80300000 ",
            "0x80000000 <_start>",
            "never gets a wrong name",
        ],
    );
}

#[cfg(unix)]
#[test]
fn a_request_to_end_is_followed_at_the_prompt_and_in_a_run() {
    use std::{io::BufRead, io::BufReader, os::unix::process::ExitStatusExt};
    let path = file("debug-loop.bin");
    std::fs::write(&path, 0x0000_006f_u32.to_le_bytes()).unwrap(); // j .
    let path = path.to_str().unwrap();
    let load = format!(
        "{}\n",
        serde_json::json!({"id": 1, "method": "load", "params": {"path": path}})
    );
    let run = r#"{"id": 2, "method": "run", "params": {"steps": "1000G"}}"#;
    for (arguments, input) in [
        (vec!["debug", path], String::new()),
        (vec!["debug", path], "continue\n".into()),
        (vec!["serve"], load.clone()),
        (vec!["serve"], format!("{load}{run}\n")),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
            .args(&arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Its input stays open, so that this does not end it.
        let mut requests = child.stdin.take().unwrap();
        requests.write_all(input.as_bytes()).unwrap();
        // The first line says that it has begun.
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        lines.next().unwrap().unwrap();
        let id = child.id().to_string();
        assert!(Command::new("kill").arg(id).status().unwrap().success());
        let status = child.wait().unwrap();
        assert!(
            status.code() == Some(143) || status.signal() == Some(15),
            "{arguments:?} {input}: {status}"
        );
    }
}

#[test]
fn floating_point_registers_hold_numbers() {
    let path = file("float.bin");
    let image: Vec<u8> = [
        0x0000_22b7_u32, // lui t0, 2
        0x3002_a073,     // csrs mstatus, t0
        0x02b5_7653,     // fadd.d fa2, fa0, fa1
        0x0010_0073,     // ebreak
    ]
    .iter()
    .flat_map(|word| word.to_le_bytes())
    .collect();
    std::fs::write(&path, image).unwrap();
    let (text, _) = debug_with(
        &["--machine", "virt"],
        &path,
        "registers\nset fa0 = 1.5\nset fa1 = 0x4000000000000000\nset fa3 = 0.5f\n\
         watch fa2\ncontinue\ntrace 1\nprint fa2\nregisters fa3\nfloats\n",
    );
    let registers = text.split("> set").next().unwrap();
    assert!(registers.contains("t6") && !registers.contains("fa0"));
    assert_order(
        &text,
        &[
            "fa0 = 0x3ff8000000000000 = 1.5",
            "fa1 = 0x4000000000000000 = 2.0",
            "fa3 = 0xffffffff3f000000 = 0.5f",
            "fa2 went from 0x0 = 0.0 to 0x400c000000000000 = 3.5",
            "fadd.d fa2, fa0, fa1",
            "fa2 = 0x400c000000000000 = 3.5",
            "> print fa2\n0x400c000000000000 = 3.5",
            "> registers fa3\n0xffffffff3f000000 = 0.5f",
            "fa2  400c000000000000 3.5",
        ],
    );
}

#[test]
fn every_future_is_seen_from_above() {
    let path = program("above.bin");
    let (text, _) = debug(
        &path,
        "answer 3\ncontinue\ngoto 3\nset a0 = 100\ncontinue\nblickwinkel\n",
    );
    let line = |name: &str| {
        let mut lines = text
            .lines()
            .skip_while(|line| !line.starts_with("Seen from"));
        lines
            .find(|line| line.get(2..).is_some_and(|rest| rest.starts_with(name)))
            .unwrap()
    };
    // The one that was changed left the other one halfway.
    let (kept, changed) = (line("main.2 "), line("main "));
    assert!(kept.contains("──") && !kept.contains('└'), "{text}");
    assert!(
        changed.starts_with('*') && changed.contains("  └──"),
        "{text}"
    );
    assert_order(&text, &["main.2  ─", "* main ", "└"]);
}

/// Each hart, whose number is in `a0`, calls a function that adds one to a counter
/// of all, and then goes round for ever.
const HARTS: [u32; 7] = [
    0x8000_13b7, // lui t2, 0x80001
    0x0010_0e13, // li t3, 1
    0x00c0_00ef, // jal 1f
    0x0010_0093, // li ra, 1
    0x0000_006f, // 2: j 2b
    0x01c3_a02f, // 1: amoadd.w zero, t3, (t2)
    0x0000_8067, // ret
];

fn harts(name: &str) -> PathBuf {
    let path = file(name);
    let image = HARTS.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    path
}

/// Hart 1 waits for an interrupt, while the others go round.
const SLEEPER: [u32; 6] = [
    0x0015_4513, // 00: xori a0, a0, 1
    0x0005_1863, // 04: bnez a0, 14
    0x3044_6073, // 08: csrsi mie, 8
    0x1050_0073, // 0c: wfi
    0x0000_006f, // 10: j 10
    0x0000_006f, // 14: j 14
];

#[test]
fn a_hart_that_waits_for_an_interrupt_is_shown_as_asleep() {
    let path = file("sleeper.bin");
    let image = SLEEPER.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    let commands = "hart 1\nstep 3\nharts\nstep\nharts\ninterrupt 3\nharts\n";
    let (text, _) = debug_with(&THREE_HARTS, &path, commands);
    let lists: Vec<_> = text.split("> harts\n").skip(1).collect();
    let asleep = |list: &str| {
        let lines = list.lines().take(3);
        let asleep = lines.map(|line| line.ends_with("  (asleep)"));
        asleep.collect::<Vec<_>>()
    };
    assert_eq!(asleep(lists[0]), [false; 3], "{text}");
    assert_eq!(asleep(lists[1]), [false, true, false], "{text}");
    assert!(lists[1].contains("* 1  0x80000010"), "{text}");
    assert_eq!(asleep(lists[2]), [false; 3], "{text}");
}

const THREE_HARTS: [&str; 4] = ["--harts", "3", "--turns", "2"];

#[test]
fn one_of_several_harts_is_looked_at_and_stepped() {
    let path = harts("harts.bin");
    let (text, output) = debug_with(
        &THREE_HARTS,
        &path,
        "hart 1\nstep 2\nprint t3\nharts\n\
         mark now\nhart 0\nstack\nback-out\ngoto now\nhart 2\nstep 1\nback\nhart 1\nback 2\n\
         print t3\nstep 3\nnext\nback-next\nstep\nstack\nout\nback\nback-out\n",
    );
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert_order(
        &text,
        &[
            "> hart 1\nhart 1 0x80000000",
            "hart 1 0x80000000",
            "t2 = 0x80001000",
            "hart 1 0x80000004",
            "t3 = 0x1",
            "\nhart 1 0x80000008",
            "> print t3\n0x1 = 1",
            "> harts\n  0  0x",
            "\n* 1  0x80000008",
            "\n  2  0x",
            // Hart 0 has come further, and does not make the next step.
            "> stack\n#0",
            "0x80000018",
            "#1",
            "0x80000008",
            "> back-out\nhart 0 0x80000008",
            "> goto now",
            "\nhart 1 0x80000008",
            "> step 1\n",
            "hart 2 0x80000008",
            "ra = 0x8000000c",
            "> back\nhart 2 0x80000008",
            // It had made one more step meanwhile.
            "> hart 1\nhart 1 0x80000014",
            "> back 2\nhart 1 0x80000004",
            "> print t3\n0x0 = 0",
            "> step 3",
            "\nhart 1 0x80000018",
            "> next\nhart 1 0x8000000c",
            "> back-next\nhart 1 0x80000008",
            "> step",
            "\nhart 1 0x80000014",
            "> stack\n#0",
            "#1",
            "0x80000008",
            "> out\nhart 1 0x8000000c",
            "> back\nhart 1 0x80000018",
            "> back-out\nhart 1 0x80000008",
        ],
    );
}

/// Compared with the list of all steps.
#[test]
fn a_step_back_over_a_call_is_one_of_the_same_hart() {
    let path = harts("harts-back.bin");
    let mut returned = 0;
    for seed in ["1", "2", "3", "4"] {
        let options = [&THREE_HARTS[..], &["--seed", seed]].concat();
        let (text, _) = debug_with(&options, &path, "continue 40\ntrace 40\n");
        let steps: Vec<(u8, u64)> = text
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                words.next()?.parse::<u64>().ok()?;
                let hart = words.nth(1)?.parse().ok()?;
                let pc = words.next()?.strip_prefix("0x")?;
                Some((hart, u64::from_str_radix(pc, 16).ok()?))
            })
            .collect();
        assert_eq!(steps.len(), 40, "{text}");
        let mut commands = String::from("continue 40\n");
        let mut expected = vec![];
        for position in 1..=40 {
            for hart in 0..3 {
                let mut own = steps[..position].iter().rev().filter(|step| step.0 == hart);
                let Some(&(_, last)) = own.next() else {
                    continue;
                };
                returned += usize::from(
                    last == 0x8000_0018 && steps.get(position).is_some_and(|next| next.0 != hart),
                );
                let to = if last == 0x8000_0018 {
                    0x8000_0008
                } else {
                    last
                };
                commands += &format!("goto {position}\nhart {hart}\nback-next\n");
                expected.push(format!("> back-next\nhart {hart} {to:#010x} "));
            }
        }
        let (text, output) = debug_with(&options, &path, &commands);
        assert_eq!(output.status.code(), Some(0), "{text}");
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_order(&text, &expected);
    }
    // Where another hart steps next, too.
    assert!(returned > 2, "{returned}");
}

#[test]
fn a_stop_goes_over_to_the_hart_that_caused_it() {
    let path = harts("harts-stops.bin");
    let (text, output) = debug_with(
        &THREE_HARTS,
        &path,
        "hart 2\nwatch ra\nwatch u32[0x80001000]\nhart 0\nstops\ndelete 2\n\
         continue\nmark here\nhart 0\ncontinue\ngoto here\nreverse\n\
         delete\nbreak 0x80000018 if a0 == 1\ncontinue\nlast t3\ngoto last\n\
         hart 3\n",
    );
    assert_order(
        &text,
        &[
            "1: watch ra, on hart 2\n2: watch u32[0x80001000]\n",
            // Of all the harts that call, this one.
            "> continue\nStopped at 1: ra went from 0x0 to 0x8000000c in step",
            "Looking at hart 2 now, no longer at hart 0.\nhart 2 0x80000014",
            "> hart 0\nhart 0 ",
            "> continue\nStopped at 1: ra went from 0x8000000c to 0x1",
            "hart 2 0x80000010",
            "> goto here\nhart 2 0x80000014",
            "> reverse\nStopped at 1: ra went from 0x0 to 0x8000000c",
            "\nhart 2 0x80000008",
            "Stopped at 3: 0x80000018 if a0 == 1\nLooking at hart 1 now",
            "At 7: hart 1 0x80000004",
            "> goto last\nhart 1 0x80000004",
            "from 0 to 2",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn a_run_of_several_harts_is_saved_and_opened_by_the_debugger() {
    let path = harts("harts-kept.bin");
    let saved = file("harts-kept.lemu");
    let commands = format!("hart 1\nstep 4\nharts\nsave {}\n", saved.display());
    let (text, _) = debug_with(&THREE_HARTS, &path, &commands);
    let harts = |text: &str| -> Vec<String> {
        let (_, list) = text.split_once("> harts\n").unwrap();
        list.lines().take(3).map(|line| line[2..].into()).collect()
    };
    let (again, output) = debug(&saved, "harts\nback\n");
    assert_eq!(output.status.code(), Some(0), "{again}");
    assert_eq!(harts(&text), harts(&again));

    let (_, output) = debug_with(&["--harts", "2"], &saved, "");
    assert_ne!(output.status.code(), Some(0));
}

#[test]
fn one_hart_is_not_talked_about() {
    let path = program("alone.bin");
    let (text, _) = debug(&path, "answer 1\nstep\nwatch a0\nstops\nstack\nback\n");
    assert!(!text.contains("hart"), "{text}");
    let (text, output) = debug(&path, "harts\nhart 1\n");
    assert_order(&text, &["* 0  0x80000000", "only hart 0"]);
    assert_eq!(output.status.code(), Some(1));
}

const AARCH64: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../lemu/tests/aarch64-programs"
);

/// A process is run twice at the same addresses. The system stores into its memory by
/// the physical address.
#[test]
fn a_system_call_is_followed_between_address_spaces() {
    let path = PathBuf::from(format!("{AARCH64}/spaces.elf"));
    let commands = "break fill\ncontinue\ncontinue\nstack\nfinish\nstack\n\
                    last *0x500008\nprint *0x500008\ngoto 150\nprint *0x500008\n\
                    last *0x500008\n";
    let (text, output) = debug(&path, commands);
    assert_order(
        &text,
        &[
            "#0   fill",
            "#1   handle_exception",
            "#2   vectors",
            "entered by a trap",
            "#3   add                  0x00400048",
            "#4   program              0x00400014",
            "> finish",
            "> stack",
            "#0   entry",
            "#2   add                  0x00400048",
            "> last *0x500008",
            "<fill+0x14>",
            "str x8, [x0]",
            "wrote 0x29 to 0x4020a008 <spaces+0x7008>",
            "> print *0x500008\n0x29 = 41",
            // The same address in the first space.
            "> goto 150",
            "0x28 = 40",
            "wrote 0x28 to",
        ],
    );
    assert!(output.status.success());
}

/// The process asks the system to add the squares of 1 to 4, and has 10 for that
/// of 3. The system adds in `add`, which it calls for each `svc`.
#[test]
fn a_wrong_argument_of_a_system_call_is_followed_and_corrected() {
    let path = PathBuf::from(format!("{AARCH64}/calls.elf"));
    let saved = file("calls.lemu");
    let commands = format!(
        "break add if x0 == 10\ncontinue\nlast x0\norigin x0\nstack\nfork fixed\n\
         set x0 = 9\ncontinue\noutput\ncompare main\nmachines\ngoto 545\nprint x0\n\
         save {}\nswitch main\nprint x0\ndelete\ncontinue\noutput\ninterrupt 64\n",
        saved.display()
    );
    let (text, output) = debug(&path, &commands);
    assert_order(
        &text,
        &[
            "calls.elf on virt",
            "Stopped at 1: add if x0 == 10",
            "<add>",
            // The handler has loaded it from where the entry of the exception left
            // it.
            "> last x0",
            "<handle_exception+0x",
            "ldr x0, [x0]",
            "> origin x0",
            "ldr x0, [x0]",
            "stp x0, x1, [sp]",
            "x0 = 0xa: computed from nzcv = 0x60000000, x8 = 0x9",
            "<square+0x",
            "cinc x0, x8, eq",
            "> stack",
            "#0   add",
            "#1   handle_exception",
            "#2   entry",
            "#3   vectors",
            "entered by a trap",
            "#4   process",
            "> fork fixed",
            "> set x0 = 9",
            "The program ended with exit code 30.",
            "> output\n1 5 14 30\n",
            "> compare main",
            "The same history up to 545.",
            "They printed different things.",
            "x0:",
            "elr_el1:",
            "<sum>",
            "* fixed        at 1,204 of 1,204, shares the past of main up to 545",
            "> print x0\n0x9 = 9",
            "> print x0\n0xa = 10",
            "The program ended with exit code 31.",
            "> output\n1 5 15 31\n",
        ],
    );
    let errors = String::from_utf8_lossy(&output.stderr).into_owned() + &text;
    assert!(
        errors.contains("shared peripheral interrupts 0 to 63"),
        "{errors}"
    );

    let commands = "print x0\nback\ngoto end\noutput\nreverse\nprint pc\n";
    let (text, _) = debug(&saved, commands);
    assert_order(
        &text,
        &[
            "calls.elf on virt",
            "<add>",
            "> print x0\n0x9 = 9",
            "> back",
            "bl add",
            "> output\n1 5 14 30\n",
            "This is the start of the recording.",
            "0x40200000",
        ],
    );
}

/// A half of a vector register has bits and no number of floating point.
#[test]
fn the_halves_of_vector_registers_are_shown_and_changed() {
    let path = PathBuf::from(format!("{AARCH64}/calls.elf"));
    let commands = "set v0.lo = 10\nprint v0.lo\nset v31.hi = 0xfedcba9876543210\nfloats\n\
                    print v31.hi\nregisters\nlast v0.lo\n";
    let (text, output) = debug(&path, commands);
    assert!(output.status.success());
    assert_order(
        &text,
        &[
            "> print v0.lo\n0xa = 10\n",
            "> floats\nv0.lo  000000000000000a   v0.hi  0000000000000000\n",
            "\nv31.lo 0000000000000000   v31.hi fedcba9876543210\n",
            "> print v31.hi\n0xfedcba9876543210",
            "> registers\nx0 ",
            "> last v0.lo\n",
        ],
    );
    let floats = text.split("> floats\n").nth(1).unwrap();
    let floats = floats.split("> ").next().unwrap();
    assert_eq!(floats.trim_end().lines().count(), 32, "{floats}");
    let registers = text.split("> registers\n").nth(1).unwrap();
    assert!(!registers.split("> ").next().unwrap().contains("v0"));
}

/// Two cores add 1 to a balance three times each, without a lock. It ends at 5, and
/// `last` leads to the store of the one core that overwrote what the other had added.
#[test]
fn an_update_that_two_cores_make_at_once_is_found_going_back() {
    let path = PathBuf::from(format!("{AARCH64}/race.elf"));
    let order = ["--harts", "2", "--seed", "2", "--turns", "30"];
    let commands = "break wrong\ncontinue\nprint x0\nharts\nlast balance\ngoto last\n\
                    last balance\ngoto last\nharts\nhart 0\nlast x9\nprint x9\n\
                    continue\nharts\n";
    let (text, output) = debug_with(&order, &path, commands);
    assert_order(
        &text,
        &[
            "Stopped at 1: wrong\nhart 0 ",
            "0x5 = 5",
            "* 0  ",
            "<wrong>",
            "  1  ",
            "(off)",
            // The store that made it wrong, and the one before it, which had already
            // stored the same.
            "> last balance\nAt 87: hart 0 ",
            "wrote 0x5 to ",
            "> last balance\nAt 70: hart 1 ",
            "wrote 0x5 to ",
            "> goto last\nLooking at hart 1 now, no longer at hart 0.",
            // The first core is between its load and its store there.
            "> harts\n  0  ",
            "<deposit+0x8>",
            "* 1  ",
            "<deposit+0xc>",
            "(steps next)",
            "> last x9\nAt 64: hart 0 ",
            "read 0x4 from ",
            "> print x9\n0x4 = 4",
            "> continue\nStopped at 1: wrong\nhart 0 ",
            "(off)",
        ],
    );
    assert!(output.status.success());
}

#[test]
fn a_core_is_followed_from_off_to_on_and_off_again() {
    let path = PathBuf::from(format!("{AARCH64}/race.elf"));
    let start = "until 0x40201128\n";
    let commands = format!("{start}harts\nstep\nharts\nhart 1\nlast x0\n");
    let (text, _) = debug_with(&["--harts", "2"], &path, &commands);
    assert_order(
        &text,
        &[
            "> harts\n* 0  0x40201128 <main+0x28>",
            "  1  0x00000000",
            "(off)",
            "> step\n",
            "hvc #0x0",
            "started hart 1 at 0x40200fa8 <core_start>",
            "> harts\n* 0  0x4020112c",
            "  1  0x40200fa8 <core_start>",
            // Its first argument comes from the core that started it.
            "> last x0\nAt 16: hart 0 ",
        ],
    );

    // The same call turns the only core off, with another number.
    let commands = format!("{start}set x0 = 0x84000002\nstep\nharts\ncontinue\n");
    let (text, _) = debug(&path, &commands);
    let expected = ["(off)", "The program has turned the hart off."];
    assert_order(&text, &expected);
}
