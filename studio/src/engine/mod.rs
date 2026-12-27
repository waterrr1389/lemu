//! What Studio looks at: live machines, recorded runs, and the built-in
//! example.

pub mod console;
mod demo;
pub mod guest;
pub mod pace;
pub mod session;

pub use demo::{demo, demo_fork};
pub use legacy::{
    Access, AccessKind, Asm, Comparison, Edit, Frame, Hop, Location, MAX_STEPS, MemDiff, Outcome,
    Program, State, Step, Symbol, SymbolKind, Symbols, Target, Trace, Via, Write, compare,
};
