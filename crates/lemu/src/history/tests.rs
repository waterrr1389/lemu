//! Histories of random programs, with interrupts, sleep, input and edits, each
//! compared with a machine that ran without one.

use super::*;
use crate::{
    Access, AccessKind, Computer, Location, Observer, Stop, Trap, Turns, Wait,
    riscv::{Config, Ebreak, Input, Machine, RAM_BASE, Xlen, inst},
};

const DATA: u64 = RAM_BASE + 0x2000;

/// A small generator, so that every failure can be repeated from its seed.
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
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
}

/// Skips the instruction that trapped, or returns to an interrupted one, and
/// moves the timer on. It uses registers that the program does not. This is the one
/// of hart 0, see [`handler`].
const HANDLER: [u32; 14] = [
    0x3420_2f73, // csrr t5, mcause
    0x000f_4a63, // bltz t5, interrupt
    0x3410_2f73, // csrr t5, mepc
    0x004f_0f13, // addi t5, t5, 4
    0x341f_1073, // csrw mepc, t5
    0x3020_0073, // mret
    0x0200_0fb7, // interrupt: lui t6, 0x2000
    0x000f_af03, // lw t5, 0(t6)
    0x000f_a023, // sw zero, 0(t6)
    0x0200_cf37, // lui t5, 0x200c
    0xff8f_2f03, // lw t5, -8(t5)
    0x028f_0f13, // addi t5, t5, 40
    0x0200_4fb7, // lui t6, 0x2004
    0x01ef_a023, // sw t5, 0(t6)
];

/// The handler of a hart, which has a software interrupt and a timer of its own.
fn handler(hart: u8) -> Vec<u32> {
    let mut code = HANDLER.to_vec();
    let hart = u32::from(hart);
    code[7] |= (4 * hart) << 20; // lw t5, 4 * hart(t6)
    code[8] |= (4 * hart) << 7; // sw zero, 4 * hart(t6)
    code[13] |= (8 * hart) << 7; // sw t5, 8 * hart(t6)
    code.push(0x3020_0073); // mret
    code
}

fn random_turns(random: &mut Random) -> Turns {
    let seed = random.next();
    Turns {
        mean: random.pick(&[1, 2, 7, 40]),
        seed: random.chance(2).then_some(seed),
    }
}

/// An endless program of random instructions, which all harts run with the same
/// data. `s0` points to that, `t0` to the port, `t6` is left to the handler.
fn random_machine(random: &mut Random, harts: u8) -> Machine {
    let xlen = random.pick(&[Xlen::Rv32, Xlen::Rv64]);
    let plain: Vec<_> = inst::TABLE
        .iter()
        .filter(|e| e.only.is_none_or(|only| only == xlen))
        .filter(|e| {
            use inst::Op;
            !matches!(
                e.op,
                Op::Branch(_) | Op::Jal | Op::Jalr | Op::System(_) | Op::Csr(_) | Op::CsrImm(_)
            )
        })
        .collect();
    let mut code = vec![];
    for _ in 0..random.below(200) + 40 {
        // Leaves x5, x8, x30 and x31 alone.
        let rd = random.pick(&[1, 2, 6, 7, 10, 11, 12, 13]);
        let other = random.pick(&[0, 1, 6, 10, 11, 12, 13]);
        code.push(match random.below(24) {
            0 => 0x0002_a003 | rd << 7,         // lw rd, 0(t0)
            1 => 0x0002_8023 | other << 20,     // sb rs2, 0(t0)
            2 => 0x1050_0073,                   // wfi
            3 => 0x3440_2073 | rd << 7,         // csrr rd, mip
            4 => 0x3400_1073 | other << 15,     // csrw mscratch, rs1
            5 => 0xb000_2073 | rd << 7,         // csrr rd, mcycle
            6 | 7 => 0x0000_1463 | other << 15, // bnez rs1, +8
            8 => 0x0080_00ef,                   // jal +8
            9 => 0x0000_0073,                   // ecall
            10 => 0x3004_7073,                  // csrci mstatus, 8
            11 => 0x3004_6073,                  // csrsi mstatus, 8
            _ => {
                let row = random.pick(&plain);
                let memory = matches!(
                    row.format,
                    inst::Format::Load | inst::Format::S | inst::Format::Amo
                );
                let rs1 = if memory { 8 } else { other };
                let free = random.next() as u32 & !(0x1f << 15 | 0x1f << 7 | 0x1f << 20);
                let store = matches!(row.format, inst::Format::S);
                let low = if store { random.below(32) as u32 } else { rd };
                let upper = random.pick(&[0, 1, 6, 10, 11]);
                let fields = free | rs1 << 15 | low << 7 | upper << 20;
                // Keeps offsets positive and small.
                let fields = if memory { fields & 0x07ff_ffff } else { fields };
                fields & !row.mask | row.bits
            }
        });
    }
    // The end is far enough from it for every skip.
    code.extend([0x13; 4]);
    let back = (code.len() as i32 * -4) as u32;
    let jump = (back >> 20 & 1) << 31 | (back >> 1 & 0x3ff) << 21 | (back >> 11 & 1) << 20;
    code.push(jump | back & 0xf_f000 | 0x6f);

    let mut machine = Machine::new(Config {
        xlen,
        compressed: random.chance(2),
        ebreak: Ebreak::Halt,
        harts,
        turns: random_turns(random),
        ..Config::default()
    })
    .unwrap();
    let bytes = |code: &[u32]| -> Vec<u8> { code.iter().flat_map(|i| i.to_le_bytes()).collect() };
    assert!(machine.write(RAM_BASE, &bytes(&code)));
    for hart in 0..harts {
        let at = RAM_BASE + 0x1000 + 0x100 * u64::from(hart);
        assert!(machine.write(at, &bytes(&handler(hart))));
        machine.set_register_of(hart, 5, 0x1000_0000);
        machine.set_register_of(hart, 8, DATA);
        for (csr, value) in [(0x305, at), (0x304, 0x888), (0x300, 0x1888)] {
            assert!(machine.set_control_of(hart, csr, value));
        }
    }
    machine
}

