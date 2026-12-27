//! One recorded run and the questions it can answer.
//!
//! A trace stores what each step wrote, not machine states. A state at any
//! position is looked up in per-register and per-word lists of writes, so
//! random access costs a few binary searches however long the run is.

use crate::{
    Machine, Program,
    backend::{Backend, INPUT_PORT, OUTPUT_PORT},
    calls::{Calls, Frame},
    target::Kind,
    visits::Visits,
    writes::{Time, WordWrite, Writes},
};
use std::{ops::Range, sync::Arc};

/// Longest recorded run.
pub const MAX_STEPS: usize = 2_000_000;
/// Longest chain of copies `Trace::origin` follows.
const MAX_HOPS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub pc: u64,
    pub inst: u32,
    pub len: u8,
    /// Register written and its new value.
    pub reg: Option<(u8, u64)>,
    pub mem: Option<Access>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    Load,
    Store,
    /// Read of the input port.
    Input,
    /// Character written to the console.
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub addr: u64,
    /// The bytes transferred, zero-extended.
    pub value: u64,
    pub size: u8,
    pub kind: AccessKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Halted with this exit code.
    Exited(u64),
    /// Stopped after `MAX_STEPS`.
    Limit,
    /// The instruction at `pc` could not execute.
    Fault { pc: u64, message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    Reg(u8),
    Mem { addr: u64, size: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Reg(u8, u64),
    Mem {
        addr: u64,
        size: u8,
        value: u64,
    },
    /// The value received by the input read at the forked position.
    Input(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    Initial,
    /// Index of the writing step.
    Step(usize),
    /// Position of the edit.
    Edit(usize),
}

/// One place a value has been on its way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hop {
    /// Position at which the value arrived: just after the writing step, or 0
    /// if it was there from the start.
    pub pos: usize,
    pub loc: Location,
    pub value: u64,
    pub via: Via,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    /// Copied from the location of the next hop, perhaps extended or cut to
    /// its low bytes. As the last hop, it means that the walk was cut short.
    Copy,
    /// Read from the input port, as the read with this index.
    Input {
        index: usize,
    },
    Constant,
    /// Computed from the sources, or for memory, put together from separately
    /// written parts or being an upper part of a stored register. The sources held these values at position `at`.
    Computed {
        at: usize,
        sources: Vec<(Location, u64)>,
    },
    Initial,
    Edited,
}

/// `Step` without the parts that few steps have.
#[derive(Clone, Copy)]
pub(crate) struct Record {
    pub pc: u64,
    /// New value of `rd`, if that is not 0.
    value: u64,
    pub inst: u32,
    /// Index into `Trace::accesses`, or `NO_ACCESS`.
    access: u32,
    pub depth: u32,
    rd: u8,
    pub len: u8,
}

const NO_ACCESS: u32 = u32::MAX;

/// Everything one run did, indexed for questions about it: who wrote this, when,
/// and from what. It answers them without executing anything.
///
/// Unlike a [`Recording`](crate::Recording), which can only be executed again,
/// a trace knows each step's effects; it costs memory for every step. To
/// continue from a position, take a [`machine`](Self::machine) or
/// [`fork`](Self::fork) the trace there.
pub struct Trace {
    program: Arc<Program>,
    /// Value of the k-th input read, edits included; later reads get 0.
    script: Arc<[u64]>,
    steps: Vec<Record>,
    accesses: Vec<Access>,
    /// See `Trace::edits`.
    edits: Vec<(usize, Edit)>,
    outcome: Outcome,
    end_pc: u64,
    /// Times each register was written.
    registers: Vec<Vec<Time>>,
    memory: Writes,
    visits: Visits,
    stores: Vec<u32>,
    store_rows: Vec<u32>,
    inputs: Vec<usize>,
    outputs: Vec<usize>,
    calls: Calls,
    /// Entered functions without a symbol, ascending.
    unnamed: Vec<u64>,
    stack: Range<u64>,
}

/// A run in progress.
struct Recorder {
    program: Arc<Program>,
    script: Arc<[u64]>,
    machine: Backend,
    steps: Vec<Record>,
    accesses: Vec<Access>,
    writes: Vec<WordWrite>,
    edits: Vec<(usize, Edit)>,
}

impl Recorder {
    /// Runs to the end. `inputs_read` is the number of input reads so far.
    fn finish(mut self, mut inputs_read: usize) -> Trace {
        let outcome = loop {
            if self.steps.len() == MAX_STEPS {
                break Outcome::Limit;
            }
            let input = self.script.get(inputs_read).copied().unwrap_or(0);
            match self.step(input) {
                Ok(false) => {}
                Ok(true) => inputs_read += 1,
                Err(message) => {
                    let pc = self.machine.pc();
                    break Outcome::Fault { pc, message };
                }
            }
            if self.machine.halted() {
                break Outcome::Exited(self.machine.reg(self.program.target.result));
            }
        };
        self.steps.shrink_to_fit();
        self.accesses.shrink_to_fit();
        Trace::index(self, outcome)
    }

    /// Executes one instruction and tells whether it consumed `input`.
    fn step(&mut self, input: u64) -> Result<bool, String> {
        let target = &self.program.target;
        let pc = self.machine.pc();
        let mut bytes = [0; 4];
        if !self.machine.read(pc, &mut bytes) {
            // Let the machine describe the failed fetch.
            self.machine.step(None)?;
        }
        let inst = u32::from_le_bytes(bytes);
        let op = target.decode(inst);
        let address = |offset| self.machine.reg(op.rs1).wrapping_add_signed(offset) & target.mask();
        let access = match op.kind {
            Kind::Load { size, offset } => {
                let addr = address(offset);
                let mut raw = [0; 8];
                if addr == INPUT_PORT {
                    raw = (input & target.mask()).to_le_bytes();
                } else {
                    self.machine.read(addr, &mut raw[..usize::from(size)]);
                }
                Some(Access {
                    addr,
                    value: u64::from_le_bytes(raw),
                    size,
                    kind: if addr == INPUT_PORT {
                        AccessKind::Input
                    } else {
                        AccessKind::Load
                    },
                })
            }
            Kind::Store { size, offset } => {
                let addr = address(offset);
                Some(Access {
                    addr,
                    value: self.machine.reg(op.rs2) & low_bytes(size),
                    size,
                    kind: if addr == OUTPUT_PORT {
                        AccessKind::Output
                    } else {
                        AccessKind::Store
                    },
                })
            }
            _ => None,
        };
        let reads_input = access.is_some_and(|a| a.kind == AccessKind::Input);
        self.machine
            .step(reads_input.then_some(input & target.mask()))?;

        let rd = target.destination(inst);
        let index = self.steps.len();
        self.steps.push(Record {
            pc,
            value: self.machine.reg(rd),
            inst,
            access: access.map_or(NO_ACCESS, |_| self.accesses.len() as u32),
            depth: 0,
            rd,
            len: target.instruction_len(&bytes),
        });
        if let Some(access) = access {
            if access.kind == AccessKind::Store {
                self.log_write(access.addr, access.size, Time::after_step(index));
            }
            self.accesses.push(access);
        }
        Ok(reads_input)
    }

    /// Notes the words that a write of `size` bytes at `addr` left behind.
    fn log_write(&mut self, addr: u64, size: u8, time: Time) {
        let word = u64::from(self.program.target.word);
        let mut at = addr - addr % word;
        while at < addr + u64::from(size) {
            let mut bytes = [0; 8];
            let in_ram = self.machine.read(at, &mut bytes[..word as usize]);
            debug_assert!(in_ram, "RAM consists of whole words");
            self.writes.push(WordWrite {
                addr: at,
                time,
                value: u64::from_le_bytes(bytes),
            });
            at += word;
        }
    }
}

fn low_bytes(size: u8) -> u64 {
    u64::MAX >> (64 - 8 * u32::from(size))
}

fn overlap(a: (u64, u8), b: (u64, u8)) -> bool {
    a.0 < b.0.saturating_add(b.1.into()) && b.0 < a.0.saturating_add(a.1.into())
}

/// The registers and memory at one position of a trace.
#[derive(Clone, Copy)]
pub struct State<'a> {
    trace: &'a Trace,
    pos: usize,
}

