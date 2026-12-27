//! A design with a device, checked by the reference; and the same mistakes
//! seen through the older interface, where such instructions are skipped.

use rvbranch::{
    Access, AccessKind, Computer, Config, Input, Machine, Step,
    riscv::{Device, Ebreak, Misaligned, RAM_BASE},
};
use rvbranch_difftest::{
    Cause, Claim, Field, Reference,
    nemu::{self, State},
};
use std::sync::{Mutex, MutexGuard};

const DEVICE: u64 = 0x1000_0000;
/// What the device answers.
const ANSWER: u64 = 0xdead_beef;

/// Reads a device, computes, writes the device and memory, and enables
/// interrupts.
const PROGRAM: [u32; 12] = [
    0x1000_07b7, //  0: lui a5, 0x10000
    0x0047_9503, //  4: lh a0, 4(a5)       device
    0x0010_0593, //  8: li a1, 1
    0x00b5_0533, //  c: add a0, a0, a1
    0x00a7_8023, // 10: sb a0, 0(a5)       device
    0x0000_0717, // 14: auipc a4, 0
    0x10a7_2023, // 18: sw a0, 0x100(a4)   memory
    0xb000_2673, // 1c: csrr a2, mcycle
    0x3047_1073, // 20: csrw mie, a4
    0x3057_1073, // 24: csrw mtvec, a4
    0x3004_6073, // 28: csrsi mstatus, 8
    0x0000_0013, // 2c: nop
];
const LOAD: usize = 1;
const DEVICE_STORE: usize = 4;
const COUNTER: usize = 7;

fn config() -> Config {
    Config {
        compressed: false,
        ebreak: Ebreak::Trap,
        ram: vec![(RAM_BASE, 1 << 20)],
        devices: vec![(DEVICE, 0x1000, Device::External)],
        ..Config::default()
    }
}

fn load(machine: &mut Machine) {
    let image: Vec<u8> = PROGRAM.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &image));
}

/// What a design reports for each instruction, and its state after it. After a
/// mistake it goes on with the wrong state.
fn commits(mistake: Option<&Mistake>) -> Vec<(Claim, State)> {
    let mut design = Machine::new(config()).unwrap();
    load(&mut design);
    assert!(design.send(Input::Answer(ANSWER)));
    // Its cycles are its own.
    assert!(design.set_control(0xb00, 123_456));
    let run = (0..PROGRAM.len()).map(|i| {
        let mut claim = claim(&Step::take(&mut design).unwrap());
        if let Some(mistake) = mistake
            && i == mistake.at
        {
            (mistake.make)(&mut claim, &mut design);
        }
        (claim, state(&design))
    });
    run.collect()
}

fn claim(step: &Step) -> Claim {
    Claim {
        pc: Some(step.pc),
        inst: step.inst.map(|inst| inst.0),
        register: Some(step.registers.first().copied()),
        accesses: Some(step.accesses.clone()),
        trap: Some(step.trap.map(|trap| Cause {
            interrupt: trap.interrupt,
            cause: trap.cause,
            value: None,
        })),
        next: Some(step.next),
        fflags: None,
    }
}

fn state(machine: &Machine) -> State {
    let csr = |number| machine.control(number).unwrap() as u32;
    State {
        gpr: std::array::from_fn(|i| machine.register(i as u8) as u32),
        pc: machine.pc() as u32,
        privilege: 3,
        mstatus: csr(0x300),
        mtvec: csr(0x305),
        mepc: csr(0x341),
        mcause: csr(0x342),
    }
}

fn reference() -> Reference {
    let mut reference = Reference::new(config()).unwrap();
    load(&mut reference.machine);
    reference
}

/// The access of a commit, to be changed.
fn access(claim: &mut Claim) -> &mut Access {
    &mut claim.accesses.as_mut().unwrap()[0]
}

#[test]
fn a_correct_design_passes_with_its_own_answers_and_counters() {
    let mut reference = reference();
    for (claim, state) in commits(None) {
        reference.check(&claim).unwrap_or_else(|e| panic!("{e}"));
        let registers = state.gpr.map(u64::from);
        assert_eq!(reference.check_registers(&registers), Ok(()));
    }
    // lh: the low half of the answer, with its sign.
    assert_eq!(reference.machine.register(10), 0xffff_bef0);
    assert!(reference.machine.register(12) > 123_000);
}

