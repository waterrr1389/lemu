//! What the past says about a program that calculates with floating point.

use lemu::{
    Computer, Config, Edit, Execution, Location, Machine, Program, Stop, Trace, Via, WrittenBy,
    compare,
    riscv::{Ebreak, RAM_BASE, Xlen},
};

/// A register of the only hart.
fn register(index: u8) -> Location {
    Location::Register { hart: 0, index }
}

const DATA: u64 = RAM_BASE + 0x1000;
const FCSR: Location = Location::Control {
    hart: 0,
    index: 0x003,
};
const MSTATUS: Location = Location::Control {
    hart: 0,
    index: 0x300,
};

const A0: u32 = 10;
/// The register for floating point with the number that `A0` has among the others.
const FA0: u8 = 32 + 10;

const TURN_ON: u64 = 1;
const LOAD: u64 = 2;
const DIVIDE: u64 = 4;
const STORE: u64 = 6;
const END: u64 = 9;

/// Divides 10 by 3, copies the result, and stores and converts the copy. The
/// quotient is not exact, and neither is the conversion.
fn run(xlen: Xlen) -> Execution<Machine> {
    let fld = |rd: u32, at: u32| at << 20 | 8 << 15 | 3 << 12 | rd << 7 | 0x07;
    let code = [
        0x0000_22b7,                                           // lui t0, 2
        0x3002_a073,                                           // csrs mstatus, t0
        fld(A0, 0),                                            // fld fa0, 0(s0)
        fld(A0 + 1, 8),                                        // fld fa1, 8(s0)
        0x1a00_0053 | 11 << 20 | 10 << 15 | 7 << 12 | 12 << 7, // fdiv.d fa2, fa0, fa1
        0x2200_0053 | 12 << 20 | 12 << 15 | 13 << 7,           // fmv.d fa3, fa2
        13 << 20 | 8 << 15 | 3 << 12 | 16 << 7 | 0x27,         // fsd fa3, 16(s0)
        0xc200_0053 | 13 << 15 | 1 << 12 | A0 << 7,            // fcvt.w.d a0, fa3, rtz
        0x0010_0073,                                           // ebreak
    ];
    let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
    let program = Program::load("test", &image).unwrap();
    let config = Config {
        xlen,
        ebreak: Ebreak::Halt,
        float: true,
        ..Config::default()
    };
    let mut machine = program.machine_with(config).unwrap();
    machine.set_register(8, DATA);
    for (at, number) in [(0, 10.0f64), (8, 3.0)] {
        assert!(machine.write(DATA + at, &number.to_le_bytes()));
    }
    let mut run = Execution::new(machine);
    assert!(matches!(run.run(100), Stop::Halted(_)));
    assert_eq!(run.position(), END);
    run
}

fn word(at: u64) -> Location {
    Location::Memory {
        addr: DATA + at,
        size: 8,
    }
}

#[test]
fn a_number_is_followed_through_registers_and_memory() {
    for xlen in [Xlen::Rv32, Xlen::Rv64] {
        let run = run(xlen);
        let quotient = Some((10.0f64 / 3.0).to_bits());
        let trace = Trace::new(run.recording(), 0..END, Default::default()).unwrap();
        assert_eq!(trace.value(word(16), END), quotient);
        assert_eq!(trace.value(register(FA0 + 3), END), quotient);
        assert_eq!(run.machine().registers()[A0 as usize], 3);

        let origin = trace.origin(word(16), END);
        let way: Vec<_> = origin.iter().map(|hop| hop.location).collect();
        let copies = [word(16), register(FA0 + 3), register(FA0 + 2)];
        assert_eq!(way, copies);
        let Via::Computed {
            at: DIVIDE,
            sources,
        } = &origin[2].via
        else {
            panic!("{origin:?}");
        };
        let places: Vec<_> = sources.iter().map(|source| source.0).collect();
        // The rounding mode is no source, but a condition that was read.
        let operands = [register(FA0), register(FA0 + 1)];
        assert_eq!(places, operands);
        assert_eq!(
            run.recording().last_write(word(16), END),
            Some(WrittenBy::Step(STORE))
        );
    }
}

#[test]
fn a_flag_comes_from_the_first_instruction_that_raised_it() {
    for xlen in [Xlen::Rv32, Xlen::Rv64] {
        let run = run(xlen);
        let trace = Trace::new(run.recording(), 0..END, Default::default()).unwrap();
        // Under both names: all of it, and only the flags.
        for place in [
            FCSR,
            Location::Control {
                hart: 0,
                index: 0x001,
            },
        ] {
            let by_division = Some(WrittenBy::Step(DIVIDE));
            assert_eq!(run.recording().last_write(place, END), by_division);
            assert_eq!(trace.last_write(place, END), by_division);
            assert_eq!(trace.value(place, END), Some(1));
        }
        // The first load is what there is to save.
        let state = |at| trace.value(MSTATUS, at).unwrap() >> 13 & 3;
        assert_eq!((state(LOAD), state(LOAD + 1)), (1, 3));
        assert_eq!(trace.writes(MSTATUS), [TURN_ON, LOAD]);
    }
}

#[test]
fn another_number_in_the_past_leads_to_another_future() {
    for xlen in [Xlen::Rv32, Xlen::Rv64] {
        let before = run(xlen);
        let mut run = before.fork_at(DIVIDE).unwrap();
        assert_eq!(run.machine().control(0x003), Some(0));
        run.edit(Edit::Register {
            hart: 0,
            index: FA0 + 1,
            value: 2.5f64.to_bits(),
        })
        .unwrap();
        run.run(100);
        assert_eq!(run.machine().registers()[A0 as usize], 4);
        assert_eq!(run.machine().control(0x003), Some(0), "10 / 2.5 is exact");
        let found = compare(before.recording(), run.recording()).unwrap();
        let registers: Vec<_> = found.end.harts[0].registers.iter().map(|r| r.0).collect();
        assert_eq!(registers, [A0 as u8, FA0 + 1, FA0 + 2, FA0 + 3]);
    }
}

#[test]
fn floating_point_is_there_only_if_it_is_asked_for() {
    let machine = |float| {
        let config = Config {
            float,
            ..Config::default()
        };
        Machine::new(config).unwrap()
    };
    let (without, with) = (machine(false), machine(true));
    assert_eq!(without.isa().registers.len(), 32);
    assert_eq!(with.isa().registers.len(), 64);
    assert_eq!(with.isa().registers[usize::from(FA0)], "fa0");
    assert!(with.isa().is_float(FA0) && !with.isa().is_float(A0 as u8));
    assert_eq!(
        (without.control(0x003), with.control(0x003)),
        (None, Some(0))
    );
    let extensions = 1 << 5 | 1 << 3;
    assert_eq!(without.control(0x301).unwrap() & extensions, 0);
    assert_eq!(with.control(0x301).unwrap() & extensions, extensions);
}
