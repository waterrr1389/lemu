//! What a `Machine` of Python does, written once for every kind of machine.

use crate::{
    arguments::{self, Address, OneOrMany, Range},
    kind::Kind,
    results::{Difference, Instruction, Screen, Step, Stop, Stopped, Write},
};
use lemu::{
    Breakpoints, Edit, Execution, Location, Lookout, Observer, OnHart, Program, Saved, Source,
    riscv::nemu::key_code,
};
use pyo3::{
    exceptions::{PyIndexError, PyKeyError, PyValueError},
    prelude::*,
};
use std::sync::Arc;

/// Steps between two looks for signals such as Ctrl-C, some tenths of a second.
const SLICE: u64 = 1 << 25;

/// An execution of one kind of machine, with what it was made from.
#[derive(Clone)]
pub struct Inner<C: Kind> {
    pub source: Arc<Source>,
    program: Arc<Program>,
    run: Execution<C>,
    /// Where a run with these breakpoints ended because the machine waits. What comes
    /// next may wake a hart that stands at one of them, which only this lookout counts.
    waited: Option<(u64, Breakpoints, Lookout)>,
}

pub fn refuse(error: String) -> PyErr {
    PyValueError::new_err(error)
}

fn unknown(name: &str) -> PyErr {
    PyKeyError::new_err(format!("there is no register {name}"))
}

impl<C: Kind> Inner<C> {
    /// A new machine about to execute the program of `source`.
    pub fn new(source: Source) -> PyResult<Self> {
        let (program, machine) = source.machine().map_err(refuse)?;
        Ok(Self {
            source: Arc::new(source),
            program: Arc::new(program),
            run: Execution::new(machine),
            waited: None,
        })
    }

    /// The machine of a saved execution, at the position that was saved.
    pub fn open(py: Python<'_>, saved: Saved, limit: u64) -> PyResult<Self> {
        let (program, run) = py.detach(|| saved.open(limit)).map_err(refuse)?;
        let position = saved.position;
        let machine = Self {
            source: Arc::new(saved.source),
            program: Arc::new(program),
            run,
            waited: None,
        };
        machine.fork(py, Some(position))
    }

    pub fn machine(&self) -> &C {
        self.run.machine()
    }

