//! QEMU as processors that execute one instruction at a time, in any order, over
//! the protocol it speaks with debuggers. Harts are numbered from 0.

use std::{
    io::{BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub struct Qemu {
    process: Child,
    socket: PathBuf,
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    /// Bytes of a register.
    word: usize,
    /// Number of the privilege level among the registers. The CSRs follow it.
    privilege: usize,
    /// The hart whose registers it answers for.
    selected: u8,
}

/// Number of the first floating point register, if the hart has them.
const FLOATS: usize = 33;

impl Qemu {
    /// A `virt` machine that has not executed anything. `cpu` is the model and
    /// its extensions.
    pub fn start(bits: usize, cpu: &str, float: bool, megabytes: usize, harts: u8) -> Self {
        let socket = std::env::temp_dir().join(format!(
            "lemu-lockstep-{}-{bits}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let listen = format!("socket,id=gdb,server=on,wait=off,path={}", socket.display());
        let process = Command::new(format!("qemu-system-riscv{bits}"))
            .args(["-M", "virt", "-bios", "none", "-cpu", cpu, "-S"])
            .args(["-m", &format!("{megabytes}M")])
            .args(["-smp", &harts.to_string()])
            .args(["-display", "none", "-serial", "none", "-monitor", "none"])
            .args(["-chardev", &listen, "-gdb", "chardev:gdb"])
            .stdin(Stdio::null())
            .spawn()
            .expect("QEMU is installed");
        let deadline = Instant::now() + Duration::from_secs(10);
        let writer = loop {
            match UnixStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(e) if Instant::now() > deadline => panic!("QEMU does not listen: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let limit = Some(Duration::from_secs(10));
        writer.set_read_timeout(limit).unwrap();
        let mut qemu = Self {
            process,
            socket,
            reader: BufReader::new(writer.try_clone().unwrap()),
            writer,
            word: bits / 8,
            privilege: if float { FLOATS + 32 } else { FLOATS },
            selected: 0,
        };
        // Registers beyond the general ones exist once they were described.
        qemu.ask("qSupported:multiprocess+;xmlRegisters=riscv");
        qemu.ask("qXfer:features:read:target.xml:0,1000");
        // Interrupts are taken also between single steps.
        assert_eq!(qemu.ask("Qqemu.sstep=1"), "OK");
        qemu
    }

    fn ask(&mut self, command: &str) -> String {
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

    /// The general registers and the program counter.
    pub fn registers(&mut self, hart: u8) -> [u64; 33] {
        self.select(hart);
        let text = self.ask("g");
        let digits = 2 * self.word;
        std::array::from_fn(|i| number(&text[i * digits..(i + 1) * digits]))
    }

    fn register(&mut self, hart: u8, index: usize) -> Option<u64> {
        self.select(hart);
        let text = self.ask(&format!("p{index:x}"));
        (text.len() == 2 * self.word).then(|| number(&text))
    }

    fn set_register(&mut self, hart: u8, index: usize, value: u64) {
        self.select(hart);
        let bytes = &value.to_le_bytes()[..self.word];
        let command = format!("P{index:x}={}", hex(bytes));
        assert_eq!(self.ask(&command), "OK");
    }

    /// All 64 bits of a floating point register.
    pub fn float(&mut self, hart: u8, index: usize) -> u64 {
        self.select(hart);
        number(&self.ask(&format!("p{:x}", FLOATS + index)))
    }

    /// `None` if the hart may not read it now.
    pub fn csr(&mut self, hart: u8, csr: u16) -> Option<u64> {
        self.register(hart, self.privilege + 1 + usize::from(csr))
    }

    pub fn privilege(&mut self, hart: u8) -> u64 {
        self.register(hart, self.privilege)
            .expect("it can always be read")
    }

    /// Continues at `pc` in machine mode, with all registers zero.
    pub fn restart(&mut self, hart: u8, pc: u64) {
        self.set_register(hart, self.privilege, 3);
        self.set_register(hart, self.privilege + 1 + 0x300, 0);
        let mut registers = vec![0; 33 * self.word];
        registers[32 * self.word..].copy_from_slice(&pc.to_le_bytes()[..self.word]);
        assert_eq!(self.ask(&format!("G{}", hex(&registers))), "OK");
        // Physical addresses, whatever the program had turned on.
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

impl Drop for Qemu {
    fn drop(&mut self) {
        self.process.kill().ok();
        self.process.wait().ok();
        std::fs::remove_file(&self.socket).ok();
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A little-endian number in hexadecimal digits.
fn number(text: &str) -> u64 {
    let digits = (0..text.len()).step_by(2).rev().map(|i| &text[i..i + 2]);
    u64::from_str_radix(&digits.collect::<String>(), 16).unwrap()
}
