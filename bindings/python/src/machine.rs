//! `Machine`, its harts, and the views and copies of it.

use crate::{
    arguments::{self, Address, File, OneOrMany, Range},
    inner::{Inner, refuse},
    results::{Difference, Instruction, Screen, Step, Stop, Write},
};
use lemu::{Computer, Inspect, InstructionSet, Program, Saved, Source, Turns, aarch64, riscv};
use pyo3::{
    prelude::*,
    types::{PyBytes, PyString, PyTuple},
};

/// A Python class cannot have a type parameter, so one class holds a machine of
/// either kind.
#[derive(Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "each is in an object of Python, and none is moved in a loop"
)]
enum Of {
    Riscv(Inner<riscv::Machine>),
    Aarch64(Inner<aarch64::Machine>),
}

/// Does the same with the machine of either kind. The kind was chosen when the
/// machine was made; the code that this leads to is written for any.
macro_rules! each {
    ($of:expr, $inner:ident => $body:expr) => {
        match $of {
            Of::Riscv($inner) => $body,
            Of::Aarch64($inner) => $body,
        }
    };
}

#[pyclass(module = "lemu", eq)]
#[derive(Clone)]
pub struct Machine {
    of: Of,
}

impl PartialEq for Machine {
    fn eq(&self, other: &Self) -> bool {
        match (&self.of, &other.of) {
            (Of::Riscv(a), Of::Riscv(b)) => a.machine() == b.machine(),
            (Of::Aarch64(a), Of::Aarch64(b)) => a.machine() == b.machine(),
            _ => false,
        }
    }
}

impl From<Inner<riscv::Machine>> for Machine {
    fn from(inner: Inner<riscv::Machine>) -> Self {
        let of = Of::Riscv(inner);
        Self { of }
    }
}

impl From<Inner<aarch64::Machine>> for Machine {
    fn from(inner: Inner<aarch64::Machine>) -> Self {
        let of = Of::Aarch64(inner);
        Self { of }
    }
}

impl Machine {
    fn only_hart(&self) -> PyResult<u8> {
        each!(&self.of, inner => inner.only_hart())
    }
}

