use crate::{backend::Backend, *};
use std::sync::Arc;

const BASE: u64 = crate::BASE as u64;
/// A compiled program with calls, recursion, data and output: Studio's demo.
const MONITOR: &[u8] = include_bytes!("../../studio/demo/monitor.elf");
const DATA: u64 = 0x8000_1000;
const EBREAK: u32 = 0x0010_0073;
const JUMP_SELF: u32 = 0x0000_006f;

const LUI_T0_INPUT: u32 = 0x1000_02b7;
const LW_A0_INPUT: u32 = 0x0002_a503;
const LW_A1_INPUT: u32 = 0x0002_a583;

fn program(code: &[u32], inputs: &[u64]) -> Program {
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let mut program = Program::load("test.bin", &image).unwrap();
    program.inputs = inputs.into();
    program
}

fn record(code: &[u32], inputs: &[u64]) -> Trace {
    Trace::record(Arc::new(program(code, inputs)))
}

/// Two frames of samples; the other rounds read zeros and stay empty.
fn monitor() -> Trace {
    let mut program = Program::load("monitor.elf", MONITOR).unwrap();
    let frames = [
        [8, 45, 52, 47, 71, 49, 44, 50, 46, 500],
        [5, 62, 57, 74, 59, 61, 0, 0, 0, 1000],
    ];
    program.inputs = [70]
        .into_iter()
        .chain(frames.into_iter().flatten())
        .collect();
    Trace::record(Arc::new(program))
}

fn mem(addr: u64, size: u8) -> Location {
    Location::Mem { addr, size }
}

/// Checks every position of `trace` against the interpreter running freely
/// from the start, apart from the edits.
fn assert_matches_direct_run(trace: &Trace) {
    let program = trace.program();
    let mut machine = program.start.clone();
    let mut inputs = 0;
    let mut output = String::new();
    let mut touched = vec![];
    for pos in 0..=trace.len() {
        let mut input = None;
        for &(_, edit) in trace.edits().iter().filter(|e| e.0 == pos) {
            match edit {
                Edit::Reg(i, value) => machine.set_reg(i, value),
                Edit::Mem { addr, size, value } => {
                    assert!(machine.write(addr, &value.to_le_bytes()[..size.into()]));
                    touched.push(addr);
                }
                Edit::Input(value) => input = Some(value),
            }
        }
        assert_state(trace, pos, &machine, &touched);
        if pos % 97 == 0 || pos == trace.len() {
            assert!(trace.machine(pos) == machine.0, "machine at {pos}");
        }
        assert_eq!(trace.output(pos), output, "output at {pos}");
        if pos == trace.len() {
            break;
        }
        let step = trace.step(pos);
        assert_eq!(step.pc, machine.pc());
        let mut value = None;
        match step.mem {
            Some(a) if a.kind == AccessKind::Input => {
                let scripted = trace.script().get(inputs).copied().unwrap_or(0);
                value = Some(input.unwrap_or(scripted));
                inputs += 1;
            }
            Some(a) if a.kind == AccessKind::Store => touched.push(a.addr),
            Some(a) if a.kind == AccessKind::Output => output.push(a.value as u8 as char),
            _ => {}
        }
        machine.step(value).unwrap();
    }
    match trace.outcome() {
        Outcome::Exited(code) => assert!(machine.halted() && machine.reg(10) == *code),
        Outcome::Limit => assert_eq!(trace.len(), MAX_STEPS),
        Outcome::Fault { pc, message } => {
            assert_eq!(*pc, machine.pc());
            assert_eq!(machine.step(Some(0)), Err(message.clone()));
        }
    }
}

