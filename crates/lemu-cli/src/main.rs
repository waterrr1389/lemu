//! The `lemu` command.
#![forbid(unsafe_code)]

mod debug;
mod load;
mod nemu;
mod number;
mod picture;
mod run;
mod serve;
mod terminal;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

/// Exit codes for ends that are not the program's own.
mod exit {
    /// The program did something the machine cannot do.
    pub const FAULT: u8 = 125;
    /// The step limit was reached, as `timeout` reports it.
    pub const LIMIT: u8 = 124;
    pub const INTERRUPTED: u8 = 130;
}

/// What `--version` prints; the first line is that of `-V`.
const WELCOME: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nWelcome to LeMU, 51 metres below the surface."
);

/// Run a computer, stop it anywhere, go back, and change what happens next.
#[derive(Parser)]
#[command(name = "lemu", version, long_version = WELCOME, max_term_width = 90)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run(run::Options),
    Debug(debug::Options),
    Serve(serve::Options),
    Nemu(nemu::Options),
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Run(options) => run::run(&options),
        Command::Debug(options) => debug::run(&options),
        Command::Serve(options) => serve::run(&options),
        Command::Nemu(options) => nemu::run(&options),
    };
    result.unwrap_or_else(|error| {
        eprintln!("lemu: {error}");
        ExitCode::FAILURE
    })
}
