//! Properties of the RISC-V machine that conformance programs do not reach.

use lemu::{
    Access, AccessKind, Computer, Idle, Inspect, Observer, STEPS_PER_TICK, Step, Stop, Trap, Turns,
    Wait,
    riscv::{
        Config, Device, Ebreak, Exception, Input, Machine, Misaligned, RAM_BASE, Xlen,
        device::{Clint, ClintHart},
    },
};

const EBREAK: u32 = 0x0010_0073;
const WFI: u32 = 0x1050_0073;
const NOP: u32 = 0x13;

/// A machine with these instructions at the start of RAM, which end the run
/// with EBREAK.
fn machine(config: Config, program: &[u32]) -> Machine {
    let mut machine = Machine::new(Config {
        ebreak: Ebreak::Halt,
        ..config
    })
    .unwrap();
    let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &image));
    machine
}

fn rv64() -> Config {
    Config {
        xlen: Xlen::Rv64,
        ..Config::default()
    }
}

#[derive(Default)]
struct Log {
    accesses: Vec<Access>,
    traps: Vec<Trap>,
}

impl Observer<Machine> for Log {
    fn access(&mut self, access: Access) {
        self.accesses.push(access);
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.traps.push(trap);
    }
}

#[test]
fn a_step_that_waits_changes_nothing_and_accesses_nothing() {
    // lw a0, 0(t0); ebreak
    let mut m = machine(Config::default(), &[0x0002_a503, EBREAK]);
    m.set_register(5, 0x1000_0000);
    let before = m.clone();
    let mut log = Log::default();
    let wait = Wait::Answer {
        addr: 0x1000_0000,
        size: 4,
    };
    assert_eq!(m.run_with(9, &mut log), Stop::Waiting(wait));
    assert_eq!(log.accesses.len(), 0);
    assert!(m == before);
    assert!(m.send(Input::Answer(7)));
    assert_eq!(m.run_with(9, &mut log), Stop::Halted(7));
    assert_eq!(m.position(), 2);
    assert_eq!(log.accesses[0].kind, AccessKind::Input);
}

#[test]
fn input_that_nothing_takes_is_refused() {
    let config = Config {
        devices: vec![],
        ..Config::default()
    };
    let mut m = machine(config, &[]);
    let before = m.clone();
    for input in [
        Input::Answer(1),
        Input::Serial(1),
        Input::Key {
            code: 1,
            down: true,
        },
        Input::Interrupt { hart: 0, cause: 5 },
        Input::Interrupt {
            hart: 0,
            cause: 200,
        },
        Input::Interrupt { hart: 1, cause: 3 },
    ] {
        assert!(!m.send(input), "{input:?}");
    }
    assert!(m == before);
    assert!(m.send(Input::Interrupt { hart: 0, cause: 3 }));
}

#[test]
fn sleep_ends_with_a_timer_or_something_from_outside() {
    let mut m = machine(Config::default(), &[WFI, NOP, EBREAK]);
    assert!(m.set_control(0x304, 1 << 11 | 1 << 7));
    // The timer is not set. WFI completes, and nothing runs after it.
    for _ in 0..2 {
        assert_eq!(m.run(9), Stop::Waiting(Wait::Interrupt));
        assert_eq!((m.position(), m.pc()), (1, RAM_BASE + 4));
    }
    let asleep = m.clone();
    assert!(m.send(Input::Interrupt { hart: 0, cause: 3 }));
    assert_eq!(
        m.run(9),
        Stop::Waiting(Wait::Interrupt),
        "it is not enabled"
    );
    assert!(m.send(Input::Interrupt { hart: 0, cause: 11 }));
    assert_eq!(m.run(9), Stop::Halted(0));
    // Changing what the hart listens to can wake it too.
    let mut m = asleep;
    assert!(m.send(Input::Interrupt { hart: 0, cause: 3 }) && m.set_control(0x304, 1 << 3));
    assert_eq!(m.run(9), Stop::Halted(0));
}

