//! Several harts in one machine.

use lemu::{
    Access, Computer, Config, Edit, Execution, Input, Location, Machine, Observer, OnHart, Page,
    Sought, Step, Stop, Trap, Wait, WrittenBy,
    history::Nearby,
    riscv::{Ebreak, RAM_BASE, Turns, Xlen},
};

const DATA: u64 = RAM_BASE + 0x1000;

const NOP: u32 = 0x13;
const WFI: u32 = 0x1050_0073;
const STAY: u32 = 0x0000_006f; // j .
const MRET: u32 = 0x3020_0073;
const LOAD_RESERVED: u32 = 0x1004_32af; // lr.d t0, (s0)
const STORE_CONDITIONAL: u32 = 0x18b4_332f; // sc.d t1, a1, (s0)
const STORE: u32 = 0x00b4_3023; // sd a1, 0(s0)
const LOAD: u32 = 0x0004_3603; // ld a2, 0(s0)

const S0: u8 = 8;
const T1: u8 = 6;
const A1: u8 = 11;
const A2: u8 = 12;

const MSTATUS: u16 = 0x300;
const MIE: u16 = 0x304;
const MTVEC: u16 = 0x305;
const MEPC: u16 = 0x341;

/// Interrupts in `mie`.
const SOFTWARE: u64 = 1 << 3;
const TIMER: u64 = 1 << 7;
/// The registers for them.
const MSIP: u64 = 0x0200_0000;
const MTIMECMP: u64 = 0x0200_4000;

/// Adds one to the word at `s0` + 64, 200 times, while it holds the lock at
/// `s0`. Hart 0 ends the run with the sum once two harts are done.
#[rustfmt::skip]
const LOCKED: &[u32] = &[
    0x0c80_0493, // addi s1, zero, 200
    0x0010_0293, // 3: li t0, 1
    0x0c54_232f, // 1: amoswap.w.aq t1, t0, (s0)
    0xfe03_1ee3, // bnez t1, 1b
    0x0404_2383, // lw t2, 64(s0)
    0x0013_8393, // addi t2, t2, 1
    0x0474_2023, // sw t2, 64(s0)
    0x0004_2023, // sw zero, 0(s0)
    0x0140_0e13, // li t3, 20
    0xfffe_0e13, // 2: addi t3, t3, -1
    0xfe0e_1ee3, // bnez t3, 2b
    0xfff4_8493, // addi s1, s1, -1
    0xfc04_9ae3, // bnez s1, 3b
    0x0010_0293, // li t0, 1
    0x0804_0913, // addi s2, s0, 128
    0x0059_202f, // amoadd.w zero, t0, (s2)
    0x0005_1063, // 4: bnez a0, 4b
    0x0009_2283, // lw t0, 0(s2)
    0x0020_0313, // li t1, 2
    0xfe62_9ae3, // bne t0, t1, 4b
    0x0404_2503, // lw a0, 64(s0)
    0x0010_0073, // ebreak
];
/// The same, but another hart can take the lock between the load that finds it
/// free and the store.
#[rustfmt::skip]
const BROKEN: &[u32] = &[
    0x0c80_0493, // addi s1, zero, 200
    0x0010_0293, // 3: li t0, 1
    0x0004_2303, // 1: lw t1, 0(s0)
    0xfe03_1ee3, // bnez t1, 1b
    0x0054_2023, // sw t0, 0(s0)
    0x0404_2383, // lw t2, 64(s0)
    0x0013_8393, // addi t2, t2, 1
    0x0474_2023, // sw t2, 64(s0)
    0x0004_2023, // sw zero, 0(s0)
    0x0140_0e13, // li t3, 20
    0xfffe_0e13, // 2: addi t3, t3, -1
    0xfe0e_1ee3, // bnez t3, 2b
    0xfff4_8493, // addi s1, s1, -1
    0xfc04_98e3, // bnez s1, 3b
    0x0010_0293, // li t0, 1
    0x0804_0913, // addi s2, s0, 128
    0x0059_202f, // amoadd.w zero, t0, (s2)
    0x0005_1063, // 4: bnez a0, 4b
    0x0009_2283, // lw t0, 0(s2)
    0x0020_0313, // li t1, 2
    0xfe62_9ae3, // bne t0, t1, 4b
    0x0404_2503, // lw a0, 64(s0)
    0x0010_0073, // ebreak
];
/// Adds one to the number at `s0`, 20 times, and leaves a copy beside it. Hart 0
/// ends the run with the sum once three harts are done.
#[rustfmt::skip]
const COUNT: &[u32] = &[
    0x0140_0493, // li s1, 20
    0x1004_32af, // 1: lr.d t0, (s0)
    0x0012_8293, // addi t0, t0, 1
    0x0054_3423, // sd t0, 8(s0)
    0x1854_332f, // sc.d t1, t0, (s0)
    0xfe03_18e3, // bnez t1, 1b
    0xfff4_8493, // addi s1, s1, -1
    0xfe04_94e3, // bnez s1, 1b
    0x0010_0293, // li t0, 1
    0x0104_0913, // addi s2, s0, 16
    0x0059_202f, // amoadd.w zero, t0, (s2)
    0x0005_1063, // 2: bnez a0, 2b
    0x0009_2283, // lw t0, 0(s2)
    0x0030_0313, // li t1, 3
    0xfe62_9ae3, // bne t0, t1, 2b
    0x0004_3503, // ld a0, 0(s0)
    0x0010_0073, // ebreak
];

fn config(harts: u8, turns: Turns) -> Config {
    Config {
        harts,
        turns,
        xlen: Xlen::Rv64,
        ebreak: Ebreak::Halt,
        supervisor: true,
        pmp: 16,
        ..Config::default()
    }
}

fn equal(mean: u32) -> Turns {
    Turns { mean, seed: None }
}

/// All harts are about to execute the same instructions, with `s0` at [`DATA`].
fn machine(config: Config, code: &[u32]) -> Machine {
    let mut machine = Machine::new(config).unwrap();
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &image));
    for hart in 0..machine.harts() {
        machine.set_register_of(hart, S0, DATA);
    }
    machine
}

/// A hart makes steps, and no other does.
fn steps(machine: &mut Machine, hart: u8, steps: u64) {
    if machine.harts() > 1 {
        assert!(machine.send(Input::Turn { hart, steps }));
    }
    for _ in 0..steps {
        assert_eq!(machine.hart(), hart);
        assert_eq!(machine.step(), Ok(()));
    }
}