/// Everything the steps of a run did, one entry for each.
#[derive(Default)]
struct Log {
    steps: Vec<Done>,
    current: Done,
    exceptions: usize,
    interrupts: usize,
}

impl Log {
    /// The number of accesses of a kind.
    fn count(&self, kind: AccessKind) -> usize {
        let accesses = self.steps.iter().flat_map(|done| &done.accesses);
        accesses.filter(|a| a.kind == kind).count()
    }
}

#[derive(Clone, Default)]
struct Done {
    hart: u8,
    pc: u64,
    /// Where its hart went on.
    next: u64,
    fetches: Vec<u64>,
    interrupted: bool,
    registers: Vec<u8>,
    controls: Vec<u16>,
    accesses: Vec<Access>,
}

impl Observer<Machine> for Log {
    fn stop(&mut self, machine: &Machine) -> bool {
        let mut done = std::mem::take(&mut self.current);
        // The first question of a further run finds nothing new.
        if machine.position() as usize == self.steps.len() + 1 {
            done.next = machine.pc_of(done.hart);
            self.steps.push(done);
        }
        self.current.hart = machine.hart();
        self.current.pc = machine.pc_of(machine.hart());
        false
    }
    fn fetch(&mut self, pc: u64, _: u32, _: u8) {
        self.current.fetches.push(pc);
    }
    fn register(&mut self, index: u8, _: u64) {
        self.current.registers.push(index);
    }
    fn control(&mut self, index: u16, _: u64) {
        self.current.controls.push(index);
    }
    fn access(&mut self, access: Access) {
        self.current.accesses.push(access);
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.current.interrupted |= trap.interrupt;
        if trap.interrupt {
            self.interrupts += 1;
        } else {
            self.exceptions += 1;
        }
    }
}

/// A history and what it is about, from a machine without one.
struct Sample {
    run: Execution<Machine>,
    direct: Machine,
    log: Log,
    states: Vec<Machine>,
    printed: Vec<(u64, Vec<u8>)>,
    /// How often it slept until something came from outside.
    sleeps: usize,
}

fn random_hart(random: &mut Random, harts: u8) -> u8 {
    random.below(harts.into()) as u8
}

fn random_input(random: &mut Random, harts: u8) -> Input {
    match random.below(if harts > 1 { 6 } else { 3 }) {
        0 => Input::Answer(random.below(1 << 32)),
        5 => Input::Turns(random_turns(random)),
        3 | 4 => Input::Turn {
            hart: random_hart(random, harts),
            steps: random.below(4),
        },
        _ => Input::Interrupt {
            hart: random_hart(random, harts),
            cause: random.pick(&[3, 7, 11]),
        },
    }
}

fn random_edit(random: &mut Random, harts: u8) -> Edit {
    let hart = random_hart(random, harts);
    match random.below(4) {
        0 => Edit::Register {
            hart,
            index: random.pick(&[1, 6, 10, 12]),
            value: random.below(1 << 32),
        },
        1 => Edit::Control {
            hart,
            index: 0x340,
            value: random.below(1 << 32),
        },
        2 => Edit::Pc {
            hart,
            value: RAM_BASE + 4 * random.below(20),
        },
        _ => Edit::Memory {
            addr: DATA + random.below(64),
            bytes: vec![random.next() as u8; random.below(9) as usize],
        },
    }
}

