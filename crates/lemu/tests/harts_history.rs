//! What the past says about several harts that call functions.

use lemu::{
    Breakpoints, Computer, Config, Edit, Execution, Frame, HartDifference, Input, Location,
    Machine, Recording, Stepper, Stop, Symbol, SymbolKind, Symbols, Trace, Via, compare,
    compare_machines,
    riscv::{Ebreak, RAM_BASE, Turns, Xlen},
};
use std::sync::Arc;

const DATA: u64 = RAM_BASE + 0x1000;
/// Each hart and thread has a page for its stack, below this and further on.
const STACKS: u64 = RAM_BASE + 0x10000;

const SP: u8 = 2;
const A1: u8 = 11;
const A2: u8 = 12;
const S2: u8 = 18;

const MIE: u16 = 0x304;
const MTVEC: u16 = 0x305;
const MEPC: u16 = 0x341;
const MSTATUS: u16 = 0x300;
const MINSTRET: u16 = 0xb02;

/// Every load from here waits for an answer.
const PORT: u64 = 0x1000_0000;

/// Calls `sum` for ever, which calls itself `a1` times and then asks the
/// handler of traps, which calls `answer`.
#[rustfmt::skip]
const NESTED: &[u32] = &[
    0x0005_8513, // main: mv a0, a1
    0x0080_00ef, // jal sum
    0xff9f_f06f, // j main
    0xff01_0113, // sum: addi sp, sp, -16
    0x0011_3023, // sd ra, 0(sp)
    0x0005_0863, // beqz a0, 1f
    0xfff5_0513, // addi a0, a0, -1
    0xff1f_f0ef, // jal sum
    0x0080_006f, // j 2f
    0x0000_0073, // 1: ecall
    0x0001_3083, // 2: ld ra, 0(sp)
    0x0101_0113, // addi sp, sp, 16
    0x0000_8067, // ret
    0xff01_0113, // handler: addi sp, sp, -16
    0x0011_3023, // sd ra, 0(sp)
    0x01c0_00ef, // jal answer
    0x3410_22f3, // csrr t0, mepc
    0x0042_8293, // addi t0, t0, 4
    0x3412_9073, // csrw mepc, t0
    0x0001_3083, // ld ra, 0(sp)
    0x0101_0113, // addi sp, sp, 16
    0x3020_0073, // mret
    0x0016_0613, // answer: addi a2, a2, 1
    0x0000_8067, // ret
];
const NESTED_NAMES: &[(&str, u64, u64)] = &[
    ("main", 0, 12),
    ("sum", 12, 40),
    ("handler", 52, 36),
    ("answer", 88, 8),
];

/// Every hart takes the one thread there is, if it is free, and goes on with it by
/// `swtch`. The thread gives itself back in the middle of two calls, and the next
/// hart takes it from there. As in xv6, the lock at `s4` is held until the thread
/// has been set aside. `s2` is where a hart keeps its own stack pointer and return
/// address, `s3` the same for the thread.
#[rustfmt::skip]
const TRAVELLING: &[u32] = &[
    0x0010_0313, // scheduler: li t1, 1
    0x0c6a_22af, // 1: amoswap.w.aq t0, t1, (s4)
    0xfe02_9ee3, // bnez t0, 1b
    0x0009_0513, // mv a0, s2
    0x0009_8593, // mv a1, s3
    0x04c0_00ef, // jal swtch
    0x0a0a_202f, // amoswap.w.rl zero, zero, (s4)
    0xfe5f_f06f, // j scheduler
    0x0080_00ef, // thread: jal outer
    0xffdf_f06f, // j thread
    0xff01_0113, // outer: addi sp, sp, -16
    0x0011_3023, // sd ra, 0(sp)
    0x0100_00ef, // jal inner
    0x0001_3083, // ld ra, 0(sp)
    0x0101_0113, // addi sp, sp, 16
    0x0000_8067, // ret
    0xff01_0113, // inner: addi sp, sp, -16
    0x0011_3023, // sd ra, 0(sp)
    0x0009_8513, // mv a0, s3
    0x0009_0593, // mv a1, s2
    0x0100_00ef, // jal swtch
    0x0001_3083, // ld ra, 0(sp)
    0x0101_0113, // addi sp, sp, 16
    0x0000_8067, // ret
    0x0025_3023, // swtch: sd sp, 0(a0)
    0x0015_3423, // sd ra, 8(a0)
    0x0005_b103, // ld sp, 0(a1)
    0x0085_b083, // ld ra, 8(a1)
    0x0000_8067, // ret
];
const TRAVELLING_NAMES: &[(&str, u64, u64)] = &[
    ("scheduler", 0, 32),
    ("thread", 32, 8),
    ("outer", 40, 24),
    ("inner", 64, 32),
    ("swtch", 96, 20),
];

/// Calls `nap` for ever, in which the hart sleeps until an interrupt comes, and
/// `count` after it. The first step after a sleep is a return.
#[rustfmt::skip]
const SLEEPY: &[u32] = &[
    0x00c0_00ef, // main: jal nap
    0x0140_00ef, // jal count
    0xff9f_f06f, // j main
    0x3440_1073, // nap: csrw mip, zero
    0x1050_0073, // wfi
    0x0000_8067, // ret
    0x0016_0613, // count: addi a2, a2, 1
    0x0000_8067, // ret
];
const SLEEPY_NAMES: &[(&str, u64, u64)] = &[("main", 0, 12), ("nap", 12, 12), ("count", 24, 8)];