impl State<'_> {
    /// Address of the next instruction. A halt leaves it at the halting one.
    pub fn pc(&self) -> u64 {
        let trace = self.trace;
        trace.steps.get(self.pos).map_or(trace.end_pc, |s| s.pc)
    }

    /// Panics if the target has no such register.
    pub fn reg(&self, i: u8) -> u64 {
        let times = &self.trace.registers[usize::from(i)];
        let seen = times.partition_point(|&t| t <= Time::visible(self.pos));
        let Some(last) = seen.checked_sub(1) else {
            return self.trace.program.start.reg(i);
        };
        match times[last].step() {
            Some(step) => self.trace.steps[step].value,
            None => self.trace.edited_register(i, times[last].pos()),
        }
    }

    /// Fills `buf` from memory at `addr`. False if any byte is outside RAM.
    pub fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let in_ram = self.trace.program.start.read(addr, buf);
        if in_ram {
            self.trace
                .memory
                .overlay(addr, buf, Time::visible(self.pos));
        }
        in_ram
    }

    /// `None` outside RAM and for sizes other than 1 to 8 bytes.
    pub(crate) fn value(&self, addr: u64, size: u8) -> Option<u64> {
        let mut bytes = [0; 8];
        let buf = bytes.get_mut(..usize::from(size))?;
        (size > 0 && self.read(addr, buf)).then(|| u64::from_le_bytes(bytes))
    }
}

