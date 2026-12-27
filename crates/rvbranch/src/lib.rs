//! A computer in the middle of a computation, as an ordinary value: run it,
//! copy it, change it, and compare what became of the copies.
#![forbid(unsafe_code)]

mod computer;
pub mod elf;
mod memory;
mod observe;
mod program;
pub mod riscv;
mod symbols;

pub use computer::{Computer, Screen, Snapshot, Stop, Wait};
pub use observe::{Access, AccessKind, Observer, Step, Trap};
pub use program::{Program, Segment};
pub use riscv::{Config, Input, Machine};
pub use symbols::{Symbol, SymbolKind, Symbols};
