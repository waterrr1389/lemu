//! `rvbranch run`: a program with the terminal as its console.

use crate::{
    exit, load,
    number::{self, grouped},
    picture,
    terminal::{self, Raw, Typed},
};
use clap::Args;
use rvbranch::{Computer, Input, Machine, Stop, Wait};
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// Run a program and connect the terminal to its console
///
/// The exit code is that of the program. It is 124 if the step limit was reached
/// and 125 if the program could not continue.
#[derive(Args)]
#[command(after_help = format!("{}\nExamples:
  rvbranch run hello-riscv32-nemu.elf
  rvbranch run amtest-riscv32-nemu.bin --args k --screen
  rvbranch run snake-riscv32-nemu.elf --limit 200M --screenshot snake.png", load::boards()))]
pub struct Options {
    #[command(flatten)]
    load: load::Options,
    /// Stop after this many steps, such as 5000 or 2G
    #[arg(short, long, value_name = "STEPS", value_parser = number::count)]
    limit: Option<u64>,
    /// Send this file to the serial line at the start, instead of standard input
    #[arg(short, long, value_name = "FILE")]
    input: Option<PathBuf>,
    /// Show the machine's screen in the terminal and send it the keys
    #[arg(short, long)]
    screen: bool,
    /// Write the screen as a PNG file at the end
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,
    /// Let the machine's clock run no faster than the real one; implied by --screen
    #[arg(long)]
    realtime: bool,
    /// Report how the run ended and how fast it was
    #[arg(short, long)]
    verbose: bool,
}

/// Steps between looks at the terminal. The machine's clock advances by 2 ms.
const BURST: u64 = 200_000;
/// How long a key stays down on terminals that do not report releases.
const KEY_HELD: u64 = 8_000_000;

