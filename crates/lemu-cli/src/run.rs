//! `lemu run`: a program with the terminal as its console.

use crate::{
    debug, exit, load,
    number::{self, grouped},
    picture,
    terminal::{self, Raw, Typed},
};
use clap::Args;
use lemu::{
    Computer, Execution, Input, Machine, Saved, Stop, Wait,
    riscv::{Device, Exception},
};
use std::{
    fs,
    io::{self, IsTerminal, Write},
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
  lemu run hello-riscv32-nemu.elf
  lemu run amtest-riscv32-nemu.bin --args k --screen
  lemu run snake-riscv32-nemu.elf --limit 200M --screenshot snake.png", load::boards()))]
pub struct Options {
    #[command(flatten)]
    load: load::Options,
    #[command(flatten)]
    console: ConsoleOptions,
    /// How many harts the machine has, from 1 to 8. They take turns of about 1000
    /// steps
    #[arg(long, value_name = "COUNT", default_value_t = 1, hide_default_value = true,
        value_parser = clap::value_parser!(u8).range(1..=8))]
    harts: u8,
    /// Open the debugger at the end, with everything that happened
    #[arg(short, long)]
    debug: bool,
    /// Save the whole run, for `lemu debug` or somebody else
    #[arg(long, value_name = "FILE")]
    save: Option<PathBuf>,
    /// Report how the run ended and how fast it was
    #[arg(short, long)]
    verbose: bool,
}

/// How a run is connected to the outside.
#[derive(Args, Default)]
#[group(skip)]
pub struct ConsoleOptions {
    /// Stop after this many steps, such as 5000 or 2G
    #[arg(long, value_name = "STEPS", value_parser = number::count)]
    pub limit: Option<u64>,
    /// Send this file to the serial line at the start, instead of standard input
    #[arg(short, long, value_name = "FILE")]
    input: Option<PathBuf>,
    /// Show the machine's screen in the terminal and send it the keys; as with
    /// --realtime, a key may end a sleep early
    #[arg(short, long)]
    screen: bool,
    /// Write the screen as a PNG file at the end
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,
    /// Let the machine's clock run no faster than the real one; implied by --screen,
    /// and on a terminal by a machine with a disk. A key may end the sleep of a program
    /// that waits for a timer, so that it is answered at once
    #[arg(long)]
    realtime: bool,
}

impl ConsoleOptions {
    pub fn is_empty(&self) -> bool {
        self.limit.is_none()
            && self.input.is_none()
            && !self.screen
            && self.screenshot.is_none()
            && !self.realtime
    }
}

/// How a run ended.
pub struct Ended {
    /// The exit code of the program, if it had one.
    pub halted: Option<u64>,
    /// What this process should exit with.
    pub status: u8,
    pub reason: String,
    pub elapsed: Duration,
}

/// The past is always recorded; it costs a few percent of the speed.
pub type Run = Execution<Machine>;

/// Steps between looks at the terminal. The machine's clock advances by 2 ms.
pub const BURST: u64 = 200_000;
/// How far the clock may run ahead in real time, in its ticks of 100 ns.
const AHEAD: u64 = 20_000;
/// The longest pause without a look at the terminal and at signals.
const PAUSE: u32 = 100;
/// How long a key stays down on terminals that do not report releases. Real
/// time, because the machine's clock may stand still while the program sleeps.
const KEY_HELD: Duration = Duration::from_millis(80);