fn sample(random: &mut Random, harts: u8) -> Sample {
    let mut direct = random_machine(random, harts);
    let mut run = Execution::new(direct.clone());
    run.set_spacing(random.pick(&[16, 50, 1000]));
    if random.chance(2) {
        // Room for a few marks only.
        run.set_memory(200_000);
    }
    let mut log = Log::default();
    let mut sleeps = 0;
    let (mut states, mut printed, mut all) = (vec![], vec![], vec![]);
    for _ in 0..60 {
        let limit = random.below(120);
        let stop = direct.run_with(limit, &mut log);
        assert_eq!(run.run(limit), stop);
        all.extend(direct.take_output());
        match stop {
            Stop::Waiting(Wait::Answer { .. }) => {
                let answer = Input::Answer(random.below(1 << 32));
                assert!(direct.send(answer));
                assert!(run.send(answer));
            }
            Stop::Waiting(Wait::Interrupt) => {
                sleeps += 1;
                let interrupt = Input::Interrupt {
                    hart: random_hart(random, harts),
                    cause: random.pick(&[3, 7, 11]),
                };
                assert!(direct.send(interrupt));
                assert!(run.send(interrupt));
            }
            _ => {}
        }
        if random.chance(3) {
            let input = random_input(random, harts);
            assert!(direct.send(input));
            assert!(run.send(input));
        }
        if random.chance(6) {
            let edit = random_edit(random, harts);
            edit.apply(&mut direct).unwrap();
            run.edit(edit).unwrap();
        }
        assert!(run.machine() == &direct, "a recording changes nothing");
        states.retain(|m: &Machine| m.position() != direct.position());
        states.push(direct.clone());
        printed.retain(|p: &(u64, _)| p.0 != direct.position());
        printed.push((direct.position(), all.clone()));
    }
    assert_eq!(run.recording().output(), all);
    Sample {
        run,
        direct,
        log,
        states,
        printed,
        sleeps,
    }
}

/// Checks samples with one, two and three harts, `count` of each.
fn for_random_samples(count: u64, check: impl Fn(&mut Random, Sample)) {
    for harts in 1..=3 {
        for_samples_with(harts, count, &check);
    }
}

fn for_samples_with(harts: u8, count: u64, check: impl Fn(&mut Random, Sample)) {
    for seed in 0..count {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut random = Random(seed);
            let sample = sample(&mut random, harts);
            check(&mut random, sample);
        }));
        assert!(result.is_ok(), "with seed {seed} and {harts} harts");
    }
}

/// Guards against samples that pass because nothing happens in them.
#[test]
fn samples_have_everything_in_them() {
    for harts in 1..=3 {
        what_is_in_samples(harts);
    }
}

fn what_is_in_samples(harts: u8) {
    let mut seen = std::collections::BTreeMap::new();
    for seed in 0..60 {
        let sample = sample(&mut Random(seed), harts);
        let mut count = |what, n: usize| *seen.entry(what).or_insert(0) += n;
        count("marks", sample.run.recording().mark_count() - 1);
        count("steps", sample.log.steps.len());
        count("stores", sample.log.count(AccessKind::Store));
        count("inputs", sample.log.count(AccessKind::Input));
        count("device writes", sample.log.count(AccessKind::DeviceStore));
        count("output", sample.printed.last().unwrap().1.len());
        count("exceptions", sample.log.exceptions);
        count("interrupts", sample.log.interrupts);
        count("sleeps", sample.sleeps);
        if harts > 1 {
            // The same register, written by two harts in a row.
            let clash = |pair: &&[Done]| {
                let [a, b] = pair else { return false };
                a.hart != b.hart && a.registers.iter().any(|r| b.registers.contains(r))
            };
            let pairs = sample.log.steps.windows(2);
            count("clashes", pairs.filter(clash).count());
            let first_is_trap =
                |pair: &&[Done]| pair[0].hart != pair[1].hart && pair[1].interrupted;
            let pairs = sample.log.steps.windows(2);
            count(
                "interrupts that begin a turn",
                pairs.filter(first_is_trap).count(),
            );
        }
    }
    println!("{seen:?}");
    assert!(seen.values().all(|&n| n > 20), "{seen:?}");
}

#[test]
fn every_past_state_comes_back() {
    for_random_samples(300, |_, sample| {
        let recording = sample.run.recording();
        for state in &sample.states {
            assert!(recording.at(state.position()).unwrap() == *state);
        }
        for (position, printed) in &sample.printed {
            assert_eq!(recording.output_at(*position).unwrap(), printed);
        }
        assert!(recording.at(recording.end() + 1).is_none());
        assert!(sample.run.machine() == &sample.direct);
    });
}