/// Calls `ask` for ever, which loads from the port at `s2`. An interrupt calls
/// `answer` from its handler.
#[rustfmt::skip]
const ASKING: &[u32] = &[
    0x0080_00ef, // main: jal ask
    0xffdf_f06f, // j main
    0x0009_2683, // ask: lw a3, 0(s2)
    0x0000_8067, // ret
    0xff01_0113, // handler: addi sp, sp, -16
    0x0011_3023, // sd ra, 0(sp)
    0x3440_1073, // csrw mip, zero
    0x0100_00ef, // jal answer
    0x0001_3083, // ld ra, 0(sp)
    0x0101_0113, // addi sp, sp, 16
    0x3020_0073, // mret
    0x0016_0613, // answer: addi a2, a2, 1
    0x0000_8067, // ret
];
const ASKING_NAMES: &[(&str, u64, u64)] = &[
    ("main", 0, 8),
    ("ask", 8, 8),
    ("handler", 16, 28),
    ("answer", 44, 8),
];

/// As `TRAVELLING`, but the handler of traps switches, by a return with another
/// stack pointer. `s5` tells it whether the hart has the thread. An idle hart gives
/// the lock back once it has left the handler, if `s6` says so.
#[rustfmt::skip]
const SWITCHED_BY_TRAPS: &[u32] = &[
    0x0000_0073, // idle: ecall
    0xfe0b_0ee3, // beqz s6, idle
    0x0000_0b13, // li s6, 0
    0x0a0a_202f, // amoswap.w.rl zero, zero, (s4)
    0xff1f_f06f, // j idle
    0x0080_00ef, // thread: jal outer
    0xffdf_f06f, // j thread
    0xff01_0113, // outer: addi sp, sp, -16
    0x0011_3023, // sd ra, 0(sp)
    0x0100_00ef, // jal inner
    0x0001_3083, // ld ra, 0(sp)
    0x0101_0113, // addi sp, sp, 16
    0x0000_8067, // ret
    0x0000_0073, // inner: ecall
    0x0000_8067, // ret
    0x3410_22f3, // handler: csrr t0, mepc
    0x0042_8293, // addi t0, t0, 4
    0x020a_9863, // bnez s5, give
    0x0010_0313, // li t1, 1
    0x0c6a_232f, // amoswap.w.aq t1, t1, (s4)
    0x0003_1e63, // bnez t1, back
    0x0029_3023, // sd sp, 0(s2)
    0x0059_3423, // sd t0, 8(s2)
    0x0009_b103, // ld sp, 0(s3)
    0x0089_b283, // ld t0, 8(s3)
    0x0109_b083, // ld ra, 16(s3)
    0x0010_0a93, // li s5, 1
    0x3412_9073, // back: csrw mepc, t0
    0x3020_0073, // mret
    0x0029_b023, // give: sd sp, 0(s3)
    0x0059_b423, // sd t0, 8(s3)
    0x0019_b823, // sd ra, 16(s3)
    0x0009_3103, // ld sp, 0(s2)
    0x0089_3283, // ld t0, 8(s2)
    0x0000_0a93, // li s5, 0
    0x0010_0b13, // li s6, 1
    0xfddf_f06f, // j back
];
const SWITCHED_BY_TRAPS_NAMES: &[(&str, u64, u64)] = &[
    ("idle", 0, 20),
    ("thread", 20, 8),
    ("outer", 28, 24),
    ("inner", 52, 8),
    ("handler", 60, 88),
];

/// Hart 0 extends the low byte of `a1` with a pair of shifts and stores it. Hart 1
/// writes the same register in between, and loads what was stored.
#[rustfmt::skip]
const PASSING: &[u32] = &[
    0x0385_9513, // extend: slli a0, a1, 56
    0x4385_5513, // srai a0, a0, 56
    0x00a9_3023, // sd a0, 0(s2)
    0x0000_006f, // j .
    0x0050_0513, // load: li a0, 5
    0x0060_0513, // li a0, 6
    0x0000_0013, // nop
    0x0009_3603, // ld a2, 0(s2)
    0x0000_006f, // j .
];

/// Two places to sleep in.
#[rustfmt::skip]
const WOKEN: &[u32] = &[
    0x1050_0073, // first: wfi
    0x0000_0013, // nop
    0x0000_006f, // j .
    0x1050_0073, // second: wfi
    0x0000_0013, // nop
    0x0000_006f, // j .
];

type Names = &'static [(&'static str, u64, u64)];

fn symbols(names: Names) -> Arc<Symbols> {
    let symbols = names.iter().map(|&(name, at, size)| Symbol {
        name: name.into(),
        addr: RAM_BASE + at,
        size,
        kind: SymbolKind::Function,
    });
    let last = names.last().unwrap();
    let code = RAM_BASE..RAM_BASE + last.1 + last.2;
    Arc::new(Symbols::new(symbols, std::iter::once(code).collect()))
}

/// All harts begin at the start of the code, with stacks of their own.
fn machine(harts: u8, turns: Turns, code: &[u32]) -> Machine {
    let mut m = Machine::new(Config {
        harts,
        turns,
        xlen: Xlen::Rv64,
        supervisor: true,
        ebreak: Ebreak::Halt,
        ..Config::default()
    })
    .unwrap();
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(m.write(RAM_BASE, &image));
    for hart in 0..harts {
        m.set_register_of(hart, SP, STACKS + 0x1000 * u64::from(hart));
    }
    m
}

/// Turns of one step, and random ones of a few.
fn short_turns() -> [Turns; 3] {
    let random = |mean, seed| Turns {
        mean,
        seed: Some(seed),
    };
    [
        Turns {
            mean: 1,
            seed: None,
        },
        random(2, 1),
        random(30, 2),
    ]
}

/// The calls of a hart at a position, asked for in parts.
fn calls(past: &Recording<Machine>, position: u64, hart: u8, symbols: &Arc<Symbols>) -> Vec<Frame> {
    let mut search = past.calls_at(position, symbols).of(hart);
    let steps = 1 << (position % 9);
    std::iter::repeat_with(|| search.run(steps))
        .flatten()
        .next()
        .unwrap()
}

