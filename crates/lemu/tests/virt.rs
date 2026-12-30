//! The machine for operating systems: devices, hart and memory together.

use lemu::{
    Computer, DiskTransfer, Edit, Event, Execution, Location, Observer, Program, Sought, Step,
    Stop, Trap, Wait, WrittenBy,
    history::{Trace, Via},
    riscv::{
        Config, Device, Ebreak, Input, Machine, RAM_BASE, Turns, Xlen, csr_number, device::Disk,
    },
};

const PLIC: u64 = 0xc00_0000;
const UART: u64 = 0x1000_0000;
const DISK: u64 = 0x1000_1000;

const EBREAK: u32 = 0x0010_0073;
const WFI: u32 = 0x1050_0073;

// Registers that hold addresses.
const A0: u8 = 10;
const A1: u8 = 11;
const A2: u8 = 12;

/// Sixteen sectors, each filled with its number.
fn image() -> Vec<u8> {
    (0..16 * 512).map(|at| (at / 512) as u8).collect()
}

/// A machine with these instructions at the start of RAM. EBREAK ends the run.
fn machine(program: &[u32]) -> Machine {
    machine_with(program, Config::virt())
}

fn machine_with(program: &[u32], config: Config) -> Machine {
    let mut config = Config {
        ebreak: Ebreak::Halt,
        ..config
    };
    assert!(config.insert_disk(&image()));
    let mut machine = Machine::new(config).unwrap();
    let bytes: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &bytes));
    machine
}

fn set_csr(machine: &mut Machine, name: &str, value: u64) {
    assert!(machine.set_control(csr_number(name).unwrap(), value));
}

/// Stores a word with one instruction, `sw a1, 0(a0)`, as a driver would.
fn store(run: &mut Execution<Machine>, addr: u64, value: u64) {
    const STORE: u64 = RAM_BASE + 0x800;
    let hart = run.machine().hart();
    for edit in [
        Edit::Memory {
            addr: STORE,
            bytes: 0x00b5_2023u32.to_le_bytes().into(),
        },
        Edit::Register {
            hart,
            index: A0,
            value: addr,
        },
        Edit::Register {
            hart,
            index: A1,
            value,
        },
        Edit::Pc { hart, value: STORE },
    ] {
        run.edit(edit).unwrap();
    }
    assert_eq!(run.run(1), Stop::Limit);
    assert_eq!(run.machine().pc(), STORE + 4, "no store to {addr:#x}");
}

fn write(run: &mut Execution<Machine>, addr: u64, bytes: &[u8]) {
    let bytes = bytes.into();
    run.edit(Edit::Memory { addr, bytes }).unwrap();
}

const TABLE: u64 = RAM_BASE + 0x1000;
const AVAILABLE: u64 = RAM_BASE + 0x2000;
const USED: u64 = RAM_BASE + 0x3000;
const HEADER: u64 = RAM_BASE + 0x4000;
const STATUS: u64 = RAM_BASE + 0x4100;

/// Prepares the disk as a driver does.
fn start_disk(run: &mut Execution<Machine>) {
    for (offset, value) in [
        (0x70, 0),
        (0x70, 3),
        (0x70, 11),
        (0x38, 8),
        (0x80, TABLE),
        (0x90, AVAILABLE),
        (0xa0, USED),
        (0x44, 1),
        (0x70, 15),
    ] {
        store(run, DISK + offset, value & 0xffff_ffff);
    }
}

/// Reads a sector into memory, or writes one from there. `count` is the number
/// of this request, from 1.
fn transfer(run: &mut Execution<Machine>, count: u16, sector: u64, addr: u64, writes: bool) {
    let header = [u64::from(writes), sector];
    let header: Vec<u8> = header.iter().flat_map(|n| n.to_le_bytes()).collect();
    write(run, HEADER, &header);
    let data = if writes { 1 } else { 3 };
    for (i, (addr, len, flags)) in [(HEADER, 16, 1), (addr, 512, data), (STATUS, 1, 2)]
        .into_iter()
        .enumerate()
    {
        let mut entry = addr.to_le_bytes().to_vec();
        entry.extend(u32::to_le_bytes(len));
        entry.extend(u16::to_le_bytes(flags));
        entry.extend(u16::to_le_bytes(i as u16 + 1));
        write(run, TABLE + 16 * i as u64, &entry);
    }
    write(run, STATUS, &[0xff]);
    write(run, AVAILABLE + 2, &count.to_le_bytes());
    store(run, DISK + 0x50, 0);
    let mut status = [0];
    assert!(run.machine().read(STATUS, &mut status));
    assert_eq!(status, [0]);
}