#[test]
fn states_near_each_other_come_back() {
    for_random_samples(30, |random, sample| {
        // With the snapshot of the start only, so that all else is needed.
        let recording = sample.run.recording();
        let events = recording.events().iter().cloned();
        let mut run =
            Execution::repeat(recording.first().clone(), events, recording.end()).unwrap();
        let mut nearby = Nearby::default();
        let mut position = run.position();
        for _ in 0..60 {
            let expected = recording.at(position).unwrap();
            assert!(nearby.at(run.recording(), position).unwrap() == expected);
            let positions: Vec<_> = nearby.positions().collect();
            assert!(positions.is_sorted() && positions.iter().all(|&at| at <= position));
            let to = position + random.below(recording.end() - position + 1).min(50);
            let end = nearby.replay(run.recording(), position, to, &mut ());
            assert!(end.unwrap() == recording.at(to).unwrap());
            position = match random.below(20) {
                0 => random.below(recording.end() + 1),
                _ => position.saturating_sub(random.below(10)),
            };
        }
        // What arrives where a copy may have been made already counts, too.
        let end = run.position();
        nearby.at(run.recording(), end).unwrap();
        run.edit(random_edit(random, run.machine().harts()))
            .unwrap();
        run.run(300);
        for position in [run.position(), end] {
            let expected = run.recording().at(position).unwrap();
            assert!(nearby.at(run.recording(), position).unwrap() == expected);
        }
        assert!(nearby.at(run.recording(), run.position() + 1).is_none());
    });
}

/// Counts in a0 for ever.
fn counting(steps: u64) -> Execution<Machine> {
    let code = [0x0015_0513_u32, 0xffdf_f06f]; // addi a0, a0, 1; j the first
    let mut machine = Machine::new(Config::default()).unwrap();
    let code: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &code));
    let mut run = Execution::new(machine);
    assert_eq!(run.run(steps), Stop::Limit);
    run
}

#[test]
fn a_step_back_repeats_few_steps_after_the_first() {
    const STEPS: u64 = 3_000_000;
    let run = counting(STEPS);
    let mut nearby = Nearby::default();
    nearby.at(run.recording(), STEPS).unwrap();
    assert_eq!(run.recording().replayed(), STEPS);
    for back in 1..=5000 {
        nearby.at(run.recording(), STEPS - back).unwrap();
        assert!(nearby.positions().count() < 32);
    }
    // Each alone would repeat almost all of them.
    let each = (run.recording().replayed() - STEPS) / 5000;
    assert!(each < 300, "{each} steps for each");
}

#[test]
fn copies_stay_few_in_both_directions() {
    let run = counting(300_000);
    let mut nearby = Nearby::default();
    for position in (0..300_000).step_by(700) {
        nearby.at(run.recording(), position).unwrap();
        assert!(nearby.positions().count() <= 64);
    }
}

#[test]
fn a_fork_that_nobody_changes_repeats_its_parent() {
    for_random_samples(300, |random, sample| {
        let recording = sample.run.recording();
        let events = recording.events().to_vec();
        for _ in 0..6 {
            let start = random.below(recording.end() + 1);
            let mut fork = sample.run.fork_at(start).unwrap();
            assert_eq!(fork.position(), start);
            // Until something was changed by hand.
            let edit = events
                .iter()
                .find(|(at, event)| *at > start && matches!(event, Event::Edit(_)));
            let end = edit.map_or(recording.end(), |e| e.0);
            loop {
                let limit = random.below(300).min(end - fork.position());
                fork.run(limit);
                let now = fork.position();
                if !events.iter().any(|e| e.0 == now) {
                    assert!(fork.machine() == &recording.at(now).unwrap());
                    assert_eq!(fork.recording().output(), recording.output_at(now).unwrap());
                }
                if now == end {
                    break;
                }
            }
            // Its own past includes that of its parent.
            let early = random.below(start + 1);
            let is_quiet = !events.iter().any(|e| e.0 == early);
            assert!(!is_quiet || fork.recording().at(early) == recording.at(early));
        }
        assert!(
            sample.run.machine() == &sample.direct,
            "a parent stays as it is"
        );
        assert_eq!(recording.events(), events);
    });
}

#[test]
fn the_events_of_a_recording_are_enough_to_repeat_it() {
    for_random_samples(100, |_, sample| {
        let recording = sample.run.recording();
        let start = recording.at(recording.start());
        // Events at the start have happened in that state already.
        if recording.events().first().is_some_and(|e| e.0 == 0) {
            return;
        }
        let events = recording.events().iter().cloned();
        let again = Execution::repeat(start.unwrap(), events, recording.end()).unwrap();
        assert!(again.machine() == sample.run.machine());
        assert_eq!(again.recording().events(), recording.events());
    });
}

/// The last step that wrote, as a look through everything that happened finds it.
fn slow_last_step(sample: &Sample, location: Location, position: u64) -> Option<usize> {
    let steps = &sample.log.steps[..position as usize];
    steps.iter().rposition(|done| match location {
        Location::Register { hart, index } => done.hart == hart && done.registers.contains(&index),
        Location::Control { hart, index } => done.hart == hart && done.controls.contains(&index),
        Location::Memory { addr, size } => done.accesses.iter().any(|a| {
            let bytes = a.addr..a.addr + u64::from(a.size);
            let writes = !matches!(
                a.kind,
                AccessKind::Load | AccessKind::DeviceLoad | AccessKind::Input
            );
            writes && (addr..addr + u64::from(size)).any(|b| bytes.contains(&b))
        }),
    })
}

