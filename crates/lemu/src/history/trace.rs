//! What every instruction in a part of a recording did, indexed for questions.

use super::{
    address_map::AddressMap,
    calls::{Calls, Flows, Frame, Jump},
    memory_index::{MemoryIndex, Time, seen},
    recording::{Edit, Event, Recording, Replay},
    search::{WrittenBy, overlap},
};
use crate::{
    Access, AccessKind, Computer, Derivation, DiskTransfer, Explanation, Flow, Location, Observer,
    Step, Symbols, Trap,
};
use std::{ops::Range, sync::Arc};

/// Longest chain of copies that [`Trace::origin`] follows.
const MAX_HOPS: usize = 256;
/// Steps between two machines that a trace keeps.
const SPACING: u64 = 1 << 16;
/// Longest window. Times have to fit into 32 bits.
const MAX_STEPS: u64 = 1 << 30;

/// One place a value has been on its way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hop {
    /// Position at which the value arrived: just after the writing step, or the
    /// start of the window if it was there already.
    pub position: u64,
    /// The step that wrote it there, whose position is the one before. `None`
    /// if an edit did, if it was there already, or if it changes by itself.
    pub step: Option<u64>,
    /// Where it was.
    pub location: Location,
    /// The value there.
    pub value: u64,
    /// How it got there.
    pub via: Via,
}

/// How a value got to a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    /// Copied from the location of the next hop, perhaps extended or cut to its
    /// low bytes. As the last hop, it means that the walk was cut short.
    Copy,
    /// Read from outside the machine.
    Input {
        /// Index in [`Trace::inputs`].
        index: usize,
    },
    /// Read from a device, or written to memory by one.
    Device,
    /// Made by an instruction from nothing but itself.
    Constant,
    /// Computed from the sources, or for memory, put together from separately
    /// written parts or being an upper part of a stored register.
    Computed {
        /// The position at which the sources held their values.
        at: u64,
        /// Locations with the values they held.
        sources: Vec<(Location, u64)>,
    },
    /// There when the recording started.
    Initial,
    /// There when the window started. [`Recording::last_write`] finds out more.
    Earlier,
    /// Put there by an [`Edit`].
    Edited,
    /// No instruction gave it this value: a trap wrote it, or it changes by
    /// itself, like a counter.
    Machine,
}

/// A step without the parts that few steps have.
#[derive(Clone, Copy)]
struct Record {
    pc: u64,
    raw: u32,
    /// 0 if no instruction was executed.
    len: u8,
    hart: u8,
    /// Where its entries in the lists of a trace start. They end where those
    /// of the next step start.
    registers: u32,
    accesses: u32,
    depth: u32,
}

/// Everything a program did in a window of a recording, indexed: who wrote
/// this, when, and from what.
///
/// Positions are those of the recording. A trace costs some 100 bytes for each
/// step, so make one for a few million steps around the place of interest. As
/// the machine runs on, [`extend`](Self::extend) adds the new steps.
pub struct Trace<C: Computer> {
    symbols: Arc<Symbols>,
    /// Whether the recording starts with the window.
    from_start: bool,
    index: Index,
    /// What arrived from outside since the start, and how much of it the
    /// machine at the end has seen.
    events: Vec<(u64, Event<C::Input>)>,
    applied: usize,
    /// Machines on the way, with the number of events they have seen. The first
    /// one is at the start.
    machines: Vec<(C, usize)>,
    /// The machine at the end.
    end: C,
    /// Events of the recording before the window.
    skipped: usize,
}

/// The lists of a trace, filled in by listening to a run.
struct Index {
    base: u64,
    steps: Vec<Record>,
    registers: Vec<(u8, u64)>,
    accesses: Vec<Access>,
    /// What a disk moved, by step.
    disk: Vec<(u32, DiskTransfer)>,
    controls: Vec<(u32, u16, u64)>,
    traps: Vec<(u32, Trap)>,
    /// The harts that were started, and where they go on, by step.
    starts: Vec<(u32, (u8, u64))>,
    /// Steps whose next record does not tell where they continued, because an
    /// edit moved the program counter or another hart came next, with that
    /// address.
    moved: Vec<(u32, u64)>,
    /// Values by register, over time: those of the first hart, then those of the
    /// next.
    register_values: Vec<Vec<(Time, u64)>>,
    registers_of_hart: usize,
    /// Of those that are not part of another one, by [`control_key`].
    control_values: AddressMap<Vec<(Time, u64)>>,
    memory: MemoryIndex,
    visits: AddressMap<Vec<u64>>,
    stores: Vec<u64>,
    inputs: Vec<u64>,
    outputs: Vec<u64>,
    calls: Calls,
    /// Entered functions without a symbol, ascending.
    unnamed: Vec<u64>,
    symbols: Arc<Symbols>,
    flows: Flows,
    /// The step that is being executed, by which hart, and where its entries in
    /// the lists start.
    hart: u8,
    pc: u64,
    inst: Option<(u32, u8)>,
    trap: Option<Trap>,
    first: (usize, usize, usize),
    stacks: Stacks,
    stack_pointer: u8,
}

/// The ranges that the stack pointer moved through.
struct Stacks {
    ranges: Vec<Range<u64>>,
    /// The one that each hart is in.
    current: Vec<usize>,
}

impl Stacks {
    /// Lets a hart go on at `to`, in the range that has it or else in a new one.
    fn jump(&mut self, hart: u8, to: u64) {
        let known = |r: &Range<u64>| r.start <= to && to <= r.end;
        self.current[usize::from(hart)] = self.ranges.iter().position(known).unwrap_or_else(|| {
            self.ranges.push(to..to);
            self.ranges.len() - 1
        });
    }