impl Trace {
    /// Runs the program from its start until it ends or `MAX_STEPS`.
    pub fn record(program: Arc<Program>) -> Self {
        Recorder {
            machine: program.start.clone(),
            script: program.inputs.clone(),
            program,
            // Reserving address space costs nothing until it is used, while
            // growing step by step would copy a long recording several times.
            steps: Vec::with_capacity(MAX_STEPS),
            accesses: Vec::with_capacity(MAX_STEPS),
            writes: vec![],
            edits: vec![],
        }
        .finish(0)
    }

    /// A run that shares the first `pos` steps and then continues from the
    /// edited state. Later input reads get the values of this run's `script`.
    pub fn fork(&self, pos: usize, edit: Edit) -> Result<Self, String> {
        let target = &self.program.target;
        if pos > self.len() {
            return Err(format!("position {pos} is past the end of the run"));
        }
        if pos == self.len() {
            match self.outcome {
                Outcome::Exited(_) => return Err("the program has already ended here".into()),
                Outcome::Limit => return Err("the recording stops here".into()),
                // A different state may let the faulting instruction run.
                Outcome::Fault { .. } => {}
            }
        }
        let fits = |value: u64, size: u8| {
            if value & !low_bytes(size) == 0 {
                Ok(())
            } else {
                Err(format!("{value:#x} does not fit in {size} bytes"))
            }
        };

        let access_count = self.steps[..pos]
            .iter()
            .rev()
            .find(|s| s.access != NO_ACCESS)
            .map_or(0, |s| s.access as usize + 1);
        let mut run = Recorder {
            program: self.program.clone(),
            script: self.script.clone(),
            machine: Backend(self.machine(pos)),
            steps: self.steps[..pos].to_vec(),
            accesses: self.accesses[..access_count].to_vec(),
            writes: self.memory.until(Time::visible(pos)),
            edits: self
                .edits
                .iter()
                .filter(|&&(at, _)| at <= pos)
                .copied()
                .collect(),
        };
        let inputs_read = self.inputs.partition_point(|&i| i < pos);
        match edit {
            Edit::Reg(0, _) => return Err(format!("{} is always zero", target.registers[0])),
            Edit::Reg(i, value) => {
                if usize::from(i) >= target.registers.len() {
                    return Err(format!("{} has no register {i}", target.name));
                }
                fits(value, target.word)?;
                run.machine.set_reg(i, value);
            }
            Edit::Mem { addr, size, value } => {
                if !(1..=8).contains(&size) {
                    return Err(format!("cannot edit {size} bytes at once"));
                }
                fits(value, size)?;
                let bytes = value.to_le_bytes();
                if !run.machine.write(addr, &bytes[..usize::from(size)]) {
                    return Err(format!("address {addr:#x} is outside RAM"));
                }
                run.log_write(addr, size, Time::edit(pos));
            }
            Edit::Input(value) => {
                if pos == self.len() || self.inputs.binary_search(&pos).is_err() {
                    return Err("the next instruction does not read input".into());
                }
                fits(value, target.word)?;
                let mut script = self.script.to_vec();
                script.resize(script.len().max(inputs_read + 1), 0);
                script[inputs_read] = value;
                run.script = script.into();
                run.edits
                    .retain(|&(at, edit)| at < pos || !matches!(edit, Edit::Input(_)));
            }
        }
        run.edits.push((pos, edit));
        Ok(run.finish(inputs_read))
    }

