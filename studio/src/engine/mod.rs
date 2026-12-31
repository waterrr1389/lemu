//! What Studio looks at: live machines, their past, and the programs that come
//! with it.

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "one hart, or the one that goes on"
)]
mod aarch64_tests;
pub mod console;
mod demo;
pub mod examples;
pub mod harts;
pub mod keys;
pub mod listing;
pub mod machine;
pub mod pace;
pub mod past;
pub mod samples;
pub mod session;
pub mod stops;
