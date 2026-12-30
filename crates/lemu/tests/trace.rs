//! Who wrote a value, from what, and inside which call.

use lemu::{
    AccessKind, Computer, Edit, Execution, Flow, Frame, Location, Program, Step, Stop, Symbol,
    SymbolKind, Symbols, Trace, Via, Wait, WrittenBy,
    riscv::{Config, Ebreak, Input, Machine, RAM_BASE, Xlen},
};
use std::sync::Arc;

/// A register of the only hart.
fn register(index: u8) -> Location {
    Location::Register { hart: 0, index }
}

/// A compiled program with calls, recursion, data and output: Studio's demo.
const MONITOR: &[u8] = include_bytes!("../../../studio/demo/monitor.elf");
const DATA: u64 = 0x8000_1000;
const EBREAK: u32 = 0x0010_0073;

const LUI_T0_INPUT: u32 = 0x1000_02b7;
const LW_A0_INPUT: u32 = 0x0002_a503;

fn config() -> Config {
    Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    }
}

fn load(code: &[u32]) -> Execution<Machine> {
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let program = Program::load("test", &image).unwrap();
    Execution::new(program.machine_with(config()).unwrap())
}

fn whole(run: &Execution<Machine>, symbols: Arc<Symbols>) -> Trace<Machine> {
    Trace::new(run.recording(), 0..run.position(), symbols).unwrap()
}

/// Runs to the end and answers every read, with zeros after the `inputs`.
fn finish(run: &mut Execution<Machine>, inputs: &[u64], limit: u64) -> Stop<impl Sized + use<>> {
    let mut inputs = inputs.iter();
    let end = run.position() + limit;
    loop {
        match run.run(end - run.position()) {
            Stop::Waiting(Wait::Answer { .. }) => {
                let answer = inputs.next().copied().unwrap_or(0);
                assert!(run.send(Input::Answer(answer)));
            }
            stop => return stop,
        }
    }
}

fn record(code: &[u32], inputs: &[u64]) -> Trace<Machine> {
    let mut run = load(code);
    finish(&mut run, inputs, 10_000);
    whole(&run, Program::load("x", &words(code)).unwrap().symbols)
}

fn words(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|i| i.to_le_bytes()).collect()
}

fn monitor() -> (Execution<Machine>, Trace<Machine>) {
    let program = Program::load("monitor.elf", MONITOR).unwrap();
    let config = program.adapt(config());
    let mut run = Execution::new(program.machine_with(config).unwrap());
    let frames = [
        [8, 45, 52, 47, 71, 49, 44, 50, 46, 500],
        [5, 62, 57, 74, 59, 61, 0, 0, 0, 1000],
    ];
    let inputs: Vec<u64> = [70]
        .into_iter()
        .chain(frames.into_iter().flatten())
        .collect();
    finish(&mut run, &inputs, 2_000_000);
    let trace = whole(&run, program.symbols.clone());
    (run, trace)
}

fn mem(addr: u64, size: u8) -> Location {
    Location::Memory { addr, size }
}

fn step(position: u64) -> Option<WrittenBy> {
    Some(WrittenBy::Step(position))
}

/// Bytes and words of one place written in different sizes and alignments.
const MIXED_STORES: [u32; 11] = [
    0x8000_1437, // lui s0, 0x80001
    0x1234_5537, // lui a0, 0x12345
    0x6785_0513, // addi a0, a0, 0x678
    0x00a4_2023, // 3: sw a0, 0(s0)
    0x0004_00a3, // 4: sb zero, 1(s0)
    0x0004_2583, // lw a1, 0(s0)
    0x00a4_2323, // 6: sw a0, 6(s0)
    0x0084_5603, // lhu a2, 8(s0)
    0x0034_0683, // lb a3, 3(s0)
    0x00a4_2023, // 9: sw a0, 0(s0)
    EBREAK,
];

#[test]
fn a_compiled_program_is_known_at_every_position() {
    let (run, trace) = monitor();
    let mut machine = trace.machine(0).unwrap();
    for position in 0..trace.end() {
        let state = trace.state(position).unwrap();
        assert_eq!(state.pc(), machine.pc());
        let registers: Vec<_> = (0..32).map(|r| state.register_of(0, r)).collect();
        assert_eq!(registers, machine.registers());
        let step = trace.step(position).unwrap();
        if let Some(input) = step.accesses.iter().find(|a| a.kind == AccessKind::Input) {
            assert!(machine.send(Input::Answer(input.value)));
        }
        assert_eq!(Step::take(&mut machine).ok(), Some(step));
        for access in &trace.step(position).unwrap().accesses {
            if access.kind == AccessKind::Store {
                let value = trace.value(mem(access.addr, access.size), position + 1);
                assert_eq!(value, Some(access.value));
            }
        }
    }
    let end = trace.machine(trace.end()).unwrap();
    assert!(end == *run.machine());
}

#[test]
fn overlapping_writes_are_told_apart_by_byte() {
    let trace = record(&MIXED_STORES, &[]);
    let end = trace.end();
    assert_eq!(trace.writes(mem(DATA, 4)), [3, 4, 9]);
    assert_eq!(trace.writes(mem(DATA, 1)), [3, 9]);
    assert_eq!(trace.writes(mem(DATA + 1, 1)), [3, 4, 9]);
    // The unaligned store covers bytes 6 to 9 and appears once.
    assert_eq!(trace.writes(mem(DATA + 4, 8)), [6]);
    assert_eq!(trace.writes(mem(DATA + 4, 2)), [0u64; 0]);
    assert_eq!(trace.writes(mem(DATA + 9, 1)), [6]);

    assert_eq!(trace.last_write(mem(DATA, 1), 5), step(3));
    assert_eq!(trace.last_write(mem(DATA, 2), 5), step(4));
    assert_eq!(trace.last_write(mem(DATA, 4), 3), Some(WrittenBy::Initial));
    assert_eq!(trace.last_write(mem(DATA, 4), 4), step(3));
    let between = trace.last_write(mem(DATA + 4, 2), end);
    assert_eq!(between, Some(WrittenBy::Initial));
    assert_eq!(trace.value(mem(DATA, 4), 5), Some(0x1234_0078));
    assert_eq!(trace.value(mem(DATA + 5, 4), end), Some(0x3456_7800));
    assert_eq!(trace.value(mem(DATA, 9), end), None);
    assert_eq!(trace.value(mem(0x1000_0000, 4), end), None);
    assert_eq!(trace.value(register(32), end), None);

    assert_eq!(trace.stores(), [3, 4, 6, 9]);
    assert_eq!(trace.written_words(), [DATA, DATA + 8]);
}

