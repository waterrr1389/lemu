//! A computer in the middle of a computation, as an ordinary value: run it,
//! copy it, change it, and compare what became of the copies.
//!
//! ```
//! use lemu::{Edit, Execution, Program, Stop};
//!
//! // Adds 1 to a0 three times and ends with a0 as its exit code.
//! let code = [0x00150513_u32, 0x00150513, 0x00150513, 0x00100073];
//! let image: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
//! let program = Program::load("add.bin", &image)?;
//!
//! let mut run = Execution::new(program.machine()?);
//! assert_eq!(run.run(1_000), Stop::Halted(3));
//!
//! // The same computer after its first step, with another value in a0.
//! let mut other = run.fork_at(1).expect("it has been there");
//! other.edit(Edit::Register { hart: 0, index: 10, value: 40 })?;
//! assert_eq!(other.run(1_000), Stop::Halted(42));
//! # Ok::<(), String>(())
//! ```
//!
//! # What it means that a computer is a value
//!
//! A [`Machine`](riscv::Machine) holds everything that decides what happens next: registers,
//! memory, devices, its clock, and input that has arrived but was not read yet.
//! `clone` gives a second computer, and neither ever notices the other. `==`
//! tells whether two of them will do the same from here on.
//!
//! Nothing else has an influence. A machine does not look at the clock, the files
//! or the threads of the host, so the same machine with the same input always
//! does the same. What comes from outside is [sent](Computer::send) to it, and a
//! program that needs something that is not there yet [waits](Stop::Waiting).
//!
//! Time is the number of steps. [Position](Computer::position) *p* is the
//! computer after *p* steps, and a step executes one instruction or takes one
//! interrupt.
//!
//! # Where to start
//!
//! - [`Program`] loads an ELF file, a Linux kernel for AArch64 or a flat image, and
//!   makes the RISC-V machine it was built for. [`Board`](riscv::Board) lists the machines that are ready, and
//!   [`Config`](riscv::Config) describes any other. For a program for AArch64,
//!   [`with_program`](aarch64::Machine::with_program) makes the machine.
//! - [`Machine`](riscv::Machine) runs, and its [`Snapshot`] starts any number of futures from one
//!   instant. A copy shares memory until one side writes to it.
//! - [`Execution`] is a machine that remembers its past. Its [`Recording`] gives
//!   back every position, finds the [last write](Recording::last_write) to a
//!   place, and stops at [`Breakpoints`] in both directions.
//! - [`Trace`] indexes a part of the past: calls, and where a value
//!   [came from](Trace::origin). [`compare`] tells where two runs part.
//! - [`Observer`] hears what every instruction does while it runs, and
//!   [`Step`] is all of that for a single one.
//! - [`OnHart`] shows a machine with several harts as one of them sees it.
//! - [`Saved`] is a run as bytes, to open again elsewhere.
//!
//! All of this but `Program` is written against [`Computer`], which is what tools
//! need to know about a machine. That trait has to be in scope to read registers
//! and memory. `Machine` is the one for RISC-V, with 32 or 64 bits. [`Inspect`]
//! adds what only those need who show a machine, such as its screen.
//! [`aarch64::Machine`] is the one for AArch64, at EL0 and EL1. [`Boot`] makes either
//! from a [`Source`].
//!
//! The directory `examples` has a short program for each of these uses.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod aarch64;
mod aside;
mod computer;
mod device;
mod device_tree;
mod elf;
pub mod float;
pub mod history;
mod memory;
mod observe;
mod on_hart;
mod program;
pub mod riscv;
mod saved;
mod symbols;
mod translation;
mod turns;
mod virtio;

pub use computer::{
    Asm, Computer, Derivation, Explanation, Flow, Idle, Inspect, Isa, Location, Page, Screen,
    Snapshot, Stop, Wait,
};
pub use device::STEPS_PER_TICK;
pub use history::{
    Accesses, Breakpoints, CallSearch, Comparison, Difference, Edit, Event, Execution, Frame,
    HartDifference, Hit, Hop, Lookout, Progress, Recording, Repeat, Search, Sought, Stepper, Trace,
    Via, Watch, WrittenBy, compare, compare_machines,
};
pub use observe::{Access, AccessKind, DiskTransfer, Observer, Step, Trap};
pub use on_hart::OnHart;
pub use program::{Boot, InstructionSet, Program, Segment};
pub use saved::{Opening, Saved, SavedInput, Source};
pub use symbols::{Scope, Symbol, SymbolKind, Symbols, UserProgram};
pub use turns::Turns;
pub use virtio::Disk;

/// Compiles the example in the README. The path is a symbolic link to the README of
/// the repository, which `cargo package` replaces by the file, so that it is the same
/// in the package.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
