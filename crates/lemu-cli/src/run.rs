//! `lemu run`: a program with the terminal as its console.

use crate::{
    debug::{self, describe::is_off, timeline},
    exit,
    load::{self, Hint, Loaded, Target},
    number::{self, grouped},
    picture,
    terminal::{self, Raw, Typed},
};
use clap::Args;
use lemu::{Execution, Inspect, OnHart, STEPS_PER_TICK, Saved, Stop, Wait};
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
  lemu run Image --initrd initrd.cpio --append console=ttyAMA0
  lemu run snake-riscv32-nemu.elf --limit 200M --screenshot snake.png", load::boards()))]
pub struct Options {
    #[command(flatten)]
    load: load::Options,
    #[command(flatten)]
    console: ConsoleOptions,
    #[command(flatten)]
    harts: load::Harts,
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
    /// Let the machine's clock run no faster than the real one; implied by --screen.
    /// On a terminal, a machine with a disk computes at full speed without this, and
    /// only its sleep takes real time. A key may end the sleep of a program that waits
    /// for a timer, so that it is answered at once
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
pub type Run<C> = Execution<C>;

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
    let harts = options.harts.get()?;
    match load::load(&options.load, harts, None)? {
        load::Any::Riscv(loaded) => run_loaded(options, loaded),
        load::Any::Aarch64(loaded) => run_loaded(options, loaded),
    }
}