#[pymethods]
impl Machine {
    #[new]
    #[pyo3(signature = (program, *, name=None, board=None, rv64=false, memory=None, disk=None,
                        initrd=None, append=None, harts=1, turns=None, seed=None))]
    #[allow(clippy::too_many_arguments, reason = "Python names them")]
    fn new(
        program: File,
        name: Option<String>,
        board: Option<String>,
        rv64: bool,
        memory: Option<u64>,
        disk: Option<File>,
        initrd: Option<File>,
        append: Option<String>,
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
        let initrd = initrd.map(File::read).transpose()?;
        let name = name.unwrap_or(own_name);
        let program = Program::load(&name, &file).map_err(refuse)?;
        let has_disk = disk.is_some();
        let source = |board: String| Source {
            name,
            file,
            board,
            rv64,
            memory,
            disk,
            initrd,
            arguments: append,
            harts,
            turns,
        };
        // With a saved execution in `open`, the one place that chooses the kind of
        // machine.
        match program.instruction_set() {
            InstructionSet::Riscv(_) => {
                let board = board.unwrap_or_else(|| match has_disk {
                    // Only one board has a disk.
                    true => "virt".into(),
                    false => program.board().name.into(),
                });
                Inner::<riscv::Machine>::new(source(board)).map(Self::from)
            }
            InstructionSet::Aarch64 if rv64 => Err(refuse(
                "rv64 is for flat images of RISC-V; this program is for AArch64".into(),
            )),
            InstructionSet::Aarch64 => {
                let board = board.unwrap_or_else(|| aarch64::Board::ALL[0].name.into());
                Inner::<aarch64::Machine>::new(source(board)).map(Self::from)
            }
        }
    }

    #[getter]
    fn name(&self) -> &str {
        each!(&self.of, inner => &inner.source.name)
    }
    #[getter]
    fn board(&self) -> &str {
        each!(&self.of, inner => &inner.source.board)
    }
    #[getter]
    fn instruction_set(&self) -> &'static str {
        each!(&self.of, inner => inner.instruction_set())
    }
    #[getter]
    fn bits(&self) -> u32 {
        each!(&self.of, inner => inner.bits())
    }
    #[getter]
    fn position(&self) -> u64 {
        each!(&self.of, inner => inner.position())
    }
    #[getter]
    fn time(&self) -> u64 {
        each!(&self.of, inner => inner.machine().time())
    }
    #[getter]
    fn hart(&self) -> u8 {
        each!(&self.of, inner => inner.machine().hart())
    }
    #[getter]
    fn harts(this: Bound<'_, Self>) -> PyResult<Bound<'_, PyTuple>> {
        let harts = 0..each!(&this.borrow().of, inner => inner.machine().harts());
        let harts = harts.map(|number| Hart {
            machine: this.clone().unbind(),
            number,
        });
        PyTuple::new(this.py(), harts.collect::<Vec<_>>())
    }
    #[getter]
    fn pc(&self) -> PyResult<u64> {
        let hart = self.only_hart()?;
        Ok(each!(&self.of, inner => inner.pc_of(hart)))
    }
    #[setter]
    fn set_pc(&mut self, value: Address) -> PyResult<()> {
        let hart = self.only_hart()?;
        each!(&mut self.of, inner => inner.set_pc_of(hart, value))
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
        let bytes = each!(&self.of, inner => inner.read(addr, size))?;
        Ok(PyBytes::new(py, &bytes))
    }

    fn translate(&self, addr: Address) -> PyResult<Option<u64>> {
        let hart = self.only_hart()?;
        each!(&self.of, inner => inner.translate_of(hart, addr))
    }

    fn write(&mut self, addr: Address, data: Vec<u8>) -> PyResult<()> {
        each!(&mut self.of, inner => inner.write(addr, data))
    }

    #[pyo3(signature = (addr, size=4))]
    fn read_int(&self, addr: Address, size: usize) -> PyResult<u64> {
        let size = arguments::number_size(size)?;
        let bytes = each!(&self.of, inner => inner.read(addr, size))?;
        let mut number = [0; 8];
        number[..size].copy_from_slice(&bytes);
        Ok(u64::from_le_bytes(number))
    }

    #[pyo3(signature = (addr, value, size=4))]
    fn write_int(&mut self, addr: Address, value: i128, size: usize) -> PyResult<()> {
        self.write(addr, arguments::number_bytes(value, size)?)
    }

    fn step(&mut self) -> PyResult<Step> {
        each!(&mut self.of, inner => inner.step())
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
        each!(&mut self.of, inner => inner.run(py, limit, code, reads, writes))
    }

    #[pyo3(signature = (condition, limit=None))]
    fn run_until(
        this: &Bound<'_, Self>,
        condition: &Bound<'_, PyAny>,
        limit: Option<u64>,
    ) -> PyResult<Stop> {
        let start = this.borrow().position();
        loop {
            each!(&mut this.borrow_mut().of, inner => inner.receive());
            // Without a borrow, so that the condition may look at the machine.
            let met = condition.call1((this,))?.is_truthy()?;
            let stop = each!(&mut this.borrow_mut().of, inner => inner.advance(met, start, limit));
            if let Some(stop) = stop {
                return Ok(stop);
            }
        }
    }

    #[pyo3(signature = (data, *, at=None))]
    fn send_serial(&mut self, data: &Bound<'_, PyAny>, at: Option<u64>) -> PyResult<()> {
        let bytes: Vec<u8> = match data.cast::<PyString>() {
            Ok(text) => text.to_cow()?.as_bytes().into(),
            Err(_) => data.extract()?,
        };
        each!(&mut self.of, inner => inner.send_serial(bytes, at))
    }

    #[pyo3(signature = (name, down=true, *, at=None))]
    fn send_key(&mut self, name: &str, down: bool, at: Option<u64>) -> PyResult<()> {
        each!(&mut self.of, inner => inner.send_key(name, down, at))
    }

    #[pyo3(signature = (cause, *, hart=None, at=None))]
    fn send_interrupt(&mut self, cause: u8, hart: Option<u8>, at: Option<u64>) -> PyResult<()> {
        each!(&mut self.of, inner => inner.send_interrupt(cause, hart, at))
    }

    #[pyo3(signature = (hart, steps=u64::MAX, *, at=None))]
    fn give_turn(&mut self, hart: u8, steps: u64, at: Option<u64>) -> PyResult<()> {
        each!(&mut self.of, inner => inner.give_turn(hart, steps, at))
    }

    #[pyo3(signature = (turns=None, seed=None, *, at=None))]
    fn set_turns(
        &mut self,
        turns: Option<u32>,
        seed: Option<u64>,
        at: Option<u64>,
    ) -> PyResult<()> {
        each!(&mut self.of, inner => inner.set_turns(turns, seed, at))
    }

    #[pyo3(signature = (*values))]
    fn answer(&mut self, values: Vec<i128>) -> PyResult<()> {
        each!(&mut self.of, inner => inner.answer(values))
    }

    #[getter]
    fn output<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, each!(&self.of, inner => inner.output()))
    }

    fn screen(&self) -> Option<Screen> {
        each!(&self.of, inner => inner.screen())
    }

    #[pyo3(signature = (at=None))]
    fn fork(&self, py: Python<'_>, at: Option<u64>) -> PyResult<Self> {
        each!(&self.of, inner => inner.fork(py, at).map(Self::from))
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot(self.clone())
    }

    fn forget_schedule(&mut self) {
        each!(&mut self.of, inner => inner.forget_schedule());
    }

    fn set_snapshot_memory(&mut self, bytes: u64) {
        each!(&mut self.of, inner => inner.set_snapshot_memory(bytes));
    }

    #[getter]
    fn snapshot_bytes(&self) -> u64 {
        each!(&self.of, inner => inner.snapshot_bytes())
    }

    #[pyo3(signature = (place, before=None, *, hart=None))]
    fn last_write(
        &self,
        py: Python<'_>,
        place: Range,
        before: Option<u64>,
        hart: Option<u8>,
    ) -> PyResult<Write> {
        each!(&self.of, inner => inner.last_write(py, place, before, hart))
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
        each!(&self.of, inner => inner.last_hit(py, code, reads, writes, before))
    }

    fn step_at(&self, py: Python<'_>, position: u64) -> PyResult<Step> {
        each!(&self.of, inner => inner.step_at(py, position))
    }

    fn compare(&self, py: Python<'_>, other: &Self) -> PyResult<Difference> {
        match (&self.of, &other.of) {
            (Of::Riscv(a), Of::Riscv(b)) => a.compare(py, b),
            (Of::Aarch64(a), Of::Aarch64(b)) => a.compare(py, b),
            _ => Err(refuse(
                "a machine for RISC-V and one for AArch64 cannot be compared".into(),
            )),
        }
    }

    fn address(&self, name: &str) -> PyResult<u64> {
        each!(&self.of, inner => inner.address(name))
    }

    fn label(&self, addr: u64) -> Option<String> {
        each!(&self.of, inner => inner.label(addr))
    }

    #[pyo3(signature = (addr=None, count=1))]
    fn disassemble(&self, addr: Option<Address>, count: usize) -> PyResult<Vec<Instruction>> {
        let from = addr.map_or_else(|| self.only_hart().map(Err), |addr| Ok(Ok(addr)))?;
        each!(&self.of, inner => inner.instructions(from, count))
    }

    #[pyo3(signature = (position=None))]
    fn save<'py>(&self, py: Python<'py>, position: Option<u64>) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = each!(&self.of, inner => inner.save(position))?;
        Ok(PyBytes::new(py, &bytes))
    }

    #[staticmethod]
    #[pyo3(signature = (data, limit=10_000_000_000))]
    fn open(py: Python<'_>, data: Vec<u8>, limit: u64) -> PyResult<Self> {
        let saved = Saved::from_bytes(&data).map_err(refuse)?;
        let source = &saved.source;
        let program = Program::load(&source.name, &source.file).map_err(refuse)?;
        match program.instruction_set() {
            InstructionSet::Riscv(_) => {
                Inner::<riscv::Machine>::open(py, saved, limit).map(Self::from)
            }
            InstructionSet::Aarch64 => {
                Inner::<aarch64::Machine>::open(py, saved, limit).map(Self::from)
            }
        }
    }

    fn __copy__(&self) -> Self {
        self.clone()
    }
    fn __deepcopy__(&self, _memo: &Bound<'_, PyAny>) -> Self {
        self.clone()
    }
    fn __repr__(&self) -> String {
        each!(&self.of, inner => inner.repr())
    }
}