#[test]
fn the_window_does_not_claim_to_know_what_was_before() {
    let mut run = load(&MIXED_STORES);
    finish(&mut run, &[], 100);
    let trace = Trace::new(run.recording(), 5..11, Arc::default()).unwrap();
    assert_eq!(trace.last_write(mem(DATA, 4), 7), Some(WrittenBy::Earlier));
    assert_eq!(trace.last_write(mem(DATA, 4), 10), step(9));
    assert_eq!(trace.last_write(mem(DATA, 4), 4), None);
    let origin = trace.origin(register(11), 6);
    assert_eq!((origin[1].position, &origin[1].via), (5, &Via::Earlier));
    // The recording goes on from there.
    let earlier = run.recording().last_write(mem(DATA, 4), 5);
    assert_eq!(earlier, step(4));
    assert!(Trace::new(run.recording(), 5..12, Arc::default()).is_none());
}

#[test]
fn origin_of_a_word_written_in_parts_lists_the_parts() {
    let trace = record(&MIXED_STORES, &[]);
    let hops = trace.origin(register(11), 6);
    assert_eq!(hops.len(), 2);
    assert_eq!((hops[0].position, &hops[0].via), (6, &Via::Copy));
    assert_eq!((hops[1].position, hops[1].location), (5, mem(DATA, 4)));
    let Via::Computed { at, sources } = &hops[1].via else {
        panic!("{:?}", hops[1]);
    };
    let parts = [
        (mem(DATA, 1), 0x78),
        (mem(DATA + 1, 1), 0),
        (mem(DATA + 2, 2), 0x1234),
    ];
    assert_eq!(*sources, parts);
    // Each part can be followed from the position given with it.
    let zero = trace.origin(sources[1].0, *at);
    assert_eq!((zero[0].position, &zero[0].via), (5, &Via::Constant));
    let low = trace.origin(sources[0].0, *at);
    assert_eq!((low[0].position, &low[0].via), (4, &Via::Copy));
    // LUI and ADDI build one constant.
    assert_eq!((low[1].position, &low[1].via), (3, &Via::Constant));
}

const COPIES: [u32; 13] = [
    LUI_T0_INPUT,
    LW_A0_INPUT,
    0x0005_0593, // mv a1, a0
    0x8000_1437, // lui s0, 0x80001
    0x00b4_02a3, // sb a1, 5(s0)
    0x0054_4603, // lbu a2, 5(s0)
    0x0186_1693, // slli a3, a2, 24
    0x4186_d693, // srai a3, a3, 24
    0x0016_8713, // addi a4, a3, 1
    0x0030_0793, // li a5, 3
    0x0104_2803, // lw a6, 16(s0)
    0x00f7_08b3, // add a7, a4, a5
    EBREAK,
];

#[test]
fn origin_follows_copies_to_the_input() {
    let trace = record(&COPIES, &[0xf0]);
    let hops = trace.origin(register(13), trace.end());
    let path: Vec<_> = hops
        .iter()
        .map(|h| (h.position, h.location, h.value))
        .collect();
    assert_eq!(
        path,
        [
            (8, register(13), 0xffff_fff0),
            (6, register(12), 0xf0),
            (5, mem(DATA + 5, 1), 0xf0),
            (3, register(11), 0xf0),
            (2, register(10), 0xf0),
        ]
    );
    assert_eq!(hops[4].via, Via::Input { index: 0 });
    // Before the read, the register held its initial value.
    let before = trace.origin(register(10), 1);
    assert_eq!((before[0].position, &before[0].via), (0, &Via::Initial));
}

#[test]
fn origin_stops_where_a_value_is_made() {
    let trace = record(&COPIES, &[0xf0]);
    let sum = trace.origin(register(17), trace.end());
    let sources = vec![(register(14), 0xffff_fff1), (register(15), 3)];
    assert_eq!(sum.len(), 1);
    assert_eq!(sum[0].via, Via::Computed { at: 11, sources });
    let three = trace.origin(register(15), 11);
    assert_eq!(three[0].via, Via::Constant);
    let untouched = trace.origin(register(16), trace.end());
    let last = untouched.last().unwrap();
    assert_eq!(
        (&last.via, last.location),
        (&Via::Initial, mem(DATA + 16, 4))
    );
    assert!(trace.origin(mem(0, 4), 3).is_empty());
    let read = [(register(8), DATA), (mem(DATA + 5, 1), 0xf0)];
    assert_eq!(trace.sources(5), read);
}

#[test]
fn endless_copying_gives_a_bounded_origin() {
    let trace = record(
        &[
            0x0005_0593, // mv a1, a0
            0x0005_8513, // mv a0, a1
            0xff9f_f06f, // j -8
        ],
        &[],
    );
    let hops = trace.origin(register(10), trace.end());
    assert!((2..1000).contains(&hops.len()));
    assert!(hops.is_sorted_by(|a, b| a.position > b.position));
}