fn run_loaded<C: Target>(options: &Options, mut loaded: Loaded<C>) -> Result<ExitCode, String> {
    let run = &mut loaded.run;
    if !options.debug {
        forget_snapshots(run);
    }
    // It may have been saved in `lemu gdb` while one hart went on alone.
    timeline::release(run);
    let start = run.position();
    let ended = follow(run, &options.console, |_| Ok(()))?;
    let steps = run.position() - start;
    if ended.halted.is_none() || options.verbose {
        let (steps, pc) = (grouped(steps), OnHart::next(run.machine()).pc());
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

/// For a run in which nobody will go back: lets its recording keep no snapshots
/// but the first and the last one, which it always has. The events stay, and
/// they are all that saving needs.
pub fn forget_snapshots<C: Target>(run: &mut Run<C>) {
    run.set_memory(0);
}

/// Runs a machine with the terminal as its console until it ends. `begin` may
/// run it first, when input that was there from the start has been sent.
pub fn follow<C: Target>(
    run: &mut Run<C>,
    options: &ConsoleOptions,
    begin: impl FnOnce(&mut Run<C>) -> Result<(), String>,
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

/// Which part of a machine's time takes as long as in reality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pace {
    /// All of it, for programs that look at the clock while they compute.
    Everything,
    /// The time that passes while all harts sleep. The clock also moves on by
    /// steps, but how long those take is up to the host.
    Sleep,
}

impl Pace {
    /// How much of the machine's clock does not count, because steps moved it.
    #[inline(always)]
    fn computed<C: Inspect>(self, machine: &C) -> u64 {
        match self {
            Self::Everything => 0,
            Self::Sleep => machine.position() / STEPS_PER_TICK,
        }
    }
}

/// When a machine has to pause for the real clock.
#[derive(Clone, Copy)]
pub struct Due {
    pace: Pace,
    /// The machine's clock at that moment, if it computes no more than it had at
    /// the beginning.
    time: u64,
    computed: u64,
}

impl Due {
    /// The same with what the machine has computed since. A program may set the
    /// clock to anything, so it is compared as it is and does not wrap around.
    #[inline(always)]
    fn at<C: Inspect>(self, machine: &C) -> u64 {
        let computed = self.pace.computed(machine).saturating_sub(self.computed);
        self.time.saturating_add(computed)
    }

    #[inline(always)]
    pub fn has_passed<C: Inspect>(self, machine: &C) -> bool {
        machine.time() > self.at(machine)
    }
}

/// The time of a machine if it had kept pace with the real one since a moment.
struct Clock {
    pace: Pace,
    since: Instant,
    /// What the machine's clock was then, and how much of it was computed.
    from: u64,
    computed: u64,
}

const TICKS_PER_MILLISECOND: u64 = 10_000;

impl Clock {
    /// Begins at the present time of the machine.
    fn set<C: Target>(pace: Pace, run: &Run<C>) -> Self {
        Self {
            pace,
            since: Instant::now(),
            from: run.machine().time(),
            computed: pace.computed(run.machine()),
        }
    }

    /// When the machine is so many ticks ahead of the real clock.
    fn due(&self, ahead: u64) -> Due {
        let passed = self.since.elapsed().as_nanos() as u64 / 100;
        Due {
            pace: self.pace,
            time: self.from.saturating_add(passed + ahead),
            computed: self.computed,
        }
    }

    /// How far the machine is ahead, in ticks.
    fn ahead<C: Target>(&self, run: &Run<C>) -> u64 {
        let machine = run.machine();
        machine.time().saturating_sub(self.due(0).at(machine))
    }
}

/// The exit status and the words for an end; `None` is Ctrl+C.
fn describe<C: Target>(stop: Option<Stop<C::Trap>>, machine: &C) -> (u8, String) {
    match stop {
        // The low bits are all a process can pass on; a failure must not
        // become a success.
        Some(Stop::Halted(code)) => {
            let low = code as u8;
            let status = if low == 0 && code != 0 { 1 } else { low };
            (status, format!("the program ended with exit code {code}"))
        }
        Some(Stop::Limit) => (exit::LIMIT, "the step limit was reached".into()),
        Some(Stop::Waiting(Wait::Interrupt)) if is_off(machine) => {
            (exit::FAULT, "the program has turned all harts off".into())
        }
        Some(Stop::Waiting(Wait::Interrupt)) => (
            exit::FAULT,
            "the program sleeps and nothing will wake it".into(),
        ),
        Some(Stop::Waiting(Wait::Answer { addr, .. })) => (
            exit::FAULT,
            format!("the input ended, and the program reads from {addr:#x}"),
        ),
        Some(Stop::Fault(trap)) => {
            let hint = match C::hint(&trap, OnHart::next(machine)) {
                Some(Hint::Board { name, has }) => format!(" (--machine {name} has {has})"),
                Some(Hint::Program(advice)) => format!(" ({advice})"),
                None => String::new(),
            };
            (exit::FAULT, format!("{trap}{hint}"))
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
    /// The real clock, if the machine follows it.
    clock: Option<Clock>,
    limit: u64,
    /// Output so far, while the display covers the terminal.
    output: Vec<u8>,
    sender: Sender,
    /// Keys to release, and when.
    held: Vec<(Instant, u8)>,
}

impl Console {
    pub fn new<C: Target>(options: &ConsoleOptions, run: &mut Run<C>) -> Result<Self, String> {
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
        let serial = run.machine().has_serial();
        // An operating system never ends, and its timer never lets it wait. Without
        // a terminal, nothing may depend on how fast the host is.
        let system = run.machine().disk().is_some() && open && io::stdin().is_terminal();
        let pace = if options.realtime || options.screen {
            Some(Pace::Everything)
        } else {
            system.then_some(Pace::Sleep)
        };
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
            clock: pace.map(|pace| Clock::set(pace, run)),
            limit: options.limit.unwrap_or(u64::MAX),
            output: vec![],
            sender,
            held: vec![],
        })
    }

    /// Runs the machine to its end; `None` if the user interrupted it.
    fn follow<C: Target>(&mut self, run: &mut Run<C>) -> Result<Option<Stop<C::Trap>>, String> {
        self.keep_time(run);
        let mut drawn = None;
        loop {
            let left = self.limit - run.position().min(self.limit);
            let mut stop = match self.due() {
                Some(due) if left > 0 => {
                    run.run_until(left.min(BURST), |machine| due.has_passed(machine))
                }
                _ => run.run(left.min(BURST)),
            };
            if stop == Stop::Limit && run.position() < self.limit {
                stop = Stop::Met;
            }
            let ended = !matches!(stop, Stop::Met | Stop::Waiting(_)) || is_off(run.machine());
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
    pub fn keep_time<C: Target>(&mut self, run: &Run<C>) {
        if let Some(clock) = &mut self.clock {
            *clock = Clock::set(clock.pace, run);
        }
    }

    /// When the machine has to pause so as not to be ahead of the real clock, if
    /// it follows that. A sleeping program may get there within few steps.
    pub fn due(&self) -> Option<Due> {
        self.clock.as_ref().map(|clock| clock.due(AHEAD))
    }

    /// Between two bursts, passes on what was typed, and pauses while the machine
    /// is ahead of the real clock or is `waiting` for something from outside.
    /// False if it waits and nothing more can come.
    pub fn listen_or_rest<C: Target>(&mut self, run: &mut Run<C>, waiting: bool) -> bool {
        if waiting && !self.open {
            return false;
        }
        self.release(run);
        let mut patience = if waiting { PAUSE } else { 0 };
        if let Some(clock) = &self.clock
            && !waiting
        {
            patience = (clock.ahead(run) / TICKS_PER_MILLISECOND).min(PAUSE.into()) as u32;
        }
        let mut heard = false;
        if self.open {
            heard = self.listen(run, patience);
        } else {
            std::thread::sleep(Duration::from_millis(patience.into()));
        }
        if let Some(clock) = &self.clock {
            let ahead = clock.ahead(run) > 0;
            // The clock may be at the end of a sleep that a key interrupts. The answer
            // is not to wait for the rest of it. And the time in which a program computed
            // or waited for a key does not shorten its next sleep.
            if ahead && heard || !ahead && clock.pace == Pace::Sleep {
                self.keep_time(run);
            }
        }
        true
    }

    /// Shows what the program has printed.
    pub fn print<C: Target>(&mut self, run: &mut Run<C>) -> Result<(), String> {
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

    fn draw<C: Target>(&mut self, run: &Run<C>) -> Result<(), String> {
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
    fn listen<C: Target>(&mut self, run: &mut Run<C>, patience: u32) -> bool {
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
                        let _ = run.send(C::key(code, true));
                    }
                    self.held.retain(|held| held.1 != code);
                    match key.down {
                        Some(true) => {}
                        Some(false) => {
                            let _ = run.send(C::key(code, false));
                        }
                        None => self.held.push((Instant::now() + KEY_HELD, code)),
                    }
                }
            }
        }
        true
    }

    fn release<C: Target>(&mut self, run: &mut Run<C>) {
        let now = Instant::now();
        for &(_, code) in self.held.iter().filter(|held| held.0 <= now) {
            let _ = run.send(C::key(code, false));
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
    fn send<C: Target>(&mut self, run: &mut Run<C>, bytes: &[u8]) {
        for &byte in bytes {
            self.refused |= !run.send(C::serial(byte));
            if byte.is_ascii_whitespace() {
                self.finish(run);
            } else {
                self.number.push(byte.into());
            }
        }
    }

    /// To be called at the end of the input too, where no space follows.
    fn finish<C: Target>(&mut self, run: &mut Run<C>) {
        let text = std::mem::take(&mut self.number);
        let value = match text.strip_prefix("0x") {
            Some(hex) => i64::from_str_radix(hex, 16),
            None => text.parse(),
        };
        match value {
            Ok(value) => self.answered |= run.send(C::answer(value as u64)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::{
        Computer,
        riscv::{Config, Input, Machine, RAM_BASE},
    };

    type Run = super::Run<Machine>;

    /// The first hart sleeps until its timer rings after 100 ms, again and
    /// again. Others do as `other` says.
    fn sleeper(harts: u8, other: u32) -> Run {
        let program = [
            0xf140_2573, // csrr a0, mhartid
            0x0200_42b7, // lui t0, 0x2004
            0x0200_c337, // lui t1, 0x200c
            0x0800_0393, // li t2, 0x80
            0x0205_1063, // bnez a0, other
            0x3043_9073, // csrw mie, t2
            0xff83_3583, // again: ld a1, -8(t1)
            0x000f_4637, // lui a2, 0xf4
            0x00c5_85b3, // add a1, a1, a2
            0x00b2_b023, // sd a1, 0(t0)
            0x1050_0073, // wfi
            0xfedf_f06f, // j again
            other,       // other:
            0xffdf_f06f, // j other
        ];
        let config = Config {
            harts,
            xlen: lemu::riscv::Xlen::Rv64,
            ..Config::default()
        };
        let mut machine = Machine::new(config).unwrap();
        let image: Vec<u8> = program.iter().flat_map(|i: &u32| i.to_le_bytes()).collect();
        assert!(machine.write(RAM_BASE, &image));
        Execution::new(machine)
    }

    const NOP: u32 = 0x13;
    const WFI: u32 = 0x1050_0073;
    /// Of the machine's clock, in 100 ms.
    const TICKS: u64 = 1_000_000;

    #[test]
    fn only_sleep_of_the_whole_machine_waits_for_the_real_clock() {
        for (harts, other, sleeps) in [(1, NOP, true), (3, WFI, true), (3, NOP, false)] {
            let mut run = sleeper(harts, other);
            let due = Clock::set(Pace::Sleep, &run).due(TICKS / 2);
            let stop = run.run_until(20_000, |machine| due.has_passed(machine));
            assert_eq!(stop == Stop::Met, sleeps, "{harts} harts");
        }
        // Computing counts only for a machine that follows the clock in everything.
        let mut run = sleeper(3, NOP);
        let dues = [Pace::Sleep, Pace::Everything].map(|pace| Clock::set(pace, &run).due(0));
        run.run(20_000_000);
        assert_eq!(dues.map(|due| due.has_passed(run.machine())), [false, true]);
    }

    /// A console that follows the sleep of a machine, and hears nothing.
    #[cfg(unix)]
    fn console(run: &mut Run) -> Console {
        let options = ConsoleOptions {
            input: Some("/dev/null".into()),
            ..ConsoleOptions::default()
        };
        let mut console = Console::new(&options, run).unwrap();
        console.clock = Some(Clock::set(Pace::Sleep, run));
        console
    }

    /// Runs for the first sleep of 100 ms, and tells whether it is to be waited for.
    #[cfg(unix)]
    fn first_sleep_waits(console: &Console, run: &mut Run) -> bool {
        let due = console.due().unwrap();
        run.run_until(13, |machine| due.has_passed(machine)) == Stop::Met
    }

    #[cfg(unix)]
    #[test]
    fn computing_does_not_shorten_the_next_sleep() {
        let mut run = sleeper(1, NOP);
        let mut console = console(&mut run);
        // The host has been busy for a second, and the machine has not slept.
        console.clock.as_mut().unwrap().since -= Duration::from_secs(1);
        assert!(console.listen_or_rest(&mut run, false));
        assert!(first_sleep_waits(&console, &mut run));
    }

    #[test]
    fn a_run_that_nobody_goes_back_in_keeps_no_snapshots_between_its_ends() {
        // Enough steps for several snapshots.
        const STEPS: u64 = 20_000_000;
        let snapshots = |run: &Run| run.recording().snapshots().count();
        let mut kept = sleeper(2, NOP);
        kept.run(STEPS);
        assert!(snapshots(&kept) > 3);
        let mut run = sleeper(2, NOP);
        forget_snapshots(&mut run);
        run.run(STEPS);
        assert_eq!(snapshots(&run), 2);
        // What saving takes, and the state, are those of any run.
        assert!(run.send(Input::Turn { hart: 1, steps: 1 }));
        assert!(kept.send(Input::Turn { hart: 1, steps: 1 }));
        assert_eq!(run.recording().events(), kept.recording().events());
        assert!(run.machine() == kept.machine());
        // Snapshots that were there already go as well.
        forget_snapshots(&mut kept);
        assert_eq!(snapshots(&kept), 2);
    }

    #[test]
    fn a_clock_that_is_set_back_does_not_stop_the_machine() {
        for pace in [Pace::Sleep, Pace::Everything] {
            let mut run = sleeper(1, NOP);
            run.run(20_000);
            let due = Clock::set(pace, &run).due(0);
            // sd zero, -8(t1): the clock begins again.
            let edit = lemu::Edit::Memory {
                addr: run.machine().pc_of(0),
                bytes: 0xfe03_3c23_u32.to_le_bytes().into(),
            };
            assert!(run.edit(edit).is_ok());
            run.run(1);
            assert!(run.machine().time() < 100);
            assert!(!due.has_passed(run.machine()));
        }
    }

    #[test]
    fn a_sleep_without_a_foreseeable_end_is_waited_for() {
        // Kernels stop a 32-bit timer by its upper half alone.
        const NEVER: u64 = 0xffff_ffff_0000_0000;
        for pace in [Pace::Sleep, Pace::Everything] {
            let mut run = sleeper(1, NOP);
            let due = Clock::set(pace, &run).due(AHEAD);
            // Up to the addition for the timer.
            run.run(8);
            let edit = lemu::Edit::Register {
                hart: 0,
                index: 11,
                value: NEVER,
            };
            assert!(run.edit(edit).is_ok());
            let stop = run.run_until(3, |machine| due.has_passed(machine));
            assert_eq!(stop, Stop::Met, "{pace:?}");
        }
    }
}