#[test]
fn harts_that_call_at_once_have_the_calls_of_each_one_alone() {
    let symbols = symbols(NESTED_NAMES);
    let start = |machine: &mut Machine, hart: u8, like: u8| {
        assert!(machine.set_control_of(hart, MTVEC, RAM_BASE + 52));
        // Not all go equally deep, but two of them do the same.
        machine.set_register_of(hart, A1, u64::from(like.min(1)) + 1);
        machine.set_register_of(hart, SP, STACKS + 0x1000 * u64::from(like));
    };
    // What each does by itself, step by step.
    let alone: Vec<_> = (0..3)
        .map(|like| {
            let mut m = machine(1, Turns::default(), NESTED);
            start(&mut m, 0, like);
            let mut run = Execution::new(m);
            assert_eq!(run.run(400), Stop::Limit);
            run
        })
        .collect();
    for turns in short_turns() {
        let mut m = machine(3, turns, NESTED);
        for hart in 0..3 {
            start(&mut m, hart, hart);
        }
        let mut run = Execution::new(m);
        // One is given the turn in between, too.
        for i in 0..40 {
            let turn = Input::Turn {
                hart: (i % 3) as u8,
                steps: i % 4,
            };
            assert!(run.schedule(9 * i, turn));
        }
        assert_eq!(run.run(600), Stop::Limit);
        let past = run.recording();
        // Positions at which each hart has made a step.
        let mut own: [Vec<u64>; 3] = Default::default();
        for position in 0..600 {
            for hart in 0..3u8 {
                let made = &own[usize::from(hart)];
                let frames = calls(past, position, hart, &symbols);
                let same = alone[usize::from(hart)].recording();
                let expected = calls(same, made.len() as u64, 0, &symbols);
                let shown = |frame: &Frame, call: Option<u64>| {
                    assert_eq!(frame.thread, frame.hart.into());
                    (frame.func, call, frame.trap, frame.partial)
                };
                let frames: Vec<_> = frames
                    .iter()
                    .inspect(|frame| assert_eq!(frame.hart, hart))
                    .map(|frame| shown(frame, frame.call))
                    .collect();
                let expected: Vec<_> = expected
                    .iter()
                    .map(|frame| shown(frame, frame.call.map(|call| made[call as usize])))
                    .collect();
                assert_eq!(frames, expected, "hart {hart} at {position}");
            }
            let hart = past.at(position).unwrap().hart();
            let stack = past.call_stack(position, &symbols);
            assert_eq!(stack, Some(calls(past, position, hart, &symbols)));
            own[usize::from(hart)].push(position);
        }
        assert!(own.iter().all(|steps| steps.len() > 100));
        for window in [0..600, 100..600, 171..430] {
            let alone: Vec<_> = alone
                .iter()
                .zip(&own)
                .map(|(run, made)| {
                    let first = made.partition_point(|&at| at < window.start) as u64;
                    Trace::new(run.recording(), first..400, symbols.clone()).unwrap()
                })
                .collect();
            let trace = Trace::new(past, window, symbols.clone()).unwrap();
            traces_agree(&trace, &alone, &own);
        }
        // Steps over and out end where they do for one alone, however much the
        // others call and return in between.
        let mut met = 0;
        for position in 0..300 {
            // Before the input that may arrive there and give the turn away.
            let fork = run.fork_at(position).unwrap();
            let hart = fork.machine().hart();
            let made = &own[usize::from(hart)];
            let count = made.partition_point(|&at| at < position);
            for step in [Execution::step_over, Execution::step_out] {
                let mut same = alone[usize::from(hart)].fork_at(count as u64).unwrap();
                let stop = step(&mut same, 60, &symbols);
                let Some(&last) = made.get(same.position() as usize - 1) else {
                    continue;
                };
                if stop != Stop::Met {
                    continue;
                }
                let mut live = fork.clone();
                assert_eq!(step(&mut live, 600, &symbols), Stop::Met);
                assert_eq!(live.position(), last + 1, "hart {hart} from {position}");
                met += 1;
            }
        }
        assert!(met > 300, "{met}");
    }
}

/// Compares what a trace says about each hart with a trace of that one alone.
/// `own` has the positions at which each made its steps.
fn traces_agree(trace: &Trace<Machine>, alone: &[Trace<Machine>], own: &[Vec<u64>; 3]) {
    let window = trace.begin()..trace.end();
    let shown = |frame: Frame| (frame.func, frame.trap, frame.partial);
    for (hart, alone) in (0..).zip(alone) {
        let made = &own[usize::from(hart)];
        let position = |i: u64| made.get(i as usize).copied().filter(|p| window.contains(p));
        let steps = alone.begin()..;
        for (i, at) in steps.map_while(|i| Some((i, position(i)?))) {
            let stack = trace.call_stack(at);
            assert!(stack.iter().all(|frame| frame.hart == hart));
            let calls = |stack: Vec<Frame>| stack.into_iter().map(shown).collect::<Vec<_>>();
            assert_eq!(
                calls(stack),
                calls(alone.call_stack(i)),
                "hart {hart} at {at}"
            );
            let step = |over: bool, forward| {
                let step = if over {
                    Trace::step_over
                } else {
                    Trace::step_out
                };
                (step(trace, at, forward), step(alone, i, forward))
            };
            for over in [false, true] {
                let (found, expected) = step(over, true);
                let expected = position(expected).unwrap_or(window.end);
                assert_eq!(found, expected, "hart {hart} from {at}");
                let (found, expected) = step(over, false);
                if expected > alone.begin() {
                    assert_eq!(Some(found), position(expected), "hart {hart} from {at}");
                } else {
                    // It is the start of the window or the first own step.
                    assert!(Some(found) <= position(expected));
                }
            }
        }
        for depth in 0..=alone.max_depth() {
            let expected = alone.frames(0, depth);
            let expected = expected.filter(|frame| position(frame.start).is_some());
            let expected: Vec<_> = expected.map(shown).collect();
            let calls: Vec<_> = trace.frames(hart, depth).map(shown).collect();
            // The hart may have made one last call without a step in it.
            assert!(calls.starts_with(&expected) && calls.len() <= expected.len() + 1);
        }
    }
}