/// Something a design does wrong at one instruction.
struct Mistake {
    at: usize,
    make: fn(&mut Claim, &mut Machine),
    field: Field,
    /// What the reference did instead.
    correct: &'static str,
}

const AT_THE_DEVICE: [Mistake; 4] = [
    Mistake {
        at: LOAD,
        make: |claim, _| access(claim).addr += 4,
        field: Field::Access,
        correct: "load 0x10000004, 2 bytes",
    },
    Mistake {
        at: LOAD,
        // The value goes to s0 instead of a0.
        make: |claim, design| {
            let (_, value) = claim.register.unwrap().unwrap();
            claim.register = Some(Some((8, value)));
            design.set_register(8, value);
            design.set_register(10, 0);
        },
        field: Field::Register,
        correct: "a0 = 0xffffbeef",
    },
    Mistake {
        at: DEVICE_STORE,
        make: |claim, _| access(claim).value ^= 1,
        field: Field::Access,
        correct: "store 0x10000000, 1 bytes, 0xf0",
    },
    Mistake {
        at: DEVICE_STORE,
        make: |claim, _| access(claim).size = 4,
        field: Field::Access,
        correct: "store 0x10000000, 1 bytes, 0xf0",
    },
];

#[test]
fn mistakes_at_a_device_are_caught_where_they_happen() {
    for mistake in &AT_THE_DEVICE {
        let mut reference = reference();
        let mut results = commits(Some(mistake))
            .into_iter()
            .map(|(claim, _)| reference.check(&claim));
        assert!(
            results
                .by_ref()
                .take(mistake.at)
                .all(|result| result.is_ok())
        );
        let mismatch = results.next().unwrap().expect_err(mistake.correct);
        assert_eq!(mismatch.fields, [mistake.field], "{mismatch}");
        let line = mismatch.report.lines().last().unwrap();
        assert!(
            line.contains("reference") && line.contains(mistake.correct),
            "{mismatch}"
        );
    }
}

/// The older interface has one reference in the process.
fn nemu_reference() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    let guard = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    nemu::difftest_init(0);
    let mut image: Vec<u8> = PROGRAM.iter().flat_map(|i| i.to_le_bytes()).collect();
    // SAFETY: the buffer is as long as it says.
    unsafe { nemu::difftest_memcpy(RAM_BASE as u32, image.as_mut_ptr(), image.len(), 1) };
    guard
}

/// Compares states after every instruction, and copies the state of the design
/// where it used a device or read a counter. True if everything agreed.
fn passes_when_skipping(mistake: Option<&Mistake>) -> bool {
    let _alone = nemu_reference();
    let mut state = State {
        pc: RAM_BASE as u32,
        privilege: 3,
        mstatus: 0x1800,
        ..State::default()
    };
    // SAFETY: the pointers are to a valid state.
    unsafe { nemu::difftest_regcpy(&mut state, 1) };
    let mut commits = commits(mistake).into_iter().enumerate();
    commits.all(|(i, (_, mut design))| {
        if [LOAD, DEVICE_STORE, COUNTER].contains(&i) {
            // SAFETY: as above.
            unsafe { nemu::difftest_regcpy(&mut design, 1) };
            return true;
        }
        nemu::difftest_exec(1);
        let mut reference = State::default();
        // SAFETY: as above.
        unsafe { nemu::difftest_regcpy(&mut reference, 0) };
        reference == design
    })
}

#[test]
fn skipping_misses_the_same_mistakes() {
    assert!(passes_when_skipping(None));
    for mistake in &AT_THE_DEVICE {
        assert!(passes_when_skipping(Some(mistake)), "{}", mistake.correct);
    }
    // What is not skipped is compared.
    let elsewhere = Mistake {
        at: 3,
        make: |_, design| design.set_register(10, 0),
        field: Field::Register,
        correct: "",
    };
    assert!(!passes_when_skipping(Some(&elsewhere)));
}

