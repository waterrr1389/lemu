//! The past of a computer: recording it, going back to any position, finding
//! out who changed something, and trying another future from there.
//!
//! Execution is deterministic, so a [`Recording`] needs only a few snapshots
//! and what arrived in between. Every other state, and what every instruction
//! did, is found by executing again.

mod breakpoints;
mod execution;
mod recording;
mod search;
#[cfg(test)]
mod tests;

pub use breakpoints::{Accesses, Breakpoints, Hit, Lookout, Watch};
pub use execution::Execution;
pub use recording::{Edit, Event, Progress, Recording};
pub use search::{Location, Write};
