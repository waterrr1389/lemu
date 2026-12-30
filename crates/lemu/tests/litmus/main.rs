//! Runs small programs for several harts in every order of their steps, and
//! compares the results with those that are published for them.
//!
//! The programs in `published/` and what the memory model allows them to do
//! (`herd.logs`, computed by herd7 from the model of the RISC-V manual) are taken
//! unchanged from <https://github.com/litmus-tests/litmus-tests-riscv>, commit
//! `08728edcd99c7e1819d2d4c6789df6d5299ccb69`, with their licence.
//!
//! In those chosen, fences or `.aq` and `.rl` keep all accesses of a hart in
//! order. So what is allowed is what sequential consistency allows, and a machine
//! that executes one instruction after the other has to show all of it and nothing
//! else.
//!
//! The other programs of that repository may do more than such a machine shows.
//! `LEMU_LITMUS` names a checkout of the commit for the test that runs them all.

use lemu::{
    Computer, Stop,
    riscv::{Config, Input, Machine, RAM_BASE, REGISTERS, Xlen},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// Where the variables of a program are. Its harts have code before it.
const VARIABLES: u64 = RAM_BASE + 0x1000;
const CODE_SIZE: u64 = 0x100;

struct Program {
    /// Instructions of each hart.
    harts: Vec<Vec<u32>>,
    /// Hart, register and value at the start.
    registers: Vec<(u8, u8, u64)>,
    variables: Vec<String>,
}

fn register(name: &str) -> u32 {
    let number = name.strip_prefix('x').and_then(|n| n.parse().ok());
    let named = || REGISTERS.iter().position(|&other| other == name);
    let number = number.or_else(|| named().map(|at| at as u32));
    number.unwrap_or_else(|| panic!("no register {name:?}"))
}

/// `labels` has the distance to each label from here, in bytes.
fn instruction(text: &str, labels: &dyn Fn(&str) -> u32) -> u32 {
    let (name, operands) = text.split_once(' ').unwrap_or((text, ""));
    let operands: Vec<_> = operands.split(',').map(str::trim).collect();
    let r = |i: usize| register(operands[i]);
    // Without an offset, or with the offset 0.
    let base = |i: usize| {
        let base = operands[i].trim_start_matches('0');
        register(base.trim_matches(['(', ')'])) << 15
    };
    let immediate = |i: usize, from: u32, function: u32| {
        let value: u32 = operands[i].parse().unwrap();
        assert!(value < 0x800);
        value << 20 | from << 15 | function << 12 | r(0) << 7 | 0x13
    };
    let triple = |function: u32| r(2) << 20 | r(1) << 15 | function << 12 | r(0) << 7 | 0x33;
    let branch = |function: u32| {
        let to = labels(operands[2]);
        assert!(to < 0x800, "only forwards");
        let to = (to >> 5) << 25 | (to & 0x1e) << 7;
        to | r(1) << 20 | r(0) << 15 | function << 12 | 0x63
    };
    // Loads and stores may have an order, too. No encoding is needed for it, as
    // whole instructions are executed in order anyway.
    let mut parts = name.split('.');
    let operation = parts.next().unwrap();
    let atomic = |function: u32, value: u32| {
        let width = match parts.next() {
            Some("w") => 2,
            Some("d") => 3,
            other => panic!("no width {other:?}"),
        };
        let order = parts.map(|part| match part {
            "aq" => 1 << 26,
            "rl" => 1 << 25,
            other => panic!("no order {other:?}"),
        });
        function << 27 | order.sum::<u32>() | value << 20 | width << 12 | r(0) << 7 | 0x2f
    };
    match operation {
        "lr" => atomic(2, 0) | base(1),
        "sc" => atomic(3, r(1)) | base(2),
        "amoadd" => atomic(0, r(1)) | base(2),
        "amoswap" => atomic(1, r(1)) | base(2),
        "amoor" => atomic(8, r(1)) | base(2),
        "lw" => base(1) | 2 << 12 | r(0) << 7 | 0x03,
        "ld" => base(1) | 3 << 12 | r(0) << 7 | 0x03,
        "sd" => r(0) << 20 | base(1) | 3 << 12 | 0x23,
        "sw" => r(0) << 20 | base(1) | 2 << 12 | 0x23,
        "li" => immediate(1, 0, 0),
        "addi" => immediate(2, r(1), 0),
        "ori" => immediate(2, r(1), 6),
        "andi" => immediate(2, r(1), 7),
        "xor" => triple(4),
        "or" => triple(6),
        "add" => triple(0),
        "beq" => branch(0),
        "bne" => branch(1),
        "fence" if name == "fence.i" => 0x0000_100f,
        "fence" if name == "fence.tso" => 0x8330_000f,
        "fence" => {
            let set = |i: usize| {
                let bits = operands[i].chars().map(|c| match c {
                    'r' => 2,
                    'w' => 1,
                    other => panic!("no access {other:?}"),
                });
                bits.sum::<u32>()
            };
            set(0) << 24 | set(1) << 20 | 0x0f
        }
        _ => panic!("no instruction {text:?}"),
    }
}

impl Program {
    fn parse(text: &str) -> Self {
        let (_, rest) = text.split_once("\n{").unwrap();
        let (start, rest) = rest.split_once('}').unwrap();
        let mut program = Self {
            harts: vec![],
            registers: vec![],
            variables: vec![],
        };
        for item in start.split(';').map(str::trim).filter(|i| !i.is_empty()) {
            // Declarations of types matter to C only.
            let Some((place, value)) = item.split_once('=') else {
                continue;
            };
            let (hart, name) = place.trim().split_once(':').unwrap();
            let value = value.trim();
            let value = value.parse().unwrap_or_else(|_| program.variable(value));
            let register = register(name) as u8;
            program
                .registers
                .push((hart.parse().unwrap(), register, value));
        }
        // One column for each hart, below its name.
        let mut rows = rest
            .lines()
            .map(|line| line.trim().strip_suffix(';'))
            .skip_while(Option::is_none)
            .map_while(|row| row);
        let names = rows.next().unwrap();
        let mut columns: Vec<Vec<&str>> = names.split('|').map(|_| vec![]).collect();
        let mut labels = BTreeMap::new();
        for row in rows {
            for (hart, text) in row.split('|').enumerate() {
                let code = &mut columns[hart];
                // Without a comment.
                let mut text = text.split("(*").next().unwrap().trim();
                if let Some((label, rest)) = text.split_once(':') {
                    labels.insert((hart, label), code.len());
                    text = rest.trim();
                }
                code.extend((!text.is_empty()).then_some(text));
            }
        }
        for (hart, column) in columns.into_iter().enumerate() {
            let code = column.into_iter().enumerate().map(|(at, text)| {
                instruction(text, &|label| 4 * (labels[&(hart, label)] - at) as u32)
            });
            program.harts.push(code.collect());
        }
        program
    }

    /// The address of a variable. Neighbours are next to each other.
    fn variable(&mut self, name: &str) -> u64 {
        let found = self.variables.iter().position(|other| other == name);
        let index = found.unwrap_or_else(|| {
            self.variables.push(name.into());
            self.variables.len() - 1
        });
        VARIABLES + 8 * index as u64
    }

    fn machine(&self) -> Machine {
        let mut machine = Machine::new(Config {
            harts: self.harts.len() as u8,
            xlen: Xlen::Rv64,
            ram: vec![(RAM_BASE, 0x2000)],
            ..Config::default()
        })
        .unwrap();
        for (hart, code) in (0..).zip(&self.harts) {
            let start = RAM_BASE + CODE_SIZE * u64::from(hart);
            let bytes: Vec<_> = code.iter().flat_map(|raw| raw.to_le_bytes()).collect();
            assert!(bytes.len() as u64 <= CODE_SIZE);
            assert!(machine.write(start, &bytes));
            machine.set_pc_of(hart, start);
        }
        for &(hart, register, value) in &self.registers {
            machine.set_register_of(hart, register, value);
        }
        machine
    }

    /// The value of a register, such as `0:x5`, or of a variable.
    fn value(&self, machine: &Machine, place: &str) -> u64 {
        if let Some((hart, name)) = place.split_once(':') {
            return machine.register_of(hart.parse().unwrap(), register(name) as u8);
        }
        let index = self.variables.iter().position(|other| other == place);
        let mut bytes = [0; 8];
        assert!(machine.read(VARIABLES + 8 * index.unwrap() as u64, &mut bytes));
        u64::from_le_bytes(bytes)
    }

    /// Goes on in every possible way, and notes the values of `places` at each end.
    /// Returns how many ends there are. Copies go all ways but the last, or the
    /// first if `reversed`: a copy must not differ from the machine itself.
    fn explore(
        &self,
        mut machine: Machine,
        reversed: bool,
        places: &[&str],
        results: &mut Results,
    ) -> u64 {
        let next = |machine: &Machine, hart: usize| {
            let at = machine.pc_of(hart as u8) - RAM_BASE - CODE_SIZE * hart as u64;
            self.harts[hart].get(at as usize / 4).copied()
        };
        let mut ways = vec![];
        for hart in 0..self.harts.len() {
            if let Some(raw) = next(&machine, hart) {
                ways.push((hart as u8, false));
                // A store-conditional may fail at any time.
                if raw & 0xf800_007f == 0x1800_002f {
                    ways.push((hart as u8, true));
                }
            }
        }
        if reversed {
            ways.reverse();
        }
        let Some(&last) = ways.last() else {
            let values = places.iter().map(|place| self.value(&machine, place));
            results.insert(values.collect());
            return 1;
        };
        let mut go = |mut machine: Machine, (hart, fail): (u8, bool)| {
            // A machine with one hart takes no turns.
            let sent = machine.send(Input::Turn { hart, steps: 1 });
            assert_eq!(sent, self.harts.len() > 1);
            assert_eq!(machine.hart(), hart);
            if fail {
                machine.cancel_reservation();
            }
            assert_eq!(machine.run(1), Stop::Limit);
            self.explore(machine, reversed, places, results)
        };
        let others: u64 = ways[..ways.len() - 1]
            .iter()
            .map(|&way| go(machine.clone(), way))
            .sum();
        machine.freeze();
        others + go(machine, last)
    }
}

/// Values of the same places after different runs.
type Results = BTreeSet<Vec<u64>>;

/// A program's name, the places that it is about, and the values allowed there.
fn published(log: &str) -> (&str, Vec<&str>, Results) {
    let mut lines = log.lines();
    let name = lines.next().unwrap().split(' ').nth(1).unwrap();
    let count = lines.next().unwrap().strip_prefix("States ").unwrap();
    let mut places = vec![];
    let mut results = Results::new();
    for line in lines.take(count.parse().unwrap()) {
        let items = line
            .split_terminator(';')
            .map(|item| item.trim().split_once('='));
        let (names, values): (Vec<_>, Vec<_>) = items.map(Option::unwrap).unzip();
        assert!(places.is_empty() || places == names);
        places = names;
        results.insert(values.iter().map(|value| value.parse().unwrap()).collect());
    }
    (name, places, results)
}

#[test]
fn every_order_of_steps_shows_what_sequential_consistency_allows() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/litmus/published");
    let read = |name: &str| std::fs::read_to_string(directory.join(name)).unwrap();
    let logs = read("herd.logs");
    for log in logs.split_terminator("\n\n") {
        let (name, places, allowed) = published(log);
        let program = Program::parse(&read(&format!("{name}.litmus")));
        for reversed in [false, true] {
            let mut results = Results::new();
            let orders = program.explore(program.machine(), reversed, &places, &mut results);
            println!("{name}: {} results of {orders} orders", results.len());
            assert_eq!(results, allowed, "{name}: values of {places:?}");
        }
    }
}

