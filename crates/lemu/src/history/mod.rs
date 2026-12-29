//! The past of a computer: recording it, going back to any position, finding
//! out who changed something, and trying another future from there.
//!
//! Execution is deterministic, so a [`Recording`] needs only a few snapshots
//! and what arrived in between. Every other state, and what every instruction
//! did, is found by executing again.

mod address_map;
mod breakpoints;
mod calls;
mod compare;
mod execution;
mod memory_index;
mod nearby;
mod recording;
mod search;
#[cfg(test)]
mod tests;
mod trace;

pub use breakpoints::{Accesses, Breakpoints, Hit, Lookout, Watch};
pub use calls::{CallSearch, Frame, Stepper};
pub use compare::{Comparison, Difference, HartDifference, compare, compare_machines};
pub use execution::{Execution, Repeat};
pub use nearby::Nearby;
pub use recording::{Edit, Event, Progress, Recording};
pub use search::{Search, Sought, WrittenBy};
pub use trace::{Hop, State, Trace, Via};
