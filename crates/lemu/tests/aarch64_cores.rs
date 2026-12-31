//! Several cores in one AArch64 machine. Expected values come from the Arm
//! Architecture Reference Manual (DDI 0487), the Power State Coordination Interface
//! (DEN 0022), and for the interrupt controller from IHI 0048.

use lemu::{
    Computer, Event, Execution, Idle, Inspect, Location, OnHart, Program, Saved, SavedInput,
    Sought, Source, Step, Stop, Symbol, SymbolKind, Symbols, Trace, Turns, Wait, WrittenBy,
    aarch64::{Config, Input, Machine, RAM_BASE},
    history::{Frame, Via},
};
use std::sync::Arc;

const CODE: u64 = RAM_BASE + 0x1000;
/// What `x6` points to on every core.
const DATA: u64 = RAM_BASE + 0x4000;
/// As far as the mark of an exclusive load reaches.
const GRANULE: u64 = 64;

const NOP: u32 = 0xd503_201f;
const WFE: u32 = 0xd503_205f;
const WFI: u32 = 0xd503_207f;
const SEV: u32 = 0xd503_209f;
const SEVL: u32 = 0xd503_20bf;
const STAY: u32 = 0x1400_0000; // b .
const HVC: u32 = 0xd400_0002;
const LDXR: u32 = 0xc85f_7cc5; // ldxr x5, [x6]
const STXR: u32 = 0xc807_7cc5; // stxr w7, x5, [x6]
const CLREX: u32 = 0xd503_3f5f;
const STR: u32 = 0xf900_00c5; // str x5, [x6]
const LDR: u32 = 0xf940_00c5; // ldr x5, [x6]
const STR_W: u32 = 0xb900_00c5; // str w5, [x6]
const LDR_W: u32 = 0xb940_00c5; // ldr w5, [x6]
const DC_ZVA: u32 = 0xd50b_7426; // dc zva, x6
const MRS_MPIDR: u32 = 0xd538_00a9; // mrs x9, mpidr_el1

const MPIDR: u16 = 0xc005;
const CNTKCTL: u16 = 0xc708;
const CNTV_CTL: u16 = 0xdf19;
const CNTV_CVAL: u16 = 0xdf1a;
const SCTLR: u16 = 0xc080;
const TTBR0: u16 = 0xc100;
const TCR: u16 = 0xc102;
const MAIR: u16 = 0xc510;
const DAIF: u16 = 0xda11;
const VBAR: u16 = 0xc600;
const FPCR: u16 = 0xda20;
const FPSR: u16 = 0xda21;
const I: u64 = 1 << 7;
const F: u64 = 1 << 6;

const DISTRIBUTOR: u64 = 0x800_0000;
const INTERFACE: u64 = 0x801_0000;
const ISENABLER: u64 = DISTRIBUTOR + 0x100;
const ISPENDR: u64 = DISTRIBUTOR + 0x200;
const ISACTIVER: u64 = DISTRIBUTOR + 0x300;
const IPRIORITYR: u64 = DISTRIBUTOR + 0x400;
const ITARGETSR: u64 = DISTRIBUTOR + 0x800;
const SGIR: u64 = DISTRIBUTOR + 0xf00;
const CPENDSGIR: u64 = DISTRIBUTOR + 0xf10;
const SPENDSGIR: u64 = DISTRIBUTOR + 0xf20;
const PMR: u64 = INTERFACE + 0x04;
const IAR: u64 = INTERFACE + 0x0c;
const EOIR: u64 = INTERFACE + 0x10;
const HPPIR: u64 = INTERFACE + 0x18;

/// Adds one to the number at `x6`, 20 times, and leaves a copy beside it. Core 0
/// ends the run with the sum in `x0` once three cores are done.
#[rustfmt::skip]
const COUNT: &[u32] = &[
    0xd280_0289, // mov x9, #20
    0xc85f_7cc5, // 1: ldxr x5, [x6]
    0x9100_04a5, // add x5, x5, #1
    0xf900_20c5, // str x5, [x6, #64]
    0xc807_7cc5, // stxr w7, x5, [x6]
    0x35ff_ff87, // cbnz w7, 1b
    0xf100_0529, // subs x9, x9, #1
    0x54ff_ff41, // b.ne 1b
    0x9102_00c8, // add x8, x6, #128
    0xd280_0025, // mov x5, #1
    0xf825_0105, // ldadd x5, x5, [x8]
    0xb500_0000, // 2: cbnz x0, 2b
    0xf940_0105, // ldr x5, [x8]
    0xf100_0cbf, // cmp x5, #3
    0x54ff_ffa1, // b.ne 2b
    0xf940_00c0, // ldr x0, [x6]
    0xd440_0000, // hlt #0
];
/// The same with a lock, for which the cores wait by `WFE`.
#[rustfmt::skip]
const LOCKED: &[u32] = &[
    0xd280_0289, // mov x9, #20
    0xd503_20bf, // 1: sevl
    0xd503_205f, // 2: wfe
    0x885f_fcc5, // ldaxr w5, [x6]
    0x35ff_ffc5, // cbnz w5, 2b
    0x5280_0025, // mov w5, #1
    0x8807_7cc5, // stxr w7, w5, [x6]
    0x35ff_ff67, // cbnz w7, 2b
    0xf940_20c5, // ldr x5, [x6, #64]
    0x9100_04a5, // add x5, x5, #1
    0xf900_20c5, // str x5, [x6, #64]
    0x889f_fcdf, // stlr wzr, [x6]
    0xf100_0529, // subs x9, x9, #1
    0x54ff_fe81, // b.ne 1b
    0x9102_00c8, // add x8, x6, #128
    0xd280_0025, // mov x5, #1
    0xf825_0105, // ldadd x5, x5, [x8]
    0xb500_0000, // 3: cbnz x0, 3b
    0xf940_0105, // ldr x5, [x8]
    0xf100_0cbf, // cmp x5, #3
    0x54ff_ffa1, // b.ne 3b
    0xf940_20c0, // ldr x0, [x6, #64]
    0xd440_0000, // hlt #0
];

fn equal(mean: u32) -> Turns {
    Turns { mean, seed: None }
}

fn image(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|raw| raw.to_le_bytes()).collect()
}

/// The board with this program. Core 0 is about to begin with it, and the others are
/// off. The interrupt controller lets everything through that is enabled.
fn board(harts: u8, turns: Turns, code: &[u32]) -> Machine {
    let mut machine = Machine::new(Config {
        harts,
        turns,
        ram: vec![(RAM_BASE, 0x1_0000)],
        device_tree: false,
        ..Config::virt()
    })
    .unwrap();
    assert!(machine.write(CODE, &image(code)));
    machine.set_register(6, DATA);
    machine.set_pc(CODE);
    machine
}

