//! What steps of random programs tell about themselves is complete and right.

use crate::{
    Model, begin,
    program::{BASE, CODE, CODE_SIZE, SIZE, some_code},
    random::Random,
};
use lemu::{
    Computer, Derivation, Location, Step,
    aarch64::{
        Machine,
        inst::{Inst, Op},
    },
};

const PROGRAMS: u64 = 60;
const STEPS: usize = 200;

/// Calls `check` with a machine before each step of random programs, one after
/// it, and what the step reported.
fn every_step(mut check: impl FnMut(&mut Random, &Machine, &Machine, &Step)) {
    for seed in 0..PROGRAMS {
        let mut random = Random(seed);
        let (mut machine, _) = begin(Model::A76, &mut random);
        for _ in 0..STEPS {
            // Beyond the code are exceptions, of which one is enough.
            let code = BASE + CODE..BASE + CODE + CODE_SIZE;
            if !code.contains(&machine.pc()) && !random.one_in(4) {
                machine.set_pc(some_code(&mut random));
            }
            let before = machine.clone();
            match Step::take(&mut machine) {
                Ok(step) => check(&mut random, &before, &machine, &step),
                // There is no handler for its exception.
                Err(_) => {
                    assert!(machine == before);
                    machine.set_pc(some_code(&mut random));
                }
            }
        }
    }
}

/// Compares everything that has a name.
fn assert_same(one: &Machine, other: &Machine, step: &Step) {
    for index in 0..32 {
        let values = (one.register(index), other.register(index));
        assert_eq!(values.0, values.1, "register {index} after {step:x?}");
    }
    for (number, name) in one.controls() {
        let values = (one.control(number), other.control(number));
        assert_eq!(values.0, values.1, "{name} after {step:x?}");
    }
    assert_eq!(one.pc(), other.pc(), "{step:x?}");
    assert_eq!(one.differing(other), [], "{step:x?}");
}

#[test]
fn a_step_reports_everything_that_it_changes() {
    every_step(|_, before, after, step| {
        // `SPSel` selects the stack pointer in a copy as well, so that only this
        // shows whether another one was reported.
        for index in 0..32 {
            let value = after.register(index);
            if before.register(index) != value {
                assert!(step.registers.contains(&(index, value)), "{step:x?}");
            }
        }
        let mut copy = before.clone();
        for &(number, value) in &step.controls {
            assert!(copy.set_control(number, value), "{step:x?}");
        }
        for &(index, value) in &step.registers {
            copy.set_register(index, value);
        }
        for access in step.accesses.iter().filter(|a| a.kind.writes()) {
            let bytes = access.value.to_le_bytes();
            assert!(copy.write(access.addr, &bytes[..access.size.into()]));
        }
        copy.set_pc(step.next);
        assert_same(&copy, after, step);
    });
}

#[test]
fn a_copy_that_has_nothing_decoded_takes_the_same_steps() {
    every_step(|_, before, after, step| {
        // What is decoded is not copied.
        let mut copy = before.clone();
        copy.step().unwrap();
        assert!(copy == *after, "{step:x?}");
    });
}

fn value(machine: &Machine, location: Location) -> u64 {
    match location {
        Location::Register { index, .. } => machine.register(index),
        Location::Control { index, .. } => machine.control(index).unwrap_or(0),
        Location::Memory { addr, size } => {
            let mut bytes = [0; 8];
            assert!(machine.read(addr, &mut bytes[..size.into()]));
            u64::from_le_bytes(bytes)
        }
    }
}

/// Gives a location another value.
fn change(machine: &mut Machine, location: Location, value: u64) {
    match location {
        Location::Register { index, .. } => machine.set_register(index, value),
        Location::Control { index, .. } => assert!(machine.set_control(index, value)),
        Location::Memory { addr, size } => {
            assert!(machine.write(addr, &value.to_le_bytes()[..size.into()]));
        }
    }
}

