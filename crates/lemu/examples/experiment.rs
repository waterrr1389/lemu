//! One past, several futures. A sensor monitor is stopped in the middle of
//! reading samples; from that instant it continues with a changed register, a
//! changed word of memory and a changed input. Then the damage that one of the
//! changes did is followed back to where it came from, and undone there.
//!
//! Run with `cargo run --example experiment`.

use lemu::{
    Computer, Edit, Execution, Location, Program, Stop, Trace, Via, WrittenBy, compare,
    riscv::{Config, Ebreak, Input, Machine},
};

/// Source in `studio/demo/monitor.c`.
const MONITOR: &[u8] = include_bytes!("../../../studio/demo/monitor.elf");
/// The alarm limit, then one frame: a sample count, eight samples and a
/// timestamp.
const INPUTS: [u64; 11] = [70, 8, 41, 38, 44, 40, 39, 43, 45, 42, 1250];
const BUDGET: u64 = 100_000;
/// `s0` holds the frame's sample count in this build of `read_frame`.
const S0: u8 = 8;

/// Runs to the end. Reads after the last scheduled answer give 0, so the
/// remaining rounds are empty and the sensor reports no alarms.
fn finish(run: &mut Execution<Machine>) -> Result<u64, String> {
    loop {
        match run.run(BUDGET) {
            Stop::Waiting(_) if run.send(Input::Answer(0)) => {}
            Stop::Halted(code) => return Ok(code),
            stop => return Err(format!("stopped with {stop:?}")),
        }
    }
}

fn main() -> Result<(), String> {
    let program = Program::load("monitor.elf", MONITOR)?;
    let machine = program.machine_with(Config {
        ebreak: Ebreak::Halt,
        ..program.adapt(Config::default())
    })?;
    let symbol = |name| program.symbols.find(name).ok_or("missing symbol");
    let push_sample = symbol("push_sample")?.addr;
    let read_input = symbol("read_input")?.addr;
    let used = symbol("used")?.addr;
    let addr = symbol("limit")?.addr;
    let limit = Location::Memory { addr, size: 4 };
    let set_limit = |value: u32| Edit::Memory {
        addr,
        bytes: value.to_le_bytes().into(),
    };

    // Run until three samples are stored and the next one is about to be read.
    let mut original = Execution::new(machine);
    for value in INPUTS {
        assert!(original.provide(Input::Answer(value)));
    }
    let stop = original.run_until(BUDGET, |m| {
        let mut stored = [0; 4];
        m.pc() == push_sample && m.read(used, &mut stored) && u32::from_le_bytes(stored) == 2
    });
    assert_eq!(stop, Stop::Met);
    assert_eq!(
        original.run_until(BUDGET, |m| m.pc() == read_input),
        Stop::Met
    );
    let now = original.position();
    println!("stopped at position {now}");
    let before = original.clone();
    finish(&mut original)?;

    // Every fork gets the samples that the original got later.
    let mut register = original.fork_at(now).ok_or("no such position")?;
    let mut memory = register.clone();
    let mut input = register.clone();
    register.edit(Edit::Register {
        hart: 0,
        index: S0,
        value: 9,
    })?;
    memory.edit(set_limit(40))?;
    assert!(input.replace_answer(Input::Answer(99)));
    for (name, fork) in [
        ("count 9 in a register", &mut register),
        ("limit 40 in memory", &mut memory),
        ("sample 99 as input", &mut input),
    ] {
        let code = finish(fork)?;
        let found = compare(original.recording(), fork.recording()).ok_or("nothing in common")?;
        println!(
            "{name}: exit code {code}, first other path after step {:?}, memory differs at {:x?}",
            found.split, found.end.memory
        );
    }

    // The register's run passes its self-check, yet its limit has changed: the
    // window overflowed. Follow the value back, and undo it right there.
    let end = register.position();
    let Some(WrittenBy::Step(culprit)) = register.recording().last_write(limit, end) else {
        return Err("no instruction writes the limit".into());
    };
    let trace = Trace::new(register.recording(), 0..end, program.symbols.clone())
        .ok_or("the run is recorded from its start")?;
    let names = register.machine().isa().registers;
    for hop in trace.origin(limit, end) {
        let place = match hop.location {
            Location::Register { hart: 0, index } => names[usize::from(index)].into(),
            place => format!("{place:x?}"),
        };
        println!(
            "  {} since position {} in {place}: {:?}",
            hop.value, hop.position, hop.via
        );
        if let Via::Input { index } = hop.via {
            let step = trace.step(culprit).ok_or("in the window")?;
            println!(
                "limit became input {index}, written by {}",
                trace.function_name(step.pc)
            );
        }
    }
    let mut repaired = register.fork_at(culprit + 1).ok_or("no such position")?;
    repaired.edit(set_limit(70))?;
    finish(&mut repaired)?;
    let mut value = [0; 4];
    assert!(repaired.machine().read(addr, &mut value));
    assert_eq!(u32::from_le_bytes(value), 70);

    // None of this touched the past or the first future.
    assert!(original.recording().at(now).as_ref() == Some(before.machine()));
    Ok(())
}