/// The same with all cores on and about to begin, with their numbers in `x0`.
fn machine(harts: u8, turns: Turns, code: &[u32]) -> Machine {
    let mut machine = board(harts, turns, code);
    for hart in 0..harts {
        machine.set_register_of(hart, 0, hart.into());
        machine.set_register_of(hart, 6, DATA);
        machine.set_pc_of(hart, CODE);
    }
    machine
}

/// A core makes steps, and no other does.
fn steps(machine: &mut Machine, hart: u8, steps: u64) {
    if machine.harts() > 1 {
        assert!(machine.send(Input::Turn { hart, steps }));
    }
    for _ in 0..steps {
        assert_eq!(machine.hart(), hart);
        assert_eq!(machine.step(), Ok(()));
    }
}

/// The cores that make the next steps.
fn order(machine: &mut Machine, steps: usize) -> Vec<u8> {
    let step = |_| {
        let hart = machine.hart();
        machine.step().unwrap();
        hart
    };
    (0..steps).map(step).collect()
}

/// Lets a core execute one instruction with `x5` and `x6`, and gives `x5`
/// afterwards. The core is as before, but for its mark and its event register.
fn execute(machine: &mut Machine, hart: u8, raw: u32, (x5, x6): (u64, u64)) -> u64 {
    const PLACE: u64 = RAM_BASE + 0x800;
    let translates = machine.control_of(hart, SCTLR).unwrap() & 1 != 0;
    let at = if translates { PLACE - RAM_BASE } else { PLACE };
    let pc = machine.pc_of(hart);
    let masks = machine.control_of(hart, DAIF).unwrap();
    let before = [5, 6].map(|index| machine.register_of(hart, index));
    assert!(machine.write(PLACE, &raw.to_le_bytes()));
    machine.set_control_of(hart, DAIF, I | F);
    machine.set_register_of(hart, 5, x5);
    machine.set_register_of(hart, 6, x6);
    machine.set_pc_of(hart, at);
    steps(machine, hart, 1);
    assert_eq!(machine.pc_of(hart), at + 4);
    let result = machine.register_of(hart, 5);
    machine.set_register_of(hart, 5, before[0]);
    machine.set_register_of(hart, 6, before[1]);
    machine.set_pc_of(hart, pc);
    machine.set_control_of(hart, DAIF, masks);
    result
}

/// Lets a core use addresses that count from the start of RAM, as Normal memory.
fn translate(machine: &mut Machine, hart: u8) {
    const TABLE: u64 = RAM_BASE + 0x8000;
    // A block of 1 GiB: with the access flag, for EL1, and with the first attributes.
    assert!(machine.write(TABLE, &(RAM_BASE | 1 << 10 | 1).to_le_bytes()));
    for (control, value) in [
        (MAIR, 0xff),
        (TCR, 1 << 23 | 25), // 39 bits, and only the lower half
        (TTBR0, TABLE),
        (SCTLR, 1),
    ] {
        let before = machine.control_of(hart, control).unwrap();
        assert!(machine.set_control_of(hart, control, before | value));
    }
}

fn poke(machine: &mut Machine, hart: u8, addr: u64, value: u32) {
    execute(machine, hart, STR_W, (value.into(), addr));
}
fn peek(machine: &mut Machine, hart: u8, addr: u64) -> u32 {
    execute(machine, hart, LDR_W, (0, addr)) as u32
}

// Functions of PSCI.
const CPU_OFF: u64 = 0x8400_0002;
const CPU_ON: u64 = 0xc400_0003;
const CPU_ON_32: u64 = 0x8400_0003;
const AFFINITY_INFO: u64 = 0xc400_0004;
const AFFINITY_INFO_32: u64 = 0x8400_0004;
const MIGRATE_INFO_TYPE: u64 = 0x8400_0006;
const PSCI_FEATURES: u64 = 0x8400_000a;
const INVALID_PARAMETERS: i64 = -2;
const ALREADY_ON: i64 = -4;
const INVALID_ADDRESS: i64 = -9;

/// Lets a core call the firmware, and gives what that returns.
fn call(machine: &mut Machine, hart: u8, arguments: [u64; 4]) -> i64 {
    for (index, value) in (0..).zip(arguments) {
        machine.set_register_of(hart, index, value);
    }
    execute(machine, hart, HVC, (0, 0));
    machine.register_of(hart, 0) as i64
}

#[test]
fn the_program_starts_the_other_cores() {
    let mut m = board(3, equal(2), &[MRS_MPIDR, STAY]);
    assert_eq!((m.harts(), m.hart()), (3, 0));
    let idle = |m: &Machine| [0, 1, 2].map(|hart| m.idle_of(hart));
    assert_eq!(idle(&m), [None, Some(Idle::Off), Some(Idle::Off)]);
    assert_eq!(order(&mut m, 5), [0; 5]);
    // It has no effect to give one of them the turn.
    let before = m.clone();
    assert!(m.send(Input::Turn { hart: 1, steps: 5 }));
    assert!(m == before);

    m.set_register_of(1, 9, 77);
    let context = 0x1234_5678_9abc_def0;
    assert_eq!(call(&mut m, 0, [CPU_ON, 1, CODE, context]), 0);
    assert_eq!(idle(&m), [None, None, Some(Idle::Off)]);
    // It is as after a reset but for its first argument: at EL1 with its own stack
    // pointer, with everything masked and without translation.
    let new = OnHart::new(&m, 1);
    assert_eq!(
        (new.pc(), new.register(0), new.register(9)),
        (CODE, context, 0)
    );
    assert_eq!((m.level_of(1), m.control_of(1, DAIF)), (1, Some(0xf << 6)));
    // SCTLR_EL1 has only bits that are always set.
    assert_eq!(m.control_of(1, SCTLR), before.control_of(0, SCTLR));
    let made = order(&mut m, 8);
    assert_eq!(made.iter().filter(|&&hart| hart == 1).count(), 4);
    // The number of the core is Aff0 (DDI 0601, MPIDR_EL1), and bit 31 is always set.
    for hart in 0..3 {
        let id = Some(1 << 31 | u64::from(hart));
        assert_eq!(m.control_of(hart, MPIDR), id);
    }
    assert_eq!(m.register_of(1, 9), 1 << 31 | 1);
    // The form with 32 bits takes no more of its arguments.
    let high = 0xffff_ffff_0000_0000;
    let arguments = [CPU_ON_32 | high, high | 2, high | CODE, context];
    assert_eq!(call(&mut m, 1, arguments), 0);
    assert_eq!((m.pc_of(2), m.register_of(2, 0)), (CODE, context & !high));
}

