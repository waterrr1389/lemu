//! Going back, trying something else from there, and finding who did it.

use lemu::{
    Accesses, Breakpoints, Computer, Edit, Execution, Location, Observer, Program, Progress,
    Recording, Stop, Trace, Wait, Watch, WrittenBy,
    history::Nearby,
    riscv::{Config, Device, Ebreak, Input, Machine, RAM_BASE},
};
use std::sync::Arc;

const DATA: u64 = 0x8000_1000;
const EBREAK: u32 = 0x0010_0073;

fn execution(code: &[u32]) -> Execution<Machine> {
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let config = Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    };
    let program = Program::load("test", &image).unwrap();
    Execution::new(program.machine_with(config).unwrap())
}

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

fn echo(answers: &[u64]) -> Execution<Machine> {
    let mut run = execution(&ECHO);
    answers
        .iter()
        .for_each(|&a| assert!(run.provide(Input::Answer(a))));
    run
}

#[test]
fn a_changed_answer_leaves_the_others_as_they_were() {
    let mut run = echo(&[65, 66]);
    assert_eq!(run.run(100), Stop::Halted(65));
    assert_eq!(run.recording().output(), b"AB");

    let mut first = run.fork_at(1).unwrap();
    assert!(first.replace_answer(Input::Answer(67)));
    assert_eq!(first.run(100), Stop::Halted(67));
    assert_eq!(first.recording().output(), b"CB");

    let mut second = first.fork_at(2).unwrap();
    assert!(second.replace_answer(Input::Answer(68)));
    second.run(100);
    assert_eq!(second.recording().output(), b"CD");

    // Also those that are read again after the fork.
    let mut earlier = second.fork_at(1).unwrap();
    earlier
        .edit(Edit::Register {
            hart: 0,
            index: 7,
            value: 1,
        })
        .unwrap();
    earlier.run(100);
    assert_eq!(earlier.recording().output(), b"CD");
    assert_eq!(run.recording().output(), b"AB");
}

#[test]
fn answers_are_matched_by_read_wherever_it_happens() {
    let code = [
        0x1000_02b7, // lui t0, 0x10000
        0xfff3_0313, // loop: addi t1, t1, -1
        0xfe60_4ee3, // bgtz t1, loop
        0x0002_a503, // lw a0, 0(t0)
        0x0002_a583, // lw a1, 0(t0)
        0x40b5_0533, // sub a0, a0, a1
        EBREAK,
    ];
    let mut run = execution(&code);
    for answer in [50, 8] {
        let reads = run.run(100);
        let wait = Wait::Answer {
            addr: 0x1000_0000,
            size: 4,
        };
        assert_eq!(reads, Stop::Waiting(wait));
        assert!(run.send(Input::Answer(answer)));
    }
    assert_eq!(run.run(100), Stop::Halted(42));
    // The reads come later, or earlier than in the original.
    let mut later = run.fork_at(0).unwrap();
    later
        .edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 20,
        })
        .unwrap();
    assert_eq!(later.run(100), Stop::Halted(42));
    let mut sooner = later.fork_at(0).unwrap();
    sooner
        .edit(Edit::Register {
            hart: 0,
            index: 6,
            value: 1,
        })
        .unwrap();
    assert_eq!(sooner.run(100), Stop::Halted(42));
    // Without them, somebody has to answer again.
    let mut alone = run.fork_at(0).unwrap();
    alone.forget_schedule();
    assert!(matches!(alone.run(100), Stop::Waiting(_)));
    assert_eq!(alone.position(), 3);
}

/// Sleeps for ever and counts its interrupts in `s1`.
const SLEEPER: [u32; 10] = [
    0x0000_0297, // auipc t0, 0
    0x01c2_8293, // addi t0, t0, 28
    0x3052_9073, // csrw mtvec, t0
    0xfff0_0313, // li t1, -1
    0x3043_1073, // csrw mie, t1
    0x1050_0073, // loop: wfi
    0xffdf_f06f, // j loop
    0x0014_8493, // handler: addi s1, s1, 1
    0x3400_1073, // csrw mscratch, zero
    0x3020_0073, // mret
];

