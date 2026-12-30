//! Where two histories part, and what that changed in the end.
#![allow(clippy::single_range_in_vec_init)]

use lemu::{
    Computer, Edit, Execution, HartDifference, Program, Stop, compare, compare_machines,
    riscv::{Config, Ebreak, Input, Machine},
};

const DATA: u64 = 0x8000_1000;
const EBREAK: u32 = 0x0010_0073;

/// Two reads, printed; the second only if they differ.
const ECHO: [u32; 7] = [
    0x1000_02b7, // lui t0, 0x10000
    0x0002_a503, // lw a0, 0(t0)
    0x0002_a583, // lw a1, 0(t0)
    0x00a2_8023, // sb a0, 0(t0)
    0x00b5_0463, // beq a0, a1, +8
    0x00b2_8023, // sb a1, 0(t0)
    EBREAK,
];

const STORES: [u32; 4] = [
    0x8000_1437, // lui s0, 0x80001
    0x0084_2023, // sw s0, 0(s0)
    0x0004_2583, // lw a1, 0(s0)
    EBREAK,
];

fn load(code: &[u32]) -> Execution<Machine> {
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let config = Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    };
    let program = Program::load("test", &image).unwrap();
    Execution::new(program.machine_with(config).unwrap())
}

fn echo(answers: [u64; 2]) -> Execution<Machine> {
    let mut run = load(&ECHO);
    for answer in answers {
        assert!(run.provide(Input::Answer(answer)));
    }
    assert!(matches!(run.run(100), Stop::Halted(_)));
    run
}

#[test]
fn the_divergence_of_runs_of_different_length_is_found() {
    let a = echo([65, 65]);
    let mut b = a.fork_at(2).unwrap();
    assert!(b.replace_answer(Input::Answer(66)));
    b.run(100);
    assert_eq!((a.position(), b.position()), (6, 7));
    for (x, y, a1) in [(&a, &b, (11, 65, 66)), (&b, &a, (11, 66, 65))] {
        let found = compare(x.recording(), y.recording()).unwrap();
        assert_eq!(found.shared, Some(2));
        assert_eq!((found.diverged, found.split), (Some(2), Some(4)));
        assert_eq!(found.end.harts[0].registers, [a1]);
        assert!(found.end.memory.is_empty() && found.output && !found.end.equal);
    }
    let same = compare(a.recording(), a.recording()).unwrap();
    assert_eq!(
        (same.shared, same.diverged, same.split),
        (Some(6), None, None)
    );
    assert!(same.end.equal && !same.output);
}

#[test]
fn an_edit_counts_before_it_has_an_effect() {
    let mut run = load(&STORES);
    run.run(100);
    let mut fork = run.fork_at(1).unwrap();
    let addr = DATA + 0x103;
    let bytes = vec![1, 2];
    fork.edit(Edit::Memory { addr, bytes }).unwrap();
    fork.run(100);
    let found = compare(run.recording(), fork.recording()).unwrap();
    assert_eq!(
        (found.shared, found.diverged, found.split),
        (Some(1), None, None)
    );
    // Whole words, and the two are next to each other.
    assert_eq!(found.end.memory, [DATA + 0x100..DATA + 0x108]);
    assert!(found.end.harts.is_empty());
}

#[test]
fn a_difference_that_vanishes_does_not_split_the_paths() {
    let mut run = load(&STORES);
    run.run(100);
    let mut fork = run.fork_at(2).unwrap();
    fork.edit(Edit::Register {
        hart: 0,
        index: 11,
        value: 5,
    })
    .unwrap();
    fork.run(100);
    let found = compare(run.recording(), fork.recording()).unwrap();
    assert_eq!(
        (found.shared, found.diverged, found.split),
        (Some(2), None, None)
    );
    assert!(found.end.equal);
}

#[test]
fn another_path_by_edit_splits_before_it() {
    let mut run = load(&STORES);
    run.run(100);
    let mut fork = run.fork_at(2).unwrap();
    fork.edit(Edit::Pc {
        hart: 0,
        value: 0x8000_000c,
    })
    .unwrap();
    fork.run(100);
    let found = compare(run.recording(), fork.recording()).unwrap();
    assert_eq!(
        (found.shared, found.diverged, found.split),
        (Some(2), Some(2), Some(1))
    );
}

#[test]
fn a_late_split_of_long_runs_is_found() {
    let code = [
        0x0015_0513, // addi a0, a0, 1
        0xfeb5_1ee3, // bne a0, a1, .-4
        EBREAK,
    ];
    let run = |end| {
        let mut run = load(&code);
        run.run(10);
        run.edit(Edit::Register {
            hart: 0,
            index: 11,
            value: end,
        })
        .unwrap();
        run.run(u64::MAX);
        run
    };
    let (a, b) = (run(300_000), run(300_001));
    let found = compare(a.recording(), b.recording()).unwrap();
    assert_eq!((found.shared, found.diverged), (Some(10), Some(600_000)));
    assert_eq!(found.split, Some(599_999));
}

#[test]
fn different_programs_share_nothing() {
    let (mut a, mut b) = (load(&STORES), load(&ECHO));
    a.run(1);
    b.run(1);
    let found = compare(a.recording(), b.recording()).unwrap();
    assert_eq!((found.shared, found.diverged), (None, Some(0)));
}

#[test]
fn machines_with_other_memory_are_compared_too() {
    let small = Config {
        ram: vec![(0x8000_0000, 4096)],
        ..Config::default()
    };
    let mut a = Machine::new(small).unwrap();
    let b = Machine::new(Config::default()).unwrap();
    assert!(a.write(0x8000_0010, &[1]));
    a.set_register(3, 9);
    assert!(a.set_control(0x340, 4));
    let found = compare_machines(&a, &b);
    let hart = HartDifference {
        registers: vec![(3, 9, 0)],
        controls: vec![(0x340, 4, 0)],
        ..HartDifference::default()
    };
    assert_eq!(found.harts, [hart]);
    assert_eq!(found.memory.first(), Some(&(0x8000_0010..0x8000_0014)));
    assert_eq!(found.memory.last(), Some(&(0x8000_1000..0x8800_0000)));
}

#[test]
fn an_answer_replaced_by_its_equal_changes_nothing() {
    let run = echo([65, 66]);
    let mut same = run.fork_at(1).unwrap();
    assert!(same.replace_answer(Input::Answer(65)));
    same.run(100);
    let found = compare(run.recording(), same.recording()).unwrap();
    assert_eq!((found.shared, found.diverged), (Some(run.position()), None));
    assert!(found.end.equal && !found.output);

    // Equal edits after it are recognized as equal, too.
    let edited = |run: &Execution<Machine>| {
        let mut fork = run.fork_at(2).unwrap();
        fork.edit(Edit::Register {
            hart: 0,
            index: 7,
            value: 1,
        })
        .unwrap();
        fork.run(100);
        fork
    };
    let (a, b) = (edited(&run), edited(&same));
    let shared = |a: &Execution<Machine>, b: &Execution<Machine>| {
        compare(a.recording(), b.recording()).unwrap().shared
    };
    assert_eq!(shared(&a, &b), Some(a.position()));
    assert_eq!(shared(&run, &b), Some(2));
}