/// A machine whose harts take turns with one thread, which starts at `begin`.
fn travelling(harts: u8, turns: Turns, code: &[u32], begin: u64) -> Execution<Machine> {
    let mut m = machine(harts, turns, code);
    let context = |index: u64| DATA + 32 * index;
    let thread = context(harts.into());
    for hart in 0..harts {
        for (register, value) in [
            (S2, context(hart.into())),
            (S2 + 1, thread),
            (S2 + 2, DATA + 0x800),
        ] {
            m.set_register_of(hart, register, value);
        }
    }
    let begin = [STACKS + 0x1000 * u64::from(harts), RAM_BASE + begin];
    for (i, value) in (0..).zip(begin) {
        assert!(m.write(thread + 8 * i, &u64::to_le_bytes(value)));
    }
    Execution::new(m)
}

#[test]
fn a_thread_that_leaves_a_hart_in_the_middle_of_calls_goes_on_in_them_on_another() {
    let symbols = symbols(TRAVELLING_NAMES);
    let name = |addr| symbols.function_at(addr).unwrap().name.to_string();
    // How often each hart has a call of the thread that another one made, and
    // where steps over the switch end.
    let mut carried = [0; 3];
    let (mut stays, mut moves) = (0, 0);
    for turns in short_turns() {
        let mut run = travelling(3, turns, TRAVELLING, 32);
        assert_eq!(run.run(900), Stop::Limit);
        let past = run.recording();
        let trace = Trace::new(past, 0..run.position(), symbols.clone()).unwrap();
        for position in 0..run.position() {
            let machine = past.at(position).unwrap();
            let stack = past.call_stack(position, &symbols).unwrap();
            // Here the calls end where they are asked about.
            let until = |frame| Frame {
                end: position,
                ..frame
            };
            let traced: Vec<_> = trace.call_stack(position).into_iter().map(until).collect();
            assert_eq!(traced, stack);
            for hart in 0..3u8 {
                let frames = calls(past, position, hart, &symbols);
                let names: Vec<_> = frames.iter().map(|frame| name(frame.func)).collect();
                let names: Vec<_> = names.iter().map(String::as_str).collect();
                let now = name(machine.pc_of(hart));
                assert_eq!(names.last().unwrap(), &now);
                let is_thread = frames[0].thread >= 3;
                let whole: &[&str] = if is_thread {
                    &["thread", "outer", "inner", "swtch"]
                } else {
                    &["scheduler", "swtch"]
                };
                assert_eq!(names, whole[..names.len()], "hart {hart} at {position}");
                // There is one thread, whoever runs it.
                assert!(!is_thread || frames[0].thread == 3);
                assert!(is_thread || frames[0].thread == hart.into());
                for frame in &frames[1..] {
                    // The call itself, on whichever hart that was.
                    let call = frame.call.unwrap();
                    let caller = past.at(call).unwrap().hart();
                    let entered = past.at(call + 1).unwrap().pc_of(caller);
                    assert_eq!(entered, frame.func);
                    if is_thread && caller != hart {
                        carried[usize::from(hart)] += 1;
                    }
                }
            }
            // A step over the switch ends in the same thread, where that is.
            let hart = machine.hart();
            if machine.pc() == RAM_BASE + 80 && position + 300 < run.position() {
                let mut live = run.fork_at(position).unwrap();
                assert_eq!(live.step_over(1000, &symbols), Stop::Met);
                let now = live.machine();
                let sp = machine.register(SP);
                let there = |&hart: &u8| {
                    (now.pc_of(hart), now.register_of(hart, SP)) == (RAM_BASE + 84, sp)
                };
                let there = (0..3).find(there).expect("the thread is on a hart");
                let made = past.at(live.position() - 1).unwrap().hart();
                assert_eq!(made, there);
                // A trace goes on to where the thread makes its next step.
                let next = trace.step_over(position, true);
                let goes_on = |p: &u64| past.at(*p).unwrap().hart() == there;
                assert_eq!((live.position()..).find(goes_on), Some(next));
                assert_eq!(past.at(next).unwrap().pc(), RAM_BASE + 84);
                assert_eq!(trace.step_over(next, false), position);
                *if there == hart {
                    &mut stays
                } else {
                    &mut moves
                } += 1;
            }
        }
    }
    assert!(carried.iter().all(|&steps| steps > 20), "{carried:?}");
    assert!(moves > 3 && stays > 3, "{moves} {stays}");
}

