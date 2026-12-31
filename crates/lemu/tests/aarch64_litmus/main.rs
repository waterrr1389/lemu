//! Runs small programs for one or several cores in every order of their steps, and
//! compares the results with those that are published for them.
//!
//! The programs in `published/` and what they may do (`NAME.litmus.expected`,
//! computed by herd7 from the memory model of the architecture) are taken unchanged
//! from <https://github.com/herd/herdtools7>, commit
//! `e7dcf86ddfb724aa3b4f9463c1e89e36648c9f73`, directory
//! `herd/tests/instructions/AArch64`, with their licence. `README.md` tells how they
//! were chosen: no core can show its accesses to the others in another order. So what
//! is allowed is what sequential consistency allows, and a machine that executes one
//! instruction after the other has to show all of it and nothing else.
//!
//! The other programs of that directory may do more than such a machine shows.
//! `LEMU_LITMUS_AARCH64` names the directory for the test that runs all of them which
//! this parser can read.

mod assembler;

use lemu::{
    Computer, Stop, Turns,
    aarch64::{
        Config, Input, Machine, RAM_BASE,
        inst::{Inst, Op},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

/// Where the variables of a program are, each in a granule of exclusive accesses of
/// its own. The cores have their code before it, with some space between them.
const VARIABLES: u64 = RAM_BASE + 0x1000;
const GRANULE: u64 = 64;
const CODE_SIZE: u64 = 0x200;

/// How often exclusive stores fail in a run although nobody else stored.
const FAILURES: u32 = 3;

struct Variable {
    addr: u64,
    /// Bytes of an element, and how many elements there are.
    size: u8,
    count: u64,
    values: Vec<u64>,
}

#[derive(Default)]
struct Program {
    /// Instructions of each core.
    cores: Vec<Vec<u32>>,
    /// Core and name of a label, and its address.
    labels: BTreeMap<(usize, String), u64>,
    variables: BTreeMap<String, Variable>,
    /// Core and register: bytes that count, and the value at the start.
    registers: BTreeMap<(u8, u8), (u8, u64)>,
}

/// Bytes of a type, which is that of a number or of an address.
fn size_of(name: &str) -> Option<u8> {
    Some(match name {
        "int" | "int32_t" | "uint32_t" => 4,
        "int64_t" | "uint64_t" => 8,
        "int16_t" | "uint16_t" => 2,
        "int8_t" | "uint8_t" => 1,
        "ins_t" => 4,
        _ => return None,
    })
}

/// A value of so many bytes, as a signed one.
fn shortened(value: u64, size: u8) -> u64 {
    let unused = 64 - 8 * u32::from(size);
    ((value << unused) as i64 >> unused) as u64
}

/// The text without comments.
fn uncommented(text: &str) -> String {
    let mut parts = text.split("(*");
    let first = parts.next().unwrap_or_default().to_string();
    let behind = parts.map(|part| part.split_once("*)").map_or("", |part| part.1));
    behind.fold(first, |all, part| all + part)
}

/// Splits what is in braces from what comes behind.
fn block(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some((&text[1..at], &text[at + 1..]));
        }
    }
    None
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `0:X1`, without the value that it has.
fn register(text: &str) -> Option<(u8, u8)> {
    let (core, name) = text.split_once(':')?;
    let (number, _) = assembler::register(name.trim())?;
    Some((core.trim().parse().ok()?, number as u8))
}

impl Program {
    /// `None` if it has something that this parser does not know.
    fn parse(text: &str) -> Option<Self> {
        let text = uncommented(text);
        let (head, rest) = text.split_at(text.find('{')?);
        // Other features of the architecture, or of the model.
        if head.to_ascii_lowercase().contains("variant") {
            return None;
        }
        let (start, rest) = block(rest)?;
        let mut program = Self::default();
        program.read_code(rest)?;
        let start = start.replace(": ", ":");
        for item in start.split(';').map(str::trim).filter(|i| !i.is_empty()) {
            program.read_start(item)?;
        }
        Some(program)
    }

    /// One column for each core, below its name.
    fn read_code(&mut self, text: &str) -> Option<()> {
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        let conditions = ["exists", "~exists", "forall", "locations"];
        let code = lines.take_while(|line| !conditions.iter().any(|name| line.starts_with(name)));
        let mut rows = code.map_while(|line| line.strip_suffix(';'));
        let names: Vec<_> = rows.next()?.split('|').map(str::trim).collect();
        let mut columns = vec![vec![]; names.len()];
        for (core, name) in names.iter().enumerate() {
            (*name == format!("P{core}")).then_some(())?;
        }
        for row in rows {
            for (core, text) in row.split('|').enumerate() {
                let code: &mut Vec<String> = columns.get_mut(core)?;
                let mut text = text.trim();
                if let Some((label, rest)) = text.split_once(':') {
                    let at = code_of(core) + 4 * code.len() as u64;
                    self.labels.insert((core, label.trim().into()), at);
                    text = rest.trim();
                }
                code.extend((!text.is_empty()).then(|| text.to_string()));
            }
        }
        for (core, column) in columns.iter().enumerate() {
            let code = column.iter().enumerate().map(|(at, text)| {
                let here = code_of(core) + 4 * at as u64;
                assembler::instruction(text, &|label| {
                    if let Some(distance) = label.strip_prefix('.') {
                        return assembler::number(distance);
                    }
                    let to = self.labels.get(&(core, label.to_string()))?;
                    Some(to.wrapping_sub(here) as i64)
                })
            });
            let code = code.collect::<Option<Vec<_>>>()?;
            (4 * (code.len() as u64) < CODE_SIZE).then_some(())?;
            self.cores.push(code);
        }
        Some(())
    }

    /// `int x=1`, `0:X1=x`, `int64_t 0:X1` and the like.
    fn read_start(&mut self, item: &str) -> Option<()> {
        let (place, value) = match item.split_once('=') {
            Some((place, value)) => (place.trim(), Some(value.trim())),
            None => (item, None),
        };
        // The type, if there is one, is in front of the name or of a star.
        let at = place.rfind([' ', '*']);
        let (kind, name) = at.map_or(("", place), |at| place.split_at(at + 1));
        let is_pointer = kind.contains('*');
        let kind = kind.replace('*', " ");
        let size = match kind.trim() {
            _ if is_pointer => Some(8),
            "" => None,
            kind => Some(size_of(kind)?),
        };
        let name = name.trim_matches(['[', ' ']);
        if let Some(register) = register(name) {
            let value = value.map_or(Some(0), |value| self.value(value))?;
            // Numbers are of type `int`, and addresses have all bits.
            let is_address = (RAM_BASE..VARIABLES + 0x1000).contains(&value);
            let size = size.unwrap_or(if is_address { 8 } else { 4 });
            self.registers.insert(register, (size, value));
            return Some(());
        }
        let (name, count) = match name.strip_suffix(']').and_then(|name| name.split_once('[')) {
            Some((name, count)) => (name, count.parse().ok()?),
            None => (name.trim_end_matches(']'), 1),
        };
        is_name(name).then_some(())?;
        let values = match value.map(|value| value.trim_start_matches('{').trim_end_matches('}')) {
            Some(values) => {
                let values = values.split(',').map(|value| self.value(value.trim()));
                values.collect::<Option<Vec<_>>>()?
            }
            None => vec![],
        };
        // It may have been named before.
        self.addr(name)?;
        let variable = self.variables.get_mut(name)?;
        (variable.size, variable.count) = (size.unwrap_or(4), count);
        variable.values = values;
        (u64::from(variable.size) * count <= GRANULE).then_some(())
    }

    /// The address of a variable, which exists from then on.
    fn addr(&mut self, name: &str) -> Option<u64> {
        let addr = VARIABLES + GRANULE * self.variables.len() as u64;
        let variable = self.variables.entry(name.into()).or_insert(Variable {
            addr,
            size: 4,
            count: 1,
            values: vec![],
        });
        Some(variable.addr)
    }

    /// A number, an instruction, or the address of a label or variable.
    fn value(&mut self, text: &str) -> Option<u64> {
        if let Some(value) = assembler::number(text) {
            return Some(value as u64);
        }
        if let Some(text) = text.strip_prefix("instr:") {
            let distance = |label: &str| assembler::number(label.strip_prefix('.')?);
            let raw = assembler::instruction(text.trim_matches('"'), &distance)?;
            return Some(raw.into());
        }
        if let Some((core, label)) = text.split_once(':') {
            let core = core.strip_prefix('P')?.parse().ok()?;
            return self.labels.get(&(core, label.into())).copied();
        }
        let name = text.trim_start_matches('&');
        is_name(name).then_some(())?;
        self.addr(name)
    }

    fn machine(&self) -> Machine {
        let mut machine = Machine::new(Config {
            harts: self.cores.len() as u8,
            turns: Turns::default(),
            ram: vec![(RAM_BASE, 0x2000)],
            ..Config::default()
        })
        .unwrap();
        for (core, code) in self.cores.iter().enumerate() {
            let bytes: Vec<_> = code.iter().flat_map(|raw| raw.to_le_bytes()).collect();
            assert!(machine.write(code_of(core), &bytes));
            machine.set_pc_of(core as u8, code_of(core));
        }
        for variable in self.variables.values() {
            for (at, value) in (0..).zip(&variable.values) {
                let addr = variable.addr + at * u64::from(variable.size);
                let bytes = &value.to_le_bytes()[..variable.size.into()];
                assert!(machine.write(addr, bytes));
            }
        }
        for (&(core, register), &(_, value)) in &self.registers {
            machine.set_register_of(core, register, value);
        }
        machine
    }

    /// Goes on in every possible way, and notes the values of `places` at each end.
    /// Returns how many ends there are. Copies go all ways but the last, or the
    /// first if `reversed`: a copy must not differ from the machine itself.
    /// A store fails without a reason no more than `failures` times, since a program
    /// may try until it succeeds.
    fn explore(
        &self,
        mut machine: Machine,
        reversed: bool,
        failures: u32,
        places: &[Place],
        results: &mut Results,
    ) -> u64 {
        // A core may also execute the code of another one.
        let next = |machine: &Machine, core: u8| {
            let at = machine.pc_of(core).checked_sub(RAM_BASE)?;
            let code = self.cores.get((at / CODE_SIZE) as usize)?;
            code.get((at % CODE_SIZE) as usize / 4).copied()
        };
        let mut ways = vec![];
        for core in 0..self.cores.len() as u8 {
            if let Some(raw) = next(&machine, core) {
                ways.push((core, None));
                // An exclusive store may fail at any time.
                if failures > 0
                    && let Some(inst) = Inst::decode(raw)
                    && matches!(inst.op, Op::StoreExclusive { .. })
                {
                    ways.push((core, Some(machine.register_of(core, inst.rn))));
                }
            }
        }
        if reversed {
            ways.reverse();
        }
        let Some(&last) = ways.last() else {
            results.insert(places.iter().map(|place| place.value(&machine)).collect());
            return 1;
        };
        let mut go = |mut machine: Machine, (hart, failing): (u8, Option<u64>)| {
            if let Some(addr) = failing {
                // Somebody else stores what is there.
                let mut byte = [0];
                assert!(machine.read(addr, &mut byte) && machine.write(addr, &byte));
            }
            // A machine with one core takes no turns.
            let sent = machine.send(Input::Turn { hart, steps: 1 });
            assert_eq!(sent, self.cores.len() > 1);
            assert_eq!(machine.hart(), hart);
            assert_eq!(machine.run(1), Stop::Limit);
            let failures = failures - u32::from(failing.is_some());
            self.explore(machine, reversed, failures, places, results)
        };
        let others: u64 = ways[..ways.len() - 1]
            .iter()
            .map(|&way| go(machine.clone(), way))
            .sum();
        machine.freeze();
        others + go(machine, last)
    }

    /// The places that results are about, and the results that are allowed.
    fn published(&mut self, text: &str) -> Option<(Vec<Place>, Results)> {
        let mut lines = text.lines().skip(1);
        let count = lines.next()?.strip_prefix("States ")?;
        let mut names = vec![];
        let mut places = vec![];
        let mut results = Results::new();
        for line in lines.take(count.trim().parse().ok()?) {
            let items = line
                .split_terminator(';')
                .map(|item| item.trim().split_once('='));
            let items = items.collect::<Option<Vec<_>>>()?;
            if names.is_empty() {
                names = items.iter().map(|item| item.0).collect();
                for name in &names {
                    places.extend(self.places(name)?);
                }
            }
            assert!(items.iter().map(|item| item.0).eq(names.iter().copied()));
            let mut values = vec![];
            for (_, value) in items {
                let value = value.trim_start_matches('{').trim_end_matches('}');
                for value in value.split(',') {
                    values.push(self.value(value)?);
                }
            }
            assert_eq!(values.len(), places.len());
            let sizes = places.iter().map(Place::size);
            let values = values.into_iter().zip(sizes);
            results.insert(values.map(|(value, size)| shortened(value, size)).collect());
        }
        // Without a result, the model did not follow the program to its end.
        (!results.is_empty()).then_some((places, results))
    }

    /// `0:X1`, `[x]`, `x[1]`, or `x` for all elements.
    fn places(&self, name: &str) -> Option<Vec<Place>> {
        if let Some((core, register)) = register(name) {
            let known = self.registers.get(&(core, register));
            let size = known.map_or(4, |known| known.0);
            return Some(vec![Place::Register {
                core,
                register,
                size,
            }]);
        }
        let name = name.trim_start_matches('[');
        let (name, index) = name.split_once('[').unwrap_or((name, ""));
        let index = index.trim_end_matches(']').parse().ok();
        let variable = self.variables.get(name.trim_end_matches(']'))?;
        let size = variable.size;
        let element = |index: u64| Place::Memory {
            addr: variable.addr + index * u64::from(size),
            size,
        };
        Some(match index {
            Some(index) => vec![element(index)],
            None => (0..variable.count).map(element).collect(),
        })
    }
}

fn code_of(core: usize) -> u64 {
    RAM_BASE + CODE_SIZE * core as u64
}

#[derive(Debug)]
enum Place {
    Register { core: u8, register: u8, size: u8 },
    Memory { addr: u64, size: u8 },
}

impl Place {
    fn size(&self) -> u8 {
        match *self {
            Self::Register { size, .. } | Self::Memory { size, .. } => size,
        }
    }

    fn value(&self, machine: &Machine) -> u64 {
        let value = match *self {
            Self::Register { core, register, .. } => machine.register_of(core, register),
            Self::Memory { addr, size } => {
                let mut bytes = [0; 8];
                assert!(machine.read(addr, &mut bytes[..size.into()]));
                u64::from_le_bytes(bytes)
            }
        };
        shortened(value, self.size())
    }
}

/// Two cores that call functions of each other, in 2.7 million orders. `L022` and
/// `L023` have the same with fewer steps.
const TOO_LONG: [&str; 1] = ["L024.litmus"];

/// Values of the same places after different runs.
type Results = BTreeSet<Vec<u64>>;

fn read(directory: &Path, name: &str) -> String {
    std::fs::read_to_string(directory.join(name)).unwrap()
}

/// The names of the programs in a directory that have results.
fn names(directory: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(directory).unwrap();
    let files = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = files
        .filter_map(|file| Some(file.strip_suffix(".expected")?.to_string()))
        .collect();
    names.sort();
    names
}

#[test]
fn every_order_of_steps_shows_what_sequential_consistency_allows() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/aarch64_litmus/published");
    let names = names(&directory);
    assert!(!names.is_empty());
    for name in names {
        let mut program = Program::parse(&read(&directory, &name)).expect(&name);
        let expected = read(&directory, &format!("{name}.expected"));
        let (places, allowed) = program.published(&expected).expect(&name);
        for reversed in [false, true] {
            let mut results = Results::new();
            let orders =
                program.explore(program.machine(), reversed, FAILURES, &places, &mut results);
            println!("{name}: {} results of {orders} orders", results.len());
            assert_eq!(results, allowed, "{name}: values of {places:x?}");
        }
    }
}