#[test]
fn an_upper_byte_of_a_stored_word_is_not_a_copy() {
    let trace = record(
        &[
            0x8000_1437, // lui s0, 0x80001
            0x1234_5537, // lui a0, 0x12345
            0x6785_0513, // addi a0, a0, 0x678
            0x00a4_2023, // sw a0, 0(s0)
            0x0014_0583, // lb a1, 1(s0)
            0x0004_0603, // lb a2, 0(s0)
            EBREAK,
        ],
        &[],
    );
    let upper = trace.origin(register(11), trace.end());
    let sources = vec![(register(10), 0x1234_5678)];
    assert_eq!((upper.len(), upper[1].value), (2, 0x56));
    assert_eq!(upper[1].via, Via::Computed { at: 3, sources });
    let low = trace.origin(register(12), trace.end());
    let a0 = register(10);
    assert_eq!((&low[1].via, low[2].location), (&Via::Copy, a0));
}

#[test]
fn origin_passes_through_atomics_and_control_registers() {
    let trace = record(
        &[
            0x8000_1437, // lui s0, 0x80001
            LUI_T0_INPUT,
            LW_A0_INPUT,
            0x3405_1073, // csrw mscratch, a0
            0x3400_25f3, // csrr a1, mscratch
            0x08b4_262f, // amoswap.w a2, a1, (s0)
            0x00b4_26af, // amoadd.w a3, a1, (s0)
            0xb000_2773, // csrr a4, mcycle
            EBREAK,
        ],
        &[7],
    );
    let end = trace.end();
    let hops = trace.origin(register(13), end);
    let path: Vec<_> = hops.iter().map(|h| h.location).collect();
    let expected = [
        register(13),
        mem(DATA, 4),
        register(11),
        Location::Control {
            hart: 0,
            index: 0x340,
        },
        register(10),
    ];
    assert_eq!(path, expected);
    assert_eq!(hops[4].via, Via::Input { index: 0 });
    let sum = trace.origin(mem(DATA, 4), end);
    let sources = vec![(mem(DATA, 4), 7), (register(11), 7)];
    assert_eq!(sum[0].via, Via::Computed { at: 6, sources });
    // Nobody wrote the counter.
    let counter = trace.origin(register(14), end);
    assert_eq!(counter[1].via, Via::Machine);
}

#[test]
fn a_jump_leaves_a_constant() {
    let trace = record(&[0x0040_036f, EBREAK], &[]); // jal t1, +4
    let hops = trace.origin(register(6), 1);
    assert_eq!((hops.len(), &hops[0].via), (1, &Via::Constant));
    assert_eq!(trace.step_over(u64::MAX, true), trace.end());
}

#[test]
fn edits_take_effect_at_their_position() {
    let mut run = load(&MIXED_STORES);
    finish(&mut run, &[], 100);
    let mut fork = run.fork_at(5).unwrap();
    let addr = DATA + 2;
    let bytes = vec![0xff];
    fork.edit(Edit::Memory { addr, bytes }).unwrap();
    fork.edit(Edit::Register {
        hart: 0,
        index: 11,
        value: 7,
    })
    .unwrap();
    finish(&mut fork, &[], 100);
    let trace = whole(&fork, Arc::default());
    let a1 = register(11);
    assert_eq!(trace.value(mem(DATA, 4), 4), Some(0x1234_5678));
    assert_eq!(trace.value(mem(DATA, 4), 5), Some(0x12ff_0078));
    assert_eq!(trace.last_write(mem(DATA, 4), 4), step(3));
    assert_eq!(trace.last_write(mem(DATA, 4), 5), Some(WrittenBy::Edit(5)));
    assert_eq!(trace.last_write(mem(DATA, 2), 5), step(4));
    assert_eq!(trace.last_write(mem(DATA, 4), 10), step(9));
    assert_eq!(trace.writes(mem(DATA, 4)), [3, 4, 9]);
    let edited = trace.origin(mem(DATA + 2, 1), 6);
    assert_eq!((edited[0].position, &edited[0].via), (5, &Via::Edited));
    // Put together from a store and an edit, which no step did.
    let word = &trace.origin(mem(DATA, 4), 5)[0];
    assert!(matches!(word.via, Via::Computed { .. }));
    assert_eq!((word.position, word.step), (5, None));
    let half = &trace.origin(mem(DATA, 2), 5)[0];
    assert_eq!((half.position, half.step), (5, Some(4)));
    assert_eq!((trace.value(a1, 4), trace.value(a1, 5)), (Some(0), Some(7)));
    assert_eq!(trace.last_write(a1, 5), Some(WrittenBy::Edit(5)));
    assert_eq!(trace.last_write(a1, 6), step(5));
    // The same holds in a window that begins there.
    let window = Trace::new(fork.recording(), 5..8, Arc::default()).unwrap();
    assert_eq!(window.last_write(a1, 5), Some(WrittenBy::Edit(5)));
}

#[test]
fn rfind_looks_strictly_before_the_position() {
    let trace = record(&MIXED_STORES, &[]);
    let stores = |step: &Step| step.accesses.iter().any(|a| a.kind == AccessKind::Store);
    assert_eq!(trace.rfind(trace.end(), stores), Some(9));
    assert_eq!(trace.rfind(9, stores), Some(6));
    assert_eq!(trace.rfind(3, stores), None);
}

fn spans(trace: &Trace<Machine>) -> Vec<(usize, u64, u64, String)> {
    (0..=trace.max_depth())
        .flat_map(|depth| trace.frames(0, depth).map(move |f| (depth, f)))
        .map(|(depth, f)| (depth, f.start, f.end, trace.function_name(f.func)))
        .collect()
}

fn functions(code: &[u32], functions: &[(&str, u64, u64)]) -> Arc<Symbols> {
    let functions = functions.iter().map(|&(name, addr, size)| Symbol {
        name: name.into(),
        addr,
        size,
        kind: SymbolKind::Function,
    });
    let range = RAM_BASE..RAM_BASE + 4 * code.len() as u64;
    Arc::new(Symbols::new(functions, std::iter::once(range).collect()))
}

