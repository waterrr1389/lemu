//! The disk of the board for AArch64: what it does to the processor and to the
//! past. That it is the disk of QEMU is compared in `devices`.

use lemu::{
    Computer, Execution, Inspect, Sought, Step, Stop, Turns,
    aarch64::{Config, Device, Input, Machine, RAM_BASE},
};

const CODE: u64 = RAM_BASE + 0x1000;
const BUFFER: u64 = RAM_BASE + 0x2000;
const TABLE: u64 = RAM_BASE + 0x3000;
const AVAILABLE: u64 = RAM_BASE + 0x4000;
const USED: u64 = RAM_BASE + 0x5000;
const HEADER: u64 = RAM_BASE + 0x6000;
const STATUS: u64 = RAM_BASE + 0x6100;
const DISK: u64 = 0xa00_0000;
const GICD_ISPENDR1: u64 = 0x800_0204;

const STORE: u32 = 0xb900_0020; // str w0, [x1]
const LOAD: u32 = 0xb940_0020; // ldr w0, [x1]
const LDXR: u32 = 0xc85f_7c40; // ldxr x0, [x2]
const STXR: u32 = 0xc803_7c40; // stxr w3, x0, [x2]
const ADD_1: u32 = 0x9100_0484; // add x4, x4, #1
const ADD_2: u32 = 0x9100_0884; // add x4, x4, #2
const LOOP: u32 = 0x1400_0000; // b .

/// A machine whose disk has eight sectors, each full of an instruction: that
/// adds 2 in the third one, and 1 in the others.
fn machine() -> Machine {
    with_harts(1)
}

fn with_harts(harts: u8) -> Machine {
    let sector = |i: u32| if i == 2 { ADD_2 } else { ADD_1 };
    let image: Vec<u8> = (0..8 * 128)
        .flat_map(|word| sector(word / 128).to_le_bytes())
        .collect();
    let mut config = Config {
        harts,
        ram: vec![(RAM_BASE, 0x1_0000)],
        device_tree: false,
        ..Config::virt()
    };
    assert!(config.insert_disk(&image));
    let mut machine = Machine::new(config).unwrap();
    assert!(machine.disk().is_some());
    for (offset, value) in [
        (0x70, 0),
        (0x70, 3),
        (0x70, 11),
        (0x38, 8),
        (0x80, TABLE as u32),
        (0x90, AVAILABLE as u32),
        (0xa0, USED as u32),
        (0x44, 1),
        (0x70, 15),
    ] {
        store(&mut machine, DISK + offset, value);
    }
    machine
}

/// Executes one instruction, and lets the program go on where it was.
fn execute(machine: &mut Machine, raw: u32, addr: u64, value: u32) -> Step {
    const PLACE: u64 = RAM_BASE + 0x100;
    let pc = machine.pc();
    assert!(machine.write(PLACE, &raw.to_le_bytes()));
    machine.set_register(0, value.into());
    machine.set_register(1, addr);
    machine.set_pc(PLACE);
    let step = Step::take(machine).unwrap();
    assert_eq!(machine.pc(), PLACE + 4, "no access to {addr:#x}");
    machine.set_pc(pc);
    step
}

fn store(machine: &mut Machine, addr: u64, value: u32) -> Step {
    execute(machine, STORE, addr, value)
}

/// Asks for a sector to be read into [`BUFFER`], or written from there. `count` is
/// the number of the request, from 1. What remains is to notify the disk.
fn ask(machine: &mut Machine, count: u16, sector: u64, writes: bool) {
    let mut put = |addr: u64, bytes: &[u8]| assert!(machine.write(addr, bytes));
    put(HEADER, &u64::from(writes).to_le_bytes());
    put(HEADER + 8, &sector.to_le_bytes());
    let data = if writes { 1 } else { 3 };
    let parts: [(u64, u32, u16); 3] = [(HEADER, 16, 1), (BUFFER, 512, data), (STATUS, 1, 2)];
    for (i, (addr, len, flags)) in (0..).zip(parts) {
        let entry = TABLE + 16 * u64::from(i);
        put(entry, &addr.to_le_bytes());
        put(entry + 8, &len.to_le_bytes());
        put(entry + 12, &flags.to_le_bytes());
        put(entry + 14, &(i + 1u16).to_le_bytes());
    }
    put(AVAILABLE + 2, &count.to_le_bytes());
}

fn notify(machine: &mut Machine) -> Step {
    let step = store(machine, DISK + 0x50, 0);
    let mut status = [0xff];
    assert!(machine.read(STATUS, &mut status));
    assert_eq!(status, [0]);
    step
}