#[test]
fn a_step_over_a_call_is_the_same_live_and_in_the_past_if_an_input_wakes_another_hart() {
    let symbols = symbols(SLEEPY_NAMES);
    let turns = Turns {
        mean: 3,
        seed: Some(5),
    };
    let mut m = machine(3, turns, SLEEPY);
    for hart in 0..3 {
        // The software interrupt of supervisor mode, which is never taken.
        assert!(m.set_control_of(hart, MIE, 1 << 1));
    }
    let mut run = Execution::new(m);
    for i in 0..60u64 {
        let hart = (i * i / 3 % 3) as u8;
        assert!(run.schedule(40 * i, Input::Interrupt { hart, cause: 1 }));
    }
    let (mut met, mut others) = (0, 0);
    // The inputs are still to come, as they would not be in a fork of a finished
    // run. So most of them arrive early, after somebody was asked.
    while run.run(1) == Stop::Limit {
        let (position, before) = (run.position(), run.machine().clone());
        for out in [false, true] {
            let mut live = run.clone();
            let stop = if out {
                live.step_out(3000, &symbols)
            } else {
                live.step_over(3000, &symbols)
            };
            let end = live.position();
            live.run(20);
            let new = if out { Stepper::out } else { Stepper::over };
            let mut stepper = new(&before, &symbols);
            let past = live.recording();
            let again = past.replay(position, live.position(), &mut stepper);
            let again = again.unwrap().position();
            if stop != Stop::Met {
                assert_eq!(again, live.position());
                continue;
            }
            assert_eq!(end, again, "{position}");
            met += 1;
            // Nobody but this hart can finish its function.
            let hart = before.hart();
            assert_eq!(past.at(end - 1).unwrap().hart(), hart);
            let now = past.at(end).unwrap();
            let in_main = |pc: u64| pc < RAM_BASE + 12;
            if out && !in_main(before.pc()) {
                // It has returned, and gone no further.
                let from = if before.pc() < RAM_BASE + 24 { 4 } else { 8 };
                assert_eq!(now.pc_of(hart), RAM_BASE + from, "{position}");
            }
            if !out && before.pc() == RAM_BASE {
                others += u32::from(end > position + 8);
                assert_eq!(now.pc_of(hart), RAM_BASE + 4);
                assert_eq!(now.register_of(hart, A2), before.register_of(hart, A2));
            }
        }
    }
    assert!(met > 200 && others > 10, "{met} {others}");
}

/// Every hart runs `ASKING` and takes interrupts.
fn asking(harts: u8, turns: Turns) -> Execution<Machine> {
    let mut m = machine(harts, turns, ASKING);
    for hart in 0..harts {
        m.set_register_of(hart, S2, PORT);
        for (control, value) in [(MTVEC, RAM_BASE + 16), (MIE, 1 << 1), (MSTATUS, 1 << 3)] {
            assert!(m.set_control_of(hart, control, value));
        }
    }
    Execution::new(m)
}

#[test]
fn interrupts_that_begin_a_turn_have_a_handler_on_each_hart() {
    let symbols = symbols(ASKING_NAMES);
    let function = |pc| symbols.function_at(pc).unwrap();
    let is = |pc, name: &str| function(pc).name.as_ref() as &str == name;
    // What a hart is in, as its registers tell.
    let interrupted = |pc: u64| match is(pc, "main") {
        true => vec!["main"],
        false => vec!["main", "ask"],
    };
    let mut first = 0;
    let mut together = 0;
    for turns in short_turns() {
        let mut run = asking(3, turns);
        for i in 0..60 {
            let hart = (i * i % 7 % 3) as u8;
            assert!(run.schedule(9 * i, Input::Interrupt { hart, cause: 1 }));
            assert!(run.schedule(
                9 * i,
                Input::Turn {
                    hart,
                    steps: i % 3 + 1
                }
            ));
        }
        while run.run(600 - run.position()) != Stop::Limit {
            assert!(run.send(Input::Answer(0)));
        }
        let past = run.recording();
        for position in 0..600 {
            let machine = past.at(position).unwrap();
            let mut handlers = 0;
            for hart in 0..3 {
                let pc = machine.pc_of(hart);
                let in_handler = is(pc, "handler") || is(pc, "answer");
                let mut expected = if in_handler {
                    let mut names = interrupted(machine.control_of(hart, MEPC).unwrap());
                    names.push("handler");
                    names
                } else {
                    interrupted(pc)
                };
                if is(pc, "answer") {
                    expected.push("answer");
                }
                let frames = calls(past, position, hart, &symbols);
                let names: Vec<_> = frames.iter().map(|f| &*function(f.func).name).collect();
                assert_eq!(names, expected, "hart {hart} at {position}");
                let trap = frames.iter().find(|frame| frame.trap);
                assert_eq!(trap.is_some(), in_handler);
                handlers += u32::from(in_handler);
                if let Some(at) = trap.and_then(|frame| frame.call)
                    && at + 1 == position
                    && at > 0
                {
                    let turned = past.at(at - 1).unwrap().hart() != hart;
                    first += u32::from(turned);
                }
            }
            together += u32::from(handlers > 1);
        }
    }
    assert!(first > 30 && together > 100, "{first} {together}");
}

#[test]
fn a_step_that_waits_for_an_answer_does_not_count_for_the_hart_that_goes_on() {
    let symbols = symbols(ASKING_NAMES);
    let mut run = asking(
        2,
        Turns {
            mean: 4,
            seed: Some(3),
        },
    );
    let mut left = 0;
    for _ in 0..200 {
        let before = run.machine().clone();
        for out in [false, true] {
            if out && before.pc() < RAM_BASE + 8 {
                continue; // `main` never returns
            }
            let new = if out { Stepper::out } else { Stepper::over };
            let mut live = run.clone();
            let mut stepper = new(&before, &symbols);
            let mut waited = vec![];
            loop {
                let stop = live.run_with(1000, &mut stepper);
                let position = live.position();
                if stop == Stop::Met {
                    break;
                }
                assert!(matches!(stop, Stop::Waiting(_)), "{stop:?}");
                // Its load has begun. The other one goes on instead, half of the
                // time with an interrupt, and has the answer if it waits as well.
                // Not for ever, or this hart would never have its own.
                if waited.last() == Some(&position) || waited.len() == 3 {
                    assert!(live.send(Input::Answer(0)));
                    continue;
                }
                waited.push(position);
                let hart = 1 - live.machine().hart();
                assert!(live.send(Input::Turn { hart, steps: 3 }));
                if position.is_multiple_of(2) {
                    assert!(live.send(Input::Interrupt { hart, cause: 1 }));
                }
                left += 1;
            }
            let end = live.position();
            let start = before.position();
            let again = new(&before, &symbols);
            let again = live.recording().replay(start, end, &mut { again });
            assert_eq!(again.unwrap().position(), end);
            // The first time that this hart is there, judged by its registers.
            let hart = before.hart();
            let past = live.recording();
            let pc = before.pc();
            let sp = before.register_of(hart, SP);
            if !out && pc == RAM_BASE {
                let is_there = |at: &u64| {
                    let machine = past.at(*at).unwrap();
                    (machine.pc_of(hart), machine.register_of(hart, SP)) == (pc + 4, sp)
                };
                assert_eq!((start + 1..=end).find(is_there), Some(end));
            }
        }
        while run.run(1) != Stop::Limit {
            assert!(run.send(Input::Answer(0)));
        }
    }
    assert!(left > 100, "{left}");
}

