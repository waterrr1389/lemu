//! A machine for operating systems, with the addresses and interrupts of the
//! `virt` machine of QEMU, as far as xv6 and Linux use it.

use super::{
    Config, Device, Ebreak, RAM_BASE, Xlen,
    device::{Clint, Plic},
};
use crate::Disk;

const FINISHER: u64 = 0x10_0000;
const CLINT: u64 = 0x200_0000;
const PLIC: u64 = 0xc00_0000;
const UART: u64 = 0x1000_0000;
const DISK: u64 = 0x1000_1000;

impl Config {
    /// 128 MiB of RAM, floating point, supervisor mode, a serial line, a place for a
    /// [disk](Self::insert_disk), and a devicetree that describes all this.
    pub fn virt() -> Self {
        Self {
            xlen: Xlen::Rv64,
            compressed: true,
            float: true,
            supervisor: true,
            pmp: 16,
            ebreak: Ebreak::Trap,
            ram: vec![(RAM_BASE, 128 << 20)],
            devices: vec![
                (FINISHER, 0x1000, Device::Finisher),
                (CLINT, 0x1_0000, Device::Clint(Clint::default())),
                (
                    PLIC,
                    0x60_0000,
                    Device::Plic(Plic::new(vec![(1, DISK), (10, UART)])),
                ),
                (UART, 0x100, Device::Uart(Default::default())),
                (DISK, 0x1000, Device::Disk(Disk::default())),
            ],
            device_tree: true,
            ..Self::default()
        }
    }

    /// Puts a disk with these contents into the machine. False if it has no
    /// place for one.
    #[must_use]
    pub fn insert_disk(&mut self, image: &[u8]) -> bool {
        let mut devices = self.devices.iter_mut();
        let place = devices.find_map(|(_, _, device)| match device {
            Device::Disk(disk) => Some(disk),
            _ => None,
        });
        place.map(|place| *place = Disk::new(image)).is_some()
    }
}