#[test]
fn a_call_that_starts_no_core_says_why() {
    let mut m = board(2, equal(1000), &[STAY]);
    for (arguments, expected) in [
        ([CPU_ON, 0, CODE, 0], ALREADY_ON),
        ([CPU_ON, 2, CODE, 0], INVALID_PARAMETERS),
        ([CPU_ON, 1 << 8, CODE, 0], INVALID_PARAMETERS),
        ([CPU_ON, 1 << 8 | 1, CODE, 0], INVALID_PARAMETERS),
        ([CPU_ON, 1 << 32 | 1, CODE, 0], INVALID_PARAMETERS),
        ([CPU_ON, 1, CODE + 2, 0], INVALID_ADDRESS),
        ([CPU_ON, 1, 0x900_0000, 0], INVALID_ADDRESS),
        ([CPU_ON, 1, RAM_BASE + 0x1_0000, 0], INVALID_ADDRESS),
        // How cores and groups of them are: 0 is on, and 1 off.
        ([AFFINITY_INFO, 0, 0, 0], 0),
        ([AFFINITY_INFO, 1, 0, 0], 1),
        ([AFFINITY_INFO_32, 1 << 32 | 1, 0, 0], 1),
        ([AFFINITY_INFO, 2, 0, 0], INVALID_PARAMETERS),
        ([AFFINITY_INFO, 1 << 32, 0, 0], INVALID_PARAMETERS),
        ([AFFINITY_INFO, 1, 1, 0], 0),
        ([AFFINITY_INFO, 1 << 8, 1, 0], INVALID_PARAMETERS),
        ([AFFINITY_INFO, 1 << 8, 2, 0], 0),
        ([AFFINITY_INFO, 1 << 16, 2, 0], INVALID_PARAMETERS),
        ([AFFINITY_INFO, 1 << 16, 3, 0], 0),
        ([AFFINITY_INFO, 1 << 32, 3, 0], INVALID_PARAMETERS),
        ([AFFINITY_INFO, 0, 4, 0], INVALID_PARAMETERS),
        // There is no Trusted OS that would have to be somewhere.
        ([MIGRATE_INFO_TYPE, 0, 0, 0], 2),
        ([PSCI_FEATURES, CPU_ON, 0, 0], 0),
        ([PSCI_FEATURES, CPU_ON_32, 0, 0], 0),
        ([PSCI_FEATURES, CPU_OFF, 0, 0], 0),
        ([PSCI_FEATURES, AFFINITY_INFO, 0, 0], 0),
        ([PSCI_FEATURES, AFFINITY_INFO_32, 0, 0], 0),
        ([PSCI_FEATURES, MIGRATE_INFO_TYPE, 0, 0], 0),
        // CPU_OFF has only one form, and CPU_SUSPEND does not exist.
        ([PSCI_FEATURES, CPU_OFF | 1 << 30, 0, 0], -1),
        ([PSCI_FEATURES, 0xc400_0001, 0, 0], -1),
    ] {
        assert_eq!(call(&mut m, 0, arguments), expected, "{arguments:x?}");
        assert_eq!(m.idle_of(1), Some(Idle::Off), "{arguments:x?}");
    }
}

#[test]
fn a_core_turns_itself_off_and_can_be_started_again() {
    let off = &[HVC, NOP, STAY];
    let mut m = machine(2, equal(100), off);
    m.set_register_of(1, 0, CPU_OFF);
    m.set_pc_of(0, CODE + 8);
    steps(&mut m, 1, 1);
    assert_eq!(m.idle_of(1), Some(Idle::Off));
    // The turn has gone to the other one, although it was not over.
    assert_eq!(order(&mut m, 200), [0; 200]);
    assert_eq!(call(&mut m, 0, [AFFINITY_INFO, 1, 0, 0]), 1);
    // An interrupt does not turn it on.
    poke(&mut m, 1 - 1, SGIR, 1 << 17);
    assert_eq!(m.idle_of(1), Some(Idle::Off));
    m.set_register_of(1, 9, 5);
    assert_eq!(call(&mut m, 0, [CPU_ON, 1, CODE + 8, 3]), 0);
    assert_eq!((m.idle_of(1), m.pc_of(1)), (None, CODE + 8));
    assert_eq!([0, 9].map(|index| m.register_of(1, index)), [3, 0]);

    // Nothing is left that could go on.
    for harts in 1..3 {
        let mut m = machine(harts, equal(5), off);
        for hart in 0..harts {
            m.set_register_of(hart, 0, CPU_OFF);
        }
        assert_eq!(m.run(100), Stop::Waiting(Wait::Interrupt));
        assert_eq!(m.position(), harts.into());
        let before = m.clone();
        assert!(m.send(Input::Serial(b'a')));
        assert_eq!(m.run(100), Stop::Waiting(Wait::Interrupt));
        assert_eq!(m.position(), before.position());
        assert!((0..harts).all(|hart| m.idle_of(hart) == Some(Idle::Off)));
        // Whoever looks at the machine can let one go on.
        m.set_pc_of(harts - 1, CODE + 4);
        assert_eq!(order(&mut m, 3), [harts - 1; 3]);
    }
}

#[test]
fn a_core_begins_with_empty_vector_registers_each_time() {
    let mut m = machine(2, equal(100), &[HVC, STAY]);
    m.set_pc_of(0, CODE + 4);
    for _ in 0..2 {
        for register in 32..96 {
            m.set_register_of(1, register, u64::MAX);
        }
        for control in [FPCR, FPSR] {
            assert!(m.set_control_of(1, control, u64::MAX));
            assert_ne!(m.control_of(1, control), Some(0));
        }
        m.set_register_of(1, 0, CPU_OFF);
        m.set_pc_of(1, CODE);
        steps(&mut m, 1, 1);
        assert_eq!(m.idle_of(1), Some(Idle::Off));
        assert_eq!(call(&mut m, 0, [CPU_ON, 1, CODE + 4, 0]), 0);
        assert_eq!(m.idle_of(1), None);
        assert!((32..96).all(|register| m.register_of(1, register) == 0));
        assert_eq!([FPCR, FPSR].map(|c| m.control_of(1, c)), [Some(0); 2]);
    }
}

