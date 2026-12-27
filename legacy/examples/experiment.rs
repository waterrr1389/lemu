//! One past, several futures. A sensor monitor is stopped in the middle of
//! reading samples; from that instant it continues with a changed register, a
//! changed word of memory and a changed input.
//!
//! Run with `cargo run --example experiment`.

use rvbranch::{Edit, Location, Program, Stop, Trace, Via, Write, compare};
use std::{error::Error, sync::Arc};

/// Source in `studio/demo/monitor.c`.
const MONITOR: &[u8] = include_bytes!("../../studio/demo/monitor.elf");
/// The alarm limit, then one frame: a sample count, eight samples and a
/// timestamp. All later reads give 0, so the remaining rounds are empty and
/// the sensor reports no alarms.
const INPUTS: [u64; 11] = [70, 8, 41, 38, 44, 40, 39, 43, 45, 42, 1250];
const BUDGET: u64 = 100_000;
/// `s0` holds the frame's sample count in this build of `read_frame`.
const S0: usize = 8;

fn main() -> Result<(), Box<dyn Error>> {
    let mut program = Program::load("monitor.elf", MONITOR)?;
    program.inputs = INPUTS.into();
    let program = Arc::new(program);
    let symbol = |name| program.symbols.find(name).ok_or("missing symbol");
    let (push_sample, used, limit) = (
        symbol("push_sample")?.addr,
        symbol("used")?.addr as u32,
        symbol("limit")?.addr as u32,
    );

    // Run until three samples are stored and the next one is about to be read.
    let mut script = INPUTS.iter().map(|&v| v as u32);
    let mut vm = program.machine();
    let stored = |vm: &rvbranch::Machine| {
        let mut word = [0; 4];
        vm.read(used, &mut word).map(|()| u32::from_le_bytes(word))
    };
    let stop = vm.run_until(
        BUDGET,
        || script.next().unwrap_or(0),
        |vm| u64::from(vm.pc()) == push_sample && stored(vm) == Ok(2),
    )?;
    assert_eq!(stop, Stop::Met);
    assert_eq!(vm.run(BUDGET), Err(rvbranch::Error::NeedInput));
    let past = vm.snapshot();
    let now = vm.steps() as usize;
    println!("stopped after {now} instructions, at pc {:#x}", vm.pc());

    // Machines are enough to see what becomes of each change.
    let run = |change: &dyn Fn(&mut rvbranch::Machine), next: u32| {
        let mut fork = past.fork();
        change(&mut fork);
        let mut values = std::iter::once(next).chain(script.clone().skip(1));
        let stop = fork.run_until(BUDGET, || values.next().unwrap_or(0), |_| false)?;
        assert_eq!(stop, Stop::Halted);
        Ok::<_, rvbranch::Error>(fork)
    };
    let sample = INPUTS[5] as u32;
    let unchanged = run(&|_| {}, sample)?;
    let register = run(&|vm| vm.set_register(S0, 9), sample)?;
    let memory = run(
        &|vm| vm.patch(limit, &[40]).expect("limit is in RAM"),
        sample,
    )?;
    let input = run(&|_| {}, 99)?;

    // The same futures as traces, which can also tell why.
    let original = Trace::record(program.clone());
    let word = Location::Mem {
        addr: limit.into(),
        size: 4,
    };
    let patch = |value| Edit::Mem {
        addr: limit.into(),
        size: 4,
        value,
    };
    assert_eq!(original.state(now).reg(S0 as u8), 8);
    let mut traces = vec![];
    for (name, edit, machine) in [
        ("count 9 in a register", Edit::Reg(S0 as u8, 9), &register),
        ("limit 40 in memory", patch(40), &memory),
        ("sample 99 as input", Edit::Input(99), &input),
    ] {
        let trace = original.fork(now, edit)?;
        assert!(trace.machine(trace.len()) == *machine);
        let diff = compare(&original, &trace);
        println!(
            "{name}: {:?}, first other path after step {:?}, {} words differ at the end",
            trace.outcome(),
            diff.split,
            diff.memory.len()
        );
        traces.push(trace);
    }

    // The register's run passes its self-check, yet its limit has changed: the
    // window overflowed. Follow the value back, and undo it right there.
    let broken = &traces[0];
    let Write::Step(culprit) = broken.last_write(word, broken.len()) else {
        return Err("the limit is never written".into());
    };
    let origin = broken.origin(word, broken.len());
    let source = origin.last().ok_or("the limit has an origin")?;
    assert!(matches!(source.via, Via::Input { index: 10 }));
    println!(
        "limit became {} in {}, read as input {} steps earlier",
        source.value,
        broken.function_name(broken.step(culprit).pc),
        culprit + 1 - source.pos
    );
    let repaired = broken.fork(culprit + 1, patch(70))?;
    assert_eq!(repaired.value(word, repaired.len()), Some(70));

    // None of this touched the past or the first future.
    assert!(vm == past.fork());
    assert!(original.machine(now) == vm);
    assert!(original.machine(original.len()) == unchanged);
    Ok(())
}
