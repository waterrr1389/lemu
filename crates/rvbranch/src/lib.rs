//! A computer in the middle of a computation, as an ordinary value: run it,
//! copy it, change it, and compare what became of the copies.
#![forbid(unsafe_code)]

mod computer;
pub mod elf;
pub mod history;
mod memory;
mod observe;
mod program;
pub mod riscv;
mod saved;
mod symbols;

pub use computer::{
    Computer, Derivation, Explanation, Flow, Isa, Location, Screen, Snapshot, Stop, Wait,
};
pub use history::{
    Accesses, Breakpoints, Comparison, Difference, Edit, Event, Execution, Frame, Hit, Hop,
    Lookout, Progress, Recording, State, Stepper, Trace, Via, Watch, Write, compare,
    compare_machines,
};
pub use observe::{Access, AccessKind, Observer, Step, Trap};
pub use program::{Program, Segment};
pub use riscv::{Config, Input, Machine};
pub use saved::{Origin, Saved};
pub use symbols::{Symbol, SymbolKind, Symbols};

/// Compiles the example in the README.
#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
struct Readme;