/// How many programs have results.
const PUBLISHED: usize = 6874;
/// Those that are left out.
const SKIPPED: [&str; 19] = [
    // The published results are only those that pass a filter.
    "Andy27+FILTER",
    "ISA03+SB01",
    "ISA03+SB02",
    "ISA03+SIMPLE",
    "ISA03+SIMPLE+BIS",
    "ISA11+BIS",
    "SWAP-LR-SC",
    // Memory has values at the start, which this test does not read.
    "C-Will01-Bad",
    "C-Will02",
    "C-Will02+HEAD",
    "ISA-LB-DEP-ADDR-SUCCESS",
    "ISA-LB-DEP-ADDR3-SUCCESS",
    "ISA-MP-DEP-ADDR-LR-FAIL",
    "ISA-S-DEP-ADDR-SUCCESS",
    "ISA16",
    "ISA18",
    // The results are not those of the program as it is there: its branch does not
    // jump over the store.
    "PPOCA",
    // There are results, but no program.
    "SB+poscscs",
    // Has 30 million orders, more than all others together.
    "Release-ordering",
];

/// Has the name of another program, whose results are the published ones.
const NAMESAKE: &str = "SF_THESIS/HAND/CoWR.litmus";

/// The programs by name. Several can have one name and, for example, differ in the
/// size of their accesses.
fn find(directory: &Path, files: &mut BTreeMap<String, Vec<PathBuf>>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            find(&path, files);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "litmus")
        {
            let text = std::fs::read_to_string(&path).unwrap();
            // The first line is the architecture and the name.
            let name = text.lines().next().unwrap().split_whitespace().nth(1);
            files.entry(name.unwrap().into()).or_default().push(path);
        }
    }
}

