//! Three cores that share a few places in memory and interrupt each other. Our
//! machine decides whose turn it is, and QEMU follows.
//!
//! `LEMU_ROUNDS` and `LEMU_SEED` count as for the programs of one processor.

use super::*;
use lemu::{
    Idle, Inspect, OnHart, Turns,
    aarch64::{Device, Gic, inst::Mode},
};

const CORES: u8 = 3;
/// Steps of all cores together that are compared after the last one is on.
const STEPS: usize = 500;

// Where the parts of a program are, from `BASE` on.
/// The page table, which has one entry for devices and one for RAM.
const TABLE_PAGE: u64 = 0;
/// A page for the code of each core and what it loads at its start.
const LINES: u64 = 0x1000;
const LITERALS: u64 = 0x800;
const VECTORS: u64 = 0x4000;
const DATA: u64 = 0x5000;
/// Four granules of a mark.
const DATA_SIZE: u64 = 4 * GRANULE;
const SIZE: usize = 0x6000;
/// Bytes at which another core's store ends a mark.
const GRANULE: u64 = 64;

/// The first of four shared interrupts that no device uses.
const FIRST_SPI: u32 = 40;

/// Asks for them.
const ISPENDR1: u32 = 0x204;

const DISTRIBUTOR: u64 = 0x800_0000;
const INTERFACE: u64 = 0x801_0000;

// Registers. The first 14 have values, and the next one gets the results of exclusive
// stores.
const VALUES: u32 = 14;
const STATUS: u32 = 14;
const SCRATCH: u32 = 17;
const POINTERS: [u32; 4] = [19, 20, 21, 22];
/// Adds up which interrupts came, and from whom.
const SUM: u32 = 24;
const TO_DISTRIBUTOR: u32 = 25;
const TO_INTERFACE: u32 = 26;
const TAKEN: u32 = 27;

/// PSTATE after a reset. The flags are UNKNOWN then, and QEMU has others.
const START: u64 = 0x3c5;

const HVC: u32 = 0xd400_0002;
const WFE: u32 = 0xd503_205f;
const ERET: u32 = 0xd69f_03e0;

fn str_w(value: u32, base: u32, offset: u32) -> u32 {
    0xb900_0000 | (offset / 4) << 10 | base << 5 | value
}
fn ldr_w(value: u32, base: u32, offset: u32) -> u32 {
    0xb940_0000 | (offset / 4) << 10 | base << 5 | value
}

struct Shared {
    image: Vec<u8>,
}

/// The code of one core, and the numbers that it loads.
struct Line {
    code: Vec<u32>,
    literals: Vec<u64>,
}

impl Line {
    fn load(&mut self, register: u32, value: u64) {
        let from = 4 * self.code.len() as u64;
        let to = LITERALS + 8 * self.literals.len() as u64;
        self.literals.push(value);
        self.code.push(program::ldr_literal(register, from, to));
    }

    fn set_control(&mut self, number: u16, value: u64) {
        self.load(SCRATCH, value);
        self.code.push(program::msr(number, SCRATCH));
    }

    fn store(&mut self, value: u32, base: u32, offset: u32) {
        self.load(SCRATCH, value.into());
        self.code.push(str_w(SCRATCH, base, offset));
    }
}

/// An instruction for shared memory, of those that `wanted` allows.
fn access(random: &mut Random, wanted: impl Fn(Op) -> bool) -> u32 {
    let rows: Vec<_> = TABLE.iter().filter(|row| wanted(row.op)).collect();
    loop {
        let row = random.pick(&rows);
        let mut raw = row.bits | random.next() as u32 & !row.mask;
        let mut put = |at: u32, width: u32, value: u32| {
            let field = ((1 << width) - 1) << at & !row.mask;
            raw = raw & !field | value << at & field;
        };
        let mut value = || random.below(VALUES.into()) as u32;
        put(0, 5, value());
        put(16, 5, value());
        put(10, 5, 31);
        match row.op {
            Op::CompareSwap { pair: true, .. } => {
                put(0, 1, 0);
                put(16, 1, 0);
            }
            Op::LoadExclusive { pair, .. } => {
                put(16, 5, 31);
                if pair {
                    put(10, 5, value());
                }
            }
            Op::StoreExclusive { pair, .. } => {
                put(16, 5, STATUS);
                if pair {
                    put(10, 5, value());
                }
            }
            Op::LoadAcquire { .. } | Op::StoreRelease { .. } => put(16, 5, 31),
            Op::LoadPair { .. } | Op::StorePair { .. } => {
                put(10, 5, value());
                put(15, 7, random.below(4) as u32);
            }
            Op::Load { .. } | Op::Store { .. } => put(10, 12, random.below(4) as u32),
            _ => {}
        }
        put(5, 5, random.pick(&POINTERS));
        if program::is_comparable(Model::A76, raw) {
            return raw;
        }
    }
}

