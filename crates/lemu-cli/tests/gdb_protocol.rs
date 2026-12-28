//! `lemu gdb`, asked with the packets of GDB's remote protocol.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, Command, Stdio},
    time::Duration,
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
/// Much longer than an answer takes.
const PATIENCE: Duration = Duration::from_secs(60);

fn program(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let image = PROGRAM.iter().flat_map(|word| word.to_le_bytes());
    std::fs::write(&path, image.collect::<Vec<_>>()).unwrap();
    path
}

struct Server {
    child: Child,
    port: u16,
    _errors: BufReader<ChildStderr>,
}

impl Server {
    fn start(program: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
            .arg("gdb")
            .arg(program)
            .args(["--port", "0"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut errors = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        errors.read_line(&mut line).unwrap();
        let port = line.trim().strip_prefix("Waiting for gdb on 127.0.0.1:");
        let port = port.and_then(|port| port.parse().ok());
        Self {
            port: port.unwrap_or_else(|| panic!("no port in {line:?}")),
            child,
            _errors: errors,
        }
    }

    fn enter(&mut self, text: &str) {
        let input = self.child.stdin.as_mut().unwrap();
        input.write_all(text.as_bytes()).unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Client(TcpStream);

impl Client {
    fn connect(server: &Server) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        Self(stream)
    }

    /// Without acknowledgements from here on.
    fn plainly(server: &Server) -> Self {
        let mut client = Self::connect(server);
        client.write("$QStartNoAckMode#b0");
        assert_eq!(client.bytes(1), "+");
        assert_eq!(client.packet(), "OK");
        client
    }

    fn write(&mut self, text: &str) {
        self.0.write_all(text.as_bytes()).unwrap();
    }

    fn bytes(&mut self, count: usize) -> String {
        let mut bytes = vec![0; count];
        self.0.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn packet(&mut self) -> String {
        assert_eq!(self.bytes(1), "$");
        let mut data = String::new();
        loop {
            match self.bytes(1).as_str() {
                "#" => break,
                next => data += next,
            }
        }
        let sum = data.bytes().fold(0_u8, |sum, byte| sum.wrapping_add(byte));
        assert_eq!(self.bytes(2), format!("{sum:02x}"));
        data
    }

    fn send(&mut self, data: &str) {
        let sum = data.bytes().fold(0_u8, |sum, byte| sum.wrapping_add(byte));
        self.write(&format!("${data}#{sum:02x}"));
    }

    fn ask(&mut self, data: &str) -> String {
        self.send(data);
        self.packet()
    }

    /// The report of a stop, and what the user is told before it.
    fn go(&mut self, data: &str) -> (String, String) {
        self.send(data);
        let mut told = String::new();
        loop {
            let packet = self.packet();
            let Some(digits) = packet.strip_prefix('O') else {
                return (packet, told);
            };
            let bytes = digits.as_bytes().chunks(2);
            let bytes = bytes.map(|pair| std::str::from_utf8(pair).unwrap());
            told.extend(bytes.map(|pair| char::from(u8::from_str_radix(pair, 16).unwrap())));
        }
    }
}

#[test]
fn packets_are_acknowledged_until_both_agree_not_to() {
    let server = Server::start(&program("acknowledged.bin"));
    let mut client = Client::connect(&server);
    client.write("$p20#d2");
    assert_eq!(client.bytes(1), "+");
    assert_eq!(client.packet(), "00000080");
    // It did not arrive well there.
    client.write("-");
    assert_eq!(client.packet(), "00000080");
    // It did not arrive well here.
    client.write("$p20#00");
    assert_eq!(client.bytes(1), "-");
    client.write("$QStartNoAckMode#b0");
    assert_eq!(client.bytes(1), "+");
    assert_eq!(client.packet(), "OK");
    client.write("+$p20#d2");
    assert_eq!(client.packet(), "00000080");
}

#[test]
fn what_is_not_there_is_refused_or_unknown() {
    let server = Server::start(&program("refused.bin"));
    let mut client = Client::plainly(&server);
    for unknown in ["", "vMustReplyEmpty", "qNothing", "Z9,0,0", "!"] {
        assert_eq!(client.ask(unknown), "", "{unknown}");
    }
    for wrong in [
        "p",
        "p99999999999",
        "p2000",
        "P0=01000000",
        "P1=00",
        "G00",
        "M80000000,4:00",
        "M0,1:00",
        "mxyz,1",
        "m80000000",
        "Z0,80000000",
        "Z2,0,ffffffffffffffff",
        "vCont;x",
        "vCont;r1",
        "c80000000",
    ] {
        let answer = client.ask(wrong);
        assert!(answer.starts_with('E'), "{wrong}: {answer}");
    }
    // Text is only for those that know it.
    assert_eq!(client.ask("m0,4"), "E01");
    let features = client.ask("qSupported:error-message+;swbreak+");
    assert!(features.contains("PacketSize="), "{features}");
    assert_eq!(client.ask("m0,4"), "E.there is no memory at 0");
    // Nothing of this has changed anything.
    assert_eq!(client.ask("p20"), "00000080");
}

#[test]
fn a_read_ends_where_the_memory_does() {
    let server = Server::start(&program("end.bin"));
    let mut client = Client::plainly(&server);
    // The RAM has 128 MiB.
    assert_eq!(client.ask("m87fffffe,4"), "0000");
    assert!(client.ask("m88000000,4").starts_with('E'));
}

#[test]
fn registers_and_memory_change_in_the_order_of_their_bytes() {
    let server = Server::start(&program("changing.bin"));
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Pa=78563412"), "OK");
    assert_eq!(client.ask("pa"), "78563412");
    let all = client.ask("g");
    assert_eq!(all.len(), 33 * 8);
    assert_eq!(&all[80..88], "78563412");
    let changed = format!("{}01000000{}", &all[..80], &all[88..]);
    assert_eq!(client.ask(&format!("G{changed}")), "OK");
    assert_eq!(client.ask("g"), changed);
    assert_eq!(client.ask("M80001000,3:010203"), "OK");
    // `}` hides the character after it.
    assert_eq!(client.ask("X80001003,2:}\u{3}a"), "OK");
    assert_eq!(client.ask("m80001000,5"), "0102032361");
}

#[test]
fn the_description_has_every_register_that_can_be_read() {
    let server = Server::start(&program("described.bin"));
    let mut client = Client::plainly(&server);
    let mut text = String::new();
    loop {
        let part = client.ask(&format!(
            "qXfer:features:read:target.xml:{:x},400",
            text.len()
        ));
        text += &part[1..];
        if part.starts_with('l') {
            break;
        }
    }
    let attribute = |line: &str, name: &str| -> String {
        let start = line.find(name).unwrap() + name.len() + 2;
        line[start..].split('"').next().unwrap().into()
    };
    let registers: Vec<_> = text.lines().filter(|l| l.starts_with("<reg ")).collect();
    assert!(registers.len() > 40, "{text}");
    for line in registers {
        let number: u32 = attribute(line, "regnum").parse().unwrap();
        let bits: usize = attribute(line, "bitsize").parse().unwrap();
        let value = client.ask(&format!("p{number:x}"));
        assert_eq!(value.len(), bits / 4, "{line}: {value}");
    }
}

#[test]
fn a_program_waits_for_its_console_and_ends_without_leaving() {
    let mut server = Server::start(&program("console.bin"));
    server.enter("3\n");
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    assert_eq!(client.ask("Z0,8000000c,4"), "OK");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.starts_with("T05swbreak:;"), "{stop}");
    assert_eq!(client.ask("pa"), "06000000");
    let (stop, told) = client.go("vCont;s:1");
    assert!(stop.contains("20:10000080;"), "{stop}");
    assert_eq!(told, "");
    let (stop, told) = client.go("vCont;c");
    assert!(stop.starts_with("T00"), "{stop}");
    assert_eq!(told, "lemu: the program ended with exit code 12\n");
    assert_eq!(client.ask("pa"), "0c000000");
    let mut printed = [0];
    let output = server.child.stdout.as_mut().unwrap();
    output.read_exact(&mut printed).unwrap();
    assert_eq!(printed, *b"A");
}

#[test]
fn a_breakpoint_counts_where_the_program_counter_was_set() {
    let server = Server::start(&program("jump.bin"));
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    assert_eq!(client.ask("Z0,80000010,4"), "OK");
    assert_eq!(client.ask("P20=10000080"), "OK");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.starts_with("T05swbreak:;20:10000080;"), "{stop}");
    // To get past it, GDB steps, or takes it away.
    let (stop, _) = client.go("vCont;s");
    assert!(stop.contains("20:14000080;"), "{stop}");
}

#[test]
fn a_second_client_is_told_that_there_is_one() {
    let mut server = Server::start(&program("second.bin"));
    let mut first = Client::plainly(&server);
    // The machine waits for its console, and the server for the machine.
    first.send("vCont;c");
    let mut second = Client::connect(&server);
    for packet in ["qSupported:swbreak+", "vMustReplyEmpty"] {
        second.send(packet);
        assert_eq!(second.bytes(1), "+");
        let answer = second.packet();
        assert!(answer.starts_with("E.another GDB"), "{packet}: {answer}");
    }
    drop(second);
    // The first one has noticed nothing.
    first.write("\u{3}");
    let stop = first.packet();
    assert!(stop.starts_with("T02"), "{stop}");
    assert_eq!(first.ask("D"), "OK");
    let mut next = Client::plainly(&server);
    server.enter("7\n");
    let (stop, _) = next.go("vCont;c");
    assert!(stop.starts_with("T00"), "{stop}");
}

#[test]
fn a_client_may_come_while_the_one_before_leaves() {
    let server = Server::start(&program("handover.bin"));
    let mut first = Client::plainly(&server);
    let mut second = Client::connect(&server);
    second.send("p20");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(first.ask("Pa=07000000"), "OK");
    assert_eq!(first.ask("D"), "OK");
    assert_eq!(second.bytes(1), "+");
    assert_eq!(second.packet(), "00000080");
    second.send("pa");
    assert_eq!(second.bytes(1), "+");
    assert_eq!(second.packet(), "07000000");
}

#[test]
fn an_interrupt_ends_a_wait() {
    let mut server = Server::start(&program("waiting.bin"));
    let mut client = Client::plainly(&server);
    client.send("vCont;c");
    client.write("\u{3}");
    let stop = client.packet();
    assert!(stop.starts_with("T02"), "{stop}");
    // Only that one.
    server.enter("7\n");
    client.go("vCont;s");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.starts_with("T00"), "{stop}");
}

#[test]
fn a_step_back_undoes_one_and_ends_at_the_start() {
    let mut server = Server::start(&program("back.bin"));
    server.enter("3\n");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Z0,80000010,4"), "OK");
    client.go("vCont;c");
    assert_eq!(client.ask("pa"), "0c000000");
    let (stop, _) = client.go("bs");
    assert!(stop.contains("20:0c000080;"), "{stop}");
    assert_eq!(client.ask("pa"), "06000000");
    for packet in ["bc", "bs", "bc"] {
        let (stop, _) = client.go(packet);
        assert!(
            stop.starts_with("T05replaylog:begin;20:00000080;"),
            "{stop}"
        );
    }
    // The number is not asked for again.
    let (stop, _) = client.go("vCont;c");
    assert!(stop.contains("20:10000080;"), "{stop}");
    assert_eq!(client.ask("pa"), "0c000000");
}

#[test]
fn a_change_in_the_past_keeps_the_future_that_was() {
    let path = program("past.bin");
    let saved = saved(&path, "answer 5\ncontinue\ngoto 3\n");

    let server = Server::start(&saved);
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("pa"), "0a000000");
    // What is there already is no change.
    assert_eq!(client.ask("Pa=0a000000"), "OK");
    let (stop, told) = client.go("vCont;s");
    assert_eq!((stop.starts_with("T05"), told.as_str()), (true, ""));
    assert_eq!(client.ask("pa"), "14000000");
    assert_eq!(client.ask("Pa=64000000"), "OK");
    let (stop, told) = client.go("vCont;c");
    assert!(stop.starts_with("T00"), "{stop}");
    assert!(told.contains("another future now"), "{told}");
    assert!(told.contains("`main.2`"), "{told}");
    assert!(told.contains("exit code 100"), "{told}");
}