#[test]
fn no_hart_leaves_the_function_that_it_began_in_by_a_return_without_a_call() {
    // As a loader does that jumps with `ret` into the middle of a kernel.
    #[rustfmt::skip]
    const LOADER: &[u32] = &[
        0x0000_8067, // loader: ret
        0x0000_0013, // kernel: nop
        0x0000_0013, // nop
        0xffdf_f06f, // j -4
    ];
    let symbols = symbols(&[("loader", 0, 4), ("kernel", 4, 12)]);
    for harts in [1, 3] {
        let mut m = machine(harts, short_turns()[0], LOADER);
        for hart in 0..harts {
            m.set_register_of(hart, 1, RAM_BASE + 8);
        }
        let mut run = Execution::new(m);
        assert_eq!(run.run(30), Stop::Limit);
        for hart in 0..harts {
            assert!(run.machine().pc_of(hart) >= RAM_BASE + 8);
            let frames = calls(run.recording(), 30, hart, &symbols);
            let frames: Vec<_> = frames.iter().map(|f| (f.func, f.start, f.hart)).collect();
            assert_eq!(frames, [(RAM_BASE, 0, hart)]);
        }
    }
}

#[test]
fn a_thread_that_a_trap_takes_from_a_hart_goes_on_in_its_calls_on_another() {
    let symbols = symbols(SWITCHED_BY_TRAPS_NAMES);
    let name = |addr| &*symbols.function_at(addr).unwrap().name;
    let (mut carried, mut moves, mut taken) = (0, 0, 0);
    for seed in 0..4 {
        let turns = Turns {
            mean: 30,
            seed: Some(seed),
        };
        let mut run = travelling(3, turns, SWITCHED_BY_TRAPS, 20);
        for hart in 0..3 {
            let control = Edit::Control {
                hart,
                index: MTVEC,
                value: RAM_BASE + 60,
            };
            run.edit(control).unwrap();
        }
        assert_eq!(run.run(3000), Stop::Limit);
        let past = run.recording();
        let trace = Trace::new(past, 0..3000, symbols.clone()).unwrap();
        for position in 0..2000 {
            let machine = past.at(position).unwrap();
            // To count the calls from the start takes long.
            let harts = if position % 7 == 0 { 0..3u8 } else { 0..0 };
            for hart in harts {
                let frames = calls(past, position, hart, &symbols);
                let names: Vec<_> = frames.iter().map(|frame| name(frame.func)).collect();
                let whole: &[&str] = match frames[0].thread {
                    3 => &["thread", "outer", "inner", "handler"],
                    _ => &["idle", "handler"],
                };
                assert_eq!(names, whole[..names.len()], "hart {hart} at {position}");
                assert_eq!(names.last(), Some(&name(machine.pc_of(hart))));
                let made = |frame: &Frame| past.at(frame.call.unwrap()).unwrap().hart();
                let by_others = frames[1..].iter().filter(|frame| made(frame) != hart);
                carried += by_others.count();
            }
            // A step over the call of `inner`. Another hart may be in the handler
            // already, by which it takes the thread later.
            if machine.pc() != RAM_BASE + 36 {
                continue;
            }
            let (hart, sp) = (machine.hart(), machine.register(SP));
            let there = |machine: &Machine| {
                let is_there = |&hart: &u8| {
                    let place = (machine.pc_of(hart), machine.register_of(hart, SP));
                    place == (RAM_BASE + 40, sp)
                };
                (0..3).find(is_there)
            };
            let end = past.find(position, |machine| there(machine).is_some());
            let mut live = run.fork_at(position).unwrap();
            assert_eq!(live.step_over(1000, &symbols), Stop::Met, "{position}");
            assert_eq!(Some(live.position()), end);
            let on = there(live.machine()).unwrap();
            let steps = |at: &u64| past.at(*at).unwrap().hart() == on;
            let next = (live.position()..).find(steps);
            assert_eq!(Some(trace.step_over(position, true)), next);
            moves += u32::from(on != hart);
            taken += u32::from(on != hart && name(machine.pc_of(on)) == "handler");
        }
    }
    assert!(
        carried > 15 && moves > 10 && taken > 5,
        "{carried} {moves} {taken}"
    );
}