/// Most programs have one core, and test one kind of instruction. A core alone has one
/// result, unless an exclusive store fails, so that nothing else can be shown there.
#[test]
#[ignore = "needs LEMU_LITMUS_AARCH64, a directory of herdtools7"]
fn no_order_of_steps_shows_what_the_model_forbids() {
    let directory = std::env::var("LEMU_LITMUS_AARCH64");
    let directory = directory.expect("LEMU_LITMUS_AARCH64 names a directory");
    let directory = Path::new(&directory);
    let mut names = names(directory);
    names.retain(|name| !TOO_LONG.contains(&&**name));
    let next = AtomicUsize::new(0);
    let work = || {
        let (mut done, mut unread) = (vec![], vec![]);
        while let Some(name) = names.get(next.fetch_add(1, Relaxed)) {
            let expected = read(directory, &format!("{name}.expected"));
            let known = Program::parse(&read(directory, name)).and_then(|mut program| {
                let (places, allowed) = program.published(&expected)?;
                Some((program, places, allowed))
            });
            let Some((program, places, allowed)) = known else {
                unread.push(name.clone());
                continue;
            };
            let mut results = Results::new();
            program.explore(program.machine(), false, FAILURES, &places, &mut results);
            let forbidden: Vec<_> = results.difference(&allowed).collect();
            assert!(
                forbidden.is_empty(),
                "{name}: {places:x?} are {forbidden:x?}"
            );
            done.push(name.clone());
        }
        (done, unread)
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let parts: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    });
    let (done, unread): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
    let (done, mut unread) = (done.concat(), unread.concat());
    unread.sort();
    println!("{} programs, not read: {unread:?}", done.len());
    assert!(done.len() >= 242, "the parser reads less than it did");
}
