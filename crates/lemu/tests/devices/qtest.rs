//! QEMU without a processor, controlled by its protocol for testing devices.

use crate::Bus;
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub struct Qemu {
    process: Child,
    socket: PathBuf,
    writer: UnixStream,
    reader: BufReader<UnixStream>,
}

/// A path that no other test uses.
pub fn temporary(kind: &str) -> PathBuf {
    let thread = std::thread::current().id();
    let name = format!("lemu-{kind}-{}-{thread:?}", std::process::id());
    std::env::temp_dir().join(name)
}

/// Connects to a socket that QEMU is about to open.
pub fn connect(socket: &Path) -> UnixStream {
    let limit = Duration::from_secs(10);
    let deadline = Instant::now() + limit;
    let stream = loop {
        match UnixStream::connect(socket) {
            Ok(stream) => break stream,
            Err(e) if Instant::now() > deadline => panic!("QEMU does not listen: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    stream.set_read_timeout(Some(limit)).unwrap();
    stream
}

impl Qemu {
    /// Starts the QEMU that `command` describes with its machine.
    pub fn start(mut command: Command) -> Self {
        let socket = temporary("socket");
        let listen = format!("unix:{},server=on,wait=off", socket.display());
        let process = command
            .args(["-S", "-display", "none", "-monitor", "none"])
            .args(["-qtest", &listen])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("QEMU is installed");
        let writer = connect(&socket);
        Self {
            process,
            socket,
            reader: BufReader::new(writer.try_clone().unwrap()),
            writer,
        }
    }

    fn ask(&mut self, command: &str) -> u64 {
        writeln!(self.writer, "{command}").unwrap();
        loop {
            let mut line = String::new();
            self.reader.read_line(&mut line).expect("QEMU answers");
            // It also tells about interrupts and time.
            if let Some(answer) = line.strip_prefix("OK") {
                let digits = answer.trim().trim_start_matches("0x");
                return u64::from_str_radix(digits, 16).unwrap_or(0);
            }
            assert!(!line.starts_with("FAIL") && !line.is_empty(), "{line}");
        }
    }
}

impl Drop for Qemu {
    fn drop(&mut self) {
        self.process.kill().ok();
        self.process.wait().ok();
        std::fs::remove_file(&self.socket).ok();
    }
}

fn letter(size: u8) -> char {
    match size {
        1 => 'b',
        2 => 'w',
        4 => 'l',
        _ => 'q',
    }
}

impl Bus for Qemu {
    fn load(&mut self, addr: u64, size: u8) -> u64 {
        self.ask(&format!("read{} {addr:#x}", letter(size)))
    }
    fn store(&mut self, addr: u64, size: u8, value: u64) {
        self.ask(&format!("write{} {addr:#x} {value:#x}", letter(size)));
    }
}