#[test]
fn what_comes_next_wakes_a_program_that_sleeps() {
    let mut run = execution(&SLEEPER);
    run.edit(Edit::Control {
        hart: 0,
        index: 0x300,
        value: 0x1888,
    })
    .unwrap();
    for at in [1_000_000, 2_000_000, 3_000_000] {
        assert!(run.schedule(at, Input::Interrupt { hart: 0, cause: 11 }));
    }
    // The program cannot reach these positions while it sleeps.
    assert_eq!(run.run(1000), Stop::Waiting(Wait::Interrupt));
    assert_eq!(run.machine().register(9), 3);
    assert_eq!(run.scheduled().count(), 0);
    let again = run.fork_at(0).unwrap();
    assert_eq!(again.scheduled().count(), 3);
}

#[test]
fn a_breakpoint_lets_the_run_go_on() {
    let code = [
        0x0010_0513, // li a0, 1
        0x0015_0513, // loop: addi a0, a0, 1
        0xffdf_f06f, // j loop
    ];
    let mut run = execution(&code);
    let places = Breakpoints {
        code: [RAM_BASE, RAM_BASE + 4].into(),
        ..Breakpoints::default()
    };
    // The run is at the first one already.
    let mut met = vec![];
    for _ in 0..3 {
        met.push(run.run_to(100, &places).unwrap().step);
    }
    assert_eq!(met, [1, 3, 5]);
    assert_eq!(run.position(), 5);
    assert_eq!(run.run_to(1, &places), Err(Stop::Limit));

    let past = run.recording();
    let mut back = vec![];
    let mut at = past.end();
    while let Some(hit) = past.last_hit(at, &places) {
        at = hit.step;
        back.push(at);
    }
    assert_eq!(back, [5, 3, 1, 0]);
    assert_eq!(past.next_hit(1, &places).unwrap().step, 3);
    assert_eq!(run.position(), 6);
}

#[test]
fn a_lookout_lasts_for_a_run_in_parts() {
    let mut run = execution(&[0x0010_0513, 0x0015_0513, 0xffdf_f06f]);
    let places = Breakpoints {
        code: [RAM_BASE + 4].into(),
        ..Breakpoints::default()
    };
    run.run(1);
    let mut lookout = places.lookout(run.machine());
    let mut parts = 0;
    while run.run_with(1, &mut lookout) != Stop::Met {
        parts += 1;
    }
    assert_eq!((parts, run.position()), (1, 3));
    assert_eq!(lookout.hit().unwrap().step, 3);
}

#[test]
fn a_cancelled_search_answers_nothing() {
    let mut run = execution(&[0x0000_006f]); // j .
    run.run(3_000_000);
    let progress = Arc::new(Progress::default());
    let past = run.recording().with_progress(progress.clone());
    let register = Location::Register { hart: 0, index: 1 };
    assert_eq!(
        past.last_write(register, past.end()),
        Some(WrittenBy::Initial)
    );
    assert!(progress.position() > 1_000_000);
    progress.cancel();
    assert_eq!(past.last_write(register, past.end()), None);
    assert_eq!(past.rfind(past.end(), |_| true), None);
    assert!(past.at(5).is_none());
    assert!(run.recording().at(5).is_some());
}

#[test]
fn a_cancelled_replay_ends_where_its_observer_was_asked_last() {
    struct Cancels(Arc<Progress>, u64);
    impl Observer<Machine> for Cancels {
        fn stop(&mut self, machine: &Machine) -> bool {
            self.1 = machine.position();
            if self.1 == 1_500_000 {
                self.0.cancel();
            }
            false
        }
    }
    let mut run = execution(&[0x0000_006f]); // j .
    run.run(5_000_000);
    let progress = Arc::new(Progress::default());
    let past = run.recording().with_progress(progress.clone());
    let mut observer = Cancels(progress, 0);
    let mut nearby = Nearby::default();
    let end = past.end();
    let machine = nearby
        .replay_until_cancelled(&past, 0, end, &mut observer)
        .unwrap();
    assert!((1_500_000..end).contains(&machine.position()));
    assert_eq!(observer.1, machine.position());
    assert!(run.recording().at(machine.position()).unwrap() == machine);
    // There is nothing to return once it is cancelled.
    let again = nearby.replay_until_cancelled(&past, 0, end, &mut observer);
    assert!(again.is_none_or(|machine| machine.position() == 0));
}