/// What a core does between an exclusive load and the store that belongs to it.
fn harmless(random: &mut Random) -> u32 {
    let mut value = || random.below(VALUES.into()) as u32;
    let registers = value() << 16 | value() << 5 | value();
    match random.below(8) {
        0..=2 => 0x8b00_0000 | registers, // add
        3 | 4 => 0xca00_0000 | registers, // eor
        5 => 0xd503_201f,                 // nop
        6 => WFE,
        _ => access(random, |op| matches!(op, Op::LoadAcquire { .. })),
    }
}

/// Without a write to the pointer, and only at multiples of the size.
fn is_plain(op: Op) -> bool {
    matches!(
        op,
        Op::Load {
            mode: Mode::Offset,
            ..
        } | Op::Store {
            mode: Mode::Offset,
            ..
        } | Op::LoadPair {
            mode: Mode::Offset,
            ..
        } | Op::StorePair {
            mode: Mode::Offset,
            ..
        }
    )
}

fn some_code(random: &mut Random, line: &mut Line) {
    match random.below(21) {
        0..=4 => {
            // The store finds the same bytes in the same registers but for the status.
            let load = access(random, |op| matches!(op, Op::LoadExclusive { .. }));
            line.code.push(load);
            for _ in 0..random.below(4) {
                line.code.push(harmless(random));
            }
            let ordered = (random.next() as u32 & 1) << 15;
            let store = load & !(1 << 22 | 31 << 16 | 1 << 15) | ordered;
            let store = store & !31 | random.below(VALUES.into()) as u32;
            line.code.push(store | STATUS << 16);
        }
        5..=8 => {
            let atomic = |op| matches!(op, Op::Atomic { .. } | Op::CompareSwap { .. });
            line.code.push(access(random, atomic));
        }
        9 | 10 => line.code.push(access(random, |op| {
            matches!(op, Op::LoadAcquire { .. } | Op::StoreRelease { .. })
        })),
        11 | 12 => line.code.push(access(random, is_plain)),
        13 => line.code.push(access(random, |op| {
            matches!(op, Op::StoreExclusive { .. } | Op::LoadExclusive { .. })
        })),
        14 | 15 => {
            // An SGI for the cores in a list, for all others, or for the core itself.
            let to = random.below(3) << 24 | random.below(8) << 16;
            let value = to | random.below(16);
            line.store(value as u32, TO_DISTRIBUTOR, 0xf00);
        }
        16 => {
            let into = random.below(VALUES.into()) as u32;
            let (base, offset) = random.pick(&[
                (TO_DISTRIBUTOR, 0x200), // GICD_ISPENDR0
                (TO_DISTRIBUTOR, 0x300), // GICD_ISACTIVER0
                (TO_DISTRIBUTOR, 0x304), // GICD_ISACTIVER1
                (TO_DISTRIBUTOR, 0x800), // GICD_ITARGETSR0
                (TO_DISTRIBUTOR, 0x800 + FIRST_SPI),
                (TO_DISTRIBUTOR, 0xf24), // GICD_SPENDSGIR1
                (TO_INTERFACE, 0x14),    // GICC_RPR
            ]);
            line.code.push(ldr_w(into, base, offset));
        }
        17 => {
            // GICD_CPENDSGIR: takes back those of some senders.
            let senders = random.next() as u32 & 0x0707_0707;
            let register = 4 * random.below(4) as u32;
            line.store(senders, TO_DISTRIBUTOR, 0xf10 + register);
        }
        // An SPI comes.
        19 => {
            let pending = 1 << (FIRST_SPI % 32 + random.below(4) as u32);
            line.store(pending, TO_DISTRIBUTOR, ISPENDR1);
        }
        // Masks interrupts, or lets them through again; and SEV.
        18 => line.code.push(random.pick(&[
            0xd503_42df,
            0xd503_42ff,
            0xd503_42ff,
            0xd503_209f,
            0xd503_3f5f, // clrex
        ])),
        _ => line.code.push(harmless(random)),
    }
}

