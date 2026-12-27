//! A computer in the middle of a computation, as an ordinary object: run it,
//! copy it, change it, and compare what became of the copies.
//!
//! Time is counted in completed instructions. Four types hold a run, and each
//! answers a different question:
//!
//! - [`Machine`] is one computer now. It can run on.
//! - [`Snapshot`] is a machine set aside, to start any number of others from.
//! - [`Recording`] is a snapshot and the inputs that followed. It gets back any
//!   state in between by executing again.
//! - [`Trace`] is what every instruction did, indexed. It tells who wrote a
//!   value, when, and from what, and where two runs part ([`compare`]).
//!
//! ```
//! use rvbranch::{Location, Program, Edit, Stop, Trace, Write, compare};
//! use std::sync::Arc;
//!
//! let code: [u32; 6] = [
//!     0x100002b7, // lui t0, 0x10000
//!     0x0002a503, // lw a0, 0(t0)
//!     0x00050463, // beqz a0, +8
//!     0x00700513, // li a0, 7
//!     0x00150513, // addi a0, a0, 1
//!     0x00100073, // ebreak
//! ];
//! let image: Vec<u8> = code.iter().flat_map(|i| i.to_le_bytes()).collect();
//! let program = Arc::new(Program::load("example", &image)?);
//!
//! // Run up to the input, and continue twice from there.
//! let mut vm = program.machine();
//! let stop = vm.run_until(100, || 0, |vm| vm.pc() == 0x8000_0004)?;
//! assert_eq!(stop, Stop::Met);
//! let past = vm.snapshot();
//! let (mut zero, mut one) = (past.fork(), past.fork());
//! zero.record(100, || 0)?;
//! one.record(100, || 1)?;
//! assert_eq!((zero.registers()[10], one.registers()[10]), (1, 8));
//!
//! // Traces of the same two runs tell where they part, and why a0 is 8.
//! let a = Trace::record(program);
//! let b = a.fork(1, Edit::Input(1))?;
//! assert_eq!(compare(&a, &b).split, Some(2));
//! assert_eq!(b.last_write(Location::Reg(10), b.len()), Write::Step(4));
//! assert!(b.machine(b.len()) == one);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]
mod address_map;
mod backend;
mod calls;
mod compare;
mod cpu;
pub mod elf;
mod program;
mod target;
mod trace;
#[cfg(test)]
mod trace_tests;
mod visits;
mod writes;

pub use calls::Frame;
pub use compare::{Comparison, MemDiff, compare};
pub use program::{Program, Symbol, SymbolKind, Symbols};
pub use target::{Asm, Target};
pub use trace::{
    Access, AccessKind, Edit, Hop, Location, MAX_STEPS, Outcome, State, Step, Trace, Via, Write,
};

use std::{collections::BTreeMap, sync::Arc};

pub const BASE: u32 = 0x8000_0000;
/// A read-only 32-bit input port. Only committed reads consume input.
pub const INPUT: u32 = 0x1000_0000;
/// Byte stores to this address print one character.
pub const OUTPUT: u32 = 0x1000_0000;
/// Bytes of RAM, starting at `BASE`.
pub const SIZE: usize = 32 << 20;
const PAGE: usize = 4096;
type Page = [u8; PAGE];

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Address(u32),
    Misaligned(u32),
    IllegalInstruction(u32),
    NeedInput,
    Halted,
    Limit,
    OutsideRecording,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Address(a) => write!(f, "address {a:#010x} is outside RAM"),
            Self::Misaligned(a) => write!(f, "misaligned jump to {a:#010x}"),
            Self::IllegalInstruction(i) => write!(f, "illegal instruction {i:#010x}"),
            Self::NeedInput => write!(f, "the instruction needs an input value"),
            Self::Halted => write!(f, "the machine has halted"),
            Self::Limit => write!(f, "the instruction limit was reached"),
            Self::OutsideRecording => write!(f, "the position is outside the recording"),
        }
    }
}
impl std::error::Error for Error {}

/// Why [`Machine::run_until`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The condition holds.
    Met,
    Halted,
    Limit,
}

#[derive(Clone, Default)]
struct Ram(Arc<BTreeMap<usize, Arc<Page>>>);

// Unallocated pages read as zero; allocation history is not guest state.
impl PartialEq for Ram {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        let nonzero = |entry: &(&usize, &Arc<Page>)| entry.1.iter().any(|&b| b != 0);
        self.0
            .iter()
            .filter(nonzero)
            .eq(other.0.iter().filter(nonzero))
    }
}
impl Eq for Ram {}