    fn grow(&mut self, hart: u8, to: u64) {
        let range = &mut self.ranges[self.current[usize::from(hart)]];
        range.start = range.start.min(to);
        range.end = range.end.max(to);
    }
}

impl Index {
    /// An index without steps for a machine that has seen `events` just now.
    fn at_start<C: Computer>(
        computer: &C,
        events: &[(u64, Event<C::Input>)],
        symbols: &Arc<Symbols>,
        from_start: bool,
    ) -> Self {
        let mut index = Self::new(computer, symbols.clone(), from_start);
        index.edits(computer, events);
        index
    }

    fn new<C: Computer>(computer: &C, symbols: Arc<Symbols>, from_start: bool) -> Self {
        let (base, isa) = (computer.position(), computer.isa());
        let hart = computer.hart();
        let pc = computer.pc_of(hart);
        let mut index = Self {
            base,
            steps: vec![],
            registers: vec![],
            accesses: vec![],
            controls: vec![],
            disk: vec![],
            traps: vec![],
            starts: vec![],
            moved: vec![],
            register_values: vec![vec![]; usize::from(computer.harts()) * isa.registers.len()],
            registers_of_hart: isa.registers.len(),
            control_values: AddressMap::default(),
            memory: MemoryIndex::default(),
            visits: AddressMap::default(),
            stores: vec![],
            inputs: vec![],
            outputs: vec![],
            calls: Calls::new(computer, symbols.clone(), !from_start, true),
            unnamed: vec![],
            symbols,
            flows: Flows::new(),
            hart,
            pc,
            inst: None,
            trap: None,
            first: (0, 0, 0),
            stacks: Stacks {
                ranges: vec![],
                current: vec![0; computer.harts().into()],
            },
            stack_pointer: isa.stack_pointer,
        };
        for hart in 0..computer.harts() {
            index.name(computer.pc_of(hart));
            let stack_pointer = computer.register_of(hart, isa.stack_pointer);
            index.stacks.jump(hart, stack_pointer);
        }
        index
    }

    fn end(&self) -> u64 {
        self.base + self.steps.len() as u64
    }

    /// Adds the step that just completed.
    fn commit<C: Computer>(&mut self, computer: &C) {
        let step = self.steps.len();
        let time = Time::after_step(step);
        let position = self.base + step as u64;
        let (registers, accesses, controls) = self.first;
        for &(register, value) in &self.registers[registers..] {
            let place = self.register_place(self.hart, register).expect("it exists");
            let values = &mut self.register_values[place];
            match values.last_mut() {
                Some(last) if last.0 == time => last.1 = value,
                _ => values.push((time, value)),
            }
        }
        let mut stored = false;
        for access in &self.accesses[accesses..] {
            match access.kind {
                AccessKind::Input => self.inputs.push(position),
                AccessKind::Output => {
                    // A step may print several characters.
                    if self.outputs.last() != Some(&position) {
                        self.outputs.push(position);
                    }
                }
                AccessKind::Load | AccessKind::DeviceLoad | AccessKind::DeviceStore => {}
                AccessKind::Store | AccessKind::PageTable | AccessKind::Transfer => {
                    stored = true;
                    let (addr, size) = (access.addr, access.size.into());
                    self.memory
                        .log(addr, size, time, |word| read_word(computer, word));
                }
            }
        }
        if stored {
            self.stores.push(position);
        }
        for &(_, control, _) in &self.controls[controls..] {
            let control = computer.whole(control);
            // What it holds now, not what was written, can be recognized later.
            let value = computer.control_of(self.hart, control).unwrap_or(0);
            let values = self
                .control_values
                .entry(control_key(self.hart, control))
                .or_default();
            if values.last().is_none_or(|last| last.0 != time) {
                values.push((time, value));
            }
        }
        self.visits.entry(self.pc).or_default().push(position);

        let started = self.starts.last().copied();
        let started = started.filter(|start| start.0 == step as u32);
        if let Some((_, (hart, pc))) = started {
            self.start_hart(computer, hart, pc);
        }

        let inst = self.inst.take();
        let (raw, len) = inst.unwrap_or((0, 0));
        self.steps.push(Record {
            pc: self.pc,
            raw,
            len,
            hart: self.hart,
            registers: registers as u32,
            accesses: accesses as u32,
            depth: self.calls.depth(self.hart) as u32,
        });
        let trap = self.trap.take();
        if let Some(trap) = trap {
            self.traps.push((step as u32, trap));
        }
        let next = computer.pc_of(self.hart);
        let flow = match inst {
            Some((raw, _)) if trap.is_none() => self.flows.of(computer, raw),
            _ => Flow::Next,
        };
        let jump = Jump {
            hart: self.hart,
            pc: self.pc,
            len,
            next,
            flow,
            trap: trap.is_some(),
        };
        self.calls.follow(position, &jump, computer);
        if (jump.trap || flow != Flow::Next) && self.symbols.function_at(next).is_none() {
            let frame = self
                .calls
                .containing(self.hart, self.calls.depth(self.hart), position + 1);
            self.name(frame.func);
        }
        let moved = self.registers[registers..].iter().rev();
        let moved = moved.copied().find(|r| r.0 == self.stack_pointer);
        self.first = (
            self.registers.len(),
            self.accesses.len(),
            self.controls.len(),
        );
        if let Some((_, value)) = moved {
            self.move_stack(computer, step, value);
        }
    }