#[test]
fn a_watch_stops_after_the_access_also_if_it_was_the_last() {
    let code = [
        0x8000_1437, // lui s0, 0x80001
        0x0084_2023, // sw s0, 0(s0)
        0x0014_4503, // lbu a0, 1(s0)
        EBREAK,
    ];
    let mut run = execution(&code);
    let mut places = Breakpoints::default();
    places.watches.push(Watch {
        addr: DATA + 1,
        size: 1,
        accesses: Accesses::Reads,
    });
    let hit = run.run_to(100, &places).unwrap();
    assert_eq!((hit.step, run.position()), (2, 3));
    assert_eq!(hit.access.unwrap().value, 0x10);
    assert_eq!(run.run_to(100, &places), Err(Stop::Halted(0x10)));
    places.watches[0].accesses = Accesses::Writes;
    let end = run.recording().end();
    assert_eq!(run.recording().last_hit(end, &places).unwrap().step, 1);
}

#[test]
fn an_observer_is_asked_once_at_each_position() {
    struct Asked(Vec<u64>);
    impl Observer<Machine> for Asked {
        fn stop(&mut self, machine: &Machine) -> bool {
            self.0.push(machine.position());
            false
        }
    }
    let mut run = echo(&[65, 66]);
    // Splits the run, once at a position where it also ends.
    assert!(run.schedule(4, Input::Interrupt { hart: 0, cause: 3 }));
    assert!(run.schedule(7, Input::Interrupt { hart: 0, cause: 3 }));
    let mut asked = Asked(vec![]);
    assert_eq!(run.run_with(100, &mut asked), Stop::Halted(65));
    assert_eq!(asked.0, (0..=7).collect::<Vec<_>>());
}

#[test]
fn an_input_that_is_scheduled_late_is_repeated_by_a_fork() {
    let mut run = execution(&[0x0015_0513, 0xffdf_f06f]); // addi a0, a0, 1; j .-4
    run.run(100);
    // Both arrive now; the second must not come before the first in a fork.
    assert!(run.schedule(80, Input::Interrupt { hart: 0, cause: 3 }));
    assert!(run.schedule(60, Input::Interrupt { hart: 0, cause: 7 }));
    let fork = run.fork_at(50).unwrap();
    let arrivals = |run: &Execution<Machine>| -> Vec<_> {
        let events = run.recording().events().iter();
        events.map(|(at, event)| (*at, event.clone())).collect()
    };
    let mut both = [run, fork];
    for run in &mut both {
        run.run(200 - run.position());
    }
    let [run, fork] = both;
    assert_eq!(
        arrivals(&run).iter().map(|e| e.0).collect::<Vec<_>>(),
        [100, 100]
    );
    assert_eq!(arrivals(&fork), arrivals(&run));
    assert!(fork.machine() == run.machine());
}

#[test]
fn traps_and_returns_write_control_registers() {
    let code = [
        0x0000_0297, // auipc t0, 0
        0x0182_8293, // addi t0, t0, 24
        0x3052_9073, // csrw mtvec, t0
        0x3422_9073, // csrw mcause, t0
        0x0000_0073, // 4: ecall
        EBREAK,
        0x3020_0073, // 5: handler: mret
    ];
    let mut run = execution(&code);
    run.run(6);
    let past = run.recording();
    let last = |csr, at| {
        past.last_write(
            Location::Control {
                hart: 0,
                index: csr,
            },
            at,
        )
        .unwrap()
    };
    let (mstatus, mepc, mcause, mtval) = (0x300, 0x341, 0x342, 0x343);
    assert_eq!(last(mcause, 4), WrittenBy::Step(3));
    for csr in [mstatus, mepc, mcause, mtval] {
        assert_eq!(last(csr, 5), WrittenBy::Step(4), "{csr:#x}");
    }
    assert_eq!(last(mstatus, 6), WrittenBy::Step(5));
    assert_eq!(last(mepc, 6), WrittenBy::Step(4));

    let mut machine = past.at(4).unwrap();
    let step = lemu::Step::take(&mut machine).unwrap();
    assert!(step.controls.contains(&(mcause, 11)));
    assert!(step.controls.contains(&(mepc, RAM_BASE + 16)));
}

