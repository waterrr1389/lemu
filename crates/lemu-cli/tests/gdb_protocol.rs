//! `lemu gdb`, asked with the packets of GDB's remote protocol.

use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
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
/// Each hart, whose number is in `a0`, calls a function that adds one to a counter
/// of all, and then goes round for ever.
const HARTS: [u32; 7] = [
    0x8000_13b7, // 00: lui t2, 0x80001
    0x0010_0e13, // 04: li t3, 1
    0x00c0_00ef, // 08: jal 14
    0x0010_0093, // 0c: li ra, 1
    0x0000_006f, // 10: j 10
    0x01c3_a02f, // 14: amoadd.w zero, t3, (t2)
    0x0000_8067, // 18: ret
];
/// Counts in `a0` for ever.
const COUNTER: [u32; 4] = [
    0x0000_0513, // 00: li a0, 0
    0x0015_0513, // 04: addi a0, a0, 1
    0x0000_0013, // 08: nop
    0xff9f_f06f, // 0c: j 04
];
/// Much longer than an answer takes.
const PATIENCE: Duration = Duration::from_secs(60);

fn program(name: &str) -> PathBuf {
    program_of(name, &PROGRAM)
}

fn program_of(name: &str, code: &[u32]) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let image = code.iter().flat_map(|word| word.to_le_bytes());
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
        Self::start_with(program, &[])
    }

    fn start_with(program: &Path, options: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lemu"))
            .arg("gdb")
            .arg(program)
            .args(["--port", "0"])
            .args(options)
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

    /// What `monitor TEXT` in GDB prints, or the packet that says it failed.
    fn monitor(&mut self, text: &str) -> Result<String, String> {
        let digits: String = text.bytes().map(|byte| format!("{byte:02x}")).collect();
        self.send(&format!("qRcmd,{digits}"));
        let text = |digits: &str| -> Option<String> {
            let pairs = digits.as_bytes().chunks(2);
            let pairs = pairs.map(|pair| std::str::from_utf8(pair).ok());
            let bytes: Option<_> = pairs
                .map(|pair| u8::from_str_radix(pair?, 16).ok())
                .collect();
            String::from_utf8(bytes?).ok()
        };
        let mut told = String::new();
        loop {
            let packet = self.packet();
            match packet.strip_prefix('O') {
                Some("K") => return Ok(told),
                Some(digits) => told += &text(digits).unwrap(),
                None if packet.starts_with('E') => return Err(told + &packet),
                None => return Ok(told + &text(&packet).unwrap()),
            }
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

/// GDB may be between two movements of one command when its user interrupts it.
#[test]
fn an_interrupt_between_two_movements_ends_the_second() {
    let server = Server::start(&program_of("between.bin", &COUNTER));
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    assert_eq!(client.ask("Z0,80000008,4"), "OK");
    client.go("vCont;c");
    for packet in ["vCont;s", "bs", "vCont;c", "bc"] {
        client.write("\u{3}");
        client.ask("m80000000,4");
        let (mut stop, _) = client.go(packet);
        // A place is told first. GDB may step over it without a word.
        if stop.starts_with("T05swbreak") {
            stop = client.go("vCont;s").0;
        }
        assert!(stop.starts_with("T02"), "{packet}: {stop}");
        // Only that one.
        let (stop, _) = client.go("vCont;c");
        assert!(stop.starts_with("T05"), "{packet}: {stop}");
        // Its user has seen the stop, and what comes after is another command.
        client.write("\u{3}");
        client.ask("qfThreadInfo");
        let (stop, _) = client.go("vCont;s");
        assert!(stop.starts_with("T05"), "{packet}: {stop}");
    }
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
    // So GDB says that it has shown the stop.
    client.ask("qfThreadInfo");
    let (stop, _) = client.go("vCont;s");
    assert!(stop.starts_with("T05"), "{stop}");
    client.write("\u{3}");
    client.ask("qfThreadInfo");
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

#[test]
fn monitor_answers_as_the_debugger_does() {
    let mut server = Server::start(&program("monitor.bin"));
    server.enter("3\n");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Z0,80000010,4"), "OK");
    client.go("vCont;c");
    let last = client.monitor("last a0").unwrap();
    assert!(last.contains("At 3: 0x8000000c"), "{last}");
    let origin = client.monitor("why a0").unwrap();
    assert!(origin.contains("a0 = 0xc: computed"), "{origin}");
    let help = client.monitor("help").unwrap();
    assert!(help.contains("blickwinkel"), "{help}");
    assert_eq!(client.monitor("").unwrap(), help);
    // What it would refuse is not offered.
    assert!(!help.contains("back-next"), "{help}");
    assert!(help.contains("reverse-nexti"), "{help}");
    let last = client.monitor("help last").unwrap();
    assert!(last.starts_with("  last LOCATION"), "{last}");
    // Only looking has led nowhere.
    let (stop, _) = client.go("vCont;s");
    assert!(stop.contains("20:14000080;"), "{stop}");
}

#[test]
fn monitor_says_why_a_command_fails() {
    let server = Server::start(&program("failing.bin"));
    let mut client = Client::plainly(&server);
    let error = client.monitor("nonsense").unwrap_err();
    assert_eq!(
        error,
        "lemu: there is no command `nonsense`; `help` lists them\nE01"
    );
    client.ask("qSupported:error-message+");
    let error = client.monitor("nonsense").unwrap_err();
    assert_eq!(error, "E.there is no command `nonsense`; `help` lists them");
    // A packet cannot have the star of this one.
    let error = client.monitor("set 5").unwrap_err();
    assert!(error.contains("`set *0x80001000 = a0 + 1`"), "{error}");
    // GDB has to know about each movement.
    for (command, own) in [
        ("s 5", "stepi"),
        ("rc", "reverse-continue"),
        ("i b", "info"),
        ("help si", "stepi"),
    ] {
        let error = client.monitor(command).unwrap_err();
        assert!(error.contains(&format!("use `{own}`")), "{error}");
    }
    assert!(client.monitor("goto 7").is_err());
    let (stop, _) = client.go("vCont;s");
    assert!(stop.contains("20:04000080;"), "{stop}");
}

#[test]
fn monitor_can_end_everything_and_says_so() {
    let mut server = Server::start(&program("quitting.bin"));
    let mut client = Client::plainly(&server);
    client.go("vCont;s");
    client.send("qRcmd,71756974"); // quit
    let told = client.packet();
    assert!(told.starts_with("O6c656d753a20"), "{told}"); // lemu:
    // A reply would leave GDB in the belief that it is still connected.
    let mut rest = vec![];
    client.0.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, b"");
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn gdb_arrives_with_its_next_movement_where_monitor_went() {
    let mut server = Server::start(&program("arriving.bin"));
    server.enter("3\n");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Z0,80000010,4"), "OK");
    client.go("vCont;c");
    for movement in ["vCont;s", "vCont;c", "vCont;r80000000,80000010", "bs", "bc"] {
        let answer = client.monitor("goto 3").unwrap();
        assert!(answer.contains("`stepi`"), "{movement}: {answer}");
        client.monitor("goto start").unwrap();
        let value = client.monitor("print a0").unwrap();
        assert!(value.starts_with("0x0 "), "{value}");
        // GDB sees what it knows until then, and cannot change that.
        assert_eq!(client.ask("p20"), "10000080", "{movement}");
        assert_eq!(client.ask("pa"), "0c000000", "{movement}");
        assert!(client.ask("Pa=01000000").starts_with('E'), "{movement}");
        let (stop, _) = client.go(movement);
        assert!(stop.starts_with("T0020:00000080;"), "{movement}: {stop}");
        assert_eq!(client.ask("pa"), "00000000", "{movement}");
        let (stop, _) = client.go("vCont;c");
        assert!(stop.contains("20:10000080;"), "{movement}: {stop}");
    }
    // The next GDB sees the machine where it is.
    client.monitor("goto 2").unwrap();
    assert_eq!(client.ask("D"), "OK");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "08000080");
    let (stop, _) = client.go("vCont;s");
    assert!(stop.contains("20:0c000080;"), "{stop}");
}

#[test]
fn monitor_returns_to_the_future_before_a_change() {
    let path = program("futures.bin");
    let server = Server::start(&saved(&path, "answer 5\ncontinue\ngoto 3\n"));
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Pa=64000000"), "OK");
    let machines = client.monitor("machines").unwrap();
    assert!(
        machines.contains("`monitor switch main.2` returns to it"),
        "{machines}"
    );
    client.monitor("switch main.2").unwrap();
    client.go("vCont;s");
    assert_eq!(client.ask("pa"), "14000000");
    client.monitor("switch main").unwrap();
    client.go("vCont;s");
    assert_eq!(client.ask("pa"), "64000000");
    // A copy is the same to GDB, until something is changed in it.
    let copy = client.monitor("fork other").unwrap();
    assert!(!copy.contains("stepi"), "{copy}");
    let changed = client.monitor("set a0 = 1").unwrap();
    assert!(changed.contains("stepi"), "{changed}");
    client.go("vCont;s");
    assert_eq!(client.ask("pa"), "01000000");
}

#[test]
fn gdb_learns_watched_values_where_it_arrives() {
    // t1 = 0x80001000, which gets 5, as does the word after it.
    let code = [
        0x8000_1337_u32,
        0x0050_0513,
        0x00a3_2023,
        0x00a3_2223,
        0x0010_0073,
    ];
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("learned.bin");
    let image: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(&path, image).unwrap();
    let server = Server::start(&path);
    for several in [false, true] {
        let mut client = Client::plainly(&server);
        if several {
            client.ask("qSupported:multi-wp-addr+");
        }
        client.monitor("goto start").unwrap();
        client.go("vCont;s");
        client.go("vCont;c");
        for watch in ["Z2,80001000,4", "Z2,80001004,4", "Z2,80001008,4"] {
            assert_eq!(client.ask(watch), "OK");
        }
        client.monitor("goto start").unwrap();
        // It may go past the next stops without a word, so this has to wait.
        client.write("\u{3}");
        let expected: &[_] = if several {
            &["T05watch:80001000;watch:80001004;20:00000080;"]
        } else {
            &[
                "T05watch:80001000;20:00000080;",
                "T05watch:80001004;20:00000080;",
            ]
        };
        for expected in expected {
            let (stop, _) = client.go("vCont;c");
            assert!(stop.starts_with(expected), "{stop}");
            // GDB makes a step before it looks.
            let (stop, _) = client.go("vCont;s");
            assert!(stop.starts_with("T0520:00000080;"), "{stop}");
        }
        let (stop, _) = client.go("vCont;c");
        assert!(stop.starts_with("T0220:00000080;"), "{stop}");
        let (stop, _) = client.go("vCont;c");
        assert!(stop.starts_with("T05watch:80001000;20:08000080;"), "{stop}");
        assert_eq!(client.ask("D"), "OK");
    }
}

#[test]
fn a_command_that_fails_within_a_call_leaves_it_a_call() {
    let server = before_a_call("mistyped.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&CALL);
    client.all_are_well(&["Z0,80000014,4"]);
    let (_, told) = client.go("vCont;c");
    assert!(told.contains("dropped when it returns"), "{told}");
    for wrong in ["goto 1000", "set a0", "switch nobody"] {
        assert!(client.monitor(wrong).is_err(), "{wrong}");
    }
    client.all_are_well(&["z0,80000014,4"]);
    client.go("vCont;c");
    assert_eq!(client.ask("m80001000,4"), "06000000");
    client.all_are_well(&RESTORE);
    assert_eq!(client.ask("m80001000,4"), "00000000");
    assert!(!client.monitor("machines").unwrap().contains("main.2"));
}

#[test]
fn a_command_that_leads_out_of_a_call_says_that_it_stays() {
    let server = before_a_call("abandoned.bin");
    let mut client = Client::plainly(&server);
    client.all_are_well(&CALL);
    client.all_are_well(&["Z0,80000014,4"]);
    client.go("vCont;c");
    let looked = client.monitor("machines").unwrap();
    assert!(!looked.contains("not undone"), "{looked}");
    let left = client.monitor("switch main.2").unwrap();
    assert!(left.contains("not undone any more"), "{left}");
    client.go("vCont;s");
    let after = client.monitor("switch main").unwrap();
    assert!(!after.contains("not undone"), "{after}");
}

/// Three harts that change after every two steps.
fn three_harts(name: &str) -> Server {
    let options = ["--harts", "3", "--turns", "2"];
    Server::start_with(&program_of(name, &HARTS), &options)
}

impl Client {
    /// The program counter of a hart, whose thread has a number that is one higher.
    fn pc_of(&mut self, hart: u8) -> String {
        assert_eq!(self.ask(&format!("Hg{:x}", hart + 1)), "OK");
        self.ask("p20")
    }

    fn places(&mut self) -> [String; 3] {
        [0, 1, 2].map(|hart| self.pc_of(hart))
    }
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
fn a_thread_that_waits_for_an_interrupt_is_shown_as_asleep() {
    let options = ["--harts", "3", "--turns", "2"];
    let server = Server::start_with(&program_of("asleep.bin", &SLEEPER), &options);
    let mut client = Client::plainly(&server);
    let name = |client: &mut Client| {
        let name = client.ask("qThreadExtraInfo,2");
        let pairs = name.as_bytes().chunks(2);
        let pairs = pairs.map(|pair| std::str::from_utf8(pair).unwrap());
        let bytes = pairs.map(|pair| u8::from_str_radix(pair, 16).unwrap());
        String::from_utf8(bytes.collect()).unwrap()
    };
    assert_eq!(name(&mut client), "hart 1");
    for _ in 0..4 {
        client.go("vCont;s:2;c");
    }
    assert_eq!(client.pc_of(1), "10000080");
    assert_eq!(name(&mut client), "hart 1, asleep");
}

#[test]
fn harts_are_threads() {
    let server = three_harts("threads.bin");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("qC"), "QC1");
    assert_eq!(client.ask("qfThreadInfo"), "m1,2,3");
    assert_eq!(client.ask("qsThreadInfo"), "l");
    assert_eq!(client.ask("qThreadExtraInfo,2"), "686172742031");
    assert_eq!(client.ask("T3"), "OK");
    for wrong in ["T4", "Hg4", "Hgx", "qThreadExtraInfo,4", "vCont;c:4"] {
        assert!(client.ask(wrong).starts_with('E'), "{wrong}");
    }
    // Registers are those of the hart that was named last.
    for (hart, number) in [(2, "02000000"), (0, "00000000"), (1, "01000000")] {
        assert_eq!(client.pc_of(hart), "00000080");
        assert_eq!(client.ask("pa"), number);
        assert_eq!(&client.ask("g")[80..88], number);
    }
    // Neither any thread nor all of them name another one.
    for any in ["Hg0", "Hg-1", "Hc3"] {
        assert_eq!(client.ask(any), "OK");
        assert_eq!(client.ask("pa"), "01000000");
    }
    assert_eq!(client.ask("P9=07000000"), "OK");
    assert_eq!(client.ask("p9"), "07000000");
    assert_eq!(client.ask("Hg3"), "OK");
    assert_eq!(client.ask("p9"), "00000000");
}

#[test]
fn a_breakpoint_names_the_thread_that_reached_it() {
    let server = three_harts("reached.bin");
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    let mut reached = vec![];
    for _ in 0..3 {
        assert_eq!(client.ask("Z0,80000014,4"), "OK");
        let (stop, _) = client.go("vCont;c");
        assert!(stop.starts_with("T05swbreak:;20:14000080;"), "{stop}");
        let (_, thread) = stop.split_once("thread:").unwrap();
        let thread = thread.trim_end_matches(';').to_owned();
        // As GDB gets past it: it takes it away for one step of this thread.
        assert_eq!(client.ask("z0,80000014,4"), "OK");
        let hart = thread.parse::<u8>().unwrap() - 1;
        let mut before = client.places();
        let (stop, told) = client.go(&format!("vCont;s:{thread}"));
        assert!(stop.ends_with(&format!("thread:{thread};")), "{stop}");
        assert_eq!(told, "");
        before[usize::from(hart)] = "18000080".into();
        assert_eq!(client.places(), before);
        reached.push(thread);
    }
    reached.sort();
    // Each of them once. None passed while the breakpoint was away.
    assert_eq!(reached, ["1", "2", "3"]);
}

#[test]
fn a_thread_steps_while_the_others_go_on_or_wait() {
    let server = three_harts("stepping.bin");
    let mut client = Client::plainly(&server);
    // The others go on: they are at their loops long before this one.
    for _ in 0..4 {
        let (stop, _) = client.go("vCont;s:2;c");
        assert!(stop.ends_with("thread:2;"), "{stop}");
    }
    assert_eq!(client.pc_of(1), "18000080");
    let places = client.places();
    assert!(
        places[0] != "00000080" && places[2] != "00000080",
        "{places:?}"
    );
    // They wait, also while this one goes on for much longer than a turn.
    for _ in 0..50 {
        let (stop, _) = client.go("vCont;s:2");
        assert!(stop.ends_with("thread:2;"), "{stop}");
    }
    let now = client.places();
    assert_eq!((&now[0], &now[2]), (&places[0], &places[2]));
    assert_eq!(now[1], "10000080");
    // A step of all is one of the thread that GDB looks at.
    assert_eq!(client.ask("Hg3"), "OK");
    let (stop, _) = client.go("vCont;s");
    assert!(stop.ends_with("thread:3;"), "{stop}");
    assert!(client.go("vCont;c:1;c:2").0.starts_with('E'));
}

#[test]
fn a_thread_cannot_go_on_alone_where_the_past_was_another() {
    let server = three_harts("past-turns.bin");
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    // Hart 1 reaches the end of the function.
    assert_eq!(client.ask("Z0,8000000c,4"), "OK");
    let (stop, _) = client.go("vCont;c");
    assert!(stop.contains("20:0c000080;"), "{stop}");
    assert_eq!(client.ask("z0,8000000c,4"), "OK");
    assert!(client.monitor("goto 0").unwrap().contains("GDB follows"));
    let (stop, _) = client.go("vCont;s");
    assert!(stop.ends_with("thread:1;"), "{stop}");
    // Hart 0 makes the first step, so hart 2 cannot.
    let (stop, told) = client.go("vCont;s:3");
    assert!(
        stop.starts_with("T00") && stop.ends_with("thread:3;"),
        "{stop}"
    );
    assert!(told.contains("Hart 2 went no further"), "{told}");
    assert_eq!(client.places(), ["00000080", "00000080", "00000080"]);
}

#[test]
fn going_back_is_about_the_thread_that_is_named() {
    let server = three_harts("back-threads.bin");
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    // Hart 1 has gone round for some time, and so have the others.
    for _ in 0..12 {
        client.go("vCont;s:2;c");
    }
    assert_eq!(client.places(), ["10000080", "10000080", "10000080"]);
    let thread = |stop: &str| -> String {
        let (_, thread) = stop.split_once("thread:").unwrap();
        thread.trim_end_matches(';').into()
    };
    // One step of the thread that GDB looks at, whoever made the last one.
    assert_eq!(client.ask("Hc0"), "OK");
    for wanted in ["1", "3", "2"] {
        assert_eq!(client.ask(&format!("Hg{wanted}")), "OK");
        let (stop, _) = client.go("bs");
        assert_eq!(thread(&stop), wanted, "{stop}");
    }
    // As GDB does after a step of another one, off a breakpoint.
    assert_eq!(client.ask("Hc3"), "OK");
    assert_eq!(thread(&client.go("bs").0), "3");
    assert_eq!(client.ask("T1"), "OK");
    // Until it goes on, it still reads the registers of that one.
    assert_eq!(client.ask("pa"), "02000000");
    assert_eq!(client.ask("Hc0"), "OK");
    assert_eq!(thread(&client.go("bs").0), "1");
    // GDB does not repeat `Hc`: it holds, whatever is looked at or goes on.
    assert_eq!(client.ask("Hc2"), "OK");
    for between in ["Hg1", "Hg3", "T3"] {
        assert_eq!(thread(&client.go("bs").0), "2");
        assert_eq!(client.ask(between), "OK");
    }
    client.go("vCont;s:1");
    assert_eq!(thread(&client.go("bs").0), "2");
    assert_eq!(client.ask("Hc0"), "OK");
    // To the last one that was at a place, or to a certain one.
    assert_eq!(client.ask("Z0,80000014,4"), "OK");
    let (stop, _) = client.go("bc");
    assert!(stop.starts_with("T05swbreak:;20:14000080;"), "{stop}");
    let last = thread(&stop);
    let (stop, _) = client.go("bc");
    assert_ne!(thread(&stop), last);
    client.monitor("goto end").unwrap();
    client.go("vCont;s");
    for wanted in ["1", "2", "3"] {
        client.monitor("goto end").unwrap();
        client.go("vCont;s");
        assert_eq!(client.ask(&format!("Hc{wanted}")), "OK");
        let (stop, _) = client.go("bc");
        assert!(stop.starts_with("T05swbreak:;20:14000080;"), "{stop}");
        assert_eq!(thread(&stop), wanted, "{stop}");
        // Out of the call, which this one made.
        let (stop, _) = client.go("bs");
        assert!(stop.contains("20:08000080;"), "{stop}");
        assert_eq!(thread(&stop), wanted, "{stop}");
        let (stop, _) = client.go("bc");
        assert!(stop.contains("replaylog:begin;"), "{stop}");
    }
}

#[test]
fn a_run_saved_while_one_thread_goes_on_alone_goes_on_with_all() {
    let server = three_harts("alone.bin");
    let mut client = Client::plainly(&server);
    // For longer than its turn, before the others have added to the counter.
    for _ in 0..50 {
        client.go("vCont;s:2");
    }
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let (alone, on) = (folder.join("alone.lemu"), folder.join("alone-on.lemu"));
    client
        .monitor(&format!("save {}", alone.display()))
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_lemu"));
    command.arg("run").arg(&alone).args(["--limit", "10000"]);
    command.arg("--save").arg(&on).stdin(Stdio::null());
    let output = command.output().unwrap();
    assert!(on.exists(), "{}", String::from_utf8_lossy(&output.stderr));
    let server = Server::start(&on);
    assert_eq!(Client::plainly(&server).ask("m80001000,4"), "03000000");
}

#[test]
fn only_a_debugger_takes_the_place_of_one() {
    let server = Server::start(&program("strangers.bin"));
    // Both stay connected while the debugger comes.
    let _silent = Client::connect(&server);
    let mut browser = Client::connect(&server);
    browser.write("GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "00000080");
    // It is not left waiting for an answer.
    let ended = browser.0.read(&mut [0]);
    assert!(
        matches!(&ended, Ok(0))
            || matches!(&ended, Err(e) if e.kind() == ErrorKind::ConnectionReset),
        "{ended:?}"
    );
}

#[test]
fn a_pause_in_the_past_ends_where_the_run_has_got_to() {
    let server = Server::start(&program_of("pause.bin", &[0x0000_006f])); // j .
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("Z0,80000004,4"), "OK");
    let pause = |client: &mut Client, packet: &str, after: u64| -> u64 {
        client.send(packet);
        std::thread::sleep(Duration::from_millis(after));
        client.write("\u{3}");
        let stop = client.packet();
        assert!(stop.starts_with("T02"), "{stop}");
        let step = client.monitor("print step").unwrap();
        step.trim().rsplit(' ').next().unwrap().parse().unwrap()
    };
    let end = pause(&mut client, "vCont;c", 3000);
    client.monitor("goto start").unwrap();
    // This only shows where the machine is now.
    client.go("vCont;c");
    let there = pause(&mut client, "vCont;c", 300);
    assert!(0 < there && there < end, "{there} of {end}");
    client.monitor("goto end").unwrap();
    client.go("vCont;c");
    let there = pause(&mut client, "bc", 300);
    assert!(0 < there && there <= end, "{there} of {end}");
}

/// The code for `$a0 == NUMBER`, as a packet has it.
fn counted(number: u8) -> String {
    format!("X7,26000a22{number:02x}1327")
}

#[test]
fn conditions_of_a_breakpoint_are_evaluated_here() {
    let server = Server::start(&program_of("conditions.bin", &COUNTER));
    let mut client = Client::plainly(&server);
    let features = client.ask("qSupported:swbreak+");
    assert!(features.contains(";ConditionalBreakpoints+"), "{features}");
    let mut goes = |set: &str, go: &str, count: &str| {
        assert_eq!(client.ask(set), "OK");
        let (stop, _) = client.go(go);
        assert!(stop.starts_with("T05swbreak:;"), "{stop}");
        assert_eq!(client.ask("pa"), format!("{count}000000"), "{set}");
        // As GDB does to get past it.
        assert_eq!(client.ask("z0,80000008,4"), "OK");
        client.go("vCont;s");
    };
    let set = |what: &str| format!("Z0,80000008,4;{what}");
    goes(&set(&counted(5)), "vCont;c", "05");
    let either = counted(9) + &counted(7);
    goes(&set(&either), "vCont;c", "07");
    goes(&set(&either), "vCont;c", "09");
    goes(&set(&either), "bc", "09");
    goes(&set(&counted(3)), "bc", "03");
    // These cannot be told, so that GDB has to: something unknown, a division by
    // zero, no memory, and floating point. The next time counts.
    goes(&set("X1,30"), "vCont;c", "04");
    goes(&set("X6,220122000627"), "vCont;c", "05");
    goes(&set("X4,22101a27"), "vCont;c", "06");
    goes(&set("X4,26002b27"), "vCont;c", "07");
}

#[test]
fn a_condition_is_replaced_where_the_breakpoint_stays() {
    let server = Server::start(&program_of("replaced.bin", &COUNTER));
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    for (place, count) in [
        (format!("Z0,80000008,4;{}", counted(5)), "05"),
        (format!("Z0,80000008,4;{}", counted(8)), "08"),
        // Now it counts always.
        ("Z0,80000008,4".into(), "09"),
        (format!("Z0,80000008,4;{}", counted(12)), "0c"),
    ] {
        // Away from where it is. Before that, what is said does not count yet.
        client.go("vCont;s");
        assert_eq!(client.ask(&place), "OK");
        let (stop, _) = client.go("vCont;c");
        assert!(stop.starts_with("T05swbreak:;"), "{stop}");
        assert_eq!(client.ask("pa"), format!("{count}000000"));
    }
}

/// GDB does not say where it wants to stop itself if it has a breakpoint there
/// already, so a condition that is not said again hides nothing.
#[test]
fn a_condition_counts_only_while_gdb_stands_by_it() {
    let server = Server::start(&program_of("trusted.bin", &COUNTER));
    let mut client = Client::plainly(&server);
    client.ask("qSupported:swbreak+");
    let set = |place: u64, count| format!("Z0,8000000{place:x},4;{}", counted(count));
    let mut does = |packets: &[&str], place: &str, count: &str| {
        for packet in packets {
            match *packet {
                "c" | "s" => _ = client.go(&format!("vCont;{packet}")),
                _ => _ = client.ask(packet),
            }
        }
        let at = (client.ask("p20"), client.ask("pa"));
        assert_eq!(at, (format!("{place}000080"), format!("{count}000000")));
    };
    let never = set(8, 100);
    does(&[&set(4, 3), &never, "c"], "04", "03");
    // It has stopped for a reason, so what was said before does not count.
    does(&["z0,80000004,4", "s", &set(4, 6), "c"], "08", "04");
    // This stop had none, and changes nothing for others.
    does(&["z0,80000008,4", "s", &never, "c"], "04", "06");
    // A step leads elsewhere than to the next instruction, as for a call.
    does(&["z0,80000004,4", "s"], "08", "07");
    let new = ["z0,80000008,4", "qfThreadInfo", "s", &never];
    does(&new, "0c", "07");
    does(&["s", "c"], "08", "08");
    // To say it again proves nothing until GDB has shown a stop.
    does(&["z0,80000008,4", "s", &never, "c"], "08", "09");
    // One over a range may have.
    does(&new, "0c", "09");
    does(&["vCont;r8000000c,80000010:1", "c"], "08", "0a");
    // Once the machine has run, a step is one over a breakpoint, wherever it leads.
    does(&new, "0c", "0a");
    does(&[&set(12, 12), "c"], "0c", "0c");
    does(
        &["z0,8000000c,4", "s", &never, &set(12, 14), "c"],
        "0c",
        "0e",
    );
    // It shows the stop to its user, who wants something else.
    does(
        &["z0,8000000c,4", "s", &never, "qfThreadInfo", "c"],
        "08",
        "0f",
    );
}