#[test]
fn sleep_moves_the_clock_to_the_timer() {
    let set = |compare| {
        let hart = ClintHart {
            compare,
            ..ClintHart::default()
        };
        let clint = Clint { harts: vec![hart] };
        Config {
            devices: vec![(0x0200_0000, 0x1_0000, Device::Clint(clint))],
            ..rv64()
        }
    };
    let mut m = machine(set(1000), &[WFI, EBREAK]);
    assert!(m.set_control(0x304, 1 << 7));
    assert_eq!(m.run(1), Stop::Limit);
    assert_eq!(m.time(), 1000);
    assert_eq!(m.run(9), Stop::Halted(0));
}

#[test]
fn a_timer_works_after_the_clock_was_set_back() {
    // sd zero, 0(t0); sd a1, 0(t1); csrsi mstatus, 8; j .
    let mut m = machine(
        rv64(),
        &[0x0002_b023, 0x00b3_3023, 0x3004_6073, 0x0000_006f],
    );
    m.set_pc(RAM_BASE + 12);
    m.run(50 * STEPS_PER_TICK);
    assert!(m.set_control(0x304, 1 << 7) && m.set_control(0x305, RAM_BASE));
    m.set_pc(RAM_BASE);
    m.set_register(5, 0x0200_bff8);
    m.set_register(6, 0x0200_4000);
    m.set_register(11, 5);
    let mut log = Log::default();
    m.run_with(6 * STEPS_PER_TICK, &mut log);
    assert_eq!(log.traps.first().map(|trap| trap.cause), Some(7));
}

#[test]
fn an_atomic_takes_nothing_from_a_device_that_refuses_it() {
    // amoadd.w a0, a1, (t0)
    let config = Config {
        devices: vec![(0x1000_0000, 8, Device::Uart(Default::default()))],
        ..Config::default()
    };
    let mut m = machine(config, &[0x00b2_a52f]);
    m.set_register(5, 0x1000_0000);
    assert!(m.send(Input::Serial(b'x')));
    let before = m.clone();
    assert!(matches!(m.run(1), Stop::Fault(e) if e.0.cause == 7));
    assert!(m == before);
}

#[test]
fn writing_the_upper_half_of_a_software_interrupt_keeps_the_lower() {
    // sw a1, 0(t0); sw zero, 4(t0)
    let mut m = machine(rv64(), &[0x00b2_a023, 0x0002_a223]);
    m.set_register(5, 0x0200_0000);
    m.set_register(11, 1);
    m.run(2);
    assert_eq!(m.control(0x344), Some(1 << 3));
}

#[test]
fn a_quotient_and_its_remainder_make_up_the_number() {
    // divu a2, a0, a1; remu a3, a0, a1; ebreak
    let program = [0x02b5_5633, 0x02b5_76b3, EBREAK];
    for config in [Config::default(), rv64()] {
        let mut m = machine(config, &program);
        m.set_register(10, 2034);
        m.set_register(11, 17);
        assert_eq!(m.run(3), Stop::Halted(2034));
        assert_eq!((m.register(12), m.register(13)), (119, 11));
    }
}

#[test]
fn ram_ends_exactly_where_configured() {
    let with = |ram| Config {
        ram,
        ..Config::default()
    };
    // lw a0, 0(t0); ebreak
    let program = [0x0002_a503, EBREAK];
    let mut m = machine(with(vec![(RAM_BASE, 0x1002)]), &program);
    assert!(!m.write(RAM_BASE + 0x1002, &[1]));
    m.set_register(5, RAM_BASE + 0x1000);
    match m.run(1) {
        Stop::Fault(e) => assert_eq!((e.0.cause, e.0.value), (5, RAM_BASE + 0x1002)),
        stop => panic!("{stop:?}"),
    }
    // Adjoining RAMs are one.
    let halves = vec![(RAM_BASE, 0x1000), (RAM_BASE + 0x1000, 0x1000)];
    let mut m = machine(with(halves), &program);
    assert!(m.write(RAM_BASE + 0xffe, &[4, 3, 2, 1]));
    m.set_register(5, RAM_BASE + 0xffe);
    assert_eq!(m.run(9), Stop::Halted(0x0102_0304));
}