#[test]
fn the_culprit_is_found_and_the_run_repaired() {
    let code = [
        0x8000_1437, // lui s0, 0x80001
        0x0084_2023, // sw s0, 0(s0)
        0x0004_0023, // sb zero, 0(s0)
        0x0004_01a3, // sb zero, 3(s0)
        0x0004_2583, // lw a1, 0(s0)
        0x0005_a503, // lw a0, 0(a1)
        EBREAK,
    ];
    let mut run = execution(&code);
    assert!(matches!(run.run(100), Stop::Fault(_)));
    let pointer = Location::Memory {
        addr: DATA,
        size: 4,
    };
    let last = run.recording().last_write(pointer, run.position());
    assert_eq!(last, Some(WrittenBy::Step(3)));
    let before = run.recording().at(3).unwrap();
    let mut value = [0; 4];
    assert!(before.read(DATA, &mut value));
    assert_eq!(value, [0, 0x10, 0, 0x80]);

    let mut repaired = run.fork_at(3).unwrap();
    repaired
        .edit(Edit::Pc {
            hart: 0,
            value: RAM_BASE + 16,
        })
        .unwrap();
    assert_eq!(repaired.run(100), Stop::Halted(0x8000_1000));
    let bytes = vec![0; 4];
    repaired.edit(Edit::Memory { addr: DATA, bytes }).unwrap();
    let edited = repaired
        .recording()
        .last_write(pointer, repaired.position());
    assert_eq!(edited, Some(WrittenBy::Edit(repaired.position())));
}

#[test]
fn impossible_edits_change_nothing() {
    let mut run = echo(&[]);
    let before = run.machine().clone();
    let memory = |addr, count| Edit::Memory {
        addr,
        bytes: vec![1; count],
    };
    for edit in [
        Edit::Register {
            hart: 0,
            index: 0,
            value: 1,
        },
        Edit::Register {
            hart: 0,
            index: 32,
            value: 1,
        },
        Edit::Register {
            hart: 0,
            index: 1,
            value: 1 << 32,
        },
        Edit::Control {
            hart: 0,
            index: 0x7ff,
            value: 1,
        },
        Edit::Pc {
            hart: 0,
            value: 1 << 32,
        },
        memory(0x1000_0000, 1),
        memory(u64::MAX, 4),
        memory(RAM_BASE + (128 << 20) - 1, 2),
    ] {
        assert!(run.edit(edit.clone()).is_err(), "{edit:?}");
    }
    assert!(*run.machine() == before);
    assert!(run.recording().events().is_empty());
}

#[test]
fn events_that_cannot_have_happened_are_refused() {
    use lemu::Event;
    let start = echo(&[]).machine().clone();
    let repeat = |events: &[(u64, Event<Input>)], end| {
        Execution::repeat(start.clone(), events.iter().cloned(), end).map(|run| run.position())
    };
    let answer = |at| (at, Event::Input(Input::Answer(65)));
    assert_eq!(repeat(&[answer(1), answer(2)], 6), Ok(6));
    assert!(repeat(&[answer(2), answer(1)], 6).is_err());
    assert!(repeat(&[answer(1)], 6).unwrap_err().contains("ends at 2"));
    assert!(repeat(&[answer(1), answer(2)], 7).is_err());
    let edit = Event::Edit(Edit::Register {
        hart: 0,
        index: 99,
        value: 0,
    });
    assert!(repeat(&[(0, edit)], 0).is_err());
}

#[test]
fn a_copy_of_the_past_can_be_searched_on_another_thread() {
    fn shareable<T: Clone + Send + Sync>(_: &T) {}
    let mut run = echo(&[65, 66]);
    run.run(4);
    let past: Recording<Machine> = run.recording().clone();
    shareable(&past);
    let search = std::thread::spawn(move || (past.end(), past.rfind(4, |m| m.register(10) == 0)));
    run.run(100);
    assert_eq!(search.join().unwrap(), (4, Some(1)));
}