/// The harts that make the next steps.
fn order(machine: &mut Machine, steps: usize) -> Vec<u8> {
    let step = |_| {
        let hart = machine.hart();
        machine.step().unwrap();
        hart
    };
    (0..steps).map(step).collect()
}

fn word(machine: &Machine, addr: u64) -> u64 {
    let mut bytes = [0; 8];
    assert!(machine.read(addr, &mut bytes));
    u64::from_le_bytes(bytes)
}

#[test]
fn every_hart_begins_at_the_entry_and_knows_its_number() {
    let mut m = machine(config(3, equal(2)), &[0xf140_2673, NOP, NOP, STAY]); // csrr a2, mhartid
    assert_eq!(m.harts(), 3);
    assert_eq!(order(&mut m, 8), [0, 0, 1, 1, 2, 2, 0, 0]);
    for hart in 0..3 {
        assert_eq!(m.register_of(hart, 10), hart.into());
        assert_eq!(m.register_of(hart, A2), hart.into());
        assert_eq!(m.control_of(hart, 0xf14), Some(hart.into()));
    }
    assert_eq!(m.pc_of(1), RAM_BASE + 8);
    assert_eq!(m.position(), 8);

    for (harts, mean) in [(0, 1), (9, 1), (2, 0)] {
        assert!(Machine::new(config(harts, equal(mean))).is_err());
    }
}

#[test]
fn the_seed_decides_the_order_of_the_harts() {
    let run = |seed| {
        let turns = Turns {
            mean: 10,
            seed: Some(seed),
        };
        order(&mut machine(config(3, turns), &[STAY]), 30_000)
    };
    let one = run(1);
    assert_eq!(one, run(1));
    assert_ne!(one, run(2));
    // From 1 to 19 steps, each length about as often as the others.
    let turns: Vec<_> = one.chunk_by(|a, b| a == b).collect();
    let mut lengths = [0; 20];
    for turn in &turns[..turns.len() - 1] {
        lengths[turn.len()] += 1;
    }
    assert!(
        lengths[1..].iter().all(|count| (100..220).contains(count)),
        "{lengths:?}"
    );
    assert!((2850..3150).contains(&turns.len()));
    assert!(
        turns
            .windows(2)
            .all(|pair| (pair[0][0] + 1) % 3 == pair[1][0])
    );
}

#[test]
fn an_input_gives_the_turn_to_a_hart() {
    let mut m = machine(config(3, equal(4)), &[STAY]);
    assert_eq!(order(&mut m, 2), [0, 0]);
    assert!(m.send(Input::Turn { hart: 2, steps: 3 }));
    // After it come the others in their order, with whole turns.
    assert_eq!(order(&mut m, 9), [2, 2, 2, 0, 0, 0, 0, 1, 1]);
    // It may be the hart that has the turn already.
    assert!(m.send(Input::Turn { hart: 1, steps: 1 }));
    assert_eq!(order(&mut m, 2), [1, 2]);
    assert!(m.send(Input::Turns(equal(2))));
    assert_eq!(order(&mut m, 4), [2, 2, 0, 0]);
    let before = m.clone();
    assert!(m.send(Input::Turn { hart: 2, steps: 0 }));
    assert!(m == before);
    assert!(!m.send(Input::Turn { hart: 3, steps: 1 }));
    assert!(!m.send(Input::Turns(equal(0))));
    assert!(m == before);

    let mut alone = machine(config(1, equal(4)), &[STAY]);
    assert!(!alone.send(Input::Turn { hart: 0, steps: 1 }));
    assert!(!alone.send(Input::Turns(equal(4))));
}

const SWAP: u32 = 0x08b4_262f; // amoswap.w a2, a1, (s0)
const BACK: u32 = 0xffdf_f06f; // j to the instruction before

#[test]
fn a_hart_that_finds_a_lock_taken_gives_its_turn_away() {
    // The value that is there already, compared as wide as it is stored.
    let taken = 0xffff_ffff_0000_0001;
    let mut m = machine(config(3, equal(100)), &[SWAP, BACK]);
    for hart in 0..3 {
        m.set_register_of(hart, A1, taken);
    }
    // The first one gets the lock, and tries again.
    assert_eq!(order(&mut m, 9), [0, 0, 0, 1, 2, 0, 0, 1, 1]);

    // A turn that was given ends as well, but not one without an end.
    assert!(m.send(Input::Turn { hart: 2, steps: 50 }));
    assert_eq!(order(&mut m, 4), [2, 2, 0, 0]);
    assert!(m.send(Input::Turn {
        hart: 1,
        steps: u64::MAX
    }));
    assert_eq!(order(&mut m, 200), [1; 200]);

    // If the others sleep, it goes on itself.
    let mut m = machine(config(2, equal(100)), &[SWAP, BACK, WFI]);
    m.set_pc_of(1, RAM_BASE + 8);
    steps(&mut m, 1, 1);
    assert_eq!(order(&mut m, 20), [0; 20]);
}

/// A program that does little but ask for locks. Its registers are `s0` for the
/// locks, `s2` for the interrupts of all harts, and `a0` to `a3`.
fn locks(random: &mut impl FnMut(u64) -> u64, rv64: bool) -> Vec<u32> {
    const LENGTH: u64 = 32;
    let mut code = vec![];
    for at in 0..LENGTH {
        let value = |random: &mut dyn FnMut(u64) -> u64| [0, 10, 11, 12, 13][random(5) as usize];
        let (rd, rs) = (value(&mut *random), value(&mut *random));
        let place = 8 * random(3) as u32;
        code.push(match random(20) {
            // amoswap.w or .d rd, rs, (s0)
            0..=8 => {
                let wide = u32::from(rv64 && random(2) == 0);
                0x0800_202f | rs << 20 | 8 << 15 | wide << 12 | rd << 7
            }
            9..=11 => (random(3) as u32) << 20 | rs << 15 | rd << 7 | 0x13, // addi
            12 => place << 20 | 8 << 15 | 2 << 12 | rd << 7 | 0x03,         // lw
            13 | 14 => rs << 20 | 8 << 15 | 2 << 12 | place << 7 | 0x23,    // sw
            // sw to an interrupt of some hart
            15 => rs << 20 | 18 << 15 | 2 << 12 | (4 * random(8) as u32) << 7 | 0x23,
            16 if random(4) == 0 => WFI,
            // bne to anywhere in the program, or jal
            kind => {
                let to = (4 * random(LENGTH) as i32 - 4 * at as i32) as u32;
                if kind < 19 {
                    let low = (to >> 1 & 15) << 8 | (to >> 11 & 1) << 7;
                    let high = (to >> 12 & 1) << 31 | (to >> 5 & 63) << 25;
                    high | rs << 20 | rd << 15 | 1 << 12 | low | 0x63
                } else {
                    let high = (to >> 20 & 1) << 31 | (to >> 1 & 0x3ff) << 21;
                    high | (to >> 11 & 1) << 20 | (to >> 12 & 0xff) << 12 | 0x6f
                }
            }
        });
    }
    code.push(0xf81f_f06f); // j to the first one
    code
}

