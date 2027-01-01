//! A session with a machine for AArch64.

use super::*;
use lemu::{Inspect, aarch64::Machine};

type Session = super::Session<Machine>;

const CALLS: &[u8] = include_bytes!("../../../lemu/tests/aarch64-programs/calls.elf");
const PRINTED: &str = include_str!("../../../lemu/tests/aarch64-programs/calls.txt");
const EXCEPTIONS: &[u8] = include_bytes!("../../../lemu/tests/aarch64-programs/exceptions.elf");
const FOREVER: u64 = u64::MAX;
const X0: Location = Location::Register { hart: 0, index: 0 };

/// The answer to the present question, found in small parts.
fn answer(session: &mut Session) -> String {
    loop {
        if let Some(answer) = session.search(100) {
            return answer;
        }
    }
}

fn last_write(session: &mut Session, place: Place) -> String {
    session.ask_write(place);
    answer(session)
}

fn output(session: &Session) -> String {
    String::from_utf8_lossy(session.output(0)).into_owned()
}

/// What follows `"name":` in an answer, up to the next member or the end.
fn member<'a>(json: &'a str, name: &str) -> &'a str {
    let (_, rest) = json.split_once(&format!("\"{name}\":")).expect(json);
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].trim_matches('"')
}

fn number(json: &str, name: &str) -> u64 {
    member(json, name).parse().expect(json)
}

/// The program, stopped at the third call of `add`, which gets the square of
/// three: 10, where 9 is right.
fn at_the_wrong_sum() -> Session {
    let mut session = Session::open("calls.elf", CALLS, "", None).unwrap();
    assert!(!session.advance(1 << 20, FOREVER));
    assert!(
        session.state().contains("exit code 31"),
        "{}",
        session.state()
    );
    assert_eq!(output(&session), PRINTED);
    let end = session.position();

    session.go(0);
    assert_eq!((session.position(), output(&session)), (0, String::new()));
    let add = session.find("add").unwrap();
    session.toggle_breakpoint(add);
    let mut calls = vec![];
    while !session.advance(1 << 20, FOREVER) && session.position() < end {
        assert!(session.state().contains("breakpoint"));
        assert_eq!(session.machine().pc(), add);
        calls.push((session.position(), session.machine().register(0)));
    }
    let given: Vec<u64> = calls.iter().map(|call| call.1).collect();
    assert_eq!(given, [1, 4, 10, 16]);
    assert_eq!(session.position(), end);
    assert!(session.state().contains("exit code 31"));
    session.toggle_breakpoint(add);
    session.go(calls[2].0);
    session
}

