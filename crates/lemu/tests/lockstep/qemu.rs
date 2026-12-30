//! QEMU as RISC-V harts that execute one instruction at a time, in any order.

use crate::gdb::{Gdb, number};
use std::{
    ops::{Deref, DerefMut},
    process::Command,
};

pub struct Qemu {
    gdb: Gdb,
    /// Bytes of a register.
    word: usize,
    /// Number of the privilege level among the registers. The CSRs follow it.
    privilege: usize,
}

/// Number of the first floating point register, if the hart has them.
const FLOATS: usize = 33;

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

impl Qemu {
    /// A `virt` machine that has not executed anything. `cpu` is the model and
    /// its extensions.
    pub fn start(bits: usize, cpu: &str, float: bool, megabytes: usize, harts: u8) -> Self {
        let mut command = Command::new(format!("qemu-system-riscv{bits}"));
        command
            .args(["-M", "virt", "-bios", "none", "-cpu", cpu])
            .args(["-m", &format!("{megabytes}M")])
            .args(["-smp", &harts.to_string()]);
        Self {
            gdb: Gdb::start(command, &bits.to_string(), "riscv"),
            word: bits / 8,
            privilege: if float { FLOATS + 32 } else { FLOATS },
        }
    }

    /// The general registers and the program counter.
    pub fn registers(&mut self, hart: u8) -> [u64; 33] {
        let text = self.gdb.registers(hart);
        let digits = 2 * self.word;
        std::array::from_fn(|i| number(&text[i * digits..(i + 1) * digits]))
    }

    fn register(&mut self, hart: u8, index: usize) -> Option<u64> {
        let text = self.gdb.register(hart, index);
        (text.len() == 2 * self.word).then(|| number(&text))
    }

    fn set_register(&mut self, hart: u8, index: usize, value: u64) {
        let bytes = &value.to_le_bytes()[..self.word];
        self.gdb.set_register(hart, index, bytes);
    }

    /// All 64 bits of a floating point register.
    pub fn float(&mut self, hart: u8, index: usize) -> u64 {
        number(&self.gdb.register(hart, FLOATS + index))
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
        self.gdb.set_registers(hart, &registers);
        self.gdb.use_physical_addresses();
    }
}