#[test]
fn turns_that_end_at_locks_are_the_same_however_a_machine_is_run() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) % n
    };
    let (mut given, mut slept, mut trapped) = (0, 0, 0);
    for round in 0..if cfg!(debug_assertions) { 100 } else { 2000 } {
        let harts = 1 + random(8) as u8;
        let rv64 = random(3) != 0;
        let turns = Turns {
            mean: 1 + random(40) as u32,
            seed: (random(4) != 0).then_some(round),
        };
        let mut config = config(harts, turns);
        config.xlen = if rv64 { Xlen::Rv64 } else { Xlen::Rv32 };
        let mut start = machine(config, &locks(&mut random, rv64));
        for hart in 0..harts {
            start.set_register_of(hart, 18, MSIP);
            assert!(start.set_control_of(hart, MIE, SOFTWARE));
            // Some take the interrupts, the first one of each hart, and begin again.
            if random(2) == 0 {
                assert!(start.set_control_of(hart, MTVEC, RAM_BASE));
                assert!(start.set_control_of(hart, MSTATUS, 1 << 3));
            }
            for register in 10..14 {
                start.set_register_of(hart, register, random(3));
            }
        }
        let limit = 400;
        let mut whole = start.clone();
        let stop = whole.run(limit);
        slept += u32::from(stop != Stop::Limit);

        // Each step by a copy, which remembers nothing.
        let mut single = start.clone();
        let mut states = vec![single.clone()];
        while single.position() < whole.position() {
            single = single.clone();
            let next = single.hart();
            let step = Step::take(&mut single).unwrap();
            assert_eq!(step.hart, next, "round {round}");
            let failed = matches!(step.inst, Some((raw, _)) if raw & 0xf800_007f == 0x0800_002f)
                && matches!(&step.accesses[..], [old, new] if old.value == new.value);
            given += u32::from(failed && single.hart() != next);
            trapped += u32::from(step.trap.is_some());
            states.push(single.clone());
        }
        assert!(single == whole, "round {round}: single steps");

        let mut parts = start.clone();
        while parts.position() < whole.position() {
            parts.run((1 + random(30)).min(limit - parts.position()));
            let same = &states[parts.position() as usize];
            assert!(parts == *same, "round {round}: at {}", parts.position());
        }

        let mut observed = start.clone();
        let mut heard = Heard::default();
        assert_eq!(observed.run_with(limit, &mut heard), stop);
        assert!(observed == whole, "round {round}: observed");

        // With turns given from outside, and repeated from any position.
        let mut run = Execution::new(start);
        for _ in 0..random(6) {
            let steps = [1, 7, 100, u64::MAX][random(4) as usize];
            let turn = Input::Turn {
                hart: random(harts.into()) as u8,
                steps,
            };
            assert_eq!(run.schedule(random(limit), turn), harts > 1);
        }
        let mut live = vec![];
        while run.position() < limit && run.run(1) == Stop::Limit {
            live.push(run.machine().clone());
        }
        let mut nearby = Nearby::default();
        for _ in 0..if live.is_empty() { 0 } else { 8 } {
            let machine = &live[random(live.len() as u64) as usize];
            let position = machine.position();
            let past = run.recording();
            // A turn that arrives there is part of the past, but `live` is from before.
            if past.events().iter().any(|event| event.0 == position) {
                continue;
            }
            assert!(
                past.at(position).unwrap() == *machine,
                "round {round}: replay"
            );
            assert!(nearby.at(past, position).unwrap() == *machine);
        }
    }
    let told = format!("{given} {slept} {trapped}");
    assert!(given > 2000 / 20 && slept > 0 && trapped > 0, "{told}");
}

#[test]
fn a_hart_that_sleeps_gets_no_turns_until_something_wakes_it() {
    let mut m = machine(config(3, equal(2)), &[WFI, STAY]);
    for hart in 0..3 {
        assert!(m.set_control_of(hart, MIE, SOFTWARE));
    }
    m.set_pc_of(1, RAM_BASE + 4);
    // The first one gives its turn away at once.
    assert_eq!(order(&mut m, 6), [0, 1, 1, 2, 1, 1]);
    // It has no effect to give it the turn.
    let before = m.clone();
    assert!(m.send(Input::Turn { hart: 0, steps: 5 }));
    assert!(m == before);
    // Another hart wakes it, which shows when the turn changes.
    m.set_register_of(1, S0, MSIP + 8);
    m.set_register_of(1, A1, 1);
    assert!(m.write(RAM_BASE + 0x100, &0x00b4_2023u32.to_le_bytes())); // sw a1, 0(s0)
    m.set_pc_of(1, RAM_BASE + 0x100);
    assert!(m.write(RAM_BASE + 0x104, &STAY.to_le_bytes()));
    assert_eq!(order(&mut m, 6), [1, 1, 2, 2, 1, 1]);
    // From outside, too. Then it goes on whenever somebody lets it.
    assert!(m.send(Input::Interrupt { hart: 0, cause: 3 }));
    assert!(m.send(Input::Turn { hart: 0, steps: 1 }));
    assert_eq!(order(&mut m, 1), [0]);
    assert!(!m.send(Input::Interrupt { hart: 3, cause: 3 }));
}

