//! What the past says about a program that translates its addresses.

use lemu::{
    AccessKind, Accesses, Breakpoints, Computer, Config, Edit, Execution, Location, Machine,
    Program, Stop, Trace, Via, Watch, WrittenBy,
    riscv::{Ebreak, RAM_BASE, Xlen},
};

/// A register of the only hart.
fn register(index: u8) -> Location {
    Location::Register { hart: 0, index }
}

const ROOT: u64 = 0x8010_0000;
const MIDDLE: u64 = 0x8010_1000;
const LEAVES: u64 = 0x8010_2000;
/// Two pages that follow each other for the program, but not in memory.
const FIRST: (u64, u64) = (0x5000, 0x8020_3000);
const SECOND: (u64, u64) = (0x6000, 0x8020_1000);

const S0: u32 = 8;
const S1: u32 = 9;
const S2: u32 = 18;

fn ld(rd: u32, offset: i32, base: u32) -> u32 {
    (offset as u32) << 20 | base << 15 | 3 << 12 | rd << 7 | 0x03
}

/// Starts in supervisor mode with the second instruction. RAM is mapped to its
/// own addresses, and the two pages a second time.
fn run() -> Execution<Machine> {
    let code = [
        0x3020_0073,                          // mret
        11 << 20 | S0 << 15 | 3 << 12 | 0x23, // sd a1, 0(s0)
        ld(12, 0, S0),
        ld(13, -4, S1),
        ld(14, 0, S2),
        0x0010_0073, // ebreak
    ];
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let program = Program::load("test", &image).unwrap();
    let config = Config {
        xlen: Xlen::Rv64,
        ebreak: Ebreak::Halt,
        supervisor: true,
        ..Config::default()
    };
    let mut machine = program.machine_with(config).unwrap();
    let mut entry = |addr: u64, to: u64, flags: u64| {
        assert!(machine.write(addr, &(to >> 12 << 10 | flags).to_le_bytes()));
    };
    entry(ROOT, MIDDLE, 1);
    entry(ROOT + 2 * 8, RAM_BASE, 0xcf); // all rights, already marked
    entry(MIDDLE, LEAVES, 1);
    entry(LEAVES + 5 * 8, FIRST.1, 7); // readable and writable
    entry(LEAVES + 6 * 8, SECOND.1, 7);
    for (control, value) in [
        (0x180, 8 << 60 | ROOT >> 12),
        (0x341, RAM_BASE + 4), // mepc
        (0x300, 1 << 11),      // back to supervisor mode
    ] {
        assert!(machine.set_control(control, value));
    }
    machine.set_register(S0 as u8, FIRST.0);
    machine.set_register(S1 as u8, SECOND.0);
    machine.set_register(S2 as u8, FIRST.1);
    machine.set_register(11, 0x1122_3344_5566_7788);
    let mut run = Execution::new(machine);
    assert!(matches!(run.run(100), Stop::Halted(_)));
    assert_eq!(run.position(), 6);
    run
}

fn word(addr: u64) -> Location {
    Location::Memory { addr, size: 8 }
}

#[test]
fn page_tables_are_written_by_the_step_that_marks_them() {
    let run = run();
    let trace = Trace::new(run.recording(), 0..6, Default::default()).unwrap();
    for (entry, step, marks) in [(5, 1, 0xc0), (6, 3, 0x40)] {
        let place = word(LEAVES + entry * 8);
        assert_eq!(
            run.recording().last_write(place, 6),
            Some(WrittenBy::Step(step))
        );
        assert_eq!(trace.last_write(place, 6), Some(WrittenBy::Step(step)));
        assert_eq!(trace.writes(place), [step]);
        assert_eq!(
            trace.value(place, step),
            Some(trace.value(place, 6).unwrap() - marks)
        );
        let origin = trace.origin(place, 6);
        assert_eq!((origin.len(), &origin[0].via), (1, &Via::Machine));
    }
    assert_eq!(
        trace.last_write(word(LEAVES + 7 * 8), 6),
        Some(WrittenBy::Initial)
    );
}