pub fn run(options: &Options) -> Result<ExitCode, String> {
    if options.harts > 1 && (options.debug || options.save.is_some()) {
        return Err("--debug and --save work only for a machine with one hart yet".into());
    }
    let mut loaded = load::load_with(&options.load, options.harts)?;
    let run = &mut loaded.run;
    let start = run.position();
    let ended = follow(run, &options.console, |_| Ok(()))?;
    let steps = run.position() - start;
    if ended.halted.is_none() || options.verbose {
        let (steps, pc) = (grouped(steps), run.machine().pc());
        eprintln!(
            "lemu: {}, after {steps} steps, at pc {pc:#010x}",
            ended.reason
        );
    }
    if options.verbose {
        let seconds = ended.elapsed.as_secs_f64();
        let speed = steps as f64 / seconds.max(1e-9) / 1e6;
        eprintln!("lemu: {seconds:.3} s, {speed:.0} million steps per second");
    }
    if let Some(path) = &options.save {
        let saved = Saved::new(loaded.source.clone(), run, run.position());
        fs::write(path, saved.to_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    if options.debug {
        loaded.position = run.position();
        return debug::open(loaded);
    }
    Ok(ExitCode::from(ended.status))
}

/// Runs a machine with the terminal as its console until it ends. `begin` may
/// run it first, when input that was there from the start has been sent.
pub fn follow(
    run: &mut Run,
    options: &ConsoleOptions,
    begin: impl FnOnce(&mut Run) -> Result<(), String>,
) -> Result<Ended, String> {
    for (wanted, option) in [
        (options.screen, "--screen"),
        (options.screenshot.is_some(), "--screenshot"),
    ] {
        if wanted && run.machine().screen().is_none() {
            return Err(format!(
                "{option}: this machine has no screen; try --machine nemu"
            ));
        }
    }
    let mut console = Console::new(options, run)?;
    let started = Instant::now();
    begin(run)?;
    let stop = console.follow(run);
    let elapsed = started.elapsed();
    let in_vain = console.sender.in_vain();
    // What the display covered is printed once the terminal is back.
    let covered = console.close();
    io::stdout()
        .write_all(&covered)
        .map_err(|e| format!("cannot print: {e}"))?;
    if in_vain {
        eprintln!("lemu: the machine has nothing that reads the input it was sent");
    }
    if let (Some(path), Some(screen)) = (&options.screenshot, run.machine().screen()) {
        fs::write(path, picture::png(&screen)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let stop = stop?;
    let (status, reason) = describe(stop, run.machine());
    Ok(Ended {
        halted: match stop {
            Some(Stop::Halted(code)) => Some(code),
            _ => None,
        },
        status,
        reason,
        elapsed,
    })
}

/// The clock of a machine if it had kept pace with the real one since a moment.
struct Clock {
    since: Instant,
    /// What the machine's clock was then.
    from: u64,
}

const TICKS_PER_MILLISECOND: u64 = 10_000;

impl Clock {
    /// Begins at the present time of the machine.
    fn set(run: &Run) -> Self {
        Self {
            since: Instant::now(),
            from: run.machine().time(),
        }
    }

    fn time(&self) -> u64 {
        let passed = self.since.elapsed().as_nanos() as u64 / 100;
        self.from + passed
    }
}

/// The exit status and the words for an end; `None` is Ctrl+C.
fn describe(stop: Option<Stop<Exception>>, machine: &Machine) -> (u8, String) {
    match stop {
        // The low bits are all a process can pass on; a failure must not
        // become a success.
        Some(Stop::Halted(code)) => {
            let low = code as u8;
            let status = if low == 0 && code != 0 { 1 } else { low };
            (status, format!("the program ended with exit code {code}"))
        }
        Some(Stop::Limit) => (exit::LIMIT, "the step limit was reached".into()),
        Some(Stop::Waiting(Wait::Interrupt)) => (
            exit::FAULT,
            "the program sleeps and nothing will wake it".into(),
        ),
        Some(Stop::Waiting(Wait::Answer { addr, .. })) => (
            exit::FAULT,
            format!("the input ended, and the program reads from {addr:#x}"),
        ),
        Some(Stop::Fault(trap)) => {
            let hint = load::board_for(&trap, machine)
                .map(|(other, what)| format!(" (--machine {other} has {what})"));
            let off = load::float_is_off(&trap, machine);
            let hint = hint.or_else(|| off.then(|| format!(" ({})", load::FLOAT_IS_OFF)));
            (exit::FAULT, format!("{trap}{}", hint.unwrap_or_default()))
        }
        Some(Stop::Met) | None => (exit::INTERRUPTED, "interrupted".into()),
    }
}

/// Everything between the machine and the terminal.
pub struct Console {
    /// Becomes true when the user or the system wants the process to end.
    pub interrupted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    raw: Option<Raw>,
    display: Option<terminal::Display>,
    /// Whether more can arrive on standard input.
    open: bool,
    realtime: bool,
    clock: Clock,
    limit: u64,
    /// Output so far, while the display covers the terminal.
    output: Vec<u8>,
    sender: Sender,
    /// Keys to release, and when.
    held: Vec<(Instant, u8)>,
}

impl Console {
    pub fn new(options: &ConsoleOptions, run: &mut Run) -> Result<Self, String> {
        let mut open = options.input.is_none();
        let file = match &options.input {
            Some(path) => Some(fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?),
            // The whole of a redirected file is there from the start, so that
            // the run does not depend on when it is read.
            None if stdin_is_file() => Some(read_stdin()?),
            None => None,
        };
        let mut sender = Sender::default();
        if let Some(bytes) = file {
            // The keyboard stays with the terminal when a file has the serial line.
            open = options.screen && options.input.is_some();
            sender.send(run, &bytes);
            sender.finish(run);
        }
        // Only characters for a serial line are passed on one by one. Numbers for a
        // port are typed as lines, which the terminal shows and lets people edit.
        let mut devices = run.machine().devices();
        let serial = devices.any(|(_, device)| matches!(device, Device::Uart(_)));
        // An operating system never ends, and its timer never lets it wait. Without
        // a terminal, nothing may depend on how fast the host is.
        let system = run
            .machine()
            .devices()
            .any(|(_, device)| matches!(device, Device::Disk(disk) if disk.size().is_some()));
        let system = system && open && io::stdin().is_terminal();
        let display = options.screen.then(terminal::Display::open).transpose()?;
        Ok(Self {
            interrupted: terminal::interruption_or_end(),
            raw: if open && (serial || options.screen) {
                Raw::enter()
            } else {
                None
            },
            display,
            open,
            realtime: options.realtime || options.screen || system,
            clock: Clock::set(run),
            limit: options.limit.unwrap_or(u64::MAX),
            output: vec![],
            sender,
            held: vec![],
        })
    }

    /// Runs the machine to its end; `None` if the user interrupted it.
    fn follow(&mut self, run: &mut Run) -> Result<Option<Stop<Exception>>, String> {
        self.keep_time(run);
        let mut drawn = None;
        loop {
            let left = self.limit - run.position().min(self.limit);
            let mut stop = match self.due() {
                Some(due) if left > 0 => {
                    run.run_until(left.min(BURST), |machine| machine.time() > due)
                }
                _ => run.run(left.min(BURST)),
            };
            if stop == Stop::Limit && run.position() < self.limit {
                stop = Stop::Met;
            }
            let ended = !matches!(stop, Stop::Met | Stop::Waiting(_));
            self.print(run)?;
            if self.display.is_some()
                && (ended
                    || drawn.is_none_or(|at: Instant| at.elapsed() > Duration::from_millis(33)))
            {
                self.draw(run)?;
                drawn = Some(Instant::now());
            }
            if ended {
                return Ok(Some(stop));
            }
            if self.interrupted.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if !self.listen_or_rest(run, matches!(stop, Stop::Waiting(_))) {
                return Ok(Some(stop));
            }
        }
    }

    /// Begins to count real time now, from the present time of the machine.
    pub fn keep_time(&mut self, run: &Run) {
        self.clock = Clock::set(run);
    }

    /// The time at which the machine has to pause so as not to be ahead of the
    /// real clock, if it follows that. A sleeping program may get there within
    /// few steps.
    pub fn due(&self) -> Option<u64> {
        self.realtime.then(|| self.clock.time() + AHEAD)
    }

    /// Between two bursts, passes on what was typed, and pauses while the machine
    /// is ahead of the real clock or is `waiting` for something from outside.
    /// False if it waits and nothing more can come.
    pub fn listen_or_rest(&mut self, run: &mut Run, waiting: bool) -> bool {
        if waiting && !self.open {
            return false;
        }
        self.release(run);
        let mut patience = if waiting { PAUSE } else { 0 };
        if self.realtime && !waiting {
            let ahead = run.machine().time().saturating_sub(self.clock.time());
            patience = (ahead / TICKS_PER_MILLISECOND).min(PAUSE.into()) as u32;
        }
        if self.open {
            let heard = self.listen(run, patience);
            // The clock may be at the end of a sleep that this interrupts.
            // The answer is not to wait for the rest of it.
            if heard && run.machine().time() > self.clock.time() {
                self.keep_time(run);
            }
        } else {
            std::thread::sleep(Duration::from_millis(patience.into()));
        }
        true
    }

    /// Shows what the program has printed.
    pub fn print(&mut self, run: &mut Run) -> Result<(), String> {
        let output = run.take_output();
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

    fn draw(&mut self, run: &Run) -> Result<(), String> {
        let screen = run.machine().screen().expect("checked before the run");
        let tail = &self.output[self.output.len().saturating_sub(1000)..];
        let display = self.display.as_mut().expect("checked by the caller");
        display
            .draw(screen, tail)
            .map_err(|e| format!("cannot draw: {e}"))
    }

    /// Passes on what was typed, and says whether there was anything.
    ///
    /// Boards with a screen have a keyboard too. Elsewhere there is nothing a
    /// refused key could change.
    fn listen(&mut self, run: &mut Run, patience: u32) -> bool {
        match terminal::typed(patience) {
            Typed::Nothing => return false,
            Typed::Closed => {
                self.open = false;
                self.sender.finish(run);
                return false;
            }
            Typed::Bytes(bytes) if self.display.is_none() => {
                self.sender.send(run, &bytes);
            }
            Typed::Bytes(bytes) => {
                for key in terminal::keys(&bytes) {
                    let code = key.code;
                    if key.down != Some(false) && self.held.iter().all(|held| held.1 != code) {
                        let _ = run.send(Input::Key { code, down: true });
                    }
                    self.held.retain(|held| held.1 != code);
                    match key.down {
                        Some(true) => {}
                        Some(false) => {
                            let _ = run.send(Input::Key { code, down: false });
                        }
                        None => self.held.push((Instant::now() + KEY_HELD, code)),
                    }
                }
            }
        }
        true
    }

    fn release(&mut self, run: &mut Run) {
        let now = Instant::now();
        for &(_, code) in self.held.iter().filter(|held| held.0 <= now) {
            let _ = run.send(Input::Key { code, down: false });
        }
        self.held.retain(|held| held.0 > now);
    }

    /// Gives the terminal back. Returns the output it has not shown.
    fn close(self) -> Vec<u8> {
        drop(self.display);
        drop(self.raw);
        self.output
    }
}

/// Characters on their way into the machine: to its serial line, and as numbers
/// to loads that wait for one.
#[derive(Default)]
struct Sender {
    /// Digits of a number that is not complete yet.
    number: String,
    refused: bool,
    answered: bool,
}

impl Sender {
    fn send(&mut self, run: &mut Run, bytes: &[u8]) {
        for &byte in bytes {
            self.refused |= !run.send(Input::Serial(byte));
            if byte.is_ascii_whitespace() {
                self.finish(run);
            } else {
                self.number.push(byte.into());
            }
        }
    }

    /// To be called at the end of the input too, where no space follows.
    fn finish(&mut self, run: &mut Run) {
        let text = std::mem::take(&mut self.number);
        let value = match text.strip_prefix("0x") {
            Some(hex) => i64::from_str_radix(hex, 16),
            None => text.parse(),
        };
        match value {
            Ok(value) => self.answered |= run.send(Input::Answer(value as u64)),
            // On a serial line it is text like any other.
            Err(_) if self.refused && !text.is_empty() => {
                eprintln!("lemu: `{text}` is not a number, which is all this machine reads");
            }
            Err(_) => {}
        }
    }

    /// Whether the machine has nothing that could read what was sent.
    fn in_vain(&self) -> bool {
        self.refused && !self.answered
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