fn disk(machine: &Machine) -> &Disk {
    let mut devices = machine.devices();
    let disk = devices.find_map(|(_, device)| match device {
        Device::Disk(disk) => Some(disk),
        _ => None,
    });
    disk.unwrap()
}

fn byte(machine: &Machine, sector: u64) -> u8 {
    let mut byte = [0];
    assert!(disk(machine).read(512 * sector, &mut byte));
    byte[0]
}

#[test]
fn a_character_wakes_supervisor_mode_through_the_controller() {
    const HANDLER: u64 = RAM_BASE + 0x100;
    let mut machine = machine(&[WFI, WFI, WFI]);
    let handler: Vec<u8> = [
        0x0046_2403u32, // lw s0, 4(a2)
        0x0005_c483,    // lbu s1, 0(a1)
        0x0086_2223,    // sw s0, 4(a2)
        0x1440_2973,    // csrr s2, sip
        EBREAK,
    ]
    .iter()
    .flat_map(|i| i.to_le_bytes())
    .collect();
    assert!(machine.write(HANDLER, &handler));
    let external = 1 << 9;
    for (name, value) in [
        ("mideleg", external),
        ("mie", external),
        ("stvec", HANDLER),
        ("mstatus", 1 << 1),
        // All memory is open to supervisor mode.
        ("pmpaddr0", u64::MAX >> 10),
        ("pmpcfg0", 0xf),
    ] {
        set_csr(&mut machine, name, value);
    }

    let mut run = Execution::new(machine);
    store(&mut run, PLIC + 40, 1);
    store(&mut run, PLIC + 0x2080, 1 << 10);
    // The serial line has registers of one byte: sb a1, 0(a0)
    write(&mut run, RAM_BASE + 0x900, &0x00b5_0023u32.to_le_bytes());
    run.edit(Edit::Register {
        hart: 0,
        index: A0,
        value: UART + 1,
    })
    .unwrap();
    run.edit(Edit::Register {
        hart: 0,
        index: A1,
        value: 1,
    })
    .unwrap();
    run.edit(Edit::Pc {
        hart: 0,
        value: RAM_BASE + 0x900,
    })
    .unwrap();
    assert_eq!(run.run(1), Stop::Limit);
    run.edit(Edit::Register {
        hart: 0,
        index: A1,
        value: UART,
    })
    .unwrap();
    run.edit(Edit::Register {
        hart: 0,
        index: A2,
        value: PLIC + 0x20_1000,
    })
    .unwrap();

    let mut machine = run.machine().clone();
    machine.set_pc(RAM_BASE);
    assert!(machine.set_privilege(1));
    assert_eq!(machine.run(100), Stop::Waiting(Wait::Interrupt));
    let asleep = machine.clone();

    #[derive(Default)]
    struct Traps(Vec<Trap>);
    impl Observer<Machine> for Traps {
        fn trap(&mut self, trap: Trap, _: u64) {
            self.0.push(trap);
        }
    }
    let mut traps = Traps::default();
    assert!(machine.send(Input::Serial(b'x')));
    assert!(matches!(machine.run_with(100, &mut traps), Stop::Halted(_)));
    let [trap] = traps.0[..] else {
        panic!("{:?}", traps.0);
    };
    assert_eq!((trap.interrupt, trap.cause), (true, 9));
    let handled = [8, 9, 18].map(|index| machine.register(index));
    assert_eq!(handled, [10, u64::from(b'x'), 0]);
    assert_eq!(machine.privilege(), 1);

    // Without the character it still sleeps.
    let mut other = asleep;
    assert_eq!(other.run(100), Stop::Waiting(Wait::Interrupt));
}