#[test]
fn ending_the_machine_is_an_access_like_others() {
    // sw a1, 0(t0)
    let config = Config {
        devices: vec![(0x10_0000, 0x1000, Device::Finisher)],
        ..Config::default()
    };
    let mut m = machine(config, &[0x00b2_a023]);
    m.set_register(5, 0x10_0000);
    m.set_register(11, 3 << 16 | 0x3333);
    let mut log = Log::default();
    assert_eq!(m.run_with(9, &mut log), Stop::Halted(3));
    assert_eq!(log.accesses.len(), 1);
}

#[test]
fn values_from_outside_fit_the_registers() {
    let mut m = machine(Config::default(), &[NOP]);
    m.set_pc(0x1_8000_0001);
    assert_eq!(m.pc(), RAM_BASE);
    assert!(m.set_control(0x340, u64::MAX) && m.set_control(0xb02, 5));
    assert_eq!(m.control(0x340), Some(0xffff_ffff));
    assert_eq!(m.control(0xb02), Some(5));
    m.run(1);
    assert_eq!(m.control(0xb02), Some(6));
}

#[test]
fn a_step_can_be_taken_with_everything_it_did() {
    // amoadd.w a0, a1, (a2); csrrw a3, mscratch, a1; ecall
    let program = [0x00b6_252f, 0x3405_96f3, 0x73, EBREAK];
    let mut m = machine(Config::default(), &program);
    assert!(m.write(RAM_BASE + 0x100, &40u32.to_le_bytes()));
    m.set_register(11, 2);
    m.set_register(12, RAM_BASE + 0x100);
    let access = |kind, value| Access {
        addr: RAM_BASE + 0x100,
        virt: RAM_BASE + 0x100,
        value,
        size: 4,
        kind,
    };
    let step = Step::take(&mut m).unwrap();
    assert_eq!((step.pc, step.next), (RAM_BASE, RAM_BASE + 4));
    assert_eq!(step.inst, Some((0x00b6_252f, 4)));
    assert_eq!((step.hart, &step.registers[..]), (0, &[(10, 40)][..]));
    assert_eq!(
        step.accesses,
        [access(AccessKind::Load, 40), access(AccessKind::Store, 42)]
    );
    let step = Step::take(&mut m).unwrap();
    assert_eq!(
        (step.registers, step.controls),
        (vec![(13, 0)], vec![(0x340, 2)])
    );
    // The handler at address zero cannot be fetched.
    let before = m.clone();
    assert!(matches!(Step::take(&mut m), Err(Stop::Fault(_))));
    assert!(m == before);
    // Ending the program is a step as well, the last one.
    m.set_pc(RAM_BASE + 12);
    assert_eq!(Step::take(&mut m).unwrap().inst, Some((EBREAK, 4)));
    assert_eq!(Step::take(&mut m), Err(Stop::Halted(40)));
}

#[test]
fn the_outside_can_answer_with_a_bus_error() {
    // lw a0, 0(t0); sw a0, 0(t0); amoadd.w a0, a0, (t0); amoadd.w a0, a0, (t0)
    let program = [0x0002_a503, 0x00a2_a023, 0x00a2_a52f, 0x00a2_a52f];
    let config = Config {
        devices: vec![(0x1000_0000, 8, Device::External)],
        ..Config::default()
    };
    let mut m = machine(config, &program);
    m.set_register(5, 0x1000_0000);
    // Without a handler nothing completes, and the error is still to come.
    assert!(m.send(Input::BusError));
    let before = m.clone();
    assert!(matches!(m.run(1), Stop::Fault(e) if (e.0.cause, e.0.value) == (5, 0x1000_0000)));
    assert!(m == before);

    // The handler skips the instruction: csrr t1, mepc; addi t1, t1, 4;
    // csrw mepc, t1; mret
    let handler = [0x3410_2373, 0x0043_0313, 0x3413_1073, 0x3020_0073u32];
    let handler: Vec<u8> = handler.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(m.write(RAM_BASE + 0x100, &handler));
    assert!(m.set_control(0x305, RAM_BASE + 0x100) && m.set_control(0x300, 3 << 11));
    let answers = [
        Input::BusError,
        Input::Answer(1),
        Input::BusError,
        Input::BusError,
    ];
    assert!(answers.into_iter().all(|input| m.send(input)));
    let mut log = Log::default();
    m.run_with(20, &mut log);
    let causes: Vec<_> = log.traps.iter().map(|trap| trap.cause).collect();
    // The first atomic is answered, and its store is part of the same access.
    assert_eq!(causes[..3], [5, 7, 7]);
    assert_eq!(m.register(10), 1);
}