pub fn run(options: &Options) -> Result<ExitCode, String> {
    let (_, mut machine) = load::load(&options.load)?;
    if options.screenshot.is_some() && machine.screen().is_none() {
        return Err("--screenshot: this machine has no screen; try --machine nemu".into());
    }
    let mut console = Console::new(options, &mut machine)?;
    let started = Instant::now();
    let stop = console.follow(&mut machine);
    let elapsed = started.elapsed();
    let output = console.close()?;
    if options.screen {
        io::stdout().write_all(&output).map_err(|e| e.to_string())?;
    }

    if let (Some(path), Some(screen)) = (&options.screenshot, machine.screen()) {
        fs::write(path, picture::png(&screen)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let at = format!(
        "after {} steps, at pc {:#010x}",
        grouped(machine.position()),
        machine.pc()
    );
    let (code, message, failed) = match stop? {
        // The low bits are all a process can pass on; a failure must not
        // become a success.
        Some(Stop::Halted(code)) => {
            let low = code as u8;
            let status = if low == 0 && code != 0 { 1 } else { low };
            (
                status,
                format!("the program ended with exit code {code}"),
                false,
            )
        }
        Some(Stop::Limit) => (exit::LIMIT, "the step limit was reached".into(), true),
        Some(Stop::Waiting(Wait::Interrupt)) => (
            exit::FAULT,
            "the program sleeps and nothing will wake it".into(),
            true,
        ),
        Some(Stop::Waiting(Wait::Answer { addr, .. })) => (
            exit::FAULT,
            format!("the input ended, and the program reads from {addr:#x}"),
            true,
        ),
        Some(Stop::Fault(trap)) => {
            let missing = [5, 7].contains(&trap.0.cause);
            let other = missing.then(|| load::board_with(trap.0.value)).flatten();
            let hint = other.map(|other| format!(" (--machine {other} has a device there)"));
            (
                exit::FAULT,
                format!("{trap}{}", hint.unwrap_or_default()),
                true,
            )
        }
        Some(Stop::Met) | None => (exit::INTERRUPTED, "interrupted".into(), true),
    };
    if failed || options.verbose {
        eprintln!("rvbranch: {message}, {at}");
    }
    if options.verbose {
        let speed = machine.position() as f64 / elapsed.as_secs_f64().max(1e-9) / 1e6;
        eprintln!(
            "rvbranch: {:.3} s, {speed:.0} million steps per second",
            elapsed.as_secs_f64()
        );
    }
    Ok(ExitCode::from(code))
}

/// Everything between the machine and the terminal.
struct Console {
    interrupted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    raw: Option<Raw>,
    display: Option<terminal::Display>,
    /// Whether more can arrive on standard input.
    open: bool,
    realtime: bool,
    limit: u64,
    /// Output so far, while the display covers the terminal.
    output: Vec<u8>,
    /// Digits of a number that is being typed.
    number: String,
    /// Keys to release, and when.
    held: Vec<(u64, u8)>,
}

impl Console {
    fn new(options: &Options, machine: &mut Machine) -> Result<Self, String> {
        let mut open = options.input.is_none();
        let file = match &options.input {
            Some(path) => Some(fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?),
            // The whole of a redirected file is there from the start, so that
            // the run does not depend on when it is read.
            None if stdin_is_file() => Some(read_stdin()?),
            None => None,
        };
        let mut number = String::new();
        if let Some(bytes) = file {
            open = false;
            receive(machine, &bytes, &mut number);
            finish_number(machine, &mut number);
        }
        let display = options.screen.then(terminal::Display::open).transpose()?;
        Ok(Self {
            interrupted: terminal::interruption(),
            raw: if open { Raw::enter() } else { None },
            display,
            open,
            realtime: options.realtime || options.screen,
            limit: options.limit.unwrap_or(u64::MAX),
            output: vec![],
            number,
            held: vec![],
        })
    }

    /// Runs the machine to its end; `None` if the user interrupted it.
    fn follow(
        &mut self,
        machine: &mut Machine,
    ) -> Result<Option<Stop<<Machine as Computer>::Trap>>, String> {
        let started = Instant::now();
        let mut drawn = None;
        loop {
            let left = self.limit - machine.position().min(self.limit);
            let mut stop = machine.run(left.min(BURST));
            if stop == Stop::Limit && machine.position() < self.limit {
                stop = Stop::Met;
            }
            let ended = !matches!(stop, Stop::Met | Stop::Waiting(_));
            self.print(machine)?;
            if self.display.is_some()
                && (ended
                    || drawn.is_none_or(|at: Instant| at.elapsed() > Duration::from_millis(33)))
            {
                self.draw(machine)?;
                drawn = Some(Instant::now());
            }
            if ended {
                return Ok(Some(stop));
            }
            if self.interrupted.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let waiting = matches!(stop, Stop::Waiting(_));
            if waiting && !self.open {
                return Ok(Some(stop));
            }
            self.release(machine);
            let mut patience = if waiting { 100 } else { 0 };
            if self.realtime && !waiting {
                let ahead = Duration::from_micros(machine.time() / 10);
                patience = ahead.saturating_sub(started.elapsed()).as_millis() as u32;
            }
            if self.open {
                self.listen(machine, patience);
            } else {
                std::thread::sleep(Duration::from_millis(patience.into()));
            }
        }
    }

    fn print(&mut self, machine: &mut Machine) -> Result<(), String> {
        let output = machine.take_output();
        if output.is_empty() {
            return Ok(());
        }
        if self.display.is_some() {
            self.output.extend(output);
            return Ok(());
        }
        let mut out = io::stdout().lock();
        out.write_all(&output)
            .and_then(|()| out.flush())
            .map_err(|e| format!("cannot print: {e}"))
    }

    fn draw(&mut self, machine: &Machine) -> Result<(), String> {
        let screen = machine
            .screen()
            .ok_or("--screen: this machine has no screen; try --machine nemu")?;
        let tail = &self.output[self.output.len().saturating_sub(1000)..];
        let display = self.display.as_mut().expect("checked by the caller");
        display
            .draw(screen, tail)
            .map_err(|e| format!("cannot draw: {e}"))
    }

    /// Passes on what was typed.
    fn listen(&mut self, machine: &mut Machine, patience: u32) {
        match terminal::typed(patience) {
            Typed::Nothing => {}
            Typed::Closed => {
                self.open = false;
                finish_number(machine, &mut self.number);
            }
            Typed::Bytes(bytes) if self.display.is_none() => {
                receive(machine, &bytes, &mut self.number);
            }
            Typed::Bytes(bytes) => {
                for key in terminal::keys(&bytes) {
                    let code = key.code;
                    if key.down != Some(false) && self.held.iter().all(|held| held.1 != code) {
                        let _ = machine.send(Input::Key { code, down: true });
                    }
                    self.held.retain(|held| held.1 != code);
                    match key.down {
                        Some(true) => {}
                        Some(false) => {
                            let _ = machine.send(Input::Key { code, down: false });
                        }
                        None => self.held.push((machine.position() + KEY_HELD, code)),
                    }
                }
            }
        }
    }

    fn release(&mut self, machine: &mut Machine) {
        let now = machine.position();
        for &(_, code) in self.held.iter().filter(|held| held.0 <= now) {
            let _ = machine.send(Input::Key { code, down: false });
        }
        self.held.retain(|held| held.0 > now);
    }

    /// Gives the terminal back. Returns the output it has not shown.
    fn close(self) -> Result<Vec<u8>, String> {
        drop(self.display);
        drop(self.raw);
        Ok(self.output)
    }
}

/// Sends bytes to the serial line, and the numbers in them to loads that wait
/// for one.
fn receive(machine: &mut Machine, bytes: &[u8], number: &mut String) {
    for &byte in bytes {
        let _ = machine.send(Input::Serial(byte));
        if byte.is_ascii_whitespace() {
            finish_number(machine, number);
        } else {
            number.push(byte.into());
        }
    }
}

fn finish_number(machine: &mut Machine, number: &mut String) {
    let text = std::mem::take(number);
    let value = match text.strip_prefix("0x") {
        Some(hex) => i64::from_str_radix(hex, 16),
        None => text.parse(),
    };
    if let Ok(value) = value {
        let _ = machine.send(Input::Answer(value as u64));
    }
}

fn read_stdin() -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    io::Read::read_to_end(&mut io::stdin().lock(), &mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[cfg(unix)]
fn stdin_is_file() -> bool {
    use std::os::fd::AsFd;
    let file = io::stdin().as_fd().try_clone_to_owned().map(fs::File::from);
    file.and_then(|file| file.metadata())
        .is_ok_and(|meta| meta.is_file())
}

#[cfg(not(unix))]
fn stdin_is_file() -> bool {
    !io::stdin().is_terminal()
}