impl Ram {
    fn offset(addr: u32, len: usize) -> Result<usize, Error> {
        let start = addr.checked_sub(BASE).ok_or(Error::Address(addr))? as usize;
        if start > SIZE || len > SIZE - start {
            return Err(Error::Address(addr));
        }
        Ok(start)
    }
    fn read(&self, addr: u32, buf: &mut [u8]) -> Result<(), Error> {
        let mut pos = Self::offset(addr, buf.len())?;
        let mut rest = buf;
        while !rest.is_empty() {
            let off = pos % PAGE;
            let n = rest.len().min(PAGE - off);
            if let Some(page) = self.0.get(&(pos / PAGE)) {
                rest[..n].copy_from_slice(&page[off..off + n]);
            } else {
                rest[..n].fill(0);
            }
            pos += n;
            rest = &mut rest[n..];
        }
        Ok(())
    }
    fn write(&mut self, addr: u32, mut bytes: &[u8]) -> Result<(), Error> {
        let mut pos = Self::offset(addr, bytes.len())?;
        while !bytes.is_empty() {
            let off = pos % PAGE;
            let n = bytes.len().min(PAGE - off);
            let page = Arc::make_mut(&mut self.0)
                .entry(pos / PAGE)
                .or_insert_with(|| Arc::new([0; PAGE]));
            Arc::make_mut(page)[off..off + n].copy_from_slice(&bytes[..n]);
            pos += n;
            bytes = &bytes[n..];
        }
        Ok(())
    }
}

/// One computer: its registers, memory and position in time. Copying one is
/// cheap, and the copies share nothing observable.
#[derive(Clone, PartialEq, Eq)]
pub struct Machine {
    pc: u32,
    regs: [u32; 32],
    ram: Ram,
    steps: u64,
    halted: bool,
    /// Printed by the last completed instruction.
    output: Option<u8>,
}

/// A state set aside. It cannot run or change itself; [`fork`](Self::fork) it
/// to get a machine that can.
#[derive(Clone)]
pub struct Snapshot(Machine);
impl Snapshot {
    pub fn fork(&self) -> Machine {
        self.0.clone()
    }
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            pc: BASE,
            regs: [0; 32],
            ram: Ram::default(),
            steps: 0,
            halted: false,
            output: None,
        }
    }
}