#[test]
fn a_value_is_followed_from_one_hart_to_another() {
    const A0: u8 = 10;
    let mut m = machine(2, short_turns()[0], PASSING);
    m.set_pc_of(1, RAM_BASE + 16);
    m.set_register_of(0, A1, 0xabcd);
    for hart in 0..2 {
        m.set_register_of(hart, S2, DATA);
    }
    let mut run = Execution::new(m);
    assert_eq!(run.run(8), Stop::Limit);
    let trace = Trace::new(run.recording(), 0..8, Arc::default()).unwrap();
    let harts = (0..8).map(|at| trace.step(at).unwrap().hart);
    assert!(harts.eq([0, 1, 0, 1, 0, 1, 0, 1]));
    let register = |hart, index| Location::Register { hart, index };
    let memory = Location::Memory {
        addr: DATA,
        size: 8,
    };
    let hops = trace.origin(register(1, A2), 8);
    let places: Vec<_> = hops.iter().map(|hop| (hop.location, hop.step)).collect();
    let expected = [
        (register(1, A2), Some(7)),
        (memory, Some(4)),
        (register(0, A0), Some(2)),
        (register(0, A1), None),
    ];
    assert_eq!(places, expected);
    assert_eq!(hops[0].value, 0xcd_u8 as i8 as u64);
    assert_eq!(hops[3].via, Via::Initial);
    // Whoever comes next after the window.
    for end in 5..8 {
        let trace = Trace::new(run.recording(), 0..end, Arc::default()).unwrap();
        let hops = trace.origin(memory, end);
        let places: Vec<_> = hops.iter().map(|hop| (hop.location, hop.step)).collect();
        assert_eq!(places, expected[1..], "{end}");
    }
    // The same register of the other one, which wrote it in between.
    let other = &trace.origin(register(1, A0), 8)[0];
    assert_eq!(
        (other.step, other.value, &other.via),
        (Some(3), 6, &Via::Constant)
    );
}

#[test]
fn an_edited_stack_pointer_moves_the_stack_of_its_hart_only() {
    let mut m = machine(2, short_turns()[0], NESTED);
    for hart in 0..2 {
        assert!(m.set_control_of(hart, MTVEC, RAM_BASE + 52));
        m.set_register_of(hart, A1, 3);
    }
    let mut run = Execution::new(m);
    assert_eq!(run.run(6), Stop::Limit);
    let hart = 1 - run.machine().hart();
    let elsewhere = STACKS + 0x8000;
    let edit = Edit::Register {
        hart,
        index: SP,
        value: elsewhere,
    };
    run.edit(edit).unwrap();
    assert_eq!(run.run(30), Stop::Limit);
    let trace = Trace::new(run.recording(), 0..36, Arc::default()).unwrap();
    let own = |hart: u8| STACKS + 0x1000 * u64::from(hart);
    for top in [own(0), own(1), elsewhere] {
        assert!(trace.is_stack(top - 8), "{top:#x}");
    }
    // Nobody was between the stacks.
    assert!(!trace.is_stack(STACKS + 0x4000));
}

#[test]
fn a_breakpoint_is_met_by_the_hart_that_an_input_wakes_there() {
    let mut m = machine(2, short_turns()[0], WOKEN);
    m.set_pc_of(1, RAM_BASE + 12);
    for hart in 0..2 {
        assert!(m.set_control_of(hart, MIE, 1 << 1));
    }
    // Hart 1 sleeps last, so the first question at position 2 is about that one.
    // Only hart 0 stands at the breakpoint.
    let places = Breakpoints {
        code: [RAM_BASE + 4].into(),
        watches: vec![],
    };
    let wakes = Input::Interrupt { hart: 0, cause: 1 };
    for by_hand in [false, true] {
        let mut run = Execution::new(m.clone());
        let mut lookout = places.lookout(run.machine());
        if by_hand {
            assert!(matches!(run.run_with(9, &mut lookout), Stop::Waiting(_)));
            assert_eq!((run.position(), run.machine().hart()), (2, 1));
            assert!(run.send(wakes));
        } else {
            assert!(run.schedule(100, wakes));
        }
        assert_eq!(run.run_with(9, &mut lookout), Stop::Met);
        let hit = lookout.hit().unwrap();
        assert_eq!((hit.step, run.position()), (2, 2));
        assert_eq!(run.machine().hart(), 0);
        // It goes on from there, and the past agrees.
        assert_eq!(run.run_to(5, &places), Err(Stop::Limit));
        assert_eq!(run.recording().next_hit(0, &places), Some(hit));
        assert_eq!(run.recording().last_hit(7, &places), Some(hit));
    }
}

#[test]
fn a_breakpoint_is_met_once_for_each_step_from_there() {
    let sum = RAM_BASE + 12;
    let places = Breakpoints {
        code: [sum].into(),
        watches: vec![],
    };
    for turns in short_turns() {
        let mut m = machine(3, turns, NESTED);
        for hart in 0..3 {
            assert!(m.set_control_of(hart, MTVEC, RAM_BASE + 52));
            m.set_register_of(hart, A1, 1);
        }
        let mut run = Execution::new(m);
        for i in 0..40 {
            let hart = (i % 3) as u8;
            assert!(run.schedule(9 * i, Input::Turn { hart, steps: i % 4 }));
        }
        let mut met = vec![];
        while let Ok(hit) = run.run_to(600 - run.position(), &places) {
            met.push(hit.step);
        }
        assert_eq!(run.position(), 600);
        // The last one may be about to make its step.
        met.retain(|&at| at < 600);
        let trace = Trace::new(run.recording(), 0..600, Arc::default()).unwrap();
        assert_eq!(met, trace.visits(sum));
        let harts = met.iter().map(|&at| trace.step(at).unwrap().hart);
        assert_eq!(harts.collect::<std::collections::BTreeSet<_>>().len(), 3);
        let back = |&at: &u64| Some(run.recording().last_hit(at, &places)?.step);
        let back: Vec<_> = std::iter::successors(back(&600), back).collect();
        assert!(back.iter().rev().eq(&met));
    }
}

#[test]
fn a_hart_without_a_step_in_the_window_is_in_a_function_all_the_same() {
    let symbols = symbols(NESTED_NAMES);
    let mut m = machine(2, Turns::default(), NESTED);
    m.set_pc_of(1, RAM_BASE + 12);
    assert!(m.set_control_of(0, MTVEC, RAM_BASE + 52));
    let mut run = Execution::new(m);
    assert!(run.send(Input::Turn { hart: 0, steps: 50 }));
    assert_eq!(run.run(20), Stop::Limit);
    let trace = Trace::new(run.recording(), 5..20, symbols).unwrap();
    let frames: Vec<_> = trace.frames(1, 0).collect();
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].func, frames[0].hart), (RAM_BASE + 12, 1));
    assert_eq!((frames[0].start, frames[0].end), (5, 20));
    assert!(frames[0].partial);
    let state = trace.state(12).unwrap();
    assert_eq!(state.register_of(1, SP), STACKS + 0x1000);
    // There is no such hart.
    assert_eq!(trace.frames(2, 0).len(), 0);
}