#[test]
fn interrupts_are_inputs_that_must_be_possible() {
    let interrupt = |cause| Claim {
        trap: Some(Some(Cause {
            interrupt: true,
            cause,
            value: None,
        })),
        ..Claim::default()
    };
    let mut reference = reference();
    let commits = commits(None);
    let (last, before) = commits.split_last().unwrap();
    for (i, (claim, _)) in before.iter().enumerate() {
        let state = reference.machine.clone();
        let refused = reference.check(&interrupt(7)).unwrap_err();
        assert_eq!(refused.fields, [Field::Trap], "before instruction {i}");
        assert!(refused.report.contains("cannot be taken"), "{refused}");
        assert!(reference.machine == state);
        reference.check(claim).unwrap();
    }
    // mie is 0x80000014: only bits that exist are kept, so none is enabled.
    assert!(reference.check(&interrupt(7)).is_err());
    assert!(reference.machine.set_control(0x304, 1 << 7));
    let step = reference.check(&interrupt(7)).unwrap();
    assert_eq!(step.next, RAM_BASE + 0x14);
    assert_eq!(reference.machine.control(0x341), Some(RAM_BASE + 0x2c));
    // The design goes on as if there had been none.
    let missed = reference.check(&last.0).unwrap_err();
    assert!(missed.fields.contains(&Field::Pc), "{missed}");
}

#[test]
fn an_access_that_the_design_did_not_make_is_reported() {
    let mut reference = reference();
    let commits = commits(None);
    reference.check(&commits[0].0).unwrap();
    let mut claim = commits[LOAD].0.clone();
    claim.accesses = Some(vec![]);
    let mismatch = reference.check(&claim).unwrap_err();
    assert_eq!(mismatch.step, None);
    assert!(mismatch.report.contains("the design read nothing"));
    // Only the register is known: the value is taken from there.
    claim.accesses = None;
    let step = reference.check(&claim).unwrap();
    assert_eq!(step.accesses[0].kind, AccessKind::Input);
}

/// Makes a reference at the start of a program of its own.
fn reference_for(program: &[u32]) -> Reference {
    let mut reference = reference();
    let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(reference.machine.write(RAM_BASE, &image));
    reference
}

#[test]
fn a_design_identifies_itself() {
    let program = [
        0x3010_2573, // csrr a0, misa
        0xf110_2573, // csrr a0, mvendorid
        0xf120_2573, // csrr a0, marchid
        0xf140_2573, // csrr a0, mhartid
    ];
    let mut reference = reference_for(&program);
    for value in [0x4000_0100, 0x7973_7978, 25_100_261, 3] {
        let claim = Claim {
            register: Some(Some((10, value))),
            ..Claim::default()
        };
        reference.check(&claim).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(reference.machine.register(10), value);
    }
}

#[test]
fn a_store_conditional_may_fail_but_not_lie() {
    const LR: u32 = 0x1007_252f; // lr.w a0, (a4)
    const SC: u32 = 0x18f7_25af; // sc.w a1, a5, (a4)
    const SC_QUIET: u32 = 0x18f7_202f; // sc.w x0, a5, (a4)
    const TARGET: u64 = RAM_BASE + 0x100;
    let after_lr = |sc| {
        let mut reference = reference_for(&[LR, sc]);
        reference.machine.set_register(14, TARGET);
        reference.machine.set_register(15, 7);
        reference.check(&Claim::default()).unwrap();
        reference
    };
    let stored = |reference: &Reference| {
        let mut word = [0; 4];
        assert!(reference.machine.read(TARGET, &mut word));
        u32::from_le_bytes(word)
    };
    let says = |register, accesses| Claim {
        register: Some(register),
        accesses: Some(accesses),
        ..Claim::default()
    };
    let store = Access {
        addr: TARGET,
        virt: TARGET,
        value: 7,
        size: 4,
        kind: AccessKind::Store,
    };

    // It fails, and says so in a register or by not storing.
    for (sc, register) in [(SC, Some((11, 1))), (SC_QUIET, None)] {
        let mut reference = after_lr(sc);
        let result = reference.check(&says(register, vec![]));
        result.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(stored(&reference), 0);
    }
    // It succeeds.
    for (sc, register) in [(SC, Some((11, 0))), (SC_QUIET, None)] {
        let mut reference = after_lr(sc);
        let result = reference.check(&says(register, vec![store]));
        result.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(stored(&reference), 7);
    }
    // It says one thing and does another.
    for (register, accesses) in [((11, 0), vec![]), ((11, 1), vec![store])] {
        let error = after_lr(SC).check(&says(Some(register), accesses));
        assert_eq!(error.unwrap_err().fields, [Field::Access]);
    }
}

