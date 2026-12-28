//! Which names count where programs share addresses.

use lemu::{
    Computer, Config, Machine, Program, Symbols,
    riscv::{RAM_BASE, Xlen},
};

/// Linked for the start of RAM, with less than a page of code.
const MONITOR: &[u8] = include_bytes!("../../../studio/demo/monitor.elf");
const PAGE: u64 = 4096;
/// Where processes have the start of the program, so that its code is in two
/// pages.
const START: u64 = 0x1_0f00;
const OFFSET: u64 = START.wrapping_sub(RAM_BASE);

const USER: u64 = 0xdf;
const SYSTEM: u64 = 0xcf;
const ACCESSED: u64 = 1 << 6;

/// Page tables of Sv32 that map single pages.
fn space(machine: &mut Machine, tables: u64, pages: &[(u64, u64, u64)]) -> u64 {
    let mut entry = |addr: u64, to: u64, flags: u64| {
        let entry = (to >> 12 << 10 | flags) as u32;
        assert!(machine.write(addr, &entry.to_le_bytes()));
    };
    for &(virt, phys, flags) in pages {
        let table = tables + PAGE * (1 + (virt >> 22) % 4);
        entry(tables + (virt >> 22) * 4, table, 1);
        entry(table + (virt >> 12 & 0x3ff) * 4, phys, flags);
    }
    1 << 31 | tables >> 12
}

struct Processes {
    machine: Machine,
    symbols: Symbols,
    /// Address spaces: one with the program, one with the same but its first
    /// page missing, one with something else at its addresses, and one where a
    /// process has something at the addresses of the system.
    with: u64,
    partly: u64,
    other: u64,
    overlap: u64,
}

fn processes() -> Processes {
    let program = Program::load("monitor.elf", MONITOR).unwrap();
    let config = Config {
        xlen: Xlen::Rv32,
        supervisor: true,
        ..Config::default()
    };
    let mut machine = program.machine_with(config).unwrap();
    let copy = RAM_BASE + 0x40_0000;
    for segment in &program.segments {
        let addr = copy + segment.addr - RAM_BASE + START % PAGE;
        assert!(machine.write(addr, &segment.data));
    }
    let blank = RAM_BASE + 0x50_0000;
    let virt = START - START % PAGE;
    let system = (RAM_BASE, RAM_BASE, SYSTEM);
    let (first, second) = ((virt, copy, USER), (virt + PAGE, copy + PAGE, USER));
    let mut tables = RAM_BASE + 0x60_0000;
    let mut space = |pages: &[_]| {
        tables += 0x1_0000;
        space(&mut machine, tables, pages)
    };
    let with = space(&[system, first, second]);
    let partly = space(&[system, second]);
    // The system may have taken the mark away that a page was used.
    let other = space(&[system, first, (virt + PAGE, blank, USER & !ACCESSED)]);
    let overlap = space(&[(RAM_BASE, blank, USER & !ACCESSED)]);
    // The system sets the marks of pages itself.
    assert!(machine.set_control(MENVCFGH, 0));
    let mut symbols = Symbols::clone(&program.symbols);
    symbols.add_program("monitor", MONITOR, OFFSET).unwrap();
    Processes {
        machine,
        symbols,
        with,
        partly,
        other,
        overlap,
    }
}

const SATP: u16 = 0x180;
const MENVCFGH: u16 = 0x31a;

#[test]
fn a_program_has_names_only_in_its_own_processes() {
    let mut all = processes();
    let limit = all.symbols.find("limit").unwrap().addr;
    let start = all.symbols.find("_start").unwrap().addr;
    let (limit, start) = (limit.wrapping_add(OFFSET), start.wrapping_add(OFFSET));
    // Those who do not know the state do not get them.
    assert_eq!(all.symbols.label(start + 4), None);
    // The system may ask about a process that it cannot access.
    for level in [0, 1] {
        assert!(all.machine.set_privilege(level));
        for (satp, counts) in [(all.with, true), (all.partly, true), (all.other, false)] {
            assert!(all.machine.set_control(SATP, satp));
            let scope = all.symbols.scope(&all.machine, all.machine.hart());
            assert_eq!(scope.programs().count(), usize::from(counts));
            let label = |addr| scope.label(addr);
            assert_eq!(label(start + 4), counts.then(|| "_start+0x4".into()));
            assert_eq!(label(limit), counts.then(|| "limit".into()));
        }
    }
    // Without translation there is nothing at these addresses.
    assert!(all.machine.set_privilege(3));
    assert!(all.machine.set_control(SATP, all.with));
    assert_eq!(
        all.symbols
            .scope(&all.machine, all.machine.hart())
            .label(start),
        None
    );
}

#[test]
fn names_of_the_system_do_not_count_in_the_memory_of_a_process() {
    let mut all = processes();
    for (satp, level, expected) in [
        (0, 1, Some("_start")),
        (all.with, 1, Some("_start")),
        (all.with, 0, Some("_start")),
        (all.overlap, 0, None),
        // Physical addresses, whatever the tables say.
        (all.overlap, 3, Some("_start")),
    ] {
        assert!(all.machine.set_control(SATP, satp));
        assert!(all.machine.set_privilege(level));
        let scope = all.symbols.scope(&all.machine, all.machine.hart());
        assert_eq!(
            scope.label(RAM_BASE).as_deref(),
            expected,
            "{satp:#x} {level}"
        );
    }
    // Unless the process has the same code: one file for both.
    let (code, tables) = (RAM_BASE, all.overlap << 12 & 0xffff_ffff);
    let satp = space(&mut all.machine, tables, &[(RAM_BASE, code, USER)]);
    assert!(all.machine.set_privilege(0));
    assert!(all.machine.set_control(SATP, satp));
    let scope = all.symbols.scope(&all.machine, all.machine.hart());
    assert_eq!(scope.label(RAM_BASE).as_deref(), Some("_start"));
}

#[test]
fn further_files_add_names_that_hold_everywhere() {
    // A flat image, and the file it was made from.
    let mut symbols = Symbols::clone(&Program::load("image", &[0x13, 0, 0, 0]).unwrap().symbols);
    assert_eq!(symbols.functions().count(), 0);
    symbols.add(MONITOR, 0).unwrap();
    let told = Program::load("monitor.elf", MONITOR).unwrap().symbols;
    let names = |symbols: &Symbols| symbols.functions().cloned().collect::<Vec<_>>();
    assert_eq!(names(&symbols), names(&told));
    // The same file again, elsewhere, in order.
    symbols.add(MONITOR, 0x10_0000).unwrap();
    let addresses: Vec<_> = symbols.functions().map(|f| f.addr).collect();
    assert_eq!(addresses.len(), 2 * names(&told).len());
    assert!(addresses.is_sorted());
    let limit = told.find("limit").unwrap().addr;
    assert_eq!(symbols.label(limit + 0x10_0000).unwrap(), "limit");

    // A program of the same name is replaced.
    symbols.add_program("monitor", MONITOR, 0).unwrap();
    symbols.add_program("monitor", MONITOR, 0x1000).unwrap();
    let [program] = symbols.programs() else {
        panic!("one program")
    };
    let moved = program.symbols().find("limit").unwrap().addr;
    assert_eq!((program.name(), moved), ("monitor", limit + 0x1000));
    assert!(symbols.add(b"text", 0).is_err());
    let end = symbols.add(MONITOR, 0x7fff_ff00).unwrap_err();
    assert!(end.contains("offset"), "{end}");
    assert_eq!(symbols.functions().count(), addresses.len());
}
