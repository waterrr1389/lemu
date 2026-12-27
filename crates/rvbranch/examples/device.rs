//! A device that is not part of the machine. A monitor program reads samples
//! from a sensor and prints a report; here the sensor and the printer are
//! ordinary Rust code around the machine.
//!
//! `cargo run --example device`

use rvbranch::{
    Access, AccessKind, Computer, Config, Input, Machine, Observer, Program, Stop, Wait,
    riscv::{Device, Ebreak},
};

/// Its source is `studio/demo/monitor.c`.
const MONITOR: &[u8] = include_bytes!("../../../studio/demo/monitor.elf");
const PORT: u64 = 0x1000_0000;

/// Sends the alarm limit, then 12 frames of a count, eight samples and a time,
/// and at last how many samples were above the limit.
#[derive(Default)]
struct Sensor {
    sent: u32,
    above: u32,
}

impl Sensor {
    const LIMIT: u32 = 70;

    fn next(&mut self) -> u32 {
        let at = self.sent;
        self.sent += 1;
        match at {
            0 => Self::LIMIT,
            121.. => self.above,
            _ => match (at - 1) % 10 {
                0 => 8,
                9 => at,
                _ => {
                    let sample = 20 + at * 37 % 60;
                    self.above += u32::from(sample > Self::LIMIT);
                    sample
                }
            },
        }
    }
}

/// Collects what the program stores to the port.
#[derive(Default)]
struct Printer(String);

impl Observer<Machine> for Printer {
    fn access(&mut self, access: Access) {
        if access.kind == AccessKind::DeviceStore && access.addr == PORT {
            self.0.push(char::from(access.value as u8));
        }
    }
}

fn main() -> Result<(), String> {
    let program = Program::load("monitor.elf", MONITOR)?;
    let mut machine = program.machine_with(program.adapt(Config {
        ebreak: Ebreak::Halt,
        // The machine itself does nothing at these addresses.
        devices: vec![(PORT, 4, Device::External)],
        ..Config::default()
    }))?;
    let (mut sensor, mut printer) = (Sensor::default(), Printer::default());
    let code = loop {
        match machine.run_with(1_000_000, &mut printer) {
            // A load from the port. It completes once it has an answer.
            Stop::Waiting(Wait::Answer { addr: PORT, .. }) => {
                assert!(machine.send(Input::Answer(sensor.next().into())));
            }
            Stop::Halted(code) => break code,
            stop => return Err(format!("stopped with {stop:?}")),
        }
    };
    print!("{}", printer.0);
    println!(
        "exit code {code} after {} reads and {} steps",
        sensor.sent,
        machine.position()
    );
    assert_eq!(code, 0);
    Ok(())
}