    /// A machine as it was after `pos` steps, or at the end if there are fewer.
    /// It is independent of the trace and can run on.
    pub fn machine(&self, pos: usize) -> Machine {
        let pos = pos.min(self.len());
        let state = self.state(pos);
        let mut machine = self.program.start.clone();
        for (addr, value) in self.memory.latest(Time::visible(pos)) {
            let bytes = value.to_le_bytes();
            machine.write(addr, &bytes[..usize::from(self.program.target.word)]);
        }
        for i in 0..self.registers.len() as u8 {
            machine.set_reg(i, state.reg(i));
        }
        machine.set_pc(state.pc());
        let last = pos.checked_sub(1).and_then(|i| self.step(i).mem);
        let output = last.filter(|a| a.kind == AccessKind::Output);
        let halted = pos == self.len() && matches!(self.outcome, Outcome::Exited(_));
        machine.set_progress(pos, output.map(|a| a.value as u8), halted);
        machine.0
    }

    fn index(run: Recorder, outcome: Outcome) -> Self {
        let Recorder {
            program,
            script,
            machine,
            mut steps,
            accesses,
            writes,
            edits,
        } = run;
        let target = program.target;
        let end_pc = machine.pc();
        let calls = Calls::new(&program, &mut steps, end_pc);
        let mut unnamed: Vec<_> = calls
            .functions()
            .filter(|&f| program.symbols.function_at(f).is_none())
            .collect();
        unnamed.sort_unstable();
        unnamed.dedup();

        let mut registers = vec![vec![]; target.registers.len()];
        let mut edits_left = edits.iter().peekable();
        let mut stores = vec![];
        let mut inputs = vec![];
        let mut outputs = vec![];
        let (mut lowest, mut highest) = (u64::MAX, 0);
        for pos in 0..=steps.len() {
            while let Some(&(_, edit)) = edits_left.next_if(|e| e.0 == pos) {
                if let Edit::Reg(i, _) = edit {
                    registers[usize::from(i)].push(Time::edit(pos));
                }
            }
            let Some(step) = steps.get(pos) else {
                break;
            };
            if step.rd != 0 {
                registers[usize::from(step.rd)].push(Time::after_step(pos));
                // The upper part of an address being built is no stack address.
                if step.rd == target.stack_pointer && target.decode(step.inst).kind != Kind::Upper {
                    lowest = lowest.min(step.value);
                    highest = highest.max(step.value);
                }
            }
            if let Some(access) = accesses.get(step.access as usize) {
                match access.kind {
                    AccessKind::Load => {}
                    AccessKind::Store => stores.push(pos as u32),
                    AccessKind::Input => inputs.push(pos),
                    AccessKind::Output => outputs.push(pos),
                }
            }
        }

        let memory = Writes::new(target.word, writes);
        let store_rows = stores
            .iter()
            .map(|&s| {
                let access = &accesses[steps[s as usize].access as usize];
                memory.row(access.addr) as u32
            })
            .collect();

        let visits = Visits::new(steps.iter().map(|s| s.pc));

        Self {
            program,
            script,
            steps,
            accesses,
            edits,
            outcome,
            end_pc,
            registers,
            memory,
            visits,
            stores,
            store_rows,
            inputs,
            outputs,
            calls,
            unnamed,
            stack: lowest..highest,
        }
    }

    /// The edit that made this run, with its position.
    pub fn edit(&self) -> Option<(usize, Edit)> {
        self.edits.last().copied()
    }

    /// Value of the k-th input read, edits included; later reads get 0.
    pub fn script(&self) -> &[u64] {
        &self.script
    }

    /// Every edit in this run's past, by position; the last one made it. An
    /// input changed later than this run was forked is only in the `script`.
    pub fn edits(&self) -> &[(usize, Edit)] {
        &self.edits
    }