/// The last write, by a step or an edit, found in the same way.
fn slow_last_write(sample: &Sample, location: Location, position: u64) -> WrittenBy {
    let step = slow_last_step(sample, location, position);
    let mut events = sample.run.recording().events().iter();
    let edit = events.rfind(|(at, event)| {
        let hit = match (event, location) {
            (
                Event::Edit(Edit::Register {
                    hart: of,
                    index: a,
                    value: _,
                }),
                Location::Register { hart, index: b },
            ) => (*of, *a) == (hart, b),
            (
                Event::Edit(Edit::Control {
                    hart: of,
                    index: a,
                    value: _,
                }),
                Location::Control { hart, index: b },
            ) => (*of, *a) == (hart, b),
            (Event::Edit(Edit::Memory { addr: a, bytes }), Location::Memory { addr, size }) => {
                (0..bytes.len() as u64).any(|i| (addr..addr + u64::from(size)).contains(&(a + i)))
            }
            _ => false,
        };
        hit && *at <= position
    });
    match (step, edit) {
        (Some(step), Some(edit)) if edit.0 > step as u64 => WrittenBy::Edit(edit.0),
        (Some(step), _) => WrittenBy::Step(step as u64),
        (None, Some(edit)) => WrittenBy::Edit(edit.0),
        (None, None) => WrittenBy::Initial,
    }
}

#[test]
fn searches_find_what_a_look_at_every_step_finds() {
    for_random_samples(150, |random, sample| {
        let recording = sample.run.recording();
        let steps = &sample.log.steps;
        for _ in 0..12 {
            let position = random.below(recording.end() + 1);
            let location = random_location(random, sample.direct.harts());
            assert_eq!(
                recording.last_write(location, position),
                Some(slow_last_write(&sample, location, position)),
                "{location:?} at {position}"
            );

            // In parts of any length, a search finds the same.
            let in_parts = |random: &mut Random, sought| {
                let mut search = recording.search(sought, 0..position);
                loop {
                    if let Some(found) = search.run(1 + random.below(40)) {
                        break found.map(|step| step as usize);
                    }
                }
            };
            let before = &steps[..position as usize];
            let wrote = in_parts(random, Sought::Write(location));
            let expected = slow_last_step(&sample, location, position);
            assert_eq!(wrote, expected, "{location:?} at {position}");
            let pc = RAM_BASE + 4 * random.below(100);
            let fetched = in_parts(random, Sought::Fetch(pc));
            let expected = before.iter().rposition(|s| s.fetches.contains(&pc));
            assert_eq!(fetched, expected, "{pc:#x} before {position}");
            let trapped = in_parts(random, Sought::Trap(|trap| trap.interrupt));
            assert_eq!(trapped, before.iter().rposition(|s| s.interrupted));

            let places = Breakpoints {
                code: [RAM_BASE + 4 * random.below(100)].into(),
                watches: vec![Watch {
                    addr: DATA + random.below(80),
                    size: random.below(6),
                    accesses: random.pick(&[Accesses::Reads, Accesses::Writes, Accesses::All]),
                }],
            };
            let watch = places.watches[0];
            let access = |step: usize| {
                steps[step].accesses.iter().copied().find(|a| {
                    let reads = matches!(
                        a.kind,
                        AccessKind::Load | AccessKind::DeviceLoad | AccessKind::Input
                    );
                    let wanted = match watch.accesses {
                        Accesses::Reads => reads,
                        Accesses::Writes => !reads,
                        Accesses::All => true,
                    };
                    let bytes = a.addr..a.addr + u64::from(a.size);
                    wanted && (watch.addr..watch.addr + watch.size).any(|b| bytes.contains(&b))
                })
            };
            let here = |step: usize| places.code.contains(&steps[step].pc);
            let hit = |step: usize| {
                let access = access(step);
                let there = access.is_some() || here(step);
                there.then_some((step as u64, access))
            };
            // Both can be the same step. Running on, its breakpoint is met
            // first; looking back, its access.
            let before = (0..position as usize).rev().find_map(hit);
            let found = recording.last_hit(position, &places);
            assert_eq!(found.map(|h| h.step), before.map(|h| h.0));
            let found = recording.next_hit(position, &places);
            let next = (position as usize..steps.len())
                .find(|&step| step as u64 > position && here(step) || access(step).is_some());
            // The machine may stand at a breakpoint now, with no step from there yet.
            let now = position < recording.end() && places.code.contains(&sample.direct.pc());
            let next = next.or(now.then_some(steps.len()));
            assert_eq!(found.map(|h| h.step), next.map(|step| step as u64));

            let pc = RAM_BASE + 4 * random.below(60);
            let back = (0..position as usize).rev().find(|&i| steps[i].pc == pc);
            assert_eq!(
                recording.rfind(position, |m| m.pc() == pc),
                back.map(|i| i as u64)
            );
            let ahead = (position as usize..steps.len()).find(|&i| steps[i].pc == pc);
            let found = recording.find(position, |m| m.pc() == pc);
            match ahead {
                Some(ahead) => assert_eq!(found, Some(ahead as u64)),
                // The last state has no step of its own.
                None => assert!(found.is_none_or(|at| at == recording.end())),
            }
        }
    });
}