    /// Notes that the step that just completed has started a hart, and with it given
    /// all of its registers a value.
    fn start_hart<C: Computer>(&mut self, computer: &C, hart: u8, pc: u64) {
        let step = self.steps.len();
        let time = Time::after_step(step);
        for register in 0..self.registers_of_hart as u8 {
            let place = self.register_place(hart, register).expect("it exists");
            let value = computer.register_of(hart, register);
            self.register_values[place].push((time, value));
        }
        for (control, _) in computer.controls() {
            let control = computer.whole(control);
            let value = computer.control_of(hart, control).unwrap_or(0);
            let values = self
                .control_values
                .entry(control_key(hart, control))
                .or_default();
            if values.last().is_none_or(|last| last.0 != time) {
                values.push((time, value));
            }
        }
        let stack_pointer = computer.register_of(hart, self.stack_pointer);
        self.stacks.jump(hart, stack_pointer);
        self.calls.start_hart(hart, pc, self.base + step as u64 + 1);
        self.name(pc);
    }

    /// Remembers an entered function that has no symbol.
    fn name(&mut self, func: u64) {
        if self.symbols.function_at(func).is_none()
            && let Err(place) = self.unnamed.binary_search(&func)
        {
            self.unnamed.insert(place, func);
        }
    }

    /// The hart of the step `at`, or at the end, of the one that comes next.
    fn hart_at(&self, at: usize) -> u8 {
        self.steps.get(at).map_or(self.hart, |step| step.hart)
    }

    /// Where the values of a register are. `None` if there is none.
    fn register_place(&self, hart: u8, register: u8) -> Option<usize> {
        let place = usize::from(hart) * self.registers_of_hart + usize::from(register);
        let exists = usize::from(register) < self.registers_of_hart;
        (exists && place < self.register_values.len()).then_some(place)
    }

    /// The instruction by which the hart of a step last wrote a register before
    /// it.
    fn maker(&self, register: u8, step: usize) -> Option<usize> {
        let place = self.register_place(self.hart_at(step), register)?;
        let values = &self.register_values[place];
        let last = seen(values, Time::visible(step)).checked_sub(1)?;
        values[last].0.step()
    }

    fn step(&self, i: usize) -> Step {
        let record = &self.steps[i];
        let ends = self
            .steps
            .get(i + 1)
            .map_or((self.registers.len(), self.accesses.len()), |s| {
                (s.registers as usize, s.accesses as usize)
            });
        let at = i as u32;
        let controls = self.controls.partition_point(|c| c.0 < at);
        let disk = self.disk.partition_point(|d| d.0 < at);
        let trap = self.traps.binary_search_by_key(&at, |t| t.0).ok();
        let started = self.starts.binary_search_by_key(&at, |s| s.0).ok();
        Step {
            hart: record.hart,
            pc: record.pc,
            inst: (record.len > 0).then_some((record.raw, record.len)),
            registers: self.registers[record.registers as usize..ends.0].to_vec(),
            accesses: self.accesses[record.accesses as usize..ends.1].to_vec(),
            disk: self.disk[disk..]
                .iter()
                .take_while(|d| d.0 == at)
                .map(|d| d.1)
                .collect(),
            controls: self.controls[controls..]
                .iter()
                .take_while(|c| c.0 == at)
                .map(|&(_, control, value)| (control, value))
                .collect(),
            trap: trap.map(|t| self.traps[t].1),
            started: started.map(|s| self.starts[s].1),
            next: match self.moved.binary_search_by_key(&at, |m| m.0) {
                Ok(moved) => self.moved[moved].1,
                Err(_) => self.steps.get(i + 1).map_or(self.pc, |s| s.pc),
            },
        }
    }

    fn explain<C: Computer>(&self, computer: &C, i: usize) -> Explanation {
        let maker = |register| {
            let maker = &self.steps[self.maker(register, i)?];
            (maker.len > 0).then_some(maker.raw)
        };
        computer.explain(&self.step(i), &maker)
    }

    /// Follows the stack pointer, which step `i` changed to `value`.
    fn move_stack<C: Computer>(&mut self, computer: &C, i: usize, value: u64) {
        let pointer = Location::Register {
            hart: self.hart,
            index: self.stack_pointer,
        };
        let relative = self
            .explain(computer, i)
            .results
            .iter()
            .any(|(to, origin)| {
                *to == pointer
                    && matches!(origin, Derivation::Computed(from) if from.contains(&pointer))
            });
        // Loaded or built from nothing, it is another stack.
        if !relative {
            self.stacks.jump(self.hart, value);
        }
        self.stacks.grow(self.hart, value);
    }

    /// Notes the edits among events that `computer` has just seen, at the end.
    fn edits<C: Computer>(&mut self, computer: &C, events: &[(u64, Event<C::Input>)]) {
        let moves = |e: &(u64, Event<_>)| matches!(e.1, Event::Edit(Edit::Pc { .. }));
        if events.iter().any(moves) {
            self.keep_next();
        }
        for (_, event) in events {
            if let Event::Edit(edit) = event {
                self.edit(computer, edit);
            }
        }
        // Inputs may also give the turn to another hart.
        self.go_on(computer);
    }

    fn edit<C: Computer>(&mut self, computer: &C, edit: &Edit) {
        let time = Time::edit(self.steps.len());
        match *edit {
            Edit::Register {
                hart,
                index: register,
                value,
            } => {
                let place = self.register_place(hart, register).expect("it exists");
                self.register_values[place].push((time, value));
                if register == self.stack_pointer {
                    self.stacks.jump(hart, value);
                }
            }
            Edit::Control {
                hart,
                index: control,
                value: _,
            } => {
                let control = computer.whole(control);
                let value = computer.control_of(hart, control).unwrap_or(0);
                let values = self
                    .control_values
                    .entry(control_key(hart, control))
                    .or_default();
                values.push((time, value));
            }
            Edit::Pc { .. } => {}
            Edit::Memory { addr, ref bytes } => {
                let size = bytes.len() as u64;
                self.memory
                    .log(addr, size, time, |word| read_word(computer, word));
            }
        }
    }