#[test]
fn a_value_is_followed_through_both_of_its_addresses() {
    let run = run();
    let trace = Trace::new(run.recording(), 0..6, Default::default()).unwrap();
    // Read by its own address, stored by the other one.
    let places: Vec<_> = trace
        .origin(register(14), 6)
        .into_iter()
        .map(|hop| (hop.location, hop.via))
        .collect();
    let expected = [
        (register(14), Via::Copy),
        (word(FIRST.1), Via::Copy),
        (register(11), Via::Initial),
    ];
    assert_eq!(places, expected);
    let store = trace.step(1).unwrap();
    let kinds: Vec<_> = store
        .accesses
        .iter()
        .map(|a| (a.kind, a.addr, a.virt))
        .collect();
    assert_eq!(kinds[0].0, AccessKind::PageTable);
    assert_eq!(kinds[1], (AccessKind::Store, FIRST.1, FIRST.0));

    // The parts of a value that crosses pages are where memory has them.
    let half = |addr| Location::Memory { addr, size: 4 };
    let origin = trace.origin(register(13), 6);
    let Via::Computed { at: 3, sources } = &origin[0].via else {
        panic!("{origin:?}");
    };
    let places: Vec<_> = sources.iter().map(|s| s.0).collect();
    assert_eq!(places, [half(FIRST.1 + 0xffc), half(SECOND.1)]);
}

#[test]
fn a_watch_sees_every_way_to_its_place() {
    let run = run();
    let watch = |addr| Breakpoints {
        watches: vec![Watch {
            addr,
            size: 8,
            accesses: Accesses::Writes,
        }],
        ..Breakpoints::default()
    };
    let translated = run.recording().at(1).unwrap().translate(FIRST.0);
    assert_eq!(translated, Some(FIRST.1));
    for (addr, kind) in [
        (FIRST.1, AccessKind::Store),
        (LEAVES + 5 * 8, AccessKind::PageTable),
    ] {
        let next = run.recording().next_hit(0, &watch(addr)).unwrap();
        assert_eq!((next.step, next.access.unwrap().kind), (1, kind));
        assert_eq!(run.recording().last_hit(6, &watch(addr)), Some(next));
    }
}

#[test]
fn a_control_register_is_written_under_each_of_its_names() {
    let (mstatus, sstatus) = (
        Location::Control {
            hart: 0,
            index: 0x300,
        },
        Location::Control {
            hart: 0,
            index: 0x100,
        },
    );
    let code: [u32; 5] = [
        0x3002_9073, // csrw mstatus, t0
        0x1003_1073, // csrw sstatus, t1
        0x1003_1073, // csrw sstatus, t1
        0x1000_2573, // csrr a0, sstatus
        0x0010_0073, // ebreak
    ];
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let config = Config {
        ebreak: Ebreak::Halt,
        supervisor: true,
        ..Config::default()
    };
    let program = Program::load("test", &image).unwrap();
    let mut run = Execution::new(program.machine_with(config).unwrap());
    run.run(2);
    run.edit(Edit::Control {
        hart: 0,
        index: 0x100,
        value: 2,
    })
    .unwrap();
    let edited = run.position();
    run.run(100);
    let trace = Trace::new(run.recording(), 0..run.position(), Default::default()).unwrap();
    for (at, expected) in [
        (0, WrittenBy::Initial),
        (1, WrittenBy::Step(0)),
        (edited, WrittenBy::Edit(edited)),
        (edited + 1, WrittenBy::Step(2)),
    ] {
        for place in [mstatus, sstatus] {
            assert_eq!(run.recording().last_write(place, at), Some(expected));
            assert_eq!(trace.last_write(place, at), Some(expected));
        }
    }
    assert_eq!(trace.writes(mstatus), trace.writes(sstatus));

    let (t0, t1) = (register(5), register(6));
    let via = |place, at| trace.origin(place, at)[0].via.clone();
    assert_eq!((via(mstatus, 1), via(sstatus, 3)), (Via::Copy, Via::Copy));
    // One name stands for more than what was written by the other.
    for (place, at, from) in [(sstatus, 1, t0), (mstatus, 3, t1)] {
        let Via::Computed { sources, .. } = via(place, at) else {
            panic!("{:?}", via(place, at));
        };
        let places: Vec<_> = sources.iter().map(|s| s.0).collect();
        assert_eq!(places, [from, mstatus]);
    }
}

