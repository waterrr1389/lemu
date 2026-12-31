//! Machines that are ready to use, by name.

use super::{Config, Device, Gic, Gic3, RAM_BASE, gic, gic3};
use crate::{Disk, Turns};

const GIC: u64 = 0x800_0000;
const UART: u64 = 0x900_0000;
/// The first place for a disk, how many there are, and the bytes of each.
const DISKS: u64 = 0xa00_0000;
const PLACES: u64 = 8;
const PLACE: u64 = 0x200;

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
    pub const ALL: &[Self] = &[
        Self {
            name: "virt",
            about: "like QEMU's virt, for operating systems: GICv2 interrupt controller at \
                    0x08000000, serial line at 0x09000000, disks from 0x0a000000 on, and calls \
                    to the firmware (PSCI) and to a debugger (semihosting), which can end the \
                    program",
            config: Config::virt,
        },
        Self {
            name: "virt-gicv3",
            about: "the same with a GICv3 interrupt controller at 0x08000000, its \
                    redistributors at 0x080a0000, and the system registers ICC_*, as QEMU's \
                    virt with gic-version=3",
            config: Config::virt_gicv3,
        },
    ];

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
    /// One core, 128 MiB of RAM, a GICv2, a serial line, eight places for
    /// [disks](Self::insert_disk), a devicetree that describes them, PSCI and
    /// semihosting. The addresses and interrupts are those of the `virt` machine of
    /// QEMU.
    pub fn virt() -> Self {
        Self::virt_with(|wires| (gic::SIZE, Device::Gic(Gic::new(wires))))
    }

    /// The same with a GICv3 in place of the GICv2, as QEMU has it with
    /// `gic-version=3,its=off`.
    pub fn virt_gicv3() -> Self {
        Self::virt_with(|wires| (gic3::SIZE, Device::Gic3(Gic3::new(wires))))
    }

    /// `controller` makes the interrupt controller with these wires, and tells how many
    /// bytes it has.
    fn virt_with(controller: impl FnOnce(Vec<(u8, u64)>) -> (u64, Device)) -> Self {
        let places = (0..PLACES).map(|i| (DISKS + PLACE * i, 16 + i as u8));
        let wires = places.clone().map(|(addr, spi)| (spi, addr));
        let (size, gic) = controller([(1, UART)].into_iter().chain(wires).collect());
        let mut devices = vec![
            (GIC, size, gic),
            (UART, 0x1000, Device::Uart(Default::default())),
        ];
        devices.extend(places.map(|(addr, _)| (addr, PLACE, Device::Disk(Disk::default()))));
        Self {
            harts: 1,
            turns: Turns::default(),
            ram: vec![(RAM_BASE, 128 << 20)],
            devices,
            device_tree: true,
            initrd: None,
            arguments: None,
            psci: true,
            semihosting: true,
        }
    }

    /// Puts a disk with these contents into the first place that has none. False
    /// if there is no such place.
    #[must_use]
    pub fn insert_disk(&mut self, image: &[u8]) -> bool {
        let mut devices = self.devices.iter_mut();
        let place = devices.find_map(|(_, _, device)| match device {
            Device::Disk(disk) if disk.size().is_none() => Some(disk),
            _ => None,
        });
        place.map(|place| *place = Disk::new(image)).is_some()
    }
}