#[test]
fn misaligned_accesses_trap_where_configured() {
    // lw a0, 1(t0); lbu a0, 1(t0); sh a0, 1(t0)
    for (program, cause) in [(0x0012_a503, 4), (0x0012_c503, 0), (0x00a2_90a3, 6)] {
        let config = Config {
            misaligned: Misaligned::Trap,
            ..Config::default()
        };
        let mut m = machine(config, &[program]);
        m.set_register(5, RAM_BASE);
        match m.run(1) {
            Stop::Fault(e) => assert_eq!((e.0.cause, e.0.value), (cause, RAM_BASE + 1)),
            stop => assert_eq!((stop, cause), (Stop::Limit, 0)),
        }
    }
}

#[test]
fn ram_that_the_host_cannot_address_is_refused() {
    let with = |size| {
        Machine::new(Config {
            ram: vec![(0, size)],
            ..rv64()
        })
    };
    assert!(with(1 << 40).is_err());
}

#[test]
fn a_copy_goes_on_from_address_zero_like_the_machine() {
    // A jump to a null pointer, where there is no memory: jr zero
    let handler = RAM_BASE + 0x100;
    let mut m = machine(Config::default(), &[0x0000_0067]);
    m.set_control(0x305, handler);
    m.step().unwrap();
    assert_eq!(m.pc(), 0);
    let mut copy = m.clone();
    m.step().unwrap();
    copy.step().unwrap();
    assert_eq!(copy.pc(), handler);
    assert!(copy == m);

    // Where there is memory.
    let config = Config {
        ram: vec![(0, 0x1000)],
        devices: vec![],
        ..Config::default()
    };
    let mut m = Machine::new(config).unwrap();
    assert!(m.write(0, &0x0015_0513_u32.to_le_bytes())); // addi a0, a0, 1
    m.step().unwrap();
    assert_eq!(m.register(10), 1);
}

#[test]
fn page_faults_ask_software_for_marks_unless_the_hart_makes_them() {
    let (table, page) = (RAM_BASE + 0x1000, 0x4000_0000);
    let config = Config {
        supervisor: true,
        ..rv64()
    };
    // ld a1, 0(a0) and sd a1, 0(a0)
    let mut m = machine(config, &[0x0005_3583, 0x00b5_3023]);
    // Gigabyte pages: the code's own, marked, and one to read and write.
    let entry = |addr: u64, flags: u64| (addr >> 12 << 10 | flags).to_le_bytes();
    assert!(m.write(table + 2 * 8, &entry(RAM_BASE, 0xcf)));
    assert!(m.write(table + 8, &entry(RAM_BASE, 0x07)));
    m.set_register(10, page + 0x2000);
    m.set_control(0x180, 8 << 60 | table >> 12);
    m.set_control(0x305, RAM_BASE + 0x100);
    assert!(m.set_privilege(1));

    let marks = |m: &Machine| {
        let mut entry = [0; 8];
        assert!(m.read(table + 8, &mut entry));
        entry[0]
    };
    for software in [false, true] {
        let mut m = m.clone();
        if software {
            m.set_control(0x30a, 0);
        }
        for (cause, marked) in [(13, 0x47), (15, 0xc7)] {
            let step = Step::take(&mut m).unwrap();
            if software {
                let trap = step.trap.unwrap();
                assert_eq!((trap.cause, trap.value), (cause, page + 0x2000));
                assert_eq!(marks(&m), 0x07);
                m.set_privilege(1);
                m.set_pc(step.pc + 4);
            } else {
                assert_eq!((step.trap, marks(&m)), (None, marked));
            }
        }
    }
}

