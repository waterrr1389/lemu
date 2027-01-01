//! The AArch64 machine: the integer instructions of Armv8.0, FEAT_CRC32 and
//! FEAT_LSE, scalar floating point, the loads and stores of vector registers and of
//! structures in them, and moves, logic and integer arithmetic on vectors, at EL0 and EL1
//! with translated addresses, on up to eight cores, with timers and interrupts, a serial
//! line, disks, PSCI and semihosting.

mod assembly;
mod board;
mod cache;
mod cores;
mod device;
mod device_tree;
mod explain;
mod gic;
mod gic3;
pub mod inst;
mod interpreter;
mod interrupts;
mod lanes;
mod machine;
mod paging;
mod pl011;
mod semantics;
mod sysreg;
mod timer;

pub use assembly::disassemble;
pub use board::Board;
pub use device::{Device, Gic, Gic3, Pl011};
pub use machine::{Config, Exception, Input, Machine, RAM_BASE};