fn expected(spans: &[(usize, u64, u64, &str)]) -> Vec<(usize, u64, u64, String)> {
    let owned = |&(depth, start, end, name): &(_, _, _, &str)| (depth, start, end, name.into());
    spans.iter().map(owned).collect()
}

const TAIL_CALLS: [u32; 10] = [
    0x00c0_00ef, // start: jal f
    0x0080_00ef, // jal f
    EBREAK,
    0x0010_0513, // f: li a0, 1
    0x0040_006f, // j g
    0x0000_8413, // g: mv s0, ra
    0x00c0_00ef, // jal h
    0x0004_0093, // mv ra, s0
    0x0000_8067, // ret
    0x0000_8067, // h: ret
];

fn tail_call_symbols() -> Arc<Symbols> {
    let names = [
        ("start", RAM_BASE, 12),
        ("f", RAM_BASE + 12, 8),
        ("g", RAM_BASE + 20, 16),
        ("h", RAM_BASE + 36, 4),
    ];
    functions(&TAIL_CALLS, &names)
}

#[test]
fn tail_calls_follow_at_the_same_depth() {
    let mut run = load(&TAIL_CALLS);
    finish(&mut run, &[], 100);
    let trace = whole(&run, tail_call_symbols());
    let frames = [
        (0, 0, 17, "start"),
        (1, 1, 3, "f"),
        (1, 3, 8, "g"),
        (1, 9, 11, "f"),
        (1, 11, 16, "g"),
        (2, 5, 6, "h"),
        (2, 13, 14, "h"),
    ];
    assert_eq!(spans(&trace), expected(&frames));

    assert_eq!(trace.step_over(0, true), 8);
    assert_eq!(trace.step_over(8, false), 0);
    assert_eq!(trace.step_over(4, true), 6);
    assert_eq!(trace.step_out(2, true), 8);
    assert_eq!(trace.step_out(6, false), 0);
    assert_eq!(trace.step_out(5, true), 6);
    assert_eq!(trace.step_out(13, false), 12);
    let whole_run = (trace.step_out(0, true), trace.step_out(16, false));
    assert_eq!(whole_run, (17, 0));
    assert_eq!(trace.step_over(17, false), 16);
    let stack: Vec<_> = trace.call_stack(13).iter().map(|f| f.start).collect();
    assert_eq!(stack, [0, 11, 13]);
}

#[test]
fn the_end_of_a_window_belongs_to_the_step_that_comes_next() {
    let mut run = load(&TAIL_CALLS);
    let mut names = vec![];
    let mut trace = Trace::new(run.recording(), 0..0, tail_call_symbols()).unwrap();
    for _ in 0..8 {
        run.step().unwrap();
        trace.extend(run.recording());
        let stack = trace.call_stack(trace.end());
        names.push(trace.function_name(stack.last().unwrap().func));
    }
    assert_eq!(names, ["f", "f", "g", "g", "h", "g", "g", "start"]);
    // The last step returned, and the one before all of it was the call.
    assert_eq!(trace.step_over(8, false), 0);
    assert_eq!(trace.call_stack(8).len(), 1);
}

#[test]
fn a_window_that_begins_in_a_call_finds_its_callers_as_it_returns() {
    let mut run = load(&TAIL_CALLS);
    finish(&mut run, &[], 100);
    let trace = Trace::new(run.recording(), 5..17, tail_call_symbols()).unwrap();
    let frames = [
        (0, 5, 6, "h"),
        (0, 6, 8, "g"),
        (0, 8, 17, "start"),
        (1, 9, 11, "f"),
        (1, 11, 16, "g"),
        (2, 13, 14, "h"),
    ];
    assert_eq!(spans(&trace), expected(&frames));
    assert!(trace.frames(0, 0).all(|f| f.partial));
    assert!(trace.frames(0, 1).all(|f| !f.partial));
}

#[test]
fn stepping_on_a_live_machine_agrees_with_the_trace() {
    let symbols = tail_call_symbols();
    let mut run = load(&TAIL_CALLS);
    finish(&mut run, &[], 100);
    let trace = whole(&run, symbols.clone());
    for position in 0..15 {
        let mut over = run.fork_at(position).unwrap();
        assert_eq!(over.step_over(100, &symbols), Stop::Met);
        assert_eq!(over.position(), trace.step_over(position, true));
        let mut out = run.fork_at(position).unwrap();
        let stop = out.step_out(100, &symbols);
        assert_eq!(out.position(), trace.step_out(position, true));
        let returns = trace.frame_at(position).0 > 0;
        assert_eq!(stop == Stop::Met, returns, "from {position}");
    }
}

#[test]
fn recursion_nests_and_returns_to_the_innermost_call() {
    let trace = record(
        &[
            0x0030_0513, // li a0, 3
            0x8001_0137, // lui sp, 0x80010
            0x0080_00ef, // jal f
            EBREAK,
            0xff01_0113, // f: addi sp, sp, -16
            0x0011_2623, // sw ra, 12(sp)
            0x0005_0663, // beqz a0, out
            0xfff5_0513, // addi a0, a0, -1
            0xff1f_f0ef, // jal f
            0x00c1_2083, // out: lw ra, 12(sp)
            0x0101_0113, // addi sp, sp, 16
            0x0000_8067, // ret
        ],
        &[],
    );
    let spans: Vec<_> = spans(&trace).into_iter().map(|s| (s.0, s.1, s.2)).collect();
    let nested = [(0, 0, 34), (1, 3, 33), (2, 8, 30), (3, 13, 27), (4, 18, 24)];
    assert_eq!(spans, nested);
    assert_eq!(trace.function_name(RAM_BASE + 0x2c), "fn_80000010");
    assert_eq!(trace.function_name(RAM_BASE + 4), "fn_80000000");
    assert_eq!(trace.function_name(0x1234), "0x1234");
    let top = 0x8001_0000;
    assert!(trace.is_stack(top - 4) && trace.is_stack(top - 64));
    assert!(!trace.is_stack(top) && !trace.is_stack(top - 65));
}