#[test]
fn code_can_be_replaced_where_the_program_has_stored_before() {
    let config = Config {
        ebreak: Ebreak::Halt,
        ..Config::default()
    };
    let program = [
        0x00e5_2223, // sw a4, 4(a0)
        0x00c5_2023, // sw a2, 0(a0)
        0x00c5_2023, // sw a2, 0(a0)
        0x0005_00e7, // jalr a0
        0x00d5_2023, // sw a3, 0(a0)
        0x0000_100f, // fence.i
        0x0005_00e7, // jalr a0
        0x0010_0073, // ebreak
    ];
    let mut m = machine(config, &program);
    m.set_register(10, RAM_BASE + 0x1_0000);
    m.set_register(12, 0x0017_8793); // addi a5, a5, 1
    m.set_register(13, 0x0107_8793); // addi a5, a5, 16
    m.set_register(14, 0x0000_8067); // ret
    assert!(matches!(m.run(100), Stop::Halted(_)));
    assert_eq!(m.register(15), 17);
}

/// A page holds code, then data, then other code, as when an operating system
/// uses the memory of an ended program again.
#[test]
fn a_page_can_change_between_code_and_data_at_any_time() {
    const FILL: u64 = RAM_BASE;
    const PUT: u64 = RAM_BASE + 0x20;
    const STOP: u64 = RAM_BASE + 0x40;
    const PAGES: u64 = RAM_BASE + 0x2000;
    let config = Config {
        compressed: true,
        ram: vec![(RAM_BASE, 0x5000)],
        ..rv64()
    };
    let mut program = [NOP; 17];
    program[..4].copy_from_slice(&[
        0x00b5_3023, // sd a1, 0(a0)
        0x0085_0513, // addi a0, a0, 8
        0xfec5_1ce3, // bne a0, a2, to the store
        0x0000_006f, // j .
    ]);
    program[8..11].copy_from_slice(&[
        0x00b5_2023, // sw a1, 0(a0)
        0x00c5_2223, // sw a2, 4(a0)
        0x0000_006f, // j .
    ]);
    program[16] = 0x0000_006f; // j .
    let mut warm = machine(config, &program);
    assert!(warm.set_control(0x305, STOP)); // mtvec
    // The caches of this one are lost at every step.
    let mut cold = warm.clone();

    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut random = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) % n
    };
    let mut functions = vec![PAGES];
    let (mut ran, mut refused) = (0, 0);
    for round in 0..600 {
        let page = PAGES + 0x1000 * random(2);
        // One of the last, which may have been overwritten since.
        let known = functions[functions.len() - 1 - random(functions.len().min(3) as u64) as usize];
        let (pc, steps, registers) = match random(8) {
            // All of a page becomes data, or a part of it, from one end or in the
            // middle.
            0 => (FILL, 1536, [page, random(3), page + 0x1000]),
            1 => {
                let from = page + 8 * random(500);
                let words = 1 + random((page + 0x1000 - from) / 8);
                (FILL, 3 * words, [from, 0, from + 8 * words])
            }
            // A function that adds a number, perhaps in both pages.
            2..=4 => {
                let addr = match random(4) {
                    0 => PAGES + 0xff8 + 2 * random(4),
                    _ => page + 2 * random(0x7fc),
                };
                functions.push(addr);
                let add = random(2000) << 20 | 0x0007_8793; // addi a5, a5, ..
                (PUT, 2, [addr, add, 0x8067]) // ret
            }
            _ => (known, 3, [0, 0, 0]),
        };
        for machine in [&mut warm, &mut cold] {
            machine.set_pc(pc);
            machine.set_register(1, STOP);
            for (index, value) in (10..).zip(registers) {
                machine.set_register(index, value);
            }
        }
        let sum = warm.register(15);
        warm.run(steps);
        if pc == known {
            *if warm.register(15) != sum {
                &mut ran
            } else {
                &mut refused
            } += 1;
        }
        for _ in 0..steps {
            cold = cold.clone();
            cold.run(1);
        }
        assert!(warm == cold, "round {round}: {pc:#x} {registers:x?}");
    }
    assert!(ran > 50 && refused > 50, "{ran} {refused}");
}