    /// Remembers where the last step continued, before `pc` is about something
    /// else.
    fn keep_next(&mut self) {
        if let Some(last) = self.steps.len().checked_sub(1)
            && self.moved.last().is_none_or(|m| m.0 != last as u32)
        {
            self.moved.push((last as u32, self.pc));
        }
    }

    fn go_on<C: Computer>(&mut self, computer: &C) {
        let hart = computer.hart();
        if hart != self.hart {
            self.keep_next();
        }
        (self.hart, self.pc) = (hart, computer.pc_of(hart));
    }
}

impl<C: Computer> Observer<C> for Index {
    fn stop(&mut self, computer: &C) -> bool {
        if computer.position() > self.end() {
            self.commit(computer);
            self.pc = computer.pc_of(self.hart);
        }
        // Also without a step: what arrived here may have ended a turn.
        self.go_on(computer);
        false
    }
    // `hart` is never told here: in a replay, what arrives at a position is there
    // before the question.
    fn fetch(&mut self, _: u64, raw: u32, len: u8) {
        self.inst = Some((raw, len));
    }
    fn start_hart(&mut self, hart: u8, pc: u64) {
        self.starts.push((self.steps.len() as u32, (hart, pc)));
    }
    fn register(&mut self, index: u8, value: u64) {
        self.registers.push((index, value));
    }
    fn access(&mut self, access: Access) {
        self.accesses.push(access);
    }
    fn control(&mut self, index: u16, value: u64) {
        self.controls.push((self.steps.len() as u32, index, value));
    }
    fn disk(&mut self, moved: DiskTransfer) {
        self.disk.push((self.steps.len() as u32, moved));
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.trap = Some(trap);
    }
}

fn control_key(hart: u8, control: u16) -> u64 {
    u64::from(hart) << 16 | u64::from(control)
}

/// The word at `addr`, with zeros where there is no memory.
fn read_word<C: Computer>(computer: &C, addr: u64) -> u64 {
    let mut bytes = [0; 8];
    if !computer.read(addr, &mut bytes) {
        for (i, byte) in bytes.iter_mut().enumerate() {
            let mut one = [0];
            if computer.read(addr.wrapping_add(i as u64), &mut one) {
                *byte = one[0];
            }
        }
    }
    u64::from_le_bytes(bytes)
}

/// The registers and memory at one position of a trace.
pub struct State<'a, C: Computer> {
    trace: &'a Trace<C>,
    /// Relative to the start of the window.
    at: usize,
}

impl<C: Computer> Clone for State<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C: Computer> Copy for State<'_, C> {}

impl<C: Computer> State<'_, C> {
    /// The hart that makes the next step.
    pub fn hart(&self) -> u8 {
        self.trace.index.hart_at(self.at)
    }

    /// Address of the next instruction, which is that of [`hart`](Self::hart).
    pub fn pc(&self) -> u64 {
        let index = &self.trace.index;
        index.steps.get(self.at).map_or(index.pc, |s| s.pc)
    }

    /// Panics if there is no such register.
    pub fn register_of(&self, hart: u8, register: u8) -> u64 {
        let index = &self.trace.index;
        let place = index.register_place(hart, register);
        let values = &index.register_values[place.expect("there is such a register")];
        match seen(values, Time::visible(self.at)).checked_sub(1) {
            Some(last) => values[last].1,
            None => self.trace.start().register_of(hart, register),
        }
    }

    /// Fills `buf` from memory at `addr`. False if any byte is not memory.
    pub fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let there = self.trace.start().read(addr, buf);
        if there {
            let time = Time::visible(self.at);
            self.trace.index.memory.overlay(addr, buf, time);
        }
        there
    }
}

impl<C: Computer> Trace<C> {
    /// Indexes the steps from position `window.start` to `window.end`, at most
    /// 2^30 of them. `None` if they are not all in the recording, or if it was
    /// [cancelled](Recording::with_progress).
    pub fn new(
        recording: &Recording<C>,
        window: Range<u64>,
        symbols: Arc<Symbols>,
    ) -> Option<Self> {
        if window.start > window.end || window.end > recording.end() {
            return None;
        }
        let mut start = recording.at(window.start)?;
        start.freeze();
        let from_start = window.start == recording.start();
        let events = recording.events();
        let skipped = events.partition_point(|e| e.0 < window.start);
        let here = events[skipped..].partition_point(|e| e.0 == window.start);
        let events = events[skipped..skipped + here].to_vec();
        let mut trace = Self {
            index: Index::at_start(&start, &events, &symbols, from_start),
            symbols,
            from_start,
            events,
            applied: here,
            end: start.clone(),
            machines: vec![(start, here)],
            skipped,
        };
        trace.extend_to(recording, window.end);
        (trace.end() == window.end || trace.is_full()).then_some(trace)
    }

    /// Adds what has been recorded since, up to the present. `recording` must
    /// be the one that this trace was made from.
    ///
    /// [`end`](Self::end) tells how far it came: a window has at most 2^30
    /// steps, and this may be cancelled.
    pub fn extend(&mut self, recording: &Recording<C>) {
        self.extend_to(recording, recording.end());
    }

    fn is_full(&self) -> bool {
        self.index.steps.len() as u64 == MAX_STEPS
    }

