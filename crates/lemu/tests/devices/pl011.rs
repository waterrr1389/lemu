//! The serial line of the `virt` machine for AArch64.
//!
//! Where QEMU differs from the Technical Reference Manual (DDI 0183), the manual
//! decides, and the unit tests of the device cover these places instead:
//!
//! - UARTIFLS sets how many characters raise the receive interrupt (3.3.9). In
//!   QEMU the first one does, so that interrupt is compared without FIFOs only.
//! - The receive timeout interrupt (2.8.4) is never raised in QEMU.
//! - A modem interrupt tells that a signal has changed (2.8.1). In QEMU it
//!   follows the present signals, which also stay as they are when the loopback
//!   ends, although they come from outside then.
//! - A character that finds the receive FIFO full is lost and sets an overrun
//!   error (3.3.2). In QEMU it goes into the FIFO. What arrives from outside in
//!   the loopback waits in LeMU, and is dropped by QEMU.
//! - What UARTDR gives without a character is not defined.
//! - Changing the use of the FIFOs empties them in QEMU, and a break in the
//!   loopback arrives as a character, which LeMU leaves out.

use crate::{
    Bus, Random,
    qtest::{Qemu, connect, temporary},
    setting,
};
use lemu::{
    Computer, Inspect,
    aarch64::{Config, Input, Machine, RAM_BASE},
};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const UART: u64 = 0x900_0000;
const DR: u64 = 0x00;
const FR: u64 = 0x18;
const LCR_H: u64 = 0x2c;
const CR: u64 = 0x30;
const RIS: u64 = 0x3c;
const MIS: u64 = 0x40;
const EMPTY: u64 = 1 << 4;
const FULL: u64 = 1 << 6;
/// Bits of FR: DCD, DSR, CTS and RI.
const MODEM: u64 = 0x107;
const LOOPBACK: u64 = 1 << 7;
const FIFOS: u64 = 1 << 4;
/// Interrupts of the modem, for received characters, and for the timeout.
const MODEM_INTERRUPTS: u64 = 0xf;
const RECEIVED: u64 = 1 << 4;
const TIMEOUT: u64 = 1 << 6;

/// LeMU, where one instruction does each access.
struct Here(Machine);

impl Here {
    const CODE: [u32; 6] = [
        0x3940_0020, // ldrb w0, [x1]
        0x7940_0020, // ldrh w0, [x1]
        0xb940_0020, // ldr w0, [x1]
        0x3900_0020, // strb w0, [x1]
        0x7900_0020, // strh w0, [x1]
        0xb900_0020, // str w0, [x1]
    ];

