//! QEMU as AArch64 processors that execute one instruction at a time.

use crate::gdb::{Gdb, connect, number, socket};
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

pub struct Qemu {
    /// The processor whose registers are meant.
    pub hart: u8,
    gdb: Gdb,
    /// The numbers of the system registers by their names in capitals.
    controls: HashMap<String, usize>,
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
    /// A `virt` machine with processors of this model, at EL1. All but the first one
    /// are off.
    pub fn start(cpu: &str, harts: u8) -> Self {
        let socket = socket("monitor");
        let listen = format!("unix:{},server=on,wait=off", socket.display());
        let mut command = Command::new("qemu-system-aarch64");
        command
            .args(["-M", "virt,gic-version=2", "-cpu", cpu, "-m", "128M"])
            .args(["-smp", &harts.to_string()])
            .args(["-nodefaults", "-qmp", &listen]);
        let mut gdb = Gdb::start(command, cpu, "aarch64");
        gdb.use_physical_addresses();
        let mut qemu = Self {
            hart: 0,
            controls: controls(&mut gdb),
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

/// Reads which system registers QEMU shows to a debugger.
fn controls(gdb: &mut Gdb) -> HashMap<String, usize> {
    let mut description = String::new();
    loop {
        let from = description.len();
        let part = gdb.ask(&format!(
            "qXfer:features:read:system-registers.xml:{from:x},1000"
        ));
        description.push_str(&part[1..]);
        if part.starts_with('l') {
            break;
        }
    }
    let attribute = |reg: &str, name: &str| {
        let (_, rest) = reg.split_once(&format!(" {name}=\""))?;
        Some(rest.split_once('"')?.0.to_owned())
    };
    let registers = description.split("<reg ").skip(1);
    registers
        .filter_map(|reg| {
            let reg = format!(" {reg}");
            let number = attribute(&reg, "regnum")?.parse().ok()?;
            Some((attribute(&reg, "name")?.to_uppercase(), number))
        })
        .collect()
}