#[test]
fn a_wait_for_an_interrupt_is_one_instruction_for_both() {
    let _alone = nemu_reference();
    let program = [0x1050_0073_u32, 0x0010_0513, 0x0010_0593]; // wfi; li a0, 1; li a1, 1
    let mut image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    let mut state = State::default();
    // SAFETY: both buffers are as large as the call says or implies.
    unsafe {
        nemu::difftest_memcpy(RAM_BASE as u32, image.as_mut_ptr(), image.len(), 1);
        nemu::difftest_regcpy(&mut state, 0);
        state.pc = RAM_BASE as u32;
        nemu::difftest_regcpy(&mut state, 1);
    }
    nemu::difftest_exec(1);
    nemu::difftest_exec(2);
    // SAFETY: the same.
    unsafe { nemu::difftest_regcpy(&mut state, 0) };
    assert_eq!(
        (state.pc, state.gpr[10], state.gpr[11]),
        (0x8000_000c, 1, 1)
    );
}

/// `mtvec` of the tests that raise exceptions.
const HANDLER: u64 = RAM_BASE + 0x40;

fn exception(cause: u64, value: u64) -> Claim {
    Claim {
        trap: Some(Some(Cause {
            interrupt: false,
            cause,
            value: Some(value),
        })),
        accesses: Some(vec![]),
        next: Some(HANDLER),
        ..Claim::default()
    }
}