/// Some location, memory near what the step accesses among them.
fn somewhere(random: &mut Random, machine: &Machine, step: &Step) -> Location {
    let hart = 0;
    match random.below(3) {
        0 => Location::Register {
            hart,
            index: random.below(32) as u8,
        },
        1 => Location::Control {
            hart,
            index: {
                let controls = machine.controls();
                controls[random.below(controls.len() as u64) as usize].0
            },
        },
        _ => {
            let any = BASE + random.below(SIZE as u64);
            let near = step.accesses.first().map(|access| {
                let addr = access.addr + random.below(48);
                addr.wrapping_sub(16)
            });
            let addr = near.filter(|_| random.one_in(2)).unwrap_or(any);
            let inside = (BASE..BASE + SIZE as u64).contains(&addr);
            Location::Memory {
                addr: if inside { addr } else { any },
                size: 1,
            }
        }
    }
}

/// Whether the change of one of them may change the other.
fn overlap(one: Location, other: Location) -> bool {
    match (one, other) {
        (Location::Memory { addr, size }, Location::Memory { addr: b, size: len }) => {
            addr < b + u64::from(len) && b < addr + u64::from(size)
        }
        _ => one == other,
    }
}

#[test]
fn a_location_that_is_not_named_has_no_influence() {
    let mut compared = 0;
    every_step(|random, before, after, step| {
        let Some((raw, _)) = step.inst.filter(|_| step.trap.is_none()) else {
            return;
        };
        let explanation = before.explain(step, &|_| None);
        let is_exclusive = matches!(Inst::decode(raw).unwrap().op, Op::StoreExclusive { .. });
        let code = Location::Memory {
            addr: step.pc,
            size: 4,
        };
        for _ in 0..8 {
            let place = somewhere(random, before, step);
            // Whoever changes memory near a mark ends it. This has no name.
            if is_exclusive && matches!(place, Location::Memory { .. }) {
                continue;
            }
            let named = || explanation.reads.iter().chain([&code]);
            if named().any(|&read| overlap(read, place)) {
                continue;
            }
            let mut other = before.clone();
            change(&mut other, place, random.value());
            // Some control registers are part of others, or select them.
            if named().any(|&read| value(&other, read) != value(before, read)) {
                continue;
            }
            let Ok(changed) = Step::take(&mut other) else {
                continue;
            };
            // Whether an instruction may be executed is not one of its results.
            if changed.trap.is_some() {
                continue;
            }
            compared += 1;
            let found = other.explain(&changed, &|_| None);
            for (result, _) in explanation.results.iter().chain(&found.results) {
                let values = (value(after, *result), value(&other, *result));
                assert_eq!(values.0, values.1, "{result:x?} by {place:x?}: {step:x?}");
            }
            assert_eq!(step.next, changed.next, "{place:x?}: {step:x?}");
        }
    });
    assert!(compared > 10_000, "only {compared} comparisons");
}

#[test]
fn a_copy_has_the_value_of_its_source() {
    let low = |value: u64, size: u8| value << (64 - 8 * size) >> (64 - 8 * size);
    let signed = |value: u64, size: u8| {
        let unused = 64 - 8 * u32::from(size);
        ((value << unused) as i64 >> unused) as u64
    };
    let mut copies = 0;
    every_step(|_, before, after, step| {
        for (result, origin) in before.explain(step, &|_| None).results {
            let Derivation::Copy(from) = origin else {
                continue;
            };
            copies += 1;
            let source = value(before, from);
            // Of a system register only the value that was meant for it is a copy:
            // some of its bits may not change.
            let target = match result {
                Location::Control { index, .. } => {
                    let written = step.controls.iter().find(|control| control.0 == index);
                    written.unwrap().1
                }
                _ => value(after, result),
            };
            let equal = |size| {
                let extended = signed(source, size);
                [low(source, size), extended, low(extended, 4)].contains(&target)
            };
            let right = match (result, from) {
                (Location::Memory { size, .. }, _) => target == low(source, size),
                (_, Location::Memory { size, .. }) => equal(size),
                _ => [1, 2, 4, 8].into_iter().any(equal),
            };
            assert!(right, "{result:x?} is not {from:x?}: {step:x?}");
        }
    });
    assert!(copies > 1000, "only {copies} copies");
}
