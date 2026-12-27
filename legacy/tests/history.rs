use rvbranch::{BASE, Error, Machine, Stop};

fn reader() -> Machine {
    let code: [u32; 5] = [
        0x100002b7, // lui t0, 0x10000
        0x0002a503, // lw a0, 0(t0)
        0x0002a583, // lw a1, 0(t0)
        0x00b50533, // add a0, a0, a1
        0x00100073, // ebreak
    ];
    Machine::from_image(
        &code
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

#[test]
fn branch_from_middle_consumes_only_future_input() {
    let mut vm = reader();
    let mut values = [12, 30].into_iter();
    let log = vm.record(100, || values.next().unwrap()).unwrap();
    assert_eq!(log.inputs(), [(1, 12), (2, 30)]);
    assert_eq!(vm.registers()[10], 42);
    assert!(vm.halted());
    let mut branch = log.replay(2).unwrap();
    assert_eq!(branch.step(), Err(Error::NeedInput));
    assert!(branch == log.replay(2).unwrap());
    let alternative = branch.record(100, || 5).unwrap();
    assert_eq!(alternative.inputs(), [(0, 5)]);
    assert_eq!(branch.registers()[10], 17);
    assert!(branch == alternative.replay(3).unwrap());
    assert!(vm == log.replay(5).unwrap());
    assert!(matches!(log.replay(6), Err(Error::OutsideRecording)));
    assert_eq!(vm.step(), Err(Error::Halted));
}

#[test]
fn partial_recordings_and_zero_budget_are_not_halts() {
    let mut vm = reader();
    let empty = vm.record(0, || unreachable!()).unwrap();
    assert!(vm == empty.replay(0).unwrap());
    let prefix = vm.record(1, || unreachable!()).unwrap();
    assert!(!vm.halted());
    assert!(vm == prefix.replay(1).unwrap());
    assert_eq!(vm.run(0), Err(Error::Limit));
}

#[test]
fn forks_isolate_cross_page_writes_even_on_other_threads() {
    let mut parent = Machine::default();
    let addr = BASE + 4094;
    parent.patch(addr, &[1, 2, 3, 4]).unwrap();
    let snapshot = parent.snapshot();
    let mut child = snapshot.fork();
    let handle = std::thread::spawn(move || {
        child.patch(addr + 1, &[8, 9]).unwrap();
        child
    });
    parent.patch(addr, &[0]).unwrap();
    let child = handle.join().unwrap();
    assert_eq!(
        parent.memory_diff(&child),
        [(addr, 0, 1), (addr + 1, 2, 8), (addr + 2, 3, 9)]
    );
    let mut bytes = [0; 4];
    snapshot.fork().read(addr, &mut bytes).unwrap();
    assert_eq!(bytes, [1, 2, 3, 4]);
}

#[test]
fn invalid_writes_leave_ram_unchanged() {
    let mut vm = Machine::default();
    let last = BASE + (32 << 20) - 1;
    vm.patch(last, &[55]).unwrap();
    let before = vm.snapshot();
    for addr in [last, BASE - 1, u32::MAX] {
        assert_eq!(vm.patch(addr, &[0, 0]), Err(Error::Address(addr)));
    }
    assert!(vm == before.fork());
}

#[test]
fn run_until_tells_why_it_stopped() {
    let at = |offset: u32| move |vm: &Machine| vm.pc() == BASE + offset;
    let mut vm = reader();
    assert_eq!(vm.run_until(0, || 0, at(0)), Ok(Stop::Met));
    assert_eq!(vm.run_until(1, || 0, at(8)), Ok(Stop::Limit));
    // The budget may be used up exactly when the condition is met.
    assert_eq!(vm.run_until(1, || 20, at(8)), Ok(Stop::Met));
    assert_eq!((vm.steps(), vm.registers()[10]), (2, 20));
    assert_eq!(vm.run_until(9, || 22, |_| false), Ok(Stop::Halted));
    assert_eq!((vm.steps(), vm.registers()[10]), (5, 42));

    let mut vm = Machine::default();
    let illegal = Err(Error::IllegalInstruction(0));
    assert_eq!(vm.run_until(9, || 0, |_| false), illegal);
    assert_eq!(vm.steps(), 0);
}