#[test]
fn the_seed_decides_the_order_of_the_cores() {
    let run = |seed| {
        let turns = Turns {
            mean: 10,
            seed: Some(seed),
        };
        order(&mut machine(3, turns, &[STAY]), 3000)
    };
    let one = run(1);
    assert_eq!(one, run(1));
    assert_ne!(one, run(2));
    let turns: Vec<_> = one.chunk_by(|a, b| a == b).collect();
    assert!((250..350).contains(&turns.len()));
    let mut pairs = turns.windows(2);
    assert!(pairs.all(|pair| (pair[0][0] + 1) % 3 == pair[1][0]));
    for (harts, mean) in [(0, 1), (9, 1), (2, 0)] {
        let config = Config {
            harts,
            turns: equal(mean),
            ..Config::default()
        };
        assert!(Machine::new(config).is_err());
    }
}

#[test]
fn an_input_gives_the_turn_to_a_core() {
    let mut m = machine(3, equal(4), &[STAY]);
    assert_eq!(order(&mut m, 2), [0, 0]);
    assert!(m.send(Input::Turn { hart: 2, steps: 3 }));
    // After it come the others in their order, with whole turns.
    assert_eq!(order(&mut m, 9), [2, 2, 2, 0, 0, 0, 0, 1, 1]);
    assert!(m.send(Input::Turns(equal(2))));
    assert_eq!(order(&mut m, 4), [1, 1, 2, 2]);
    let before = m.clone();
    for (input, taken, reason) in [
        (Input::Turn { hart: 2, steps: 0 }, true, ""),
        (Input::Turn { hart: 3, steps: 1 }, false, "no hart 3"),
        (Input::Turns(equal(0)), false, "at least one step"),
    ] {
        assert_eq!(m.send(input), taken);
        assert!(taken || m.refusal(&input).contains(reason));
        assert!(m == before);
    }
    let mut alone = machine(1, equal(4), &[STAY]);
    for input in [Input::Turn { hart: 0, steps: 1 }, Input::Turns(equal(4))] {
        assert!(!alone.send(input));
        assert!(alone.refusal(&input).contains("only one hart"));
    }
}

/// WaitForEvent: with the event register set, it clears that and goes on. Otherwise
/// the core waits, and here others go on instead.
#[test]
fn a_core_that_waits_for_an_event_gives_its_turn_away() {
    let mut m = machine(3, equal(100), &[WFE, WFE, STAY]);
    m.set_pc_of(1, CODE + 8);
    assert_eq!(order(&mut m, 3), [0, 1, 1]);
    assert_eq!((m.idle_of(0), m.pc_of(0)), (Some(Idle::Event), CODE + 4));
    // SEVL is for the core itself, and SEV for all of them.
    execute(&mut m, 1, SEVL, (0, 0));
    assert_eq!(m.idle_of(0), Some(Idle::Event));
    execute(&mut m, 1, SEV, (0, 0));
    assert_eq!(m.idle_of(0), None);
    // The event is still there for the next WFE, and that uses it up.
    steps(&mut m, 0, 2);
    assert_eq!((m.idle_of(0), m.pc_of(0)), (None, CODE + 8));
    execute(&mut m, 0, WFE, (0, 0));
    m.set_pc_of(0, CODE);
    steps(&mut m, 0, 1);
    assert_eq!(m.idle_of(0), Some(Idle::Event));

    // With nobody else to go on, it does so itself, since a WFE may complete at any
    // time. So does the only core, and one that was told to go on alone.
    let mut m = machine(1, equal(4), &[WFE, WFE, STAY]);
    assert_eq!(order(&mut m, 4), [0; 4]);
    let mut m = machine(3, equal(4), &[WFE, WFE, WFE, STAY]);
    assert_eq!(order(&mut m, 9), [0, 1, 2, 0, 1, 2, 0, 1, 2]);
    let mut m = machine(3, equal(4), &[WFE, WFE, WFE, STAY]);
    let alone = Input::Turn {
        hart: 1,
        steps: u64::MAX,
    };
    assert!(m.send(alone));
    assert_eq!(order(&mut m, 50), [1; 50]);
    // Before the clock moves on for one that sleeps.
    let mut m = machine(2, equal(4), &[WFI, STAY]);
    assert!(m.write(CODE + 0x100, &image(&[WFE, WFE, STAY])));
    m.set_pc_of(1, CODE + 0x100);
    assert_eq!(order(&mut m, 5), [0, 1, 1, 1, 1]);
    assert_eq!((m.time(), m.idle_of(0)), (0, Some(Idle::Interrupt)));
}

#[test]
fn an_interrupt_or_the_event_stream_ends_the_wait_for_an_event() {
    const PPI: u32 = 27;
    let waiting = |masks| {
        let mut m = machine(2, equal(10), &[WFE, STAY, STAY]);
        m.set_pc_of(1, CODE + 8);
        for hart in 0..2 {
            poke(&mut m, hart, PMR, 0xff);
            poke(&mut m, hart, INTERFACE, 1);
        }
        poke(&mut m, 0, DISTRIBUTOR, 1);
        poke(&mut m, 0, ISENABLER, 1 << PPI | 1);
        m.set_control_of(0, DAIF, masks);
        m.set_control_of(0, VBAR, RAM_BASE);
        steps(&mut m, 0, 1);
        assert_eq!(m.idle_of(0), Some(Idle::Event));
        m
    };
    // From the other core. A masked one is no wake-up event for WFE.
    for (masks, expected) in [(0, None), (F, None), (I, Some(Idle::Event))] {
        let mut m = waiting(masks);
        poke(&mut m, 1, SGIR, 1 << 16);
        assert_eq!(m.idle_of(0), expected, "{masks:#x}");
        if expected.is_none() {
            let step = order(&mut m, 30);
            assert!(step.contains(&0));
            assert_eq!(m.pc_of(0) & !0xfff, RAM_BASE, "it was taken");
        }
    }
    // A timer ends the wait when its time comes.
    let mut m = waiting(0);
    m.set_control_of(0, CNTV_CVAL, 100);
    m.set_control_of(0, CNTV_CTL, 1);
    while m.time() < 120 {
        let expected = (m.time() < 100).then_some(Idle::Event);
        assert_eq!(m.idle_of(0), expected.filter(|_| m.pc_of(0) == CODE + 4));
        m.step().unwrap();
    }
    assert_ne!(m.pc_of(0), CODE + 4);
    // An event each time that bit 4 of the counter becomes set: at 16, 48 and so on.
    let mut m = machine(2, equal(10), &[WFE, 0x17ff_ffff, STAY]); // wfe; b .-4
    m.set_pc_of(1, CODE + 8);
    m.set_control_of(0, CNTKCTL, 4 << 4 | 1 << 2);
    let mut times = vec![];
    while m.time() < 200 {
        let step = Step::take(&mut m).unwrap();
        if step.hart == 0 && step.pc == CODE {
            times.push(m.time());
        }
    }
    let expected = [0, 16, 48, 80, 112, 144, 176];
    assert_eq!(times.len(), expected.len(), "{times:?}");
    let late = times.iter().zip(expected).map(|(time, at)| time - at);
    assert!(late.into_iter().all(|late| late <= 2), "{times:?}");
}

