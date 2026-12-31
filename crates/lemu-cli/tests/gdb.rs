//! `lemu gdb` with a real GDB, which `LEMU_GDB` can name:
//! `cargo test -p lemu-cli --test gdb -- --ignored`.
//!
//! With `LEMU_GDB_SERVER=qemu` the same tests ask the GDB server of QEMU, an
//! independent reference. What a program does is the same there, and so is what
//! GDB says about it. Tests of what only LeMU does pass over it.
//!
//! Tests with xv6 need `LEMU_XV6=DIR`, where DIR is from `tests/xv6/build.sh`,
//! and are for release builds.

use std::{
    ffi::OsStr,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const LEDGER: &str = "ledger.elf";
const LEDGER_32: &str = "ledger32.elf";
const CALLS: &str = "calls.elf";
const LEDGER_AARCH64: &str = "ledger-aarch64.elf";
/// The directory of the program, which its debug information starts from.
const SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/gdb");
const GDB_FOR_RISCV: &str = "riscv64-linux-gnu-gdb";
/// Much longer than anything here takes.
const PATIENCE: Duration = Duration::from_secs(60);

/// What a process prints, collected while it runs.
struct Output {
    text: Arc<Mutex<Vec<u8>>>,
    reader: JoinHandle<()>,
}

impl Output {
    fn of(mut from: impl Read + Send + 'static) -> Self {
        let text = Arc::new(Mutex::new(Vec::new()));
        let shared = text.clone();
        let reader = thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(count @ 1..) = from.read(&mut bytes) {
                shared.lock().unwrap().extend(&bytes[..count]);
            }
        });
        Self { text, reader }
    }

    fn so_far(&self) -> String {
        String::from_utf8_lossy(&self.text.lock().unwrap()).into()
    }

    #[track_caller]
    fn wait_for(&self, expected: &str) {
        let started = Instant::now();
        while !self.so_far().contains(expected) {
            let text = self.so_far();
            assert!(started.elapsed() < PATIENCE, "no {expected:?} in:\n{text}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn all(self) -> String {
        self.reader.join().unwrap();
        String::from_utf8_lossy(&self.text.lock().unwrap()).into()
    }
}

/// Whether the process ended by itself, within the time that is reasonable.
fn ends(child: &mut Child) -> bool {
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > PATIENCE {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Whether QEMU takes the place of LeMU.
fn is_qemu() -> bool {
    match std::env::var("LEMU_GDB_SERVER").as_deref() {
        Err(_) | Ok("lemu") => false,
        Ok("qemu") => true,
        Ok(name) => panic!("LEMU_GDB_SERVER is lemu or qemu, not {name}"),
    }
}

/// Whether a test does not apply because QEMU is asked, and says why.
fn only_lemu(reason: &str) -> bool {
    if is_qemu() {
        eprintln!("skipped with QEMU: {reason}");
    }
    is_qemu()
}

/// A running `lemu gdb`, or QEMU.
struct Server {
    child: Child,
    port: u16,
    /// The console of the machine.
    output: Output,
    input: ChildStdin,
    _errors: Output,
}

impl Server {
    fn start(program: &Path) -> Self {
        Self::with_disk(program, None)
    }

    fn with_disk(program: &Path, disk: Option<&Path>) -> Self {
        Self::with_harts(program, disk, 1)
    }

    fn with_harts(program: &Path, disk: Option<&Path>, harts: u8) -> Self {
        let harts = harts.to_string();
        if is_qemu() {
            return Self::start_qemu(program, disk, &harts);
        }
        let mut options = vec!["--harts".as_ref(), harts.as_ref()];
        if let Some(disk) = disk {
            options.extend(["--disk".as_ref(), disk.as_os_str()]);
        }
        Self::with_options(program, &options)
    }

    fn with_options(program: &Path, options: &[&OsStr]) -> Self {
        let mut lemu = Command::new(env!("CARGO_BIN_EXE_lemu"));
        lemu.arg("gdb").arg(program).args(["--port", "0"]);
        Self::spawn(lemu.args(options), |line| {
            line.strip_prefix("Waiting for gdb on 127.0.0.1:")
        })
    }

    fn start_qemu(program: &Path, disk: Option<&Path>, harts: &str) -> Self {
        const ELF_CLASS: usize = 4;
        // QEMU says which port it chose only when it waits for a connection.
        // Choosing one for it could give two tests the same.
        let socket = "socket,id=gdb,host=127.0.0.1,port=0,server=on,wait=on,nodelay=on";
        let mut qemu = if is_aarch64(program) {
            let mut qemu = Command::new("qemu-system-aarch64");
            qemu.args(["-cpu", "cortex-a57", "-semihosting", "-nic", "none"]);
            qemu
        } else {
            let bits = match std::fs::read(program).unwrap()[ELF_CLASS] {
                1 => 32,
                _ => 64,
            };
            let mut qemu = Command::new(format!("qemu-system-riscv{bits}"));
            qemu.args(["-bios", "none"]);
            qemu
        };
        qemu.args(["-machine", "virt", "-display", "none"])
            .args(["-serial", "stdio", "-monitor", "none", "-smp", harts])
            .args(["-S", "-chardev", socket, "-gdb", "chardev:gdb"])
            .arg("-kernel")
            .arg(program);
        if let Some(disk) = disk {
            // As xv6's Makefile does, but the file stays as it is.
            let drive = "if=none,format=raw,id=x0,snapshot=on,file=";
            qemu.args(["-global", "virtio-mmio.force-legacy=false"])
                .args([
                    "-device",
                    "virtio-blk-device,drive=x0,bus=virtio-mmio-bus.0",
                ])
                .args(["-drive", &format!("{drive}{}", disk.display())]);
        }
        Self::spawn(&mut qemu, |line| {
            let (_, address) = line.split_once("disconnected:tcp:127.0.0.1:")?;
            Some(address.split_once(',')?.0)
        })
    }

    /// Starts a server, whose first line of errors has the port.
    fn spawn(command: &mut Command, port: impl Fn(&str) -> Option<&str>) -> Self {
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut errors: BufReader<ChildStderr> = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        errors.read_line(&mut line).unwrap();
        let port = port(line.trim()).and_then(|port| port.parse().ok());
        Self {
            port: port.unwrap_or_else(|| panic!("no port in {line:?}")),
            output: Output::of(child.stdout.take().unwrap()),
            input: child.stdin.take().unwrap(),
            _errors: Output::of(errors),
            child,
        }
    }

    fn ledger() -> Self {
        Self::start(&Path::new(SOURCES).join(LEDGER))
    }

    fn xv6() -> Self {
        Self::xv6_on(1)
    }

    fn xv6_on(harts: u8) -> Self {
        let tree = xv6();
        let (kernel, disk) = (tree.join("kernel/kernel"), tree.join("fs.img"));
        Self::with_harts(&kernel, Some(&disk), harts)
    }

    /// Types into the console of the machine.
    fn enter(&mut self, text: &str) {
        self.input.write_all(text.as_bytes()).unwrap();
        self.input.flush().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The tree of xv6 with everything built.
fn xv6() -> PathBuf {
    let folder = std::env::var("LEMU_XV6").expect("LEMU_XV6 names a folder");
    std::fs::canonicalize(folder).unwrap()
}

fn is_aarch64(program: &Path) -> bool {
    const ELF_MACHINE: usize = 18;
    const AARCH64: u8 = 183;
    let program = std::fs::read(Path::new(SOURCES).join(program)).unwrap();
    program[ELF_MACHINE] == AARCH64
}

/// The GDB to use, where `own` is one that knows only the processor in question.
fn gdb_program(own: &str) -> String {
    if let Ok(name) = std::env::var("LEMU_GDB") {
        return name;
    }
    let works = |name: &str| {
        let version = Command::new(name).arg("--version").output();
        version.is_ok_and(|output| output.status.success())
    };
    let names = [own, "gdb-multiarch", "gdb"];
    let name = names.into_iter().find(|name| works(name));
    name.expect("no GDB for the program; LEMU_GDB can name one")
        .to_string()
}

/// A GDB that is connected and carries out commands.
struct Gdb {
    child: Child,
    output: Output,
    errors: Output,
}

impl Gdb {
    fn start(server: &Server, program: &Path, commands: &[&str]) -> Self {
        let own = if is_aarch64(program) {
            "aarch64-linux-gnu-gdb"
        } else {
            GDB_FOR_RISCV
        };
        let mut gdb = Self::command(own, Path::new(SOURCES));
        gdb.arg(program)
            .args(["-ex", &format!("target remote 127.0.0.1:{}", server.port)]);
        Self::spawn(gdb, commands)
    }

    /// As in the course: GDB is started in the tree without a program, and
    /// xv6's own `.gdbinit` does the rest.
    fn xv6(server: &Server, commands: &[&str]) -> Self {
        let tree = xv6();
        let settings = std::fs::read_to_string(tree.join(".gdbinit.tmpl-riscv")).unwrap();
        assert!(settings.contains(":1234"), "{settings}");
        // Its Makefile fills the port in, too.
        let settings = settings.replace(":1234", &format!(":{}", server.port));
        let name = format!("xv6-{}.gdbinit", server.port);
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::write(&file, settings).unwrap();
        let mut gdb = Self::command(GDB_FOR_RISCV, &tree);
        gdb.arg("-x").arg(file);
        Self::spawn(gdb, commands)
    }

    fn command(own: &str, directory: &Path) -> Command {
        let mut gdb = Command::new(gdb_program(own));
        // Neither the user's settings nor the network matter here, and a GDB
        // may be installed without the files that its Python needs.
        gdb.args(["-nx", "-batch"])
            .args(["-iex", "set debuginfod enabled off"])
            .args(["-iex", "set python print-stack none"])
            .args(["-ex", "set width 0"])
            .current_dir(directory);
        gdb
    }

    fn spawn(mut gdb: Command, commands: &[&str]) -> Self {
        for command in commands {
            // `set trace-commands` prints them elsewhere in newer versions.
            gdb.args(["-ex", &format!("echo +{command}\\n"), "-ex", command]);
        }
        let mut child = gdb
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            output: Output::of(child.stdout.take().unwrap()),
            errors: Output::of(child.stderr.take().unwrap()),
            child,
        }
    }

    /// As Ctrl-C in its terminal does.
    fn interrupt(&self) {
        let pid = self.child.id().to_string();
        let kill = Command::new("kill").args(["-INT", &pid]).status();
        assert!(kill.unwrap().success());
    }

    /// The commands with what they printed, and the errors.
    #[track_caller]
    fn finish(mut self) -> (String, String) {
        let ended = ends(&mut self.child);
        if !ended {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let (output, errors) = (self.output.all(), self.errors.all());
        assert!(ended, "GDB is stuck after:\n{output}\n{errors}");
        (output, errors)
    }
}

/// Runs the commands with the program that keeps a ledger.
#[track_caller]
fn debug(server: &Server, commands: &[&str]) -> (String, String) {
    Gdb::start(server, Path::new(LEDGER), commands).finish()
}

/// As `debug`, from `main` on, with a past that GDB can go back to. LeMU always
/// has one. With QEMU, GDB records it by itself, which needs GDB 17.
#[track_caller]
fn debug_past(server: &Server, commands: &[&str]) -> String {
    debug(server, &with_past(commands)).0
}

fn with_past<'a>(commands: &[&'a str]) -> Vec<&'a str> {
    let mut all = vec!["tbreak main", "continue"];
    if is_qemu() {
        all.push("record full");
    }
    all.extend(commands);
    all
}

/// Runs the commands with the program that keeps a ledger, for AArch64.
#[track_caller]
fn debug_aarch64(commands: &[&str]) -> (String, String) {
    let server = Server::start(&Path::new(SOURCES).join(LEDGER_AARCH64));
    Gdb::start(&server, Path::new(LEDGER_AARCH64), commands).finish()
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
#[ignore = "needs GDB"]
fn a_program_waits_at_its_start_with_registers_and_memory() {
    if only_lemu("it starts in its own ROM") {
        return;
    }
    let server = Server::ledger();
    let (text, errors) = debug(
        &server,
        &[
            "info registers",
            "print ledger",
            "print *favourite->next",
            "x/s favourite->owner",
            "x/2i $pc",
            "print *(int *) 0",
            "print favourite->balance",
        ],
    );
    assert_order(
        &text,
        &[
            "_start () at ./start.S:",
            "+info registers",
            "ra  ",
            "sp  ",
            "t6  ",
            "pc             0x80000000\t0x80000000 <_start>",
            "= {receipts = {0, 0, 0, 0, 0, 0, 0, 0}, limit = 5000, total = 0}",
            "\"savings\", balance = 0, deposits = 0, next = 0x0}",
            "\"wages\"",
            "=> 0x80000000 <_start>:\tauipc\tsp,",
            "+print *(int *) 0",
            // The connection survived the mistake.
            "= 1000",
        ],
    );
    assert!(
        errors.contains("Cannot access memory at address 0x0"),
        "{errors}"
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_breakpoint_shows_the_calls_and_their_arguments() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "break deposit",
            "continue",
            "backtrace",
            "print *account",
            "finish",
            "continue",
            "print *account",
            "delete",
            "finish",
            "finish",
        ],
    );
    assert_order(
        &text,
        &[
            "Breakpoint 1 at 0x",
            "Breakpoint 1, deposit (account=0x80001020 <wages>, amount=10) at ./ledger.c:",
            "#0  deposit (account=0x80001020 <wages>, amount=10)",
            "#1  0x",
            "in pay (account=0x80001020 <wages>, day=1)",
            "#2  0x",
            "in main ()",
            "\"wages\", balance = 1000, deposits = 0, next = 0x80001000 <savings>}",
            "+finish",
            "pay (account=0x80001020 <wages>, day=1)",
            "+continue",
            "Breakpoint 1, deposit (account=0x80001000 <savings>, amount=20)",
            "\"savings\", balance = 0,",
            "+finish",
            "pay (account=0x80001000 <savings>, day=2)",
            "+finish",
            "in main ()",
            "Value returned is $3 = 20",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_breakpoint_can_be_conditional_or_temporary() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "break deposit if amount == 70",
            "continue",
            "print amount",
            "print ledger.total",
            "tbreak print_number",
            "continue",
            "print value",
            "info breakpoints",
        ],
    );
    assert_order(
        &text,
        &[
            "Breakpoint 1, deposit",
            "$1 = 70",
            "$2 = 210",
            "Temporary breakpoint 2, print_number (value=550)",
            "$3 = 550",
            "stop only if amount == 70",
            "breakpoint already hit 1 time",
        ],
    );
    let (_, list) = text.split_once("+info breakpoints").unwrap();
    assert!(!list.contains("print_number"), "{list}");
}

#[test]
#[ignore = "needs GDB"]
fn steps_follow_the_lines_of_the_source() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "break pay",
            "continue",
            "next",
            "next",
            "print ledger.total",
            "continue",
            "next",
            "step",
            "step",
            "print account->balance",
            "print $before = $pc",
            "stepi",
            "print $pc - $before == 2 || $pc - $before == 4",
        ],
    );
    assert_order(
        &text,
        &[
            "Breakpoint 1, pay (account=0x80001020 <wages>, day=1)",
            "int amount = day * 10;",
            "+next",
            "deposit(account, amount);",
            // Over the call, which did its work.
            "+next",
            "return amount;",
            "$1 = 10",
            "Breakpoint 1, pay (account=0x80001000 <savings>, day=2)",
            "+next",
            "deposit(account, amount);",
            // Into it.
            "+step",
            "deposit (account=0x80001000 <savings>, amount=20)",
            "account->balance += amount;",
            "+step",
            "account->deposits++;",
            "$2 = 20",
            "+stepi",
            "$4 = 1",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_watchpoint_finds_who_writes() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "watch ledger.limit",
            "continue",
            "backtrace",
            "print day",
            "continue",
            "print day",
        ],
    );
    assert_order(
        &text,
        &[
            "Hardware watchpoint 1: ledger.limit",
            // Not by the days before, which write next to it.
            "Hardware watchpoint 1: ledger.limit",
            "Old value = 5000",
            "New value = 90",
            "#0  main () at ./ledger.c:",
            "$1 = 8",
            "Old value = 90",
            "New value = 429496729690",
            "$2 = 9",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn reading_and_a_place_behind_a_pointer_can_be_watched() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "rwatch favourite",
            "continue",
            "backtrace",
            "delete",
            "break deposit",
            "continue",
            "delete",
            "watch -l account->balance",
            "continue",
            "continue",
            "print *account",
            "delete",
            "awatch ledger.total",
            "continue",
            "continue",
        ],
    );
    assert_order(
        &text,
        &[
            "Hardware read watchpoint 1: favourite",
            "Value = (struct account *) 0x80001020 <wages>",
            "#0  0x",
            "in main ()",
            "Hardware watchpoint 3: -location account->balance",
            "Old value = 1000",
            "New value = 1010",
            // The day after belongs to the other account.
            "Old value = 1010",
            "New value = 1040",
            "deposits = 1,",
            "Hardware access (read/write) watchpoint 4: ledger.total",
            "Value = 30",
            "Old value = 30",
            "New value = 60",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn values_can_be_changed_before_going_on() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "break deposit",
            "continue",
            "set variable amount = 1010",
            "set variable ledger.limit = -7",
            "set variable savings = wages",
            "print savings",
            "print $s1 = 0x123456789abcdef0",
            "print/x $s1",
            "delete",
            "break print_number",
            "continue",
            "print value",
        ],
    );
    assert_order(
        &text,
        &[
            "\"wages\", balance = 1000, deposits = 0, next = 0x80001000 <savings>}",
            "= 0x123456789abcdef0",
            // 1000 more than without the change.
            "Breakpoint 2, print_number (value=1550)",
            "= 1550",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_running_program_can_be_interrupted() {
    let server = Server::ledger();
    let gdb = Gdb::start(
        &server,
        Path::new(LEDGER),
        &[
            "break main",
            "continue",
            "set variable endless = 1",
            "continue",
            "backtrace",
            "print endless",
            "set variable endless = 0",
            "advance halt", // which is in _start
            "print $a0",
        ],
    );
    server.output.wait_for("550\n");
    gdb.interrupt();
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Program received signal SIGINT, Interrupt.",
            "in main ()",
            "+print endless",
            "= 1",
            "_start () at ./start.S:",
            "= 0",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn the_machine_can_still_be_seen_after_the_program_ended() {
    if only_lemu("EBREAK does not end a program there") {
        return;
    }
    let server = Server::ledger();
    let (text, errors) = debug(&server, &["continue", "print ledger.total", "print $a0"]);
    assert_order(&text, &["+continue", "+print ledger.total", "= 550", "= 0"]);
    // GDB prints what the server says to one of them.
    let all = text + &errors;
    assert!(all.contains("ended with exit code 0"), "{all}");
    server.output.wait_for("550\n");
}

#[test]
#[ignore = "needs GDB"]
fn a_second_gdb_is_told_why_it_cannot_connect() {
    if only_lemu("it does not say so") {
        return;
    }
    let server = Server::ledger();
    let first = Gdb::start(
        &server,
        Path::new(LEDGER),
        &[
            "break main",
            "continue",
            "set variable endless = 1",
            "continue",
            "print ledger.total",
        ],
    );
    server.output.wait_for("550\n");
    let (_, errors) = debug(&server, &[]);
    assert!(errors.contains("another GDB is connected"), "{errors}");
    first.interrupt();
    let (text, _) = first.finish();
    assert_order(&text, &["SIGINT", "= 550"]);
    let (text, _) = debug(&server, &["print ledger.total"]);
    assert_order(&text, &["= 550"]);
}

#[test]
#[ignore = "needs GDB"]
fn a_machine_outlives_the_connection_however_gdb_leaves() {
    if only_lemu("it runs on without GDB") {
        return;
    }
    let server = Server::ledger();
    // Whether GDB leaves by itself or is told to.
    debug(&server, &["break print_number", "continue"]);
    let (text, _) = debug(&server, &["print value", "detach"]);
    assert_order(&text, &["print_number (value=550)", "$1 = 550"]);
    // Nothing is left of the breakpoints of the one before.
    let (text, _) = debug(&server, &["finish", "print ledger.total", "kill"]);
    assert_order(&text, &["main () at", "$1 = 550", "+kill"]);
    // Connecting again kills, too, and does not even ask here.
    let again = format!("target remote 127.0.0.1:{}", server.port);
    let commands = ["print ledger.total", &again, "print ledger.total + 1"];
    let (text, _) = debug(&server, &commands);
    assert_order(&text, &["= 550", "+target remote", "= 551"]);
}

#[test]
#[ignore = "needs GDB"]
fn a_program_of_32_bits_has_registers_of_32_bits() {
    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/programs/system-nemu.elf"
    );
    let program = Path::new(program);
    let server = Server::start(program);
    let gdb = Gdb::start(
        &server,
        program,
        &["break main", "continue", "print sizeof($sp)", "x/i $pc"],
    );
    let (text, _) = gdb.finish();
    assert_order(&text, &["Breakpoint 1, 0x", "in main ()", "= 4", "<main"]);
}

#[test]
#[ignore = "needs GDB"]
fn going_back_finds_who_made_a_value_wrong() {
    if only_lemu("it does not go back") {
        return;
    }
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "continue",
            "print ledger.limit",
            "watch -l ledger.limit",
            "reverse-continue",
            "print day",
            "reverse-continue",
            "print day",
            "print ledger.limit",
            "x/i $pc",
            "reverse-continue",
            "print $pc",
        ],
    );
    assert_order(
        &text,
        &[
            "= 429496729690",
            "Old value = 429496729690",
            "New value = 90",
            "= 9",
            "Old value = 90",
            "New value = 5000",
            "= 8",
            "= 5000",
            "sw\ta4,0(a5)",
            // GDB has different words for it in different versions.
            "reverse-continue",
            "history",
            "0x80000000 <_start>",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn steps_go_back_over_and_out_of_calls() {
    if only_lemu("it does not go back") {
        return;
    }
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "break ledger.c:39", // `return amount;`
            "continue",
            "delete",
            "print ledger.total",
            "print $here = $pc",
            "reverse-next",
            "print ledger.total",
            "next",
            "print $pc == $here",
            "reverse-step",
            "reverse-finish",
            "reverse-stepi",
            "stepi",
            "break pay",
            "reverse-continue",
        ],
    );
    assert_order(
        &text,
        &[
            "return amount;",
            "= 10",
            "+reverse-next",
            "deposit(account, amount);",
            "= 0",
            "+next",
            "return amount;",
            "= 1",
            "+reverse-step",
            "deposit (account=0x80001020 <wages>, amount=10)",
            "+reverse-finish",
            "in pay (account=0x80001020 <wages>, day=1)",
            "+reverse-continue",
            "Breakpoint 2, pay (account=0x80001020 <wages>, day=1)",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_change_in_the_past_keeps_the_old_future() {
    if only_lemu("it does not go back") {
        return;
    }
    let server = Server::ledger();
    let (text, errors) = debug(
        &server,
        &[
            "continue",
            "break deposit if amount == 70",
            "reverse-continue",
            "set variable amount = 1070",
            "delete",
            "continue",
            "print ledger.total",
        ],
    );
    assert_order(&text, &["Breakpoint 1, deposit", "+continue", "= 1550"]);
    let all = text + &errors;
    assert!(all.contains("kept as `main.2`"), "{all}");
    server.output.wait_for("550\n1550\n");
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn the_kernel_of_xv6_stops_where_it_copies_a_process() {
    let server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break kernel/vm.c:uvmcopy",
            "continue",
            "backtrace",
            "up",
            "print *p",
            "print np->pid",
            "print/x $scause",
            "print/x (unsigned long) $satp >> 60",
            "print cpus[0].proc == p",
            "print *(int *) 0x1000",
            "info threads",
        ],
    );
    let (text, errors) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 1, uvmcopy (old=0x",
            "at kernel/vm.c:",
            "for (i = 0; i < sz; i += PGSIZE) {",
            "#0  uvmcopy (",
            "in kfork () at kernel/proc.c:",
            "in sys_fork () at kernel/sysproc.c:",
            "in syscall () at kernel/syscall.c:",
            "in usertrap () at kernel/trap.c:",
            "+up",
            "if (uvmcopy(p->pagetable, np->pagetable, p->sz) < 0) {",
            "= {lock = {locked = 0, name = 0x",
            "\"proc\", cpu = 0x0}, state = RUNNING,",
            "pid = 1, parent = 0x0,",
            "name = \"init\",",
            "$2 = 2",
            // A system call, with Sv39.
            "$3 = 0x8",
            "$4 = 0x8",
            "$5 = 1",
            "+info threads",
            "* 1 ",
        ],
    );
    let expected = "Cannot access memory at address 0x1000";
    assert!(errors.contains(expected), "{errors}");
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_user_program_of_xv6_has_its_own_names_and_memory() {
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            // Other programs have code at the same address, so the breakpoint
            // is not set before this one is about to run.
            "break kexec if path[0] == 'l'",
            "continue",
            "print cpus[0].proc->name",
            "add-symbol-file user/_ls",
            "break ls",
            "continue",
            "backtrace 3",
            "print path",
            "x/s path",
            "next",
            "next",
            "print fd",
            "print st.type",
            "next",
            "print st.type",
            "break sys_close",
            "continue",
            "backtrace",
            "print cpus[0].proc->name",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("ls\n");
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 1, kexec (path=",
            "\"ls\"",
            "= \"sh\"",
            "Breakpoint 2, ls (path=",
            "\".\") at user/ls.c:",
            "#0  ls (path=",
            "in main (argc=",
            "at user/ls.c:",
            "in start (argc=",
            "at user/ulib.c:",
            "+print path",
            "\".\"",
            "+x/s path",
            "\".\"",
            "if ((fd = open(path, O_RDONLY)) < 0) {",
            "if (fstat(fd, &st) < 0) {",
            "= 3",
            "= 0",
            // The kernel has written into the memory of the program.
            "switch (st.type) {",
            "= 1",
            "Breakpoint 3, sys_close () at kernel/sysfile.c:",
            "in syscall () at kernel/syscall.c:",
            "in usertrap () at kernel/trap.c:",
            "= \"ls\"",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn the_shell_of_xv6_can_be_used_under_the_debugger() {
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "continue",
            // It may have been in a user program, where the memory of the
            // kernel cannot be seen.
            "break clockintr",
            "continue",
            // The first tick is counted after the breakpoint.
            "continue",
            "print ticks > 0",
            "kill",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("echo hello > note\n");
    server.output.wait_for("> note\n$ ");
    server.enter("cat note\n");
    server.output.wait_for("cat note\nhello\n$ ");
    gdb.interrupt();
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Program received signal SIGINT, Interrupt.",
            "Breakpoint 1, clockintr ()",
            "= 1",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_function_of_xv6_can_be_called() {
    let server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break sys_fork",
            "continue",
            "print $before = $pc",
            "print myproc()->pid",
            "print $pc == $before",
            "delete",
            "break sys_wait",
            "continue",
        ],
    );
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 1, sys_fork ()",
            "$2 = 1",
            "$3 = 1",
            "Breakpoint 2, sys_wait ()",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn the_kernel_of_xv6_goes_back_to_who_wrote() {
    if only_lemu("it does not go back") {
        return;
    }
    let server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break uvmcopy",
            "continue",
            "up",
            "print np->pid",
            "delete",
            "watch -l np->pid",
            "reverse-continue",
            "backtrace",
            "print p->pid",
            "x/i $pc",
        ],
    );
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "$1 = 2",
            "Old value = 2",
            "New value = 0",
            "allocproc () at kernel/proc.c:",
            "in kfork () at kernel/proc.c:",
            "= 0",
            "sw\t",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_step_back_goes_past_the_handler_of_an_interrupt() {
    if only_lemu("it does not go back") {
        return;
    }
    let server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            // An interrupt in the kernel, and then where it happened.
            "break devintr if (long)$scause < 0 && $sepc >= 0x80000000",
            "continue",
            "print $place = $sepc",
            "delete",
            "tbreak *$place",
            "continue",
            "reverse-stepi",
            "print $place - (long)$pc == 2 || $place - (long)$pc == 4",
            "stepi",
            "print $place == (long)$pc",
        ],
    );
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 1, devintr ()",
            "Temporary breakpoint 2, ",
            "+reverse-stepi",
            "$2 = 1",
            "+stepi",
            "$3 = 1",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_variable_of_a_process_is_watched_while_the_kernel_writes_it() {
    if only_lemu("it watches the addresses of the process, and the kernel uses others") {
        return;
    }
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break kexec if path[0] == 'l'",
            "continue",
            "add-symbol-file user/_ls",
            "break ls",
            "continue",
            "watch -l st.type",
            // Where the address of the variable means nothing.
            "break sys_fstat",
            "continue",
            "continue",
            "backtrace",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("ls\n");
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 2, ls (path=",
            "Hardware watchpoint 3: -location st.type",
            "Breakpoint 4, sys_fstat ()",
            "Hardware watchpoint 3: -location st.type",
            "memmove (dst=",
            "in copyout (",
            "in sys_fstat ()",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn going_back_to_a_watchpoint_finds_who_wrote_last() {
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            "break halt",
            "continue",
            "print ledger.limit",
            "watch ledger.limit",
            "reverse-continue",
            "print day",
            "print ledger.limit",
            "reverse-continue",
            "print day",
            "print ledger.limit",
            "backtrace",
            // The same writes again, in the other direction.
            "continue",
            "continue",
        ],
    );
    assert_order(
        &text,
        &[
            "Breakpoint 2, _start () at ./start.S:",
            "$1 = 429496729690",
            "+reverse-continue",
            "Hardware watchpoint 3: ledger.limit",
            // The machine is before the write.
            "Old value = 429496729690",
            "New value = 90",
            "in main () at ./ledger.c:",
            "ledger.receipts[day] = amount;",
            "$2 = 9",
            "$3 = 90",
            "+reverse-continue",
            "Old value = 90",
            "New value = 5000",
            "$4 = 8",
            "$5 = 5000",
            "#0  0x",
            "in main ()",
            "+continue",
            "Old value = 5000",
            "New value = 90",
            "+continue",
            "Old value = 90",
            "New value = 429496729690",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_place_behind_a_pointer_is_watched_backwards() {
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            "break deposit if amount == 50",
            "continue",
            "watch -l account->balance",
            "reverse-continue",
            "print amount",
            "reverse-continue",
            "print amount",
            "print *account",
        ],
    );
    assert_order(
        &text,
        &[
            "Breakpoint 2, deposit (account=0x80001020 <wages>, amount=50)",
            "Hardware watchpoint 3: -location account->balance",
            // The day between belongs to the other account.
            "Old value = 1040",
            "New value = 1010",
            "= 30",
            "Old value = 1010",
            "New value = 1000",
            "= 10",
            "balance = 1000, deposits = 0,",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn going_back_stops_at_breakpoints() {
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            "break print_number",
            "continue",
            "break deposit",
            "reverse-continue",
            "backtrace",
            "print ledger.total",
            "reverse-continue",
            "print ledger.total",
            "condition 3 amount == 30",
            "reverse-continue",
            "print ledger.total",
            "delete 3",
            "continue",
            "print ledger.total",
        ],
    );
    assert_order(
        &text,
        &[
            "Breakpoint 2, print_number (value=550)",
            "Breakpoint 3, deposit (account=0x80001000 <savings>, amount=100)",
            "#1  0x",
            "in pay (account=0x80001000 <savings>, day=10)",
            "in main ()",
            "$1 = 450",
            "Breakpoint 3, deposit (account=0x80001020 <wages>, amount=90)",
            "$2 = 360",
            "Breakpoint 3, deposit (account=0x80001020 <wages>, amount=30)",
            "$3 = 30",
            // GDB says there that its own recording ends, not the breakpoint.
            "print_number (value=550)",
            "$4 = 550",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn steps_go_back_over_the_lines_of_the_source() {
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            // What comes next is in the past, too.
            "tbreak print_number",
            "continue",
            "tbreak deposit if amount == 30",
            "reverse-continue",
            "step",
            "print $here = $pc",
            "stepi",
            "print $pc == $here",
            "reverse-stepi",
            "print $pc == $here",
            "print account->balance",
            "reverse-step",
            "print account->balance",
            // Out of the function, at the call.
            "reverse-step",
            "reverse-step",
            "next",
            "next",
            // Over the call, and into it from behind.
            "reverse-next",
            "print ledger.total",
            "next",
            "reverse-step",
            "print ledger.total",
            "reverse-finish",
            "print ledger.total",
        ],
    );
    assert_order(
        &text,
        &[
            "deposit (account=0x80001020 <wages>, amount=30)",
            "+step",
            "account->deposits++;",
            "+stepi",
            "= 0",
            "+reverse-stepi",
            "= 1",
            "= 1040",
            "+reverse-step",
            "account->balance += amount;",
            "= 1010",
            "+reverse-step",
            "pay (account=0x80001020 <wages>, day=3)",
            "deposit(account, amount);",
            "+reverse-step",
            "int amount = day * 10;",
            "+next",
            "deposit(account, amount);",
            "+next",
            "return amount;",
            "+reverse-next",
            "deposit(account, amount);",
            "= 30",
            "+next",
            "return amount;",
            "+reverse-step",
            "deposit (account=0x80001020 <wages>, amount=30)",
            "}",
            "= 60",
            "+reverse-finish",
            "in pay (account=0x80001020 <wages>, day=3)",
            "deposit(account, amount);",
            "= 30",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn going_back_ends_where_the_past_begins() {
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            "tbreak deposit",
            "continue",
            "reverse-continue",
            "print $start = $pc",
            "reverse-stepi",
            "print $pc == $start",
            "tbreak deposit",
            "continue",
        ],
    );
    let refused = "Backward execution from here not possible.";
    let start = if is_qemu() {
        "main () at"
    } else {
        "_start () at"
    };
    assert_order(
        &text,
        &[
            "+reverse-continue",
            refused,
            start,
            "+reverse-stepi",
            refused,
            "$2 = 1",
            "deposit (account=0x80001020 <wages>, amount=10)",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_change_in_the_past_gives_another_future() {
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            "break print_number",
            "continue",
            "tbreak deposit if amount == 70",
            "reverse-continue",
            "set variable amount = 1070",
            "continue",
            "print savings.balance + wages.balance",
        ],
    );
    assert_order(
        &text,
        &[
            "print_number (value=550)",
            "deposit (account=0x80001020 <wages>, amount=70)",
            "+continue",
            "print_number (value=1550)",
            "= 2550",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn the_past_of_xv6_tells_who_let_a_process_run() {
    if only_lemu("GDB cannot record what a kernel does") {
        return;
    }
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break kexec if path[0] == 'l'",
            "continue",
            "print cpus[0].proc->pid",
            "watch -l cpus[0].proc->state",
            "reverse-continue",
            "backtrace 1",
            "print p->pid",
            "delete",
            "break kfork",
            "reverse-continue",
            "print cpus[0].proc->name",
            "backtrace",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("ls\n");
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 1, kexec (path=",
            "$1 = 3",
            "Hardware watchpoint 2: -location cpus[0].proc->state",
            "Old value = RUNNING",
            "New value = RUNNABLE",
            "scheduler () at kernel/proc.c:",
            "$2 = 3",
            "Breakpoint 3, kfork () at kernel/proc.c:",
            "\"sh\"",
            "in sys_fork () at kernel/sysproc.c:",
            "in usertrap () at kernel/trap.c:",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn what_several_harts_write_is_undone_in_the_same_order() {
    if only_lemu("GDB cannot record what a kernel does") {
        return;
    }
    const WRITES: usize = 8;
    let server = Server::xv6_on(3);
    let mut commands = vec!["tbreak main", "continue", "watch -l proc[0].state"];
    for go in ["continue", "reverse-continue"] {
        for _ in 0..WRITES {
            commands.extend([go, "print $_thread", "monitor print step"]);
        }
    }
    commands.extend(["reverse-continue", "print $pc"]);
    let (text, errors) = Gdb::xv6(&server, &commands).finish();
    let after = |start: &str| -> Vec<&str> {
        let lines = text.lines().filter_map(|line| line.strip_prefix(start));
        lines.collect()
    };
    let (old, new) = (after("Old value = "), after("New value = "));
    let threads = values(&text);
    let positions = errors.lines().filter(|line| line.starts_with("0x"));
    let positions: Vec<u64> = positions
        .filter_map(|line| line.split_once(" = ")?.1.parse().ok())
        .collect();
    assert_eq!(old.len(), 2 * WRITES, "{text}\n{errors}");
    assert_eq!(new.len(), 2 * WRITES, "{text}\n{errors}");
    assert_eq!(positions.len(), 2 * WRITES, "{text}\n{errors}");
    for write in 0..WRITES {
        let undone = 2 * WRITES - 1 - write;
        assert_eq!(
            (old[write], new[write]),
            (new[undone], old[undone]),
            "{text}"
        );
        assert_eq!(threads[write], threads[undone], "{text}");
        // It stops after the step that writes, and going back before it.
        assert_eq!(positions[write], positions[undone] + 1, "{text}\n{errors}");
    }
    let harts: std::collections::BTreeSet<_> = threads[..WRITES].iter().collect();
    assert!(harts.len() > 1, "only one hart wrote: {text}");
    assert_order(&text, &["history", "<_entry>"]);
}

#[test]
#[ignore = "needs GDB"]
fn monitor_quit_ends_the_machine_and_gdb_notices() {
    if only_lemu("its monitor has another way to end") {
        return;
    }
    let mut server = Server::ledger();
    let (_, errors) = debug(&server, &["stepi", "monitor quit", "stepi"]);
    let expected = [
        "ends LeMU, and the recording with it",
        "Remote connection closed",
        "The program is not being run.",
    ];
    assert_order(&errors, &expected);
    assert!(ends(&mut server.child), "it still runs");
}

#[test]
#[ignore = "needs GDB"]
fn a_watchpoint_misses_nothing_after_monitor_has_moved() {
    if only_lemu("its monitor has other commands") {
        return;
    }
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "watch ledger.total",
            "continue",
            "continue",
            "reverse-continue",
            "monitor goto start",
            "print ledger.total",
            "stepi",
            "print $pc",
            // The value that it had before `goto` is written again here.
            "continue",
            "backtrace",
            // Memory that is watched differs there, but not the value.
            "delete",
            "watch ledger.total > 5000",
            "monitor goto start",
            "stepi",
            "print $pc",
        ],
    );
    assert_order(
        &text,
        &[
            "New value = 10",
            "New value = 30",
            "New value = 10",
            "+monitor goto start",
            "+print ledger.total",
            "= 10",
            "+stepi",
            "Old value = 10",
            "New value = 0",
            "+print $pc",
            "0x80000000 <_start>",
            "+continue",
            "Old value = 0",
            "New value = 10",
            "+backtrace",
            "#0  deposit (account=0x80001020 <wages>, amount=10)",
            "+stepi",
            "+print $pc",
            "0x80000000 <_start>",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn reading_is_found_backwards() {
    if only_lemu("the recording of GDB has only what was written") {
        return;
    }
    let server = Server::ledger();
    let text = debug_past(
        &server,
        &[
            "break print_number",
            "continue",
            "delete",
            "rwatch ledger.total",
            "reverse-continue",
            "backtrace",
            "reverse-continue",
            "backtrace",
            "delete",
            "awatch ledger.limit",
            "reverse-continue",
            "print day",
        ],
    );
    assert_order(
        &text,
        &[
            "Hardware read watchpoint 3: ledger.total",
            "+reverse-continue",
            "Hardware read watchpoint 3: ledger.total",
            "Value = 550",
            "#0  0x",
            "in main ()",
            "+reverse-continue",
            "Hardware read watchpoint 3: ledger.total",
            "Value = 450",
            "deposit (account=0x80001000 <savings>, amount=100)",
            "Hardware access (read/write) watchpoint 4: ledger.limit",
            "+reverse-continue",
            "Hardware access (read/write) watchpoint 4: ledger.limit",
            "= 9",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_program_of_32_bits_is_followed_back() {
    if only_lemu("the program is for the board of NEMU") {
        return;
    }
    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/programs/system-nemu.elf"
    );
    let program = Path::new(program);
    let server = Server::start(program);
    let gdb = Gdb::start(
        &server,
        program,
        &[
            "break trap",
            "continue",
            "continue",
            "print *(unsigned *) &uptime",
            "watch *(unsigned *) &uptime",
            "reverse-continue",
            "reverse-continue",
            "print *(unsigned *) &uptime",
            "delete",
            "reverse-continue",
            "info registers pc",
        ],
    );
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "in trap ()",
            "$1 = 1",
            "+reverse-continue",
            "Old value = 1",
            "New value = 0",
            "in trap ()",
            "+reverse-continue",
            "Breakpoint 1, 0x",
            "$2 = 0",
            "Backward execution from here not possible.",
            "0x80000000 <_start>",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_connection_in_the_past_ends_and_the_next_one_goes_on_there() {
    if only_lemu("GDB takes its recording with it") {
        return;
    }
    let server = Server::ledger();
    debug(
        &server,
        &[
            "continue",
            "break deposit if amount == 70",
            "reverse-continue",
        ],
    );
    let (text, _) = debug(
        &server,
        &[
            "print amount",
            "print ledger.total",
            "reverse-finish",
            "break print_number",
            "continue",
        ],
    );
    assert_order(
        &text,
        &[
            "deposit (account=0x80001020 <wages>, amount=70)",
            "$1 = 70",
            "$2 = 210",
            "in pay (account=0x80001020 <wages>, day=7)",
            "print_number (value=550)",
        ],
    );
}

#[test]
#[ignore = "needs GDB, for release builds"]
fn a_long_way_back_can_be_interrupted() {
    if only_lemu("GDB records too slowly for a long run") {
        return;
    }
    let server = Server::ledger();
    let gdb = Gdb::start(
        &server,
        Path::new(LEDGER),
        &[
            "break main",
            "continue",
            "set variable endless = 1",
            "continue",
            "print $late = idle",
            // Never true, so that all of the past has to be searched.
            "break ledger.c:56 if idle < 0",
            "echo searching\\n",
            "reverse-continue",
            "print idle > 0 && idle <= $late",
            "info breakpoints",
            "delete",
            "watch ledger.limit",
            "reverse-continue",
            "print day",
        ],
    );
    server.output.wait_for("550\n");
    // Hundreds of millions of steps.
    thread::sleep(Duration::from_secs(3));
    gdb.interrupt();
    gdb.output.wait_for("\nsearching\n");
    thread::sleep(Duration::from_millis(500));
    gdb.interrupt();
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "Program received signal SIGINT, Interrupt.",
            "searching",
            "Program received signal SIGINT, Interrupt.",
            "+print idle",
            "= 1",
            // So it was LeMU that searched, and not GDB between two stops.
            "stop only if idle < 0 (target evals)",
            "Old value = 429496729690",
            "New value = 90",
            "= 9",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn steps_of_a_process_go_back_over_system_calls() {
    if only_lemu("GDB cannot record what a kernel does") {
        return;
    }
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break kexec if path[0] == 'l'",
            "continue",
            "add-symbol-file user/_ls",
            "tbreak ls",
            "continue",
            "next",
            "next",
            "next",
            "print st.type",
            "reverse-next",
            "print st.type",
            "print fd",
            "reverse-next",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("ls\n");
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "ls (path=",
            "if ((fd = open(path, O_RDONLY)) < 0) {",
            "+next",
            "if (fstat(fd, &st) < 0) {",
            "+next",
            "switch (st.type) {",
            "= 1",
            "+reverse-next",
            "if (fstat(fd, &st) < 0) {",
            "= 0",
            "= 3",
            "+reverse-next",
            "if ((fd = open(path, O_RDONLY)) < 0) {",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_step_goes_back_over_the_time_of_other_processes() {
    if only_lemu("GDB cannot record what a kernel does") {
        return;
    }
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            // The shell sleeps in there while its child lists the files.
            "tbreak kwait if cpus[0].proc->pid == 2",
            "continue",
            "print proc[2].pid",
            "finish",
            "print proc[2].pid",
            "reverse-next",
            "print proc[2].pid",
            "print cpus[0].proc->pid",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("ls\n");
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "breakpoint 1, kwait (",
            "$1 = 3",
            "+finish",
            "in sys_wait () at kernel/sysproc.c:",
            "$3 = 0",
            "+reverse-next",
            "return kwait(p);",
            "$4 = 3",
            "$5 = 2",
        ],
    );
}

/// What LeMU says when a change in the past begins another future.
const ANOTHER_FUTURE: &str = "This is another future now.";

#[test]
#[ignore = "needs GDB"]
fn a_call_in_the_past_changes_nothing_there() {
    if only_lemu("GDB does not go back after a call") {
        return;
    }
    let server = Server::ledger();
    let (text, errors) = debug(
        &server,
        &[
            "tbreak halt",
            "continue",
            "tbreak deposit if amount == 70",
            "reverse-continue",
            "print $here = $pc",
            // It changes two variables on its way.
            "print pay(&savings, 5)",
            "print pay(&savings, 6)",
            "print savings.balance",
            "print ledger.total",
            "print $pc == $here",
            "watch ledger.limit",
            "continue",
            "print ledger.total",
            "reverse-continue",
        ],
    );
    assert_order(
        &text,
        &[
            "deposit (account=0x80001020 <wages>, amount=70)",
            "$2 = 50",
            "$3 = 60",
            "+print savings.balance",
            "= 120",
            "= 210",
            "= 1",
            "Old value = 5000",
            "New value = 90",
            "= 450",
            "Old value = 90",
            "New value = 5000",
        ],
    );
    assert!(!(text + &errors).contains(ANOTHER_FUTURE));
}

#[test]
#[ignore = "needs GDB"]
fn a_call_in_the_past_can_stop_and_be_finished() {
    if only_lemu("GDB does not go back after a call") {
        return;
    }
    let server = Server::ledger();
    let (text, errors) = debug(
        &server,
        &[
            "tbreak halt",
            "continue",
            "tbreak deposit if amount == 70",
            "reverse-continue",
            "tbreak deposit",
            "print pay(&savings, 5)",
            "backtrace",
            "next",
            "print savings.balance",
            "finish",
            "finish",
            "print savings.balance",
            "backtrace 1",
        ],
    );
    assert_order(
        &text,
        &[
            "+print pay(&savings, 5)",
            "deposit (account=0x80001000 <savings>, amount=50)",
            "in pay (account=0x80001000 <savings>, day=5)",
            "<function called from gdb>",
            "in pay (account=0x80001020 <wages>, day=7)",
            "+next",
            "= 170",
            "+finish",
            "pay (account=0x80001000 <savings>, day=5)",
            "+finish",
            "= 50",
            "+print savings.balance",
            "= 120",
            "#0  deposit (account=0x80001020 <wages>, amount=70)",
        ],
    );
    let all = text + &errors;
    assert!(all.contains("in a future of its own"), "{all}");
    assert!(!all.contains(ANOTHER_FUTURE), "{all}");
}

#[test]
#[ignore = "needs GDB"]
fn a_call_after_a_change_in_the_past_is_part_of_the_new_future() {
    if only_lemu("GDB does not go back after a call") {
        return;
    }
    let server = Server::ledger();
    let (text, errors) = debug(
        &server,
        &[
            "break print_number",
            "continue",
            "tbreak deposit if amount == 70",
            "reverse-continue",
            "set variable savings.balance = 1",
            "set $s11 = 77",
            "print pay(&savings, 5)",
            "print savings.balance",
            "print $s11",
            "continue",
            "print savings.balance",
            "print ledger.total",
        ],
    );
    assert_order(
        &text,
        &[
            "+print pay(&savings, 5)",
            "= 50",
            "= 51",
            "= 77",
            "print_number (value=600)",
            // The days 8 and 10 were still to come.
            "= 231",
            "= 600",
        ],
    );
    let all = text + &errors;
    assert_eq!(all.matches(ANOTHER_FUTURE).count(), 1, "{all}");
}

#[test]
#[ignore = "needs GDB"]
fn leaving_a_function_in_the_past_gives_another_future() {
    if only_lemu("GDB does not go back after it") {
        return;
    }
    for leave in ["return", "jump 33"] {
        let server = Server::ledger();
        let (text, errors) = debug(
            &server,
            &[
                "break print_number",
                "continue",
                "tbreak deposit if amount == 70",
                "reverse-continue",
                leave,
                "continue",
            ],
        );
        let total = if leave == "return" { 480 } else { 550 };
        let value = format!("print_number (value={total})");
        assert_order(&text, &["amount=70)", leave, &value]);
        let all = text + &errors;
        assert!(all.contains(ANOTHER_FUTURE), "{all}");
    }
}

#[test]
#[ignore = "needs GDB"]
fn a_call_stops_at_a_breakpoint_on_its_first_instruction() {
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "tbreak main",
            "continue",
            "tbreak *pay",
            "print pay(&savings, 5)",
            "print $pc == pay",
            "finish",
            "print savings.balance",
            "tbreak *deposit",
            "set $ra = $pc",
            "set $pc = deposit",
            "continue",
            "print $pc == deposit",
        ],
    );
    assert_order(
        &text,
        &[
            "Temporary breakpoint 2, pay (",
            "= 1",
            "+finish",
            "= 50",
            // The present is changed by a call, as in every GDB.
            "= 50",
            "Temporary breakpoint 3, deposit (",
            "= 1",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_call_passes_arguments_of_every_kind() {
    let server = Server::start(&Path::new(SOURCES).join(CALLS));
    let mut commands = vec!["break doubled", "continue"];
    if !is_qemu() {
        commands.extend(["tbreak halt", "continue", "reverse-continue"]);
    }
    commands.extend([
        "delete",
        "print calls",
        "print divide(1, 8)",
        "print add_pair(pair)",
        "print add_ends(many)",
        "print doubled(many)",
        "print add_last(0, 0, 0, 0, 0, 0, 0, 0, 20, 30)",
        "print many",
        "print calls",
        "print quotient",
    ]);
    let (text, _) = Gdb::start(&server, Path::new(CALLS), &commands).finish();
    // The past stays as it was, the present does not.
    let (calls, quotient) = if is_qemu() { (9, 0.125) } else { (4, 0.5) };
    assert_order(
        &text,
        &[
            "doubled (many=",
            "+print calls",
            "= 4",
            "+print divide",
            "= 0.125",
            "= 15",
            "= 7",
            "= {values = {2, 4, 6, 8, 10, 12}}",
            "= 50",
            "= {values = {1, 2, 3, 4, 5, 6}}",
            "+print calls",
            &format!("= {calls}"),
            &format!("= {quotient}"),
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_function_of_xv6_can_be_called_in_the_past() {
    if only_lemu("GDB cannot record what a kernel does") {
        return;
    }
    let mut server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "tbreak kexec if path[0] == 'l'",
            "continue",
            "tbreak uvmcopy",
            "reverse-continue",
            "print myproc()->pid",
            "print *myproc()",
            "print myproc()->name",
            "tbreak kexec",
            "continue",
            "print myproc()->pid",
        ],
    );
    server.output.wait_for("init: starting sh\n$ ");
    server.enter("ls\n");
    let (text, errors) = gdb.finish();
    assert_order(
        &text,
        &[
            "kexec (path=",
            "uvmcopy (old=",
            "$1 = 2",
            "$2 = {lock = {",
            "pid = 2,",
            "= \"sh\"",
            "kexec (path=",
            "\"ls\"",
            "= 3",
        ],
    );
    assert!(!(text + &errors).contains(ANOTHER_FUTURE));
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn monitor_finds_where_a_field_of_xv6_comes_from() {
    if only_lemu("its monitor has other commands") {
        return;
    }
    let server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break uvmcopy",
            "continue",
            "up",
            // GDB knows the types, LeMU the past.
            "eval \"monitor last u32[%p]\", &np->pid",
            "eval \"monitor origin u32[%p]\", &np->pid",
            "eval \"monitor last u32[%p]\", &np->pid",
            "monitor mark fork",
            "monitor goto last",
            "stepi",
            "backtrace",
            "print p->pid",
            "monitor goto fork",
            "stepi",
            "up",
            "print np->pid",
            "monitor step",
        ],
    );
    let (text, errors) = gdb.finish();
    assert_order(
        &text,
        &[
            "Breakpoint 1, uvmcopy (",
            "+stepi",
            "allocproc () at kernel/proc.c:",
            "in kfork () at kernel/proc.c:",
            "in sys_fork () at kernel/sysproc.c:",
            "= 0",
            "+stepi",
            "uvmcopy (old=",
            "= 2",
        ],
    );
    assert_order(
        &errors,
        &[
            "allocproc",
            "wrote 0x2",
            "allocpid",
            "nextpid",
            "use `stepi` of GDB, without `monitor`",
        ],
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn monitor_switches_between_two_futures_of_xv6() {
    if only_lemu("its monitor has other commands") {
        return;
    }
    let server = Server::xv6();
    let gdb = Gdb::xv6(
        &server,
        &[
            "break uvmcopy",
            "continue",
            "tbreak allocpid",
            "reverse-continue",
            "set variable nextpid = 41",
            "continue",
            "up",
            "print np->pid",
            "monitor machines",
            "monitor switch main.2",
            "stepi",
            "up",
            "print np->pid",
            "monitor switch main",
            "stepi",
            "up",
            "print np->pid",
        ],
    );
    let (text, errors) = gdb.finish();
    assert_order(
        &text,
        &[
            "allocpid () at kernel/proc.c:",
            "Breakpoint 1, uvmcopy (",
            "$1 = 41",
            "+monitor switch main.2",
            "$2 = 2",
            "+monitor switch main",
            "$3 = 41",
        ],
    );
    let all = text + &errors;
    assert!(all.contains(ANOTHER_FUTURE), "{all}");
}

/// The values that `print` showed, from `$1` on.
fn values(text: &str) -> Vec<String> {
    let lines = text.lines().filter(|line| line.starts_with('$'));
    let values = lines.filter_map(|line| line.split_once(" = "));
    values.map(|(_, value)| value.into()).collect()
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn harts_of_xv6_are_threads() {
    let server = Server::xv6_on(3);
    let gdb = Gdb::xv6(
        &server,
        &[
            "info threads",
            "break scheduler",
            "continue",
            "print $_thread - 1 == $tp",
            "continue",
            "print $_thread - 1 == $tp",
            "continue",
            "print $_thread - 1 == $tp",
            "backtrace",
            // Whichever was last, each has its own registers.
            "thread apply 1 2 3 print (long) $tp",
        ],
    );
    let (text, errors) = gdb.finish();
    let first = text.split("+break").next().unwrap();
    for thread in ["* 1 ", "  2 ", "  3 "] {
        let listed = first.lines().filter(|line| line.starts_with(thread));
        assert_eq!(listed.count(), 1, "{text}");
    }
    let hits = text.lines().filter_map(|line| {
        let (thread, _) = line.split_once(" hit Breakpoint 1, scheduler ()")?;
        thread.strip_prefix("Thread ")
    });
    let mut hits: Vec<_> = hits.collect();
    hits.sort_unstable();
    assert_eq!(hits, ["1", "2", "3"], "{text}\n{errors}");
    assert_eq!(values(&text), ["1", "1", "1", "0", "1", "2"], "{text}");
    assert_order(&text, &["+backtrace", "#0  scheduler ()", "in main () at"]);
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_hart_of_xv6_that_is_not_resumed_stays() {
    let server = Server::xv6_on(3);
    // The first one starts the system, while the others wait for it in `main`.
    let mut commands = vec!["break userinit", "continue", "delete"];
    let others = ["thread apply 1 3 print $pc", "thread 2"];
    commands.push("set scheduler-locking on");
    commands.extend(others);
    commands.extend(["stepi", "stepi", "stepi", "stepi 7", "print $_thread"]);
    commands.extend(others);
    // The others go on while this one steps, so the first one ends the wait.
    commands.extend(["set scheduler-locking off", "break kvminithart", "continue"]);
    commands.push("print $_thread > 1");
    commands.push("print started");
    let (text, errors) = Gdb::xv6(&server, &commands).finish();
    let values = values(&text);
    assert_eq!(values.len(), 7, "{text}\n{errors}");
    assert!(values[0].contains("<userinit"), "{text}");
    assert_eq!(values[..2], values[3..5], "{text}");
    assert_eq!(
        (&*values[2], &*values[5], &*values[6]),
        ("2", "1", "1"),
        "{text}"
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_watchpoint_of_xv6_names_the_hart_that_wrote() {
    let server = Server::xv6_on(3);
    let commands = [
        "break scheduler",
        "continue",
        "delete",
        // Where hart 1 runs a process.
        "watch cpus[1].proc",
        "continue",
        "print $_thread",
        "print cpus[1].proc != 0",
        "continue",
        "print $_thread",
        "print cpus[1].proc",
    ];
    let (text, errors) = Gdb::xv6(&server, &commands).finish();
    let values = values(&text);
    assert_eq!(values[..3], ["2", "1", "2"], "{text}\n{errors}");
    assert_eq!(values[3], "(struct proc *) 0x0", "{text}");
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn the_harts_of_xv6_go_back_together_and_step_back_each() {
    if only_lemu("GDB cannot record several harts of QEMU") {
        return;
    }
    let server = Server::xv6_on(3);
    let commands = [
        "break scheduler",
        "continue",
        "continue",
        "continue",
        "print $_thread",
        // The one that stepped last, and another one.
        "stepi",
        "reverse-stepi",
        "print $pc == scheduler",
        "thread 1",
        "reverse-stepi",
        "print $_thread",
        "reverse-next",
        "print $_thread",
        // To the ones that got there before.
        "reverse-continue",
        "print $_thread",
        "reverse-continue",
        "print $_thread",
        "reverse-continue",
    ];
    let (text, errors) = Gdb::xv6(&server, &commands).finish();
    let values = values(&text);
    assert_eq!(values.len(), 6, "{text}\n{errors}");
    assert_eq!(values[1..4], ["1", "1", "1"], "{text}\n{errors}");
    let mut reached = vec![&*values[0], &*values[4], &*values[5]];
    reached.sort_unstable();
    assert_eq!(reached, ["1", "2", "3"], "{text}\n{errors}");
    assert!(
        text.contains("Reached end of recorded history"),
        "{text}\n{errors}"
    );
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn looking_at_other_harts_changes_no_step_back() {
    if only_lemu("GDB cannot record several harts of QEMU") {
        return;
    }
    let back = |look: &[&str]| {
        let server = Server::xv6_on(3);
        let mut commands = vec!["break scheduler", "continue", "continue", "continue"];
        // A step first, so that GDB has forgotten the registers of all.
        commands.extend(["delete", "stepi 5", "thread 2", "stepi 3"]);
        commands.extend(look);
        commands.extend(["reverse-stepi", "print $_thread", "monitor print step"]);
        let (text, errors) = Gdb::xv6(&server, &commands).finish();
        let thread = values(&text).pop().expect(&errors);
        // GDB shows what `monitor` answers as errors.
        let position = errors.lines().rev().find(|line| line.starts_with("0x"));
        (thread, position.expect(&errors).to_owned())
    };
    let wanted = back(&[]);
    assert_eq!(wanted.0, "2");
    for look in [
        "info threads",
        "thread apply all info registers pc",
        "thread apply 1 3 info registers a0",
        "thread apply 3 echo",
    ] {
        assert_eq!(back(&[look]), wanted, "{look}");
    }
    assert_eq!(back(&["info threads", "thread 1", "thread 2"]), wanted);
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn a_function_can_be_called_on_another_hart_in_the_past() {
    if only_lemu("GDB cannot record several harts of QEMU") {
        return;
    }
    let server = Server::xv6_on(3);
    let commands = [
        "break scheduler",
        "continue",
        "continue",
        "continue",
        "delete",
        "thread 3",
        "reverse-stepi",
        "print $pc",
        "thread 2",
        "print $pc",
        "print cpuid()",
        "print $pc",
        "thread 3",
        "print cpuid()",
        "print $pc",
        "monitor machines",
    ];
    let (text, errors) = Gdb::xv6(&server, &commands).finish();
    let values = values(&text);
    assert_eq!(values.len(), 6, "{text}\n{errors}");
    assert_eq!((&*values[2], &*values[4]), ("1", "2"), "{text}\n{errors}");
    assert_eq!(values[1], values[3], "{text}\n{errors}");
    assert_eq!(values[0], values[5], "{text}\n{errors}");
    // The futures of the calls are gone.
    assert!(
        !format!("{text}{errors}").contains("main.2"),
        "{text}\n{errors}"
    );
}

/// Who evaluates a condition if LeMU offers to.
#[derive(Clone, Copy, PartialEq, Debug)]
enum By {
    Lemu,
    /// It cannot be translated.
    Gdb,
}

/// Runs to breakpoints with conditions, forward and back, and returns what GDB says
/// about them. `mode` is that of `set breakpoint condition-evaluation`. The way
/// forward ends at one of the `limits`, and the way back at `first`: at the very
/// beginning GDB stays with the hart that it looked at last, which depends on what it
/// was asked before.
fn conditional(
    connect: &dyn Fn(&[&str]) -> Gdb,
    mode: &str,
    limits: &[&str],
    first: &str,
    conditions: &[(&str, &str, By)],
) -> String {
    let mut commands = vec![format!("set breakpoint condition-evaluation {mode}")];
    let mut add = |command: &str| commands.push(command.into());
    let limits: Vec<_> = limits.iter().map(|at| format!("break {at}")).collect();
    // There has to be a past to go back through.
    limits.iter().for_each(|limit| add(limit));
    add("continue");
    add("continue");
    add("delete");
    for (place, condition, _) in conditions {
        for (from, go) in [("start", "continue"), ("end", "reverse-continue")] {
            add(&format!("monitor goto {from}"));
            // GDB learns where that is.
            add("stepi");
            add(&format!("break {place} if {condition}"));
            if go == "continue" {
                limits.iter().for_each(|limit| add(limit));
            } else {
                add(&format!("break {first}"));
            }
            for _ in 0..2 {
                add(go);
                add("print $_thread");
                add("monitor print step");
            }
            add("info breakpoints");
            add("delete");
        }
    }
    let commands: Vec<_> = commands.iter().map(|command| &**command).collect();
    let (text, errors) = connect(&commands).finish();
    let (_, text) = text.split_once("+delete").expect(&errors);
    // The first lines name the port.
    let errors: Vec<_> = errors
        .lines()
        .skip_while(|line| !line.contains(" = "))
        .collect();
    format!("{text}\n{}", errors.join("\n"))
}

/// What GDB says is the same whoever evaluates the conditions.
#[track_caller]
fn assert_same_stops(
    connect: &dyn Fn(&[&str]) -> Gdb,
    limits: &[&str],
    first: &str,
    conditions: &[(&str, &str, By)],
) {
    let of_gdb = conditional(connect, "host", limits, first, conditions);
    let of_lemu = conditional(connect, "auto", limits, first, conditions);
    let evaluators = |text: &str| -> Vec<By> {
        let lines = text.lines().filter(|line| line.contains("stop only if"));
        let by = |line: &str| match line.ends_with(" (target evals)") {
            true => By::Lemu,
            false => By::Gdb,
        };
        lines.map(by).collect()
    };
    assert!(
        evaluators(&of_gdb).iter().all(|by| *by == By::Gdb),
        "{of_gdb}"
    );
    let expected: Vec<_> = conditions.iter().flat_map(|c| [c.2, c.2]).collect();
    assert_eq!(evaluators(&of_lemu), expected, "{of_lemu}");
    let plain = |text: String| {
        let text = text.replace(" (target evals)", "");
        text.replace(" (host evals)", "")
    };
    let (of_gdb, of_lemu) = (plain(of_gdb), plain(of_lemu));
    for (ours, theirs) in of_lemu.lines().zip(of_gdb.lines()) {
        assert_eq!(ours, theirs, "\n{of_lemu}\n--- GDB alone:\n{of_gdb}");
    }
    assert_eq!(of_lemu, of_gdb);
}

#[test]
#[ignore = "needs GDB"]
fn conditions_on_the_stack_hold_where_gdb_says() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    use By::{Gdb as Theirs, Lemu as Ours};
    let conditions = [
        ("deposit", "amount == 50", Ours),
        ("deposit", "account->balance > 1050", Ours),
        ("deposit", "account == &savings", Ours),
        ("deposit", "account->owner[0] == 115", Ours),
        // The next of the last account is nowhere, so reading that fails.
        ("deposit", "account->next->balance == 20", Ours),
        (
            "deposit",
            "account->next && account->next->balance == 20",
            Ours,
        ),
        ("deposit", "*(int *)0 == 1", Ours),
        // By zero at first.
        ("deposit", "amount / account->deposits == 30", Ours),
        ("deposit", "account->deposits % 2 == 1", Ours),
        ("deposit", "-amount < -60", Ours),
        ("deposit", "-amount / 7 == -8 || -amount % 7 == -3", Ours),
        ("deposit", "(unsigned)-amount > 0xffffffc0", Ours),
        ("deposit", "amount * 1000000 * 100 < 0", Ours),
        ("deposit", "(amount << 26) > 0", Ours),
        ("deposit", "(-amount >> 3) == -4", Ours),
        (
            "deposit",
            "((unsigned)-amount >> 28) == 15 && amount >= 40",
            Ours,
        ),
        ("deposit", "(char)(amount * 3) > 200", Ours),
        ("deposit", "(signed char)(amount * 3) < 0", Ours),
        ("deposit", "(short)(amount * 1000) < 0", Ours),
        ("deposit", "!(amount & 16) && (amount | 1) != 41", Ours),
        ("deposit", "(amount ^ 8) == 38 || ~amount == -81", Ours),
        (
            "deposit",
            "amount > 30 ? ledger.total < 200 : ledger.total == 0",
            Ours,
        ),
        ("deposit", "$a1 == 30", Ours),
        ("deposit", "$pc == 0 || $sp == 0", Ours),
        ("deposit", "*(long *)($sp - 100) != 0", Ours),
        ("pay", "day == 3 || day == 8", Ours),
        // The breakpoint that ends the way forward has no condition, so there GDB is
        // asked anyway.
        ("ledger.c:44", "value / 10 == 5", Ours),
        ("deposit", "ledger.receipts[amount / 10 - 1] == 0", Ours),
        // GDB keeps these for itself.
        ("deposit", "account->owner[0] == 's'", Theirs),
        ("deposit", "$_streq(account->owner, \"wages\")", Theirs),
        ("deposit", "$nothing == 1", Theirs),
    ];
    for program in [LEDGER, LEDGER_32] {
        let server = std::cell::RefCell::new(None);
        let connect = |commands: &[&str]| {
            let fresh = Server::start(&Path::new(SOURCES).join(program));
            let gdb = Gdb::start(&fresh, Path::new(program), commands);
            *server.borrow_mut() = Some(fresh);
            gdb
        };
        assert_same_stops(&connect, &["print_number"], "main", &conditions);
    }
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6"]
fn conditions_in_xv6_hold_where_gdb_says() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    use By::{Gdb as Theirs, Lemu as Ours};
    let conditions = [
        // Locals in registers, behind the line that sets them.
        ("kalloc.c:62", "kmem.freelist != r->next", Ours),
        ("kalloc.c:62", "((uint64)r >> 12) % 100 == 7", Ours),
        ("kfree", "(uint64)pa == 0x80ff0000", Ours),
        ("kalloc", "kmem.freelist->next == 0", Ours),
        (
            "bget",
            "blockno == 33 && bcache.head.next->refcnt == 0",
            Ours,
        ),
        ("bget", "bcache.buf[blockno % 30].valid", Ours),
        (
            "wakeup",
            "proc[0].pid == 1 && (int)proc[0].state == 2",
            Ours,
        ),
        // An enum is nothing that GDB translates.
        ("wakeup", "proc[0].state == SLEEPING", Theirs),
        ("syscall", "((struct proc *)$tp)->pid == 1", Ours),
        ("syscall.c:143", "num == 15", Ours),
        ("syscall.c:142", "p->trapframe->a7 == 7", Ours),
        ("acquire", "lk == &kmem.lock && lk->cpu == 0", Ours),
        ("acquire", "lk->name[0] == 112 && $satp != 0", Ours),
        ("devintr", "$tp == 1", Ours),
        ("devintr", "$priv == 1 && ($sstatus & 256)", Ours),
        // Nothing is mapped there in the kernel.
        ("syscall", "*(int *)0x10 == 1", Ours),
        ("syscall", "cpuid() == 0", Theirs),
    ];
    for harts in [1, 3] {
        let server = std::cell::RefCell::new(None);
        let connect = |commands: &[&str]| {
            let fresh = Server::xv6_on(harts);
            let gdb = Gdb::xv6(&fresh, commands);
            *server.borrow_mut() = Some(fresh);
            gdb
        };
        // It is called for init and for the shell, and then for nobody. A few at a time,
        // since GDB alone takes long.
        for conditions in conditions.chunks(4) {
            assert_same_stops(&connect, &["kexec"], "kinit", conditions);
        }
    }
}

#[test]
#[ignore = "needs GDB"]
fn a_condition_that_does_not_hold_hides_no_other_stop() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    let server = Server::ledger();
    let (text, _) = debug(
        &server,
        &[
            "break pay",
            "continue",
            // Where the line after the next begins, and where `deposit` returns to.
            "break 39 if amount == 78",
            "next",
            "next",
            "continue",
            "break deposit",
            "continue",
            "up",
            "break *$pc if amount == 77",
            "down",
            "delete 1 2 3",
            "finish",
            "delete",
            // Another condition for the same breakpoint, and then none.
            "break deposit if amount == 30",
            "continue",
            "condition 5 amount == 50",
            "continue",
            "condition 5",
            "continue",
            // Two at one place.
            "break deposit if amount == 80",
            "condition 5 amount == 90",
            "continue",
            "continue",
            "disable 5",
            "reverse-continue",
        ],
    );
    assert_order(
        &text,
        &[
            "+next",
            "38\t",
            "+next",
            "39\t  return amount;",
            "+continue",
            "+finish",
            "pay (account=0x80001000 <savings>, day=2)",
            "+break deposit if amount == 30",
            "amount=30",
            "+condition 5 amount == 50",
            "amount=50",
            "+condition 5",
            "amount=60",
            "+condition 5 amount == 90",
            "amount=80",
            "amount=90",
            "+reverse-continue",
            "amount=80",
        ],
    );
}

/// GDB sets breakpoints of its own to step, and says nothing if there is one of the
/// user's already.
#[test]
#[ignore = "needs GDB"]
fn conditions_that_do_not_hold_change_no_step() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    // Where lines begin, and where calls return to.
    let mut breakpoints: Vec<_> = (31..=59)
        .map(|line| format!("break {line} if ledger.total == 12345"))
        .collect();
    for place in [
        "*deposit",
        "*pay",
        "*print_number",
        "*0x800000f0",
        "*0x80000168",
        "*0x800001d2",
    ] {
        breakpoints.push(format!("break {place} if ledger.total == 12345"));
    }
    let steps = [
        // Over calls, into them and out of them, from lines that begin with one, too.
        "next 3",
        "next",
        "step",
        "step",
        "step",
        "step",
        "finish",
        "next",
        "next",
        "step",
        "step",
        "step",
        "finish",
        "next",
        "until",
        "until",
        "next",
        "stepi",
        "nexti",
        "nexti 9",
        "stepi 40",
        "finish",
        "advance deposit",
        "up",
        "advance 39",
        "step 7",
        "next 5",
        "until 39",
        "nexti 30",
        "step 11",
        "tbreak print_number",
        "continue",
        "next",
        "next",
        "tbreak print_number",
        "continue",
        "finish",
        "next",
        // And the same back.
        "reverse-step",
        "reverse-step",
        "reverse-next",
        "reverse-next",
        "reverse-finish",
        "reverse-next",
        "reverse-next",
        "reverse-step",
        "reverse-step",
        "reverse-step",
        "reverse-finish",
        "reverse-stepi",
        "reverse-nexti",
        "reverse-nexti 12",
        "reverse-step 9",
        "reverse-next 5",
        "reverse-finish",
        "reverse-next 3",
        "next 2",
        "step 5",
        "finish",
        "reverse-next 2",
        "step 3",
        "reverse-stepi 25",
        "finish",
    ];
    let run = |mode: &str, inserted: &str| {
        let server = Server::ledger();
        let mode = format!("set breakpoint condition-evaluation {mode}");
        let inserted = format!("set breakpoint always-inserted {inserted}");
        let mut commands = vec!["tbreak main", "continue", &mode, &inserted];
        commands.extend(breakpoints.iter().map(String::as_str));
        commands.push("echo stepping\\n");
        for step in steps {
            commands.extend([step, "print $pc", "print $sp", "print ledger.total"]);
        }
        let (text, _) = debug(&server, &commands);
        let (_, text) = text.split_once("\nstepping\n").expect(&text);
        text.to_string()
    };
    // Whether GDB takes its breakpoints away at a stop.
    for inserted in ["off", "on"] {
        let of_gdb = run("host", inserted);
        assert_eq!(values(&of_gdb).len(), 3 * steps.len(), "{of_gdb}");
        let of_lemu = run("auto", inserted);
        for (ours, theirs) in of_lemu.lines().zip(of_gdb.lines()) {
            assert_eq!(ours, theirs, "\n{of_lemu}\n--- GDB alone:\n{of_gdb}");
        }
        assert_eq!(of_lemu, of_gdb);
    }
}

/// GDB goes back over a line instruction by instruction, and is asked for a condition
/// that it cannot translate at every hit. Either takes for ever here.
#[test]
#[ignore = "needs GDB"]
fn what_gdb_does_in_many_movements_can_be_interrupted() {
    if only_lemu("GDB records too slowly for a long run") {
        return;
    }
    for command in ["reverse-step", "continue"] {
        let server = Server::ledger();
        let gdb = Gdb::start(
            &server,
            Path::new(LEDGER),
            &[
                "break main",
                "continue",
                "set variable endless = 1",
                "continue",
                "delete",
                "break 56 if $_streq(savings.owner, \"nobody\")",
                "echo searching\\n",
                command,
                "print idle > 0",
            ],
        );
        server.output.wait_for("550\n");
        thread::sleep(Duration::from_secs(1));
        gdb.interrupt();
        gdb.output.wait_for("\nsearching\n");
        thread::sleep(Duration::from_secs(1));
        gdb.interrupt();
        let (text, _) = gdb.finish();
        let expected = ["SIGINT", "searching", "SIGINT", "+print idle > 0", "= 1"];
        assert_order(&text, &expected);
    }
}

/// A breakpoint of GDB's own can be hit where it does not count, for another call of the
/// same function. GDB then says the condition of the user's again, although its own is
/// still there.
#[test]
#[ignore = "needs GDB"]
fn conditions_that_do_not_hold_hide_no_breakpoint_of_gdb() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    let never = "if ledger.total == 12345";
    let returns = &format!("break *0x800000f0 {never}");
    let begins = &format!("break *print_number {never}");
    let line = &format!("break 39 {never}");
    let always = "set breakpoint always-inserted on";
    for commands in [
        &["tbreak print_number", "continue", returns, "next"][..],
        &["tbreak *0x800000ec", "continue", returns, "nexti"],
        &[
            "break 44",
            "continue",
            "continue",
            "continue",
            "delete",
            begins,
            "reverse-next",
        ],
        // The user's is there already when GDB sets its own.
        &["break deposit", always, "continue", line, "finish"],
        &["break deposit", always, "continue", line, "advance 39"],
        // An inner call returns first, and nothing is left of what showed the setting.
        &[
            "break print_number",
            "break main",
            always,
            "continue",
            "continue",
            "continue",
            "delete",
            returns,
            "finish",
        ],
    ] {
        let run = |mode: &str| {
            let server = Server::ledger();
            let mode = format!("set breakpoint condition-evaluation {mode}");
            let mut all = vec![&*mode];
            all.extend(commands);
            all.extend(["print $pc", "print $sp", "print ledger.total"]);
            let (text, _) = debug(&server, &all);
            let values = values(&text).into_iter();
            values.map(|value| value.to_string()).collect::<Vec<_>>()
        };
        let (ours, theirs) = (run("auto"), run("host"));
        assert_eq!(theirs.len(), 3, "{commands:?}");
        assert_eq!(ours, theirs, "{commands:?}");
    }
}

/// Numbers that are the same in every run (SplitMix64).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ mixed >> 31) % limit as u64) as usize
    }

    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// What random sessions with a program are made of.
struct Subject<'a> {
    /// These set the breakpoints up to the number `kept`, which stay.
    start: &'a [&'a str],
    kept: usize,
    places: &'a [&'a str],
    /// Conditions that never hold, and others.
    never: &'a [&'a str],
    sometimes: &'a [&'a str],
    /// Movements that only this one has.
    more: &'a [&'a str],
    /// What is printed after each command.
    shown: &'a [&'a str],
    length: usize,
}

const MOVEMENTS: &[&str] = &[
    "next",
    "next",
    "next 3",
    "step",
    "step",
    "step 4",
    "finish",
    "finish",
    "stepi",
    "nexti",
    "nexti 5",
    "until",
    "continue",
    "up",
    "down",
    "reverse-next",
    "reverse-step",
    "reverse-finish",
    "reverse-nexti",
    "reverse-stepi 3",
    "reverse-continue",
];

impl Subject<'_> {
    fn breakpoint(&self, random: &mut Random) -> String {
        let place = random.pick(self.places);
        match random.below(20) {
            0..14 => format!("break {place} if {}", random.pick(self.never)),
            14..18 => format!("break {place} if {}", random.pick(self.sometimes)),
            18 => format!("break {place}"),
            _ => format!("tbreak {place}"),
        }
    }

    fn session(&self, random: &mut Random) -> Vec<String> {
        let inserted = random.pick(&["on", "off"]);
        let mut all = vec![format!("set breakpoint always-inserted {inserted}")];
        all.extend(self.start.iter().map(|command| command.to_string()));
        for _ in 0..3 + random.below(10) {
            all.push(self.breakpoint(random));
        }
        for _ in 0..self.length {
            let number = self.kept + 1 + random.below(18);
            all.push(match random.below(100) {
                0..16 => self.breakpoint(random),
                16..22 => format!("{} {number}", random.pick(&["delete", "disable", "enable"])),
                22..25 => format!("condition {number} {}", random.pick(self.never)),
                25..27 => format!("condition {number}"),
                27..37 => {
                    let command = random.pick(&["advance", "until"]);
                    format!("{command} {}", random.pick(self.places))
                }
                37..50 if !self.more.is_empty() => random.pick(self.more).into(),
                _ => random.pick(MOVEMENTS).into(),
            });
            all.extend(self.shown.iter().map(|command| command.to_string()));
        }
        all
    }

    /// Runs sessions once with the conditions evaluated by GDB and once by LeMU.
    /// `LEMU_ROUNDS` sets how many, `LEMU_SEED` the number of the first.
    fn compare(&self, rounds: u64, connect: impl Fn(&[&str]) -> (Server, Gdb)) {
        let setting = |name: &str, usual: u64| {
            let value = std::env::var(name).ok();
            value.map_or(usual, |value| value.parse().unwrap())
        };
        let first = setting("LEMU_SEED", 1);
        let rounds = setting("LEMU_ROUNDS", rounds);
        let mut left_out = vec![];
        for seed in first..first + rounds {
            let session = self.session(&mut Random(seed << 20));
            let run = |mode: &str| -> Option<Vec<String>> {
                let mode = format!("set breakpoint condition-evaluation {mode}");
                let mut commands = vec![&*mode];
                commands.extend(session.iter().map(String::as_str));
                let (_server, mut gdb) = connect(&commands);
                if !ends(&mut gdb.child) {
                    gdb.child.kill().unwrap();
                    gdb.child.wait().unwrap();
                    return None;
                }
                let text = gdb.output.all();
                let (_, text) = text.split_once("+set breakpoint always").expect(&text);
                // This comes with every stop in a call, also with one that GDB keeps to
                // itself.
                let lines = text
                    .lines()
                    .filter(|line| !line.contains("lemu: This call"));
                Some(lines.map(str::to_string).collect())
            };
            // Some go to where the machine waits for ever, or take GDB too long.
            let Some(of_gdb) = run("host") else {
                left_out.push(seed);
                continue;
            };
            let of_lemu = run("auto");
            let of_lemu = of_lemu.unwrap_or_else(|| panic!("seed {seed}: only LeMU is stuck"));
            let same = of_lemu
                .iter()
                .zip(&of_gdb)
                .take_while(|(a, b)| a == b)
                .count();
            let around = |lines: &[String]| {
                let end = lines.len().min(same + 6);
                lines[same.saturating_sub(40).min(end)..end].join("\n")
            };
            assert!(
                of_lemu == of_gdb,
                "seed {seed}: LEMU_SEED={seed} LEMU_ROUNDS=1 repeats it\n\
                 {}\n--- GDB alone:\n{}",
                around(&of_lemu),
                around(&of_gdb),
            );
        }
        // Nothing is known about these, so they are no success.
        let count = left_out.len() as u64;
        let text = format!(
            "{count} of {rounds} sessions not compared, since GDB alone took longer than \
             {PATIENCE:?}: seeds {left_out:?}"
        );
        assert!(count * 10 <= rounds, "{text}");
        println!("{text}");
    }
}

#[test]
#[ignore = "needs GDB, and takes long"]
fn random_sessions_stop_where_gdb_says() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    let lines: Vec<String> = (30..60).map(|line| line.to_string()).collect();
    let mut places: Vec<&str> = lines.iter().map(String::as_str).collect();
    // Functions, and where calls return to.
    places.extend(["deposit", "pay", "print_number", "*deposit", "*pay"]);
    places.extend(["*0x800000a8", "*0x800000f0", "*0x80000168", "*0x800001d2"]);
    let subject = Subject {
        start: &["tbreak main", "continue"],
        kept: 1,
        places: &places,
        never: &[
            "ledger.total == 12345",
            "$sp == 3",
            "account->balance == 7",
            "amount == 78",
        ],
        sometimes: &[
            "ledger.total > 60",
            "ledger.total % 20 == 10",
            "amount == 50",
            "$sp > 4",
        ],
        more: &["print pay(&savings, 0)"],
        shown: &["print $pc", "print $sp", "print ledger.total"],
        length: 45,
    };
    subject.compare(100, |commands| {
        let server = Server::ledger();
        let gdb = Gdb::start(&server, Path::new(LEDGER), commands);
        (server, gdb)
    });
}

#[test]
#[ignore = "needs GDB, and LEMU_XV6, and takes long"]
fn random_sessions_with_harts_stop_where_gdb_says() {
    if only_lemu("QEMU evaluates no conditions") {
        return;
    }
    let subject = Subject {
        // Each hart comes to `trapinithart`, the first one before it lets the others go
        // on. While they wait for that, in a loop of one line, GDB cannot go back over the
        // line in a reasonable time: it asks for each instruction.
        start: &[
            "tbreak main",
            "continue",
            "break trapinithart",
            "break kexec",
            "continue",
            "continue",
            "continue",
        ],
        kept: 3,
        places: &[
            "kalloc",
            "kfree",
            "acquire",
            "release",
            "memset",
            "myproc",
            "mycpu",
            "push_off",
            "pop_off",
            "kalloc.c:58",
            "kalloc.c:60",
            "kalloc.c:62",
            "kalloc.c:72",
            "kalloc.c:73",
            "kalloc.c:74",
            "kalloc.c:75",
            "kalloc.c:77",
            "kalloc.c:78",
            "initlock",
            "mappages",
            "walk",
            "allocproc",
            "scheduler",
        ],
        never: &["kmem.freelist == 5", "$sp == 3", "ticks == 987654321"],
        sometimes: &["$a0 > 4", "$tp == 1", "kmem.freelist != 0"],
        more: &[
            "thread 1",
            "thread 2",
            "thread 3",
            "set scheduler-locking on",
            "set scheduler-locking off",
            "set scheduler-locking step",
            "set scheduler-locking replay",
        ],
        shown: &["print $pc", "print $sp", "print $tp", "print ticks"],
        length: 18,
    };
    subject.compare(20, |commands| {
        let server = Server::xv6_on(3);
        let gdb = Gdb::xv6(&server, commands);
        (server, gdb)
    });
}

#[test]
#[ignore = "needs GDB"]
fn a_program_for_aarch64_stops_at_breakpoints_and_steps() {
    let (text, _) = debug_aarch64(&[
        "x/2i $pc",
        "break deposit if amount == 70",
        "continue",
        "backtrace",
        "print ledger.total",
        "print/x $pc",
        "stepi",
        "print/x $pc",
        "next",
        "finish",
        "tbreak print_number",
        "continue",
        "info breakpoints",
    ]);
    assert_order(
        &text,
        &[
            "=> 0x40200000 <_start>:\tldr\tx1, 0x",
            "<_start+4>:\tmov\tsp, x1",
            "Breakpoint 1, deposit (account=0x40202020 <wages>, amount=70)",
            "#0  deposit (account=0x40202020 <wages>, amount=70)",
            "in pay (account=0x40202020 <wages>, day=7)",
            "in main ()",
            "$1 = 210",
            "$2 = 0x40200fb4",
            "+stepi",
            "$3 = 0x40200fb8",
            "+next",
            "account->deposits++;",
            "+finish",
            "pay (account=0x40202020 <wages>, day=7)",
            "return amount;",
            "Temporary breakpoint 2, print_number (value=550)",
            "stop only if amount == 70",
            "breakpoint already hit 1 time",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_program_for_aarch64_is_watched() {
    let (text, _) = debug_aarch64(&[
        "watch ledger.limit",
        "continue",
        "print day",
        "continue",
        "print day",
        "delete",
        "rwatch ledger.total",
        "continue",
        "backtrace",
        "x/i $pc",
    ]);
    assert_order(
        &text,
        &[
            "Hardware watchpoint 1: ledger.limit",
            "Old value = 5000",
            "New value = 90",
            "main () at ./ledger.c:",
            "$1 = 8",
            "Old value = 90",
            "New value = 429496729690",
            "$2 = 9",
            "Hardware read watchpoint 2: ledger.total",
            "Value = 550",
            "in main ()",
            "=> 0x",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn registers_and_memory_of_aarch64_can_be_changed() {
    let (text, _) = debug_aarch64(&[
        "break deposit",
        "continue",
        "set variable amount = 1010",
        "set variable savings = wages",
        "print savings",
        "set variable $x19 = 0x123456789abcdef0",
        "print/x $x19",
        "print/x $cpsr & 0xf",
        "set variable $cpsr = $cpsr | 0x60000000",
        "print/x (unsigned) $cpsr >> 28 & 6",
        "print $sp == $x29 - 32",
        "delete",
        "break print_number",
        "continue",
        "print value",
        "print/x $x19",
        "break halt",
        // It prints nothing then.
        "return",
        "continue",
        "x/2dg $x1",
    ]);
    assert_order(
        &text,
        &[
            "\"wages\", balance = 1000, deposits = 0, next = 0x40202000 <savings>}",
            "= 0x123456789abcdef0",
            "= 0x5",
            "= 0x6",
            "Breakpoint 2, print_number (value=1550)",
            "= 1550",
            "= 0x123456789abcdef0",
            "Breakpoint 3, ",
            // What the program ends with: the reason, and the code of `main`.
            "131110\t1",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn vector_registers_of_aarch64_are_read_and_changed() {
    let shown = [
        "print/x $v3.d.u",
        "print/x $q3.u",
        "print/x $fpsr",
        "print/x $fpcr",
    ];
    let mut commands = vec![
        "print/x $v3.d.u",
        "set variable $v3.d.u[0] = 0x1122334455667788",
        "set variable $v3.d.u[1] = 0x99",
        "set variable $fpsr = 0x0800009f",
        "set variable $fpcr = 0x07c00000",
    ];
    commands.extend(shown);
    commands.push("stepi");
    commands.extend(shown);
    // A part of another size, and what the machine has for it.
    commands.extend([
        "set variable $s3 = 1.5",
        "print/x $v3.d.u",
        "print $v3.s.f[0]",
    ]);
    let (text, _) = debug_aarch64(&commands);
    let changed = [
        " = {0x1122334455667788, 0x99}",
        " = 0x991122334455667788",
        " = 0x800009f",
        " = 0x7c00000",
    ];
    let mut expected = vec!["$1 = {0x0, 0x0}"];
    expected.extend(changed);
    expected.extend(changed);
    expected.push(" = 1.5");
    assert_order(&text, &expected);
}

#[test]
#[ignore = "needs GDB"]
fn a_program_for_aarch64_goes_back() {
    let (text, _) = debug_aarch64(&with_past(&[
        "break print_number",
        "continue",
        "print ledger.limit",
        "watch ledger.limit",
        "reverse-continue",
        "print day",
        "print ledger.limit",
        "reverse-continue",
        "print day",
        "delete",
        "break deposit",
        "reverse-continue",
        "print $here = $pc",
        "stepi",
        "print $pc == $here + 4",
        "reverse-stepi",
        "print $pc == $here",
        "reverse-stepi",
        "print $pc == $here - 4",
        "reverse-finish",
    ]));
    assert_order(
        &text,
        &[
            "print_number (value=550)",
            "$1 = 429496729690",
            "+reverse-continue",
            "Old value = 429496729690",
            "New value = 90",
            "$2 = 9",
            "$3 = 90",
            "+reverse-continue",
            "Old value = 90",
            "New value = 5000",
            "$4 = 8",
            "deposit (account=0x40202020 <wages>, amount=90)",
            "$6 = 1",
            "$7 = 1",
            "$8 = 1",
            "+reverse-finish",
            "pay (account=0x40202020 <wages>, day=9)",
            "deposit(account, amount);",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_change_in_the_past_of_aarch64_gives_another_future() {
    let (text, _) = debug_aarch64(&with_past(&[
        "break print_number",
        "continue",
        "tbreak deposit if amount == 70",
        "reverse-continue",
        "set variable amount = 1070",
        "continue",
    ]));
    assert_order(
        &text,
        &[
            "print_number (value=550)",
            "deposit (account=0x40202020 <wages>, amount=70)",
            "+continue",
            "print_number (value=1550)",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_function_for_aarch64_can_be_called() {
    let (text, _) = debug_aarch64(&[
        "break deposit if amount == 20",
        "continue",
        "delete",
        "print $before = $pc",
        "print pay(&savings, 3)",
        "print savings",
        "print $pc == $before",
        "break print_number",
        "continue",
    ]);
    assert_order(
        &text,
        &[
            "deposit (account=0x40202000 <savings>, amount=20)",
            "$2 = 30",
            "\"savings\", balance = 30, deposits = 1,",
            "$4 = 1",
            "print_number (value=580)",
        ],
    );
}

#[test]
#[ignore = "needs GDB"]
fn a_call_in_the_past_of_aarch64_changes_nothing_there() {
    if only_lemu("GDB does not go back after a call") {
        return;
    }
    let (text, errors) = debug_aarch64(&[
        "tbreak halt",
        "continue",
        "tbreak deposit if amount == 70",
        "reverse-continue",
        "print $here = $pc",
        // It changes two variables on its way.
        "print pay(&savings, 5)",
        "print savings.balance",
        "print $pc == $here",
        // One that stops on its way is finished by hand.
        "tbreak deposit",
        "print pay(&savings, 6)",
        "finish",
        "finish",
        "print savings.balance",
        "watch ledger.limit",
        "continue",
        "print ledger.total",
    ]);
    assert_order(
        &text,
        &[
            "deposit (account=0x40202020 <wages>, amount=70)",
            "$2 = 50",
            "$3 = 120",
            "$4 = 1",
            "deposit (account=0x40202000 <savings>, amount=60)",
            "+finish",
            "pay (account=0x40202000 <savings>, day=6)",
            "= 60",
            "= 120",
            "Old value = 5000",
            "New value = 90",
            "= 450",
        ],
    );
    assert!(!(text + &errors).contains(ANOTHER_FUTURE));
}

/// The process of this program calls the system, with 1 at first.
#[test]
#[ignore = "needs GDB"]
fn a_step_goes_into_a_system_call_of_aarch64_and_back() {
    if only_lemu("it names the system registers otherwise, and does not go back") {
        return;
    }
    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lemu/tests/aarch64-programs/calls.elf"
    );
    let program = Path::new(program);
    let server = Server::start(program);
    let gdb = Gdb::start(
        &server,
        program,
        &[
            "tbreak add",
            "continue",
            "print $esr_el1 >> 26 == 0x15",
            "print $call = $elr_el1 - 4",
            "tbreak *$call",
            "reverse-continue",
            "x/i $pc",
            "print $cpsr",
            "print $sp == $sp_el0",
            "stepi",
            "print $pc == $vbar_el1 + 0x400",
            "print $cpsr",
            "print $sp == $sp_el0",
            "reverse-stepi",
            "print $pc == $call",
        ],
    );
    let (text, _) = gdb.finish();
    assert_order(
        &text,
        &[
            "$1 = 1",
            ":\tsvc\t#0x0",
            "$3 = [ EL=0",
            "$4 = 1",
            "+stepi",
            "$5 = 1",
            "$6 = [ SP EL=1 F I A D",
            "$7 = 0",
            "+reverse-stepi",
            "$8 = 1",
        ],
    );
}

/// The first process has made another one, and since then a timer has interrupted.
#[test]
#[ignore = "needs GDB, for release builds"]
fn a_kernel_for_aarch64_goes_back_over_timer_interrupts() {
    if only_lemu("GDB cannot record what a kernel does") {
        return;
    }
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lemu/tests/aarch64-xv6");
    let kernel = files.join("kernel");
    let server = Server::with_disk(&kernel, Some(&files.join("fs.img")));
    let commands = &[
        "tbreak sys_fork",
        "continue",
        "backtrace 3",
        "tbreak timerintr",
        "continue",
        "tbreak timerintr",
        "continue",
        "backtrace 3",
        "set $ticks = *(int *)&ticks",
        "print *(int *)&nextpid",
        "watch *(int *)&nextpid",
        "reverse-continue",
        "backtrace 2",
        "print $ticks - *(int *)&ticks > 0",
        "delete",
        // And forward again over the same interrupts.
        "tbreak timerintr",
        "continue",
        "tbreak timerintr",
        "continue",
        "print $ticks - *(int *)&ticks",
        "print *(int *)&nextpid",
    ];
    let (text, _) = Gdb::start(&server, &kernel, commands).finish();
    assert_order(
        &text,
        &[
            "Temporary breakpoint 1, ",
            " in sys_fork ()",
            "in syscall ()",
            "in usertrap ()",
            "Temporary breakpoint 3, ",
            " in timerintr ()",
            "in devintr ()",
            "$1 = 3",
            "+reverse-continue",
            "Hardware watchpoint 4: *(int *)&nextpid",
            "Old value = 3",
            "New value = 2",
            " in allocpid ()",
            "in allocproc ()",
            "$2 = 1",
            "$3 = 0",
            "$4 = 3",
        ],
    );
}

/// Two cores add 1 to a balance without a lock, and one overwrites what the other had
/// added.
#[test]
#[ignore = "needs GDB"]
fn the_cores_of_aarch64_are_threads_that_go_back_together() {
    if only_lemu("it does not choose the order of the cores") {
        return;
    }
    let program = Path::new(env!("CARGO_MANIFEST_DIR"));
    let program = program.join("../lemu/tests/aarch64-programs/race.elf");
    let order = ["--harts", "2", "--seed", "2", "--turns", "30"];
    let server = Server::with_options(&program, &order.map(OsStr::new));
    let commands = [
        "break wrong",
        "continue",
        "info threads",
        "break *(char *) deposit + 12",
        "reverse-continue",
        "print $_thread",
        "print $x9",
        "reverse-continue",
        "print $_thread",
        "print $x9",
        "info threads",
        "thread 1",
        "print balance",
        "print before",
        "watch balance",
        "continue",
        "print $_thread",
        "delete 2-3",
        "continue",
    ];
    let (text, _) = Gdb::start(&server, &program, &commands).finish();
    assert_order(
        &text,
        &[
            "hit Breakpoint 1, wrong (found=5)",
            "* 1 ",
            "(hart 0)",
            "wrong (found=5)",
            "(hart 1, off)",
            "+reverse-continue",
            "$1 = 1",
            "$2 = 5",
            "+reverse-continue",
            "$3 = 2",
            "$4 = 5",
            "* 2 ",
            // It has loaded the balance, and stores its sum after the other core.
            "+thread 1",
            "$5 = 4",
            "$6 = 4",
            "Old value = 4",
            "New value = 5",
            "$7 = 2",
            "+continue",
            "Thread 1 hit Breakpoint 1, wrong (found=5)",
        ],
    );
}
