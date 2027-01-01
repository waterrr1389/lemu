//! QEMU as AArch64 processors that execute one instruction at a time.

use crate::{
    gdb::{Gdb, connect, number, socket},
    program::Vectors,
};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    ops::{Deref, DerefMut},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

/// The registers that every step is compared by.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Registers {
    /// `x0` to `x30`, and the stack pointer in use.
    pub general: [u64; 32],
    pub pc: u64,
    /// PSTATE, laid out as in `SPSR_EL1`.
    pub pstate: u64,
}

/// The versions of the interrupt controller.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Gic {
    V2,
    V3,
}

pub struct Qemu {
    /// The processor whose registers are meant.
    pub hart: u8,
    gdb: Gdb,
    /// The numbers of the system registers by their names in capitals.
    controls: HashMap<String, usize>,
    /// The same for `V0` to `V31`, `FPSR` and `FPCR`, which are not among the registers
    /// that every step is compared by.
    vectors: HashMap<String, usize>,
    /// Takes commands for the whole computer.
    monitor: BufReader<UnixStream>,
    socket: PathBuf,
}

/// For memory and steps, which are the same for any instruction set.
impl Deref for Qemu {
    type Target = Gdb;
    fn deref(&self) -> &Gdb {
        &self.gdb
    }
}
impl DerefMut for Qemu {
    fn deref_mut(&mut self) -> &mut Gdb {
        &mut self.gdb
    }
}

impl Drop for Qemu {
    fn drop(&mut self) {
        std::fs::remove_file(&self.socket).ok();
    }
}

impl Qemu {
    /// A `virt` machine with processors of this model, at EL1, and this version of the
    /// GIC. All but the first one are off.
    pub fn start(cpu: &str, harts: u8, gic: Gic) -> Self {
        let machine = match gic {
            Gic::V2 => "virt,gic-version=2",
            Gic::V3 => "virt,gic-version=3,its=off",
        };
        let socket = socket("monitor");
        let listen = format!("unix:{},server=on,wait=off", socket.display());
        let mut command = Command::new("qemu-system-aarch64");
        command
            .args(["-M", machine, "-cpu", cpu, "-m", "128M"])
            .args(["-smp", &harts.to_string()])
            .args(["-nodefaults", "-qmp", &listen]);
        let mut gdb = Gdb::start(command, cpu, "aarch64");
        gdb.use_physical_addresses();
        let mut qemu = Self {
            hart: 0,
            controls: described(&mut gdb, "system-registers.xml"),
            vectors: described(&mut gdb, "aarch64-fpu.xml"),
            gdb,
            monitor: BufReader::new(connect(&socket)),
            socket,
        };
        // What an exception leaves is compared by these.
        for name in ["ESR_EL1", "ELR_EL1", "SPSR_EL1", "FAR_EL1"] {
            assert!(
                qemu.controls.contains_key(name),
                "QEMU does not show {name}"
            );
        }
        qemu.tell("qmp_capabilities");
        qemu
    }

    /// Gives a command and waits until it is done.
    fn tell(&mut self, command: &str) {
        writeln!(self.monitor.get_mut(), "{{\"execute\": \"{command}\"}}").unwrap();
        let mut line = String::new();
        // Before the answer come events, two of them for each step since the last
        // command.
        while !line.starts_with("{\"return\"") {
            assert!(!line.starts_with("{\"error\""), "{line}");
            line.clear();
            self.monitor.read_line(&mut line).expect("QEMU answers");
        }
    }

    /// Resets the computer, which keeps its memory, and goes on at `pc`.
    pub fn restart(&mut self, pc: u64) {
        self.tell("system_reset");
        self.set_pc(pc);
    }

    /// The first step after a restart, of an instruction at `pc` that goes on elsewhere.
    /// A new QEMU now and then ends it before the instruction, and has to be asked again.
    pub fn first_step(&mut self, pc: u64) {
        let hart = self.hart;
        self.step(hart);
        if self.registers().pc == pc {
            self.step(hart);
        }
    }