#[test]
fn a_bus_error_for_a_store_is_repeated_by_a_fork() {
    // lui t0, 0x10000; then 1: lw a0, 0(t0); sw a0, 0(t0); j 1b
    let code = [0x1000_02b7, 0x0002_a503, 0x00a2_a023, 0xff9f_f06f];
    let image: Vec<u8> = code.iter().flat_map(|i: &u32| i.to_le_bytes()).collect();
    let config = Config {
        devices: vec![(0x1000_0000, 8, Device::External)],
        ..Config::default()
    };
    let program = Program::load("test", &image).unwrap();
    let mut machine = program.machine_with(config).unwrap();
    // csrr t1, mepc; addi t1, t1, 4; csrw mepc, t1; mret
    let handler = [0x3410_2373, 0x0043_0313, 0x3413_1073, 0x3020_0073u32];
    let handler: Vec<u8> = handler.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE + 0x100, &handler));
    assert!(machine.set_control(0x305, RAM_BASE + 0x100));
    assert!(machine.set_control(0x300, 3 << 11));

    let mut run = Execution::new(machine);
    for answer in 1..=9 {
        assert!(run.provide(Input::Answer(answer)));
    }
    let store = |m: &Machine| m.pc() == RAM_BASE + 8;
    assert_eq!(run.run_until(100, store), Stop::Met);
    let failed = run.position();
    assert!(run.send(Input::BusError));
    run.run(20);
    assert_eq!(run.machine().control(0x342), Some(7));
    for position in 0..=run.position() {
        let mut fork = run.fork_at(position).unwrap();
        fork.run(run.position() - position);
        assert!(fork.machine() == run.machine(), "from {position}");
        assert_eq!(fork.recording().events(), run.recording().events());
    }
    let cause = Location::Control {
        hart: 0,
        index: 0x342,
    };
    let last = run.recording().last_write(cause, run.position());
    assert_eq!(last, Some(WrittenBy::Step(failed)));
}

/// Four instructions that do nothing, and a jump to itself.
const IDLE: [u32; 5] = [0x13, 0x13, 0x13, 0x13, 0x6f];

#[test]
fn a_breakpoint_at_the_end_is_met_where_an_edit_led() {
    let mut run = execution(&IDLE);
    run.run(2);
    run.edit(Edit::Pc {
        hart: 0,
        value: RAM_BASE + 16,
    })
    .unwrap();
    // The answer does not depend on whether the recording goes on.
    for _ in 0..2 {
        let hit = |pc| {
            let places = Breakpoints {
                code: [pc].into(),
                ..Breakpoints::default()
            };
            run.recording().next_hit(0, &places).map(|hit| hit.step)
        };
        assert_eq!((hit(RAM_BASE + 8), hit(RAM_BASE + 16)), (None, Some(2)));
        run.run(1);
    }
}

#[test]
fn a_traced_step_continues_where_it_did_before_an_edit() {
    let mut run = execution(&IDLE);
    run.run(2);
    run.edit(Edit::Register {
        hart: 0,
        index: 5,
        value: 1,
    })
    .unwrap();
    run.edit(Edit::Pc {
        hart: 0,
        value: RAM_BASE + 16,
    })
    .unwrap();
    run.run(1);
    let trace = Trace::new(run.recording(), 0..3, Arc::default()).unwrap();
    assert_eq!(trace.step(1).unwrap().next, RAM_BASE + 8);
    assert_eq!(trace.step(2).unwrap().pc, RAM_BASE + 16);
}

#[test]
fn a_hart_that_is_not_there_has_nothing() {
    let mut run = execution(&[0x0015_0513, EBREAK]); // addi a0, a0, 1
    let (hart, index, value) = (1, 10, 5);
    for edit in [
        Edit::Register { hart, index, value },
        Edit::Control {
            hart,
            index: 0x340,
            value,
        },
        Edit::Pc {
            hart,
            value: RAM_BASE,
        },
    ] {
        assert_eq!(run.edit(edit), Err("there is no hart 1".into()));
    }
    run.run(1);
    let trace = Trace::new(run.recording(), 0..1, Arc::default()).unwrap();
    let mscratch = Location::Control { hart, index: 0x340 };
    for place in [Location::Register { hart, index }, mscratch] {
        assert_eq!(trace.value(place, 1), None);
        assert_eq!(trace.writes(place), []);
        assert!(trace.origin(place, 1).is_empty());
        let last = run.recording().last_write(place, 1);
        assert_eq!(last, Some(WrittenBy::Initial));
    }
}
