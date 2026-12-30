//! The disk and the interrupt controller of the `virt` machine for AArch64.
//!
//! Where QEMU differs from the specification of the GICv2 (IHI 0048B), or the two
//! have made another choice where that leaves one, the unit tests of the
//! controller cover it instead:
//!
//! - There are 96 interrupts here and 288 in QEMU, which GICD_TYPER tells.
//! - Priorities have 5 bits here and 8 in QEMU (3.3), and so binary points can be
//!   less there.
//! - Whether an interrupt is pending follows the line of a level-sensitive one
//!   (4.3.7). QEMU keeps it pending if the line was high when it was enabled.
//! - PPIs are level-sensitive here, and can be made edge-triggered in QEMU
//!   (4.3.13).
//! - Writing 0 to a byte of GICD_SPENDSGIR has no effect (4.3.17). In QEMU it
//!   makes the SGI pending.
//! - An interrupt of a group that GICD_CTLR disables is not in GICC_HPPIR (4.4.7,
//!   ReadGICC_HPPIR), and it cannot be acknowledged either, nor can that of a
//!   group that GICC_CTLR disables (4.4.4, ReadGICC_IAR). In QEMU it is, and can.
//! - GICC_HPPIR does not depend on GICC_PMR (ReadGICC_HPPIR). In QEMU it does, and
//!   also on the groups in GICC_CTLR, about which an implementation can choose.
//! - GICC_IAR is 1022 only if the interrupt of group 1 is important enough to come
//!   now (3.4.2), but always in QEMU.
//! - Whether an interrupt can come during one of the other group depends on the
//!   binary point of its own group (3.7.2, UpdateExceptionState). In QEMU both
//!   points count.
//! - The registers of the CPU interface for group 1 other than GICC_ABPR are not
//!   in QEMU.

use crate::{Both, Bus, Random, compare_disks, image, qemu, setting};
use lemu::{
    Computer,
    aarch64::{Config, Machine, RAM_BASE},
};

const GICD: u64 = 0x800_0000;
const GICC: u64 = 0x801_0000;
const UART: u64 = 0x900_0000;
const DISK: u64 = 0xa00_0000;

// Registers of the distributor.
const CTLR: u64 = GICD;
const IGROUPR: u64 = GICD + 0x80;
const ISENABLER: u64 = GICD + 0x100;
const ICENABLER: u64 = GICD + 0x180;
const ISPENDR: u64 = GICD + 0x200;
const ICPENDR: u64 = GICD + 0x280;
const ISACTIVER: u64 = GICD + 0x300;
const ICACTIVER: u64 = GICD + 0x380;
const IPRIORITYR: u64 = GICD + 0x400;
const ITARGETSR: u64 = GICD + 0x800;
const ICFGR: u64 = GICD + 0xc00;
const SGIR: u64 = GICD + 0xf00;
const CPENDSGIR: u64 = GICD + 0xf10;
const SPENDSGIR: u64 = GICD + 0xf20;
const IDENTIFICATION: u64 = GICD + 0xfd0;
/// Those with a bit for each interrupt.
const SETS: [u64; 8] = [
    IGROUPR, ISENABLER, ICENABLER, ISPENDR, ICPENDR, ISACTIVER, ICACTIVER, ISPENDR,
];
// Registers of the serial line.
const UART_DR: u64 = UART;
const UART_CR: u64 = UART + 0x30;
const UART_IMSC: u64 = UART + 0x38;
const UART_ICR: u64 = UART + 0x44;
/// The interrupt that something was sent.
const SENT: u64 = 1 << 5;

// Registers of the CPU interface.
const GICC_CTLR: u64 = GICC;
const PMR: u64 = GICC + 0x04;
const BPR: u64 = GICC + 0x08;
const IAR: u64 = GICC + 0x0c;
const EOIR: u64 = GICC + 0x10;
const RPR: u64 = GICC + 0x14;
const HPPIR: u64 = GICC + 0x18;
const ABPR: u64 = GICC + 0x1c;
const DIR: u64 = GICC + 0x1000;

/// LeMU, where one instruction does each access.
pub struct Here(pub Machine);

impl Here {
    const CODE: [u32; 6] = [
        0x3940_0020, // ldrb w0, [x1]
        0x7940_0020, // ldrh w0, [x1]
        0xb940_0020, // ldr w0, [x1]
        0x3900_0020, // strb w0, [x1]
        0x7900_0020, // strh w0, [x1]
        0xb900_0020, // str w0, [x1]
    ];

    pub fn new(config: Config) -> Self {
        let mut machine = Machine::new(Config {
            device_tree: false,
            ..config
        })
        .unwrap();
        for (i, word) in (0..).zip(Self::CODE) {
            assert!(machine.write(RAM_BASE + 4 * i, &word.to_le_bytes()));
        }
        Self(machine)
    }

