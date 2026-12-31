//! `Machine`, its harts, and the views and copies of it.

use crate::{
    arguments::{self, Address, File, OneOrMany, Range},
    results::{Difference, Instruction, Screen, Step, Stop, Stopped, Write},
};
use lemu::{
    Breakpoints, Computer, Edit, Execution, Inspect, Location, Lookout, Observer, OnHart, Program,
    Saved, Source, Turns,
    riscv::{Input, csr_number, disassemble, instruction_len, nemu::key_code},
};
use pyo3::{
    exceptions::{PyIndexError, PyKeyError, PyValueError},
    prelude::*,
    types::{PyBytes, PyString, PyTuple},
};
use std::sync::Arc;

/// Steps between two looks for signals such as Ctrl-C, some tenths of a second.
const SLICE: u64 = 1 << 25;

#[pyclass(module = "lemu", eq)]
#[derive(Clone)]
pub struct Machine {
    source: Arc<Source>,
    program: Arc<Program>,
    run: Execution<lemu::riscv::Machine>,
    /// Where a run with these breakpoints ended because the machine waits. What comes
    /// next may wake a hart that stands at one of them, which only this lookout counts.
    waited: Option<(u64, Breakpoints, Lookout)>,
}

impl PartialEq for Machine {
    fn eq(&self, other: &Self) -> bool {
        self.run.machine() == other.run.machine()
    }
}

fn refuse(error: String) -> PyErr {
    PyValueError::new_err(error)
}

impl Machine {
    fn machine(&self) -> &lemu::riscv::Machine {
        self.run.machine()
    }