#[test]
fn if_all_sleep_the_clock_moves_on_to_the_first_timer() {
    let mut m = machine(config(3, equal(100)), &[WFI, STAY]);
    for hart in 0..3 {
        assert!(m.set_control_of(hart, MIE, SOFTWARE));
    }
    let nobody = m.clone();
    // Hart 2 waits for the first timer, and hart 0 for a later one. That of hart
    // 1 would be earlier, but it does not listen.
    for (hart, time) in [(0, 9000u64), (1, 100), (2, 5000)] {
        store(&mut m, MTIMECMP + 8 * hart, time);
    }
    for hart in [0, 2] {
        assert!(m.set_control_of(hart, MIE, TIMER));
    }
    assert_eq!(order(&mut m, 3), [0, 1, 2]);
    assert_eq!((m.time(), m.hart()), (5000, 2));
    // It stays awake, so the clock goes on step by step.
    assert_eq!(m.run(200), Stop::Limit);
    assert_eq!((m.time(), m.hart()), (5020, 2));

    let mut m = nobody;
    assert_eq!(m.run(100), Stop::Waiting(Wait::Interrupt));
    assert_eq!((m.position(), m.hart()), (3, 2));
    assert!(m.send(Input::Turn { hart: 1, steps: 1 }));
    assert_eq!(m.run(100), Stop::Waiting(Wait::Interrupt));
    assert!(m.send(Input::Interrupt { hart: 1, cause: 3 }));
    assert_eq!(m.hart(), 1);
    assert_eq!(m.run(100), Stop::Limit);
}

/// A store as by a program, by a machine of its own that has the same devices.
fn store(machine: &mut Machine, addr: u64, value: u64) {
    let hart = machine.hart();
    let before = (machine.pc(), machine.register(S0), machine.register(A1));
    let at = RAM_BASE + 0x800;
    assert!(machine.write(at, &STORE.to_le_bytes()));
    machine.set_pc(at);
    machine.set_register(S0, addr);
    machine.set_register(A1, value);
    steps(machine, hart, 1);
    machine.set_pc_of(hart, before.0);
    machine.set_register_of(hart, S0, before.1);
    machine.set_register_of(hart, A1, before.2);
}

/// What a store-conditional gives after a load-reserved of the same hart, with
/// something between them.
fn conditional(mut between: impl FnMut(&mut Machine)) -> u64 {
    let mut m = machine(
        config(2, equal(1000)),
        &[LOAD_RESERVED, STORE_CONDITIONAL, STORE, STAY],
    );
    m.set_pc_of(1, RAM_BASE + 8);
    steps(&mut m, 0, 1);
    let mut copy = m.clone();
    between(&mut m);
    steps(&mut m, 0, 1);
    // A copy has the same reservations.
    between(&mut copy);
    steps(&mut copy, 0, 1);
    assert!(m == copy);
    m.register_of(0, T1)
}

#[test]
fn a_store_of_another_hart_ends_a_reservation() {
    assert_eq!(conditional(|_| {}), 0);
    // To the bytes themselves, even of the value that is there.
    assert_eq!(conditional(|m| steps(m, 1, 1)), 1);
    // Next to them, and in part.
    let other = |addr: u64| {
        conditional(|m| {
            m.set_register_of(1, S0, addr);
            steps(m, 1, 1);
        })
    };
    let found = [DATA - 8, DATA - 7, DATA + 7, DATA + 8].map(other);
    assert_eq!(found, [0, 1, 1, 0]);
    // Something from outside counts, wherever it comes from.
    assert_eq!(conditional(|m| assert!(m.write(DATA + 4, &[0]))), 1);
    assert_eq!(conditional(|m| assert!(m.write(DATA + 8, &[0]))), 0);
    // A turn of another hart alone does not matter.
    assert_eq!(
        conditional(|m| {
            m.set_pc_of(1, RAM_BASE + 12);
            steps(m, 1, 5);
        }),
        0
    );
}

#[test]
fn the_reservations_of_all_harts_are_kept_apart() {
    let mut m = machine(
        config(3, equal(1000)),
        &[LOAD_RESERVED, STORE_CONDITIONAL, STAY],
    );
    m.set_register_of(2, S0, DATA + 8);
    for hart in 0..3 {
        steps(&mut m, hart, 1);
    }
    // The first one that stores wins, but only over the one at the same place.
    for hart in [1, 0, 2] {
        steps(&mut m, hart, 1);
    }
    let results = [0, 1, 2].map(|hart| m.register_of(hart, T1));
    assert_eq!(results, [1, 0, 0]);
}

#[test]
fn a_mark_in_a_page_table_ends_a_reservation_unless_the_step_is_undone() {
    const ROOT: u64 = RAM_BASE + 0x10_0000;
    const PORT: u64 = 0x1000_0000;
    // Hart 0 reserves an entry of the page table, by which hart 1 loads. The
    // hart marks the page there.
    let run = |to: u64, answer: bool| {
        let code = [LOAD_RESERVED, STORE_CONDITIONAL, 0x0004_a603, STAY]; // lw a2, 0(s1)
        let mut m = machine(config(2, equal(1000)), &code);
        let leaf = |to: u64, flags: u64| (to >> 12 << 10 | flags).to_le_bytes();
        assert!(m.write(ROOT + 2 * 8, &leaf(RAM_BASE, 0xcf)));
        assert!(m.write(ROOT + 8, &leaf(to, 0x7)));
        m.set_register_of(0, S0, ROOT + 8);
        for (control, value) in [
            (0x3b0, u64::MAX), // everything is allowed
            (0x3a0, 0x1f),
            (0x180, 8 << 60 | ROOT >> 12),
        ] {
            assert!(m.set_control_of(1, control, value));
        }
        assert!(m.set_privilege_of(1, 1));
        m.set_pc_of(1, RAM_BASE + 8);
        let offset = if to == 0 { PORT } else { 0x2000 };
        m.set_register_of(1, 9, 1 << 30 | offset);
        steps(&mut m, 0, 1);
        assert!(m.send(Input::Turn { hart: 1, steps: 1 }));
        if answer {
            assert!(m.send(Input::Answer(1)));
        }
        let before = m.clone();
        let stop = m.run(1);
        if !answer && to == 0 {
            // The load did not happen, and neither did the mark.
            assert!(matches!(stop, Stop::Waiting(Wait::Answer { .. })));
            assert!(m == before);
        } else {
            assert_eq!(stop, Stop::Limit);
            assert_eq!(word(&m, ROOT + 8) & 1 << 6, 1 << 6);
        }
        steps(&mut m, 0, 1);
        m.register_of(0, T1)
    };
    // A gigabyte of RAM or of devices.
    assert_eq!(run(RAM_BASE, false), 1);
    assert_eq!(run(0, true), 1);
    assert_eq!(run(0, false), 0);
}

