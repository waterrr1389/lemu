//! The AArch64 machine: the integer instructions of Armv8.0, FEAT_CRC32 and
//! FEAT_LSE, at EL0 and EL1.

mod assembly;
mod cache;
mod explain;
pub mod inst;
mod interpreter;
mod machine;
mod semantics;
mod sysreg;

pub use assembly::disassemble;
pub use machine::{Config, Exception, Input, Machine, RAM_BASE};