#[test]
fn unbounded_recursion_is_recorded() {
    let trace = record(&[0x0000_00ef], &[]); // jal .
    assert_eq!(trace.max_depth(), 9999);
    assert_eq!(trace.frame_at(1000).0, 1000);
    assert_eq!(trace.step_out(1000, false), 999);
    assert_eq!(trace.step_out(1000, true), 10_000);
}

#[test]
fn longjmp_unwinds_to_the_function_it_lands_in() {
    let code = [
        0x0080_00ef, // start: jal f
        EBREAK,
        0x0000_8493, // f: mv s1, ra
        0x0140_00ef, // jal setjmp
        0x0005_1463, // bnez a0, done
        0x0180_00ef, // jal g
        0x0004_8093, // done: mv ra, s1
        0x0000_8067, // ret
        0x0000_8413, // setjmp: mv s0, ra
        0x0000_0513, // li a0, 0
        0x0000_8067, // ret
        0x0040_00ef, // g: jal h
        0x0010_0513, // h: li a0, 1
        0x0004_0093, // mv ra, s0
        0x0000_8067, // ret
    ];
    let names = [
        ("start", RAM_BASE, 8),
        ("f", RAM_BASE + 8, 24),
        ("setjmp", RAM_BASE + 32, 12),
        ("g", RAM_BASE + 44, 4),
        ("h", RAM_BASE + 48, 12),
    ];
    let mut run = load(&code);
    assert!(matches!(finish(&mut run, &[], 100), Stop::Halted(1)));
    let trace = whole(&run, functions(&code, &names));
    let frames = [
        (0, 0, 16, "start"),
        (1, 1, 15, "f"),
        (2, 3, 6, "setjmp"),
        (2, 8, 12, "g"),
        (3, 9, 12, "h"),
    ];
    assert_eq!(spans(&trace), expected(&frames));
}

/// Two threads that yield to each other through a trap handler, which swaps
/// their stack pointers and return addresses.
const THREADS: [u32; 24] = [
    0x0000_0297, // auipc t0, 0
    0x0302_8293, // addi t0, t0, 48
    0x3052_9073, // csrw mtvec, t0
    0x8001_0137, // lui sp, 0x80010
    0x8002_0437, // lui s0, 0x80020: stack of the other thread
    0x0000_0497, // auipc s1, 0
    0x0444_8493, // addi s1, s1, 68: where it starts
    0x01c0_00ef, // first: jal work
    0xffdf_f06f, // j first
    0x0000_0013, // nop
    0x0000_0013, // nop
    0x0000_0013, // nop
    0x3410_2373, // handler: csrr t1, mepc
    0x0080_006f, // j swap
    0x0140_006f, // work: j yield
    0x0043_0313, // swap: addi t1, t1, 4
    0x3414_9073, // csrw mepc, s1
    0x0003_0493, // mv s1, t1
    0x0180_006f, // j swap_stacks
    0x0000_0073, // yield: ecall
    0x0000_8067, // ret
    0xff9f_f0ef, // second: jal yield
    0xffdf_f06f, // j second
    0x0000_0013, // nop
];

#[test]
fn threads_have_stacks_of_their_own() {
    let mut code = THREADS.to_vec();
    code.extend([
        0x0001_0393, // swap_stacks: mv t2, sp
        0x0004_0113, // mv sp, s0
        0x0003_8413, // mv s0, t2
        0x3020_0073, // mret
    ]);
    // The return address belongs to the thread too.
    code.splice(24..24, [0x0000_8e13, 0x000e_8093, 0x000e_0e93]); // swaps ra and t4
    let names = [
        ("first", RAM_BASE, 48),
        ("handler", RAM_BASE + 48, 8),
        ("work", RAM_BASE + 56, 4),
        ("yield", RAM_BASE + 76, 8),
        ("second", RAM_BASE + 84, 12),
    ];
    let symbols = functions(&code, &names);
    let mut run = load(&code);
    finish(&mut run, &[], 400);
    let trace = whole(&run, symbols.clone());
    // However long they run, neither piles up frames.
    assert_eq!(trace.max_depth(), 2);
    let outer: Vec<_> = trace.frames(0, 0).collect();
    assert!(outer.len() > 10);
    for (i, frame) in outer.iter().enumerate() {
        let (thread, name) = [(0, "first"), (1, "second")][i % 2];
        assert_eq!(frame.thread, thread);
        assert_eq!(trace.function_name(frame.func), name);
    }
    assert!(trace.frames(0, 2).all(|f: Frame| f.trap));
    // No instruction says that it writes mepc, but a known step did.
    let (trapped, _) = trace.traps().next().unwrap();
    let mepc = &trace.origin(
        Location::Control {
            hart: 0,
            index: 0x341,
        },
        trapped + 1,
    )[0];
    assert_eq!((&mepc.via, mepc.step), (&Via::Machine, Some(trapped)));
    // Stepping over the yield comes back to the same thread.
    let yields = trace.visits(RAM_BASE + 76)[0];
    let back = trace.step_over(yields, true);
    assert_eq!(trace.state(back).unwrap().pc(), RAM_BASE + 80);
    assert_eq!(trace.frame_at(back).1.thread, 0);
    let mut live = run.fork_at(yields).unwrap();
    assert_eq!(live.step_over(1000, &symbols), Stop::Met);
    assert_eq!(live.position(), back);
    assert_eq!(trace.step_over(back, false), yields);
    for end in 0..run.position() {
        let trace = Trace::new(run.recording(), 0..end, symbols.clone()).unwrap();
        let stack = run.recording().call_stack(end, &symbols).unwrap();
        assert_eq!(stack, trace.call_stack(end));
    }
    // A window cannot tell a new thread from one it has not seen before.
    let window = Trace::new(run.recording(), yields..run.position(), symbols).unwrap();
    assert_eq!(window.max_depth(), 2);
    assert!(window.frames(0, 0).all(|f| f.partial));
}