#[test]
fn futures_have_disks_of_their_own_and_share_what_is_equal() {
    let mut run = Execution::new(machine(&[EBREAK]));
    start_disk(&mut run);
    transfer(&mut run, 1, 3, RAM_BASE + 0x5000, false);
    let mut read = [0; 512];
    assert!(run.machine().read(RAM_BASE + 0x5000, &mut read));
    assert_eq!(read, [3; 512]);

    let mut fork = run.fork_at(run.position()).unwrap();
    let common = fork.snapshot();
    write(&mut fork, RAM_BASE + 0x5000, &[99; 512]);
    transfer(&mut fork, 2, 5, RAM_BASE + 0x5000, true);
    assert_eq!(byte(run.machine(), 5), 5);
    assert_eq!(byte(fork.machine(), 5), 99);
    assert!(run.machine() != fork.machine());
    let own = fork.snapshot().unshared(&common);
    assert!(own < 100_000, "{own} bytes for a few pages");

    // The same events give the same machine, with the same disk.
    let events = fork.recording().events().to_vec();
    assert!(events.iter().all(|(_, e)| matches!(e, Event::Edit(_))));
    let again = Execution::repeat(machine(&[EBREAK]), events, fork.position()).unwrap();
    assert!(again.machine() == fork.machine());
    // And the past has the disk it had.
    let past = fork.recording().at(run.position()).unwrap();
    assert_eq!(byte(&past, 5), 5);
}

#[test]
fn a_word_from_the_disk_is_traced_to_the_request() {
    const BUFFER: u64 = RAM_BASE + 0x5000;
    let mut run = Execution::new(machine(&[EBREAK]));
    start_disk(&mut run);
    transfer(&mut run, 1, 3, BUFFER, false);
    let end = run.position();
    // lw a2, 0(a0)
    write(&mut run, RAM_BASE + 0x900, &0x0005_2603u32.to_le_bytes());
    run.edit(Edit::Register {
        hart: 0,
        index: A0,
        value: BUFFER + 8,
    })
    .unwrap();
    run.edit(Edit::Pc {
        hart: 0,
        value: RAM_BASE + 0x900,
    })
    .unwrap();
    assert_eq!(run.run(1), Stop::Limit);
    assert_eq!(run.machine().register(A2), 0x0303_0303);

    // The step that notified the disk was the last one before.
    let request = Some(WrittenBy::Step(end - 1));
    for (addr, size) in [(BUFFER, 4), (BUFFER + 510, 2), (STATUS, 1), (USED + 2, 2)] {
        let word = Location::Memory { addr, size };
        assert_eq!(run.recording().last_write(word, end), request, "{addr:#x}");
    }
    let beyond = Location::Memory {
        addr: BUFFER + 512,
        size: 4,
    };
    assert_ne!(run.recording().last_write(beyond, end), request);

    let trace = Trace::new(run.recording(), 0..run.position(), Default::default()).unwrap();
    let hops = trace.origin(Location::Register { hart: 0, index: A2 }, run.position());
    let last = hops.last().unwrap();
    assert_eq!((last.step, &last.via), (Some(end - 1), &Via::Device));
}

#[test]
fn a_place_on_the_disk_is_traced_to_the_request_that_wrote_it() {
    const BUFFER: u64 = RAM_BASE + 0x5000;
    let mut run = Execution::new(machine(&[EBREAK]));
    start_disk(&mut run);
    let mut writes = vec![];
    for (count, sector, to_disk) in [
        (1, 3, true),
        (2, 5, true),
        (3, 3, false),
        (4, 3, true),
        (5, 5, false),
        (6, 9, true),
    ] {
        transfer(&mut run, count, sector, BUFFER, to_disk);
        let step = run.position() - 1;
        if to_disk {
            writes.push((step, sector));
        }
        let mut machine = run.recording().at(step).unwrap();
        let moved = DiskTransfer {
            offset: 512 * sector,
            addr: BUFFER,
            len: 512,
            to_disk,
        };
        assert_eq!(Step::take(&mut machine).unwrap().disk, [moved]);
    }
    let end = run.position();
    let trace = Trace::new(run.recording(), 0..end, Default::default()).unwrap();
    assert_eq!(trace.step(writes[0].0).unwrap().disk.len(), 1);
    assert_eq!(trace.step(0).unwrap().disk, []);

    let last_write = |run: &Execution<Machine>, before, offset, len, part| {
        let sought = Sought::Disk { offset, len };
        let mut search = run.recording().search(sought, 0..before);
        loop {
            if let Some(found) = search.run(part) {
                break found;
            }
        }
    };
    for before in 0..=end {
        for (offset, len) in [(1536, 4), (3071, 1), (2048, 512), (4604, 8)] {
            let sectors = offset / 512..=(offset + len - 1) / 512;
            let expected = writes
                .iter()
                .rfind(|write| write.0 < before && sectors.contains(&write.1));
            let found = last_write(&run, before, offset, len, 3);
            assert_eq!(found, expected.map(|write| write.0), "{offset} {before}");
        }
    }

    // With snapshots in between, some stretches cannot have it.
    let sleep = |run: &mut Execution<Machine>| {
        write(run, RAM_BASE + 0x900, &0x0000_006fu32.to_le_bytes()); // j .
        run.edit(Edit::Pc {
            hart: 0,
            value: RAM_BASE + 0x900,
        })
        .unwrap();
        assert_eq!(run.run(5_000_000), Stop::Limit);
    };
    sleep(&mut run);
    transfer(&mut run, 7, 11, BUFFER, true);
    let late = run.position() - 1;
    sleep(&mut run);
    let end = run.position();
    for (sector, expected) in [(11, Some(late)), (3, Some(writes[2].0)), (12, None)] {
        assert_eq!(last_write(&run, end, 512 * sector, 512, 1 << 20), expected);
    }
}