    /// Number of completed steps, and the last position.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn step(&self, i: usize) -> Step {
        let step = &self.steps[i];
        Step {
            pc: step.pc,
            inst: step.inst,
            len: step.len,
            reg: (step.rd != 0).then_some((step.rd, step.value)),
            mem: self.accesses.get(step.access as usize).copied(),
        }
    }

    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    pub fn program(&self) -> &Arc<Program> {
        &self.program
    }

    /// The state after `pos` steps, or at the end if there are fewer.
    pub fn state(&self, pos: usize) -> State<'_> {
        State {
            trace: self,
            pos: pos.min(self.len()),
        }
    }

    /// `None` for a register the target lacks and for memory outside RAM.
    pub fn value(&self, loc: Location, pos: usize) -> Option<u64> {
        let state = self.state(pos);
        match loc {
            Location::Reg(i) => (usize::from(i) < self.registers.len()).then(|| state.reg(i)),
            Location::Mem { addr, size } => state.value(addr, size),
        }
    }

    /// The value `register` was given at `pos`, where an edit of it exists.
    fn edited_register(&self, register: u8, pos: usize) -> u64 {
        self.edits
            .iter()
            .rev()
            .find_map(|&(at, edit)| match edit {
                Edit::Reg(i, value) if (at, i) == (pos, register) => Some(value),
                _ => None,
            })
            .expect("the register index refers to an edit")
    }

    fn writes_memory(&self, time: Time, addr: u64, size: u8) -> bool {
        match time.step() {
            Some(step) => {
                let access = &self.accesses[self.steps[step].access as usize];
                overlap((access.addr, access.size), (addr, size))
            }
            None => self.edits.iter().any(|&(at, edit)| match edit {
                Edit::Mem {
                    addr: edited,
                    size: n,
                    ..
                } => at == time.pos() && overlap((edited, n), (addr, size)),
                _ => false,
            }),
        }
    }

    fn last_time(&self, loc: Location, pos: usize) -> Option<Time> {
        let visible = |times: &[Time]| times.partition_point(|&t| t <= Time::visible(pos));
        match loc {
            Location::Reg(i) => {
                let times = self.registers.get(usize::from(i))?;
                times[..visible(times)].last().copied()
            }
            Location::Mem { addr, size } => self
                .memory
                .times(addr, size.into())
                .filter_map(|times| {
                    let seen = times[..visible(times)].iter().rev();
                    seen.copied().find(|&t| self.writes_memory(t, addr, size))
                })
                .max(),
        }
    }

    /// The last write that is visible at `pos`; for memory, to any byte.
    pub fn last_write(&self, loc: Location, pos: usize) -> Write {
        match self.last_time(loc, pos) {
            None => Write::Initial,
            Some(time) => time.step().map_or(Write::Edit(time.pos()), Write::Step),
        }
    }

    /// Steps that wrote the location, or for memory any byte of it, ascending.
    /// A write of the value already there counts.
    pub fn writes(&self, loc: Location) -> Vec<usize> {
        match loc {
            Location::Reg(i) => self.registers.get(usize::from(i)).map_or(vec![], |times| {
                times.iter().filter_map(|t| t.step()).collect()
            }),
            Location::Mem { addr, size } => {
                let mut steps: Vec<_> = self
                    .memory
                    .times(addr, size.into())
                    .flatten()
                    .filter(|&&t| self.writes_memory(t, addr, size))
                    .filter_map(|t| t.step())
                    .collect();
                // An unaligned store is listed under both words it touches.
                steps.sort_unstable();
                steps.dedup();
                steps
            }
        }
    }

    /// Follows the value held at `pos` back through copies to where it was
    /// made. Empty if the location does not exist.
    ///
    /// The walk stops after 256 hops. If the last one is a [`Via::Copy`], there
    /// is more: ask again with that hop's `loc` and `pos`.
    pub fn origin(&self, loc: Location, pos: usize) -> Vec<Hop> {
        let mut hops = vec![];
        let mut next = Some((loc, pos.min(self.len())));
        while let Some((loc, pos)) = next
            && hops.len() < MAX_HOPS
            && let Some(value) = self.value(loc, pos)
        {
            let (pos, via, source) = self.arrival(loc, pos);
            hops.push(Hop {
                pos,
                loc,
                value,
                via,
            });
            next = source;
        }
        hops
    }

    /// When and how the value held at `pos` got there, and for a copy, where
    /// and at which position to find the original.
    fn arrival(&self, loc: Location, pos: usize) -> (usize, Via, Option<(Location, usize)>) {
        if loc == Location::Reg(0) {
            return (0, Via::Constant, None);
        }
        if let Location::Mem { addr, size } = loc
            && let Some(parts) = self.separate_writers(addr, size, pos)
        {
            let at = self.last_time(loc, pos).map_or(0, Time::pos);
            let sources = parts
                .into_iter()
                .filter_map(|part| Some((part, self.value(part, at)?)))
                .collect();
            return (at, Via::Computed { at, sources }, None);
        }
        let Some(time) = self.last_time(loc, pos) else {
            return (0, Via::Initial, None);
        };
        let Some(i) = time.step() else {
            return (time.pos(), Via::Edited, None);
        };

        // A copy keeps the low bytes; bytes further up are a part of the value.
        if let Location::Mem { addr, .. } = loc
            && let register @ 1.. = self.program.target.decode(self.steps[i].inst).rs2
            && self.accesses[self.steps[i].access as usize].addr != addr
        {
            let stored = (Location::Reg(register), self.state(i).reg(register));
            let sources = vec![stored];
            return (time.pos(), Via::Computed { at: i, sources }, None);
        }
        let (via, source) = self.effect(i);
        (time.pos(), via, source)
    }

    /// How step `i` made the value it wrote.
    fn effect(&self, i: usize) -> (Via, Option<(Location, usize)>) {
        let step = &self.steps[i];
        let target = &self.program.target;
        let op = target.decode(step.inst);
        let copy = |loc, pos| (Via::Copy, Some((loc, pos)));
        // The instruction that made this one's first operand.
        let operand = || match self.last_write(Location::Reg(op.rs1), i) {
            Write::Step(j) => Some((j, target.decode(self.steps[j].inst))),
            _ => None,
        };
        match op.kind {
            // Jumps leave the address after them.
            Kind::Constant | Kind::Upper | Kind::Call | Kind::Return | Kind::Jump => {
                return (Via::Constant, None);
            }
            Kind::Copy => return copy(Location::Reg(op.rs1), i),
            Kind::Store { .. } if op.rs2 == 0 => return (Via::Constant, None),
            Kind::Store { .. } => return copy(Location::Reg(op.rs2), i),
            Kind::Load { .. } => {
                let access = self.accesses[step.access as usize];
                if access.kind == AccessKind::Input {
                    let index = self.inputs.partition_point(|&at| at < i);
                    return (Via::Input { index }, None);
                }
                let Access { addr, size, .. } = access;
                return copy(Location::Mem { addr, size }, i);
            }
            Kind::AddImmediate => {
                // The two halves of a constant or address.
                if operand().is_some_and(|(_, first)| first.kind == Kind::Upper) {
                    return (Via::Constant, None);
                }
            }
            Kind::ShiftRight(right) => {
                // Extension from 8, 16 or 32 bits by a pair of shifts.
                if let Some((j, first)) = operand()
                    && first.kind == Kind::ShiftLeft(right)
                    && matches!(8 * target.word - right, 8 | 16 | 32)
                {
                    return copy(Location::Reg(first.rs1), j);
                }
            }
            _ => {}
        }
        let sources = self.sources(i);
        (Via::Computed { at: i, sources }, None)
    }

    /// The parts of a memory range by the write that left them, or `None` if
    /// a single write, or none, accounts for all of it.
    fn separate_writers(&self, addr: u64, size: u8, pos: usize) -> Option<Vec<Location>> {
        let mut parts: Vec<(Option<Time>, u64, u8)> = vec![];
        for byte in (addr..).take(size.into()) {
            let loc = Location::Mem {
                addr: byte,
                size: 1,
            };
            let time = self.last_time(loc, pos);
            match parts.last_mut() {
                Some((last, _, len)) if *last == time => *len += 1,
                _ => parts.push((time, byte, 1)),
            }
        }
        (parts.len() > 1).then(|| {
            parts
                .into_iter()
                .map(|(_, addr, size)| Location::Mem { addr, size })
                .collect()
        })
    }

    /// Registers and memory read by step `i`, with the values it saw. The zero
    /// register and the input port are left out.
    pub fn sources(&self, i: usize) -> Vec<(Location, u64)> {
        let op = self.program.target.decode(self.steps[i].inst);
        let state = self.state(i);
        let mut sources = vec![];
        for register in [op.rs1, op.rs2] {
            let loc = Location::Reg(register);
            if register != 0 && !sources.iter().any(|&(seen, _)| seen == loc) {
                sources.push((loc, state.reg(register)));
            }
        }
        if let Some(access) = self.step(i).mem
            && access.kind == AccessKind::Load
        {
            let Access { addr, size, .. } = access;
            sources.push((Location::Mem { addr, size }, access.value));
        }
        sources
    }

    /// The last step before position `pos` for which `condition` holds.
    pub fn rfind(&self, pos: usize, mut condition: impl FnMut(&Step) -> bool) -> Option<usize> {
        (0..pos.min(self.len()))
            .rev()
            .find(|&i| condition(&self.step(i)))
    }

    /// Steps that executed the instruction at `pc`, ascending.
    pub fn visits(&self, pc: u64) -> &[u32] {
        self.visits.of(pc)
    }

    /// Steps that stored to memory, ascending.
    pub fn stores(&self) -> &[u32] {
        &self.stores
    }

    /// Rank, by address, of the word written by the k-th store among all words
    /// this run wrote. A store across two words counts as the lower one.
    pub fn store_row(&self, k: usize) -> u32 {
        self.store_rows[k]
    }

    pub fn store_rows(&self) -> u32 {
        self.memory.rows().len() as u32
    }

    pub(crate) fn written_words(&self) -> impl Iterator<Item = &u64> {
        self.memory.rows().iter()
    }

    /// Steps that read the input port, ascending.
    pub fn inputs(&self) -> &[usize] {
        &self.inputs
    }

    /// Steps that printed a character, ascending.
    pub fn outputs(&self) -> &[usize] {
        &self.outputs
    }

    pub(crate) fn output_bytes(&self, pos: usize) -> impl Iterator<Item = u8> {
        let end = self.outputs.partition_point(|&step| step < pos);
        self.outputs[..end]
            .iter()
            .map(|&step| self.accesses[self.steps[step].access as usize].value as u8)
    }

    /// Console text printed before `pos`.
    pub fn output(&self, pos: usize) -> String {
        let bytes: Vec<u8> = self.output_bytes(pos).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn max_depth(&self) -> usize {
        self.calls.max_depth()
    }

    /// Calls at one nesting depth, by start. Depth 0 is the whole run.
    pub fn frames(&self, depth: usize) -> &[Frame] {
        self.calls.at_depth(depth)
    }

    fn depth(&self, step: usize) -> usize {
        self.steps[step].depth as usize
    }

    /// The frame of the instruction about to run at `pos`, with its depth; at
    /// the end, of the last one that ran.
    pub fn frame_at(&self, pos: usize) -> (usize, &Frame) {
        let step = pos.min(self.len().saturating_sub(1));
        let depth = self.steps.get(step).map_or(0, |s| s.depth as usize);
        (depth, self.calls.containing(depth, step))
    }

    /// The function containing `addr`. Without a symbol, it is named after the
    /// closest entry before `addr` that this run called.
    pub fn function_name(&self, addr: u64) -> String {
        let program = &self.program;
        if let Some(function) = program.symbols.function_at(addr) {
            return function.name.clone();
        }
        let code = program.code.iter().find(|r| r.contains(&addr));
        let before = self.unnamed.partition_point(|&f| f <= addr);
        match (code, self.unnamed[..before].last()) {
            (Some(code), Some(entry)) if code.contains(entry) => format!("fn_{entry:x}"),
            _ => format!("{addr:#x}"),
        }
    }

    /// The next or previous position that is not inside a deeper call.
    pub fn step_over(&self, pos: usize, forward: bool) -> usize {
        let (depth, _) = self.frame_at(pos);
        if forward {
            let mut to = pos.min(self.len()) + 1;
            while to < self.len() && self.depth(to) > depth {
                to = self.calls.containing(depth + 1, to).end;
            }
            return to.min(self.len());
        }
        let mut to = pos.min(self.len()).saturating_sub(1);
        while to < self.len() && self.depth(to) > depth {
            // A call deeper than the outermost frame follows its call step.
            to = self.calls.containing(depth + 1, to).start - 1;
        }
        to
    }

    /// The position after the current call returned, or the one before it was
    /// made; the end or start of the run if there is no such position.
    pub fn step_out(&self, pos: usize, forward: bool) -> usize {
        let (depth, mut frame) = self.frame_at(pos);
        if depth == 0 {
            return if forward { self.len() } else { 0 };
        }
        // Frames that touch at one depth are tail calls within a single call.
        loop {
            let to = if forward { frame.end } else { frame.start - 1 };
            if to >= self.len() || self.depth(to) < depth {
                return to;
            }
            frame = self.calls.containing(depth, to);
        }
    }

    /// Whether `addr` is in the range the stack pointer moved through, also if
    /// the program reserved that range as a named object.
    pub fn is_stack(&self, addr: u64) -> bool {
        self.stack.contains(&addr)
    }
}