    fn access(&mut self, addr: u64, size: u8, instruction: u64, value: u64) -> u64 {
        let pc = RAM_BASE + 4 * (instruction + u64::from(size.ilog2()));
        self.0.set_register(0, value);
        self.0.set_register(1, addr);
        self.0.set_pc(pc);
        assert_eq!(self.0.step(), Ok(()));
        assert_eq!(self.0.pc(), pc + 4, "no access to {addr:#x}");
        self.0.register(0)
    }
}

impl Bus for Here {
    fn load(&mut self, addr: u64, size: u8) -> u64 {
        self.access(addr, size, 0, 0)
    }
    fn store(&mut self, addr: u64, size: u8, value: u64) {
        self.access(addr, size, 3, value);
    }
}

fn both() -> Both<Here> {
    let mut config = Config::virt();
    assert!(config.insert_disk(&image()));
    let args = ["-cpu", "cortex-a57", "-nodefaults"];
    let qemu = qemu("qemu-system-aarch64", &args, &image());
    Both::of(Here::new(config), qemu)
}

#[test]
#[ignore = "needs QEMU"]
fn the_disk_of_the_board_for_aarch64_is_that_of_qemu() {
    compare_disks(both(), DISK, RAM_BASE, GICD + 0x204);
}

/// Uses the distributor as a program could, with the serial line as a device that
/// asks for interrupts, but for what the head of this file names.
#[test]
#[ignore = "needs QEMU"]
fn the_distributor_is_that_of_qemu() {
    let seed = setting("LEMU_SEED", 1);
    for round in 0..setting("LEMU_ROUNDS", 50) {
        println!("seed {}", seed.wrapping_add(round));
        let mut random = Random(seed.wrapping_add(round) << 20);
        let mut both = both();
        both.store(UART_CR, 4, 0x301);
        for at in (0..0x30).step_by(4) {
            both.load(IDENTIFICATION + at, 4);
        }
        for register in SETS {
            for word in 0..3 {
                both.load(register + 4 * word, 4);
            }
        }
        for _ in 0..2000 {
            let word = 4 * random.below(3);
            // Bits for a few of 32 interrupts, and often for that of the PL011.
            let bits = random.next() & random.next() & random.next() | random.below(2) << 1;
            let bits = bits & 0xffff_ffff;
            let size = random.pick(&[1, 2, 4]);
            let part = |random: &mut Random, len: u64| {
                let at = random.below(len);
                at - at % u64::from(size)
            };
            let every = u64::MAX >> (64 - 8 * u32::from(size));
            match random.below(16) {
                0 => both.store(CTLR, 4, random.below(4)),
                1 => both.store(IGROUPR + word, 4, random.next() & 0xffff_ffff),
                2 => {
                    // With all lines low.
                    both.store(UART_IMSC, 4, 0);
                    both.store(ISENABLER + word, 4, bits);
                }
                3 => both.store(ICENABLER + word, 4, bits),
                4 => both.store(ISPENDR + word, 4, bits),
                5 => both.store(ICPENDR + word, 4, bits),
                6 => both.store(ISACTIVER + word, 4, bits),
                7 => both.store(ICACTIVER + word, 4, bits),
                8 => {
                    let at = part(&mut random, 96);
                    let value = random.next() & 0xf8f8_f8f8 & every;
                    both.store(IPRIORITYR + at, size, value);
                }
                9 => {
                    let at = part(&mut random, 96);
                    both.store(ITARGETSR + at, size, random.next() & every);
                }
                10 => {
                    let at = 8 + 4 * random.below(4);
                    let edges = random.next() & 0xaaaa_aaaa;
                    both.store(ICFGR + at, 4, edges);
                }
                11 => {
                    let (filter, targets) = (random.below(3), random.below(4));
                    let value = filter << 24 | targets << 16 | random.below(16);
                    both.store(SGIR, 4, value);
                }
                12 => {
                    let at = part(&mut random, 16);
                    if random.below(2) == 0 {
                        both.store(SPENDSGIR + at, size, 0x0101_0101 & every);
                    } else {
                        both.store(CPENDSGIR + at, size, random.next() & 0x0101_0101 & every);
                    }
                }
                13 => both.store(UART_DR, 4, 0),
                14 => both.store(UART_ICR, 4, SENT),
                _ => both.store(UART_IMSC, 4, random.pick(&[0, SENT])),
            }
            both.load(CTLR, 4);
            both.load(random.pick(&SETS) + word, 4);
            both.load(ISPENDR + 4, 4);
            let at = part(&mut random, 96);
            both.load(IPRIORITYR + at, size);
            both.load(ITARGETSR + at, size);
            both.load(ICFGR + 4 * random.below(6), 4);
            let at = part(&mut random, 32);
            both.load(CPENDSGIR + at, size);
        }
    }
}

