//! The debugger: a machine that can be stopped, looked at, changed, and moved
//! forwards and backwards in time.

mod above;
pub mod commands;
pub mod describe;
pub mod expr;
pub mod memory;
pub mod session;
pub mod stops;
pub mod timeline;

use crate::{
    load::{self, Loaded, Target},
    terminal::{self, Raw, Typed},
};
use clap::Args;
use lemu::Execution;
use rustyline::{
    Completer, Config, Editor, Helper, Highlighter, Hinter, Validator, completion::Pair,
    error::ReadlineError, history::FileHistory,
};
use session::{Session, Subject};
use std::{
    collections::BTreeMap,
    io::{self, IsTerminal, Write},
    process::ExitCode,
    sync::{Arc, atomic::AtomicBool, atomic::Ordering::Relaxed},
};
use stops::Point;

/// Stop a program anywhere, go back, and change what happens next
///
/// Commands are read from standard input; `help` lists them. Ctrl+C pauses the
/// program. A file saved by `lemu run --save` or by the debugger opens where
/// it was saved, with its past.
#[derive(Args)]
#[command(after_help = format!("{}\nExamples:
  lemu debug hello-riscv32-nemu.elf
  lemu debug prog.elf -x 'break main' -x continue -x 'print a0'
  lemu debug kernel.elf --harts 3 -x harts", load::boards()))]
pub struct Options {
    #[command(flatten)]
    load: load::Options,
    #[command(flatten)]
    harts: load::Harts,
    /// A command to execute first; may be given several times
    #[arg(short = 'x', long = "command", value_name = "COMMAND")]
    commands: Vec<String>,
    /// End after the commands given with -x
    #[arg(long, requires = "commands")]
    batch: bool,
}

pub fn run(options: &Options) -> Result<ExitCode, String> {
    match load::load(&options.load, options.harts.get()?, None)? {
        load::Any::Riscv(loaded) => run_loaded(options, loaded),
        load::Any::Aarch64(loaded) => run_loaded(options, loaded),
    }
}

fn run_loaded<C: Target>(options: &Options, loaded: Loaded<C>) -> Result<ExitCode, String> {
    let mut debugger = Debugger::new(loaded)?;
    println!("{}", debugger.greeting());
    for command in &options.commands {
        println!("> {command}");
        if !debugger.execute(command)? {
            return Ok(ExitCode::SUCCESS);
        }
    }
    if options.batch {
        return Ok(ExitCode::from(u8::from(debugger.failed)));
    }
    debugger.converse()
}

/// Opens the debugger on a run that has been made already.
pub fn open<C: Target>(loaded: Loaded<C>) -> Result<ExitCode, String> {
    let mut debugger = Debugger::new(loaded)?;
    println!("{}", debugger.greeting());
    debugger.converse()
}

pub struct Debugger<C: Target> {
    pub session: Session<C>,
    /// Index of the machine that commands are about.
    pub current: usize,
    points: Vec<Point<C>>,
    next_point: u32,
    /// Named positions, and the hart that was looked at there.
    marks: BTreeMap<String, (u64, u8)>,
    interrupted: Arc<AtomicBool>,
    /// Whether a command failed, for scripts.
    failed: bool,
    /// The command that an empty line repeats.
    repeat: String,
}

/// Completes commands, and names in what follows them.
#[derive(Helper, Completer, Highlighter, Hinter, Validator)]
struct Assistant {
    #[rustyline(Completer)]
    names: Completion,
}

struct Completion {
    commands: Vec<&'static str>,
    names: Vec<String>,
}

impl rustyline::completion::Completer for Completion {
    type Candidate = Pair;
    fn complete(
        &self,
        line: &str,
        at: usize,
        _: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let line = &line[..at];
        let start = line
            .rfind(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-')))
            .map_or(0, |at| at + 1);
        let word = &line[start..];
        let pair = |name: &str| Pair {
            display: name.into(),
            replacement: format!("{name} "),
        };
        let first = line[..start].trim().is_empty();
        let found: Vec<_> = if first {
            let commands = self.commands.iter();
            commands
                .filter(|name| name.starts_with(word))
                .map(|name| pair(name))
                .collect()
        } else {
            let names = self.names.iter();
            names
                .filter(|name| name.starts_with(word))
                .map(|name| pair(name))
                .collect()
        };
        Ok((start, found))
    }
}

impl<C: Target> Debugger<C> {
    fn new(loaded: Loaded<C>) -> Result<Self, String> {
        let mut debugger = Self::with(loaded, terminal::interruption())?;
        // What a run before the debugger printed is on the terminal already.
        debugger.subject_mut().timeline.discard_output();
        terminal::end_when_asked();
        Ok(debugger)
    }

    /// Long commands are given up when `interrupted` becomes true.
    pub fn with(loaded: Loaded<C>, interrupted: Arc<AtomicBool>) -> Result<Self, String> {
        let subjects = vec![Subject::new("main", loaded)?];
        Ok(Self {
            session: Session {
                subjects,
                ..Session::default()
            },
            current: 0,
            points: vec![],
            next_point: 1,
            marks: BTreeMap::new(),
            interrupted,
            failed: false,
            repeat: String::new(),
        })
    }