#[test]
fn a_bus_error_is_an_answer_of_a_device() {
    let at_device = DEVICE + 4;
    let with = |instruction: u32, address: u64| {
        let mut reference = reference_for(&[instruction]);
        assert!(reference.machine.set_control(0x305, HANDLER));
        reference.machine.set_register(14, address);
        reference
    };
    const LOAD: u32 = 0x0007_2503; // lw a0, 0(a4)
    const STORE: u32 = 0x00a7_2023; // sw a0, 0(a4)
    for (instruction, cause) in [(LOAD, 5), (STORE, 7)] {
        let mut reference = with(instruction, at_device);
        let result = reference.check(&exception(cause, at_device));
        result.unwrap_or_else(|e| panic!("{e}"));

        // The address is checked although the access did not happen.
        let wrong = with(instruction, at_device).check(&exception(cause, DEVICE));
        assert_eq!(wrong.unwrap_err().fields, [Field::Trap]);

        // RAM does not fail, and no error is left behind for later.
        let mut reference = with(instruction, RAM_BASE + 0x100);
        let wrong = reference.check(&exception(cause, RAM_BASE + 0x100));
        assert!(wrong.unwrap_err().fields.contains(&Field::Trap));
        let mut correct = with(instruction, RAM_BASE + 0x100).machine;
        Step::take(&mut correct).unwrap();
        assert!(reference.machine == correct);

        // Where there is nothing, both fault by themselves.
        let mut reference = with(instruction, 0x40);
        let result = reference.check(&exception(cause, 0x40));
        result.unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn a_design_may_trap_on_misaligned_accesses_if_it_says_so() {
    let address = RAM_BASE + 0x101;
    let check = |misaligned| {
        let mut reference = Reference::new(Config {
            misaligned,
            ..config()
        })
        .unwrap();
        // lw a0, 0(a4)
        assert!(
            reference
                .machine
                .write(RAM_BASE, &0x0007_2503_u32.to_le_bytes())
        );
        assert!(reference.machine.set_control(0x305, HANDLER));
        reference.machine.set_register(14, address);
        reference.check(&exception(4, address))
    };
    check(Misaligned::Trap).unwrap_or_else(|e| panic!("{e}"));
    let error = check(Misaligned::Complete).unwrap_err();
    assert!(error.fields.contains(&Field::Trap));
}

#[test]
fn a_device_may_refuse_the_first_access_after_a_sleep() {
    let mut reference = reference_for(&[
        0x1050_0073, // wfi
        0x0007_a503, // lw a0, 0(a5)
    ]);
    reference.machine.set_register(15, DEVICE);
    assert!(reference.machine.set_control(0x305, RAM_BASE + 0x40));
    reference.check(&Claim::default()).unwrap();
    let fault = Claim {
        trap: Some(Some(Cause {
            interrupt: false,
            cause: 5,
            value: Some(DEVICE),
        })),
        ..Claim::default()
    };
    let step = reference.check(&fault).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(step.next, RAM_BASE + 0x40);
}

#[test]
fn what_only_the_design_knows_has_to_be_reported() {
    // A store-conditional that fails, by a design that reports accesses only.
    let mut reference = reference_for(&[0x1007_252f, 0x18f7_25af]);
    reference.machine.set_register(14, RAM_BASE + 0x100);
    reference.check(&Claim::default()).unwrap();
    let quiet = Claim {
        accesses: Some(vec![]),
        ..Claim::default()
    };
    reference.check(&quiet).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(reference.machine.register(11), 1);

    let mut reference = reference_for(&[0xb000_2673]); // csrr a2, mcycle
    let unknown = reference.check(&quiet).unwrap_err();
    assert_eq!(unknown.fields, [Field::Register]);
    assert!(unknown.report.contains("must report the register"));
}

/// One divided by three, as a single and then as a double, and a number from a
/// device.
const FLOAT_PROGRAM: [u32; 11] = [
    0x0000_22b7, //  0: lui t0, 2
    0x3002_a073, //  4: csrs mstatus, t0
    0x4040_0537, //  8: lui a0, 0x40400
    0xf005_0553, //  c: fmv.w.x fa0, a0
    0x3f80_05b7, // 10: lui a1, 0x3f800
    0xf005_85d3, // 14: fmv.w.x fa1, a1
    0x18a5_f653, // 18: fdiv.s fa2, fa1, fa0
    0x4206_06d3, // 1c: fcvt.d.s fa3, fa2
    0xe006_0653, // 20: fmv.x.w a2, fa2
    0x1000_07b7, // 24: lui a5, 0x10000
    0x0047_a707, // 28: flw fa4, 4(a5)     device
];
const DIVISION: usize = 6;

/// What a design with floating point reports. It answers a read from the device
/// with 1.5.
fn float_claims() -> Vec<Claim> {
    let mut design = float_reference(false).machine;
    assert!(design.send(Input::Answer(0x3fc0_0000)));
    let claims = FLOAT_PROGRAM.map(|_| {
        let claim = claim(&Step::take(&mut design).unwrap());
        Claim {
            fflags: design.control(0x001).map(|flags| flags as u8),
            ..claim
        }
    });
    claims.into()
}

fn float_reference(single_only: bool) -> Reference {
    let mut reference = Reference::new(Config {
        float: true,
        ..config()
    })
    .unwrap();
    reference.single_only = single_only;
    let image: Vec<u8> = FLOAT_PROGRAM.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(reference.machine.write(RAM_BASE, &image));
    reference
}

/// Checks claims up to the first mismatch.
fn first_mismatch(mut reference: Reference, claims: &[Claim]) -> Option<(usize, Vec<Field>)> {
    let mut claims = claims.iter().enumerate();
    claims.find_map(|(i, claim)| {
        let mismatch = reference.check(claim).err()?;
        println!("{mismatch}");
        Some((i, mismatch.fields))
    })
}

#[test]
fn floating_point_is_checked_with_its_flags() {
    let right = float_claims();
    assert_eq!(right[DIVISION].fflags, Some(1), "a third is not exact");
    assert_eq!(first_mismatch(float_reference(false), &right), None);

    type Change = fn(&mut Claim);
    let mistakes: [(Change, Field); 3] = [
        (
            |claim| claim.register.as_mut().unwrap().as_mut().unwrap().1 ^= 1,
            Field::Register,
        ),
        // The ones above a single are missing.
        (
            |claim| claim.register.as_mut().unwrap().as_mut().unwrap().1 &= 0xffff_ffff,
            Field::Register,
        ),
        (|claim| claim.fflags = Some(0), Field::Fflags),
    ];
    for (change, field) in mistakes {
        let mut wrong = right.clone();
        change(&mut wrong[DIVISION]);
        let found = first_mismatch(float_reference(false), &wrong);
        assert_eq!(found, Some((DIVISION, vec![field])));
    }
}

#[test]
fn a_design_without_double_precision_shows_32_bits() {
    let mut claims = float_claims();
    // It cannot have FCVT.D.S.
    claims.truncate(DIVISION + 1);
    for claim in &mut claims {
        if let Some(Some((32.., value))) = &mut claim.register {
            *value &= 0xffff_ffff;
        }
    }
    assert_eq!(first_mismatch(float_reference(true), &claims), None);
    let (_, value) = claims[DIVISION]
        .register
        .as_mut()
        .unwrap()
        .as_mut()
        .unwrap();
    *value ^= 1;
    let found = first_mismatch(float_reference(true), &claims);
    assert_eq!(found, Some((DIVISION, vec![Field::Register])));
}

#[test]
fn all_registers_can_be_compared_and_no_more() {
    let reference = float_reference(false);
    let mut registers = [0; 64];
    assert_eq!(reference.check_registers(&registers), Ok(()));
    registers[42] = 1.5_f64.to_bits();
    let difference = reference.check_registers(&registers).unwrap_err();
    assert!(difference.contains("fa0") && difference.contains("(1.5)"));
    // A reference without floating point must not pass over the others.
    let without = Reference::new(config()).unwrap();
    assert!(without.check_registers(&[0; 32]).is_ok());
    assert!(without.check_registers(&[0; 64]).is_err());
}

/// The manual lets a design call floating point changed when it is not, or know
/// no other state but off.
#[test]
fn floating_point_may_be_called_changed_too_often() {
    const CLEAN: u64 = 2 << 13;
    const DIRTY: u64 = 1 << 31 | 3 << 13;
    // csrrc a0, mstatus, a1; csrr a2, mstatus; fmv.x.w a3, fa0
    let program = [0x3005_b573u32, 0x3000_2673, 0xe005_06d3];
    let check = |state: u64, first: u64, second: u64| {
        let mut reference = float_reference(false);
        let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
        assert!(reference.machine.write(RAM_BASE, &image));
        assert!(reference.machine.set_control(0x300, state));
        // Clears the lower bit of the field.
        reference.machine.set_register(11, 1 << 13);
        let claims = [(10, first), (12, second), (13, 0)].map(|write| Claim {
            register: Some(Some(write)),
            ..Claim::default()
        });
        first_mismatch(reference, &claims).map(|found| found.0)
    };
    assert_eq!(check(CLEAN, CLEAN, CLEAN), None);
    assert_eq!(check(CLEAN, DIRTY, CLEAN), None);
    assert_eq!(check(CLEAN, DIRTY, DIRTY), None);
    assert_eq!(check(1 << 13, DIRTY, CLEAN), None);
    // Other bits still count, and so does a change that the design missed.
    assert_eq!(check(CLEAN, DIRTY | 8, CLEAN), Some(0));
    assert_eq!(check(DIRTY, CLEAN, CLEAN), Some(0));
    assert_eq!(check(0, DIRTY, DIRTY), Some(0));
}

/// In supervisor mode with translation, where the program counter is not the
/// address of the instruction in memory.
#[test]
fn what_a_design_may_choose_is_known_in_an_address_space() {
    const VIRTUAL: u64 = 0x4000_0000;
    const TABLE: u64 = RAM_BASE + 0x1_0000;
    const CLEAN: u64 = 2 << 13;
    // csrr a0, sstatus; lr.w a2, (a1); sc.w a3, a2, (a1)
    let program = [0x1000_2573_u32, 0x1005_a62f, 0x18c5_a6af];
    let mut reference = Reference::new(Config {
        float: true,
        supervisor: true,
        ..config()
    })
    .unwrap();
    let machine = &mut reference.machine;
    let image: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
    assert!(machine.write(RAM_BASE, &image));
    // A page of 4 MiB with everything allowed to the system.
    let entry = (RAM_BASE >> 12 << 10) as u32 | 0xcf;
    assert!(machine.write(TABLE + (VIRTUAL >> 22) * 4, &entry.to_le_bytes()));
    assert!(machine.set_control(0x180, 1 << 31 | TABLE >> 12));
    assert!(machine.set_control(0x300, CLEAN));
    machine.set_register(11, VIRTUAL + 0x100);
    machine.set_pc(VIRTUAL);
    assert!(machine.set_privilege(1));

    let wrote = |register, value| Claim {
        register: Some(Some((register, value))),
        ..Claim::default()
    };
    // Always changed, and a store that fails without a reason.
    let claims = [wrote(10, 1 << 31 | 3 << 13), wrote(12, 0), wrote(13, 1)];
    assert_eq!(first_mismatch(reference.clone(), &claims), None);
    // The report has the instruction.
    let report = reference.check(&wrote(10, 0)).unwrap_err().report;
    assert!(report.contains("sstatus"), "{report}");
}