impl Shared {
    fn new(random: &mut Random) -> Self {
        let mut image = vec![0; SIZE];
        let mut put = |at: u64, bytes: &[u8]| {
            image[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
        };
        let words =
            |code: &[u32]| -> Vec<u8> { code.iter().flat_map(|raw| raw.to_le_bytes()).collect() };
        // Blocks of 1 GiB with the access flag, for EL1. The first one is Device memory
        // that is not executable.
        let table = [
            1 << 54 | 1 << 53 | 1 << 10 | 1 << 2 | 1,
            1 << 30 | 1 << 10 | 1u64,
        ];
        put(TABLE_PAGE, &table.map(u64::to_le_bytes).concat());
        // Each SPI is for one core. One with several targets is active or pending for all of
        // them, and only one takes it: IHI 0048B, 3.2.1 and 3.2.3. In QEMU each of them has
        // these states for itself, and takes it.
        let targets = [0; 4].map(|_| 1 << random.below(CORES.into()));
        let targets = u32::from_le_bytes(targets);
        for core in 0..u64::from(CORES) {
            let mut line = Line {
                code: vec![],
                literals: vec![],
            };
            if core == 0 {
                // CPU_ON for the others, each with some argument.
                for other in 1..u64::from(CORES) {
                    let entry = BASE + LINES * (1 + other);
                    let arguments = [0xc400_0003, other, entry, random.next()];
                    for (register, value) in (0..).zip(arguments) {
                        line.load(register, value);
                    }
                    line.code.push(HVC);
                }
            }
            line.set_control(program::VBAR, BASE + VECTORS);
            if random.one_in(2) {
                line.set_control(program::MAIR, 0xff); // Normal, and Device for the second
                line.set_control(program::TTBR0, BASE + TABLE_PAGE);
                line.set_control(program::TCR, 1 << 23 | 25); // 39 bits, one half
                line.set_control(program::SCTLR, 0x30d0_1985);
            }
            line.load(TO_DISTRIBUTOR, DISTRIBUTOR);
            line.load(TO_INTERFACE, INTERFACE);
            line.store(1, TO_DISTRIBUTOR, 0); // GICD_CTLR
            for register in 0..4 {
                let priorities = random.next() as u32 & 0x7070_7070;
                line.store(priorities, TO_DISTRIBUTOR, 0x400 + 4 * register);
            }
            // The SPIs are enabled, and come once for each time that they are asked for.
            line.store(0xf << (FIRST_SPI % 32), TO_DISTRIBUTOR, 0x104);
            line.store(0xaa << (FIRST_SPI % 16 * 2), TO_DISTRIBUTOR, 0xc08);
            line.store(targets, TO_DISTRIBUTOR, 0x800 + FIRST_SPI);
            line.store(0xf0, TO_INTERFACE, 4); // GICC_PMR
            line.store(1, TO_INTERFACE, 0); // GICC_CTLR
            for register in 0..VALUES {
                line.load(register, random.value());
            }
            line.load(SUM, 0);
            for register in POINTERS {
                line.load(register, BASE + DATA + 16 * random.below(DATA_SIZE / 16));
            }
            line.code.push(0xd503_42ff); // msr daifclr, #2
            let start = line.code.len();
            let end = start + 80;
            while line.code.len() < end {
                some_code(random, &mut line);
            }
            let back = (start as u32).wrapping_sub(line.code.len() as u32);
            line.code.push(0x1400_0000 | back & 0x3ff_ffff);
            assert!(4 * line.code.len() as u64 <= LITERALS);
            let page = LINES * (1 + core);
            put(page, &words(&line.code));
            let literals: Vec<u8> = line.literals.iter().flat_map(|v| v.to_le_bytes()).collect();
            assert!(literals.len() <= 0x800);
            put(page + LITERALS, &literals);
        }
        // From EL1 with its own stack pointer. An access that is not aligned is skipped.
        put(
            VECTORS + 0x200,
            &words(&[
                0xd538_4020 | TAKEN,              // mrs x27, elr_el1
                0x9100_1000 | TAKEN << 5 | TAKEN, // add x27, x27, #4
                0xd518_4020 | TAKEN,              // msr elr_el1, x27
                ERET,
            ]),
        );
        put(
            VECTORS + 0x280,
            &words(&[
                ldr_w(TAKEN, TO_INTERFACE, 0xc),            // GICC_IAR
                0x8b00_0000 | TAKEN << 16 | SUM << 5 | SUM, // add x24, x24, x27
                str_w(TAKEN, TO_INTERFACE, 0x10),           // GICC_EOIR
                ERET,
            ]),
        );
        for at in (0..DATA_SIZE).step_by(8) {
            // Equal values are what QEMU cannot tell from no store at all.
            let value = random.pick(&[0, 1, u64::MAX, random.0]);
            put(DATA + at, &value.to_le_bytes());
        }
        Self { image }
    }

    fn machine(&self, turns: Turns) -> Machine {
        let mut machine = Machine::new(Config {
            harts: CORES,
            turns,
            ram: vec![(BASE, 0x1_0000)],
            devices: vec![(DISTRIBUTOR, 0x2_0000, Device::Gic(Gic::new(vec![])))],
            psci: true,
            ..Config::default()
        })
        .unwrap();
        assert!(machine.write(BASE, &self.image));
        machine.set_pc(BASE + LINES);
        machine
    }
}

/// What a core has loaded exclusively.
#[derive(Clone, Copy, Debug)]
struct Loaded {
    addr: u64,
    size: usize,
    value: [u8; 16],
    /// Another core has stored in the granule since.
    is_lost: bool,
    /// The core itself has, which leaves open what the store does.
    is_own: bool,
}

#[derive(Debug, Default)]
struct Seen {
    /// Exclusive stores that succeeded, and those that failed because of another core.
    stored: usize,
    lost: usize,
    /// Of the latter, those with a value that did not change. There QEMU stores.
    unnoticed: usize,
    unpredictable: usize,
    atomics: usize,
    /// SGIs that a core took from itself and from others.
    own: usize,
    sent: usize,
    /// SPIs that a core took.
    shared: usize,
    waits: usize,
}

struct Round<'a> {
    machine: Machine,
    qemu: &'a mut Qemu,
    loaded: [Option<Loaded>; CORES as usize],
    history: Vec<String>,
    seen: Seen,
}

