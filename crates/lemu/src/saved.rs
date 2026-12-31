//! An execution as bytes, to be kept in a file or sent to somebody.
//!
//! Because a machine is deterministic, the program and what arrived from
//! outside are enough. Whoever opens them executes everything again and has
//! the whole past, not only its last state.
//!
//! The format begins with `LEMU` and a version. After that, numbers are
//! LEB128 (seven bits per byte, the low ones first) and texts and byte strings
//! have their length in front:
//!
//! ```text
//! instruction set  name  file  board  rv64 (0 or 1; 0 if not RISC-V)
//! memory (0: the board's)
//! disk (0: none, 1: its contents follow)
//! initrd (0: none, 1: its contents follow)
//! arguments (0: none, 1: the text follows)
//! number of harts  turns
//! number of events, then for each:
//!     steps since the event before, kind, and depending on the kind:
//!     0 answer: value       1 serial: byte       2 key down: code
//!     3 key up: code        4 interrupt: hart, cause
//!     5 register: hart, number, value
//!     6 control register: hart, number, value
//!     7 pc: hart, value             8 memory: address, bytes
//!     9 bus error: 0        10 turn: hart, steps
//!     11 turns from now on: turns
//! end  position
//! number of inputs that had not arrived yet, then each like an event;
//!     answers kept until a read asks for them are at 2^64 - 1
//! digest (8 bytes, little-endian)
//! ```
//!
//! The instruction set is `riscv` or `aarch64`. A file that names another one is
//! refused. What the number of an interrupt means is up to the instruction set;
//! the rest is the same for both. Turns are their mean, then 0 if all are as
//! long, or 1 and the seed.
//!
//! Version 1 has no inputs that had not arrived, version 2 no disk, and version 3
//! no harts: there is one, no event names it, and nothing is said about turns.
//! Version 4 has no instruction set: it is `riscv`. Version 5 has no initrd and no
//! arguments.

use crate::{
    Boot, Edit, Event, Execution, Inspect, Program, Repeat, Turns, aarch64,
    riscv::{self, Board, Config, Xlen},
};

const MAGIC: &[u8] = b"LEMU";
const VERSION: u64 = 6;
/// The instruction sets of the machines that can be saved.
const INSTRUCTION_SETS: [&str; 2] = [
    riscv::Machine::INSTRUCTION_SET,
    aarch64::Machine::INSTRUCTION_SET,
];
/// The most RAM a machine is given. Even untouched memory costs a little.
const MEMORY_LIMIT: u64 = 64 << 30;

/// What a machine is made from: a program file and the board it runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Name of the program file.
    pub name: String,
    /// Its contents.
    pub file: Vec<u8>,
    /// Name of a board for the program's instruction set, such as a [`Board`].
    pub board: String,
    /// Whether a flat image is a 64-bit program. ELF files tell. Only for
    /// RISC-V.
    pub rv64: bool,
    /// Bytes of RAM, if not as many as the board has.
    pub memory: Option<u64>,
    /// What the disk contains at the start, for a board that has a place for
    /// one.
    pub disk: Option<Vec<u8>>,
    /// The RAM disk that a kernel finds in memory. Only for AArch64, as
    /// [`initrd`](aarch64::Config::initrd) of its machine.
    pub initrd: Option<Vec<u8>>,
    /// The command line of a kernel. Only for AArch64, as
    /// [`arguments`](aarch64::Config::arguments) of its machine.
    pub arguments: Option<String>,
    /// How many harts the machine has.
    pub harts: u8,
    /// How they take turns at the start.
    pub turns: Turns,
}

impl Source {
    /// The program, and a new machine about to execute it. The caller chooses
    /// the kind of machine, by the [instruction set](Program::instruction_set)
    /// of the program.
    pub fn machine<C: Boot>(&self) -> Result<(Program, C), String> {
        let program = Program::load(&self.name, &self.file)?;
        let machine = C::boot(&program, self)?;
        Ok((program, machine))
    }

    /// The program, and what the RISC-V machine for it is made of.
    pub fn config(&self) -> Result<(Program, Config), String> {
        let program = Program::load(&self.name, &self.file)?;
        let config = self.config_for(&program)?;
        Ok((program, config))
    }

    /// What the RISC-V machine for the program is made of.
    pub(crate) fn config_for(&self, program: &Program) -> Result<Config, String> {
        let board = Board::find(&self.board)
            .ok_or_else(|| format!("there is no board called {}", self.board))?;
        let mut config = Config {
            harts: self.harts,
            turns: self.turns,
            ..program.adapt(board.config())
        };
        if self.rv64 {
            config.xlen = Xlen::Rv64;
        }
        if let Some(memory) = self.checked_memory()? {
            config.ram[0].1 = memory;
        }
        if let Some(disk) = &self.disk
            && !config.insert_disk(disk)
        {
            return Err(format!("the board {} has no place for a disk", self.board));
        }
        if self.initrd.is_some() {
            return Err(format!("the board {} takes no RAM disk", self.board));
        }
        if self.arguments.is_some() {
            return Err(format!("the board {} takes no command line", self.board));
        }
        Ok(config)
    }