/// What is allowed follows `mstatus` at once, whatever the machine remembers.
#[test]
fn every_change_of_mstatus_counts_for_the_next_access() {
    // csrw mstatus, a1; ld a0, 0(s0); csrw mstatus, a2; and a load or a store
    let load = [0x3005_9073, ld(10, 0, S0), 0x3006_1073, ld(10, 0, S0)];
    let store = [load[0], 0x00a4_3023, load[2], 0x00a4_3023]; // sd a0, 0(s0)
    let config = Config {
        xlen: Xlen::Rv64,
        supervisor: true,
        ..Config::default()
    };
    let mut machine = Machine::new(config).unwrap();
    let mut put = |addr: u64, value: u64| assert!(machine.write(addr, &value.to_le_bytes()));
    let leaf = |to: u64, flags: u64| to >> 12 << 10 | flags;
    put(ROOT, leaf(MIDDLE, 1));
    put(ROOT + 2 * 8, leaf(RAM_BASE, 0xcf));
    put(MIDDLE, leaf(LEAVES, 1));
    // For the supervisor, for a user, and only to be executed; all marked.
    let pages = [0xc7, 0xd7, 0xc9];
    for (at, flags) in (5..).zip(pages) {
        put(LEAVES + at * 8, leaf(FIRST.1 + 0x1000 * at, flags));
        put(FIRST.1 + 0x1000 * at, at);
    }
    for (at, code) in (0..).zip([load, store].concat()) {
        assert!(machine.write(RAM_BASE + 4 * at, &code.to_le_bytes()));
    }
    assert!(machine.set_control(0x180, 8 << 60 | ROOT >> 12));

    // MPRV, SUM and MXR, each with every level to go back to, and with
    // interrupts on and off.
    let mut values = vec![];
    for bits in 0..16 {
        for level in [0, 1, 3] {
            values.push((bits & 7) << 17 | level << 11 | bits >> 3 << 1);
        }
    }
    let (mut allowed, mut refused) = (0, 0);
    // RAM by its own address, too, which is the same with and without MPRV.
    let places = [0x5000, 0x6000, 0x7000, FIRST.1 + 0x5000];
    for (program, addr) in (0..2).flat_map(|program| places.map(|addr| (program, addr))) {
        for (&before, &after) in values
            .iter()
            .flat_map(|v| values.iter().map(move |w| (v, w)))
        {
            machine.set_pc(RAM_BASE + 16 * program);
            assert!(machine.set_privilege(3));
            machine.set_register(S0 as u8, addr);
            machine.set_register(11, before);
            machine.set_register(12, after);
            machine.set_register(10, 7);
            // Only what was allowed is remembered.
            machine.run(2);
            if machine.pc() != RAM_BASE + 16 * program + 8 {
                continue;
            }
            machine.run(1);
            let mut fresh = machine.clone();
            machine.run(1);
            fresh.run(1);
            assert!(machine == fresh, "{addr:#x}: {before:#x}, then {after:#x}");
            let went_on = machine.pc() == RAM_BASE + 16 * program + 16;
            *if went_on { &mut allowed } else { &mut refused } += 1;
        }
    }
    assert!(allowed > 1000 && refused > 1000, "{allowed} {refused}");
}