    fn extend_to(&mut self, recording: &Recording<C>, to: u64) {
        let to = to.min(self.index.base + MAX_STEPS);
        let new = &recording.events()[self.skipped + self.events.len()..];
        let new = &new[..new.partition_point(|e| e.0 <= to)];
        self.events.extend_from_slice(new);

        let first = self.machines[0].0.clone();
        let end = std::mem::replace(&mut self.end, first);
        let mut replay = Replay::new(end, &self.events, self.applied, Some(recording));
        let mut until = replay.computer.position();
        loop {
            // The first time, only what arrived here since is new.
            replay.run(until, &mut self.index);
            let new = &self.events[self.applied..replay.next];
            if !new.is_empty() && self.index.steps.is_empty() {
                // What arrives at the start belongs to it.
                let (computer, events) = (&mut replay.computer, &self.events[..replay.next]);
                computer.freeze();
                self.index = Index::at_start(computer, events, &self.symbols, self.from_start);
                self.machines[0] = (computer.clone(), replay.next);
            } else {
                self.index.edits(&replay.computer, new);
            }
            self.applied = replay.next;
            let now = replay.computer.position();
            if now >= to || recording.is_cancelled() {
                break;
            }
            let last = self.machines.last().expect("the start").0.position();
            if now >= last + SPACING {
                replay.computer.freeze();
                self.machines.push((replay.computer.clone(), self.applied));
            }
            // In parts that end where events are, since these are indexed
            // between the steps.
            let next = self.events.get(self.applied).map_or(to, |e| e.0);
            until = to.min(next).min(now + SPACING);
        }
        self.end = replay.computer;
    }

    fn start(&self) -> &C {
        &self.machines[0].0
    }

    /// First position of the window.
    pub fn begin(&self) -> u64 {
        self.index.base
    }

    /// Last position of the window.
    pub fn end(&self) -> u64 {
        self.index.end()
    }

    /// The names it was given.
    pub fn symbols(&self) -> &Arc<Symbols> {
        &self.symbols
    }

    /// The offset of a position in the window.
    fn at(&self, position: u64) -> Option<usize> {
        let at = position.checked_sub(self.index.base)?;
        (position <= self.end()).then_some(at as usize)
    }

    fn position(&self, at: usize) -> u64 {
        self.index.base + at as u64
    }

    /// What the step from `position` did, if it is in the window.
    pub fn step(&self, position: u64) -> Option<Step> {
        let at = self.at(position)?;
        (at < self.index.steps.len()).then(|| self.index.step(at))
    }