/// Two threads that call the same function, which switches between them as a
/// kernel does: without a trap, by returning on another stack.
#[test]
fn a_return_to_another_stack_goes_on_in_its_thread() {
    let code = [
        0x8001_0137, // lui sp, 0x80010
        0x8002_0437, // lui s0, 0x80020: stack of the other thread
        0x0000_0497, // auipc s1, 0
        0x0284_8493, // addi s1, s1, 40: where it starts
        0x0080_00ef, // jal work
        0xffdf_f06f, // j .-4
        0xff01_0113, // work: addi sp, sp, -16
        0x0011_2023, // sw ra, 0(sp)
        0x0180_00ef, // jal swtch
        0x0001_2083, // lw ra, 0(sp)
        0x0101_0113, // addi sp, sp, 16
        0x0000_8067, // ret
        0xfe9f_f0ef, // second: jal work
        0xffdf_f06f, // j second
        0x0001_0293, // swtch: mv t0, sp
        0x0004_0113, // mv sp, s0
        0x0002_8413, // mv s0, t0
        0x0000_8293, // mv t0, ra
        0x0004_8093, // mv ra, s1
        0x0002_8493, // mv s1, t0
        0x0000_8067, // ret
    ];
    let names = [
        ("first", RAM_BASE, 24),
        ("work", RAM_BASE + 24, 24),
        ("second", RAM_BASE + 48, 8),
        ("swtch", RAM_BASE + 56, 28),
    ];
    let symbols = functions(&code, &names);
    let mut run = load(&code);
    finish(&mut run, &[], 400);
    let trace = whole(&run, symbols.clone());
    assert_eq!(trace.max_depth(), 2);
    let past = run.recording();
    let mut seen = [0; 2];
    for position in 4..run.position() {
        let machine = past.at(position).unwrap();
        let stack = past.call_stack(position, &symbols).unwrap();
        let name = |frame: &Frame| trace.function_name(frame.func);
        assert_eq!(name(stack.last().unwrap()), {
            let function = symbols.function_at(machine.pc()).unwrap();
            function.name.clone()
        });
        for frame in &stack[1..] {
            // The call itself, however often the thread was left since then.
            let entered = past.at(frame.call.unwrap() + 1).unwrap();
            assert_eq!(entered.pc(), frame.func);
        }
        if machine.pc() < RAM_BASE + 56 {
            let thread = usize::from(machine.register(2) > 0x8001_0000);
            seen[thread] += 1;
            assert_eq!(name(&stack[0]), ["first", "second"][thread], "{position}");
            assert_eq!(stack[0].thread, thread as u32);
        }

        // From the middle of a thread, too, a step over the switch ends in it.
        if machine.pc() == RAM_BASE + 32 && position + 100 < run.position() {
            let mut live = run.fork_at(position).unwrap();
            assert_eq!(live.step_over(1000, &symbols), Stop::Met);
            let now = live.machine();
            assert_eq!(now.pc(), RAM_BASE + 36);
            assert_eq!(now.register(2), machine.register(2));
            // Longer than the switch itself: the other thread ran.
            assert!(live.position() > position + 15);
        }

        let mut search = past.calls_at(position, &symbols);
        let in_parts = loop {
            if let Some(stack) = search.run(1 + position % 7) {
                break stack;
            }
        };
        assert_eq!(in_parts, stack);
    }
    assert!(seen.iter().all(|&count| count > 50), "{seen:?}");
}

/// Also if it begins in the middle of a function. That its callers are not known
/// is not because they came before the window.
#[test]
fn a_new_thread_is_in_a_function_from_the_start() {
    let code = [
        0x0000_0097, // boot: auipc ra, 0
        0x0200_8113, // addi sp, ra, 32
        0x3411_1073, // csrw mepc, sp
        0x0140_8093, // addi ra, ra, 20
        0x3020_0073, // mret, into the middle of fork
        0x0080_00ef, // parent: jal fork
        0x0000_006f, // j .
        0x0000_0013, // fork: nop
        0x0000_8067, // ret, where the thread begins
    ];
    let named = functions(
        &code,
        &[
            ("boot", RAM_BASE, 20),
            ("parent", RAM_BASE + 20, 8),
            ("fork", RAM_BASE + 28, 8),
        ],
    );
    for symbols in [named, Arc::default()] {
        let mut run = load(&code);
        run.run(7);
        let trace = whole(&run, symbols.clone());
        let at = |position| {
            let functions = |stack: Vec<Frame>| -> Vec<_> {
                let frames = stack.iter();
                frames.map(|f| (f.func - RAM_BASE, f.thread)).collect()
            };
            let stack = run.recording().call_stack(position, &symbols).unwrap();
            assert!(stack.iter().all(|frame| !frame.partial));
            let stack = functions(stack);
            assert_eq!(stack, functions(trace.call_stack(position)));
            stack
        };
        let is_named = symbols.function_at(RAM_BASE).is_some();
        assert_eq!(at(4), [(0, 0)]);
        assert_eq!(at(5), [(if is_named { 28 } else { 32 }, 1)]);
        assert_eq!(at(6), [(20, 1)]);
        assert_eq!(at(7), [(20, 1), (28, 1)]);
    }
}

/// Where the processes of [`three_processes`] begin.
const USER: u64 = 0x1_0000;
const SATP: u16 = 0x180;