#[test]
fn memory_is_protected_for_each_hart_by_itself() {
    // Everybody loads the same address in user mode. The first entry of the
    // odd ones forbids it, the second one allows everything else. A load from
    // elsewhere comes first, because a hart begins its turn without knowing
    // where it finds what others have remembered.
    let mut m = machine(config(4, equal(3)), &[MRET, 0x0004_b683, LOAD, STAY]); // ld a3, 0(s1)
    assert!(m.write(DATA, &7u64.to_le_bytes()));
    for hart in 0..4 {
        m.set_register_of(hart, 9, RAM_BASE);
        let first = if hart % 2 == 1 { 0x18 } else { 0x1f };
        for (control, value) in [
            (0x3b0, DATA >> 2 | 0x1ff), // 4 KiB
            (0x3b1, u64::MAX),
            (0x3a0, 0x1f << 8 | first),
            (MSTATUS, 0),
            (MEPC, RAM_BASE + 4),
            (MTVEC, RAM_BASE + 12),
        ] {
            assert!(m.set_control_of(hart, control, value));
        }
    }
    assert_eq!(m.run(12), Stop::Limit);
    for hart in 0..4 {
        let expected = if hart % 2 == 1 {
            (0, Some(5))
        } else {
            (7, Some(0))
        };
        let found = (m.register_of(hart, A2), m.control_of(hart, 0x342));
        assert_eq!(found, expected, "{hart}");
    }
    // A change for one of them does not change the others.
    assert!(m.set_control_of(0, 0x3a0, 0x1f18));
    for hart in [0, 2] {
        m.set_pc_of(hart, RAM_BASE + 4);
        steps(&mut m, hart, 2);
    }
    assert_eq!(
        [0, 2].map(|hart| m.control_of(hart, 0x342)),
        [Some(5), Some(0)]
    );
}

#[test]
fn each_hart_counts_its_own_instructions() {
    let mut m = machine(config(2, equal(1000)), &[STAY]);
    let counts = |m: &Machine| [0, 1].map(|hart| m.control_of(hart, 0xb02).unwrap());
    steps(&mut m, 0, 10);
    steps(&mut m, 1, 3);
    assert_eq!(counts(&m), [10, 3]);
    steps(&mut m, 0, 5);
    assert_eq!(counts(&m), [15, 3]);
    // An edit holds from the next instruction of that hart on.
    assert!(m.set_control_of(1, 0xb02, 100));
    assert_eq!(counts(&m), [15, 100]);
    steps(&mut m, 1, 2);
    assert_eq!(counts(&m), [15, 102]);
    // The cycles are those of the machine.
    assert_eq!([0, 1].map(|hart| m.control_of(hart, 0xb00)), [Some(20); 2]);
}

#[test]
fn a_hart_can_be_changed_while_another_one_has_the_turn() {
    let mut m = machine(config(3, equal(5)), &[STAY]);
    m.run(2);
    let before = m.clone();
    m.set_register_of(2, A1, 9);
    assert!(m.set_control_of(2, 0x340, 8));
    assert!(m.set_privilege_of(2, 0));
    m.set_pc_of(2, DATA);
    assert_eq!((m.hart(), m.privilege(), m.pc()), (0, 3, RAM_BASE));
    let found = (m.register_of(2, A1), m.control_of(2, 0x340), m.pc_of(2));
    assert_eq!(found, (9, Some(8), DATA));
    assert_eq!([0, 1, 2].map(|hart| m.privilege_of(hart)), [3, 3, 0]);
    // Nothing else is different.
    m.set_register_of(2, A1, 0);
    assert!(m.set_control_of(2, 0x340, 0) && m.set_privilege_of(2, 3));
    m.set_pc_of(2, RAM_BASE);
    assert!(m == before);
    assert_eq!(order(&mut m, 4), [0, 0, 0, 1]);
}

/// `OnHart` gives access to the machine, too, whose short names mean the hart that
/// makes the next step. None of them may come through.
#[test]
fn a_hart_is_shown_as_it_is_whoever_has_the_turn() {
    // Both use the same address, for memory of their own.
    const ADDR: u64 = 0x4000_0000;
    struct Expected {
        satp: u64,
        privilege: u8,
        page: Page,
    }
    let config = Config {
        pmp: 0,
        ..config(2, equal(3))
    };
    let mut m = machine(config, &[NOP, NOP, STAY]);
    let expected = [(0, 0x8000_0000, true), (1, 0xc000_0000, false)].map(|(hart, addr, user)| {
        let table = DATA + 0x1000 * u64::from(hart);
        // One page of 1 GiB, with every right.
        let entry: u64 = addr >> 2 | if user { 0xdf } else { 0xcf };
        assert!(m.write(table + 8, &entry.to_le_bytes()));
        let satp = 8 << 60 | table >> 12;
        let privilege = if user { 0 } else { 1 };
        assert!(m.set_control_of(hart, 0x180, satp));
        assert!(m.set_privilege_of(hart, privilege));
        m.set_register_of(hart, A1, 100 + u64::from(hart));
        m.set_pc_of(hart, ADDR + 4 * u64::from(hart));
        Expected {
            satp,
            privilege,
            page: Page { addr, user },
        }
    });
    let controls = m.controls();
    for next in 0..2 {
        assert!(m.send(Input::Turn {
            hart: next,
            steps: 1
        }));
        assert_eq!(OnHart::next(&m).hart(), next);
        // Which there are does not depend on the hart.
        assert_eq!(m.controls(), controls);
        for (hart, expected) in (0..).zip(&expected) {
            let on = OnHart::new(&m, hart);
            assert_eq!(on.hart(), hart);
            assert_eq!(on.pc(), ADDR + 4 * u64::from(hart));
            assert_eq!(on.register(A1), 100 + u64::from(hart));
            assert_eq!(on.registers()[usize::from(A1)], 100 + u64::from(hart));
            assert_eq!(on.control(0x180), Some(expected.satp));
            assert_eq!(on.privilege(), expected.privilege);
            assert_eq!(on.translate(ADDR), Some(expected.page.addr));
            assert_eq!(on.page(ADDR), Some(expected.page));
            assert_eq!(on.address_space(), Some(expected.satp));
        }
    }
}