#[test]
fn if_all_sleep_the_clock_moves_on_to_the_first_timer() {
    const PPI: u32 = 27;
    let mut m = machine(3, equal(100), &[WFI, STAY]);
    poke(&mut m, 0, DISTRIBUTOR, 1);
    for hart in 0..3 {
        poke(&mut m, hart, PMR, 0xff);
        poke(&mut m, hart, INTERFACE, 1);
        // Each has the timer and its interrupt for itself, and core 1 does not listen.
        poke(&mut m, hart, ISENABLER, u32::from(hart != 1) << PPI);
        assert!(m.set_control_of(hart, CNTV_CTL, 1));
        assert!(m.set_control_of(hart, CNTV_CVAL, [9000, 100, 5000][usize::from(hart)]));
    }
    let nobody = m.clone();
    assert!(m.send(Input::Turn { hart: 0, steps: 9 }));
    assert_eq!(order(&mut m, 3), [0, 1, 2]);
    assert_eq!((m.time(), m.hart()), (5000, 2));
    // It stays awake, so the clock goes on step by step.
    assert_eq!(m.run(200), Stop::Limit);
    assert_eq!((m.time(), m.hart()), (5020, 2));
    assert_eq!(m.idle_of(0), Some(Idle::Interrupt));

    let mut m = nobody;
    for hart in 0..3 {
        assert!(m.set_control_of(hart, CNTV_CTL, 0));
    }
    // With another one that is off, too.
    assert!(m.send(Input::Turn { hart: 0, steps: 9 }));
    m.set_register_of(2, 0, CPU_OFF);
    m.set_pc_of(2, RAM_BASE + 0x100);
    assert!(m.write(RAM_BASE + 0x100, &image(&[HVC])));
    assert_eq!(m.run(100), Stop::Waiting(Wait::Interrupt));
    let before = m.clone();
    assert!(m.send(Input::Turn { hart: 1, steps: 1 }));
    assert_eq!(m.run(100), Stop::Waiting(Wait::Interrupt));
    assert!(m == before);
    let idle = [0, 1, 2].map(|hart| m.idle_of(hart));
    assert_eq!(
        idle,
        [
            Some(Idle::Interrupt),
            Some(Idle::Interrupt),
            Some(Idle::Off)
        ]
    );
}

/// `WFE` may complete at any time, so there is no need to wait for a timer.
#[test]
fn the_clock_does_not_move_on_while_a_core_waits_for_an_event() {
    const PPI: u32 = 27;
    let mut m = machine(2, equal(100), &[WFE, STAY, WFI, STAY]);
    m.set_pc_of(1, CODE + 8);
    poke(&mut m, 0, DISTRIBUTOR, 1);
    poke(&mut m, 1, PMR, 0xff);
    poke(&mut m, 1, INTERFACE, 1);
    poke(&mut m, 1, ISENABLER, 1 << PPI);
    assert!(m.set_control_of(1, CNTV_CTL, 1));
    assert!(m.set_control_of(1, CNTV_CVAL, 5000));
    assert!(m.send(Input::Turn { hart: 0, steps: 9 }));
    assert_eq!(order(&mut m, 4), [0, 1, 0, 0]);
    assert!(m.time() < 10);
    assert_eq!(m.idle_of(1), Some(Idle::Interrupt));
}

/// What an exclusive store gives after an exclusive load of the same core, with
/// something between them.
fn exclusive(mut between: impl FnMut(&mut Machine)) -> u64 {
    let mut m = machine(2, equal(1000), &[LDXR, STXR, STAY]);
    m.set_pc_of(1, CODE + 8);
    steps(&mut m, 0, 1);
    let mut copy = m.clone();
    between(&mut m);
    steps(&mut m, 0, 1);
    // A copy has the same marks.
    between(&mut copy);
    steps(&mut copy, 0, 1);
    assert!(m == copy);
    m.register_of(0, 7)
}

#[test]
fn a_store_of_another_core_ends_a_mark() {
    assert_eq!(exclusive(|_| {}), 0);
    // Any kind of store to the granule, even of the value that is there.
    for (raw, x5) in [
        (STR, 0),
        (STR_W, 0),
        (0x3900_00c5, 0), // strb w5, [x6]
        (0xa900_14c5, 0), // stp x5, x5, [x6]
        (0xf825_00c5, 0), // ldadd x5, x5, [x6]
        (0xc8a5_7cc5, 0), // cas x5, x5, [x6]
    ] {
        let other = |addr| {
            exclusive(|m| {
                execute(m, 1, raw, (x5, addr));
            })
        };
        let places = [DATA - GRANULE, DATA, DATA + GRANULE - 16, DATA + GRANULE];
        assert_eq!(places.map(other), [0, 1, 1, 0], "{raw:#x}");
    }
    // What only Normal memory allows: DC ZVA, and in part, across two pages.
    let normal = |raw, addr| {
        exclusive(|m| {
            translate(m, 1);
            execute(m, 1, raw, (0, addr - RAM_BASE));
        })
    };
    let zero = [DATA - 1, DATA, DATA + 63, DATA + 64].map(|addr| normal(DC_ZVA, addr));
    assert_eq!(zero, [0, 1, 1, 0]);
    let places = [DATA - 8, DATA - 4, DATA + 60, DATA + 64];
    assert_eq!(places.map(|addr| normal(STR, addr)), [0, 1, 1, 0]);
    // A load, an atomic instruction that fails, and an exclusive store that fails do not
    // store.
    for raw in [LDR, LDXR, CLREX, STXR] {
        assert_eq!(
            exclusive(|m| {
                execute(m, 1, raw, (0, DATA));
            }),
            0,
            "{raw:#x}"
        );
    }
    // Something from outside counts, wherever it comes from.
    assert_eq!(exclusive(|m| assert!(m.write(DATA + 63, &[0]))), 1);
    assert_eq!(exclusive(|m| assert!(m.write(DATA + 64, &[0]))), 0);
}