/// A new process begins in the function that made it, whose caller called it in
/// another process.
#[test]
fn a_new_thread_leaves_the_function_that_it_begins_in() {
    let code = [
        0x0000_0297, // auipc t0, 0
        0x0182_8293, // addi t0, t0, 24: fork
        0x3412_9073, // csrw mepc, t0
        0x0102_8093, // addi ra, t0, 16: parent, behind its call
        0x8001_0137, // lui sp, 0x80010
        0x3020_0073, // mret
        0x0000_0513, // fork: li a0, 0
        0x0000_8067, // ret
        0x0000_0013, // parent: nop
        0xff5f_f0ef, // jal fork
        0x0000_0013, // nop
        0x0080_00ef, // jal leaf
        0xffdf_f06f, // j .-4
        0x0000_0013, // leaf: nop
        0xffdf_f06f, // j leaf
    ];
    let names = [
        ("kernel", RAM_BASE, 24),
        ("fork", RAM_BASE + 24, 8),
        ("parent", RAM_BASE + 32, 20),
        ("leaf", RAM_BASE + 52, 8),
    ];
    let symbols = functions(&code, &names);
    let mut run = load(&code);
    finish(&mut run, &[], 30);
    for start in [0, 2] {
        let trace = Trace::new(run.recording(), start..run.position(), symbols.clone()).unwrap();
        let stack = |position| -> Vec<String> {
            let frames = trace.call_stack(position);
            frames.iter().map(|f| trace.function_name(f.func)).collect()
        };
        assert_eq!(stack(6), ["fork"], "{start}");
        assert_eq!(stack(8), ["parent"], "{start}");
        assert_eq!(stack(run.position()), ["parent", "leaf"], "{start}");
    }
    let frames = run.recording().call_stack(8, &symbols).unwrap();
    assert_eq!(frames.last().unwrap().func, RAM_BASE + 32);
}

/// Three processes with the same code at the same addresses and the same stack
/// pointer, which take turns with every trap, and their address spaces. They go
/// on `skip` bytes after what trapped. Without their `code`, it is that they
/// have no memory yet.
fn three_processes(skip: u32, code: bool) -> (Machine, [u64; 3]) {
    const PAGE: u64 = 4096;
    const RING: u64 = RAM_BASE + 0x100;
    let entry = if code { 0xdb } else { 0 };
    let handler = [
        0x3400_22f3,              // handler: csrr t0, mscratch
        0x0012_a023,              // sw ra, 0(t0)
        0x0022_a223,              // sw sp, 4(t0)
        0x3410_2373,              // csrr t1, mepc
        0x0003_0313 | skip << 20, // addi t1, t1, skip
        0x0062_a423,              // sw t1, 8(t0)
        0x0102_a283,              // lw t0, 16(t0)
        0x3402_9073,              // csrw mscratch, t0
        0x0002_a083,              // lw ra, 0(t0)
        0x0042_a103,              // lw sp, 4(t0)
        0x0082_a303,              // lw t1, 8(t0)
        0x3413_1073,              // csrw mepc, t1
        0x00c2_a303,              // lw t1, 12(t0)
        0x1803_1073,              // csrw satp, t1
        0x1200_0073,              // sfence.vma
        0x3020_0073,              // mret
    ];
    let program = [
        0x0001_3137, // main: lui sp, 0x13
        0x0080_00ef, // jal work
        0xffdf_f06f, // j .-4
        0x0000_8913, // work: mv s2, ra
        0x00c0_00ef, // jal yield
        0x0009_0093, // mv ra, s2
        0x0000_8067, // ret
        0x0000_0073, // yield: ecall
        0x0000_8067, // ret
    ];
    let mut machine = Machine::new(Config {
        xlen: Xlen::Rv32,
        supervisor: true,
        ..config()
    })
    .unwrap();
    let mut put = |addr: u64, words: &[u32]| {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        assert!(machine.write(addr, &bytes));
    };
    let code = RAM_BASE + PAGE;
    put(RAM_BASE, &handler);
    put(code, &program);
    let spaces = [1, 2, 3].map(|i| {
        let (root, table) = (RAM_BASE + i * 0x1_0000, RAM_BASE + i * 0x1_0000 + PAGE);
        put(root, &[(table >> 12 << 10) as u32 | 1]);
        put(
            table + (USER >> 12) * 4,
            &[(code >> 12 << 10) as u32 | entry],
        );
        let satp = (1 << 31 | root >> 12) as u32;
        let next = RING + i % 3 * 20;
        put(RING + (i - 1) * 20, &[0, 0, USER as u32, satp, next as u32]);
        u64::from(satp)
    });
    for (control, value) in [(0x305, RAM_BASE), (0x340, RING), (SATP, spaces[0])] {
        assert!(machine.set_control(control, value));
    }
    machine.set_privilege(0);
    machine.set_pc(USER);
    (machine, spaces)
}

#[test]
fn processes_have_stacks_of_their_own() {
    let (machine, spaces) = three_processes(4, true);
    let mut run = Execution::new(machine);
    assert_eq!(run.run(400), Stop::Limit);
    let trace = whole(&run, Arc::default());
    let past = run.recording();
    let space = |position| past.at(position).unwrap().control(SATP).unwrap();
    let mut seen = [0; 3];
    for position in 0..run.position() {
        let stack = past.call_stack(position, &Arc::default()).unwrap();
        assert_eq!(trace.call_stack(position).len(), stack.len());
        let machine = past.at(position).unwrap();
        if machine.pc() >= RAM_BASE {
            continue;
        }
        let here = space(position);
        let process = spaces.iter().position(|&satp| satp == here).unwrap();
        seen[process] += 1;
        let depth = match (machine.pc() - USER) / 4 {
            0..3 => 1,
            3..7 => 2,
            _ => 3,
        };
        assert_eq!(stack.len(), depth, "{position}");
        for frame in &stack {
            assert_eq!(frame.thread, process as u32);
            assert!(!frame.trap);
            // Its own call, however often others ran since then.
            assert_eq!(space(frame.entered()), here);
            if frame.call.is_some() {
                assert_eq!(past.at(frame.entered()).unwrap().pc(), frame.func);
            }
        }
        // A step over the system call ends in the process that made it.
        if machine.pc() == USER + 28 && position + 100 < run.position() {
            let back = trace.step_over(position, true);
            assert_eq!(space(back), here);
            let mut live = run.fork_at(position).unwrap();
            assert_eq!(live.step_over(1000, &Arc::default()), Stop::Met);
            assert_eq!((live.position(), live.machine().pc()), (back, USER + 32));
        }
    }
    assert!(seen.iter().all(|&count| count > 30), "{seen:?}");
}