    /// The memory, unless it is too much.
    pub(crate) fn checked_memory(&self) -> Result<Option<u64>, String> {
        match self.memory {
            Some(memory) if memory > MEMORY_LIMIT => {
                Err(format!("{memory} bytes of RAM are too many"))
            }
            memory => Ok(memory),
        }
    }
}

/// An [input](crate::Computer::Input) in a saved execution, whatever kind of
/// machine it is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SavedInput {
    /// The value for a load that waits.
    Answer(u64),
    /// An error in place of an answer.
    BusError,
    /// A character for the serial line.
    Serial(u8),
    /// A key pressed or released.
    Key {
        /// Which key.
        code: u8,
        /// Whether it was pressed.
        down: bool,
    },
    /// An interrupt.
    Interrupt {
        /// The hart that it is for.
        hart: u8,
        /// Which one, by the instruction set.
        number: u8,
    },
    /// The turn for a hart.
    Turn {
        /// Which hart.
        hart: u8,
        /// How many steps it makes.
        steps: u64,
    },
    /// Another way to take turns.
    Turns(Turns),
}

/// An execution and a position in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    /// What the machine was made from.
    pub source: Source,
    instruction_set: &'static str,
    /// What happened to the machine, by position.
    pub events: Vec<(u64, Event<SavedInput>)>,
    /// How far it ran.
    pub end: u64,
    /// The instant that somebody wanted to show.
    pub position: u64,
    /// What will arrive when it runs on from there, as in
    /// [`Execution::scheduled`].
    pub scheduled: Vec<(u64, SavedInput)>,
    /// Follows from the state at the end, to find out if another version
    /// executes the program differently.
    digest: u64,
}

impl Saved {
    /// `execution` must have started with a new machine of `source`.
    pub fn new<C: Boot + Inspect>(source: Source, execution: &Execution<C>, position: u64) -> Self {
        let events = execution.recording().events().iter().cloned();
        let scheduled = execution.scheduled().cloned();
        Self {
            source,
            instruction_set: C::INSTRUCTION_SET,
            events: events
                .map(|(at, event)| match event {
                    Event::Input(input) => (at, Event::Input(input.into())),
                    Event::Edit(edit) => (at, Event::Edit(edit)),
                })
                .collect(),
            end: execution.position(),
            position,
            scheduled: scheduled.map(|(at, input)| (at, input.into())).collect(),
            digest: digest(execution),
        }
    }

    /// Executes everything again, which takes as long as it did the first
    /// time. More than `limit` steps are refused, and a kind of machine that is
    /// not for the [instruction set](Program::instruction_set) of the program.
    pub fn open<C: Boot + Inspect>(&self, limit: u64) -> Result<(Program, Execution<C>), String> {
        let mut opening = self.opening(limit)?;
        while !opening.run(u64::MAX)? {}
        opening.finish()
    }

    /// Prepares to do what [`open`](Self::open) does in parts.
    pub fn opening<C: Boot + Inspect>(&self, limit: u64) -> Result<Opening<C>, String> {
        let (saved, made) = (self.instruction_set, C::INSTRUCTION_SET);
        if saved != made {
            return Err(format!("the execution is one of {saved}, not of {made}"));
        }
        if self.end > limit {
            return Err(format!(
                "the execution has {} steps, more than the {limit} allowed",
                self.end
            ));
        }
        let input = |saved: SavedInput| {
            let input = C::Input::try_from(saved);
            input.map_err(|_| format!("this machine cannot take {saved:?}"))
        };
        let events = self.events.iter().map(|(at, event)| {
            let event = match event {
                Event::Input(saved) => Event::Input(input(*saved)?),
                Event::Edit(edit) => Event::Edit(edit.clone()),
            };
            Ok((*at, event))
        });
        let events = events.collect::<Result<Vec<_>, String>>()?;
        let scheduled = self
            .scheduled
            .iter()
            .map(|&(at, saved)| Ok((at, input(saved)?)));
        let scheduled = scheduled.collect::<Result<_, String>>()?;
        let (program, machine) = self.source.machine()?;
        Ok(Opening {
            program,
            repeat: Repeat::new(machine, events, self.end),
            scheduled,
            digest: self.digest,
        })
    }

