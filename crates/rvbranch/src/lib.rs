//! A computer in the middle of a computation, as an ordinary value: run it,
//! copy it, change it, and compare what became of the copies.
#![forbid(unsafe_code)]

mod computer;
mod memory;
mod observe;
pub mod riscv;

pub use computer::{Computer, Screen, Snapshot, Stop, Wait};
pub use observe::{Access, AccessKind, Observer, Trap};
pub use riscv::{Config, Input, Machine};
