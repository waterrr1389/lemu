//! Machines that are ready to use, by name.

use super::{Config, Device, Gic, RAM_BASE, gic};

const GIC: u64 = 0x800_0000;
const UART: u64 = 0x900_0000;

/// A machine that programs are commonly built for.
#[derive(Debug)]
pub struct Board {
    /// What it is called, for [`find`](Self::find) and for people.
    pub name: &'static str,
    /// What it has, in a few words.
    pub about: &'static str,
    config: fn() -> Config,
}

impl Board {
    /// Every board. The first one is for programs that ask for no other.
    pub const ALL: &[Self] = &[Self {
        name: "virt",
        about: "like QEMU's virt, for operating systems: GICv2 interrupt controller at \
                0x08000000, serial line at 0x09000000, and calls to the firmware (PSCI) and to \
                a debugger (semihosting), which can end the program",
        config: Config::virt,
    }];

    /// The board with this name.
    pub fn find(name: &str) -> Option<&'static Self> {
        Self::ALL.iter().find(|board| board.name == name)
    }

    /// What it is made of, to make a machine from or to change first.
    pub fn config(&self) -> Config {
        (self.config)()
    }
}

impl Config {
    /// 128 MiB of RAM, a GICv2, a serial line, a devicetree that
    /// describes them, PSCI and semihosting. The addresses and interrupts are those of the `virt` machine of
    /// QEMU.
    pub fn virt() -> Self {
        let gic = Gic::new(vec![(1, UART)]);
        let devices = vec![
            (GIC, gic::SIZE, Device::Gic(gic)),
            (UART, 0x1000, Device::Uart(Default::default())),
        ];
        Self {
            ram: vec![(RAM_BASE, 128 << 20)],
            devices,
            device_tree: true,
            psci: true,
            semihosting: true,
        }
    }
}