    pub fn subject(&self) -> &Subject<C> {
        &self.session.subjects[self.current]
    }

    pub fn subject_mut(&mut self) -> &mut Subject<C> {
        &mut self.session.subjects[self.current]
    }

    fn greeting(&self) -> String {
        let subject = self.subject();
        let symbols = subject.symbols().functions().count();
        format!(
            "{} on {}, {} functions known. `help` lists the commands.\n{}",
            subject.program.name,
            subject.source.board,
            symbols,
            self.here()
        )
    }

    /// The instruction that the hart that is looked at executes next.
    fn next_line(&self) -> String {
        let machine = self.subject().machine();
        describe::line(machine, machine.pc(), &self.subject().scope())
    }

    /// The same with the hart, if there are several.
    fn here(&self) -> String {
        let machine = self.subject().machine();
        describe::of_hart(machine.hart(), machine) + &self.next_line()
    }

    fn prompt(&self) -> String {
        let subject = self.subject();
        let position = crate::number::grouped(subject.timeline.position());
        let position = if subject.timeline.is_past() {
            let end = crate::number::grouped(subject.timeline.end());
            format!("{position} of {end}")
        } else {
            position
        };
        let machine = subject.machine();
        let hart = describe::of_hart(machine.hart(), machine);
        format!("({} {hart}at {position}) ", subject.name)
    }

    /// Executes one command and prints its result. False if it was the last.
    fn execute(&mut self, line: &str) -> Result<bool, String> {
        self.interrupted.store(false, Relaxed);
        let result = commands::execute(self, line);
        let mut out = io::stdout().lock();
        let written = match result {
            Ok(None) => return Ok(false),
            Ok(Some(text)) if text.is_empty() => Ok(()),
            Ok(Some(text)) => writeln!(out, "{}", text.trim_end()),
            Err(error) => {
                self.failed = true;
                writeln!(out, "Error: {error}")
            }
        };
        written
            .and_then(|()| out.flush())
            .map(|()| true)
            .map_err(|e| format!("cannot print: {e}"))
    }

    /// Reads commands until the end of the input.
    fn converse(&mut self) -> Result<ExitCode, String> {
        let interactive = io::stdin().is_terminal();
        let config = Config::builder().auto_add_history(true).build();
        let mut editor = Editor::<Assistant, FileHistory>::with_config(config)
            .map_err(|e| format!("cannot read commands: {e}"))?;
        editor.set_helper(Some(Assistant {
            names: self.completion(),
        }));
        loop {
            let prompt = if interactive {
                self.prompt()
            } else {
                String::new()
            };
            let line = match editor.readline(&prompt) {
                Ok(line) => line,
                Err(ReadlineError::Interrupted) => {
                    println!("`quit` ends the debugger.");
                    continue;
                }
                Err(ReadlineError::Eof) => break,
                Err(error) => return Err(format!("cannot read commands: {error}")),
            };
            // An empty line repeats moves, as in other debuggers.
            let line = if line.trim().is_empty() && interactive {
                self.repeat.clone()
            } else {
                line
            };
            if !interactive {
                println!("> {line}");
            }
            if !self.execute(&line)? {
                break;
            }
        }
        // A script tells by the exit code whether everything worked.
        let failed = self.failed && !interactive;
        Ok(ExitCode::from(u8::from(failed)))
    }

    fn completion(&self) -> Completion {
        let symbols = self.subject().symbols();
        let machine = self.subject().machine();
        let programs = symbols.programs().iter().map(|program| program.symbols());
        let mut names: Vec<_> = std::iter::once(symbols)
            .chain(programs)
            .flat_map(|symbols| symbols.functions().chain(symbols.objects()))
            .map(|symbol| symbol.name.clone())
            .collect();
        names.extend(machine.isa().registers.iter().map(|name| (*name).into()));
        names.extend(machine.controls().into_iter().map(|control| control.1));
        Completion {
            commands: commands::names::<C>(),
            names,
        }
    }
}

/// Connects the terminal with a machine that runs in the debugger: output is
/// shown, and what is typed goes to the serial line.
struct Attached {
    raw: Option<Raw>,
    /// Whether the output ends within a line.
    open_line: bool,
}

impl Attached {
    fn new<C: Target>(run: &Execution<C>) -> Self {
        Self {
            raw: if run.machine().has_serial() {
                Raw::enter()
            } else {
                None
            },
            open_line: false,
        }
    }

    /// Gives the terminal back, with the cursor at the start of a line.
    fn close(self) {
        drop(self.raw);
        if self.open_line {
            println!();
        }
    }

    fn exchange<C: Target>(&mut self, run: &mut Execution<C>) {
        let output = run.take_output();
        if let Some(last) = output.last() {
            self.open_line = *last != b'\n';
            let mut out = io::stdout().lock();
            // The debugger goes on without a reader; its next result reports it.
            let _ = out.write_all(&output).and_then(|()| out.flush());
        }
        if self.raw.is_some()
            && let Typed::Bytes(bytes) = terminal::typed(0)
        {
            for byte in bytes {
                let _ = run.send(C::serial(byte));
            }
        }
    }
}