    /// The contents of a file, for [`from_bytes`](Self::from_bytes). They include
    /// the program.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Writer(MAGIC.to_vec());
        out.number(VERSION);
        out.bytes(self.instruction_set.as_bytes());
        out.bytes(self.source.name.as_bytes());
        out.bytes(&self.source.file);
        out.bytes(self.source.board.as_bytes());
        out.number(self.source.rv64.into());
        out.number(self.source.memory.unwrap_or(0));
        out.number(self.source.disk.is_some().into());
        if let Some(disk) = &self.source.disk {
            out.bytes(disk);
        }
        out.number(self.source.initrd.is_some().into());
        if let Some(initrd) = &self.source.initrd {
            out.bytes(initrd);
        }
        out.number(self.source.arguments.is_some().into());
        if let Some(arguments) = &self.source.arguments {
            out.bytes(arguments.as_bytes());
        }
        out.number(self.source.harts.into());
        out.turns(self.source.turns);
        out.events(&self.events);
        out.number(self.end);
        out.number(self.position);
        let scheduled = self.scheduled.iter().cloned();
        let scheduled: Vec<_> = scheduled.map(|(at, i)| (at, Event::Input(i))).collect();
        out.events(&scheduled);
        out.0.extend(self.digest.to_le_bytes());
        out.0
    }

    /// Whether a file is a saved execution, perhaps a damaged one or in a newer
    /// format.
    pub fn is_saved(file: &[u8]) -> bool {
        file.starts_with(MAGIC)
    }

    /// Reads what [`to_bytes`](Self::to_bytes) wrote. The bytes may come from
    /// anybody.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let rest = bytes
            .strip_prefix(MAGIC)
            .ok_or("this is not a saved execution")?;
        let mut from = Reader { rest, version: 0 };
        let version = from.number().ok_or(DAMAGED)?;
        if version > VERSION {
            return Err(format!("format {version} is newer than this version"));
        }
        from.version = version;
        let instruction_set = if version >= 5 {
            let name = from.text().ok_or(DAMAGED)?;
            let known = INSTRUCTION_SETS.into_iter().find(|known| *known == name);
            known.ok_or_else(|| format!("this version runs no instruction set called {name}"))?
        } else {
            riscv::Machine::INSTRUCTION_SET
        };
        from.saved(instruction_set).ok_or_else(|| DAMAGED.into())
    }
}

const DAMAGED: &str = "the saved execution is damaged or incomplete";

/// A saved execution that is being opened in parts. [`Saved::opening`] makes
/// one.
pub struct Opening<C: Boot> {
    program: Program,
    repeat: Repeat<C>,
    scheduled: Vec<(u64, C::Input)>,
    digest: u64,
}

impl<C: Boot + Inspect> Opening<C> {
    /// Executes at most `steps` steps. True once all of them are done.
    pub fn run(&mut self, steps: u64) -> Result<bool, String> {
        self.repeat.run(steps)
    }

    /// How many steps are left.
    pub fn left(&self) -> u64 {
        self.repeat.left()
    }

    /// The program and its execution. An error if that is not what was saved,
    /// or not all of it was executed.
    pub fn finish(self) -> Result<(Program, Execution<C>), String> {
        let mut execution = self.repeat.finish();
        if digest(&execution) != self.digest {
            return Err(
                "this version executes the program differently from the one that saved it".into(),
            );
        }
        for (position, input) in self.scheduled {
            if !execution.schedule(position, input.clone()) {
                return Err(format!("this machine cannot take {input:?}"));
            }
        }
        Ok((self.program, execution))
    }
}

/// FNV-1a over what a difference in execution would soon show up in. For a machine
/// with one hart it is as in all versions of the format.
fn digest<C: Inspect>(execution: &Execution<C>) -> u64 {
    let machine = execution.machine();
    let recording = execution.recording();
    let numbers = [
        machine.position(),
        machine.time(),
        machine.pc_of(0),
        recording.printed(),
    ];
    let registers = |hart| {
        let all = 0..machine.isa().registers.len() as u8;
        all.map(move |r| machine.register_of(hart, r))
    };
    let others = (1..machine.harts())
        .flat_map(|hart| std::iter::once(machine.pc_of(hart)).chain(registers(hart)));
    let numbers = numbers.into_iter().chain(registers(0)).chain(others);
    let output = recording.output_tail();
    let bytes = numbers.flat_map(|n| n.to_le_bytes());
    bytes
        .chain(output.iter().copied())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        })
}

struct Writer(Vec<u8>);

impl Writer {
    fn number(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.number(bytes.len() as u64);
        self.0.extend(bytes);
    }

    fn events(&mut self, events: &[(u64, Event<SavedInput>)]) {
        self.number(events.len() as u64);
        let mut last = 0;
        for (position, event) in events {
            self.number(position - last);
            last = *position;
            self.event(event);
        }
    }

    fn turns(&mut self, turns: Turns) {
        self.number(turns.mean.into());
        self.number(turns.seed.is_some().into());
        if let Some(seed) = turns.seed {
            self.number(seed);
        }
    }

