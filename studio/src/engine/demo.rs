//! The built-in example: a sensor monitor (`demo/monitor.c`) whose window
//! overflows into its alarm limit when a frame claims one sample too many.

use rvbranch::{Edit, Program, Trace};

const ELF: &[u8] = include_bytes!("../../demo/monitor.elf");

const LIMIT: u64 = 70;
/// Valid samples, eight sample slots, and a timestamp in milliseconds.
const FRAMES: [[u64; 10]; 12] = [
    [6, 41, 38, 44, 40, 39, 43, 0, 0, 250],
    [8, 45, 52, 47, 71, 49, 44, 50, 46, 500],
    [7, 58, 49, 55, 51, 60, 53, 50, 0, 750],
    [5, 62, 57, 74, 59, 61, 0, 0, 0, 1000],
    [8, 66, 59, 63, 68, 57, 64, 61, 60, 1250],
    [8, 69, 72, 65, 77, 70, 68, 73, 66, 1500],
    [7, 81, 74, 69, 78, 72, 76, 70, 0, 1750],
    [8, 79, 83, 75, 71, 80, 68, 77, 74, 2000],
    [6, 73, 70, 76, 69, 71, 74, 0, 0, 2250],
    [8, 67, 71, 64, 70, 66, 69, 63, 68, 2500],
    [7, 58, 62, 60, 65, 57, 61, 59, 0, 2750],
    [8, 51, 55, 49, 54, 52, 50, 56, 53, 3000],
];
/// The frame whose sample count the fork raises beyond the window's size.
const FORKED: usize = 4;

fn inputs() -> Vec<u64> {
    let valid = FRAMES.iter().flat_map(|f| &f[1..=f[0] as usize]);
    let alarms = valid.filter(|&&sample| sample > LIMIT).count() as u64;
    let mut words = vec![LIMIT];
    words.extend(FRAMES.iter().flatten());
    words.push(alarms);
    words
}

pub fn demo() -> Program {
    let mut program = Program::load("monitor.elf", ELF).expect("the embedded program is valid");
    program.inputs = inputs().into();
    program
}

/// The change that makes a recording of the demo go wrong.
pub fn demo_fork(trace: &Trace) -> (usize, Edit) {
    let count = 1 + FORKED * FRAMES[0].len();
    (trace.inputs()[count], Edit::Input(FRAMES[FORKED][0] + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvbranch::{Location, Outcome, SymbolKind, Via, compare};
    use std::sync::Arc;

    #[test]
    fn demo_symbols_name_code_and_data() {
        let program = demo();
        let symbols = &program.symbols;
        let names: Vec<_> = symbols.functions().map(|s| s.name.as_str()).collect();
        // `halt` is a label inside `_start`, and `$x` marks code for tools.
        assert_eq!(names[..2], ["_start", "main"]);
        assert!(!names.contains(&"halt") && !names.iter().any(|n| n.starts_with('$')));
        let window = symbols.find("window").unwrap();
        assert_eq!((window.kind, window.size), (SymbolKind::Object, 32));
        assert_eq!(symbols.label(window.addr + 32).unwrap(), "limit");
        assert_eq!(symbols.label(window.addr + 8).unwrap(), "window+0x8");
        let main = symbols.find("main").unwrap();
        assert!(program.code[0].contains(&main.addr));
        assert_eq!(symbols.function_at(main.addr + main.size - 1), Some(main));
        assert_eq!(symbols.label(0), None);
    }

    #[test]
    fn demo_goes_wrong_through_the_overflowing_window() {
        let good = Trace::record(Arc::new(demo()));
        assert_eq!(*good.outcome(), Outcome::Exited(0));
        assert!((5_000..20_000).contains(&good.len()));
        assert_eq!(good.inputs().len(), good.program().inputs.len());

        let (pos, edit) = demo_fork(&good);
        let bad = good.fork(pos, edit).unwrap();
        assert_eq!(*bad.outcome(), Outcome::Exited(1));
        assert_eq!(bad.inputs().len(), good.inputs().len());
        let diff = compare(&good, &bad);
        assert_eq!(diff.shared, pos);
        assert!(diff.split.unwrap() > pos + 100);

        // The round that overflows still prints the right result.
        let lines = |t: &Trace| {
            t.output(t.len())
                .lines()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let (good_lines, bad_lines) = (lines(&good), lines(&bad));
        assert_eq!(good_lines[..5], bad_lines[..5]);
        assert_ne!(good_lines[5], bad_lines[5]);

        let limit = Location::Mem {
            addr: bad.program().symbols.find("limit").unwrap().addr,
            size: 4,
        };
        let hops = bad.origin(limit, bad.len());
        let writer = bad.step(hops[0].pos - 1).pc;
        assert_eq!(bad.function_name(writer), "push_sample");
        assert!(matches!(hops.last().unwrap().via, Via::Input { .. }));
        assert_eq!(good.writes(limit).len(), 1);
        assert_eq!(bad.writes(limit).len(), 2);
    }
}