#[test]
fn a_place_on_the_disk_is_found_whichever_hart_wrote_it() {
    const BUFFER: u64 = RAM_BASE + 0x5000;
    let config = Config {
        harts: 2,
        turns: Turns {
            mean: 1 << 30,
            seed: None,
        },
        ..Config::virt()
    };
    let mut run = Execution::new(machine_with(&[], config));
    start_disk(&mut run);
    let mut writes = vec![];
    for (count, sector) in (1..).zip([3, 5, 3, 7, 5, 9, 3]) {
        let hart = (count / 2 % 2) as u8;
        let steps = 1 << 30;
        assert!(run.send(Input::Turn { hart, steps }));
        // Every third request reads.
        transfer(&mut run, count, sector, BUFFER, count % 3 != 0);
        let step = run.position() - 1;
        assert_eq!(run.recording().at(step).unwrap().hart(), hart);
        if count % 3 != 0 {
            writes.push((step, sector));
        }
    }
    for before in 0..=run.position() {
        for sector in [3, 5, 7, 9, 11] {
            let offset = 512 * sector + 8;
            let mut search = run
                .recording()
                .search(Sought::Disk { offset, len: 4 }, 0..before);
            let found = std::iter::repeat_with(|| search.run(3)).flatten().next();
            let mut done = writes.iter();
            let expected = done.rfind(|write| write.0 < before && write.1 == sector);
            assert_eq!(found, Some(expected.map(|write| write.0)));
        }
    }
}

#[test]
fn requests_that_ask_for_more_requests_do_not_hold_up_a_step() {
    // Every sector is laid over the available ring and the header, and thereby
    // makes the next request, for the next sector.
    const MANY: u16 = 1000;
    let mut image = vec![];
    for sector in 0..MANY {
        let mut bytes = vec![0; 512];
        bytes[2..4].copy_from_slice(&(sector + 2).to_le_bytes());
        bytes[0x108..0x110].copy_from_slice(&(u64::from(sector) + 1).to_le_bytes());
        image.extend(bytes);
    }
    let mut config = Config::virt();
    assert!(config.insert_disk(&image));
    let mut run = Execution::new(Machine::new(config).unwrap());
    start_disk(&mut run);
    for (i, (addr, len, flags)) in [
        (AVAILABLE + 0x100, 16u32, 1u16),
        (AVAILABLE, 512, 3),
        (STATUS, 1, 2),
    ]
    .into_iter()
    .enumerate()
    {
        let mut entry = addr.to_le_bytes().to_vec();
        entry.extend(len.to_le_bytes());
        entry.extend(flags.to_le_bytes());
        entry.extend((i as u16 + 1).to_le_bytes());
        write(&mut run, TABLE + 16 * i as u64, &entry);
    }
    write(&mut run, AVAILABLE + 2, &[1, 0]);
    store(&mut run, DISK + 0x50, 0);
    let mut served = [0; 2];
    assert!(run.machine().read(USED + 2, &mut served));
    assert_eq!(u16::from_le_bytes(served), 256);
}

