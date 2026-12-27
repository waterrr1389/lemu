//! Runs the programs of riscv-tests, which check instructions, traps and
//! virtual memory. See `riscv-tests/README.md`.

use rvbranch::{
    Access, Computer, Config, Machine, Observer,
    riscv::{Ebreak, RAM_BASE, Xlen},
};
use std::path::Path;

/// Those for hardware the machine does not have.
fn needs_more(name: &str) -> bool {
    let supervisor = name.contains("-v-") || name.contains("si-p-");
    supervisor || name.ends_with("-pmpaddr") || name.ends_with("-breakpoint")
}

const LIMIT: u64 = 2_000_000;

/// Listens to everything, so that runs with and without an observer can be
/// compared.
#[derive(Default)]
struct Listener {
    accesses: u64,
}

impl Observer<Machine> for Listener {
    fn access(&mut self, _: Access) {
        self.accesses += 1;
    }
}

fn run(name: &str, image: &[u8], tohost: u64) -> Result<(), String> {
    let config = Config {
        xlen: if name.starts_with("rv32") {
            Xlen::Rv32
        } else {
            Xlen::Rv64
        },
        ebreak: Ebreak::Trap,
        ..Config::default()
    };
    let mut machine = Machine::new(config).unwrap();
    assert!(machine.write(RAM_BASE, image));
    let start = machine.snapshot();
    let result = loop {
        let stop = machine.run(5000);
        let mut result = [0; 4];
        assert!(machine.read(tohost, &mut result));
        match u32::from_le_bytes(result) {
            0 if machine.position() >= LIMIT => return Err("does not end".into()),
            0 if stop != rvbranch::Stop::Limit => {
                return Err(format!("{stop:?} at {:#x}", machine.pc()));
            }
            0 => {}
            result => break result,
        }
    };
    if result != 1 {
        return Err(format!("case {} failed", result >> 1));
    }
    let mut again = start.fork();
    let mut listener = Listener::default();
    again.run_with(machine.position(), &mut listener);
    if again != machine || listener.accesses == 0 {
        return Err("runs differently with an observer".into());
    }
    Ok(())
}

#[test]
fn every_program_succeeds() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/riscv-tests/bin");
    let index = std::fs::read_to_string(dir.join("index")).unwrap();
    let mut failures = vec![];
    let mut count = 0;
    for line in index.lines() {
        let (name, tohost) = line.split_once(' ').unwrap();
        if needs_more(name) {
            continue;
        }
        count += 1;
        let image = std::fs::read(dir.join(name).with_extension("bin")).unwrap();
        if let Err(reason) = run(name, &image, u64::from_str_radix(tohost, 16).unwrap()) {
            failures.push(format!("{name}: {reason}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {count} fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