#[test]
fn a_machine_answers_for_its_harts_only() {
    let mut machine = Machine::new(Config::default()).unwrap();
    assert_eq!((machine.harts(), machine.hart()), (1, 0));
    machine.set_register_of(0, 10, 7);
    assert_eq!((machine.register_of(0, 10), machine.register(10)), (7, 7));
    let asked = std::panic::catch_unwind(|| machine.register_of(1, 10));
    assert!(asked.is_err());
}

/// What somebody learns who shows a machine without knowing its instruction set.
fn shown<C: Inspect>(machine: &C) -> (u8, Option<Idle>, u64, bool, bool, String) {
    let add = machine
        .disassemble(0x0015_0513, RAM_BASE, |_| None)
        .to_string();
    (
        machine.level_of(0),
        machine.idle_of(0),
        machine.time(),
        machine.has_serial(),
        machine.disk().is_some(),
        add,
    )
}

#[test]
fn a_machine_tells_those_who_show_it_what_its_type_tells() {
    let mut m = machine(Config::default(), &[NOP, WFI]);
    assert_eq!(m.run(STEPS_PER_TICK * 30), Stop::Waiting(Wait::Interrupt));
    let (time, add) = (m.time(), "addi a0, a0, 1".to_string());
    assert_eq!(
        shown(&m),
        (3, Some(Idle::Interrupt), time, false, false, add.clone())
    );
    assert_eq!(
        (m.instruction_len(0x0001), m.instruction_len(0x0013)),
        (2, 4)
    );

    let mut config = Config::virt();
    assert!(config.insert_disk(&[1; 512]));
    let m = machine(config, &[]);
    assert_eq!(shown(&m), (3, None, 0, true, true, add));
    assert!(machine(Config::virt(), &[]).disk().is_none());

    let one = 1.0_f64.to_bits();
    assert_eq!(Machine::float_text(one), lemu::riscv::float::text(one));
    let trap = Trap {
        interrupt: false,
        cause: 2,
        value: 7,
    };
    assert_eq!(Machine::fault(trap), Exception(trap));
}

#[test]
fn inputs_can_be_made_and_explained_without_their_type() {
    assert_eq!(Machine::answer(7), Input::Answer(7));
    assert_eq!(Machine::serial(b'a'), Input::Serial(b'a'));
    let key = Input::Key {
        code: 3,
        down: true,
    };
    assert_eq!(Machine::key(3, true), key);
    let interrupt = Input::Interrupt { hart: 1, cause: 7 };
    assert_eq!(Machine::interrupt(1, 7), interrupt);
    let turn = Input::Turn { hart: 1, steps: 9 };
    assert_eq!(Machine::turn(1, 9), turn);
    let turns = Input::Turns(Turns::default());
    for (input, sets) in [
        (turn, true),
        (turns, true),
        (interrupt, false),
        (key, false),
    ] {
        assert_eq!(Machine::sets_turns(&input), sets, "{input:?}");
    }

    let config = Config {
        devices: vec![],
        ..Config::default()
    };
    let mut m = machine(config, &[]);
    for (input, reason) in [
        (Input::Answer(1), "asks for numbers"),
        (Input::BusError, "asks for numbers"),
        (Input::Serial(1), "no serial line"),
        (key, "no keyboard"),
        (interrupt, "there is no hart 1"),
        (
            Input::Interrupt { hart: 0, cause: 5 },
            "interrupt 5 does not exist",
        ),
        (turn, "only one hart"),
        (turns, "only one hart"),
    ] {
        assert!(!m.send(input), "{input:?}");
        assert!(m.refusal(&input).contains(reason), "{input:?}");
    }
    let mut two = machine(
        Config {
            harts: 2,
            ..Config::default()
        },
        &[],
    );
    let (far, none) = (
        Input::Turn { hart: 2, steps: 1 },
        Input::Turns(Turns {
            mean: 0,
            seed: None,
        }),
    );
    for (input, reason) in [(far, "there is no hart 2"), (none, "at least one step")] {
        assert!(!two.send(input), "{input:?}");
        assert!(two.refusal(&input).contains(reason), "{input:?}");
    }
}