#[test]
fn a_disk_ends_the_reservation_of_a_hart_that_waits() {
    const DATA: u64 = RAM_BASE + 0x4000;
    let config = Config {
        harts: 2,
        turns: Turns {
            mean: 1 << 30,
            seed: None,
        },
        ..Config::virt()
    };
    // lr.w t0, (a0); sc.w t1, zero, (a0)
    let machine = machine_with(&[0x1005_22af, 0x1805_232f], config);
    let mut run = Execution::new(machine);
    start_disk(&mut run);
    run.edit(Edit::Register {
        hart: 1,
        index: A0,
        value: DATA,
    })
    .unwrap();
    for (transfers, failed) in [(false, 0), (true, 1)] {
        let mut run = run.clone();
        for (steps, hart) in [(1, 1), (1 << 30, 0)] {
            assert!(run.send(Input::Turn { hart, steps }));
            if hart == 1 {
                assert_eq!(run.run(1), Stop::Limit);
            }
        }
        if transfers {
            transfer(&mut run, 1, 3, DATA, false);
        }
        assert!(run.send(Input::Turn { hart: 1, steps: 1 }));
        assert_eq!(run.run(1), Stop::Limit);
        assert_eq!(run.machine().register_of(1, 6), failed);
    }
}

#[test]
fn a_disk_can_replace_instructions_that_were_executed() {
    // Its first sectors hold programs that end with different codes.
    let mut config = Config {
        ebreak: Ebreak::Halt,
        ..Config::virt()
    };
    let mut image = vec![];
    for code in [1, 2] {
        image.extend((code << 20 | 0x513u32).to_le_bytes()); // li a0, code
        image.extend(EBREAK.to_le_bytes());
        image.resize(512 * code as usize, 0);
    }
    assert!(config.insert_disk(&image));
    let mut run = Execution::new(Machine::new(config).unwrap());
    start_disk(&mut run);
    const CODE: u64 = RAM_BASE + 0x6000;
    for (count, code) in [(1, 1), (2, 2), (3, 1)] {
        transfer(&mut run, count, code - 1, CODE, false);
        run.edit(Edit::Pc {
            hart: 0,
            value: CODE,
        })
        .unwrap();
        assert_eq!(run.run(10), Stop::Halted(code));
    }
}

#[test]
fn firmware_can_read_the_finisher_before_it_ends_the_run() {
    for (value, code) in [(0x5555, 0), (7 << 16 | 0x3333, 7)] {
        let mut machine = machine(&[
            0x0005_2583, // lw a1, 0(a0)
            0x00c5_e5b3, // or a1, a1, a2
            0x00b5_2023, // sw a1, 0(a0)
        ]);
        machine.set_register(A0, 0x10_0000);
        machine.set_register(A1, 1);
        machine.set_register(A2, value);
        assert_eq!(machine.run(10), Stop::Halted(code));
    }
}

#[test]
fn a_program_finds_the_devicetree() {
    for xlen in [Xlen::Rv32, Xlen::Rv64] {
        let config = Config {
            xlen,
            ..Config::virt()
        };
        let machine = Machine::new(config).unwrap();
        let addr = machine.register(A1);
        assert_eq!(addr, 0x87e0_0000);
        let mut magic = [0; 4];
        assert!(machine.read(addr, &mut magic));
        assert_eq!(magic, [0xd0, 0x0d, 0xfe, 0xed]);
    }
    let small = Config {
        ram: vec![(RAM_BASE, 1 << 20)],
        ..Config::virt()
    };
    assert!(Machine::new(small).err().unwrap().contains("devicetree"));
    // Nothing is overwritten without a word.
    let large = Program::flat("large", &vec![1; 127 << 20], RAM_BASE).unwrap();
    let error = large.machine_with(Config::virt()).err().unwrap();
    assert!(error.contains("devicetree"), "{error}");
    assert!(large.machine_with(Config::default()).is_ok());
}

#[test]
fn a_controller_has_only_the_sources_it_can_have() {
    use lemu::riscv::device::Plic;
    for (source, exists) in [(0, false), (1, true), (95, true), (96, false)] {
        let plic = Device::Plic(Plic::new(vec![(source, UART)]));
        let config = Config {
            devices: vec![(PLIC, 0x60_0000, plic)],
            ..Config::default()
        };
        assert_eq!(Machine::new(config).is_ok(), exists, "{source}");
    }
}