fn no_symbols() -> std::sync::Arc<crate::Symbols> {
    Default::default()
}

#[test]
fn a_trace_knows_every_state_and_write_of_its_window() {
    for_random_samples(120, |random, sample| {
        let recording = sample.run.recording();
        let start = random.below(recording.end() + 1);
        let end = start + random.below(recording.end() - start + 1);
        let trace = Trace::new(recording, start..end, no_symbols()).unwrap();
        assert_eq!((trace.begin(), trace.end()), (start, end));
        assert!(end == recording.end() || trace.state(end + 1).is_none());
        assert!(
            start == 0
                || trace
                    .last_write(Location::Register { hart: 0, index: 1 }, start - 1)
                    .is_none()
        );
        for _ in 0..10 {
            let position = start + random.below(end - start + 1);
            let machine = recording.at(position).unwrap();
            let state = trace.state(position).unwrap();
            assert!(trace.machine(position).unwrap() == machine);
            assert_eq!((state.hart(), state.pc()), (machine.hart(), machine.pc()));
            for hart in 0..machine.harts() {
                for register in 0..32 {
                    assert_eq!(
                        state.register_of(hart, register),
                        machine.register_of(hart, register)
                    );
                }
            }
            let (mut seen, mut expected) = ([0; 90], [0; 90]);
            assert!(state.read(DATA - 3, &mut seen) && machine.read(DATA - 3, &mut expected));
            assert_eq!(seen, expected);

            let location = random_location(random, machine.harts());
            let write = slow_last_write(&sample, location, position);
            let expected = match write {
                WrittenBy::Initial if start == 0 => write,
                WrittenBy::Step(at) if at >= start => write,
                WrittenBy::Edit(at) if at >= start => write,
                _ => WrittenBy::Earlier,
            };
            assert_eq!(trace.last_write(location, position), Some(expected));
            let steps = trace.writes(location);
            let mut at = position;
            let mut last_steps = steps.iter().rev().skip_while(|&&s| s >= position);
            // Without edits in between, one follows from the other.
            while let Some(WrittenBy::Step(step)) = trace.last_write(location, at) {
                assert_eq!(last_steps.next(), Some(&step));
                at = step;
            }
        }
        for position in start..end {
            let step = trace.step(position).unwrap();
            let done = &sample.log.steps[position as usize];
            assert_eq!((step.pc, &step.accesses), (done.pc, &done.accesses));
            assert_eq!((step.hart, step.next), (done.hart, done.next));
            let registers: Vec<_> = step.registers.iter().map(|r| r.0).collect();
            assert_eq!(registers, done.registers);
        }
    });
}

fn random_location(random: &mut Random, harts: u8) -> Location {
    let hart = random_hart(random, harts);
    match random.below(4) {
        0 => Location::Register {
            hart,
            index: random.pick(&[1, 6, 10, 30, 3]),
        },
        1 => Location::Control { hart, index: 0x340 },
        _ => Location::Memory {
            addr: DATA + random.below(80),
            size: random.pick(&[1, 2, 4, 8]),
        },
    }
}

#[test]
fn a_trace_that_grows_equals_one_made_at_once() {
    for seed in 0..120 {
        let mut random = Random(seed);
        let harts = seed as u8 % 3 + 1;
        let machine = random_machine(&mut random, harts);
        let mut run = Execution::new(machine);
        run.set_spacing(50);
        run.run(random.below(50));
        let start = run.position();
        let mut grown = Trace::new(run.recording(), start..start, no_symbols()).unwrap();
        for _ in 0..80 {
            let input = random_input(&mut random, harts);
            if !matches!(run.run(random.below(5)), Stop::Limit) || random.chance(5) {
                assert!(run.send(input));
            }
            if random.chance(5) {
                run.edit(random_edit(&mut random, harts)).unwrap();
            }
            if random.chance(2) {
                grown.extend(run.recording());
                assert_eq!(grown.end(), run.position());
            }
        }
        grown.extend(run.recording());
        let whole = Trace::new(run.recording(), start..run.position(), no_symbols()).unwrap();
        assert_eq!(grown.stores(), whole.stores());
        assert_eq!(grown.written_words(), whole.written_words());
        assert_eq!(grown.inputs(), whole.inputs());
        assert_eq!(grown.max_depth(), whole.max_depth());
        for hart in 0..harts {
            for depth in 0..=whole.max_depth() {
                let frames = |trace: &Trace<Machine>| trace.frames(hart, depth).collect::<Vec<_>>();
                assert_eq!(frames(&grown), frames(&whole), "seed {seed}");
            }
        }
        for position in start..=run.position() {
            assert_eq!(grown.step(position), whole.step(position));
            let location = random_location(&mut random, harts);
            assert_eq!(
                grown.origin(location, position),
                whole.origin(location, position)
            );
            let state = |trace: &Trace<Machine>| trace.machine(position).unwrap();
            assert!(position % 16 != 0 || state(&grown) == state(&whole));
        }
    }
}