    fn on(&self, hart: u8) -> OnHart<'_, lemu::riscv::Machine> {
        OnHart::new(self.machine(), hart)
    }

    /// The hart that is meant if nobody says which. The one that makes the next step
    /// is another one after every turn, so with several harts there is none.
    fn only_hart(&self) -> PyResult<u8> {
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

    fn place(&self, on: &OnHart<lemu::riscv::Machine>) -> String {
        let label = self.program.symbols.label(on.pc());
        label.unwrap_or_else(|| format!("{:#x}", on.pc()))
    }

    /// Runs in slices, so that the interpreter can react to signals and other
    /// threads can work.
    fn drive(
        &mut self,
        py: Python<'_>,
        limit: Option<u64>,
        observer: &mut (impl Observer<lemu::riscv::Machine> + Send),
    ) -> PyResult<lemu::Stop<lemu::riscv::Exception>> {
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
    fn receive(&mut self) {
        let _ = self.run.run(0);
    }

    fn send(&mut self, input: Input, at: Option<u64>) -> PyResult<()> {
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
        disassemble(raw, addr, self.machine().xlen(), label).to_string()
    }

    fn describe(&self, step: lemu::Step, position: u64) -> Step {
        let text = step.inst.map(|(raw, _)| self.text(raw, step.pc));
        Step::new(step, position, text, self.machine())
    }

    /// Instructions from `addr` on, or those that a hart sees at its program counter.
    fn instructions(&self, from: Result<Address, u8>, count: usize) -> PyResult<Vec<Instruction>> {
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
            let size = instruction_len(u16::from_le_bytes([bytes[0], bytes[1]]));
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
}

#[pymethods]
impl Machine {
    #[new]
    #[pyo3(signature = (program, *, name=None, board=None, rv64=false, memory=None, disk=None,
                        harts=1, turns=None, seed=None))]
    #[allow(clippy::too_many_arguments, reason = "Python names them")]
    fn new(
        program: File,
        name: Option<String>,
        board: Option<String>,
        rv64: bool,
        memory: Option<u64>,
        disk: Option<File>,
        harts: u8,
        turns: Option<u32>,
        seed: Option<u64>,
    ) -> PyResult<Self> {
        let turns = match (turns, seed) {
            (None, None) => Turns::default(),
            _ => arguments::turns(harts, turns, seed)?,
        };
        let own_name = match &program {
            File::Contents(_) => "program".into(),
            File::Path(path) => {
                let name = path.file_name().unwrap_or_default();
                name.to_string_lossy().into_owned()
            }
        };
        let file = program.read()?;
        let disk = disk.map(File::read).transpose()?;
        let name = name.unwrap_or(own_name);
        let board = match board {
            Some(board) => board,
            None if disk.is_some() => "virt".into(),
            None => {
                let program = Program::load(&name, &file).map_err(refuse)?;
                program.board().name.into()
            }
        };
        let source = Source {
            name,
            file,
            board,
            rv64,
            memory,
            disk,
            harts,
            turns,
        };
        let (program, machine) = source.machine().map_err(refuse)?;
        Ok(Self {
            source: Arc::new(source),
            program: Arc::new(program),
            run: Execution::new(machine),
            waited: None,
        })
    }

    #[getter]
    fn name(&self) -> &str {
        &self.source.name
    }
    #[getter]
    fn board(&self) -> &str {
        &self.source.board
    }
    #[getter]
    fn bits(&self) -> u32 {
        self.machine().bits()
    }
    #[getter]
    fn position(&self) -> u64 {
        self.run.position()
    }
    #[getter]
    fn time(&self) -> u64 {
        self.machine().time()
    }
    #[getter]
    fn hart(&self) -> u8 {
        self.machine().hart()
    }
    #[getter]
    fn harts(this: Bound<'_, Self>) -> PyResult<Bound<'_, PyTuple>> {
        let harts = 0..this.borrow().machine().harts();
        let harts = harts.map(|number| Hart {
            machine: this.clone().unbind(),
            number,
        });
        PyTuple::new(this.py(), harts.collect::<Vec<_>>())
    }
    #[getter]
    fn pc(&self) -> PyResult<u64> {
        Ok(self.on(self.only_hart()?).pc())
    }
    #[setter]
    fn set_pc(&mut self, value: Address) -> PyResult<()> {
        let (hart, value) = (self.only_hart()?, self.resolve(value)?);
        self.edit(Edit::Pc { hart, value })
    }
    #[getter]
    fn registers(this: &Bound<'_, Self>) -> PyResult<Registers> {
        let hart = this.borrow().only_hart()?;
        Ok(Registers::new(this.clone().unbind(), hart, false))
    }
    #[getter]
    fn controls(this: &Bound<'_, Self>) -> PyResult<Registers> {
        let hart = this.borrow().only_hart()?;
        Ok(Registers::new(this.clone().unbind(), hart, true))
    }

    fn read<'py>(
        &self,
        py: Python<'py>,
        addr: Address,
        size: usize,
    ) -> PyResult<Bound<'py, PyBytes>> {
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
        Ok(PyBytes::new(py, &bytes))
    }

    fn translate(&self, addr: Address) -> PyResult<Option<u64>> {
        Ok(self.on(self.only_hart()?).translate(self.resolve(addr)?))
    }

    fn write(&mut self, addr: Address, data: Vec<u8>) -> PyResult<()> {
        let addr = self.resolve(addr)?;
        let edit = Edit::Memory { addr, bytes: data };
        self.run.edit(edit).map_err(PyIndexError::new_err)
    }

    #[pyo3(signature = (addr, size=4))]
    fn read_int(&self, py: Python<'_>, addr: Address, size: usize) -> PyResult<u64> {
        let size = arguments::number_size(size)?;
        let bytes = self.read(py, addr, size)?;
        let mut number = [0; 8];
        number[..size].copy_from_slice(bytes.as_bytes());
        Ok(u64::from_le_bytes(number))
    }

    #[pyo3(signature = (addr, value, size=4))]
    fn write_int(&mut self, addr: Address, value: i128, size: usize) -> PyResult<()> {
        self.write(addr, arguments::number_bytes(value, size)?)
    }

    fn step(&mut self) -> PyResult<Step> {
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
    ///
    /// A hart that is woken where it stands at a breakpoint stops the next run with the
    /// same places, unless the `pc` of any hart was set after the machine fell asleep.
    #[pyo3(signature = (limit=None, *, code=Default::default(), reads=Default::default(),
                        writes=Default::default()))]
    fn run(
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

    #[pyo3(signature = (condition, limit=None))]
    fn run_until(
        this: &Bound<'_, Self>,
        condition: &Bound<'_, PyAny>,
        limit: Option<u64>,
    ) -> PyResult<Stop> {
        let start = this.borrow().run.position();
        loop {
            this.borrow_mut().receive();
            // Without a borrow, so that the condition may look at the machine.
            let met = condition.call1((this,))?.is_truthy()?;
            let run = &mut this.borrow_mut().run;
            let position = run.position();
            let stop = if met {
                lemu::Stop::Met
            } else if limit.is_some_and(|limit| position.saturating_sub(start) >= limit) {
                lemu::Stop::Limit
            } else {
                match run.run(1) {
                    lemu::Stop::Limit => continue,
                    stop => stop,
                }
            };
            return Ok(Stop::new(stop, run.position()));
        }
    }

    #[pyo3(signature = (data, *, at=None))]
    fn send_serial(&mut self, data: &Bound<'_, PyAny>, at: Option<u64>) -> PyResult<()> {
        let bytes: Vec<u8> = match data.cast::<PyString>() {
            Ok(text) => text.to_cow()?.as_bytes().into(),
            Err(_) => data.extract()?,
        };
        let mut bytes = bytes.into_iter();
        bytes.try_for_each(|byte| self.send(Input::Serial(byte), at))
    }

    #[pyo3(signature = (name, down=true, *, at=None))]
    fn send_key(&mut self, name: &str, down: bool, at: Option<u64>) -> PyResult<()> {
        let code = key_code(name).ok_or_else(|| refuse(format!("there is no key {name}")))?;
        self.send(Input::Key { code, down }, at)
    }

    #[pyo3(signature = (cause, *, hart=None, at=None))]
    fn send_interrupt(&mut self, cause: u8, hart: Option<u8>, at: Option<u64>) -> PyResult<()> {
        let hart = self.known_hart(hart)?;
        self.send(Input::Interrupt { hart, cause }, at)
    }

    #[pyo3(signature = (hart, steps=u64::MAX, *, at=None))]
    fn give_turn(&mut self, hart: u8, steps: u64, at: Option<u64>) -> PyResult<()> {
        let hart = self.known_hart(Some(hart))?;
        arguments::turns(self.machine().harts(), None, None)?;
        if steps == 0 {
            return Err(refuse("a turn has at least one step".into()));
        }
        self.send(Input::Turn { hart, steps }, at)
    }

    #[pyo3(signature = (turns=None, seed=None, *, at=None))]
    fn set_turns(
        &mut self,
        turns: Option<u32>,
        seed: Option<u64>,
        at: Option<u64>,
    ) -> PyResult<()> {
        let turns = arguments::turns(self.machine().harts(), turns, seed)?;
        self.send(Input::Turns(turns), at)
    }

    #[pyo3(signature = (*values))]
    fn answer(&mut self, values: Vec<i128>) -> PyResult<()> {
        for value in values {
            let bytes = arguments::number_bytes(value, 8)?;
            let value = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
            if !self.run.provide(Input::Answer(value)) {
                return Err(refuse("nothing in this machine asks for values".into()));
            }
        }
        Ok(())
    }

    #[getter]
    fn output<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, self.run.recording().output())
    }

    fn screen(&self) -> Option<Screen> {
        self.machine().screen().map(Screen)
    }

    #[pyo3(signature = (at=None))]
    fn fork(&self, py: Python<'_>, at: Option<u64>) -> PyResult<Self> {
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

    fn snapshot(&self) -> Snapshot {
        Snapshot(self.clone())
    }

    fn forget_schedule(&mut self) {
        self.run.forget_schedule();
    }

    fn set_snapshot_memory(&mut self, bytes: u64) {
        self.run.set_memory(bytes);
    }

    /// What `Recording::set_memory` limits: for each snapshot of the past but the
    /// first, what it does not share with the one before it.
    #[getter]
    fn snapshot_bytes(&self) -> u64 {
        let mut snapshots = self.run.recording().snapshots();
        let mut before = snapshots.next();
        let mut bytes = 0;
        for snapshot in snapshots {
            bytes += before.map_or(0, |before| snapshot.unshared(before));
            before = Some(snapshot);
        }
        bytes
    }

    #[pyo3(signature = (place, before=None, *, hart=None))]
    fn last_write(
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

    #[pyo3(signature = (*, code=Default::default(), reads=Default::default(),
                        writes=Default::default(), before=None))]
    fn last_hit(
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

    fn step_at(&self, py: Python<'_>, position: u64) -> PyResult<Step> {
        let recording = self.run.recording();
        let step = (position < recording.end())
            .then(|| py.detach(|| recording.at(position)))
            .flatten()
            .and_then(|mut machine| lemu::Step::take(&mut machine).ok());
        step.map(|step| self.describe(step, position))
            .ok_or_else(|| PyIndexError::new_err(format!("no step was made from {position}")))
    }

    fn compare(&self, py: Python<'_>, other: &Self) -> PyResult<Difference> {
        let (a, b) = (self.machine(), other.machine());
        if a.bits() != b.bits() {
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

    fn address(&self, name: &str) -> PyResult<u64> {
        arguments::find(&self.program.symbols, name)
    }

    fn label(&self, addr: u64) -> Option<String> {
        self.program.symbols.label(addr)
    }

    #[pyo3(signature = (addr=None, count=1))]
    fn disassemble(&self, addr: Option<Address>, count: usize) -> PyResult<Vec<Instruction>> {
        let from = addr.map_or_else(|| self.only_hart().map(Err), |addr| Ok(Ok(addr)))?;
        self.instructions(from, count)
    }

    #[pyo3(signature = (position=None))]
    fn save<'py>(&self, py: Python<'py>, position: Option<u64>) -> PyResult<Bound<'py, PyBytes>> {
        let position = self.past(position)?;
        let saved = Saved::new((*self.source).clone(), &self.run, position);
        Ok(PyBytes::new(py, &saved.to_bytes()))
    }

    #[staticmethod]
    #[pyo3(signature = (data, limit=10_000_000_000))]
    fn open(py: Python<'_>, data: Vec<u8>, limit: u64) -> PyResult<Self> {
        let saved = Saved::from_bytes(&data).map_err(refuse)?;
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

    fn __copy__(&self) -> Self {
        self.clone()
    }
    fn __deepcopy__(&self, _memo: &Bound<'_, PyAny>) -> Self {
        self.clone()
    }
    fn __repr__(&self) -> String {
        let on = OnHart::next(self.machine());
        let whose = match on.harts() {
            1 => String::new(),
            _ => format!("hart {} at ", on.hart()),
        };
        let (name, position) = (&self.source.name, self.run.position());
        format!("<Machine {name} at {position}, {whose}{}>", self.place(&on))
    }
}

#[pyclass(frozen, module = "lemu")]
pub struct Snapshot(Machine);

#[pymethods]
impl Snapshot {
    #[getter]
    fn position(&self) -> u64 {
        self.0.run.position()
    }
    fn fork(&self) -> Machine {
        self.0.clone()
    }
    fn __repr__(&self) -> String {
        format!("<Snapshot of {}>", self.0.__repr__())
    }
}

/// One hart of a machine.
#[pyclass(frozen, module = "lemu")]
pub struct Hart {
    machine: Py<Machine>,
    number: u8,
}

#[pymethods]
impl Hart {
    #[getter]
    fn number(&self) -> u8 {
        self.number
    }
    #[getter]
    fn pc(&self, py: Python<'_>) -> u64 {
        self.machine.borrow(py).on(self.number).pc()
    }
    #[setter]
    fn set_pc(&self, py: Python<'_>, value: Address) -> PyResult<()> {
        let mut machine = self.machine.borrow_mut(py);
        let value = machine.resolve(value)?;
        let hart = self.number;
        machine.edit(Edit::Pc { hart, value })
    }
    #[getter]
    fn registers(&self, py: Python<'_>) -> Registers {
        Registers::new(self.machine.clone_ref(py), self.number, false)
    }
    #[getter]
    fn controls(&self, py: Python<'_>) -> Registers {
        Registers::new(self.machine.clone_ref(py), self.number, true)
    }
    #[getter]
    fn privilege(&self, py: Python<'_>) -> u8 {
        self.machine.borrow(py).on(self.number).privilege()
    }
    #[getter]
    fn asleep(&self, py: Python<'_>) -> bool {
        self.machine.borrow(py).machine().is_asleep(self.number)
    }
    fn translate(&self, py: Python<'_>, addr: Address) -> PyResult<Option<u64>> {
        let machine = self.machine.borrow(py);
        Ok(machine.on(self.number).translate(machine.resolve(addr)?))
    }
    #[pyo3(signature = (count=1))]
    fn disassemble(&self, py: Python<'_>, count: usize) -> PyResult<Vec<Instruction>> {
        let machine = self.machine.borrow(py);
        machine.instructions(Err(self.number), count)
    }
    fn __repr__(&self, py: Python<'_>) -> String {
        let machine = self.machine.borrow(py);
        let place = machine.place(&machine.on(self.number));
        format!("<Hart {} at {place}>", self.number)
    }
}

/// The registers or the control registers of a hart.
#[pyclass(frozen, module = "lemu")]
pub struct Registers {
    machine: Py<Machine>,
    hart: u8,
    controls: bool,
}

impl Registers {
    fn new(machine: Py<Machine>, hart: u8, controls: bool) -> Self {
        Self {
            machine,
            hart,
            controls,
        }
    }
}

fn unknown(name: &str) -> PyErr {
    PyKeyError::new_err(format!("there is no register {name}"))
}

#[pymethods]
impl Registers {
    fn __getitem__(&self, py: Python<'_>, name: &str) -> PyResult<u64> {
        let this = self.machine.borrow(py);
        let value = if self.controls {
            csr_number(name).and_then(|index| this.on(self.hart).control(index))
        } else {
            this.register(name).map(|i| this.on(self.hart).register(i))
        };
        value.ok_or_else(|| unknown(name))
    }

    fn __setitem__(&self, py: Python<'_>, name: &str, value: i128) -> PyResult<()> {
        let mut this = self.machine.borrow_mut(py);
        let is_float = |index| this.machine().isa().is_float(index);
        let size = match this.register(name).filter(|_| !self.controls) {
            // As wide on every machine.
            Some(index) if is_float(index) => 8,
            _ => this.machine().bits() as usize / 8,
        };
        let mut bytes = arguments::number_bytes(value, size)?;
        bytes.resize(8, 0);
        let value = u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
        let hart = self.hart;
        let edit = if self.controls {
            let known = csr_number(name).filter(|&i| this.on(hart).control(i).is_some());
            Edit::Control {
                hart,
                index: known.ok_or_else(|| unknown(name))?,
                value,
            }
        } else {
            Edit::Register {
                hart,
                index: this.register(name).ok_or_else(|| unknown(name))?,
                value,
            }
        };
        this.edit(edit)
    }

    fn keys(&self, py: Python<'_>) -> Vec<String> {
        let this = self.machine.borrow(py);
        let machine = this.machine();
        if self.controls {
            machine.controls().into_iter().map(|c| c.1).collect()
        } else {
            let names = machine.isa().registers.iter();
            names.map(|&name| name.into()).collect()
        }
    }

    fn items(&self, py: Python<'_>) -> PyResult<Vec<(String, u64)>> {
        let names = self.keys(py).into_iter();
        names
            .map(|name| self.__getitem__(py, &name).map(|value| (name, value)))
            .collect()
    }

    fn __iter__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let names = self.keys(py).into_pyobject(py)?;
        Ok(names.try_iter()?.into_any())
    }
    fn __len__(&self, py: Python<'_>) -> usize {
        self.keys(py).len()
    }
    fn __contains__(&self, py: Python<'_>, name: &Bound<'_, PyAny>) -> bool {
        name.extract::<String>()
            .is_ok_and(|name| self.__getitem__(py, &name).is_ok())
    }
    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let items = self.items(py)?.into_iter();
        let items: Vec<_> = items.map(|(name, v)| format!("{name}={v:#x}")).collect();
        Ok(format!("<Registers {}>", items.join(" ")))
    }
}