    fn new() -> Self {
        let mut machine = Machine::new(Config {
            device_tree: false,
            ..Config::virt()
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

/// Both machines, which have to answer the same.
struct Both {
    here: Here,
    qemu: Qemu,
    /// The other end of QEMU's serial line.
    line: UnixStream,
    socket: PathBuf,
    /// What LCR_H and CR contain.
    lcr: u64,
    cr: u64,
    log: Vec<String>,
}

impl Drop for Both {
    fn drop(&mut self) {
        std::fs::remove_file(&self.socket).ok();
    }
}

impl Both {
    fn new() -> Self {
        let socket = temporary("line");
        let serial = format!("unix:{},server=on,wait=off", socket.display());
        let mut qemu = Command::new("qemu-system-aarch64");
        qemu.args(["-M", "virt", "-cpu", "cortex-a57", "-nodefaults"]);
        qemu.args(["-serial", &serial]);
        let qemu = Qemu::start(qemu);
        Self {
            here: Here::new(),
            qemu,
            line: connect(&socket),
            socket,
            lcr: 0,
            cr: 0x300,
            log: vec![],
        }
    }

    /// Compares a register, except for the bits that are meant to differ.
    fn load(&mut self, offset: u64, size: u8) -> u64 {
        let (here, qemu) = (
            self.here.load(UART + offset, size),
            self.qemu.load(UART + offset, size),
        );
        self.log.push(format!(
            "load {offset:#x} ({size}): {here:#x}, QEMU {qemu:#x}"
        ));
        let apart = match offset {
            FR if self.cr & LOOPBACK == 0 => {
                assert_eq!(here & MODEM, 0);
                MODEM
            }
            RIS | MIS if self.lcr & FIFOS == 0 => MODEM_INTERRUPTS | TIMEOUT,
            RIS | MIS => MODEM_INTERRUPTS | TIMEOUT | RECEIVED,
            _ => 0,
        };
        let last = &self.log[self.log.len().saturating_sub(40)..];
        assert_eq!(here & !apart, qemu & !apart, "{}", last.join("\n"));
        here
    }

    /// Stores in both, and compares what that prints.
    fn store(&mut self, offset: u64, size: u8, value: u64) {
        self.log
            .push(format!("store {offset:#x} ({size}): {value:#x}"));
        self.here.store(UART + offset, size, value);
        self.qemu.store(UART + offset, size, value);
        let printed = self.here.0.take_output();
        assert_eq!(printed.len(), usize::from(offset == DR));
        let mut sent = vec![0; printed.len()];
        self.line.read_exact(&mut sent).unwrap();
        assert_eq!(printed, sent);
    }

    /// Lets a character arrive when there is none.
    fn receive(&mut self, byte: u8) {
        self.log.push(format!("receive {byte:#x}"));
        assert!(self.here.0.send(Input::Serial(byte)));
        self.line.write_all(&[byte]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.qemu.load(UART + FR, 4) & EMPTY != 0 {
            assert!(Instant::now() < deadline, "QEMU does not receive");
        }
    }
}

/// Uses it as a program could, but for what the head of this file names.
#[test]
#[ignore = "needs QEMU"]
fn the_pl011_is_that_of_qemu() {
    /// Registers with the bits that the manual gives them.
    const REGISTERS: [(u64, u64); 9] = [
        (0x04, 0xff),   // ECR, which any value clears
        (0x20, 0xff),   // ILPR
        (0x24, 0xffff), // IBRD
        (0x28, 0x3f),   // FBRD
        (0x34, 0x3f),   // IFLS
        (0x38, 0x7ff),  // IMSC
        (0x44, 0x7ff),  // ICR
        (0x48, 0x7),    // DMACR
        (0x18, 0xffff), // FR, which cannot be written
    ];
    let seed = setting("LEMU_SEED", 1);
    for round in 0..setting("LEMU_ROUNDS", 50) {
        println!("seed {}", seed.wrapping_add(round));
        let mut random = Random(seed.wrapping_add(round) << 20);
        let mut both = Both::new();
        assert!(both.here.0.has_serial());
        for offset in (0..0x50).chain(0xfe0..0x1000).step_by(4) {
            both.load(offset, 4);
        }
        for _ in 0..2000 {
            let size = random.pick(&[1, 2, 4, 4]);
            let low = u64::MAX >> (64 - 8 * u32::from(size));
            let state = both.load(FR, 4);
            let looped = both.cr & LOOPBACK != 0;
            match random.below(12) {
                0..3 => {
                    let (offset, bits) = random.pick(&REGISTERS);
                    let value = random.next() & bits & low;
                    both.store(offset, size, value);
                }
                3 => {
                    let value = random.next() & 0xff87;
                    // The loopback is in one of two.
                    both.store(CR, 4, value);
                    both.cr = value;
                }
                4 if !looped => {
                    while both.load(FR, 4) & EMPTY == 0 {
                        both.load(DR, 4);
                    }
                    let value = random.next() & 0xff;
                    both.store(LCR_H, size, value);
                    both.lcr = value;
                }
                5 | 6 if !looped || state & FULL == 0 => {
                    both.store(DR, size, random.next() & 0xff);
                }
                7 if !looped && state & EMPTY != 0 => both.receive(random.next() as u8),
                8 | 9 if state & EMPTY == 0 => {
                    both.load(DR, size);
                }
                _ => {
                    let offset = 4 * random.pick(&[1, 6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18]);
                    both.load(offset, size);
                }
            }
        }
    }
}
