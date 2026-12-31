//! Accesses the devices of the `virt` machines here and in QEMU, and compares
//! what they answer. Those for RISC-V are in this file.
//!
//! `LEMU_ROUNDS` sets how many random sequences run, `LEMU_SEED` which.

#![cfg(unix)]

mod aarch64;
mod pl011;
mod qtest;

use lemu::{
    Computer,
    riscv::{Config, Machine, RAM_BASE},
};
use qtest::{Qemu, temporary};
use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const PLIC: u64 = 0xc00_0000;
const UART: u64 = 0x1000_0000;
const DISK: u64 = 0x1000_1000;
const SECTORS: u64 = 64;

/// Something that loads and stores, up to 8 bytes at a time.
trait Bus {
    fn load(&mut self, addr: u64, size: u8) -> u64;
    fn store(&mut self, addr: u64, size: u8, value: u64);
}

/// This machine, where one instruction does each access.
struct Here(Machine);

impl Here {
    const CODE: [u32; 4] = [
        0x0005_c503, // lbu a0, 0(a1)
        0x0005_e503, // lwu a0, 0(a1)
        0x00a5_8023, // sb a0, 0(a1)
        0x00a5_a023, // sw a0, 0(a1)
    ];

    fn new(image: &[u8]) -> Self {
        let mut config = Config::virt();
        assert!(config.insert_disk(image));
        let mut machine = Machine::new(config).unwrap();
        for (i, word) in (0..).zip(Self::CODE) {
            assert!(machine.write(RAM_BASE + 4 * i, &word.to_le_bytes()));
        }
        Self(machine)
    }

    fn access(&mut self, addr: u64, instruction: u64, value: u64) -> u64 {
        self.0.set_register(10, value);
        self.0.set_register(11, addr);
        let pc = RAM_BASE + 4 * instruction;
        self.0.set_pc(pc);
        assert_eq!(self.0.step(), Ok(()));
        assert_eq!(self.0.pc(), pc + 4, "no access to {addr:#x}");
        self.0.register(10)
    }
}

impl Bus for Here {
    fn load(&mut self, addr: u64, size: u8) -> u64 {
        self.access(addr, u64::from(size == 4), 0)
    }
    fn store(&mut self, addr: u64, size: u8, value: u64) {
        self.access(addr, 2 + u64::from(size == 4), value);
    }
}

/// QEMU with the same disk. `program` and `args` say which machine it is.
fn qemu(program: &str, args: &[&str], image: &[u8]) -> (Qemu, Disk) {
    let disk = Disk(temporary("disk"));
    std::fs::write(&disk.0, image).unwrap();
    let drive = format!("file={},if=none,format=raw,id=disk", disk.0.display());
    let mut qemu = Command::new(program);
    qemu.args(["-M", "virt", "-serial", "null"])
        .args(args)
        .args(["-global", "virtio-mmio.force-legacy=false"])
        .args(["-drive", &drive])
        .args([
            "-device",
            "virtio-blk-device,drive=disk,bus=virtio-mmio-bus.0",
        ]);
    (Qemu::start(qemu), disk)
}

/// A file that is removed at the end.
struct Disk(PathBuf);

impl Drop for Disk {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
}

fn setting(name: &str, default: u64) -> u64 {
    let value = std::env::var(name).ok();
    value.map_or(default, |value| value.parse().expect("a number"))
}

fn image() -> Vec<u8> {
    (0..SECTORS * 512).map(|at| (at / 512 + at) as u8).collect()
}

/// Both machines, which have to answer the same.
struct Both<H> {
    here: H,
    qemu: Qemu,
    /// What happened, to be shown if they do not.
    log: Vec<String>,
    _disk: Disk,
}

impl Both<Here> {
    fn new() -> Self {
        let qemu = qemu("qemu-system-riscv64", &["-bios", "none"], &image());
        Self::of(Here::new(&image()), qemu)
    }
}