#[test]
fn a_client_leaves_nothing_but_the_machine_even_if_it_kills() {
    let mut server = Server::start(&program("leaving.bin"));
    server.enter("1\n");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Z0,80000004,4"), "OK");
    client.go("vCont;s");
    assert_eq!(client.ask("Z0,8000000c,4"), "OK");
    assert_eq!(client.ask("D"), "OK");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "04000080");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.starts_with("T00"), "{stop}");
    // VS Code kills when a session is stopped, and GDB when it connects again.
    assert_eq!(client.ask("vKill;a410"), "OK");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "18000080");
    client.send("k");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "18000080");
}

#[test]
fn an_interrupt_of_a_stopped_machine_is_none() {
    let mut server = Server::start(&program("late.bin"));
    server.enter("7\n");
    let mut client = Client::plainly(&server);
    client.write("\u{3}");
    let (stop, _) = client.go("vCont;s");
    assert!(stop.starts_with("T05"), "{stop}");
    client.write("\u{3}");
    assert_eq!(client.ask("Z0,80000008,4"), "OK");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.starts_with("T05"), "{stop}");
}

/// What the debugger saves after these commands, which `save` completes.
fn saved(program: &Path, commands: &str) -> PathBuf {
    let saved = program.with_extension("lemu");
    let mut debugger = Command::new(env!("CARGO_BIN_EXE_lemu"))
        .arg("debug")
        .arg(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = debugger.stdin.take().unwrap();
    let commands = format!("{commands}save {}\n", saved.display());
    input.write_all(commands.as_bytes()).unwrap();
    drop(input);
    assert!(debugger.wait().unwrap().success());
    saved
}

#[test]
fn a_step_back_stops_at_a_watched_access_and_then_undoes_it() {
    // t1 = 0x80001000, which gets 5.
    let code = [0x8000_1337_u32, 0x0050_0513, 0x00a3_2023, 0x0010_0073];
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("undone.bin");
    let image: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(&path, image).unwrap();
    let server = Server::start(&path);
    let mut client = Client::plainly(&server);
    for _ in 0..3 {
        client.go("vCont;s");
    }
    assert_eq!(client.ask("m80001000,1"), "05");
    assert_eq!(client.ask("Z2,80001000,4"), "OK");
    let (stop, _) = client.go("bs");
    assert!(stop.starts_with("T05watch:80001000;20:0c000080;"), "{stop}");
    assert_eq!(client.ask("z2,80001000,4"), "OK");
    let (stop, _) = client.go("bs");
    assert!(stop.starts_with("T0520:08000080;"), "{stop}");
    assert_eq!(client.ask("m80001000,1"), "00");
}

#[test]
fn a_step_back_goes_past_interrupts_that_follow_each_other() {
    let code = [
        0x0000_0297_u32, // auipc t0, 0
        0x01c2_8293,     // addi t0, t0, 28
        0x3052_9073,     // csrw mtvec, t0
        0x3044_5073,     // csrwi mie, 8
        0x3004_5073,     // csrwi mstatus, 8
        0x0015_0513,     // loop: addi a0, a0, 1
        0xffdf_f06f,     // j loop
        0x0015_8593,     // handler: addi a1, a1, 1
        0x3020_0073,     // mret
    ];
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("handlers.bin");
    let image: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(&path, image).unwrap();
    let twice = "step 6\ninterrupt 3\nstep 3\ninterrupt 3\nstep 3\n";
    let server = Server::start(&saved(&path, twice));
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "18000080");
    assert_eq!(client.ask("pb"), "02000000");
    // A breakpoint where the program was interrupted is not reached again.
    assert_eq!(client.ask("Z0,80000018,4"), "OK");
    let (stop, _) = client.go("bs");
    assert!(stop.starts_with("T0520:14000080;"), "{stop}");
    assert_eq!(client.ask("pb"), "00000000");
    // One in the handler is.
    let (stop, _) = client.go("vCont;s");
    assert!(stop.starts_with("T0520:18000080;"), "{stop}");
    assert_eq!(client.ask("Z0,8000001c,4"), "OK");
    assert_eq!(client.ask("z0,80000018,4"), "OK");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.contains("20:1c000080;"), "{stop}");
}