/// Bytes of a register or of a piece of memory.
fn size(location: Location, machine: &Machine) -> u8 {
    match location {
        Location::Memory { size, .. } => size,
        _ => machine.isa().word,
    }
}

#[test]
fn a_copy_has_the_low_bytes_of_its_original() {
    for_random_samples(80, |random, sample| {
        let recording = sample.run.recording();
        let trace = Trace::new(recording, 0..recording.end(), no_symbols()).unwrap();
        for _ in 0..40 {
            let position = random.below(recording.end() + 1);
            let hops = trace.origin(random_location(random, sample.direct.harts()), position);
            assert!(!hops.is_empty());
            for pair in hops.windows(2) {
                assert_eq!(pair[0].via, Via::Copy);
                assert!(pair[0].position > pair[1].position);
                let common = size(pair[0].location, &sample.direct)
                    .min(size(pair[1].location, &sample.direct));
                // A signed load of a byte may be all that is known of it.
                let low = u64::MAX >> (64 - 8 * u32::from(common.min(1)));
                assert_eq!(pair[0].value & low, pair[1].value & low);
            }
        }
    });
}

#[test]
fn compare_finds_what_a_look_at_every_step_finds() {
    for_random_samples(120, |random, sample| {
        let recording = sample.run.recording();
        let start = random.below(recording.end() + 1);
        let mut fork = sample.run.fork_at(start).unwrap();
        if random.chance(2) {
            let _ = fork.edit(random_edit(random, sample.direct.harts()));
        } else {
            let answer = Input::Answer(random.below(100));
            assert!(fork.replace_answer(answer));
        }
        fork.run(random.below(2000));
        let found = compare(recording, fork.recording()).unwrap();

        let end = recording.end().min(fork.position());
        let trace = |of| Trace::new(of, 0..end, no_symbols()).unwrap();
        let (a, b) = (trace(recording), trace(fork.recording()));
        let shared = found.shared.unwrap();
        assert!(shared >= start.min(end));
        // Steps before it are the same, and it is the last such position that
        // the events tell of.
        let effect = |trace: &Trace<Machine>, position| {
            let mut step = trace.step(position).unwrap();
            step.next = 0;
            step
        };
        let differs = |&position: &u64| effect(&a, position) != effect(&b, position);
        let pc = |trace: &Trace<Machine>, position| {
            let state = trace.state(position).unwrap();
            (state.hart(), state.pc())
        };
        let split = (0..=end).find(|&p| pc(&a, p) != pc(&b, p));
        let diverged = (0..end).find(differs);
        assert_eq!(found.diverged, diverged);
        assert!(diverged.is_none_or(|at| at >= shared));
        assert_eq!(found.split, split.and_then(|p| p.checked_sub(1)));
        assert_eq!(found.end.equal, sample.run.machine() == fork.machine());
        let (x, y) = (sample.run.machine(), fork.machine());
        for hart in 0..x.harts() {
            let mut listed = found.end.harts.iter().filter(|h| h.hart == hart);
            let listed = listed.next().cloned().unwrap_or_default();
            let pcs = (x.pc_of(hart), y.pc_of(hart));
            assert_eq!(listed.pc, (pcs.0 != pcs.1).then_some(pcs));
            let values = |r| (r, x.register_of(hart, r), y.register_of(hart, r));
            let differ = (0..32).map(values).filter(|(_, x, y)| x != y);
            assert!(listed.registers.into_iter().eq(differ));
        }
        assert_eq!(
            found.output,
            recording.output() != fork.recording().output()
        );
    });
}

#[test]
fn a_recording_and_a_trace_know_the_same_calls() {
    for_random_samples(120, |random, sample| {
        let recording = sample.run.recording();
        for _ in 0..5 {
            let position = random.below(recording.end() + 1);
            let trace = Trace::new(recording, 0..position, no_symbols()).unwrap();
            let stack = recording.call_stack(position, &no_symbols()).unwrap();
            assert_eq!(stack, trace.call_stack(position));
        }
    });
}

/// Writes down where it is asked, and may cancel the search there.
struct Listener<'a> {
    asked: Vec<(u64, u64)>,
    cancel_at: Option<(u64, &'a Progress)>,
}

impl Observer<Machine> for Listener<'_> {
    fn stop(&mut self, machine: &Machine) -> bool {
        if let Some((at, progress)) = self.cancel_at
            && at == machine.position()
        {
            progress.cancel();
        }
        self.asked
            .push((machine.position(), machine.pc_of(machine.hart())));
        false
    }
}