#[pyclass(frozen, module = "lemu")]
pub struct Snapshot(Machine);

#[pymethods]
impl Snapshot {
    #[getter]
    fn position(&self) -> u64 {
        self.0.position()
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
        each!(&self.machine.borrow(py).of, inner => inner.pc_of(self.number))
    }
    #[setter]
    fn set_pc(&self, py: Python<'_>, value: Address) -> PyResult<()> {
        let mut machine = self.machine.borrow_mut(py);
        each!(&mut machine.of, inner => inner.set_pc_of(self.number, value))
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
        each!(&self.machine.borrow(py).of, inner => inner.machine().level_of(self.number))
    }
    #[getter]
    fn asleep(&self, py: Python<'_>) -> bool {
        let machine = self.machine.borrow(py);
        each!(&machine.of, inner => inner.machine().idle_of(self.number).is_some())
    }
    fn translate(&self, py: Python<'_>, addr: Address) -> PyResult<Option<u64>> {
        each!(&self.machine.borrow(py).of, inner => inner.translate_of(self.number, addr))
    }
    #[pyo3(signature = (count=1))]
    fn disassemble(&self, py: Python<'_>, count: usize) -> PyResult<Vec<Instruction>> {
        let machine = self.machine.borrow(py);
        each!(&machine.of, inner => inner.instructions(Err(self.number), count))
    }
    fn __repr__(&self, py: Python<'_>) -> String {
        let place = each!(&self.machine.borrow(py).of, inner => inner.place(self.number));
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

#[pymethods]
impl Registers {
    fn __getitem__(&self, py: Python<'_>, name: &str) -> PyResult<u64> {
        let machine = self.machine.borrow(py);
        each!(&machine.of, inner => inner.get(self.hart, self.controls, name))
    }

    fn __setitem__(&self, py: Python<'_>, name: &str, value: i128) -> PyResult<()> {
        let mut machine = self.machine.borrow_mut(py);
        each!(&mut machine.of, inner => inner.set(self.hart, self.controls, name, value))
    }

    fn keys(&self, py: Python<'_>) -> Vec<String> {
        each!(&self.machine.borrow(py).of, inner => inner.names(self.controls))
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