    /// The state at a position in the window, looked up without executing
    /// anything.
    pub fn state(&self, position: u64) -> Option<State<'_, C>> {
        let at = self.at(position)?;
        Some(State { trace: self, at })
    }

    /// The whole machine at a position in the window, ready to run on by
    /// itself. This executes a few thousand steps.
    pub fn machine(&self, position: u64) -> Option<C> {
        self.at(position)?;
        let after = self
            .machines
            .partition_point(|m| m.0.position() <= position);
        let (computer, seen) = &self.machines[after - 1];
        let mut replay = Replay::new(computer.clone(), &self.events, *seen, None);
        replay.go(position);
        Some(replay.finish())
    }

    /// The value of a location at a position in the window. `None` if there is
    /// no such location. Memory can be read up to 8 bytes at a time.
    pub fn value(&self, location: Location, position: u64) -> Option<u64> {
        let state = self.state(position)?;
        match location {
            Location::Register {
                hart,
                index: register,
            } => {
                let exists = self.index.register_place(hart, register).is_some();
                exists.then(|| state.register_of(hart, register))
            }
            Location::Control {
                hart,
                index: control,
            } => {
                let machine = self.machine(position)?;
                (hart < machine.harts()).then(|| machine.control_of(hart, control))?
            }
            Location::Memory { addr, size } => {
                let mut bytes = [0; 8];
                let buf = bytes.get_mut(..usize::from(size))?;
                (size > 0 && state.read(addr, buf)).then(|| u64::from_le_bytes(bytes))
            }
        }
    }

    fn accesses(&self, step: usize) -> &[Access] {
        let first = self.index.steps[step].accesses as usize;
        let next = self.index.steps.get(step + 1);
        let end = next.map_or(self.index.accesses.len(), |s| s.accesses as usize);
        &self.index.accesses[first..end]
    }

    /// Whether what happened at `time` left a value in some of these bytes.
    fn writes_memory(&self, time: Time, addr: u64, size: u8) -> bool {
        let location = Location::Memory { addr, size };
        match time.step() {
            Some(step) => {
                let mut accesses = self.accesses(step).iter();
                accesses.any(|access| location.written_by(access))
            }
            None => {
                let position = self.position(time.at());
                let first = self.events.partition_point(|e| e.0 < position);
                self.events[first..]
                    .iter()
                    .take_while(|e| e.0 == position)
                    .any(|(_, event)| matches!(event, Event::Edit(e) if location.changed_by(e, self.start())))
            }
        }
    }

    fn last_time(&self, location: Location, at: usize) -> Option<Time> {
        let visible = Time::visible(at);
        let location = location.whole(self.start());
        let last = |values: &[(Time, u64)]| {
            let last = seen(values, visible).checked_sub(1)?;
            Some(values[last].0)
        };
        match location {
            Location::Register {
                hart,
                index: register,
            } => last(&self.index.register_values[self.index.register_place(hart, register)?]),
            Location::Control {
                hart,
                index: control,
            } => last(self.index.control_values.get(&control_key(hart, control))?),
            Location::Memory { addr, size } => self
                .index
                .memory
                .overlapping(addr, size.into())
                .filter_map(|values| {
                    let times = values[..seen(values, visible)].iter().rev();
                    times
                        .map(|v| v.0)
                        .find(|&time| self.writes_memory(time, addr, size))
                })
                .max(),
        }
    }

    /// What gave `location` the value it has at `position`; for memory, any
    /// byte of it. `None` if that is not in the window.
    ///
    /// [`WrittenBy::Earlier`] means that it was not written in the window. The
    /// [recording](Recording::last_write) can tell more then.
    pub fn last_write(&self, location: Location, position: u64) -> Option<WrittenBy> {
        let time = self.last_time(location, self.at(position)?);
        Some(match time {
            Some(time) => {
                let edit = WrittenBy::Edit(self.position(time.at()));
                time.step()
                    .map_or(edit, |i| WrittenBy::Step(self.position(i)))
            }
            None if self.from_start => WrittenBy::Initial,
            None => WrittenBy::Earlier,
        })
    }

    /// Steps in the window that wrote the location, or for memory any byte of
    /// it, ascending. A write of the value already there counts.
    pub fn writes(&self, location: Location) -> Vec<u64> {
        let steps = |values: &[(Time, u64)]| -> Vec<u64> {
            let steps = values.iter().filter_map(|v| v.0.step());
            steps.map(|i| self.position(i)).collect()
        };
        match location.whole(self.start()) {
            Location::Register {
                hart,
                index: register,
            } => {
                let place = self.index.register_place(hart, register);
                place.map_or(vec![], |place| steps(&self.index.register_values[place]))
            }
            Location::Control {
                hart,
                index: control,
            } => {
                let values = self.index.control_values.get(&control_key(hart, control));
                values.map_or(vec![], |values| steps(values))
            }
            Location::Memory { addr, size } => {
                let words = self.index.memory.overlapping(addr, size.into());
                let mut steps: Vec<_> = words
                    .flatten()
                    .filter(|v| self.writes_memory(v.0, addr, size))
                    .filter_map(|v| v.0.step())
                    .map(|i| self.position(i))
                    .collect();
                // A write across two words is listed under both.
                steps.sort_unstable();
                steps.dedup();
                steps
            }
        }
    }

    /// Follows the value held at `position` back through copies to where it was
    /// made. Empty if the location does not exist.
    ///
    /// Only data is followed, not the addresses or branches that decided about
    /// a write. The walk stops after 256 hops. If the last one is a
    /// [`Via::Copy`], there is more: ask again with that hop's location and
    /// position.
    pub fn origin(&self, location: Location, position: u64) -> Vec<Hop> {
        let mut hops = vec![];
        let mut next = self.at(position).map(|at| (location, at));
        while let Some((location, at)) = next
            && hops.len() < MAX_HOPS
            && let Some(value) = self.value(location, self.position(at))
        {
            let (arrived, step, via, source) = self.arrival(location, at);
            hops.push(Hop {
                position: self.position(arrived),
                step: step.map(|step| self.position(step)),
                location,
                value,
                via,
            });
            next = source;
        }
        hops
    }

    /// When, by which step and how the value held at `at` got there, and for a
    /// copy, where and when to find the original.
    fn arrival(
        &self,
        location: Location,
        at: usize,
    ) -> (usize, Option<usize>, Via, Option<(Location, usize)>) {
        let time = self.last_time(location, at);
        if let Location::Memory { addr, size } = location
            && let Some(parts) = self.separate_writers(addr, size, at)
        {
            let at = time.map_or(0, Time::at);
            let step = time.and_then(Time::step);
            return (at, step, self.computed(at, &parts), None);
        }
        if let Location::Control {
            hart,
            index: control,
        } = location.whole(self.start())
        {
            let value = self.value(
                Location::Control {
                    hart,
                    index: control,
                },
                self.position(at),
            );
            let written = time.and_then(|time| {
                let values = &self.index.control_values[&control_key(hart, control)];
                Some(values[seen(values, time).checked_sub(1)?].1)
            });
            if written.or(self.start().control_of(hart, control)) != value {
                return (at, None, Via::Machine, None);
            }
        }
        let Some(time) = time else {
            let via = if self.from_start {
                Via::Initial
            } else {
                Via::Earlier
            };
            return (0, None, via, None);
        };
        let Some(i) = time.step() else {
            return (time.at(), None, Via::Edited, None);
        };
        let (via, source) = self.effect(location, i);
        (time.at(), Some(i), via, source)
    }

    fn computed(&self, at: usize, from: &[Location]) -> Via {
        let at = self.position(at);
        let value = |&location| Some((location, self.value(location, at)?));
        let sources = from.iter().filter_map(value).collect();
        Via::Computed { at, sources }
    }

    /// How step `i` made the value it left in a location.
    fn effect(&self, location: Location, i: usize) -> (Via, Option<(Location, usize)>) {
        let results = self.index.explain(self.start(), i).results;
        let holder = location.whole(self.start());
        let part = results
            .iter()
            .find(|(to, _)| *to != location && to.whole(self.start()) == holder);
        if let (Location::Control { .. }, Some((_, origin))) = (location, part) {
            // Written under another name, which stands for other parts of it.
            let mut from = match origin {
                Derivation::Copy(from) => vec![*from],
                Derivation::Computed(from) => from.clone(),
                _ => vec![],
            };
            if !from.contains(&holder) {
                from.push(holder);
            }
            return (self.computed(i, &from), None);
        }
        let hit = results
            .into_iter()
            .rev()
            .find(|(to, _)| match (*to, location) {
                (Location::Memory { addr: a, size: m }, Location::Memory { addr: b, size: n }) => {
                    overlap((a, m.into()), (b, n.into()))
                }
                (to, location) => to == location,
            });
        // Traps and devices write without an instruction that says so.
        let Some((to, origin)) = hit else {
            let mut accesses = self.accesses(i).iter();
            let by_device =
                accesses.any(|a| a.kind == AccessKind::Transfer && location.written_by(a));
            return (if by_device { Via::Device } else { Via::Machine }, None);
        };
        // A copy keeps the low bytes; bytes further up are a part of the value.
        let starts_lower = match (to, location) {
            (Location::Memory { addr: a, .. }, Location::Memory { addr: b, .. }) => a != b,
            _ => false,
        };
        match origin {
            Derivation::Constant => (Via::Constant, None),
            Derivation::Input => {
                let position = self.position(i);
                let index = self.index.inputs.partition_point(|&at| at < position);
                (Via::Input { index }, None)
            }
            Derivation::Device => (Via::Device, None),
            Derivation::Copy(from) if starts_lower => (self.computed(i, &[from]), None),
            Derivation::Copy(from) => (Via::Copy, Some((from, i))),
            Derivation::CopyBefore { shifted, from } => {
                let maker = self.index.maker(shifted, i);
                let from = maker.map(|maker| {
                    (
                        Location::Register {
                            hart: self.index.steps[i].hart,
                            index: from,
                        },
                        maker,
                    )
                });
                (Via::Copy, from)
            }
            Derivation::Computed(from) => (self.computed(i, &from), None),
        }
    }

    /// The parts of a memory range by the write that left them, or `None` if a
    /// single write, or none, accounts for all of it.
    fn separate_writers(&self, addr: u64, size: u8, at: usize) -> Option<Vec<Location>> {
        let mut parts: Vec<(Option<Time>, u64, u8)> = vec![];
        for byte in (addr..).take(size.into()) {
            let one = Location::Memory {
                addr: byte,
                size: 1,
            };
            let time = self.last_time(one, at);
            match parts.last_mut() {
                Some((last, _, len)) if *last == time => *len += 1,
                _ => parts.push((time, byte, 1)),
            }
        }
        let place = |(_, addr, size)| Location::Memory { addr, size };
        (parts.len() > 1).then(|| parts.into_iter().map(place).collect())
    }

    /// What the step from `position` read, with the values it saw: registers,
    /// then memory. Constants and inputs are left out.
    pub fn sources(&self, position: u64) -> Vec<(Location, u64)> {
        let Some(at) = self.at(position).filter(|&at| at < self.index.steps.len()) else {
            return vec![];
        };
        let reads = self.index.explain(self.start(), at).reads;
        let value = |location| Some((location, self.value(location, position)?));
        reads.into_iter().filter_map(value).collect()
    }

    /// The last step in the window before `position` for which `condition`
    /// holds.
    pub fn rfind(&self, position: u64, mut condition: impl FnMut(&Step) -> bool) -> Option<u64> {
        let before = position.min(self.end()).saturating_sub(self.index.base);
        (0..before as usize)
            .rev()
            .find(|&i| condition(&self.index.step(i)))
            .map(|i| self.position(i))
    }

    /// Steps from the instruction at `pc`, ascending.
    pub fn visits(&self, pc: u64) -> &[u64] {
        self.index.visits.get(&pc).map_or(&[], Vec::as_slice)
    }

    /// Steps that stored to memory, ascending.
    pub fn stores(&self) -> &[u64] {
        &self.index.stores
    }

    /// Addresses of the 8-byte words that the window wrote to, ascending.
    pub fn written_words(&self) -> Vec<u64> {
        self.index.memory.words()
    }

    /// Steps that read something from outside the machine, ascending.
    pub fn inputs(&self) -> &[u64] {
        &self.index.inputs
    }

    /// Steps that printed a character, ascending.
    pub fn outputs(&self) -> &[u64] {
        &self.index.outputs
    }

    /// Steps that ended in an exception or were interrupts, ascending.
    pub fn traps(&self) -> impl Iterator<Item = (u64, Trap)> {
        let traps = self.index.traps.iter();
        traps.map(|&(step, trap)| (self.position(step as usize), trap))
    }

    /// The deepest nesting of calls in the window, on any hart. See [`frames`](Self::frames).
    pub fn max_depth(&self) -> usize {
        self.index.calls.max_depth(self.end())
    }

    fn closed(&self, frame: &Frame) -> Frame {
        Frame {
            end: frame.end.min(self.end()),
            ..*frame
        }
    }

    /// Calls of a hart at one nesting depth, by start. Depth 0 is what is around
    /// all calls. A call that is still open ends with the window for now. Between
    /// its first step and its end, other harts make steps, too. Empty if there is
    /// no such hart.
    pub fn frames(&self, hart: u8, depth: usize) -> impl ExactSizeIterator<Item = Frame> {
        let frames = self.index.calls.at_depth(hart, depth);
        // A call by the last step has no steps of its own yet.
        let begun = frames.partition_point(|frame| frame.start < self.end());
        let begun = begun.max(usize::from(depth == 0).min(frames.len()));
        frames[..begun].iter().map(|frame| self.closed(frame))
    }

    /// The frame of the step from `position`, with its depth; at the end, of the
    /// step that comes next. Positions outside the window count as its closest
    /// one.
    pub fn frame_at(&self, position: u64) -> (usize, Frame) {
        self.frame_of(self.next_hart(position), position)
    }

    /// The frame that a hart is in at `position`, with its depth, whether or not
    /// it makes the step from there. Panics if there is no such hart.
    pub fn frame_of(&self, hart: u8, position: u64) -> (usize, Frame) {
        assert!(hart < self.start().harts(), "there is no hart {hart}");
        let position = position.clamp(self.index.base, self.end());
        // Only its own steps lead a hart into calls and out of them.
        let steps = &self.index.steps[(position - self.index.base) as usize..];
        let step = steps.iter().find(|step| step.hart == hart);
        let depth = step.map_or(self.index.calls.depth(hart), |s| s.depth as usize);
        (depth, self.containing(hart, depth, position))
    }

    /// The hart that makes the step from a position, or the next one at the end.
    fn next_hart(&self, position: u64) -> u8 {
        let position = position.clamp(self.index.base, self.end());
        self.index.hart_at((position - self.index.base) as usize)
    }

    fn containing(&self, hart: u8, depth: usize, position: u64) -> Frame {
        self.closed(&self.index.calls.containing(hart, depth, position))
    }

    /// The frames that are open at `position` on the hart that makes the step from
    /// there, outermost first. If the first
    /// one is [partial](Frame::partial), it has callers that are not known.
    pub fn call_stack(&self, position: u64) -> Vec<Frame> {
        self.call_stack_of(self.next_hart(position), position)
    }

    /// The frames that are open at `position` on a hart, whether or not it makes
    /// the step from there. Panics if there is no such hart.
    pub fn call_stack_of(&self, hart: u8, position: u64) -> Vec<Frame> {
        let (depth, innermost) = self.frame_of(hart, position);
        let frames = 0..=depth;
        frames
            .map(|depth| self.containing(innermost.hart, depth, innermost.start))
            .collect()
    }

    /// The function containing `addr`. Without a symbol, it is named after the
    /// closest entry before `addr` that was called in this window.
    pub fn function_name(&self, addr: u64) -> String {
        if let Some(function) = self.symbols.function_at(addr) {
            return function.name.clone();
        }
        let unnamed = &self.index.unnamed;
        let before = unnamed.partition_point(|&f| f <= addr);
        match (self.symbols.code_at(addr), unnamed[..before].last()) {
            (Some(code), Some(entry)) if code.contains(entry) => format!("fn_{entry:x}"),
            _ => format!("{addr:#x}"),
        }
    }

    /// The next or previous position in the same function that is not inside a
    /// call from it, or the one in its caller where it returns to. Other
    /// threads are passed over. Ends with the window.
    ///
    /// The position is one from which the thread makes a step, on whichever hart.
    /// [`Execution::step_over`](super::Execution::step_over) stops before that, right
    /// after the step that led there, when it is perhaps not the turn of that
    /// hart.
    pub fn step_over(&self, position: u64, forward: bool) -> u64 {
        self.step_over_of(self.next_hart(position), position, forward)
    }

    /// As [`step_over`](Self::step_over), for the thread that a hart runs at
    /// `position`, where another one may make the step. Panics if there is no such
    /// hart.
    pub fn step_over_of(&self, hart: u8, position: u64, forward: bool) -> u64 {
        let (depth, frame) = self.frame_of(hart, position);
        self.travel(position, forward, frame.thread, depth)
    }

    /// The position after the present call returned, or the one before it was
    /// made. Ends with the window.
    pub fn step_out(&self, position: u64, forward: bool) -> u64 {
        self.step_out_of(self.next_hart(position), position, forward)
    }

    /// As [`step_out`](Self::step_out), for the thread that a hart runs at
    /// `position`. Panics if there is no such hart.
    pub fn step_out_of(&self, hart: u8, position: u64, forward: bool) -> u64 {
        let (depth, frame) = self.frame_of(hart, position);
        match depth.checked_sub(1) {
            Some(caller) => self.travel(position, forward, frame.thread, caller),
            None if forward => self.end(),
            None => self.index.base,
        }
    }

    /// The closest position in one direction that is in `thread` and at most as
    /// deep as `depth`.
    fn travel(&self, position: u64, forward: bool, thread: u32, depth: usize) -> u64 {
        let (first, end) = (self.index.base, self.end());
        let mut to = if forward {
            position.saturating_add(1)
        } else {
            position.min(end).saturating_sub(1)
        };
        let harts = 0..self.start().harts();
        let past = |start: u64| start.checked_sub(1).filter(|&to| to >= first);
        while (first..end).contains(&to) {
            let bottom = |hart| self.containing(hart, 0, to);
            let runs = harts.clone().find(|&hart| bottom(hart).thread == thread);
            // What is to be passed over: until a hart changes its thread, a call as
            // a whole, or the step of another hart.
            let around = match runs {
                None if forward => harts.clone().map(|hart| bottom(hart).end).min(),
                None => harts.clone().map(|hart| bottom(hart).start).max(),
                Some(hart) => {
                    let inner = self.index.calls.at_depth(hart, depth + 1);
                    let begun = inner.partition_point(|frame| frame.start <= to);
                    let inner = inner[..begun].last().filter(|frame| to < frame.end);
                    match inner {
                        Some(call) => Some(if forward { call.end } else { call.start }),
                        None if self.index.hart_at((to - first) as usize) == hart => break,
                        None => Some(if forward { to + 1 } else { to }),
                    }
                }
            };
            let around = around.expect("there is a hart");
            to = match forward {
                true => around,
                false => match past(around) {
                    Some(to) => to,
                    None => return first,
                },
            };
        }
        to.clamp(first, end)
    }

    /// Whether `addr` is in a range that a stack pointer moved through, also if
    /// the program reserved that range as a named object.
    pub fn is_stack(&self, addr: u64) -> bool {
        self.index.stacks.ranges.iter().any(|r| r.contains(&addr))
    }
}