#[test]
fn a_look_back_listens_to_whole_stretches_from_the_last_to_the_first() {
    for_random_samples(150, |random, sample| {
        let recording = sample.run.recording();
        let mut nearby = Nearby::default();
        let arrivals: Vec<u64> = recording.events().iter().map(|e| e.0).collect();
        for _ in 0..6 {
            let end = random.below(recording.end() + 1);
            let start = random.below(end + 1);
            let observer = || Listener {
                asked: vec![],
                cancel_at: None,
            };
            let mut parts = vec![];
            let found = recording.look_back(start..end, &mut nearby, None, observer, |part| {
                parts.push(part.asked);
                None::<()>
            });
            assert_eq!(found, Ok(None));
            let mut next = end;
            for part in &parts {
                let (first, last) = (part[0].0, part[part.len() - 1].0);
                assert_eq!(last, next, "in {start}..{end}");
                assert!(first == start || !arrivals.contains(&first), "at {first}");
                // The one at the end is asked before something arrives there.
                for &(position, pc) in &part[..part.len() - 1] {
                    assert_eq!(pc, sample.log.steps[position as usize].pc, "at {position}");
                }
                next = first;
            }
            assert!(next == start || start == end, "{next}, not {start}");
        }
    });
}

#[test]
fn a_look_back_for_writes_passes_over_nothing_that_wrote() {
    for_random_samples(150, |random, sample| {
        let recording = sample.run.recording();
        let mut nearby = Nearby::default();
        for _ in 0..12 {
            let position = random.below(recording.end() + 1);
            let watches = [(); 2].map(|()| Watch {
                addr: DATA + random.below(80),
                size: 1 + random.below(6),
                accesses: Accesses::Writes,
            });
            let places = Breakpoints {
                code: [].into(),
                watches: watches.to_vec(),
            };
            let observer = || Lookout::new(&places, false, 0, position);
            let hit = |lookout: Lookout| lookout.hit().map(|hit| hit.step);
            let range = 0..position;
            let found = recording.look_back(range, &mut nearby, Some(&watches), observer, hit);
            let slow = watches.map(|watch| {
                let (addr, size) = (watch.addr, watch.size as u8);
                slow_last_step(&sample, Location::Memory { addr, size }, position)
            });
            let slow = slow.into_iter().flatten().max().map(|step| step as u64);
            assert_eq!(found, Ok(slow), "{watches:?} before {position}");
        }
    });
}

#[test]
fn a_look_back_that_was_cancelled_tells_how_far_it_was_complete() {
    let given_up = std::cell::Cell::new(0);
    for_random_samples(150, |random, sample| {
        for _ in 0..6 {
            let progress = std::sync::Arc::new(Progress::default());
            let recording = sample.run.recording().with_progress(progress.clone());
            let end = random.below(recording.end() + 1);
            let cancel_at = Some((random.below(end + 1), &*progress));
            let observer = || Listener {
                asked: vec![],
                cancel_at,
            };
            let mut heard = end;
            let mut nearby = Nearby::default();
            let found = recording.look_back(0..end, &mut nearby, None, observer, |part| {
                assert_eq!(part.asked[part.asked.len() - 1].0, heard);
                heard = part.asked[0].0;
                None::<()>
            });
            match found {
                Ok(_) => assert_eq!(heard, 0),
                Err(complete) => {
                    assert_eq!(complete, heard);
                    given_up.set(given_up.get() + 1);
                }
            }
        }
    });
    assert!(given_up.get() > 100, "{} were given up", given_up.get());
}

#[test]
fn a_look_back_over_one_step_repeats_few_steps() {
    const STEPS: u64 = 3_000_000;
    let run = counting(STEPS);
    let recording = run.recording();
    let mut nearby = Nearby::default();
    nearby.at(recording, STEPS).unwrap();
    let first = recording.replayed();
    for end in (STEPS - 1000..STEPS).rev() {
        let observer = || Listener {
            asked: vec![],
            cancel_at: None,
        };
        let asked = |part: Listener| Some(part.asked.len());
        let found = recording.look_back(end - 1..end, &mut nearby, None, observer, asked);
        assert_eq!(found, Ok(Some(2)));
    }
    let each = (recording.replayed() - first) / 1000;
    assert!(each < 1000, "{each} steps for each");
}

#[test]
fn a_look_back_takes_an_observer_that_has_heard_enough() {
    /// Stops there.
    struct Until(u64, bool);
    impl Observer<Machine> for Until {
        fn stop(&mut self, machine: &Machine) -> bool {
            self.1 = machine.position() == self.0;
            self.1
        }
    }
    let run = counting(3_000_000);
    for at in [10, 2_999_990] {
        let mut nearby = Nearby::default();
        let observer = || Until(at, false);
        let stopped = |until: Until| until.1.then_some(());
        let recording = run.recording();
        let found = recording.look_back(0..3_000_000, &mut nearby, None, observer, stopped);
        assert_eq!(found, Ok(Some(())), "at {at}");
    }
}