    fn event(&mut self, event: &Event<SavedInput>) {
        let mut put = |kind, numbers: &[u64]| {
            self.0.push(kind);
            numbers.iter().for_each(|&number| self.number(number));
        };
        match *event {
            Event::Input(SavedInput::Answer(value)) => put(0, &[value]),
            Event::Input(SavedInput::Serial(byte)) => put(1, &[byte.into()]),
            Event::Input(SavedInput::Key { code, down }) => {
                put(if down { 2 } else { 3 }, &[code.into()])
            }
            Event::Input(SavedInput::Interrupt { hart, number }) => {
                put(4, &[hart.into(), number.into()])
            }
            Event::Input(SavedInput::BusError) => put(9, &[0]),
            Event::Input(SavedInput::Turn { hart, steps }) => put(10, &[hart.into(), steps]),
            Event::Input(SavedInput::Turns(turns)) => {
                put(11, &[]);
                self.turns(turns);
            }
            Event::Edit(Edit::Register { hart, index, value }) => {
                put(5, &[hart.into(), index.into(), value]);
            }
            Event::Edit(Edit::Control { hart, index, value }) => {
                put(6, &[hart.into(), index.into(), value]);
            }
            Event::Edit(Edit::Pc { hart, value }) => put(7, &[hart.into(), value]),
            Event::Edit(Edit::Memory { addr, ref bytes }) => {
                put(8, &[addr]);
                self.bytes(bytes);
            }
        }
    }
}