impl<H: Bus> Both<H> {
    fn of(here: H, (qemu, disk): (Qemu, Disk)) -> Self {
        Self {
            here,
            qemu,
            log: vec![],
            _disk: disk,
        }
    }

    fn load(&mut self, addr: u64, size: u8) -> u64 {
        let values = (self.here.load(addr, size), self.qemu.load(addr, size));
        self.log.push(format!("load {addr:#x}: {values:#x?}"));
        let last = &self.log[self.log.len().saturating_sub(40)..];
        assert_eq!(values.0, values.1, "{}", last.join("\n"));
        values.0
    }

    /// Compares only these bits of a register whose others are meant to differ.
    fn load_bits(&mut self, addr: u64, size: u8, bits: u64) {
        let values = (self.here.load(addr, size), self.qemu.load(addr, size));
        assert_eq!(values.0 & bits, values.1 & bits, "{addr:#x}: {values:#x?}");
    }

    fn store(&mut self, addr: u64, size: u8, value: u64) {
        self.log.push(format!("store {addr:#x}: {value:#x}"));
        self.here.store(addr, size, value);
        self.qemu.store(addr, size, value);
    }
}

/// Uses the serial line, whose interrupt goes to the controller, as a program
/// could, except for what is meant to differ: in QEMU the threshold holds back
/// claims, and clearing the FIFO or not reading in time loses characters.
#[test]
#[ignore = "needs QEMU"]
fn serial_line_and_interrupt_controller_are_those_of_qemu() {
    const CLAIMS: [u64; 2] = [PLIC + 0x20_0004, PLIC + 0x20_1004];
    // By the specification, only what a device wants after completion makes
    // the next interrupt. QEMU notes when it begins to want one, also before
    // completion. So nothing else happens until then, and it wants none.
    fn complete(both: &mut Both<Here>, claim: u64, source: u64) {
        both.store(UART + 3, 1, 3);
        both.store(UART + 1, 1, 0);
        both.store(claim, 4, source);
    }
    let seed = setting("LEMU_SEED", 1);
    for round in 0..setting("LEMU_ROUNDS", 50) {
        let mut random = Random(seed.wrapping_add(round) << 20);
        let mut both = Both::new();
        println!("seed {}", seed.wrapping_add(round));
        // What differs after a reset: the divisor and an output of the modem.
        for (offset, value) in [(3, 0x83), (0, 3), (1, 0), (3, 3), (4, 0)] {
            both.store(UART + offset, 1, value);
        }
        for _ in 0..2000 {
            match random.below(12) {
                0 => {
                    let source = random.pick(&[1, 9, 10, 10, 10, 11]);
                    both.store(PLIC + 4 * source, 4, random.below(9));
                }
                1 => {
                    let word = random.pick(&[0x2000, 0x2080]);
                    let sources = random.next() as u32 as u64 | 1 << 10;
                    // QEMU has an enable bit for source 0, which does not exist.
                    both.store(PLIC + word, 4, sources & !1);
                }
                2 => {
                    let words = [0, 4, 40, 0x1000, 0x1004, 0x2000, 0x2080, 0x20_0000, 0x3000];
                    both.load(PLIC + random.pick(&words), 4);
                }
                3 | 4 => {
                    let claim = random.pick(&CLAIMS);
                    let source = both.load(claim, 4);
                    if source != 0 {
                        complete(&mut both, claim, source);
                    }
                }
                5 => {
                    let source = random.pick(&[0, 1, 10, 95, 200]);
                    complete(&mut both, random.pick(&CLAIMS), source);
                }
                6 => both.store(UART + 1, 1, random.below(4)),
                7 if both.load(UART + 5, 1) & 1 == 0 => both.store(UART, 1, random.below(256)),
                8 => both.store(UART + 4, 1, random.pick(&[0, 0x10, 0x1f, 0x13])),
                9 => both.store(UART + 3, 1, random.pick(&[3, 3, 3, 0x83])),
                10 => both.store(UART + 7, 1, random.below(256)),
                _ => {
                    // Nobody says what an empty receiver gives.
                    let first = 1 - (both.load(UART + 5, 1) & 1);
                    both.load(UART + first + random.below(8 - first), 1);
                }
            }
        }
    }
}