#[test]
fn a_disk_asks_for_an_interrupt() {
    let mut machine = machine();
    let pending = |machine: &mut Machine| {
        execute(machine, LOAD, GICD_ISPENDR1, 0);
        machine.register(0)
    };
    assert_eq!(pending(&mut machine), 0);
    ask(&mut machine, 1, 0, false);
    let step = notify(&mut machine);
    assert_eq!(step.disk.len(), 1);
    assert_eq!(pending(&mut machine), 1 << 16);
    store(&mut machine, DISK + 0x64, 1);
    assert_eq!(pending(&mut machine), 0);
}

/// All in one run, so that nothing but the disk tells that they are others now.
#[test]
fn a_disk_can_replace_instructions_that_were_executed() {
    const RET: u32 = 0xd65f_03c0;
    let image = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
    let mut machine = machine();
    ask(&mut machine, 1, 2, false);
    // bl BUFFER; str w0, [x1]; bl BUFFER; b .
    assert!(machine.write(CODE, &image(&[0x9400_0400, STORE, 0x9400_03fe, LOOP])));
    assert!(machine.write(BUFFER, &image(&[ADD_1; 128])));
    assert!(machine.write(BUFFER + 512, &image(&[RET])));
    machine.set_register(0, 0);
    machine.set_register(1, DISK + 0x50);
    machine.set_pc(CODE);
    assert_eq!(machine.run(300), Stop::Limit);
    assert_eq!(machine.pc(), CODE + 12);
    assert_eq!(machine.register(4), 128 + 2 * 128);
}

#[test]
fn a_disk_ends_the_mark_of_an_exclusive_load() {
    // Whether the mark is where the disk writes.
    for (addr, failure) in [(BUFFER, 1), (BUFFER + 0x400, 0)] {
        let mut machine = machine();
        ask(&mut machine, 1, 0, false);
        let program = [LDXR, STORE, STXR];
        let program: Vec<u8> = program.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        assert!(machine.write(CODE, &program));
        machine.set_pc(CODE);
        machine.set_register(1, DISK + 0x50);
        machine.set_register(2, addr);
        assert_eq!(machine.run(3), Stop::Limit);
        assert_eq!(machine.pc(), CODE + 12);
        assert_eq!(machine.register(3), failure, "{addr:#x}");

        // The same if another core asks for the transfer.
        let mut machine = with_harts(2);
        ask(&mut machine, 1, 0, false);
        let program = [LDXR, STXR, STORE, LOOP];
        let program: Vec<u8> = program.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        assert!(machine.write(CODE, &program));
        machine.set_pc_of(0, CODE);
        machine.set_register_of(0, 2, addr);
        machine.set_pc_of(1, CODE + 8);
        machine.set_register_of(1, 1, DISK + 0x50);
        let turns = Turns {
            mean: 1,
            seed: None,
        };
        assert!(machine.send(Input::Turns(turns)));
        assert!(machine.send(Input::Turn { hart: 0, steps: 1 }));
        assert_eq!(machine.run(3), Stop::Limit);
        assert_eq!(machine.pc_of(0), CODE + 8);
        assert_eq!(machine.register_of(0, 3), failure, "{addr:#x}");
    }
}

#[test]
fn a_place_on_the_disk_has_a_past_and_futures() {
    let mut machine = machine();
    // The program notifies the disk by itself, and then goes round.
    let program: Vec<u8> = [STORE, LOOP]
        .iter()
        .flat_map(|raw| raw.to_le_bytes())
        .collect();
    assert!(machine.write(CODE, &program));
    machine.set_register(0, 0);
    machine.set_register(1, DISK + 0x50);
    ask(&mut machine, 1, 3, true);
    machine.set_pc(CODE);
    let start = machine.position();
    let mut run = Execution::new(machine);
    // Long enough for snapshots, between which the disk stays as it is.
    assert_eq!(run.run(5_000_000), Stop::Limit);
    let end = run.position();
    let last_write = |sector: u64| {
        let sought = Sought::Disk {
            offset: 512 * sector,
            len: 512,
        };
        let mut search = run.recording().search(sought, 0..end);
        loop {
            if let Some(found) = search.run(1 << 20) {
                break found;
            }
        }
    };
    assert_eq!((last_write(3), last_write(4)), (Some(start), None));

    let sector = |machine: &Machine| {
        let mut devices = machine.devices();
        let disk = devices.find_map(|(_, device)| match device {
            Device::Disk(disk) => Some(disk.clone()),
            _ => None,
        });
        let mut bytes = [0; 4];
        disk.unwrap().read(3 * 512, &mut bytes);
        u32::from_le_bytes(bytes)
    };
    let before = run.recording().at(start).unwrap();
    assert_eq!((sector(&before), sector(run.machine())), (ADD_1, 0));
    // A copy writes to its own.
    let now = run.recording().at(end).unwrap();
    let mut other = before.clone();
    assert!(other.write(BUFFER, &STORE.to_le_bytes()));
    assert_eq!(other.run(1), Stop::Limit);
    assert_eq!([&before, &now, &other].map(sector), [ADD_1, 0, STORE]);
}