/// Runs to its end, and has a function besides, which adds 5 to a0 and stores
/// that. It is saved after two steps.
fn before_a_call(name: &str) -> Server {
    let code = [
        0x8000_2137_u32, // lui sp, 0x80002
        0x0010_0513,     // li a0, 1
        0x0015_0513,     // addi a0, a0, 1
        0x0010_0073,     // ebreak
        0x0055_0513,     // function: addi a0, a0, 5
        0x8000_1337,     // lui t1, 0x80001
        0x00a3_2023,     // sw a0, 0(t1)
        0x0000_8067,     // ret
    ];
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let image: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(&path, image).unwrap();
    Server::start(&saved(&path, "continue\ngoto 2\n"))
}

/// What GDB sends to call the function, up to where it runs.
const CALL: [&str; 5] = [
    "M80001ff0,4:73001000",
    "P1=f01f0080",
    "P2=f01f0080",
    "P20=10000080",
    "Z0,80001ff0,4",
];
/// What it sends afterwards, only for registers that are not as they were.
const RESTORE: [&str; 5] = [
    "P1=00000000",
    "P2=00200080",
    "P6=00000000",
    "Pa=01000000",
    "P20=08000080",
];

impl Client {
    fn all_are_well(&mut self, packets: &[&str]) {
        for packet in packets {
            assert_eq!(self.ask(packet), "OK", "{packet}");
        }
    }
}