#[test]
fn the_marks_of_all_cores_are_kept_apart() {
    let mut m = machine(4, equal(1000), &[LDXR, STXR, STAY]);
    m.set_register_of(2, 6, DATA + GRANULE);
    for hart in 0..4 {
        steps(&mut m, hart, 1);
    }
    // The first one that stores wins, but only over those at the same place.
    for hart in [1, 0, 2, 3] {
        steps(&mut m, hart, 1);
    }
    let results = [0, 1, 2, 3].map(|hart| m.register_of(hart, 7));
    assert_eq!(results, [1, 0, 0, 1]);
}

/// The end of a mark by somebody else is an event (DDI 0487, "The Event Register").
#[test]
fn a_store_wakes_a_core_that_has_marked_the_place() {
    for (addr, expected) in [(DATA, None), (DATA + GRANULE, Some(Idle::Event))] {
        let mut m = machine(2, equal(1000), &[LDXR, WFE, STAY]);
        m.set_pc_of(1, CODE + 8);
        steps(&mut m, 0, 2);
        assert_eq!(m.idle_of(0), Some(Idle::Event));
        execute(&mut m, 1, STR, (1, addr));
        assert_eq!(m.idle_of(0), expected);
    }
}

/// With turns that are shorter than the way from the exclusive load to the store, or
/// in step with it, the cores would take each other's marks for ever.
#[test]
fn exclusive_stores_succeed_however_short_the_turns_are() {
    for mean in 1..12 {
        for seed in [None, Some(1), Some(2)] {
            for (program, cost) in [(COUNT, 20), (LOCKED, 200)] {
                let mut m = machine(3, Turns { mean, seed }, program);
                let stop = m.run(60 * cost * 100);
                let told = format!("turns of {mean} with {seed:?}: {stop:?}");
                assert!(matches!(stop, Stop::Fault(_)), "{told}");
                assert_eq!(m.register_of(0, 0), 60, "{told}");
            }
        }
    }
}

/// A core that stores all the time leaves no other one an undisturbed turn if turns
/// are shorter than the way to the exclusive store.
#[test]
fn an_exclusive_store_succeeds_beside_a_core_that_keeps_storing() {
    #[rustfmt::skip]
    const CODES: &[u32] = &[
        LDXR,
        0x9100_04a5, // add x5, x5, #1
        STXR,
        0x35ff_ffa7, // cbnz w7, .-12
        STAY,
        STR,
        0x17ff_ffff, // b .-4
    ];
    for mean in 1..8 {
        let mut m = machine(2, equal(mean), CODES);
        m.set_pc_of(1, CODE + 20);
        assert_eq!(m.run(1000), Stop::Limit);
        assert_eq!(m.pc_of(0), CODE + 16, "turns of {mean}");
    }
}

/// An exchange that finds the value which it stores has not got the lock.
#[test]
fn a_core_that_finds_a_lock_taken_gives_its_turn_away() {
    const SWP: u32 = 0xb825_80c7; // swp w5, w7, [x6]
    const SWP_LOOP: &[u32] = &[SWP, 0x17ff_ffff]; // b .-4
    const LDXR_LOOP: &[u32] = &[
        0x885f_7cc7, // ldxr w7, [x6]
        0x8808_7cc5, // stxr w8, w5, [x6]
        0x17ff_fffe, // b .-8
    ];
    // Only as much counts as is stored.
    let taken = 0xffff_ffff_0000_0001;
    let start = |harts, code| {
        let mut m = machine(harts, equal(100), code);
        for hart in 0..harts {
            m.set_register_of(hart, 5, taken);
        }
        m
    };
    // The first one gets the lock, and tries again.
    let mut m = start(3, SWP_LOOP);
    assert_eq!(order(&mut m, 9), [0, 0, 0, 1, 2, 0, 0, 1, 1]);
    let mut m = start(3, LDXR_LOOP);
    assert_eq!(order(&mut m, 12), [0, 0, 0, 0, 0, 1, 1, 2, 2, 0, 0, 0]);
    // A turn that was given ends as well, but not one without an end.
    for (code, steps) in [(SWP_LOOP, 2), (LDXR_LOOP, 3)] {
        let mut m = start(2, code);
        order(&mut m, 9);
        m.set_pc_of(1, CODE);
        assert!(m.send(Input::Turn { hart: 1, steps: 50 }));
        assert!(order(&mut m, 1 + steps).contains(&0));
        let hart = 1;
        let steps = u64::MAX;
        assert!(m.send(Input::Turn { hart, steps }));
        assert_eq!(order(&mut m, 200), [1; 200]);
        assert_eq!(order(&mut start(1, code), 200), [0; 200]);
    }
}

#[test]
fn copies_and_runs_in_parts_come_to_the_same_end() {
    for program in [COUNT, LOCKED] {
        for (mean, seed) in [(1, None), (3, None), (3, Some(5)), (40, Some(6))] {
            let start = machine(3, Turns { mean, seed }, program);
            let mut whole = start.clone();
            assert!(matches!(whole.run(100_000), Stop::Fault(_)));
            // The copies begin without anything remembered, and one of them at each
            // position runs to the end.
            let mut parts = start.clone();
            while parts.position() < whole.position() {
                let mut copy = parts.clone();
                assert!(copy == parts);
                copy.run(100_000);
                assert!(copy == whole, "{mean} {seed:?} from {}", parts.position());
                assert_eq!(parts.run(1), Stop::Limit);
            }
            assert!(parts == whole);
            // What is told about each step, and what the past says.
            let mut run = Execution::new(start);
            let mut live = vec![];
            while run.position() < whole.position() {
                let hart = run.machine().hart();
                let mut step = Step {
                    hart,
                    pc: run.machine().pc(),
                    ..Step::default()
                };
                run.run_with(1, &mut step);
                live.push((step.hart, step.pc, step.registers, step.accesses));
            }
            assert!(run.machine() == &whole);
            let end = run.position();
            let trace = Trace::new(run.recording(), 0..end, Arc::default()).unwrap();
            for (position, told) in (0..).zip(live) {
                let step = trace.step(position).unwrap();
                assert_eq!(told, (step.hart, step.pc, step.registers, step.accesses));
            }
            for position in (0..end).step_by(97) {
                let fork = run.fork_at(position).unwrap();
                assert!(run.recording().at(position).unwrap() == *fork.machine());
            }
        }
    }
}

#[test]
fn a_core_sees_what_another_one_writes_to_its_code() {
    let mut m = machine(2, equal(1000), &[NOP, 0x17ff_ffff]); // nop; b .-4
    steps(&mut m, 0, 10);
    steps(&mut m, 1, 10);
    // add x9, x9, #1
    execute(&mut m, 1, STR_W, (0x9100_0529, CODE));
    steps(&mut m, 0, 10);
    assert_eq!(m.register_of(0, 9), 5);
}