impl Round<'_> {
    /// Both go on behind an instruction that neither executes.
    fn skip(&mut self, hart: u8, pc: u64) {
        self.machine.set_pc_of(hart, pc + 4);
        self.qemu.hart = hart;
        self.qemu.set_pc(pc + 4);
    }

    fn step(&mut self) -> Result<(), String> {
        let hart = self.machine.hart();
        let before = self.machine.clone();
        let pc = before.pc();
        let mut last = Last::default();
        let stop = self.machine.run_with(1, &mut last);
        let text = last
            .inst
            .map(|raw| disassemble(raw, pc, |_| None).to_string());
        self.history.push(format!(
            "{hart} {pc:#x}: {:32} {:x?}",
            text.as_deref().unwrap_or("-"),
            last.trap.map(|trap| (trap.cause, trap.value))
        ));
        if stop != Stop::Limit {
            return Err(format!("{}\n  {stop:?}", self.recent()));
        }
        let inst = last.inst.and_then(Inst::decode);
        let inst = inst.filter(|_| last.trap.is_none());
        let mine = usize::from(hart);
        let mut different = vec![];
        match inst.map(|inst| (inst, inst.op)) {
            Some((inst, Op::StoreExclusive { size, pair, .. })) => {
                let loaded = self.loaded[mine];
                let place = (before.register(inst.rn), exclusive_size(size, pair));
                let belongs = loaded.filter(|loaded| (loaded.addr, loaded.size) == place);
                let has_stored = !last.stored.is_empty();
                // What the architecture says of a core that did not store there itself.
                let expected = belongs.is_some_and(|loaded| !loaded.is_lost);
                let theirs = belongs
                    .is_some_and(|loaded| loaded.value == memory_at(&before, place.0, place.1));
                let is_open = loaded.is_some_and(|loaded| loaded.is_own);
                if !is_open && has_stored != expected {
                    different.push(format!("it has stored: {has_stored}, for {loaded:x?}"));
                }
                // QEMU does not look at the size, and that is left open as well.
                let is_open = is_open
                    || loaded.is_some_and(|loaded| loaded.addr == place.0 && belongs.is_none());
                if has_stored != theirs || is_open {
                    // A store of the same value, or elsewhere in the granule, is one that
                    // only QEMU does not notice.
                    if is_open {
                        self.seen.unpredictable += 1;
                    } else if theirs && belongs.is_some_and(|loaded| loaded.is_lost) {
                        self.seen.unnoticed += 1;
                    } else {
                        different.push(format!("QEMU would store: {theirs}, for {loaded:x?}"));
                    }
                    self.outcome(different)?;
                    self.history.push("    not executed".into());
                    self.machine = before;
                    self.skip(hart, pc);
                    return Ok(());
                }
                self.seen.stored += usize::from(has_stored);
                self.seen.lost += usize::from(belongs.is_some_and(|loaded| loaded.is_lost));
                self.loaded[mine] = None;
            }
            Some((inst, Op::LoadExclusive { size, pair, .. })) => {
                let (addr, size) = (before.register(inst.rn), exclusive_size(size, pair));
                self.loaded[mine] = Some(Loaded {
                    addr,
                    size,
                    value: memory_at(&before, addr, size),
                    is_lost: false,
                    is_own: false,
                });
            }
            Some((_, Op::ClearExclusive | Op::ExceptionReturn)) => self.loaded[mine] = None,
            Some((_, Op::Atomic { .. } | Op::CompareSwap { .. })) => self.seen.atomics += 1,
            _ => {}
        }
        for stored in &last.stored {
            let granules = stored.start & !(GRANULE - 1)..stored.end.next_multiple_of(GRANULE);
            for (core, loaded) in self.loaded.iter_mut().enumerate() {
                let near = |loaded: &&mut Loaded| granules.contains(&loaded.addr);
                if let Some(loaded) = loaded.as_mut().filter(near) {
                    loaded.is_own |= core == mine;
                    loaded.is_lost |= core != mine;
                }
            }
        }
        self.qemu.hart = hart;
        // A processor of QEMU that waits does not answer.
        if last.inst == Some(WFE) {
            self.seen.waits += 1;
            self.qemu.set_pc(pc + 4);
        } else {
            self.qemu.step(hart);
        }
        if last.inst == Some(HVC) {
            let other = self.machine.register_of(hart, 1) as u8;
            self.qemu.wait_for_start(other, self.machine.pc_of(other));
            self.qemu.set_pstate(START);
        }
        if last
            .inst
            .is_some_and(|raw| raw == ldr_w(TAKEN, TO_INTERFACE, 0xc))
        {
            let id = self.machine.register_of(hart, TAKEN as u8);
            let count = match (id & 0x3ff, id >> 10 & 7) {
                (0..16, sender) if sender == u64::from(hart) => &mut self.seen.own,
                (0..16, _) => &mut self.seen.sent,
                _ => &mut self.seen.shared,
            };
            *count += 1;
        }
        for core in 0..CORES {
            if self.machine.idle_of(core) == Some(Idle::Off) {
                continue;
            }
            self.qemu.hart = core;
            let mut theirs = self.qemu.registers();
            // As for one processor: the flags stay when an exception is taken.
            if core == hart && last.trap.is_some() && theirs.pstate >> 28 == 0 {
                theirs.pstate |= self.machine.control_of(core, program::NZCV).unwrap();
                self.qemu.set_pstate(theirs.pstate);
            }
            let already = different.len();
            compare_registers(OnHart::new(&self.machine, core), theirs, &mut different);
            for text in &mut different[already..] {
                *text = format!("core {core}, {text}");
            }
        }
        for stored in last.stored {
            compare_memory(&self.machine, self.qemu, stored, &mut different);
        }
        self.outcome(different)
    }

    fn recent(&self) -> String {
        let recent = self.history.len().saturating_sub(24);
        self.history[recent..].join("\n  ")
    }

    fn outcome(&self, different: Vec<String>) -> Result<(), String> {
        if different.is_empty() {
            return Ok(());
        }
        Err(format!("{}\n  {}", self.recent(), different.join("\n  ")))
    }

    fn run(&mut self) -> Result<(), String> {
        while self.machine.idle_of(CORES - 1) == Some(Idle::Off) {
            self.step()?;
        }
        for _ in 0..STEPS {
            self.step()?;
        }
        let mut different = vec![];
        let all = BASE..BASE + SIZE as u64;
        compare_memory(&self.machine, self.qemu, all, &mut different);
        self.outcome(different)
    }
}