#[test]
fn a_call_in_the_past_leaves_nothing_behind() {
    let server = before_a_call("called.bin");
    let mut client = Client::plainly(&server);
    for _ in 0..2 {
        client.all_are_well(&CALL);
        let (stop, told) = client.go("vCont;c");
        assert!(stop.contains("20:f01f0080;"), "{stop}");
        assert_eq!(told, "");
        assert_eq!(client.ask("m80001000,4"), "06000000");
        client.all_are_well(&RESTORE);
        client.all_are_well(&["z0,80001ff0,4"]);
        assert_eq!(client.ask("m80001000,4"), "00000000");
        assert_eq!(client.ask("p20"), "08000080");
    }
    let (_, told) = client.go("vCont;c");
    assert_eq!(told, "lemu: the program ended with exit code 2\n");
}

#[test]
fn a_call_that_stops_can_be_finished() {
    let server = before_a_call("stopping.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&CALL);
    client.all_are_well(&["Z0,80000014,4"]);
    let (stop, told) = client.go("vCont;c");
    assert!(stop.contains("20:14000080;"), "{stop}");
    assert!(told.contains("a future of its own"), "{told}");
    let (_, told) = client.go("vCont;c");
    assert_eq!(told, "");
    client.all_are_well(&RESTORE);
    assert_eq!(client.ask("m80001000,4"), "00000000");
}

#[test]
fn a_change_before_a_call_is_kept() {
    let server = before_a_call("changed.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&["M80001100,4:07000000"]);
    client.all_are_well(&CALL);
    let (_, told) = client.go("vCont;c");
    assert!(told.contains("another future now"), "{told}");
    client.all_are_well(&RESTORE);
    assert_eq!(client.ask("m80001100,4"), "07000000");
    assert_eq!(client.ask("m80001000,4"), "06000000");
}

#[test]
fn a_new_future_is_told_to_the_next_client() {
    let server = before_a_call("told.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&["Pf=4d000000", "D"]);
    let mut client = Client::plainly(&server);
    let (_, told) = client.go("vCont;s");
    assert!(told.contains("another future now"), "{told}");
    client.all_are_well(&["D"]);
    // Only once.
    let mut client = Client::plainly(&server);
    let (_, told) = client.go("bs");
    assert_eq!(told, "");
}

#[test]
fn a_call_of_a_client_that_left_is_not_taken_back() {
    let server = before_a_call("left.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&CALL);
    client.go("vCont;c");
    client.all_are_well(&["D"]);
    let mut client = Client::plainly(&server);
    client.all_are_well(&RESTORE);
    assert_eq!(client.ask("m80001000,4"), "06000000");
}

#[test]
fn registers_that_come_back_by_hand_end_no_call() {
    let server = before_a_call("by-hand.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&["M80001100,4:07000000"]);
    client.go("vCont;s");
    client.all_are_well(&["Pa=01000000", "P20=08000080"]);
    assert_eq!(client.ask("m80001100,4"), "07000000");
}

#[test]
fn a_register_that_was_changed_before_a_call_is_kept() {
    let server = before_a_call("register.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&["Pf=4d000000"]);
    client.all_are_well(&CALL);
    // Nothing shows yet that this is more than a call.
    let (_, told) = client.go("vCont;c");
    assert_eq!(told, "");
    client.all_are_well(&RESTORE);
    assert_eq!(client.ask("pf"), "4d000000");
    let (stop, told) = client.go("vCont;s");
    assert!(stop.contains("20:0c000080;"), "{stop}");
    assert!(told.contains("another future now"), "{told}");
    assert!(!told.contains("dropped"), "{told}");
}