    /// Waits until a processor is on that another one has started. That does not happen
    /// in the step that asks for it.
    pub fn wait_for_start(&mut self, hart: u8, pc: u64) {
        self.hart = hart;
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.registers().pc != pc {
            assert!(Instant::now() < deadline, "QEMU does not start {hart}");
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    pub fn registers(&mut self) -> Registers {
        let text = self.gdb.registers(self.hart);
        let register = |i: usize| number(&text[16 * i..16 * (i + 1)]);
        Registers {
            general: std::array::from_fn(register),
            pc: register(32),
            pstate: number(&text[16 * 33..16 * 33 + 8]),
        }
    }

    pub fn set_general(&mut self, values: &[u64; 32]) {
        let bytes: Vec<u8> = values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        self.gdb.set_registers(self.hart, &bytes);
    }

    pub fn set_register(&mut self, index: usize, value: u64) {
        self.gdb
            .set_register(self.hart, index, &value.to_le_bytes());
    }

    pub fn set_pc(&mut self, pc: u64) {
        self.set_register(32, pc);
    }

    /// Changes the flags, or what else is not the exception level.
    pub fn set_pstate(&mut self, pstate: u64) {
        let pstate = pstate as u32;
        self.gdb.set_register(self.hart, 33, &pstate.to_le_bytes());
    }

    /// The halves of a vector register, the low one first.
    pub fn vector(&mut self, index: u8) -> [u64; 2] {
        let index = self.vectors[&format!("V{index}")];
        let text = self.gdb.register(self.hart, index);
        [&text[..16], &text[16..]].map(number)
    }

    pub fn set_vector(&mut self, index: u8, halves: [u64; 2]) {
        let index = self.vectors[&format!("V{index}")];
        let bytes = halves.map(u64::to_le_bytes);
        self.gdb
            .set_register(self.hart, index, bytes.as_flattened());
    }

    pub fn fpsr(&mut self) -> u64 {
        let index = self.vectors["FPSR"];
        number(&self.gdb.register(self.hart, index))
    }

    pub fn set_fpsr(&mut self, value: u64) {
        let index = self.vectors["FPSR"];
        let bytes = (value as u32).to_le_bytes();
        self.gdb.set_register(self.hart, index, &bytes);
    }

    pub fn set_vectors(&mut self, vectors: &Vectors) {
        for (index, halves) in (0..).zip(vectors.halves) {
            self.set_vector(index, halves);
        }
        self.set_fpsr(vectors.fpsr);
        let index = self.vectors["FPCR"];
        let bytes = (vectors.fpcr as u32).to_le_bytes();
        self.gdb.set_register(self.hart, index, &bytes);
    }

    /// Forgets what it remembers of page tables. A program would have to ask for that by
    /// `TLBI` after each change: until then the architecture allows a processor to use
    /// the old tables as well as the new ones.
    pub fn forget_translations(&mut self) {
        // It does so when somebody watches bytes in two pages.
        for command in ["Z2,ff8,10", "z2,ff8,10"] {
            assert_eq!(self.gdb.ask(command), "OK");
        }
    }

    /// A system register. `None` if QEMU does not show it.
    pub fn control(&mut self, name: &str) -> Option<u64> {
        let index = *self.controls.get(&name.to_uppercase())?;
        Some(number(&self.gdb.register(self.hart, index)))
    }
}

/// Reads the numbers of registers from a part of QEMU's description for a debugger. One
/// that has none follows the one before it.
fn described(gdb: &mut Gdb, part: &str) -> HashMap<String, usize> {
    let mut description = String::new();
    loop {
        let from = description.len();
        let answer = gdb.ask(&format!("qXfer:features:read:{part}:{from:x},1000"));
        description.push_str(&answer[1..]);
        if answer.starts_with('l') {
            break;
        }
    }
    let attribute = |reg: &str, name: &str| {
        let (_, rest) = reg.split_once(&format!(" {name}=\""))?;
        Some(rest.split_once('"')?.0.to_owned())
    };
    let mut next = 0;
    let registers = description.split("<reg ").skip(1);
    registers
        .map(|reg| {
            let reg = format!(" {reg}");
            let number = attribute(&reg, "regnum").map_or(next, |text| text.parse().unwrap());
            next = number + 1;
            (attribute(&reg, "name").unwrap().to_uppercase(), number)
        })
        .collect()
}
