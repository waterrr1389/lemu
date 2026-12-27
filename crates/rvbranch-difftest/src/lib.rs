//! Differential testing: a machine that follows a hardware design, or another
//! emulator, and checks every instruction it completes.
//!
//! The usual reference cannot know what a device answered or when an interrupt
//! came, so it skips those instructions and copies the state of the design.
//! Whatever the design did wrong there goes unnoticed. [`Reference`] gets what
//! came from outside as an input instead, executes the instruction itself, and
//! compares.
//!
//! C and C++ use it through [`include/rvbranch.h`](ffi). [`nemu`] is the older
//! interface, for harnesses that load NEMU or Spike.

pub mod ffi;
pub mod nemu;
mod reference;

pub use reference::{Cause, Claim, Field, Mismatch, Reference};