/// Systems bring in the memory of a process when it is used, so a trap can
/// return to where there is none yet.
#[test]
fn processes_are_told_apart_before_they_have_memory() {
    let (machine, spaces) = three_processes(0, false);
    let mut run = Execution::new(machine);
    assert_eq!(run.run(400), Stop::Limit);
    let past = run.recording();
    let mut seen = [0; 3];
    for position in 0..run.position() {
        let machine = past.at(position).unwrap();
        if machine.pc() != USER {
            continue;
        }
        let here = machine.control(SATP).unwrap();
        let process = spaces.iter().position(|&satp| satp == here).unwrap();
        seen[process] += 1;
        let stack = past.call_stack(position, &Arc::default()).unwrap();
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].thread, process as u32, "{position}");
    }
    assert!(seen.iter().all(|&count| count > 5), "{seen:?}");
}

#[test]
fn an_interrupt_does_not_end_a_step() {
    let code = [
        0x0000_0297, // auipc t0, 0
        0x01c2_8293, // addi t0, t0, 28
        0x3052_9073, // csrw mtvec, t0
        0x3040_5073, // csrwi mie, 0
        0x0015_0513, // loop: addi a0, a0, 1
        0xffdf_f06f, // j loop
        0x0000_0013, // nop
        0x0000_0013, // handler: nop
        0x3020_0073, // mret
    ];
    let mut run = load(&code);
    run.run(4);
    run.edit(Edit::Control {
        hart: 0,
        index: 0x304,
        value: 0x800,
    })
    .unwrap();
    run.edit(Edit::Control {
        hart: 0,
        index: 0x300,
        value: 0x1808,
    })
    .unwrap();
    assert!(run.send(Input::Interrupt { hart: 0, cause: 11 }));
    assert_eq!(run.step_over(100, &Arc::default()), Stop::Met);
    // The interrupt, two instructions of the handler, and the one meant.
    assert_eq!(run.position(), 8);
    assert_eq!(run.machine().pc(), RAM_BASE + 20);
}

#[test]
fn a_reserved_stack_object_is_still_stack() {
    let (_, trace) = monitor();
    let symbols = trace.symbols();
    let sp = trace.state(200).unwrap().register_of(0, 2);
    assert_eq!(symbols.object_at(sp).unwrap().name, "stack");
    assert!(trace.is_stack(sp));
    assert!(!trace.is_stack(symbols.find("limit").unwrap().addr));
}

#[test]
fn wide_registers_are_traced_whole() {
    let code = [
        0x8000_1437, // lui s0, 0x80001
        0x0014_1413, // slli s0, s0, 1
        0x0014_5413, // srli s0, s0, 1
        0xfff0_0513, // li a0, -1
        0x00a4_3023, // sd a0, 0(s0)
        0x0004_6583, // lwu a1, 0(s0)
        0x0045_a613, // slti a2, a1, 4
        EBREAK,
    ];
    let program = Program::load("x", &words(&code)).unwrap();
    let config = Config {
        xlen: Xlen::Rv64,
        ..config()
    };
    let mut machine = program.machine_with(config).unwrap();
    machine.set_register(8, 0);
    let mut run = Execution::new(machine);
    run.run(1);
    run.edit(Edit::Register {
        hart: 0,
        index: 8,
        value: DATA,
    })
    .unwrap();
    finish(&mut run, &[], 100);
    let trace = whole(&run, Arc::default());
    let hops = trace.origin(register(11), trace.end());
    let values: Vec<_> = hops.iter().map(|h| h.value).collect();
    assert_eq!(values, [0xffff_ffff, 0xffff_ffff, u64::MAX]);
    assert_eq!(hops[2].via, Via::Constant);
    assert_eq!(run.machine().flow(0x0000_8067), Flow::Return);
}

#[test]
fn a_fault_keeps_what_was_before_it_and_can_be_repaired() {
    // addi a0, a0, 1; lw a0, 0(a1); ebreak
    let mut run = load(&[0x0015_0513, 0x0005_a503, EBREAK]);
    assert!(matches!(run.run(100), Stop::Fault(_)));
    // The load has not happened.
    assert_eq!(run.position(), 1);
    let symbols = Arc::new(Symbols::default());
    let trace = Trace::new(run.recording(), 0..1, symbols).unwrap();
    assert_eq!(trace.value(register(10), 1), Some(1));
    assert_eq!(trace.step(1), None);
    assert_eq!(
        (trace.step_over(1, true), trace.step_over(1, false)),
        (1, 0)
    );

    let mut repaired = run.fork_at(1).unwrap();
    repaired
        .edit(Edit::Register {
            hart: 0,
            index: 11,
            value: 0x8000_0000,
        })
        .unwrap();
    assert_eq!(repaired.run(100), Stop::Halted(0x0015_0513));
    assert!(matches!(run.run(100), Stop::Fault(_)));
}

#[test]
fn a_recording_knows_the_callers_of_a_compiled_program() {
    let program = Program::load("monitor.elf", MONITOR).unwrap();
    let mut run = Execution::new(program.machine_with(config()).unwrap());
    finish(&mut run, &[70, 8, 41, 38, 44, 40, 39, 43, 45, 42], 100_000);
    let trace = whole(&run, program.symbols.clone());
    let past = run.recording();
    let mut deepest = 0;
    for position in (0..=run.position()).step_by(97) {
        let mut expected = trace.call_stack(position);
        // The trace knows how the calls went on.
        expected.iter_mut().for_each(|frame| frame.end = position);
        deepest = deepest.max(expected.len());
        let stack = past.call_stack(position, &program.symbols).unwrap();
        assert_eq!(stack, expected);
    }
    assert!(deepest > 3);
    assert_eq!(past.call_stack(run.position() + 1, &program.symbols), None);
}