#[test]
#[ignore = "needs QEMU"]
fn the_disk_is_that_of_qemu() {
    // The word with the pending bit of its interrupt.
    compare_disks(Both::new(), DISK, RAM_BASE, PLIC + 0x1000);
}

/// Requests of all kinds, with the parts divided at random. `pending` is a
/// register that shows whether the disk at `disk` asks for an interrupt.
fn compare_disks(mut both: Both<impl Bus>, disk: u64, ram: u64, pending: u64) {
    const ENTRIES: u64 = 16;
    let table = ram + 0x1_0000;
    let available = ram + 0x1_1000;
    let used = ram + 0x1_2000;
    let header = ram + 0x1_3000;
    let status = ram + 0x1_3100;
    let data = ram + 0x1_4000;
    let mut random = Random(setting("LEMU_SEED", 1) << 20);
    for offset in [0, 4, 8, 0xc, 0x44, 0x60, 0x70, 0xfc, 0x100, 0x104] {
        both.load(disk + offset, 4);
    }
    for (offset, value) in [
        (0x70, 1),
        (0x70, 3),
        (0x20, 0),
        (0x24, 1),
        (0x20, 1),
        (0x70, 11),
        (0x38, ENTRIES),
        (0x80, table),
        (0x90, available),
        (0xa0, used),
        (0x44, 1),
        (0x70, 15),
    ] {
        both.store(disk + offset, 4, value);
    }
    for request in 0..setting("LEMU_ROUNDS", 50) * 20 {
        let kind = random.pick(&[0, 0, 0, 1, 1, 1, 4, 77]);
        let sector = random.below(SECTORS + 2);
        for (i, word) in (0..).zip([kind, 0, sector, 0]) {
            both.store(header + 4 * i, 4, word);
        }
        let mut left = 512 * random.below(5);
        if kind == 1 {
            for at in (0..left).step_by(4) {
                both.store(data + at, 4, random.next() as u32 as u64);
            }
        }
        let mut parts = vec![(header, 16, 0)];
        let mut at = data;
        while left > 0 {
            let len = match parts.len() {
                1..8 => 1 + random.below(left),
                _ => left,
            };
            parts.push((at, len, if kind == 1 { 0 } else { 2 }));
            at += len;
            left -= len;
        }
        parts.push((status, 1, 2));
        both.store(status, 1, 0xff);
        let head = random.below(ENTRIES);
        for (i, &(addr, len, flags)) in (0..).zip(&parts) {
            let more = u64::from(i + 1 < parts.len() as u64);
            let entry = table + 16 * ((head + i) % ENTRIES);
            let next = (head + i + 1) % ENTRIES;
            for (at, word) in (0..).zip([addr, 0, len, flags | more | next << 16]) {
                both.store(entry + 4 * at, 4, word);
            }
        }
        let slot = available + 4 + 2 * (request % ENTRIES);
        both.store(slot, 1, head);
        both.store(slot + 1, 1, 0);
        let count = (request + 1) & 0xffff;
        both.store(available, 4, count << 16);
        both.store(disk + 0x50, 4, 0);
        // QEMU needs a moment.
        let deadline = Instant::now() + Duration::from_secs(10);
        while both.qemu.load(used, 4) >> 16 != count {
            assert!(Instant::now() < deadline, "QEMU does not serve {parts:x?}");
        }
        both.load(used, 4);
        both.load(used + 4 + 8 * (request % ENTRIES), 4);
        both.load(status, 1);
        for at in (0..2048).step_by(4) {
            both.load(data + at, 4);
        }
        both.load(pending, 4);
        both.load(disk + 0x60, 4);
        both.store(disk + 0x64, 4, random.pick(&[0, 1, 1, 1]));
        both.load(disk + 0x60, 4);
    }
}