/// Runs 6855 programs in 10 million orders. Most have no fences, or not enough to
/// keep everything in order, so a machine may show less than what is allowed.
#[test]
#[ignore = "needs LEMU_LITMUS, a checkout of litmus-tests-riscv"]
fn no_order_of_steps_shows_what_the_manual_forbids() {
    let directory = std::env::var("LEMU_LITMUS").expect("LEMU_LITMUS names a directory");
    let directory = Path::new(&directory);
    let mut files = BTreeMap::new();
    find(&directory.join("tests"), &mut files);
    let logs = std::fs::read_to_string(directory.join("model-results/herd.logs")).unwrap();
    let logs: Vec<_> = logs
        .split("\n\n")
        .filter(|log| log.starts_with("Test "))
        .collect();
    assert_eq!(logs.len(), PUBLISHED, "this is another commit");
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = (0, 0);
        while let Some(log) = logs.get(next.fetch_add(1, Relaxed)) {
            let name = log.split(' ').nth(1).unwrap();
            if SKIPPED.contains(&name) {
                continue;
            }
            let (name, places, allowed) = published(log);
            for path in files[name].iter().filter(|path| !path.ends_with(NAMESAKE)) {
                let program = Program::parse(&std::fs::read_to_string(path).unwrap());
                let mut results = Results::new();
                let orders = program.explore(program.machine(), false, &places, &mut results);
                let forbidden: Vec<_> = results.difference(&allowed).collect();
                assert!(
                    forbidden.is_empty(),
                    "{}: {places:?} are {forbidden:?}",
                    path.display()
                );
                done.1 += orders;
            }
            done.0 += 1;
        }
        done
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let (programs, orders) = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let done = threads.into_iter().map(|thread| thread.join().unwrap());
        done.fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1))
    });
    println!("{programs} programs, {orders} orders");
    assert_eq!(programs, PUBLISHED - SKIPPED.len());
}
