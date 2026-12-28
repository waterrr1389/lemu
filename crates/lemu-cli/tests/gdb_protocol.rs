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
    for wrong in ["p", "p99999999999", "p2000", "mxyz,1", "m80000000"] {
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
fn a_client_leaves_nothing_but_the_machine_and_can_end_it() {
    let mut server = Server::start(&program("leaving.bin"));
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("D"), "OK");
    let mut client = Client::plainly(&server);
    assert_eq!(client.ask("p20"), "00000080");
    client.send("k");
    Client::plainly(&server);
    assert!(server.child.try_wait().unwrap().is_none());
}