/// Handles interrupts as a program could: it ends them in the reverse order, and
/// changes what they are only while it handles none (IHI 0048B, 3.2.1 and 4.4.5).
#[test]
#[ignore = "needs QEMU"]
fn the_cpu_interface_is_that_of_qemu() {
    const EOI_MODE: u64 = 1 << 9;
    /// The groups, AckCtl, FIQEn, CBPR and EOImode.
    const CONTROL: u64 = EOI_MODE | 0x1f;
    /// What GICC_IAR gives instead of an interrupt.
    const NOTHING: u64 = 1023;
    const OTHER_GROUP: u64 = 1022;
    /// Of all kinds. The third one is that of the PL011.
    const INTERRUPTS: [u64; 6] = [3, 20, 33, 40, 63, 95];
    let seed = setting("LEMU_SEED", 1);
    for round in 0..setting("LEMU_ROUNDS", 50) {
        println!("seed {}", seed.wrapping_add(round));
        let mut random = Random(seed.wrapping_add(round) << 20);
        let mut both = both();
        both.store(UART_CR, 4, 0x301);
        both.store(CTLR, 4, 3);
        both.store(PMR, 4, 0xf8);
        both.store(BPR, 4, 2);
        both.store(ABPR, 4, 3);
        for id in INTERRUPTS {
            both.store(ISENABLER + 4 * (id / 32), 4, 1 << (id % 32));
        }
        let (mut control, mut forwarded, mut mask) = (3, 3, 0xf8);
        both.store(GICC_CTLR, 4, control);
        // What it handles, and what it has not deactivated since.
        let mut handled = vec![];
        let mut dropped = vec![];
        let mut taken = 0;
        for _ in 0..2000 {
            let id = random.pick(&INTERRUPTS);
            let (word, bit) = (4 * (id / 32), 1 << (id % 32));
            let idle = handled.is_empty() && dropped.is_empty();
            match random.below(16) {
                0 if idle => {
                    control = random.next() & CONTROL | random.pick(&[0, 3, 3, 3]);
                    both.store(GICC_CTLR, 4, control);
                }
                1 if idle => both.store(IGROUPR + word, 4, random.next() & 0xffff_ffff),
                2 | 3 if idle => {
                    // The same for both groups.
                    let point = 2 + random.below(5);
                    both.store(BPR, 4, point);
                    both.store(ABPR, 4, point + 1);
                }
                4 if idle => both.store(ICFGR + 8, 4, random.next() & 0xaaaa_aaaa),
                5 if idle => {
                    forwarded = random.pick(&[1, 2, 3, 3, 3, 3]);
                    both.store(CTLR, 4, forwarded);
                }
                6 => {
                    mask = random.pick(&[0xf8, 0xf8, 0x80, 0x40, 0]);
                    both.store(PMR, 4, mask);
                }
                7 if !handled.contains(&id) && !dropped.contains(&id) => {
                    both.store(IPRIORITYR + id, 1, 8 * random.below(31));
                }
                8 | 9 if id < 16 => both.store(SGIR, 4, 2 << 24 | id),
                8 | 9 => both.store(ISPENDR + word, 4, bit),
                10 => both.store(UART_DR, 4, 0),
                11 => both.store(UART_ICR, 4, SENT),
                12 => both.store(UART_IMSC, 4, random.pick(&[0, SENT])),
                13 if forwarded & control & 3 == 3 => {
                    let (id, other) = (both.here.load(IAR, 4), both.qemu.load(IAR, 4));
                    both.log.push(format!("acknowledge {id}, QEMU {other}"));
                    if (id, other) != (NOTHING, OTHER_GROUP) {
                        assert_eq!(id, other, "{}", both.log.join("\n"));
                    }
                    if id < 1020 {
                        handled.push(id);
                        taken += 1;
                    }
                }
                14 => {
                    if let Some(id) = handled.pop() {
                        both.store(EOIR, 4, id);
                        if control & EOI_MODE != 0 {
                            dropped.push(id);
                        }
                    }
                }
                _ if !dropped.is_empty() => {
                    let one = random.below(dropped.len() as u64) as usize;
                    both.store(DIR, 4, dropped.swap_remove(one));
                }
                _ => {}
            }
            both.load(random.pick(&[GICC_CTLR, PMR, BPR, ABPR]), 4);
            both.load(RPR, 4);
            if (forwarded & control & 3, mask) == (3, 0xf8) {
                both.load(HPPIR, 4);
            }
            let word = 4 * random.below(3);
            both.load(random.pick(&[ISPENDR, ISACTIVER]) + word, 4);
        }
        assert!(taken > 5, "{taken}");
    }
}
