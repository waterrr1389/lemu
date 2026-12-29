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
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const LEDGER: &str = "ledger.elf";
const CALLS: &str = "calls.elf";
/// The directory of the program, which its debug information starts from.
const SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/gdb");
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
        let mut lemu = Command::new(env!("CARGO_BIN_EXE_lemu"));
        lemu.arg("gdb").arg(program).args(["--port", "0"]);
        lemu.args(["--harts", &harts]);
        if let Some(disk) = disk {
            lemu.arg("--disk").arg(disk);
        }
        Self::spawn(&mut lemu, |line| {
            line.strip_prefix("Waiting for gdb on 127.0.0.1:")
        })
    }

    fn start_qemu(program: &Path, disk: Option<&Path>, harts: &str) -> Self {
        const ELF_CLASS: usize = 4;
        let bits = match std::fs::read(program).unwrap()[ELF_CLASS] {
            1 => 32,
            _ => 64,
        };
        // QEMU says which port it chose only when it waits for a connection.
        // Choosing one for it could give two tests the same.
        let socket = "socket,id=gdb,host=127.0.0.1,port=0,server=on,wait=on,nodelay=on";
        let mut qemu = Command::new(format!("qemu-system-riscv{bits}"));
        qemu.args(["-machine", "virt", "-bios", "none", "-display", "none"])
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

fn gdb_program() -> String {
    if let Ok(name) = std::env::var("LEMU_GDB") {
        return name;
    }
    let works = |name: &str| {
        let version = Command::new(name).arg("--version").output();
        version.is_ok_and(|output| output.status.success())
    };
    let names = ["riscv64-linux-gnu-gdb", "gdb-multiarch", "gdb"];
    let name = names.into_iter().find(|name| works(name));
    name.expect("no GDB for RISC-V; LEMU_GDB can name one")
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
        let mut gdb = Self::command(Path::new(SOURCES));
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
        let mut gdb = Self::command(&tree);
        gdb.arg("-x").arg(file);
        Self::spawn(gdb, commands)
    }

    fn command(directory: &Path) -> Command {
        let mut gdb = Command::new(gdb_program());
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
    let mut all = vec!["tbreak main", "continue"];
    if is_qemu() {
        all.push("record full");
    }
    all.extend(commands);
    debug(server, &all).0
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
