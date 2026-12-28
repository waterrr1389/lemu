//! What the methods return.

use pyo3::{create_exception, exceptions::PyException, prelude::*};
use rvbranch::{AccessKind, Computer, Wait, riscv::Exception};
use std::collections::BTreeMap;

create_exception!(rvbranch, Stopped, PyException);

fn hex(value: u64) -> String {
    format!("{value:#x}")
}

#[pyclass(frozen, get_all, eq, module = "rvbranch")]
#[derive(Clone, PartialEq)]
pub struct Access {
    addr: u64,
    size: u8,
    value: u64,
    kind: &'static str,
}

impl From<rvbranch::Access> for Access {
    fn from(access: rvbranch::Access) -> Self {
        Self {
            addr: access.addr,
            size: access.size,
            value: access.value,
            kind: match access.kind {
                AccessKind::Load => "load",
                AccessKind::Store => "store",
                AccessKind::PageTable => "page table",
                AccessKind::Transfer => "transfer",
                AccessKind::DeviceLoad => "device load",
                AccessKind::DeviceStore => "device store",
                AccessKind::Input => "input",
                AccessKind::Output => "output",
            },
        }
    }
}

#[pymethods]
impl Access {
    fn __repr__(&self) -> String {
        let (addr, value) = (hex(self.addr), hex(self.value));
        format!("<{} of {} bytes at {addr}: {value}>", self.kind, self.size)
    }
}

#[pyclass(frozen, get_all, eq, module = "rvbranch")]
#[derive(Clone, PartialEq)]
pub struct Stop {
    /// What `str` gives.
    #[pyo3(name = "_text")]
    text: String,
    pub kind: &'static str,
    pub code: Option<u64>,
    pub access: Option<Access>,
    pub position: u64,
}

impl Stop {
    pub fn new(stop: rvbranch::Stop<Exception>, position: u64) -> Self {
        let plain = |kind, text: &str| Self {
            kind,
            code: None,
            access: None,
            position,
            text: text.into(),
        };
        match stop {
            rvbranch::Stop::Met => plain("condition", "the condition holds"),
            rvbranch::Stop::Limit => plain("limit", "the step limit was reached"),
            rvbranch::Stop::Halted(code) => Self {
                code: Some(code),
                ..plain("ended", &format!("the program ended with exit code {code}"))
            },
            rvbranch::Stop::Waiting(Wait::Interrupt) => {
                plain("asleep", "the program sleeps until something arrives")
            }
            rvbranch::Stop::Waiting(Wait::Answer { addr, size }) => Self {
                access: Some(Access {
                    addr,
                    size,
                    value: 0,
                    kind: "input",
                }),
                ..plain(
                    "answer",
                    &format!("the program waits for a value from {addr:#x}"),
                )
            },
            rvbranch::Stop::Fault(trap) => plain("fault", &trap.to_string()),
        }
    }

    pub fn hit(hit: rvbranch::Hit) -> Self {
        let kind = if hit.access.is_some() {
            "watch"
        } else {
            "breakpoint"
        };
        Self {
            kind,
            code: None,
            access: hit.access.map(Access::from),
            position: hit.step,
            text: format!("a {kind} was hit"),
        }
    }
}

#[pymethods]
impl Stop {
    fn __str__(&self) -> &str {
        &self.text
    }
    fn __repr__(&self) -> String {
        format!("<Stop {}: {} at {}>", self.kind, self.text, self.position)
    }
}