fn assert_state(trace: &Trace, pos: usize, machine: &Backend, touched: &[u64]) {
    let state = trace.state(pos);
    assert_eq!(state.pc(), machine.pc(), "pc at {pos}");
    for i in 0..32 {
        assert_eq!(state.reg(i), machine.reg(i), "x{i} at {pos}");
    }
    // Neighbours too, at an offset that does not match the words.
    for addr in touched.iter().rev().take(8) {
        let (mut seen, mut expected) = ([0; 11], [0; 11]);
        assert!(state.read(addr - 5, &mut seen) && machine.read(addr - 5, &mut expected));
        assert_eq!(seen, expected, "memory near {addr:#x} at {pos}");
    }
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
fn states_match_direct_execution() {
    let trace = record(&MIXED_STORES, &[]);
    assert_eq!(*trace.outcome(), Outcome::Exited(0x1234_5678));
    assert_matches_direct_run(&trace);
    let demo = monitor();
    assert_matches_direct_run(&demo);
}

#[test]
fn overlapping_writes_are_told_apart_by_byte() {
    let trace = record(&MIXED_STORES, &[]);
    let end = trace.len();
    assert_eq!(trace.writes(mem(DATA, 4)), [3, 4, 9]);
    assert_eq!(trace.writes(mem(DATA, 1)), [3, 9]);
    assert_eq!(trace.writes(mem(DATA + 1, 1)), [3, 4, 9]);
    // The unaligned store covers bytes 6 to 9 and appears once.
    assert_eq!(trace.writes(mem(DATA + 4, 8)), [6]);
    assert_eq!(trace.writes(mem(DATA + 4, 2)), [0usize; 0]);
    assert_eq!(trace.writes(mem(DATA + 9, 1)), [6]);

    assert_eq!(trace.last_write(mem(DATA, 1), 5), Write::Step(3));
    assert_eq!(trace.last_write(mem(DATA, 2), 5), Write::Step(4));
    assert_eq!(trace.last_write(mem(DATA, 4), 3), Write::Initial);
    assert_eq!(trace.last_write(mem(DATA, 4), 4), Write::Step(3));
    assert_eq!(trace.last_write(mem(DATA + 4, 2), end), Write::Initial);
    assert_eq!(trace.value(mem(DATA, 4), 5), Some(0x1234_0078));
    assert_eq!(trace.value(mem(DATA + 5, 4), end), Some(0x3456_7800));
    assert_eq!(trace.value(mem(DATA, 9), end), None);
    assert_eq!(trace.value(mem(0x1000_0000, 4), end), None);
    assert_eq!(trace.value(Location::Reg(32), end), None);

    // Two aligned words were written, the second and third by one store.
    assert_eq!(trace.stores(), [3, 4, 6, 9]);
    assert_eq!(trace.store_rows(), 3);
    let rows: Vec<_> = (0..4).map(|k| trace.store_row(k)).collect();
    assert_eq!(rows, [0, 0, 1, 0]);
}

#[test]
fn origin_of_a_word_written_in_parts_lists_the_parts() {
    let trace = record(&MIXED_STORES, &[]);
    let hops = trace.origin(Location::Reg(11), 6);
    assert_eq!(hops.len(), 2);
    assert_eq!((hops[0].pos, &hops[0].via), (6, &Via::Copy));
    assert_eq!((hops[1].pos, hops[1].loc), (5, mem(DATA, 4)));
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
    assert_eq!((zero[0].pos, &zero[0].via), (5, &Via::Constant));
    let low = trace.origin(sources[0].0, *at);
    assert_eq!((low[0].pos, &low[0].via), (4, &Via::Copy));
    // LUI and ADDI build one constant.
    assert_eq!((low[1].pos, &low[1].via), (3, &Via::Constant));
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
    let hops = trace.origin(Location::Reg(13), trace.len());
    let path: Vec<_> = hops.iter().map(|h| (h.pos, h.loc, h.value)).collect();
    assert_eq!(
        path,
        [
            (8, Location::Reg(13), 0xffff_fff0),
            (6, Location::Reg(12), 0xf0),
            (5, mem(DATA + 5, 1), 0xf0),
            (3, Location::Reg(11), 0xf0),
            (2, Location::Reg(10), 0xf0),
        ]
    );
    assert_eq!(hops[4].via, Via::Input { index: 0 });
    // Before the read, the register held its initial value.
    let before = trace.origin(Location::Reg(10), 1);
    assert_eq!((before[0].pos, &before[0].via), (0, &Via::Initial));
}

#[test]
fn origin_stops_where_a_value_is_made() {
    let trace = record(&COPIES, &[0xf0]);
    let sum = trace.origin(Location::Reg(17), trace.len());
    let sources = vec![(Location::Reg(14), 0xffff_fff1), (Location::Reg(15), 3)];
    assert_eq!(sum.len(), 1);
    assert_eq!(sum[0].via, Via::Computed { at: 11, sources });
    let three = trace.origin(Location::Reg(15), 11);
    assert_eq!(three[0].via, Via::Constant);
    let untouched = trace.origin(Location::Reg(16), trace.len());
    assert_eq!(untouched.last().unwrap().via, Via::Initial);
    assert_eq!(untouched.last().unwrap().loc, mem(DATA + 16, 4));
    assert!(trace.origin(mem(0, 4), 3).is_empty());
    assert_eq!(
        trace.sources(5),
        [(Location::Reg(8), DATA), (mem(DATA + 5, 1), 0xf0)]
    );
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
    let hops = trace.origin(Location::Reg(10), trace.len());
    assert!((2..1000).contains(&hops.len()));
    assert!(hops.is_sorted_by(|a, b| a.pos > b.pos));
}

/// Two reads, printed; the second only if they differ.
const ECHO: [u32; 7] = [
    LUI_T0_INPUT,
    LW_A0_INPUT,
    LW_A1_INPUT,
    0x00a2_8023, // sb a0, 0(t0)
    0x00b5_0463, // beq a0, a1, +8
    0x00b2_8023, // sb a1, 0(t0)
    EBREAK,
];

#[test]
fn forks_equal_a_direct_run_with_the_edit() {
    let demo = monitor();
    let stack = demo.state(1000).reg(2);
    let limit = demo.program().symbols.find("limit").unwrap().addr;
    let pos = demo.inputs()[1];
    for (pos, edit) in [
        (pos, Edit::Input(9)),
        (0, Edit::Reg(31, 5)),
        (1000, Edit::Reg(10, 0)),
        (1000, Edit::Reg(2, stack - 64)),
        (
            1500,
            Edit::Mem {
                addr: limit,
                size: 4,
                value: 1,
            },
        ),
        (
            1500,
            Edit::Mem {
                addr: limit - 2,
                size: 4,
                value: 0x0100_0000,
            },
        ),
        (demo.len() - 1, Edit::Reg(10, 9)),
    ] {
        let fork = demo.fork(pos, edit).unwrap();
        assert_eq!(fork.edit(), Some((pos, edit)));
        for i in 0..pos {
            assert_eq!(fork.step(i), demo.step(i));
        }
        assert_matches_direct_run(&fork);
    }
}

#[test]
fn forks_of_forks_keep_their_parents_inputs() {
    let trace = record(&ECHO, &[65, 66]);
    assert_eq!(trace.output(trace.len()), "AB");
    assert_eq!(trace.outputs(), [3, 5]);
    let first = trace.fork(1, Edit::Input(67)).unwrap();
    assert_eq!(first.output(first.len()), "CB");
    let second = first.fork(2, Edit::Input(68)).unwrap();
    assert_eq!(second.output(second.len()), "CD");
    assert_matches_direct_run(&second);
    // The parent's inputs stay, also those read again after the fork.
    let earlier = second.fork(1, Edit::Reg(7, 1)).unwrap();
    assert_eq!(earlier.output(earlier.len()), "CD");
    assert_eq!(earlier.script(), [67, 68]);
    assert_eq!(
        earlier.edits(),
        [(1, Edit::Input(67)), (1, Edit::Reg(7, 1))]
    );
    assert_matches_direct_run(&earlier);
    // Two edits at one position both hold, the later one on top.
    let again = earlier.fork(1, Edit::Reg(7, 2)).unwrap();
    assert_eq!(again.state(1).reg(7), 2);
    assert_matches_direct_run(&again);
}

#[test]
fn edits_take_effect_at_their_position() {
    let trace = record(&MIXED_STORES, &[]);
    let fork = trace
        .fork(
            5,
            Edit::Mem {
                addr: DATA + 2,
                size: 1,
                value: 0xff,
            },
        )
        .unwrap();
    assert_eq!(fork.value(mem(DATA, 4), 4), Some(0x1234_5678));
    assert_eq!(fork.value(mem(DATA, 4), 5), Some(0x12ff_0078));
    assert_eq!(fork.last_write(mem(DATA, 4), 4), Write::Step(3));
    assert_eq!(fork.last_write(mem(DATA, 4), 5), Write::Edit(5));
    assert_eq!(fork.last_write(mem(DATA, 2), 5), Write::Step(4));
    assert_eq!(fork.last_write(mem(DATA, 4), 10), Write::Step(9));
    assert_eq!(fork.writes(mem(DATA, 4)), [3, 4, 9]);
    let edited = fork.origin(mem(DATA + 2, 1), 6);
    assert_eq!((edited[0].pos, &edited[0].via), (5, &Via::Edited));

    let fork = trace.fork(5, Edit::Reg(11, 7)).unwrap();
    assert_eq!((fork.state(4).reg(11), fork.state(5).reg(11)), (0, 7));
    assert_eq!(fork.last_write(Location::Reg(11), 5), Write::Edit(5));
    assert_eq!(fork.last_write(Location::Reg(11), 6), Write::Step(5));
}

#[test]
fn impossible_edits_are_refused() {
    let trace = record(&ECHO, &[65, 66]);
    let end = trace.len();
    for (pos, edit) in [
        (end + 1, Edit::Reg(1, 0)),
        (end, Edit::Reg(1, 0)),
        (end, Edit::Input(0)),
        (0, Edit::Input(0)),
        (1, Edit::Input(1 << 32)),
        (1, Edit::Reg(0, 1)),
        (1, Edit::Reg(32, 1)),
        (1, Edit::Reg(1, 1 << 32)),
        (
            1,
            Edit::Mem {
                addr: DATA,
                size: 1,
                value: 256,
            },
        ),
        (
            1,
            Edit::Mem {
                addr: DATA,
                size: 0,
                value: 0,
            },
        ),
        (
            1,
            Edit::Mem {
                addr: 0x1000_0000,
                size: 1,
                value: 0,
            },
        ),
        (
            1,
            Edit::Mem {
                addr: u64::MAX,
                size: 4,
                value: 0,
            },
        ),
    ] {
        assert!(trace.fork(pos, edit).is_err(), "{edit:?} at {pos}");
    }
}

#[test]
fn a_fault_keeps_the_prefix_and_can_be_repaired() {
    // lw a0, 0(a1); ebreak
    let trace = record(&[0x0005_a503, EBREAK], &[]);
    let Outcome::Fault { pc: BASE, message } = trace.outcome() else {
        panic!("{:?}", trace.outcome());
    };
    assert_eq!(message, "address 0x00000000 is outside RAM");
    assert_eq!(trace.len(), 0);
    assert_eq!(trace.frame_at(0).0, 0);
    assert_eq!(
        (trace.step_over(0, true), trace.step_over(0, false)),
        (0, 0)
    );
    let fork = trace.fork(0, Edit::Reg(11, BASE)).unwrap();
    assert_eq!(*fork.outcome(), Outcome::Exited(0x0005_a503));
    assert_matches_direct_run(&fork);

    let trace = record(&[LUI_T0_INPUT, 0], &[]);
    assert_eq!(trace.len(), 1);
    assert_matches_direct_run(&trace);
}

#[test]
fn a_recording_stops_at_the_limit() {
    let trace = record(&[JUMP_SELF], &[]);
    assert_eq!((trace.len(), trace.outcome()), (MAX_STEPS, &Outcome::Limit));
    assert_eq!(trace.visits(BASE).len(), MAX_STEPS);
    assert_eq!(trace.visits(BASE)[7], 7);
    assert!(trace.visits(BASE + 4).is_empty());
    assert!(trace.fork(MAX_STEPS, Edit::Reg(1, 0)).is_err());
    let fork = trace.fork(MAX_STEPS - 1, Edit::Reg(1, 0)).unwrap();
    assert_eq!(fork.len(), MAX_STEPS);
}

fn frames(trace: &Trace) -> Vec<(usize, usize, usize, String)> {
    (0..=trace.max_depth())
        .flat_map(|depth| trace.frames(depth).iter().map(move |f| (depth, f)))
        .map(|(depth, f)| (depth, f.start, f.end, trace.function_name(f.func)))
        .collect()
}

fn named(code: &[u32], functions: &[(&str, u64, u64)]) -> Trace {
    let mut program = program(code, &[]);
    program.symbols = Symbols::of_functions(functions);
    Trace::record(Arc::new(program))
}

#[test]
fn tail_calls_follow_at_the_same_depth() {
    let trace = named(
        &[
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
        ],
        &[
            ("start", BASE, 12),
            ("f", BASE + 12, 8),
            ("g", BASE + 20, 16),
            ("h", BASE + 36, 4),
        ],
    );
    let expected = [
        (0, 0, 17, "start"),
        (1, 1, 3, "f"),
        (1, 3, 8, "g"),
        (1, 9, 11, "f"),
        (1, 11, 16, "g"),
        (2, 5, 6, "h"),
        (2, 13, 14, "h"),
    ];
    let expected = expected.map(|(d, start, end, name)| (d, start, end, name.to_string()));
    assert_eq!(frames(&trace), expected);

    assert_eq!(trace.step_over(0, true), 8);
    assert_eq!(trace.step_over(8, false), 0);
    assert_eq!(trace.step_over(4, true), 6);
    assert_eq!(trace.step_out(2, true), 8);
    assert_eq!(trace.step_out(6, false), 0);
    assert_eq!(trace.step_out(5, true), 6);
    assert_eq!(trace.step_out(13, false), 12);
    assert_eq!(
        (trace.step_out(0, true), trace.step_out(16, false)),
        (17, 0)
    );
    assert_eq!(trace.step_over(17, false), 16);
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
    let spans: Vec<_> = frames(&trace)
        .into_iter()
        .map(|(depth, start, end, _)| (depth, start, end))
        .collect();
    assert_eq!(
        spans,
        [(0, 0, 34), (1, 3, 33), (2, 8, 30), (3, 13, 27), (4, 18, 24)]
    );
    assert_eq!(trace.function_name(BASE + 0x2c), "fn_80000010");
    assert_eq!(trace.function_name(BASE + 4), "fn_80000000");
    assert_eq!(trace.function_name(0x1234), "0x1234");
    assert!(trace.is_stack(0x8001_0000 - 4) && trace.is_stack(0x8001_0000 - 64));
    assert!(!trace.is_stack(0x8001_0000) && !trace.is_stack(0x8001_0000 - 65));
}

#[test]
fn unbounded_recursion_is_recorded() {
    let trace = record(&[0x0000_00ef], &[]); // jal .
    assert_eq!(trace.max_depth(), MAX_STEPS - 1);
    assert_eq!(trace.frame_at(1000).0, 1000);
    assert_eq!(trace.step_out(1000, false), 999);
    assert_eq!(trace.step_out(1000, true), MAX_STEPS);
}

#[test]
fn longjmp_unwinds_to_the_function_it_lands_in() {
    let trace = named(
        &[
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
        ],
        &[
            ("start", BASE, 8),
            ("f", BASE + 8, 24),
            ("setjmp", BASE + 32, 12),
            ("g", BASE + 44, 4),
            ("h", BASE + 48, 12),
        ],
    );
    assert_eq!(*trace.outcome(), Outcome::Exited(1));
    let expected = [
        (0, 0, 16, "start"),
        (1, 1, 15, "f"),
        (2, 3, 6, "setjmp"),
        (2, 8, 12, "g"),
        (3, 9, 12, "h"),
    ];
    let expected = expected.map(|(d, start, end, name)| (d, start, end, name.to_string()));
    assert_eq!(frames(&trace), expected);
}

#[test]
fn comparison_finds_the_divergence_of_runs_of_different_length() {
    let a = record(&ECHO, &[65, 65]);
    let b = a.fork(2, Edit::Input(66)).unwrap();
    assert_eq!((a.len(), b.len()), (6, 7));
    for (x, y, regs) in [(&a, &b, (11, 65, 66)), (&b, &a, (11, 66, 65))] {
        let diff = compare(x, y);
        assert_eq!((diff.shared, diff.split), (2, Some(4)));
        assert_eq!(diff.regs, [regs]);
        assert!(diff.memory.is_empty() && diff.output_differs);
    }
    let same = compare(&a, &a);
    assert_eq!((same.shared, same.split), (a.len(), None));
    assert!(same.regs.is_empty() && same.memory.is_empty() && !same.output_differs);
}

#[test]
fn comparison_reports_words_changed_by_an_edit_alone() {
    let trace = record(&MIXED_STORES, &[]);
    let addr = DATA + 0x103;
    let fork = trace
        .fork(
            4,
            Edit::Mem {
                addr,
                size: 2,
                value: 0x201,
            },
        )
        .unwrap();
    let diff = compare(&trace, &fork);
    // Every step is the same, but the states part at the edit.
    assert_eq!((diff.shared, diff.split), (4, None));
    let word = |addr, b| MemDiff {
        addr,
        size: 4,
        a: 0,
        b,
    };
    assert_eq!(
        diff.memory,
        [word(DATA + 0x100, 0x0100_0000), word(DATA + 0x104, 2)]
    );
}

#[test]
fn load_reports_what_is_wrong() {
    assert!(Program::load("x", &[]).err().unwrap().contains("empty"));
    let large = vec![0; (32 << 20) + 1];
    assert!(Program::load("x", &large).err().unwrap().contains("RAM"));
    let broken = Program::load("x", b"\x7fELF").err().unwrap();
    assert!(broken.contains("truncated"));
}

#[test]
fn nested_functions_are_found_from_the_inside_out() {
    let symbols = Symbols::of_functions(&[
        ("outer", 0x100, 0x80),
        ("inner", 0x110, 0x10),
        ("last", 0x200, 4),
    ]);
    let name = |addr| symbols.function_at(addr).map(|s| s.name.as_str());
    assert_eq!(name(0x10f), Some("outer"));
    assert_eq!(name(0x11f), Some("inner"));
    assert_eq!(name(0x120), Some("outer"));
    assert_eq!(name(0x180), None);
    assert_eq!(symbols.label(0x120).unwrap(), "outer+0x20");
}

#[test]
fn rfind_looks_strictly_before_the_position() {
    let trace = record(&MIXED_STORES, &[]);
    let stores = |step: &Step| step.mem.is_some_and(|a| a.kind == AccessKind::Store);
    assert_eq!(trace.rfind(trace.len(), stores), Some(9));
    assert_eq!(trace.rfind(9, stores), Some(6));
    assert_eq!(trace.rfind(3, stores), None);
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
    let upper = trace.origin(Location::Reg(11), trace.len());
    let sources = vec![(Location::Reg(10), 0x1234_5678)];
    assert_eq!((upper.len(), upper[1].value), (2, 0x56));
    assert_eq!(upper[1].via, Via::Computed { at: 3, sources });
    let low = trace.origin(Location::Reg(12), trace.len());
    assert_eq!((&low[1].via, low[2].loc), (&Via::Copy, Location::Reg(10)));
}

#[test]
fn a_jump_leaves_a_constant() {
    let trace = record(&[0x0040_036f, EBREAK], &[]); // jal t1, +4
    let hops = trace.origin(Location::Reg(6), 1);
    assert_eq!((hops.len(), &hops[0].via), (1, &Via::Constant));
    assert_eq!(trace.step_over(usize::MAX, true), trace.len());
}

#[test]
fn an_input_edit_without_effect_does_not_end_the_shared_part() {
    let trace = record(&ECHO, &[65, 66]);
    let same = trace.fork(1, Edit::Input(65)).unwrap();
    assert_eq!(compare(&trace, &same).shared, trace.len());
    // Equal state edits are recognized next to such an input edit.
    let reg = Edit::Reg(7, 1);
    let (a, b) = (trace.fork(2, reg).unwrap(), same.fork(2, reg).unwrap());
    assert_eq!(compare(&a, &b).shared, a.len());
    assert_eq!(compare(&trace, &b).shared, 2);
}

#[test]
fn a_reserved_stack_object_is_still_stack() {
    let trace = monitor();
    let symbols = &trace.program().symbols;
    let sp = trace.state(200).reg(2);
    assert_eq!(symbols.object_at(sp).unwrap().name, "stack");
    assert!(trace.is_stack(sp));
    assert!(!trace.is_stack(symbols.find("limit").unwrap().addr));
}

#[test]
fn claimed_code_is_limited_to_ram_and_listed_once() {
    let word = |file: &[u8], at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let mut file = MONITOR.to_vec();
    let sections = word(&file, 32) as usize;
    // Sections 1 to 3 become code: all addresses, a part of RAM, below RAM.
    for (i, addr, size) in [
        (1, 0x1000, 0xffff_0000),
        (2, 0x8000_0010, 16),
        (3, 0x1000, 0x1000),
    ] {
        for (field, value) in [(8, 6u32), (12, addr), (20, size)] {
            let at = sections + i * 40 + field;
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    let program = Program::load("x", &file).unwrap();
    assert_eq!((program.code.len(), &program.code[0]), (1, &program.memory));
}