/// Steps over and out from every position, against a look at every step.
#[test]
fn steps_in_a_trace_lead_to_the_closest_step_of_the_thread() {
    let programs = [
        (TRAVELLING, 32, TRAVELLING_NAMES),
        (SWITCHED_BY_TRAPS, 20, SWITCHED_BY_TRAPS_NAMES),
    ];
    for ((code, begin, names), turns) in programs
        .into_iter()
        .flat_map(|program| short_turns().map(|turns| (program, turns)))
    {
        let mut run = travelling(3, turns, code, begin);
        for hart in 0..3 {
            let control = Edit::Control {
                hart,
                index: MTVEC,
                value: RAM_BASE + 60,
            };
            run.edit(control).unwrap();
        }
        assert_eq!(run.run(700), Stop::Limit);
        for window in [0..700, 137..500] {
            let symbols = symbols(names);
            let trace = Trace::new(run.recording(), window.clone(), symbols.clone()).unwrap();
            let frames: Vec<_> = (window.start..=window.end)
                .map(|at| trace.frame_at(at))
                .collect();
            let frame = |at: u64| &frames[(at - window.start) as usize];
            // What each hart is in, also where another one makes the step.
            let harts = |at| (0..3).map(move |hart| (at, hart));
            for (from, hart) in (window.start..=window.end).flat_map(harts) {
                let (depth, thread) = trace.frame_of(hart, from);
                let thread = thread.thread;
                if window.start == 0 {
                    let known = |f: &Frame| (f.func, f.call, f.trap, f.thread, f.hart);
                    let stack = trace.call_stack_of(hart, from);
                    let expected = calls(run.recording(), from, hart, &symbols);
                    assert_eq!(
                        stack.iter().map(known).collect::<Vec<_>>(),
                        expected.iter().map(known).collect::<Vec<_>>(),
                        "hart {hart} at {from}"
                    );
                }
                let next = trace.state(from).unwrap().hart() == hart;
                let closest = |depth: usize, forward: bool| {
                    let fits = |&at: &u64| frame(at).1.thread == thread && frame(at).0 <= depth;
                    if forward {
                        (from + 1..window.end).find(fits).unwrap_or(window.end)
                    } else {
                        let before = (window.start..from).rev().find(fits);
                        before.unwrap_or(window.start)
                    }
                };
                for forward in [false, true] {
                    let over = closest(depth, forward);
                    assert_eq!(trace.step_over_of(hart, from, forward), over);
                    assert!(!next || trace.step_over(from, forward) == over);
                    if let Some(caller) = depth.checked_sub(1) {
                        let out = closest(caller, forward);
                        assert_eq!(trace.step_out_of(hart, from, forward), out);
                        assert!(!next || trace.step_out(from, forward) == out);
                    }
                }
            }
        }
    }
}

#[test]
fn runs_part_where_another_hart_does_the_same() {
    // Both harts do the same at the same place.
    const SPINNING: &[u32] = &[0x0000_006f]; // j .
    let mut a = Execution::new(machine(2, Turns::default(), SPINNING));
    assert!(a.schedule(0, Input::Turn { hart: 0, steps: 50 }));
    assert_eq!(a.run(3), Stop::Limit);
    let mut b = a.clone();
    assert!(b.send(Input::Turn { hart: 1, steps: 2 }));
    for run in [&mut a, &mut b] {
        assert_eq!(run.run(5), Stop::Limit);
    }
    let found = compare(a.recording(), b.recording()).unwrap();
    assert_eq!(found.shared, Some(3));
    assert_eq!((found.diverged, found.split), (Some(3), Some(2)));
    // Only the instructions that each hart has executed differ.
    assert!(found.end.memory.is_empty());
    let executed = |hart: u8, a, b| HartDifference {
        hart,
        controls: vec![(MINSTRET, a, b)],
        ..HartDifference::default()
    };
    assert_eq!(found.end.harts, [executed(0, 8, 6), executed(1, 0, 2)]);
}

#[test]
fn machines_that_differ_in_a_parked_hart_differ_in_that_one() {
    let a = machine(3, Turns::default(), NESTED);
    let parked = 2;
    assert_ne!(a.hart(), parked);
    let differ = |b: &Machine| {
        let found = compare_machines(&a, b);
        assert!(!found.equal && found.memory.is_empty());
        found.harts
    };
    let nothing = HartDifference {
        hart: parked,
        ..HartDifference::default()
    };
    let mut b = a.clone();
    b.set_register_of(parked, A1, 7);
    let registers = vec![(A1, 0, 7)];
    let expected = HartDifference {
        registers,
        ..nothing.clone()
    };
    assert_eq!(differ(&b), [expected]);
    let mut b = a.clone();
    b.set_pc_of(parked, RAM_BASE + 8);
    let pc = Some((RAM_BASE, RAM_BASE + 8));
    let expected = HartDifference {
        pc,
        ..nothing.clone()
    };
    assert_eq!(differ(&b), [expected]);
    let mut b = a.clone();
    assert!(b.set_control_of(parked, MEPC, 8));
    let controls = vec![(MEPC, 0, 8)];
    let expected = HartDifference {
        controls,
        ..nothing
    };
    assert_eq!(differ(&b), [expected]);
    // Those that both have are compared.
    let fewer = compare_machines(&a, &machine(2, Turns::default(), NESTED));
    assert!(!fewer.equal && fewer.harts.is_empty());
}