#[test]
fn a_hart_sees_what_another_one_writes_to_its_code() {
    let mut m = machine(config(2, equal(1000)), &[NOP, STAY]);
    m.set_register_of(0, S0, RAM_BASE);
    // addi a2, a2, 1; j .
    m.set_register_of(0, A1, 0x0000_006f_0016_0613);
    assert!(m.write(RAM_BASE + 8, &STORE.to_le_bytes()));
    steps(&mut m, 1, 1);
    m.set_pc_of(1, RAM_BASE);
    m.set_pc_of(0, RAM_BASE + 8);
    steps(&mut m, 0, 1);
    steps(&mut m, 1, 1);
    assert_eq!(m.register_of(1, A2), 1);
}

#[test]
fn the_timer_device_has_registers_for_each_hart() {
    let mut m = machine(config(3, equal(1000)), &[STAY]);
    for hart in 0..3u8 {
        store(
            &mut m,
            MTIMECMP + 8 * u64::from(hart),
            100 * u64::from(hart + 1),
        );
    }
    let lines = |m: &Machine| [0, 1, 2].map(|hart| m.control_of(hart, 0x344).unwrap());
    assert_eq!(lines(&m), [0; 3]);
    m.run(2000 - m.position());
    assert_eq!(lines(&m), [TIMER, TIMER, 0]);
    // One doubleword has the software interrupts of two harts.
    store(&mut m, MSIP, 1 << 32);
    assert_eq!(lines(&m), [TIMER, TIMER | SOFTWARE, 0]);
    store(&mut m, MSIP + 8, 1);
    assert_eq!(lines(&m), [TIMER, TIMER | SOFTWARE, SOFTWARE]);
    // There is no hart 3, and nothing for it.
    let hart = m.hart();
    assert!(m.write(DATA, &LOAD.to_le_bytes()));
    for (addr, cause) in [
        (MTIMECMP + 16, 0),
        (MSIP + 8, 0),
        (MTIMECMP + 24, 5),
        (MSIP + 16, 5),
    ] {
        assert!(m.set_control_of(hart, 0x342, 0));
        assert!(m.set_control_of(hart, MTVEC, RAM_BASE));
        m.set_register_of(hart, S0, addr);
        m.set_pc_of(hart, DATA);
        steps(&mut m, hart, 1);
        assert_eq!(m.control_of(hart, 0x342), Some(cause), "{addr:#x}");
    }
}

/// What two harts count with a lock.
fn counted(lock: &[u32], turns: Turns) -> u64 {
    match machine(config(2, turns), lock).run(10_000_000) {
        Stop::Halted(count) => count,
        stop => panic!("{stop:?}"),
    }
}

#[test]
fn random_turns_show_a_broken_lock_and_never_blame_a_good_one() {
    let mut wrong = 0;
    for seed in 0..30 {
        for mean in [1, 7, 30, 100] {
            let turns = Turns {
                mean,
                seed: Some(seed),
            };
            assert_eq!(counted(LOCKED, turns), 400);
            wrong += u32::from(counted(BROKEN, turns) != 400);
        }
    }
    assert!(wrong > 60, "{wrong}");
    assert_eq!(counted(LOCKED, equal(1)), 400);
}

#[test]
fn copies_and_runs_in_parts_come_to_the_same_end() {
    for (mean, seed) in [(1, None), (3, None), (3, Some(5)), (40, Some(6))] {
        let start = machine(config(3, Turns { mean, seed }), COUNT);
        let mut whole = start.clone();
        assert_eq!(whole.run(100_000), Stop::Halted(60));
        // The copies begin without anything remembered, and one of them at each
        // position runs to the end.
        let mut parts = start;
        while parts.position() < whole.position() {
            let mut copy = parts.clone();
            assert!(copy == parts);
            copy.run(100_000);
            assert!(copy == whole, "{mean} {seed:?} from {}", parts.position());
            parts.run(1);
        }
        assert!(parts == whole);
    }
}

#[test]
fn harts_that_sleep_change_nothing_for_the_one_that_runs() {
    // wfi; csrrwi zero, mie, 0; j .
    let code = [WFI, 0x3040_5073, STAY];
    let run = |harts| {
        let mut m = machine(config(harts, Turns::default()), &code);
        assert!(m.set_control(MIE, TIMER));
        store(&mut m, MTIMECMP, 1234);
        for hart in 1..harts {
            m.set_pc_of(hart, RAM_BASE);
        }
        // The others fall asleep first.
        for hart in 1..harts {
            steps(&mut m, hart, 1);
        }
        let slept = m.position();
        assert_eq!(m.run(5000), Stop::Limit);
        let registers = *m.registers();
        (m.time() - slept / 10, m.pc(), registers, word(&m, DATA))
    };
    let alone = run(1);
    assert_eq!(alone, run(3));
}

#[test]
fn a_hart_is_asleep_until_an_interrupt_that_it_listens_to_is_pending() {
    const DUE: u64 = 200;
    let mut m = machine(config(2, Turns::default()), &[STAY, WFI, STAY]);
    m.set_pc_of(1, RAM_BASE + 4);
    assert!(m.set_control_of(1, MIE, TIMER));
    store(&mut m, MTIMECMP + 8, DUE);
    assert!(!m.is_asleep(1));
    steps(&mut m, 1, 1);
    assert_eq!(m.pc_of(1), RAM_BASE + 8);
    assert!(m.is_asleep(1) && !m.is_asleep(0));
    // Only the timer counts for it, also before it gets a turn again.
    assert!(m.send(Input::Interrupt { hart: 1, cause: 3 }));
    let turn = Input::Turn {
        hart: 0,
        steps: 100 * DUE,
    };
    assert!(m.send(turn));
    while m.time() < DUE + 10 {
        assert_eq!(m.is_asleep(1), m.time() < DUE, "at {}", m.time());
        assert_eq!((m.step(), m.hart()), (Ok(()), 0));
    }
}

/// What a run tells an observer, with the hart of each step.
#[derive(Clone, Default, PartialEq, Debug)]
struct Heard {
    /// Asked about last: position and hart.
    now: (u64, u8),
    /// By position: hart, address, and the registers and stores.
    steps: Vec<Told>,
    /// How often another hart than expected was announced.
    announced: u32,
}