fn turns(seed: u64) -> Turns {
    Turns {
        mean: [1, 2, 5, 20][seed as usize % 4],
        seed: Some(seed),
    }
}

fn start(seed: u64) -> (Shared, Machine) {
    let program = Shared::new(&mut Random(seed));
    let machine = program.machine(turns(seed));
    (program, machine)
}

#[test]
#[ignore = "needs qemu-system-aarch64"]
fn cores_that_share_memory() {
    const WORKERS: u64 = 8;
    let first = number("LEMU_SEED").unwrap_or(1);
    let rounds = number("LEMU_ROUNDS").unwrap_or(500);
    let work = |worker| {
        let seeds = (first..first + rounds).filter(move |seed| seed % WORKERS == worker);
        let run = |seed| {
            let (program, machine) = start(seed);
            // A reset of QEMU keeps a part of the state of its GIC, so that an interrupt at
            // the end of one program would hold back some in the next one.
            let mut qemu = Qemu::start(Model::A76.name(), CORES);
            qemu.restart(BASE + LINES);
            qemu.set_pstate(START);
            qemu.write(BASE, &program.image);
            let mut round = Round {
                machine,
                qemu: &mut qemu,
                loaded: [None; CORES as usize],
                history: vec![],
                seen: Seen::default(),
            };
            let result = round.run();
            (
                result.map_err(|e| format!("seed {seed}:\n  {e}")),
                round.seen,
            )
        };
        seeds.map(run).collect::<Vec<_>>()
    };
    let results: Vec<_> = std::thread::scope(|scope| {
        let workers = (0..WORKERS).map(|worker| scope.spawn(move || work(worker)));
        let workers: Vec<_> = workers.collect();
        let join = |worker: std::thread::ScopedJoinHandle<_>| worker.join().unwrap();
        workers.into_iter().flat_map(join).collect()
    });
    let mut all = Seen::default();
    let mut failures = vec![];
    for (result, seen) in results {
        failures.extend(result.err());
        all.stored += seen.stored;
        all.lost += seen.lost;
        all.unnoticed += seen.unnoticed;
        all.unpredictable += seen.unpredictable;
        all.atomics += seen.atomics;
        all.own += seen.own;
        all.sent += seen.sent;
        all.shared += seen.shared;
        all.waits += seen.waits;
    }
    println!("{rounds} programs from seed {first}: {all:?}");
    let shown = failures.iter().take(4).cloned().collect::<Vec<_>>();
    let count = failures.len();
    assert!(failures.is_empty(), "{count} differ\n{}", shown.join("\n"));
    let seldom = [
        all.stored,
        all.lost,
        all.shared,
        all.atomics,
        all.own,
        all.sent,
        all.waits,
    ];
    // With fewer rounds, chance decides.
    let least = if rounds >= 100 {
        rounds as usize / 2
    } else {
        0
    };
    assert!(seldom.iter().all(|&count| count >= least), "{all:?}");
}

/// What one core has made the machine remember must not show in another.
#[test]
fn every_step_is_the_same_for_a_fresh_copy() {
    for seed in 0..if cfg!(debug_assertions) { 30 } else { 500 } {
        let (_, mut machine) = start(seed);
        let mut whole = machine.clone();
        for _ in 0..800 {
            let mut copy = machine.clone();
            assert_eq!(machine.run(1), Stop::Limit);
            assert_eq!(copy.run(1), Stop::Limit);
            let step = machine.position();
            assert!(machine == copy, "seed {seed}, step {step}");
        }
        assert_eq!(whole.run(800), Stop::Limit);
        assert!(machine == whole, "seed {seed}");
    }
}