#[test]
fn a_wrong_argument_of_a_system_call_is_followed_and_corrected() {
    let mut session = at_the_wrong_sum();
    let call = session.position();
    let state = session.state();
    assert!(
        state.contains(r#""isa":"AArch64","board":"virt""#),
        "{state}"
    );
    assert!(
        state.contains(r#""place":"add","#) && state.contains(r#""zero":null,"sp":31,"#),
        "{state}"
    );

    // The handler loaded it from where the entry of the exception had left it,
    // and the process had computed it.
    let load = last_write(&mut session, Place::Machine(X0));
    assert!(load.contains(r#""kind":"step""#), "{load}");
    assert!(load.contains(r#""place":"handle_exception+0x"#), "{load}");
    assert!(load.contains(r#""text":"ldr x0, [x0]""#), "{load}");
    let kept = u64::from_str_radix(member(&load, "addr"), 16).expect(&load);
    session.go(number(&load, "position"));
    let word = Location::Memory {
        addr: kept,
        size: 4,
    };
    let store = last_write(&mut session, Place::Machine(word));
    assert!(store.contains(r#""text":"stp x0, x1, [sp]""#), "{store}");
    assert!(store.contains(r#""source":{"register":0}"#), "{store}");
    assert!(store.contains(r#""place":"entry+0x"#), "{store}");
    session.go(number(&store, "position"));
    let made = last_write(&mut session, Place::Machine(X0));
    assert!(made.contains(r#""place":"square+0x"#), "{made}");
    assert!(made.contains(r#""text":"cinc x0, x8, eq""#), "{made}");
    assert!(made.contains(r#""source":null"#), "{made}");
    assert!(number(&made, "position") < number(&store, "position"));

    // The instruction that calls, in its parts.
    session.go(call - 1);
    let pc = session.machine().pc();
    let line = session.listing(pc, 0, 1);
    assert!(line.contains(r#""name":"bl","operands":"add","#), "{line}");

    session.go(call);
    session.ask_calls();
    let calls = answer(&mut session);
    let calls: Vec<_> = calls.split("},{").collect();
    let named: Vec<_> = calls.iter().map(|call| member(call, "name")).collect();
    assert_eq!(
        named,
        ["add", "handle_exception", "entry", "vectors", "process"]
    );
    let traps: Vec<_> = calls.iter().map(|call| member(call, "trap")).collect();
    assert_eq!(traps, ["false", "false", "false", "true", "false"]);

    // With the right sum from there on.
    let edit = Edit::Register {
        hart: 0,
        index: 0,
        value: 9,
    };
    session.edit(edit).unwrap();
    assert!(!session.advance(1 << 20, FOREVER));
    assert!(
        session.state().contains("exit code 30"),
        "{}",
        session.state()
    );
    assert_eq!(output(&session), "1 5 14 30\n");
    let changed = last_write(&mut session, Place::Machine(X0));
    session.go(call);
    assert!(last_write(&mut session, Place::Machine(X0)).contains(r#""kind":"edit""#));
    assert!(session.state().contains(r#""other":true"#));
    let second = session.state();

    assert!(session.swap_future());
    assert_eq!(output(&session), PRINTED);
    session.go(call);
    assert_eq!(session.machine().register(0), 10);
    assert_eq!(last_write(&mut session, Place::Machine(X0)), load);
    assert!(session.swap_future());
    session.go(call);
    assert_eq!(session.state(), second);
    assert_ne!(changed, load);
}

#[test]
fn a_saved_session_opens_where_it_was() {
    let session = at_the_wrong_sum();
    let mut opening = Session::open_saved(&session.save()).unwrap();
    assert!(opening.left() > 0);
    while !opening.run(100).unwrap() {}
    let opened = opening.finish().unwrap();
    assert_eq!(opened.state(), session.state());
    assert_eq!(opened.listing(opened.machine().pc(), 2, 8), {
        session.listing(session.machine().pc(), 2, 8)
    });
    // It is not one of the other instruction set.
    let other = super::Session::<lemu::riscv::Machine>::open_saved(&session.save());
    assert!(other.err().unwrap().contains("aarch64"));
}

#[test]
fn a_saved_machine_with_several_harts_is_refused() {
    let session = Session::open("calls.elf", CALLS, "", None).unwrap();
    let source = Source {
        harts: 2,
        ..session.source.clone()
    };
    let run = Execution::new(source.machine::<Machine>().unwrap().1);
    let saved = Saved::new(source, &run, 0).to_bytes();
    let refused = Session::open_saved(&saved).err().unwrap();
    assert!(refused.contains("several harts"), "{refused}");
}

#[test]
fn nothing_failed_in_a_program_that_only_calls_its_system() {
    let mut session = Session::open("calls.elf", CALLS, "", None).unwrap();
    assert!(!session.advance(1 << 20, FOREVER));
    session.ask_failure();
    assert_eq!(answer(&mut session), "null");
}

#[test]
fn the_last_failure_is_found_with_the_register_that_held_its_address() {
    let mut session = Session::open("exceptions.elf", EXCEPTIONS, "", None).unwrap();
    assert!(!session.advance(1 << 20, FOREVER));
    assert!(session.state().contains(r#""kind":"end""#));
    let end = session.position();
    session.ask_failure();
    let failure = answer(&mut session);
    assert_eq!(member(&failure, "register"), "20", "{failure}");
    assert_eq!(session.registers().split(',').nth(20), Some("\"x20\""));

    // The round at EL0: a load from an address that is not aligned.
    let position = number(&failure, "position");
    session.go(position);
    let machine = session.machine();
    assert_eq!(machine.level_of(0), 0);
    let line = session.listing(machine.pc(), 0, 1);
    assert!(
        line.contains(r#""name":"ldar","operands":"w0, [x20]","#),
        "{line}"
    );
    let step = Step::take(&mut machine.clone()).unwrap();
    let trap = step.trap.unwrap();
    assert_eq!((trap.interrupt, trap.cause), (false, 0x9200_0021));
    assert_eq!(machine.register(20) & 3, 1);

    // Only the call that ends the program follows it.
    let recording = session.recording();
    let later = (position + 1..end).filter_map(|at| {
        let step = Step::take(&mut recording.at(at)?).ok()?;
        step.trap.map(|trap| trap.cause)
    });
    assert_eq!(later.collect::<Vec<_>>(), [0x5600_ffff]);
}

/// Asks for the cause of the failure of a program whose first instruction is a load from
/// `x3`, which has no address.
fn failure_of_a_load(raw: u32) -> String {
    let mut session = Session::open("calls.elf", CALLS, "", None).unwrap();
    let start = session.machine().pc();
    let (vectors, handler) = (0x4000_0000, 0x4000_0200);
    session.set_word(start, raw).unwrap();
    session.set_word(handler, 0x1400_0000).unwrap(); // b handler
    session
        .edit(Edit::Register {
            hart: 0,
            index: 3,
            value: 1 << 39,
        })
        .unwrap();
    // VBAR_EL1, and FPEN in CPACR_EL1.
    for (index, value) in [(0xc600, vectors), (0xc082, 3 << 20)] {
        let edit = Edit::Control {
            hart: 0,
            index,
            value,
        };
        session.edit(edit).unwrap();
    }
    session.advance(2, FOREVER);
    assert_eq!(session.machine().pc(), handler);
    session.ask_failure();
    answer(&mut session)
}

#[test]
fn a_load_of_a_vector_register_that_failed_names_its_base() {
    let failure = failure_of_a_load(0x3dc0_0060); // ldr q0, [x3]
    assert_eq!(failure, r#"{"position":0,"source":{"register":3}}"#);
}

#[test]
fn a_load_of_a_structure_that_failed_names_its_base() {
    let failure = failure_of_a_load(0x4c40_7c60); // ld1 {v0.2d}, [x3]
    assert_eq!(failure, r#"{"position":0,"source":{"register":3}}"#);
}