#[derive(Clone, Default, PartialEq, Debug)]
struct Told {
    position: u64,
    hart: u8,
    pc: u64,
    registers: Vec<(u8, u64)>,
    stores: Vec<u64>,
    trapped: bool,
}

impl Heard {
    /// That of the step from the present position.
    fn step(&mut self) -> &mut Told {
        let (position, hart) = self.now;
        if self
            .steps
            .last()
            .is_none_or(|step| step.position != position)
        {
            self.steps.push(Told {
                position,
                hart,
                ..Told::default()
            });
        }
        self.steps.last_mut().unwrap()
    }
}

impl Observer<Machine> for Heard {
    fn stop(&mut self, machine: &Machine) -> bool {
        self.now = (machine.position(), machine.hart());
        false
    }
    fn hart(&mut self, hart: u8, pc: u64) {
        assert_ne!(hart, self.now.1);
        self.now.1 = hart;
        self.announced += 1;
        self.step().pc = pc;
    }
    fn fetch(&mut self, pc: u64, _: u32, _: u8) {
        let step = self.step();
        assert!(
            step.pc == 0 || step.pc == pc,
            "the wrong address was announced"
        );
        step.pc = pc;
    }
    fn register(&mut self, index: u8, value: u64) {
        self.step().registers.push((index, value));
    }
    fn access(&mut self, access: Access) {
        if access.kind.writes() {
            self.step().stores.push(access.addr);
        }
    }
    fn trap(&mut self, _: Trap, _: u64) {
        self.step().trapped = true;
    }
}

/// Each hart sleeps, notes that it woke, and sleeps again. Interrupts come from
/// outside, for one hart after the other in no order.
fn woken(harts: u8) -> (Execution<Machine>, Heard) {
    // The software interrupt of supervisor mode, which a program can clear:
    // wfi; addi a2, a2, 1; sd a2, 0(s0); csrw mip, zero; j wfi; and the handler
    // that is never entered, because interrupts are off
    let code = [WFI, 0x0016_0613, 0x00c4_3023, 0x3440_1073, 0xff1f_f06f];
    let turns = Turns {
        mean: 3,
        seed: Some(4),
    };
    let mut m = machine(config(harts, turns), &code);
    for hart in 0..harts {
        assert!(m.set_control_of(hart, MIE, 1 << 1));
        m.set_register_of(hart, S0, DATA + 8 * u64::from(hart));
    }
    let mut run = Execution::new(m);
    let mut position = 0;
    for i in 0..200u64 {
        let hart = (i * i / 3 % u64::from(harts)) as u8;
        position += i % 17;
        assert!(run.schedule(position, Input::Interrupt { hart, cause: 1 }));
        if i % 5 == 0 && harts > 1 {
            // It keeps its position, even if all sleep before.
            assert!(run.schedule(position + 1, Input::Turn { hart, steps: i % 4 }));
        }
    }
    let mut heard = Heard::default();
    assert_eq!(
        run.run_with(5000, &mut heard),
        Stop::Waiting(Wait::Interrupt)
    );
    (run, heard)
}

#[test]
fn a_run_and_its_replay_tell_the_same_about_every_hart() {
    let (run, heard) = woken(3);
    assert!(heard.announced > 20, "{}", heard.announced);
    let end = run.position();
    assert_eq!(heard.steps.len() as u64, end);
    let past = run.recording();
    let mut again = Heard::default();
    assert!(past.replay(0, end, &mut again).unwrap() == *run.machine());
    assert_eq!(heard.steps, again.steps);
    let mut nearby = Nearby::default();
    for position in (0..end).rev().step_by(7) {
        // Whose step it was is what the state before says.
        let step = &heard.steps[position as usize];
        let before = past.at(position).unwrap();
        assert_eq!((before.hart(), before.pc()), (step.hart, step.pc));
        assert!(nearby.at(past, position).unwrap() == before);
        let taken = Step::take(&mut before.clone()).unwrap();
        assert_eq!((taken.hart, taken.pc), (step.hart, step.pc));
        assert_eq!(taken.registers, step.registers);
    }
    // A fork at any position repeats the rest.
    for position in (0..end).step_by(11) {
        let mut fork = run.fork_at(position).unwrap();
        let mut rest = Heard::default();
        fork.run_with(5000, &mut rest);
        assert!(fork.machine() == run.machine(), "{position}");
        let steps = &rest.steps[..];
        assert_eq!(steps, &heard.steps[position as usize..]);
    }
}

#[test]
fn a_step_knows_the_hart_that_an_input_woke() {
    let mut m = machine(config(2, equal(100)), &[WFI, STAY]);
    for hart in 0..2 {
        assert!(m.set_control_of(hart, MIE, SOFTWARE));
    }
    assert!(m.write(RAM_BASE + 0x100, &WFI.to_le_bytes()));
    m.set_pc_of(1, RAM_BASE + 0x100);
    let mut run = Execution::new(m);
    assert_eq!(run.run(9), Stop::Waiting(Wait::Interrupt));
    assert_eq!((run.position(), run.machine().hart()), (2, 1));
    assert!(run.schedule(5, Input::Interrupt { hart: 0, cause: 3 }));
    let mut step = Step {
        hart: 1,
        pc: run.machine().pc(),
        ..Step::default()
    };
    assert_eq!(run.run_with(1, &mut step), Stop::Limit);
    assert_eq!((step.hart, step.pc), (0, RAM_BASE + 4));
}

#[test]
fn a_turn_does_not_come_early_because_all_sleep() {
    let mut m = machine(config(2, equal(100)), &[WFI, NOP, NOP, STAY]);
    for hart in 0..2 {
        assert!(m.set_control_of(hart, MIE, SOFTWARE));
    }
    let mut run = Execution::new(m);
    assert!(run.schedule(5, Input::Turn { hart: 1, steps: 1 }));
    assert!(run.schedule(9, Input::Interrupt { hart: 1, cause: 3 }));
    assert!(run.schedule(9, Input::Interrupt { hart: 0, cause: 3 }));
    assert_eq!(run.run(20), Stop::Limit);
    let events: Vec<_> = run.recording().events().iter().map(|e| e.0).collect();
    // Both sleep at position 2. One interrupt is enough to get to the turn.
    assert_eq!(events, [2, 5, 9]);
    // With nothing but turns to come, it sleeps on.
    let mut run = run.fork_at(0).unwrap();
    run.forget_schedule();
    assert!(run.schedule(5, Input::Turn { hart: 1, steps: 1 }));
    assert_eq!(run.run(20), Stop::Waiting(Wait::Interrupt));
    assert_eq!(run.scheduled().count(), 1);
}