    fn on(&self, hart: u8) -> OnHart<'_, C> {
        OnHart::new(self.machine(), hart)
    }

    /// The hart that is meant if nobody says which. The one that makes the next step
    /// is another one after every turn, so with several harts there is none.
    pub fn only_hart(&self) -> PyResult<u8> {
        match self.machine().harts() {
            1 => Ok(0),
            harts => Err(refuse(format!(
                "this machine has {harts} harts: say which one, as in machine.harts[0]"
            ))),
        }
    }

    fn known_hart(&self, hart: Option<u8>) -> PyResult<u8> {
        let harts = self.machine().harts();
        match hart {
            Some(hart) if hart >= harts => {
                Err(PyIndexError::new_err(format!("there is no hart {hart}")))
            }
            Some(hart) => Ok(hart),
            None => self.only_hart(),
        }
    }

    fn resolve(&self, addr: Address) -> PyResult<u64> {
        addr.resolve(&self.program.symbols)
    }

    /// The register with this name.
    fn register(&self, name: &str) -> Option<u8> {
        let names = self.machine().isa().registers;
        names.iter().position(|&n| n == name).map(|i| i as u8)
    }

    fn edit(&mut self, edit: Edit) -> PyResult<()> {
        // The next run starts where a hart is put, and does not count a breakpoint there.
        if matches!(edit, Edit::Pc { .. }) {
            self.waited = None;
        }
        self.run.edit(edit).map_err(refuse)
    }

    /// Where a hart is, by name if the place has one.
    pub fn place(&self, hart: u8) -> String {
        let pc = self.machine().pc_of(hart);
        let label = self.program.symbols.label(pc);
        label.unwrap_or_else(|| format!("{pc:#x}"))
    }

    /// Runs in slices, so that the interpreter can react to signals and other
    /// threads can work.
    fn drive(
        &mut self,
        py: Python<'_>,
        limit: Option<u64>,
        observer: &mut (impl Observer<C> + Send),
    ) -> PyResult<lemu::Stop<C::Trap>> {
        let end = limit.map_or(u64::MAX, |limit| self.run.position().saturating_add(limit));
        loop {
            let left = end - self.run.position();
            let run = &mut self.run;
            let stop = py.detach(|| run.run_with(left.min(SLICE), observer));
            if stop != lemu::Stop::Limit || self.run.position() == end {
                return Ok(stop);
            }
            py.check_signals()?;
        }
    }

    /// Lets arrive what was scheduled for this position. A turn that is given to a
    /// hart decides whose step comes next.
    pub fn receive(&mut self) {
        let _ = self.run.run(0);
    }

    fn send(&mut self, input: C::Input, at: Option<u64>) -> PyResult<()> {
        let now = self.run.position();
        let taken = match at {
            Some(at) if at < now => {
                let message = format!("position {at} is past; fork the machine there");
                return Err(refuse(message));
            }
            Some(at) => self.run.schedule(at, input),
            None => self.run.send(input),
        };
        if taken {
            Ok(())
        } else {
            let board = &self.source.board;
            Err(refuse(format!("nothing on the {board} board takes this")))
        }
    }

    fn text(&self, raw: u32, addr: u64) -> String {
        let symbols = &self.program.symbols;
        let label = |to| symbols.label(to);
        self.machine().disassemble(raw, addr, label).to_string()
    }

    fn describe(&self, step: lemu::Step, position: u64) -> Step {
        let text = step.inst.map(|(raw, _)| self.text(raw, step.pc));
        Step::new(step, position, text, self.machine())
    }

    /// Instructions from `addr` on, or those that a hart sees at its program counter.
    pub fn instructions(
        &self,
        from: Result<Address, u8>,
        count: usize,
    ) -> PyResult<Vec<Instruction>> {
        let machine = self.machine();
        let on = from.as_ref().err().map(|&hart| self.on(hart));
        let mut addr = match from {
            Ok(addr) => self.resolve(addr)?,
            Err(hart) => self.on(hart).pc(),
        };
        // Halves of an instruction may be in different pages.
        let half = |addr: u64, bytes: &mut [u8]| {
            let place = match on {
                Some(on) => on.page(addr).map(|page| page.addr),
                None => Some(addr),
            };
            place.is_some_and(|place| machine.read(place, bytes))
        };
        let mut found = vec![];
        while found.len() < count {
            let mut bytes = [0; 4];
            let mut read = half(addr, &mut bytes[..2]);
            let size = machine.instruction_len(u16::from_le_bytes([bytes[0], bytes[1]]));
            if read && size == 4 {
                read = half(addr.wrapping_add(2), &mut bytes[2..]);
            }
            if !read {
                return Err(PyIndexError::new_err(format!(
                    "there is no instruction at {addr:#x}"
                )));
            }
            let raw = u32::from_le_bytes(bytes);
            found.push(Instruction {
                addr,
                size,
                raw,
                text: self.text(raw, addr),
            });
            addr = addr.wrapping_add(size.into());
        }
        Ok(found)
    }

    /// `before`, or the present, if it is not later than that.
    fn past(&self, before: Option<u64>) -> PyResult<u64> {
        let now = self.run.position();
        match before {
            Some(before) if before > now => Err(PyIndexError::new_err(format!(
                "the machine has not reached position {before}"
            ))),
            before => Ok(before.unwrap_or(now)),
        }
    }

    /// What a saved execution calls the instruction set.
    pub fn instruction_set(&self) -> &'static str {
        C::INSTRUCTION_SET
    }

    /// Bits of a register.
    pub fn bits(&self) -> u32 {
        u32::from(self.machine().isa().word) * 8
    }

    pub fn position(&self) -> u64 {
        self.run.position()
    }

    pub fn pc_of(&self, hart: u8) -> u64 {
        self.machine().pc_of(hart)
    }

    pub fn set_pc_of(&mut self, hart: u8, value: Address) -> PyResult<()> {
        let value = self.resolve(value)?;
        self.edit(Edit::Pc { hart, value })
    }

    pub fn read(&self, addr: Address, size: usize) -> PyResult<Vec<u8>> {
        let addr = self.resolve(addr)?;
        let outside = || PyIndexError::new_err(format!("{size} bytes at {addr:#x} are not RAM"));
        // Before room is made for them.
        let end = addr.checked_add(size as u64).ok_or_else(outside)?;
        let mut memory = self.machine().memory();
        if !memory.any(|ram| ram.start <= addr && end <= ram.end) {
            return Err(outside());
        }
        let mut bytes = vec![0; size];
        if !self.machine().read(addr, &mut bytes) {
            return Err(outside());
        }
        Ok(bytes)
    }

    pub fn translate_of(&self, hart: u8, addr: Address) -> PyResult<Option<u64>> {
        Ok(self.on(hart).translate(self.resolve(addr)?))
    }

    pub fn write(&mut self, addr: Address, data: Vec<u8>) -> PyResult<()> {
        let addr = self.resolve(addr)?;
        let edit = Edit::Memory { addr, bytes: data };
        self.run.edit(edit).map_err(PyIndexError::new_err)
    }

    pub fn step(&mut self) -> PyResult<Step> {
        self.receive();
        let position = self.run.position();
        let hart = self.machine().hart();
        let mut step = lemu::Step {
            hart,
            pc: self.machine().pc_of(hart),
            ..Default::default()
        };
        match self.run.run_with(1, &mut step) {
            lemu::Stop::Limit => {
                step.next = self.machine().pc_of(step.hart);
                Ok(self.describe(step, position))
            }
            stop => Err(Stopped::new_err(Stop::new(stop, self.run.position()))),
        }
    }

    /// Runs until the program ends, cannot go on or reaches one of the places.
    pub fn run(
        &mut self,
        py: Python<'_>,
        limit: Option<u64>,
        code: OneOrMany<Address>,
        reads: OneOrMany<Range>,
        writes: OneOrMany<Range>,
    ) -> PyResult<Stop> {
        let places = arguments::breakpoints(&self.program.symbols, code, reads, writes)?;
        if places.is_empty() {
            let stop = self.drive(py, limit, &mut ())?;
            return Ok(Stop::new(stop, self.run.position()));
        }
        self.receive();
        let here = self.run.position();
        let mut lookout = match self.waited.take() {
            Some((at, before, lookout)) if at == here && before == places => lookout,
            _ => places.lookout(self.machine()),
        };
        let stop = self.drive(py, limit, &mut lookout)?;
        if lookout.hit().is_none() && matches!(stop, lemu::Stop::Waiting(_)) {
            self.waited = Some((self.run.position(), places, lookout.clone()));
        }
        Ok(match lookout.hit() {
            Some(hit) => Stop::hit(hit),
            None => Stop::new(stop, self.run.position()),
        })
    }

    /// One step of a run that goes on until a condition holds, which is looked at
    /// before each step and was `met` or not. The stop, if the run ends here.
    pub fn advance(&mut self, met: bool, start: u64, limit: Option<u64>) -> Option<Stop> {
        let position = self.run.position();
        let stop = if met {
            lemu::Stop::Met
        } else if limit.is_some_and(|limit| position.saturating_sub(start) >= limit) {
            lemu::Stop::Limit
        } else {
            match self.run.run(1) {
                lemu::Stop::Limit => return None,
                stop => stop,
            }
        };
        Some(Stop::new(stop, self.run.position()))
    }

    pub fn send_serial(&mut self, bytes: Vec<u8>, at: Option<u64>) -> PyResult<()> {
        let mut bytes = bytes.into_iter();
        bytes.try_for_each(|byte| self.send(C::serial(byte), at))
    }

    pub fn send_key(&mut self, name: &str, down: bool, at: Option<u64>) -> PyResult<()> {
        let code = key_code(name).ok_or_else(|| refuse(format!("there is no key {name}")))?;
        self.send(C::key(code, down), at)
    }

    pub fn send_interrupt(
        &mut self,
        number: u8,
        hart: Option<u8>,
        at: Option<u64>,
    ) -> PyResult<()> {
        let hart = match C::INTERRUPT_WITHOUT_HART {
            Some(reason) if hart.is_some() => return Err(refuse(reason.into())),
            Some(_) => 0,
            None => self.known_hart(hart)?,
        };
        self.send(C::interrupt(hart, number), at)
    }

    pub fn give_turn(&mut self, hart: u8, steps: u64, at: Option<u64>) -> PyResult<()> {
        let hart = self.known_hart(Some(hart))?;
        arguments::turns(self.machine().harts(), None, None)?;
        if steps == 0 {
            return Err(refuse("a turn has at least one step".into()));
        }
        self.send(C::turn(hart, steps), at)
    }

    pub fn set_turns(
        &mut self,
        turns: Option<u32>,
        seed: Option<u64>,
        at: Option<u64>,
    ) -> PyResult<()> {
        let turns = arguments::turns(self.machine().harts(), turns, seed)?;
        self.send(C::turns(turns), at)
    }

    pub fn answer(&mut self, values: Vec<i128>) -> PyResult<()> {
        for value in values {
            let bytes = arguments::number_bytes(value, 8)?;
            let value = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
            if !self.run.provide(C::answer(value)) {
                return Err(refuse("nothing in this machine asks for values".into()));
            }
        }
        Ok(())
    }

    pub fn output(&self) -> &[u8] {
        self.run.recording().output()
    }

    pub fn screen(&self) -> Option<Screen> {
        self.machine().screen().map(Screen)
    }

    pub fn fork(&self, py: Python<'_>, at: Option<u64>) -> PyResult<Self> {
        let run = match at {
            None => self.run.clone(),
            Some(at) => py.detach(|| self.run.fork_at(at)).ok_or_else(|| {
                let now = self.run.position();
                PyIndexError::new_err(format!("the past of the machine is 0 to {now}, not {at}"))
            })?,
        };
        Ok(Self {
            source: self.source.clone(),
            program: self.program.clone(),
            waited: self.waited.clone().filter(|w| w.0 == run.position()),
            run,
        })
    }

    pub fn forget_schedule(&mut self) {
        self.run.forget_schedule();
    }

    pub fn set_snapshot_memory(&mut self, bytes: u64) {
        self.run.set_memory(bytes);
    }

    /// What `Recording::set_memory` limits: for each snapshot of the past but the
    /// first, what it does not share with the one before it.
    pub fn snapshot_bytes(&self) -> u64 {
        let mut snapshots = self.run.recording().snapshots();
        let mut before = snapshots.next();
        let mut bytes = 0;
        for snapshot in snapshots {
            bytes += before.map_or(0, |before| snapshot.unshared(before));
            before = Some(snapshot);
        }
        bytes
    }

    pub fn last_write(
        &self,
        py: Python<'_>,
        place: Range,
        before: Option<u64>,
        hart: Option<u8>,
    ) -> PyResult<Write> {
        let before = self.past(before)?;
        let location = match place {
            Range::Byte(Address::Name(ref name)) if self.register(name).is_some() => {
                Location::Register {
                    hart: self.known_hart(hart)?,
                    index: self.register(name).unwrap_or_default(),
                }
            }
            _ if hart.is_some() => {
                return Err(refuse("all harts have the same memory".into()));
            }
            place => {
                let (addr, size) = place.resolve(&self.program.symbols)?;
                let size = u8::try_from(size)
                    .map_err(|_| refuse("last_write looks at up to 255 bytes".into()))?;
                Location::Memory { addr, size }
            }
        };
        let recording = self.run.recording();
        let found = py.detach(|| recording.last_write(location, before));
        let (kind, position) = match found {
            Some(lemu::WrittenBy::Step(position)) => ("step", position),
            Some(lemu::WrittenBy::Edit(position)) => ("edit", position),
            Some(lemu::WrittenBy::Initial | lemu::WrittenBy::Earlier) | None => {
                ("start", recording.start())
            }
        };
        Ok(Write { kind, position })
    }

    pub fn last_hit(
        &self,
        py: Python<'_>,
        code: OneOrMany<Address>,
        reads: OneOrMany<Range>,
        writes: OneOrMany<Range>,
        before: Option<u64>,
    ) -> PyResult<Option<u64>> {
        let before = self.past(before)?;
        let places = arguments::breakpoints(&self.program.symbols, code, reads, writes)?;
        let recording = self.run.recording();
        let hit = py.detach(|| recording.last_hit(before, &places));
        Ok(hit.map(|hit| hit.step))
    }

    pub fn step_at(&self, py: Python<'_>, position: u64) -> PyResult<Step> {
        let recording = self.run.recording();
        let step = (position < recording.end())
            .then(|| py.detach(|| recording.at(position)))
            .flatten()
            .and_then(|mut machine| lemu::Step::take(&mut machine).ok());
        step.map(|step| self.describe(step, position))
            .ok_or_else(|| PyIndexError::new_err(format!("no step was made from {position}")))
    }

    pub fn compare(&self, py: Python<'_>, other: &Self) -> PyResult<Difference> {
        let (a, b) = (self.machine(), other.machine());
        if a.isa().word != b.isa().word {
            return Err(refuse(
                "a 32-bit and a 64-bit machine cannot be compared".into(),
            ));
        }
        if a.harts() != b.harts() {
            return Err(refuse(
                "machines with different numbers of harts cannot be compared".into(),
            ));
        }
        Ok(py.detach(|| Difference::between(a, b)))
    }

    pub fn address(&self, name: &str) -> PyResult<u64> {
        arguments::find(&self.program.symbols, name)
    }

    pub fn label(&self, addr: u64) -> Option<String> {
        self.program.symbols.label(addr)
    }

    pub fn save(&self, position: Option<u64>) -> PyResult<Vec<u8>> {
        let position = self.past(position)?;
        let saved = Saved::new((*self.source).clone(), &self.run, position);
        Ok(saved.to_bytes())
    }

    pub fn repr(&self) -> String {
        let on = OnHart::next(self.machine());
        let whose = match on.harts() {
            1 => String::new(),
            _ => format!("hart {} at ", on.hart()),
        };
        let (name, position) = (&self.source.name, self.run.position());
        format!(
            "<Machine {name} at {position}, {whose}{}>",
            self.place(on.hart())
        )
    }

    /// The names of the registers of a hart, or of its control registers.
    pub fn names(&self, controls: bool) -> Vec<String> {
        let machine = self.machine();
        if controls {
            machine.controls().into_iter().map(|c| c.1).collect()
        } else {
            let names = machine.isa().registers.iter();
            names.map(|&name| name.into()).collect()
        }
    }

    /// The value of a register of a hart, or of one of its control registers.
    pub fn get(&self, hart: u8, controls: bool, name: &str) -> PyResult<u64> {
        let on = self.on(hart);
        let value = if controls {
            let index = self.machine().control_number(name);
            index.and_then(|index| on.control(index))
        } else {
            self.register(name).map(|index| on.register(index))
        };
        value.ok_or_else(|| unknown(name))
    }

    pub fn set(&mut self, hart: u8, controls: bool, name: &str, value: i128) -> PyResult<()> {
        let is_float = |index| self.machine().isa().is_float(index);
        let size = match self.register(name).filter(|_| !controls) {
            // As wide on every machine.
            Some(index) if is_float(index) => 8,
            _ => self.bits() as usize / 8,
        };
        let mut bytes = arguments::number_bytes(value, size)?;
        bytes.resize(8, 0);
        let value = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
        let edit = if controls {
            let known = self.machine().control_number(name);
            let known = known.filter(|&index| self.on(hart).control(index).is_some());
            Edit::Control {
                hart,
                index: known.ok_or_else(|| unknown(name))?,
                value,
            }
        } else {
            Edit::Register {
                hart,
                index: self.register(name).ok_or_else(|| unknown(name))?,
                value,
            }
        };
        self.edit(edit)
    }
}