impl Machine {
    pub fn from_image(bytes: &[u8]) -> Result<Self, Error> {
        let mut vm = Self::default();
        vm.ram.write(BASE, bytes)?;
        Ok(vm)
    }
    /// Loads an ELF executable, recognized by its magic number, or else a flat
    /// image that starts at the reset pc.
    pub fn load(file: &[u8]) -> Result<Self, String> {
        if file.is_empty() {
            return Err("the file is empty".into());
        }
        if !elf::is_elf(file) {
            return Self::from_image(file).map_err(|_| "the image is larger than RAM".into());
        }
        let elf = elf::Elf::parse(file)?;
        let mut vm = Self::default();
        for segment in &elf.segments {
            Ram::offset(segment.addr, segment.size as usize)
                .and_then(|_| vm.ram.write(segment.addr, segment.data))
                .map_err(|_| {
                    format!(
                        "the segment at {:#010x} ({} bytes) is outside RAM, which spans \
                         {BASE:#010x} to {:#010x}",
                        segment.addr,
                        segment.size,
                        BASE as usize + SIZE
                    )
                })?;
        }
        let fetchable = elf.entry.is_multiple_of(4) && Ram::offset(elf.entry, 4).is_ok();
        if !fetchable {
            return Err(format!(
                "the entry point {:#010x} is not an instruction in RAM",
                elf.entry
            ));
        }
        vm.pc = elf.entry;
        Ok(vm)
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot(self.clone())
    }
    pub fn pc(&self) -> u32 {
        self.pc
    }
    /// Continues execution at `pc`, also after a halt.
    pub fn set_pc(&mut self, pc: u32) {
        self.pc = pc;
        self.halted = false;
    }
    pub fn registers(&self) -> &[u32; 32] {
        &self.regs
    }
    /// Writes to `x0` are ignored, as in the ISA.
    pub fn set_register(&mut self, index: usize, value: u32) {
        if index != 0 {
            self.regs[index] = value;
        }
    }
    pub fn steps(&self) -> u64 {
        self.steps
    }
    pub fn halted(&self) -> bool {
        self.halted
    }
    /// Character printed by the last completed instruction.
    pub fn output(&self) -> Option<u8> {
        self.output
    }
    pub fn read(&self, addr: u32, buf: &mut [u8]) -> Result<(), Error> {
        self.ram.read(addr, buf)
    }
    pub fn patch(&mut self, addr: u32, bytes: &[u8]) -> Result<(), Error> {
        self.ram.write(addr, bytes)
    }
    /// Returns changed bytes in address order, omitting shared pages.
    pub fn memory_diff(&self, other: &Self) -> Vec<(u32, u8, u8)> {
        let mut changes = vec![];
        let a = &self.ram.0;
        let b = &other.ram.0;
        let pages: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).copied().collect();
        for p in pages {
            let left = a.get(&p);
            let right = b.get(&p);
            if matches!((left,right), (Some(x),Some(y)) if Arc::ptr_eq(x,y)) {
                continue;
            }
            for i in 0..PAGE {
                let x = left.map_or(0, |page| page[i]);
                let y = right.map_or(0, |page| page[i]);
                if x != y {
                    changes.push((BASE + (p * PAGE + i) as u32, x, y));
                }
            }
        }
        changes
    }
    /// An input read without a supplied value stops before committing the load.
    pub fn step(&mut self) -> Result<(), Error> {
        self.step_with(None)
    }
    /// Executes one instruction; `input` is used only if it reads the port.
    pub fn step_with(&mut self, input: Option<u32>) -> Result<(), Error> {
        if self.halted {
            return Err(Error::Halted);
        }
        let mut bytes = [0; 4];
        self.read(self.pc, &mut bytes)?;
        self.execute(u32::from_le_bytes(bytes), input)?;
        self.steps += 1;
        Ok(())
    }
    pub fn run(&mut self, limit: u64) -> Result<(), Error> {
        for _ in 0..limit {
            if self.halted {
                return Ok(());
            }
            self.step()?;
        }
        if self.halted {
            Ok(())
        } else {
            Err(Error::Limit)
        }
    }
    /// Runs until `condition` holds before an instruction, at most `limit`
    /// instructions. A condition that already holds stops at once; call
    /// [`step`](Self::step) first to look for the next time. `input` supplies
    /// the values read from the input port.
    pub fn run_until(
        &mut self,
        limit: u64,
        mut input: impl FnMut() -> u32,
        mut condition: impl FnMut(&Self) -> bool,
    ) -> Result<Stop, Error> {
        let mut left = limit;
        loop {
            if condition(self) {
                return Ok(Stop::Met);
            }
            if self.halted {
                return Ok(Stop::Halted);
            }
            if left == 0 {
                return Ok(Stop::Limit);
            }
            match self.step() {
                Err(Error::NeedInput) => self.step_with(Some(input()))?,
                result => result?,
            }
            left -= 1;
        }
    }
    /// Record relative instruction positions, not host timestamps.
    pub fn record(
        &mut self,
        limit: u64,
        mut input: impl FnMut() -> u32,
    ) -> Result<Recording, Error> {
        let mut log = Recording {
            start: self.snapshot(),
            events: vec![],
            len: 0,
        };
        while !self.halted && log.len < limit {
            match self.step() {
                Err(Error::NeedInput) => {
                    let value = input();
                    self.step_with(Some(value))?;
                    log.events.push((log.len, value));
                }
                result => result?,
            }
            log.len += 1;
        }
        Ok(log)
    }
}

/// A start state and the inputs that followed: all it takes to execute the run
/// again and get back any state in it. It does not know what the instructions
/// did; that is what a [`Trace`] is for.
pub struct Recording {
    start: Snapshot,
    events: Vec<(u64, u32)>,
    len: u64,
}
impl Recording {
    pub fn steps(&self) -> u64 {
        self.len
    }
    pub fn inputs(&self) -> &[(u64, u32)] {
        &self.events
    }
    /// Reconstruct the machine after `n` instructions from the start snapshot.
    pub fn replay(&self, n: u64) -> Result<Machine, Error> {
        if n > self.len {
            return Err(Error::OutsideRecording);
        }
        let mut vm = self.start.fork();
        let mut events = self.events.iter().peekable();
        for pos in 0..n {
            let input = events.next_if(|e| e.0 == pos).map(|e| e.1);
            vm.step_with(input)?;
        }
        Ok(vm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_write_detaches_only_the_modified_page() {
        let mut vm = Machine::default();
        vm.patch(BASE, &[1]).unwrap();
        vm.patch(BASE + PAGE as u32, &[2]).unwrap();
        let mut sibling = vm.snapshot().fork();
        assert!(Arc::ptr_eq(&vm.ram.0, &sibling.ram.0));
        sibling.patch(BASE, &[3]).unwrap();
        assert!(!Arc::ptr_eq(&vm.ram.0[&0], &sibling.ram.0[&0]));
        assert!(Arc::ptr_eq(&vm.ram.0[&1], &sibling.ram.0[&1]));
        sibling.patch(BASE, &[1]).unwrap();
        sibling.patch(BASE + 8192, &[0]).unwrap();
        assert!(vm == sibling);
    }
}