#[test]
fn each_core_translates_by_itself() {
    let mut m = machine(2, equal(3), &[LDR, 0x17ff_ffff]); // ldr x5, [x6]; b .-4
    assert!(m.write(DATA, &7u64.to_le_bytes()));
    translate(&mut m, 1);
    m.set_pc_of(1, CODE - RAM_BASE);
    m.set_register_of(1, 6, DATA - RAM_BASE);
    let physical = [0, 1].map(|hart| m.translate_of(hart, DATA - RAM_BASE));
    assert_eq!(physical, [Some(DATA - RAM_BASE), Some(DATA)]);
    assert_eq!(m.translate_of(1, DATA), None);
    for _ in 0..20 {
        m.set_register_of(0, 5, 0);
        m.set_register_of(1, 5, 0);
        assert_eq!(m.run(12), Stop::Limit);
        assert_eq!([0, 1].map(|hart| m.register_of(hart, 5)), [7, 7]);
    }
}

#[test]
fn an_sgi_goes_to_the_cores_that_are_named() {
    // GICD_SGIR (4.3.15): what it writes from core 1, and the cores that get one.
    for (value, expected) in [
        (0b0101 << 16 | 3, 0b0101),
        (0b1010 << 16 | 3, 0b0010),
        (1 << 24 | 0xff << 16 | 3, 0b0101),
        (2 << 24 | 0xff << 16 | 3, 0b0010),
        (3 << 24 | 0xff << 16 | 3, 0),
    ] {
        let mut m = machine(3, equal(1000), &[STAY]);
        poke(&mut m, 1, SGIR, value);
        for hart in 0..3 {
            let there = expected >> hart & 1;
            assert_eq!(peek(&mut m, hart, ISPENDR), there << 3, "{value:#x}");
            // The sender is core 1.
            assert_eq!(peek(&mut m, hart, SPENDSGIR), there << 25, "{value:#x}");
        }
    }
}

#[test]
fn an_sgi_is_acknowledged_once_for_each_sender() {
    let mut m = machine(3, equal(1000), &[STAY]);
    poke(&mut m, 0, DISTRIBUTOR, 1);
    poke(&mut m, 2, INTERFACE, 1);
    poke(&mut m, 2, PMR, 0xff);
    for hart in 0..3 {
        poke(&mut m, hart, SGIR, 1 << 18 | 5);
    }
    // Bits 10 to 12 of GICC_IAR are the processor that sent it. The lowest one comes
    // first, which the specification leaves open.
    assert_eq!(peek(&mut m, 2, SPENDSGIR + 4), 0b111 << 8);
    poke(&mut m, 2, CPENDSGIR + 4, 0b010 << 8);
    for sender in [0, 2] {
        let id = sender << 10 | 5;
        assert_eq!(peek(&mut m, 2, HPPIR), id);
        assert_eq!(peek(&mut m, 2, IAR), id);
        // The next one waits until this is over.
        assert_eq!(peek(&mut m, 2, IAR), 1023);
        poke(&mut m, 2, EOIR, id);
    }
    assert_eq!(peek(&mut m, 2, IAR), 1023);
}

#[test]
fn an_spi_goes_to_its_targets_and_is_taken_once() {
    const ID: u32 = 40;
    let mut m = machine(3, equal(1000), &[STAY]);
    poke(&mut m, 0, DISTRIBUTOR, 1);
    for hart in 0..3 {
        poke(&mut m, hart, INTERFACE, 1);
        poke(&mut m, hart, PMR, 0xff);
        // The first 32 say who asks (4.3.12).
        assert_eq!(peek(&mut m, hart, ITARGETSR), 0x0101_0101 << hart);
        poke(&mut m, hart, ITARGETSR, 0);
        assert_eq!(peek(&mut m, hart, ITARGETSR + 28), 0x0101_0101 << hart);
    }
    poke(&mut m, 1, ISENABLER + 4, 1 << (ID - 32));
    let shown = |m: &mut Machine| [0, 1, 2].map(|hart| peek(m, hart, HPPIR));
    assert!(m.send(Input::Interrupt { spi: 8 }));
    // It has no target yet.
    assert_eq!(shown(&mut m), [1023; 3]);
    // Bits for processors that do not exist stay 0.
    poke(&mut m, 0, ITARGETSR + u64::from(ID), 0xfe);
    assert_eq!(peek(&mut m, 2, ITARGETSR + u64::from(ID)), 0b110);
    assert_eq!(shown(&mut m), [1023, ID, ID]);
    // Whoever is first has it.
    assert_eq!(peek(&mut m, 2, IAR), ID);
    assert_eq!(peek(&mut m, 1, IAR), 1023);
    assert_eq!(peek(&mut m, 0, ISACTIVER + 4), 1 << (ID - 32));
    // Another one of the same number waits until the first is over, for those that are
    // its targets by then.
    assert!(m.send(Input::Interrupt { spi: 8 }));
    assert_eq!(shown(&mut m), [1023; 3]);
    poke(&mut m, 2, EOIR, ID);
    assert_eq!(peek(&mut m, 0, ISACTIVER + 4), 0);
    assert_eq!(shown(&mut m), [1023, ID, ID]);
    poke(&mut m, 1, ITARGETSR + u64::from(ID), 1);
    assert_eq!(shown(&mut m), [ID, 1023, 1023]);
    assert_eq!(peek(&mut m, 0, IAR), ID);
    poke(&mut m, 0, EOIR, ID);
    assert_eq!(shown(&mut m), [1023; 3]);
}

#[test]
fn a_core_has_registers_of_the_controller_for_itself() {
    let mut m = machine(2, equal(1000), &[STAY]);
    // For SGIs and PPIs: the group, whether they are enabled, and the priority.
    for (addr, value) in [
        (DISTRIBUTOR + 0x80, 1 << 27),
        (ISENABLER, 0x0800_ffff),
        (IPRIORITYR + 24, 0x5000_0000),
        (PMR, 0x80),
        (INTERFACE, 1),
    ] {
        let before = peek(&mut m, 1, addr);
        poke(&mut m, 0, addr, value);
        assert_eq!(peek(&mut m, 0, addr), value, "{addr:#x}");
        assert_eq!(peek(&mut m, 1, addr), before, "{addr:#x}");
        assert_ne!(before, value, "{addr:#x}");
    }
    // What concerns SPIs is there once.
    for (addr, value) in [
        (DISTRIBUTOR, 1),
        (ISENABLER + 4, 2),
        (IPRIORITYR + 32, 0x5000_0000),
    ] {
        poke(&mut m, 0, addr, value);
        assert_eq!(peek(&mut m, 1, addr), value, "{addr:#x}");
    }
    // GICD_TYPER.CPUNumber is one less than there are.
    assert_eq!(peek(&mut m, 0, DISTRIBUTOR + 4) >> 5 & 7, 1);
}

