//! QEMU as processors that execute one instruction at a time, in any order, over
//! the protocol it speaks with debuggers. Nothing here knows an instruction set.
//! Harts are numbered from 0.

use std::{
    io::{BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub struct Gdb {
    process: Child,
    socket: PathBuf,
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    /// The hart whose registers it answers for.
    selected: u8,
}

/// Waits until a program that has just been started listens.
pub fn connect(socket: &PathBuf) -> UnixStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    let stream = loop {
        match UnixStream::connect(socket) {
            Ok(stream) => break stream,
            Err(e) if Instant::now() > deadline => panic!("QEMU does not listen: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let limit = Some(Duration::from_secs(10));
    stream.set_read_timeout(limit).unwrap();
    stream
}

/// A place for a socket that no other test has.
pub fn socket(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lemu-lockstep-{}-{name}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ))
}

impl Gdb {
    /// Starts QEMU, which has not executed anything. `features` names the
    /// architecture, whose registers it describes then.
    pub fn start(mut qemu: Command, name: &str, features: &str) -> Self {
        let socket = socket(name);
        let listen = format!("socket,id=gdb,server=on,wait=off,path={}", socket.display());
        let process = qemu
            .args([
                "-S", "-display", "none", "-serial", "none", "-monitor", "none",
            ])
            .args(["-chardev", &listen, "-gdb", "chardev:gdb"])
            .stdin(Stdio::null())
            .spawn()
            .expect("QEMU is installed");
        let writer = connect(&socket);
        let mut gdb = Self {
            process,
            socket,
            reader: BufReader::new(writer.try_clone().unwrap()),
            writer,
            selected: 0,
        };
        // Registers beyond the general ones exist once they were described.
        gdb.ask(&format!("qSupported:multiprocess+;xmlRegisters={features}"));
        gdb.ask("qXfer:features:read:target.xml:0,1000");
        // Interrupts are taken also between single steps.
        assert_eq!(gdb.ask("Qqemu.sstep=1"), "OK");
        gdb
    }

    pub fn ask(&mut self, command: &str) -> String {
        let sum = command.bytes().fold(0u8, u8::wrapping_add);
        // The plus sign acknowledges the answer before this command.
        write!(self.writer, "+${command}#{sum:02x}").unwrap();
        let mut byte = [0];
        let mut answer = vec![];
        let mut next = || {
            self.reader.read_exact(&mut byte).expect("QEMU answers");
            byte[0]
        };
        while next() != b'$' {}
        loop {
            match next() {
                b'#' => break,
                byte => answer.push(byte),
            }
        }
        next();
        next();
        String::from_utf8(answer).unwrap()
    }

    fn select(&mut self, hart: u8) {
        if self.selected != hart {
            assert_eq!(self.ask(&format!("Hgp1.{:x}", hart + 1)), "OK");
            self.selected = hart;
        }
    }

    /// The first registers, in hexadecimal digits one after another.
    pub fn registers(&mut self, hart: u8) -> String {
        self.select(hart);
        self.ask("g")
    }

    /// A register in hexadecimal digits, or an error.
    pub fn register(&mut self, hart: u8, index: usize) -> String {
        self.select(hart);
        self.ask(&format!("p{index:x}"))
    }

    pub fn set_register(&mut self, hart: u8, index: usize, bytes: &[u8]) {
        self.select(hart);
        let command = format!("P{index:x}={}", hex(bytes));
        assert_eq!(self.ask(&command), "OK");
    }

    /// Replaces the first registers.
    pub fn set_registers(&mut self, hart: u8, bytes: &[u8]) {
        self.select(hart);
        assert_eq!(self.ask(&format!("G{}", hex(bytes))), "OK");
    }

    /// Lets the addresses of [`read`](Self::read) and [`write`](Self::write) be
    /// physical, whatever a program turns on.
    pub fn use_physical_addresses(&mut self) {
        assert_eq!(self.ask("Qqemu.PhyMemMode:1"), "OK");
    }

    pub fn write(&mut self, addr: u64, bytes: &[u8]) {
        for (i, part) in bytes.chunks(4096).enumerate() {
            let addr = addr + 4096 * i as u64;
            let command = format!("M{addr:x},{:x}:{}", part.len(), hex(part));
            assert_eq!(self.ask(&command), "OK");
        }
    }

    pub fn read(&mut self, addr: u64, len: usize) -> Vec<u8> {
        let starts = (0..len).step_by(4096);
        starts
            .flat_map(|at| {
                let text = self.ask(&format!("m{:x},{:x}", addr + at as u64, 4096.min(len - at)));
                let bytes = text.as_bytes().chunks(2);
                let byte = |b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap();
                bytes.map(byte).collect::<Vec<_>>()
            })
            .collect()
    }

    /// One step of this hart. The others stay where they are.
    pub fn step(&mut self, hart: u8) {
        let answer = self.ask(&format!("vCont;s:p1.{:x}", hart + 1));
        assert!(answer.starts_with("T05"), "{answer}");
        // It goes on with the registers of the hart that stopped.
        self.selected = hart;
    }
}

impl Drop for Gdb {
    fn drop(&mut self) {
        self.process.kill().ok();
        self.process.wait().ok();
        std::fs::remove_file(&self.socket).ok();
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A little-endian number in hexadecimal digits.
pub fn number(text: &str) -> u64 {
    let digits = (0..text.len()).step_by(2).rev().map(|i| &text[i..i + 2]);
    u64::from_str_radix(&digits.collect::<String>(), 16).unwrap()
}