#[test]
fn searches_tell_the_harts_apart() {
    let (run, heard) = woken(3);
    let past = run.recording();
    let end = run.position();
    let last = |before: u64, did: &dyn Fn(&Told) -> bool| {
        let steps = &heard.steps[..before as usize];
        let found = steps.iter().rfind(|step| did(step));
        found.map_or(WrittenBy::Initial, |step| WrittenBy::Step(step.position))
    };
    for position in (0..=end).step_by(5) {
        for hart in 0..3 {
            let register = Location::Register { hart, index: A2 };
            let expected = last(position, &|step| {
                step.hart == hart && step.registers.len() == 1
            });
            assert_eq!(past.last_write(register, position), Some(expected));
            let mut search = past.search(Sought::Write(register), 0..position);
            let found = std::iter::repeat_with(|| search.run(10)).flatten().next();
            let found = found.unwrap().map_or(WrittenBy::Initial, WrittenBy::Step);
            assert_eq!(found, expected);
            let addr = DATA + 8 * u64::from(hart);
            let memory = Location::Memory { addr, size: 8 };
            let expected = last(position, &|step| step.stores.contains(&addr));
            assert_eq!(past.last_write(memory, position), Some(expected));
            let found = past.last_access(position, |access| access.addr == addr);
            let found = found.map_or(WrittenBy::Initial, WrittenBy::Step);
            assert_eq!(found, expected);
        }
    }
    let stored = |machine: &Machine| word(machine, DATA + 8) == 2;
    let (first, final_) = (
        past.find(0, stored).unwrap(),
        past.rfind(end, stored).unwrap(),
    );
    assert!(first < final_);
    assert!(stored(&past.at(first).unwrap()) && !stored(&past.at(first - 1).unwrap()));
    assert!(stored(&past.at(final_).unwrap()) && !stored(&past.at(final_ + 1).unwrap()));
}

#[test]
fn an_execution_of_several_harts_can_be_built_again() {
    let (mut run, _) = woken(2);
    run.edit(Edit::Pc {
        hart: 1,
        value: RAM_BASE + 4,
    })
    .unwrap();
    assert!(run.send(Input::Turns(equal(2))));
    run.run(7);
    let past = run.recording();
    let events = past.events().iter().cloned();
    let again = Execution::repeat(past.first().clone(), events, run.position()).unwrap();
    assert!(again.machine() == run.machine());
}

/// Which steps fetch, trap and write control registers, and whose they are.
#[derive(Default)]
struct Kinds {
    now: (u64, u8),
    fetches: Vec<(u64, u64)>,
    traps: Vec<(u64, u64)>,
    /// Position, hart and register.
    controls: Vec<(u64, u8, u16)>,
}

impl Observer<Machine> for Kinds {
    fn stop(&mut self, machine: &Machine) -> bool {
        self.now = (machine.position(), machine.hart());
        false
    }
    fn fetch(&mut self, pc: u64, _: u32, _: u8) {
        self.fetches.push((self.now.0, pc));
    }
    fn control(&mut self, index: u16, _: u64) {
        self.controls.push((self.now.0, self.now.1, index));
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.traps.push((self.now.0, trap.cause));
    }
}

#[test]
fn searches_for_control_registers_instructions_and_traps_know_several_harts() {
    const MSCRATCH: u16 = 0x340;
    const CALL: u64 = 11;
    // Hart 0 begins at the first instruction, hart 1 at the third one, which is
    // not a part of the loop of hart 0:
    // csrw mscratch, a2; j .-4; csrw sscratch, a2; ecall
    let code = [0x3406_1073, 0xffdf_f06f, 0x1406_1073, 0x0000_0073];
    let turns = Turns {
        mean: 4,
        seed: Some(3),
    };
    let mut m = machine(config(2, turns), &code);
    for hart in 0..2 {
        assert!(m.set_control_of(hart, MTVEC, RAM_BASE + 8));
    }
    m.set_pc_of(1, RAM_BASE + 8);
    let mut run = Execution::new(m);
    let mut kinds = Kinds::default();
    assert_eq!(run.run_with(300, &mut kinds), Stop::Limit);
    let past = run.recording();
    let search = |sought, before| {
        let mut search = past.search(sought, 0..before);
        std::iter::repeat_with(|| search.run(7)).flatten().next()
    };
    for before in 0..=300 {
        for hart in 0..2 {
            for index in [MSCRATCH, 0x140, MEPC, MSTATUS] {
                let location = Location::Control { hart, index };
                let mut steps = kinds.controls.iter();
                let wanted = |c: &&(u64, u8, u16)| c.0 < before && (c.1, c.2) == (hart, index);
                let expected = steps.rfind(wanted).map(|c| c.0);
                assert_eq!(search(Sought::Write(location), before), Some(expected));
                let written = expected.map_or(WrittenBy::Initial, WrittenBy::Step);
                assert_eq!(past.last_write(location, before), Some(written));
            }
        }
        for pc in (RAM_BASE..RAM_BASE + 20).step_by(4) {
            let mut steps = kinds.fetches.iter();
            let expected = steps.rfind(|f| f.0 < before && f.1 == pc).map(|f| f.0);
            assert_eq!(search(Sought::Fetch(pc), before), Some(expected));
        }
        let mut steps = kinds.traps.iter();
        let expected = steps.rfind(|t| t.0 < before && t.1 == CALL).map(|t| t.0);
        let found = search(Sought::Trap(|trap| trap.cause == CALL), before);
        assert_eq!(found, Some(expected));
    }
    // Both harts have written something, and only one of them has trapped.
    let wrote = |hart, index| kinds.controls.iter().any(|c| (c.1, c.2) == (hart, index));
    assert!(wrote(0, MSCRATCH) && wrote(1, 0x140) && wrote(1, MEPC));
    assert!(!wrote(1, MSCRATCH) && !wrote(0, MEPC));
}