/// Every method gives `None` at the end of the bytes or if they make no sense.
struct Reader<'a> {
    rest: &'a [u8],
    version: u64,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: u64) -> Option<&'a [u8]> {
        let (taken, rest) = self.rest.split_at_checked(usize::try_from(count).ok()?)?;
        self.rest = rest;
        Some(taken)
    }

    fn number(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            let bits = u64::from(byte & 0x7f);
            if bits << shift >> shift != bits {
                return None;
            }
            value |= bits << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    fn small<T: TryFrom<u64>>(&mut self) -> Option<T> {
        self.number()?.try_into().ok()
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let count = self.number()?;
        self.take(count)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.into()).ok()
    }

    fn events(&mut self) -> Option<Vec<(u64, Event<SavedInput>)>> {
        let mut events = vec![];
        let mut position = 0u64;
        for _ in 0..self.number()? {
            position = position.checked_add(self.number()?)?;
            events.push((position, self.event()?));
        }
        Some(events)
    }

    /// The hart that an event is about.
    fn hart(&mut self) -> Option<u8> {
        if self.version >= 4 {
            self.small()
        } else {
            Some(0)
        }
    }

    fn turns(&mut self) -> Option<Turns> {
        Some(Turns {
            mean: self.small()?,
            seed: match self.number()? {
                0 => None,
                1 => Some(self.number()?),
                _ => return None,
            },
        })
    }

    fn event(&mut self) -> Option<Event<SavedInput>> {
        let input = match self.take(1)?[0] {
            0 => SavedInput::Answer(self.number()?),
            1 => SavedInput::Serial(self.small()?),
            kind @ (2 | 3) => SavedInput::Key {
                code: self.small()?,
                down: kind == 2,
            },
            4 => SavedInput::Interrupt {
                hart: self.hart()?,
                number: self.small()?,
            },
            9 => match self.number()? {
                0 => SavedInput::BusError,
                _ => return None,
            },
            10 if self.version >= 4 => SavedInput::Turn {
                hart: self.small()?,
                steps: self.number()?,
            },
            11 if self.version >= 4 => SavedInput::Turns(self.turns()?),
            kind => {
                return Some(Event::Edit(match kind {
                    5 => Edit::Register {
                        hart: self.hart()?,
                        index: self.small()?,
                        value: self.number()?,
                    },
                    6 => Edit::Control {
                        hart: self.hart()?,
                        index: self.small()?,
                        value: self.number()?,
                    },
                    7 => Edit::Pc {
                        hart: self.hart()?,
                        value: self.number()?,
                    },
                    8 => Edit::Memory {
                        addr: self.number()?,
                        bytes: self.bytes()?.into(),
                    },
                    _ => return None,
                }));
            }
        };
        Some(Event::Input(input))
    }

    fn saved(&mut self, instruction_set: &'static str) -> Option<Saved> {
        let version = self.version;
        let source = Source {
            name: self.text()?,
            file: self.bytes()?.into(),
            board: self.text()?,
            rv64: match self.number()? {
                0 => false,
                1 => true,
                _ => return None,
            },
            memory: Some(self.number()?).filter(|&size| size > 0),
            disk: match if version >= 3 { self.number()? } else { 0 } {
                0 => None,
                1 => Some(self.bytes()?.into()),
                _ => return None,
            },
            initrd: match if version >= 6 { self.number()? } else { 0 } {
                0 => None,
                1 => Some(self.bytes()?.into()),
                _ => return None,
            },
            arguments: match if version >= 6 { self.number()? } else { 0 } {
                0 => None,
                1 => Some(self.text()?),
                _ => return None,
            },
            harts: if version >= 4 { self.small()? } else { 1 },
            turns: if version >= 4 {
                self.turns()?
            } else {
                Turns::default()
            },
        };
        let events = self.events()?;
        let end = self.number()?;
        let position = self.number()?;
        let scheduled = if version >= 2 { self.events()? } else { vec![] };
        // Edits cannot be scheduled.
        let scheduled = scheduled.into_iter().map(|(at, event)| match event {
            Event::Input(input) => Some((at, input)),
            Event::Edit(_) => None,
        });
        let last = events.last().map_or(0, |event| event.0);
        let saved = Saved {
            source,
            instruction_set,
            events,
            end,
            position,
            scheduled: scheduled.collect::<Option<_>>()?,
            digest: u64::from_le_bytes(self.take(8)?.try_into().ok()?),
        };
        let complete = self.rest.is_empty() && last <= end && position <= end;
        complete.then_some(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Location, Stop,
        riscv::{Device, Input, Machine},
    };

    /// Reads two numbers, prints the character with their sum, and ends.
    const PROGRAM: [u32; 6] = [
        0x1000_02b7, // lui t0, 0x10000
        0x0002_a303, // lw t1, 0(t0)
        0x0002_a383, // lw t2, 0(t0)
        0x0073_0533, // add a0, t1, t2
        0x00a2_8023, // sb a0, 0(t0)
        0x0010_0073, // ebreak
    ];

    fn example() -> (Execution<Machine>, Saved) {
        let source = Source {
            name: "sum".into(),
            file: PROGRAM.iter().flat_map(|i| i.to_le_bytes()).collect(),
            board: "basic".into(),
            rv64: true,
            memory: Some(1 << 20),
            disk: None,
            initrd: None,
            arguments: None,
            harts: 1,
            turns: Turns::default(),
        };
        let (_, machine) = source.machine().unwrap();
        let mut run = Execution::new(machine);
        assert!(run.provide(Input::Answer(40)));
        assert!(run.provide(Input::Answer(u64::MAX)));
        run.run(3);
        run.edit(Edit::Register {
            hart: 0,
            index: 7,
            value: 1 << 40 | 30,
        })
        .unwrap();
        run.edit(Edit::Memory {
            addr: 0x8000_1000,
            bytes: vec![1, 2, 3],
        })
        .unwrap();
        run.run(100);
        let saved = Saved::new(source, &run, 3);
        (run, saved)
    }

    #[test]
    fn opens_with_the_same_past() {
        let (run, saved) = example();
        let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
        assert_eq!(read, saved);
        let (_, opened) = read.open::<Machine>(1000).unwrap();
        assert!(opened.machine() == run.machine());
        assert_eq!(opened.recording().output(), b"F");
        assert!(opened.recording().at(3) == run.recording().at(3));
        assert!(read.open::<Machine>(3).is_err());

        let mut opening = read.opening::<Machine>(1000).unwrap();
        let mut left = vec![opening.left()];
        while !opening.run(1).unwrap() {
            left.push(opening.left());
        }
        assert!(left.is_sorted_by(|a, b| a > b), "{left:?}");
        assert_eq!(opening.left(), 0);
        assert!(opening.finish().unwrap().1.machine() == run.machine());
    }

    #[test]
    fn what_has_not_arrived_yet_still_arrives() {
        let source = example().1.source;
        let mut run = Execution::new(source.machine().unwrap().1);
        assert!(run.schedule(2, Input::Answer(40)));
        assert!(run.schedule(4, Input::Interrupt { hart: 0, cause: 7 }));
        assert!(run.provide(Input::Answer(30)));
        run.run(1);
        let saved = Saved::new(source, &run, 1);
        assert_eq!(saved.scheduled.len(), 3);

        let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
        assert_eq!(read, saved);
        let (_, mut opened) = read.open::<Machine>(1000).unwrap();
        assert!(opened.scheduled().eq(run.scheduled()));
        assert_eq!(opened.run(100), run.run(100));
        assert!(opened.machine() == run.machine());
        assert_eq!(opened.recording().output(), b"F");
    }

    /// Three harts, two of which have been given the turn, changed and interrupted.
    fn several() -> (Execution<Machine>, Saved) {
        let source = Source {
            harts: 3,
            turns: Turns {
                mean: 2,
                seed: Some(1 << 40),
            },
            ..example().1.source
        };
        let mut run = Execution::new(source.machine().unwrap().1);
        for answer in 0..6 {
            assert!(run.provide(Input::Answer(20 + answer)));
        }
        assert!(run.send(Input::Turn { hart: 2, steps: 2 }));
        assert!(run.send(Input::Interrupt { hart: 1, cause: 7 }));
        run.run(4);
        let edits = [
            Edit::Register {
                hart: 1,
                index: 9,
                value: 300,
            },
            Edit::Control {
                hart: 2,
                index: 0x340,
                value: 5,
            },
            Edit::Pc {
                hart: 0,
                value: 0x8000_0004,
            },
        ];
        for edit in edits {
            run.edit(edit).unwrap();
        }
        let turns = Turns {
            mean: 3,
            seed: None,
        };
        assert!(run.send(Input::Turns(turns)));
        run.run(6);
        assert!(run.schedule(12, Input::Turn { hart: 1, steps: 1 }));
        let saved = Saved::new(source, &run, 5);
        (run, saved)
    }

    #[test]
    fn several_harts_open_with_the_same_past() {
        let (mut run, saved) = several();
        let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
        assert_eq!(read, saved);
        let (_, mut opened) = read.open::<Machine>(1000).unwrap();
        assert!(opened.machine() == run.machine());
        for position in 0..=run.position() {
            assert!(opened.recording().at(position) == run.recording().at(position));
        }
        // They go on with the same turns.
        assert_eq!(opened.run(100), run.run(100));
        assert!(opened.machine() == run.machine());
        assert_eq!(opened.recording().output(), run.recording().output());
    }

    #[test]
    fn a_difference_in_any_hart_is_noticed() {
        let (run, saved) = several();
        for hart in 0..3 {
            for edit in [
                Edit::Register {
                    hart,
                    index: 20,
                    value: 1,
                },
                Edit::Pc {
                    hart,
                    value: 0x8000_0010,
                },
            ] {
                let mut other = run.clone();
                other.edit(edit).unwrap();
                assert_ne!(digest(&other), saved.digest);
            }
        }
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn the_instruction_set_follows_the_version() {
        for saved in [example().1, several().1] {
            let bytes = saved.to_bytes();
            let name = MAGIC.len() + 1;
            assert_eq!(bytes[..name], *b"LEMU\x06");
            assert_eq!(bytes[name..name + 6], *b"\x05riscv");
            assert_eq!(Saved::from_bytes(&bytes).unwrap(), saved);

            // Another one of the same length, and a longer one.
            let mut other = bytes.clone();
            other[name + 1..name + 6].copy_from_slice(b"mips ");
            let error = Saved::from_bytes(&other).unwrap_err();
            assert!(error.contains("instruction set called mips "), "{error}");
            let rest = &bytes[name + 6..];
            let other = [&bytes[..name], b"\x07sparc64", rest].concat();
            let error = Saved::from_bytes(&other).unwrap_err();
            assert!(error.contains("instruction set called sparc64"), "{error}");
            // It is one that there is, but not that of the program.
            let other = [&bytes[..name], b"\x07aarch64", rest].concat();
            let other = Saved::from_bytes(&other).unwrap();
            let error = other.open::<Machine>(1000).err().unwrap();
            assert!(error.contains("of aarch64, not of riscv"), "{error}");
            assert!(other.open::<aarch64::Machine>(1000).is_err());
            // Not a text.
            let other = [&bytes[..name], b"\x01\xff", rest].concat();
            assert_eq!(Saved::from_bytes(&other).unwrap_err(), DAMAGED);
        }
    }

    // Written by the version that had format 4, from `several`.
    const FOUR: &str = "\
        4c454d55040373756d18b702001003a3020083a30200330573002380a200730010000562\
        6173696301808040000302018080808080200b000a02020004010701001402001501050\
        109ac02000602c006050007008480808008000b03000100160100170100180a05020c0a\
        0101f3ffffffffffffffff010019b7964e16d951471a";

    #[test]
    fn version_four_names_no_instruction_set() {
        let bytes = hex(FOUR);
        assert_eq!(bytes[MAGIC.len()], 4);
        assert_is_several(&bytes);

        // The present format has the name, and says behind the memory, 2^20 in LEB128,
        // and the disk, which is not there, that there is no RAM disk and no
        // command line.
        let rest = &bytes[MAGIC.len() + 1..];
        let memory = rest.windows(4).position(|at| at == [0x80, 0x80, 0x40, 0]);
        let (before, after) = rest.split_at(memory.unwrap() + 4);
        let present = [b"LEMU\x06\x05riscv", before, &[0, 0], after].concat();
        assert_eq!(several().1.to_bytes(), present);
    }

    #[test]
    fn version_five_has_no_ram_disk_and_no_command_line() {
        // It differs from version 4 by the name of the instruction set.
        let rest = &hex(FOUR)[MAGIC.len() + 1..];
        let five = [b"LEMU\x05\x05riscv", rest].concat();
        let read = assert_is_several(&five);
        assert_eq!((read.source.initrd, read.source.arguments), (None, None));
    }

    /// Bytes in a former format that hold the run of `several`.
    #[track_caller]
    fn assert_is_several(bytes: &[u8]) -> Saved {
        let (mut run, saved) = several();
        let read = Saved::from_bytes(bytes).unwrap();
        assert_eq!(read, saved);
        let (_, mut opened) = read.open::<Machine>(1000).unwrap();
        assert!(opened.machine() == run.machine());
        assert_eq!(opened.run(100), run.run(100));
        assert!(opened.machine() == run.machine());
        read
    }

    #[test]
    fn earlier_versions_are_still_read() {
        // Written by the version that had format 3. It has an interrupt, three
        // answers, and an edit of each kind.
        const THREE: &str = "\
        4c454d55030373756d18b702001003a3020083a30200330573002380a200730010000562\
        617369630180804000070004070100280100ffffffffffffffffff010105079e80808080\
        200006c006ac0200078c80808008000880a08080080301020304030109040315cd8c6b08\
        9e9225";
        let bytes = hex(THREE);
        assert_eq!(bytes[MAGIC.len()], 3);
        let saved = Saved::from_bytes(&bytes).unwrap();
        assert_eq!((saved.source.harts, saved.events.len()), (1, 7));
        let control = Edit::Control {
            hart: 0,
            index: 0x340,
            value: 300,
        };
        assert!(saved.events.contains(&(3, Event::Edit(control))));
        let (_, opened) = saved.open::<Machine>(1000).unwrap();
        assert_eq!(opened.machine().register(7), 1 << 40 | 30);
        assert_eq!(opened.scheduled().count(), 1);
        // It has the same content in the present format.
        assert_eq!(Saved::from_bytes(&saved.to_bytes()).unwrap(), saved);

        let mut newer = saved.to_bytes();
        newer[MAGIC.len()] = VERSION as u8 + 1;
        assert!(Saved::from_bytes(&newer).unwrap_err().contains("newer"));

        // That there is no disk is a zero after the memory, 2^20 in LEB128.
        let mut bytes = bytes;
        let memory = bytes.windows(4).position(|at| at == [0x80, 0x80, 0x40, 0]);
        bytes.remove(memory.unwrap() + 3);
        bytes[MAGIC.len()] = 2;
        assert_eq!(Saved::from_bytes(&bytes).unwrap(), saved);
        // What was to arrive is in front of the digest: one interrupt.
        let end = bytes.len() - 8;
        assert_eq!(bytes[end - 4..end], [1, 9, 4, 3]);
        bytes.drain(end - 4..end);
        bytes[MAGIC.len()] = 1;
        let nothing_to_come = Saved {
            scheduled: vec![],
            ..saved
        };
        assert_eq!(Saved::from_bytes(&bytes).unwrap(), nothing_to_come);
    }

    #[test]
    fn a_disk_is_part_of_the_origin() {
        let mut source = example().1.source;
        source.disk = Some(vec![7; 1000]);
        assert!(source.machine::<Machine>().is_err());
        source.board = "virt".into();
        source.memory = None;
        let saved = Saved::new(
            source.clone(),
            &Execution::new(source.machine::<Machine>().unwrap().1),
            0,
        );
        let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
        assert_eq!(read, saved);
        let (_, opened) = read.open::<Machine>(0).unwrap();
        let mut devices = opened.machine().devices();
        let disk = devices.find_map(|(_, device)| match device {
            Device::Disk(disk) => Some(disk),
            _ => None,
        });
        assert_eq!(disk.unwrap().size(), Some(1024));
    }

    /// Counts the characters up to a full stop and prints them in capitals.
    fn echo() -> (Execution<aarch64::Machine>, Saved) {
        let source = Source {
            name: "echo".into(),
            file: include_bytes!("../tests/aarch64-programs/echo.elf").into(),
            board: "virt".into(),
            rv64: false,
            memory: Some(4 << 20),
            disk: None,
            initrd: None,
            arguments: None,
            harts: 1,
            turns: Turns::default(),
        };
        let mut run = Execution::new(source.machine().unwrap().1);
        for (position, byte) in [(30, b'a'), (90, b'b')] {
            assert!(run.schedule(position, aarch64::Input::Serial(byte)));
        }
        run.run(60);
        let index = 20;
        let edit = Edit::Register {
            hart: 0,
            index,
            value: 7,
        };
        run.edit(edit).unwrap();
        run.run(20);
        let saved = Saved::new(source, &run, 40);
        (run, saved)
    }

    #[test]
    fn an_execution_of_aarch64_opens_with_the_same_past() {
        let (mut run, saved) = echo();
        assert_eq!((saved.events.len(), saved.scheduled.len()), (2, 1));
        let bytes = saved.to_bytes();
        assert!(bytes.starts_with(b"LEMU\x06\x07aarch64\x04echo"));
        let read = Saved::from_bytes(&bytes).unwrap();
        assert_eq!(read, saved);
        let (_, mut opened) = read.open::<aarch64::Machine>(1000).unwrap();
        for position in 0..=run.position() {
            assert!(opened.recording().at(position) == run.recording().at(position));
        }
        let written = opened
            .recording()
            .last_write(Location::Register { hart: 0, index: 20 }, 80);
        assert!(written.is_some());
        for run in [&mut run, &mut opened] {
            assert!(run.schedule(150, aarch64::Input::Serial(b'.')));
            assert_eq!(run.run(1000), Stop::Halted(2));
            assert_eq!(run.recording().output(), b"AB");
        }
        assert!(opened.machine() == run.machine());

        let error = read.open::<Machine>(1000).err().unwrap();
        assert!(error.contains("of aarch64, not of riscv"), "{error}");
        // This one has only one hart.
        let turns = SavedInput::Turns(Turns::default());
        let mut other = read;
        other.events.push((80, Event::Input(turns)));
        let error = other.open::<aarch64::Machine>(1000).err().unwrap();
        assert!(error.contains("cannot take Turns"), "{error}");
    }

    #[test]
    fn a_ram_disk_and_a_command_line_are_part_of_the_origin() {
        let initrd = || Some(vec![7; 5000]);
        let arguments = || Some("console=ttyAMA0 \u{e9}".to_string());
        let mut starts = vec![];
        for (initrd, arguments) in [
            (initrd(), arguments()),
            (initrd(), None),
            (None, arguments()),
            (None, None),
        ] {
            let source = Source {
                initrd,
                arguments,
                ..echo().1.source
            };
            let mut run = Execution::new(source.machine::<aarch64::Machine>().unwrap().1);
            run.run(60);
            let saved = Saved::new(source, &run, 40);
            let read = Saved::from_bytes(&saved.to_bytes()).unwrap();
            assert_eq!(read, saved);
            let (_, opened) = read.open::<aarch64::Machine>(1000).unwrap();
            assert!(opened.machine() == run.machine());
            let start = opened.recording().at(0).unwrap();
            assert!(!starts.contains(&start), "each has another memory");
            starts.push(start);
        }
    }

    #[test]
    fn every_event_survives() {
        let mut saved = example().1;
        saved.events = [
            Event::Input(SavedInput::Answer(u64::MAX)),
            Event::Input(SavedInput::BusError),
            Event::Input(SavedInput::Serial(255)),
            Event::Input(SavedInput::Key {
                code: 1,
                down: true,
            }),
            Event::Input(SavedInput::Key {
                code: 82,
                down: false,
            }),
            Event::Input(SavedInput::Interrupt {
                hart: 7,
                number: 11,
            }),
            Event::Input(SavedInput::Turn {
                hart: 5,
                steps: u64::MAX,
            }),
            Event::Input(SavedInput::Turns(Turns {
                mean: u32::MAX,
                seed: Some(u64::MAX),
            })),
            Event::Input(SavedInput::Turns(Turns {
                mean: 1,
                seed: None,
            })),
            Event::Edit(Edit::Register {
                hart: 3,
                index: 31,
                value: 1 << 63,
            }),
            Event::Edit(Edit::Control {
                hart: 3,
                index: 0xfff,
                value: 0,
            }),
            Event::Edit(Edit::Pc {
                hart: 3,
                value: 0x8000_0000,
            }),
            Event::Edit(Edit::Memory {
                addr: 0,
                bytes: vec![],
            }),
        ]
        .into_iter()
        .zip(0..)
        .map(|(event, position)| (position / 2, event))
        .collect();
        assert_eq!(Saved::from_bytes(&saved.to_bytes()).unwrap(), saved);
    }

    /// The one for AArch64 with a program that is not all there, so that its
    /// bytes are few enough to be damaged one by one.
    fn small() -> Saved {
        let mut saved = echo().1;
        saved.source.file.truncate(100);
        saved
    }

    /// A kernel image that is nothing but its header and goes round for ever, with
    /// a RAM disk and a command line.
    fn kernel() -> Saved {
        let mut file = 0x1400_0000_u32.to_le_bytes().to_vec(); // b .
        file.resize(56, 0);
        file.extend(b"ARM\x64\0\0\0\0");
        let source = Source {
            file,
            memory: Some(8 << 20),
            initrd: Some(vec![1, 2, 3]),
            arguments: Some("quiet".into()),
            ..echo().1.source
        };
        let mut run = Execution::new(source.machine::<aarch64::Machine>().unwrap().1);
        run.run(5);
        let saved = Saved::new(source, &run, 5);
        assert!(saved.open::<aarch64::Machine>(5).is_ok());
        saved
    }

    #[test]
    fn damaged_bytes_are_refused() {
        for saved in [example().1, several().1, small(), kernel()] {
            damage(&saved.to_bytes());
        }
    }

    fn damage(bytes: &[u8]) {
        for end in 0..bytes.len() {
            assert!(Saved::from_bytes(&bytes[..end]).is_err(), "{end} bytes");
        }
        let longer = [bytes, &[0]].concat();
        assert!(Saved::from_bytes(&longer).is_err());
        // Whatever a changed byte does, nothing panics, and nothing opens that
        // did not run as saved.
        for at in 0..bytes.len() {
            let mut changed = bytes.to_vec();
            changed[at] ^= 0x11;
            if let Ok(saved) = Saved::from_bytes(&changed) {
                let _ = saved.open::<Machine>(1000);
                let _ = saved.open::<aarch64::Machine>(1000);
            }
        }
        let mut other = Saved::from_bytes(bytes).unwrap();
        other.digest ^= 1;
        assert!(other.open::<Machine>(1000).is_err());
        other.source.memory = Some(u64::MAX);
        assert!(other.open::<Machine>(1000).is_err());
    }
}