#[pyclass(frozen, get_all, eq, module = "rvbranch")]
#[derive(Clone, PartialEq)]
pub struct Step {
    pub position: u64,
    pub pc: u64,
    pub text: Option<String>,
    pub registers: BTreeMap<String, u64>,
    pub controls: BTreeMap<String, u64>,
    pub accesses: Vec<Access>,
    pub trap: Option<(&'static str, u64, u64)>,
    pub next: u64,
}

impl Step {
    pub fn new(
        step: rvbranch::Step,
        position: u64,
        text: Option<String>,
        machine: &rvbranch::Machine,
    ) -> Self {
        let names = machine.isa().registers;
        let registers = step.registers.iter();
        let controls = step.controls.iter().map(|&(index, value)| {
            let name = rvbranch::riscv::csr_name(index);
            (name.unwrap_or_else(|| format!("{index:#x}")), value)
        });
        Self {
            position,
            pc: step.pc,
            text,
            registers: registers
                .map(|&(index, value)| (names[usize::from(index)].into(), value))
                .collect(),
            controls: controls.collect(),
            accesses: step.accesses.into_iter().map(Access::from).collect(),
            trap: step.trap.map(|trap| {
                let kind = if trap.interrupt {
                    "interrupt"
                } else {
                    "exception"
                };
                (kind, trap.cause, trap.value)
            }),
            next: step.next,
        }
    }
}

#[pymethods]
impl Step {
    fn __repr__(&self) -> String {
        let text = self.text.as_deref().unwrap_or("interrupt");
        format!("<Step {} at {}: {text}>", self.position, hex(self.pc))
    }
}

#[pyclass(frozen, get_all, eq, module = "rvbranch")]
#[derive(Clone, PartialEq)]
pub struct Write {
    pub kind: &'static str,
    pub position: u64,
}

#[pymethods]
impl Write {
    fn __repr__(&self) -> String {
        format!("<Write by {} at {}>", self.kind, self.position)
    }
}

#[pyclass(frozen, get_all, eq, module = "rvbranch")]
#[derive(Clone, PartialEq)]
pub struct Instruction {
    pub addr: u64,
    pub size: u8,
    pub raw: u32,
    pub text: String,
}

#[pymethods]
impl Instruction {
    fn __str__(&self) -> &str {
        &self.text
    }
    fn __repr__(&self) -> String {
        format!("<{}: {}>", hex(self.addr), self.text)
    }
}

#[pyclass(frozen, module = "rvbranch")]
pub struct Screen(pub rvbranch::Screen);

#[pymethods]
impl Screen {
    #[getter]
    fn width(&self) -> u32 {
        self.0.width
    }
    #[getter]
    fn height(&self) -> u32 {
        self.0.height
    }
    #[getter]
    fn frames(&self) -> u64 {
        self.0.frames
    }
    #[getter]
    fn pixels<'py>(&self, py: Python<'py>) -> Bound<'py, pyo3::types::PyBytes> {
        let colors = self.0.pixels.iter().map(|pixel| pixel.to_be_bytes());
        let bytes: Vec<u8> = colors.flat_map(|[_, r, g, b]| [r, g, b]).collect();
        pyo3::types::PyBytes::new(py, &bytes)
    }
    fn __repr__(&self) -> String {
        let (width, height) = (self.0.width, self.0.height);
        format!("<Screen {width}x{height}, {} frames>", self.0.frames)
    }
}

#[pyclass(frozen, get_all, module = "rvbranch")]
pub struct Difference {
    registers: BTreeMap<String, (u64, u64)>,
    controls: BTreeMap<String, (u64, u64)>,
    memory: Vec<(u64, u64)>,
    other: bool,
}

impl Difference {
    pub fn between(a: &rvbranch::Machine, b: &rvbranch::Machine) -> Self {
        type Values = Vec<(String, u64)>;
        let registers = |machine: &rvbranch::Machine| -> Values {
            let names = machine.isa().registers.iter().map(|&name| name.into());
            let named = names.zip((0..).map(|index| machine.register(index)));
            named.chain([("pc".into(), machine.pc())]).collect()
        };
        let controls = |machine: &rvbranch::Machine| -> Values {
            let all = machine.controls().into_iter();
            all.filter_map(|(index, name)| Some((name, machine.control(index)?)))
                .collect()
        };
        // Boards have different registers.
        let differing = |a: Values, b: Values| {
            let others: BTreeMap<_, _> = b.into_iter().collect();
            a.into_iter()
                .filter_map(|(name, x)| Some((others.get(&name).copied()?, name, x)))
                .filter(|(y, _, x)| x != y)
                .map(|(y, name, x)| (name, (x, y)))
                .collect::<BTreeMap<_, _>>()
        };
        let memory: Vec<_> = a
            .differing(b)
            .into_iter()
            .flat_map(|range| differing_bytes(a, b, range))
            .collect();
        let registers = differing(registers(a), registers(b));
        let controls = differing(controls(a), controls(b));
        let found = !(registers.is_empty() && controls.is_empty() && memory.is_empty());
        Self {
            other: !found && a != b,
            registers,
            controls,
            memory,
        }
    }
}

/// Narrows a range in which two machines differ down to the bytes that do.
/// Memory that only one of them has differs as a whole.
fn differing_bytes(
    a: &rvbranch::Machine,
    b: &rvbranch::Machine,
    range: std::ops::Range<u64>,
) -> Vec<(u64, u64)> {
    const PART: u64 = 1 << 16;
    let mut found: Vec<(u64, u64)> = vec![];
    let mut start = range.start;
    while start < range.end {
        let size = PART.min(range.end - start);
        let mut bytes = [vec![0; size as usize], vec![0; size as usize]];
        if !a.read(start, &mut bytes[0]) || !b.read(start, &mut bytes[1]) {
            return vec![(range.start, range.end - range.start)];
        }
        for (addr, (x, y)) in (start..).zip(bytes[0].iter().zip(&bytes[1])) {
            match found.last_mut() {
                _ if x == y => {}
                Some((from, size)) if *from + *size == addr => *size += 1,
                _ => found.push((addr, 1)),
            }
        }
        start += size;
    }
    found
}

#[pymethods]
impl Difference {
    fn __bool__(&self) -> bool {
        self.other
            || !(self.registers.is_empty() && self.controls.is_empty() && self.memory.is_empty())
    }
    fn __repr__(&self) -> String {
        let names: Vec<_> = self.registers.keys().chain(self.controls.keys()).collect();
        let bytes: u64 = self.memory.iter().map(|range| range.1).sum();
        format!("<Difference in {names:?} and {bytes} bytes of memory>")
    }
}
