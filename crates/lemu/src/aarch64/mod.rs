//! The A64 instructions of AArch64 and their text: the integer instructions of
//! Armv8.0, FEAT_CRC32 and FEAT_LSE. Nothing here executes them.

mod assembly;
pub mod inst;

pub use assembly::disassemble;
