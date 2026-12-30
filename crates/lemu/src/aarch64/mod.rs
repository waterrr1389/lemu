//! The AArch64 machine: the integer instructions of Armv8.0, FEAT_CRC32 and
//! FEAT_LSE, at EL0 and EL1 with translated addresses, a serial line, PSCI and
//! semihosting.

mod assembly;
mod board;
mod cache;
mod device;
mod device_tree;
mod explain;
pub mod inst;
mod interpreter;
mod machine;
mod paging;
mod pl011;
mod semantics;
mod sysreg;

pub use assembly::disassemble;
pub use board::Board;
pub use device::{Device, Pl011};
pub use machine::{Config, Exception, Input, Machine, RAM_BASE};