/// `x0` to `x3` are set for `CPU_ON` by the first five, which take its third argument
/// from `x9`. The new core calls a function.
#[rustfmt::skip]
const START: &[u32] = &[
    0xaa09_03e3, // mov x3, x9
    0xd2b8_8000, // mov x0, #0xc4000000
    0xf280_0060, // movk x0, #3
    0xd280_0021, // mov x1, #1
    0x1000_0062, // adr x2, 1f
    0xd400_0002, // hvc #0
    0x1400_0000, // b .
    0xaa00_03e4, // 1: mov x4, x0
    0x9400_0002, // bl 2f
    0x1400_0000, // b .
    0x9100_0484, // 2: add x4, x4, #1
    0x1400_0000, // b .
];

#[test]
fn the_past_of_a_core_begins_where_it_was_started() {
    let mut m = board(2, equal(3), START);
    m.set_register(9, 0x77);
    let mut run = Execution::new(m);
    assert_eq!(run.run(40), Stop::Limit);
    let on = 5;
    let began = CODE + 28;
    let functions = [("starts", 0, 28), ("started", 28, 12), ("called", 40, 8)];
    let symbols = functions.map(|(name, at, size)| Symbol {
        name: name.into(),
        addr: CODE + at,
        size,
        kind: SymbolKind::Function,
    });
    let code = CODE..CODE + 48;
    let symbols = Arc::new(Symbols::new(symbols, std::iter::once(code).collect()));
    let past = run.recording();
    let trace = Trace::new(past, 0..40, symbols.clone()).unwrap();
    let step = trace.step(on).unwrap();
    assert_eq!((step.hart, step.started), (0, Some((1, began))));
    let starts = (0..40).filter(|&at| trace.step(at).unwrap().started.is_some());
    assert_eq!(starts.count(), 1);

    // All of its registers have got their values there, and none of the other one.
    let last = |hart, index| past.last_write(Location::Register { hart, index }, on + 1);
    assert_eq!(
        // `v0.lo` and `v31.hi` are the last two.
        [0, 9, 31, 32, 95].map(|index| last(1, index)),
        [Some(WrittenBy::Step(on)); 5]
    );
    assert_eq!(last(0, 9), Some(WrittenBy::Initial));
    let vectors = Location::Control {
        hart: 1,
        index: VBAR,
    };
    assert_eq!(past.last_write(vectors, 40), Some(WrittenBy::Step(on)));
    assert_eq!(trace.last_write(vectors, 40), Some(WrittenBy::Step(on)));
    let argument = Location::Register { hart: 1, index: 0 };
    assert_eq!(trace.last_write(argument, 40), Some(WrittenBy::Step(on)));
    let mut search = past.search(Sought::Write(argument), 0..40);
    let found = std::iter::repeat_with(|| search.run(7)).flatten().next();
    assert_eq!(found, Some(Some(on)));
    for position in 0..40 {
        for hart in 0..2 {
            for index in 0..96 {
                let state = trace.state(position).unwrap();
                let machine = past.at(position).unwrap();
                assert_eq!(
                    state.register_of(hart, index),
                    machine.register_of(hart, index)
                );
            }
        }
    }

    // Its argument is the third one of the call, which came from `x9`.
    let result = Location::Register { hart: 1, index: 4 };
    let hops = trace.origin(result, 40);
    let places: Vec<_> = hops.iter().map(|hop| hop.location).collect();
    let register = |hart, index| Location::Register { hart, index };
    assert_eq!(hops[0].value, 0x78);
    assert_eq!(places, [result], "a sum ends the way back");
    let copy = (on..40).find(|&at| trace.step(at).unwrap().pc == began);
    let hops = trace.origin(result, copy.unwrap() + 1);
    let places: Vec<_> = hops.iter().map(|hop| hop.location).collect();
    assert_eq!(places, [result, argument, register(0, 3), register(0, 9)]);
    assert_eq!(hops.last().unwrap().via, Via::Initial);

    // Its calls begin with it.
    let names = |hart, position| -> Vec<_> {
        let frames = trace.call_stack_of(hart, position);
        frames
            .iter()
            .map(|frame| trace.function_name(frame.func))
            .collect()
    };
    assert_eq!(names(1, 40), ["started", "called"]);
    assert_eq!(names(0, 40), ["starts"]);
    for position in [on + 1, 20, 40] {
        for hart in 0..2 {
            let mut search = past.calls_at(position, &symbols).of(hart);
            let found = std::iter::repeat_with(|| search.run(9)).flatten().next();
            let calls = |frames: Vec<Frame>| -> Vec<_> {
                let calls = frames
                    .iter()
                    .map(|frame| (frame.start, frame.func, frame.call));
                calls.collect()
            };
            let expected = trace.call_stack_of(hart, position);
            assert_eq!(calls(found.unwrap()), calls(expected), "{hart}");
        }
    }
}

#[test]
fn a_run_with_several_cores_can_be_saved() {
    let source = Source {
        name: "spaces.elf".into(),
        file: include_bytes!("aarch64-programs/spaces.elf").to_vec(),
        board: "virt".into(),
        rv64: false,
        memory: None,
        disk: None,
        initrd: None,
        arguments: None,
        harts: 3,
        turns: equal(7),
    };
    let program = Program::load(&source.name, &source.file).unwrap();
    let (_, mut m) = source.machine::<Machine>().unwrap();
    assert_eq!((m.harts(), m.pc_of(0)), (3, program.entry));
    // The others wait beside the program, and take part once somebody lets them.
    assert_eq!(m.run(0), Stop::Limit);
    let mut run = Execution::new(m);
    run.run(50);
    assert!(run.send(Input::Turns(equal(5))));
    run.edit(lemu::Edit::Pc {
        hart: 2,
        value: program.entry,
    })
    .unwrap();
    run.run(40);
    assert!(run.send(Input::Turn { hart: 0, steps: 9 }));
    run.run(300);
    let bytes = Saved::new(source, &run, run.position()).to_bytes();
    let saved = Saved::from_bytes(&bytes).unwrap();
    assert_eq!((saved.source.harts, saved.source.turns), (3, equal(7)));
    let turns = SavedInput::Turns(equal(5));
    assert!(saved.events.contains(&(50, Event::Input(turns))));
    let (_, opened) = saved.open::<Machine>(1000).unwrap();
    assert!(opened.machine() == run.machine());
}
