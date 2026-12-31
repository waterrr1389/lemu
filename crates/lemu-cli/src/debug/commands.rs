//! The commands of the debugger.

use super::{
    Attached, Debugger, above, describe,
    expr::{self, Expr, Owner},
    memory,
    session::unattended,
    stops::{Kind, Point},
    timeline::{Reason, Timeline},
};
use crate::{
    load::{SymbolFile, Target},
    number, picture,
};
use lemu::{
    Accesses, Idle, Location, OnHart, Symbols, WrittenBy, history::Stepper, riscv::nemu::key_code,
};
use std::{fmt::Write as _, path::Path, sync::Arc};

/// The text to show, or `None` to end the debugger.
type Outcome = Result<Option<String>, String>;

struct Command<C: Target> {
    /// The first one is shown in the help; the others are for people who know
    /// GDB or NEMU's debugger.
    names: &'static [&'static str],
    arguments: &'static str,
    about: &'static str,
    run: fn(&mut Debugger<C>, &str) -> Result<String, String>,
}

const fn command<C: Target>(
    names: &'static [&'static str],
    arguments: &'static str,
    about: &'static str,
    run: fn(&mut Debugger<C>, &str) -> Result<String, String>,
) -> Command<C> {
    Command {
        names,
        arguments,
        about,
        run,
    }
}

impl<C: Target> Debugger<C> {
    /// The commands, in the groups in which the help shows them.
    const GROUPS: &'static [(&'static str, &'static [Command<C>])] = &[
        (
            "Moving",
            &[
                command(
                    &["step", "s", "si", "stepi"],
                    "[N]",
                    "execute N instructions",
                    step,
                ),
                command(
                    &["continue", "c"],
                    "[N]",
                    "run on to the next stop, or N steps",
                    cont,
                ),
                command(
                    &["next", "n", "ni"],
                    "[N]",
                    "the same, but with calls as one step",
                    next,
                ),
                command(
                    &["out", "finish", "fin"],
                    "",
                    "run until this function has returned",
                    out,
                ),
                command(
                    &["until", "u"],
                    "PLACE | CONDITION",
                    "run to an address, or until something holds",
                    until,
                ),
                command(
                    &["back", "bs", "rsi", "reverse-step", "reverse-stepi"],
                    "[N]",
                    "go back N instructions",
                    back,
                ),
                command(
                    &["back-next", "rn", "reverse-next"],
                    "[N]",
                    "the same, but with calls as one step",
                    back_next,
                ),
                command(
                    &["back-out", "reverse-finish"],
                    "",
                    "go back to where this function was called",
                    back_out,
                ),
                command(
                    &["reverse", "rc", "reverse-continue"],
                    "[N]",
                    "go back to the stop before, or N steps",
                    reverse,
                ),
                command(
                    &["goto", "g"],
                    "STEP | start | end | MARK",
                    "go to a position that has been executed",
                    goto,
                ),
                command(
                    &["mark"],
                    "NAME",
                    "name the present position, for `goto`",
                    mark,
                ),
            ],
        ),
        (
            "Stops",
            &[
                command(
                    &["break", "b"],
                    "PLACE [if CONDITION]",
                    "stop before an instruction",
                    breakpoint,
                ),
                command(
                    &["when"],
                    "CONDITION",
                    "stop when something begins to hold",
                    when,
                ),
                command(
                    &["watch", "w"],
                    "EXPRESSION",
                    "stop after a step that changes a value",
                    watch,
                ),
                command(
                    &["access", "awatch"],
                    "ADDRESS [SIZE]",
                    "stop after a step that reads or writes memory",
                    access,
                ),
                command(
                    &["rwatch"],
                    "ADDRESS [SIZE]",
                    "the same for reads only",
                    read_access,
                ),
                command(&["stops"], "", "list the stops", stops),
                command(&["delete", "d"], "[N]", "remove one stop, or all", delete),
            ],
        ),
        (
            "Looking",
            &[
                command(
                    &["registers", "regs", "r"],
                    "[NAME]",
                    "the registers, or one of them",
                    registers,
                ),
                command(
                    &["floats", "fregs"],
                    "",
                    "the floating point registers",
                    floats,
                ),
                command(&["csrs"], "", "the control registers", controls),
                command(
                    &["harts", "threads"],
                    "",
                    "where each hart is, which one steps next or is asleep",
                    harts,
                ),
                command(
                    &["hart", "thread"],
                    "N",
                    "look at another hart, and step that one",
                    hart,
                ),
                command(
                    &["print", "p"],
                    "EXPRESSION",
                    "the value of an expression",
                    print,
                ),
                command(
                    &["x"],
                    "[/N][w|h|b|g|s|i] ADDRESS",
                    "memory as words, bytes, text or instructions",
                    examine,
                ),
                command(
                    &["list", "l", "disassemble"],
                    "[PLACE]",
                    "the instructions around a place",
                    list,
                ),
                command(
                    &["trace", "t"],
                    "[N]",
                    "the last N steps and what they did",
                    trace,
                ),
                command(
                    &["last"],
                    "LOCATION",
                    "the step that wrote a register or memory last",
                    last,
                ),
                command(
                    &["origin", "why"],
                    "LOCATION",
                    "where the value there came from, copy by copy",
                    origin,
                ),
                command(
                    &["stack", "bt", "backtrace", "where"],
                    "",
                    "the calls that led here",
                    stack,
                ),
                command(
                    &["output"],
                    "",
                    "what the program has printed up to here",
                    output,
                ),
                command(
                    &["screen"],
                    "FILE",
                    "write the screen as a PNG file",
                    screen,
                ),
                command(
                    &["symbols"],
                    "[TEXT]",
                    "functions and objects whose name contains a text",
                    symbols,
                ),
                command(
                    &["add-symbols", "symbol-file", "add-symbol-file"],
                    "FILE [OFFSET]",
                    "names from another ELF file, such as vmlinux",
                    add_symbols,
                ),
                command(
                    &["add-user-symbols"],
                    "FILE [OFFSET]",
                    "names of a program that runs in processes",
                    add_user_symbols,
                ),
                command(
                    &["info", "i"],
                    "r | b | w | csr | functions",
                    "as in GDB",
                    info,
                ),
            ],
        ),
        (
            "Changing",
            &[
                command(
                    &["set"],
                    "LOCATION = EXPRESSION",
                    "change a register, the pc or memory",
                    set,
                ),
                command(
                    &["send"],
                    "TEXT",
                    "type on the serial line; \\n is Enter",
                    send,
                ),
                command(&["answer"], "NUMBER", "answer a read from outside", answer),
                command(&["key"], "NAME", "press and release a key", key),
                command(&["interrupt"], "CAUSE", C::INTERRUPT, interrupt),
            ],
        ),
        (
            "Futures",
            &[
                command(
                    &["fork"],
                    "[NAME]",
                    "copy the machine here and go on with the copy",
                    fork,
                ),
                command(&["machines", "forks"], "", "list the machines", machines),
                command(
                    &["blickwinkel"],
                    "",
                    "see from above where the machines parted",
                    blickwinkel,
                ),
                command(&["switch"], "NAME", "look at another machine", switch),
                command(
                    &["compare"],
                    "[NAME]",
                    "where another machine took another way, and what differs",
                    compare,
                ),
                command(&["save"], "FILE", "write the whole run to a file", save),
            ],
        ),
        (
            "",
            &[
                command(
                    &["help", "h"],
                    "[COMMAND]",
                    "this list, or how to use a command",
                    help,
                ),
                command(&["quit", "q", "exit"], "", "end the debugger", |_, _| {
                    Ok(String::new())
                }),
            ],
        ),
    ];
}

const SYMBOLS: &str = "\
Names from a file given with `add-symbols` hold everywhere, except in the memory
of processes. Those from `add-user-symbols` hold only in processes that have the
code of the file: some of it is in memory at its addresses, and nothing else is.
So another program at the same address never gets a wrong name. An address stays
bare if its program is not in memory yet, changes its own code, or was loaded
elsewhere than linked; then give the OFFSET, such as 0x2aaaaaa000. The names of
frames, `last`, `trace` and `origin` are those of the time.

Linux puts programs that can be anywhere, and shared libraries, at other places
in every process. `set randomize_va_space = 0` at `start_kernel` ends that. Then,
at a stop at `start_thread`, a1 less the entry address in the ELF file is the
OFFSET: of the dynamic loader if the program has one, otherwise of the program.

`init:main` is `main` of the program init. `break init:main` can be set before
init runs, and stops only in its processes; in its condition, a name that several
programs have is that of init. Other expressions need the program in the present
process.

Names of a kernel stay with its addresses. Linux uses the memory of its own init
functions and variables for something else once it has started; there they are
out of date.";

const LANGUAGE: &str = "\
Expressions have the operators of C. Values are unsigned. Names are registers
(a0, pc, mepc, or x0, sp, v0.lo, elr_el1), symbols, which stand for their address,
and `step`, the position. `*counter` is the word at that address, and u8[...],
u16[...], u32[...], u64[...] are other sizes. If the program translates
addresses, all of these are its own; p8[...] to p64[...] take physical ones.
`$a0` is the register even if a symbol has that name. A floating point register
stands for its bits. For those of RISC-V `set fa0 = 1.5` gives it a number, and
1.5f one of single precision; v0.lo and v0.hi are the halves of a vector register
of AArch64 and take bits only.
Numbers have as many bits as a register. Where registers have 32, those from
u64[...], floating point registers and `step` have 64, and so has what is
computed from them.

If a machine has several harts, one of them is looked at: registers, addresses
and `stack` are its own, and `step 5` or `back 5` are five steps of it while the
others take their turns. A position counts the steps of all. A stop goes over to
the hart that caused it. A `watch` or `when` keeps the hart it was made with; any
hart stops at a `break`.

Going back never loses anything. A change in the past begins another future,
and the machine as it was is kept under a name of its own; see `machines`.";

pub fn names<C: Target>() -> Vec<&'static str> {
    let commands = Debugger::<C>::GROUPS.iter().flat_map(|group| group.1);
    commands.map(|command| command.names[0]).collect()
}

fn find<C: Target>(name: &str) -> Option<&'static Command<C>> {
    let mut commands = Debugger::<C>::GROUPS.iter().flat_map(|group| group.1);
    commands.find(|command| command.names.contains(&name))
}

/// Splits a line into the command as it was written and its arguments.
fn parts(line: &str) -> (&str, &str) {
    let line = line.trim();
    // `x/8i main` has its format attached.
    let end = line.find(|c: char| c.is_whitespace() || c == '/');
    line.split_at(end.unwrap_or(line.len()))
}

/// The first name of the command in a line, if there is such a command.
pub fn name<C: Target>(line: &str) -> Option<&'static str> {
    find::<C>(parts(line).0).map(|command| command.names[0])
}

pub fn execute<C: Target>(debugger: &mut Debugger<C>, line: &str) -> Outcome {
    let line = line.trim();
    let (name, arguments) = parts(line);
    if name.is_empty() || name.starts_with('#') {
        return Ok(Some(String::new()));
    }
    let command = find(name).ok_or_else(|| {
        let similar = names::<C>()
            .into_iter()
            .find(|known| known.starts_with(name));
        match similar {
            Some(similar) => format!("there is no command `{name}`; did you mean `{similar}`?"),
            None => format!("there is no command `{name}`; `help` lists them"),
        }
    })?;
    if command.names[0] == "quit" {
        return Ok(None);
    }
    let moves = Debugger::<C>::GROUPS[0]
        .1
        .iter()
        .any(|moving| moving.names == command.names);
    debugger.repeat = if moves && command.names[0] != "goto" {
        line.into()
    } else {
        String::new()
    };
    (command.run)(debugger, arguments.trim()).map(Some)
}

/// The line about a command in the help.
fn usage<C: Target>(command: &Command<C>) -> String {
    let usage = format!("{} {}", command.names[0], command.arguments);
    format!("  {usage:<38} {}\n", command.about)
}

/// The help about all commands whose first name is `shown`.
pub fn overview<C: Target>(shown: impl Fn(&str) -> bool) -> String {
    let mut text = String::new();
    for (title, commands) in Debugger::<C>::GROUPS {
        let shown = commands.iter().filter(|command| shown(command.names[0]));
        let lines: String = shown.map(usage).collect();
        if !lines.is_empty() {
            let _ = write!(text, "{title}\n{lines}");
        }
    }
    text + "\n" + LANGUAGE
}

fn help<C: Target>(_: &mut Debugger<C>, name: &str) -> Result<String, String> {
    if !name.is_empty() {
        let command = find::<C>(name).ok_or_else(|| format!("there is no command `{name}`"))?;
        let others = &command.names[1..];
        let others = if others.is_empty() {
            String::new()
        } else {
            format!("  also: {}\n", others.join(", "))
        };
        let more = if command.names[0].ends_with("symbols") {
            format!("\n{SYMBOLS}\n")
        } else {
            String::new()
        };
        return Ok(usage(command) + &others + &more);
    }
    Ok(overview::<C>(|_| true))
}

/// A count, or a default if there is none.
fn count(text: &str, default: u64) -> Result<u64, String> {
    if text.is_empty() {
        Ok(default)
    } else {
        number::count(text)
    }
}

fn needed<'a>(text: &'a str, what: &str) -> Result<&'a str, String> {
    if text.is_empty() {
        Err(format!("{what} is missing"))
    } else {
        Ok(text)
    }
}

impl<C: Target> Debugger<C> {
    /// Moves on with the terminal attached, and shows where that led.
    fn forward(&mut self, limit: u64, points: &[Point<C>]) -> String {
        let interrupted = Arc::clone(&self.interrupted);
        self.moved(points, |timeline| {
            attached(timeline, |timeline, terminal| {
                timeline.forward(limit, points, &interrupted, |run| terminal.exchange(run))
            })
        })
    }

    fn backward(&mut self, limit: u64, points: &[Point<C>]) -> String {
        let interrupted = Arc::clone(&self.interrupted);
        self.moved(points, |timeline| {
            timeline.back(limit, points, &interrupted)
        })
    }

    /// Moves, and shows where that led.
    fn moved(
        &mut self,
        points: &[Point<C>],
        movement: impl FnOnce(&mut Timeline<C>) -> Reason<C::Trap>,
    ) -> String {
        let before = self.subject().timeline.hart();
        let reason = movement(&mut self.subject_mut().timeline);
        self.arrived(&reason, points, before)
    }

    fn step_calls(
        &mut self,
        times: u64,
        stepper: fn(&C, &Arc<Symbols>) -> Stepper,
    ) -> Result<String, String> {
        let points = self.points.clone();
        let before = self.subject().timeline.hart();
        let mut reason = Reason::Limit;
        for _ in 0..times {
            let subject = &mut self.session.subjects[self.current];
            let mut terminal = Attached::new(subject.timeline.execution());
            let symbols = Arc::clone(&subject.program.symbols);
            let stepper = |machine: &C| stepper(machine, &symbols);
            let timeline = &mut subject.timeline;
            reason = timeline.step(stepper, &points, &self.interrupted, |run| {
                terminal.exchange(run);
            });
            terminal.close();
            if reason != Reason::Limit {
                break;
            }
        }
        Ok(self.arrived(&reason, &points, before))
    }

    /// False at the start.
    fn step_back(&mut self, out: bool) -> Result<bool, String> {
        let subject = &mut self.session.subjects[self.current];
        let before = subject.timeline.position();
        subject.go_back(out, &self.interrupted)?;
        Ok(subject.timeline.position() < before)
    }

    /// Goes back over calls or out of them, until `count` times or the start.
    fn steps_back(&mut self, out: bool, count: u64) -> Result<String, String> {
        let before = self.subject().timeline.hart();
        for _ in 0..count {
            if !self.step_back(out)? {
                break;
            }
        }
        Ok(self.arrived(&Reason::Limit, &[], before))
    }

    /// Says why a movement ended and where. `before` is the hart that was looked at
    /// when it began.
    fn arrived(&self, reason: &Reason<C::Trap>, points: &[Point<C>], before: u8) -> String {
        let mut text = self.subject().explain(reason, points);
        if !text.is_empty() {
            text.push('\n');
        }
        let hart = self.subject().timeline.hart();
        if hart != before {
            let _ = writeln!(
                text,
                "Looking at hart {hart} now, no longer at hart {before}."
            );
        }
        text + &self.here()
    }

    fn add_point(&mut self, text: &str, kind: Kind<C>) -> String {
        let id = self.next_point;
        self.next_point += 1;
        self.points.push(Point {
            id,
            text: text.into(),
            kind,
        });
        format!(
            "{id}: {}",
            self.describe_point(&self.points[self.points.len() - 1])
        )
    }

    /// An address in code, with the name it has in processes of `owner`.
    fn describe_place(&self, addr: u64, owner: Option<&Owner>) -> String {
        let subject = self.subject();
        let label = owner.and_then(|owner| owner.0.symbols().label(addr));
        match (owner, label) {
            (Some(owner), Some(label)) => {
                format!("{addr:#010x} <{label}> in processes of {}", owner.0.name())
            }
            _ => describe::place(addr, &subject.scope()),
        }
    }

    fn describe_point(&self, point: &Point<C>) -> String {
        match &point.kind {
            Kind::Code { addr, owner, .. } => {
                format!(
                    "break {}, {}",
                    point.text,
                    self.describe_place(*addr, owner.as_ref())
                )
            }
            Kind::When { hart, condition } => {
                format!("when {}{}", point.text, self.whose(*hart, condition))
            }
            Kind::Change { hart, value } => {
                format!("watch {}{}", point.text, self.whose(*hart, value))
            }
            Kind::Access(watch) => {
                let reads = if watch.accesses == Accesses::Reads {
                    "reads"
                } else {
                    "accesses"
                };
                format!(
                    "{reads} of {}, {} bytes at {:#x}",
                    point.text, watch.size, watch.addr
                )
            }
        }
    }

    /// Whose registers a stop is about, if there are several harts and it matters.
    fn whose(&self, hart: u8, expression: &Expr) -> String {
        let reads = expression.reads();
        if self.subject().machine().harts() == 1 || reads.registers == 0 && !reads.other {
            return String::new();
        }
        format!(", on hart {hart}")
    }

    /// Tells about the machine that a change in the past has left behind.
    fn changed(&self, kept: Option<String>, text: String) -> String {
        match kept {
            Some(kept) => format!(
                "{text}\nThis is another future now. The one before the change is `{kept}`."
            ),
            None => text,
        }
    }

    fn send(&mut self, inputs: Vec<C::Input>) -> Result<String, String> {
        let kept = self
            .session
            .change(self.current, |timeline| timeline.send(inputs))?;
        Ok(self.changed(kept, String::new()))
    }
}

/// Lets a machine run with the terminal attached.
fn attached<C: Target>(
    timeline: &mut Timeline<C>,
    movement: impl FnOnce(&mut Timeline<C>, &mut Attached) -> Reason<C::Trap>,
) -> Reason<C::Trap> {
    let mut terminal = Attached::new(timeline.execution());
    let reason = movement(timeline, &mut terminal);
    terminal.close();
    reason
}

fn step<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let steps = count(text, 1)?;
    let interrupted = Arc::clone(&debugger.interrupted);
    // The effects of a few steps are more useful than where they led.
    let few = (1..=10).contains(&steps);
    let mut done = vec![];
    let run = |timeline: &mut Timeline<C>, terminal: &mut Attached| {
        if !few {
            return timeline.steps(steps, &interrupted, |run| terminal.exchange(run));
        }
        let reason;
        (reason, done) = timeline.each_step(steps, &interrupted, |run| terminal.exchange(run));
        reason
    };
    let line = debugger.moved(&[], |timeline| attached(timeline, run));
    let subject = debugger.subject();
    let effects = done.into_iter().filter_map(|step| subject.step_at(step));
    let effects = effects.map(|done| describe::step(&done, subject.symbols()) + "\n");
    Ok(effects.collect::<String>() + &line)
}

fn cont<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let limit = count(text, u64::MAX)?;
    let points = debugger.points.clone();
    Ok(debugger.forward(limit, &points))
}

fn next<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    debugger.step_calls(count(text, 1)?, Stepper::over)
}

fn out<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    debugger.step_calls(1, Stepper::out)
}

fn back_next<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    debugger.steps_back(false, count(text, 1)?)
}

fn back_out<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    debugger.steps_back(true, 1)
}

fn until<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let text = needed(text, "a place or a condition")?;
    // An address is a place; anything else is asked before every step.
    let kind = debugger.subject().until_point(text)?;
    let mut points = debugger.points.clone();
    points.push(Point {
        id: 0,
        text: text.into(),
        kind,
    });
    let result = debugger.forward(u64::MAX, &points);
    Ok(result.replacen("Stopped at 0: ", "Reached ", 1))
}

fn back<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let steps = count(text, 1)?;
    let interrupted = Arc::clone(&debugger.interrupted);
    Ok(debugger.moved(&[], |timeline| timeline.steps_back(steps, &interrupted)))
}

fn reverse<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let limit = count(text, u64::MAX)?;
    let points = debugger.points.clone();
    Ok(debugger.backward(limit, &points))
}

fn goto<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let text = needed(text, "a position")?;
    let timeline = &debugger.subject().timeline;
    let before = timeline.hart();
    let (position, hart) = match (text, debugger.marks.get(text)) {
        ("start", _) => (timeline.recording().start(), Some(before)),
        ("end", _) => (timeline.end(), Some(before)),
        (_, Some(&(position, hart))) => (position, Some(hart)),
        _ => {
            let position = number::count(text).map_err(|_| {
                format!("`{text}` is no position; give a step count, `start`, `end`, or a mark")
            })?;
            (position, None)
        }
    };
    let timeline = &mut debugger.subject_mut().timeline;
    timeline.go_to(position)?;
    // The number of a step means that one, whichever hart makes it.
    let hart = hart.unwrap_or(timeline.machine().hart());
    timeline.look_at(hart);
    Ok(debugger.arrived(&Reason::Limit, &[], before))
}

fn mark<C: Target>(debugger: &mut Debugger<C>, name: &str) -> Result<String, String> {
    let timeline = &debugger.subject().timeline;
    let place = (timeline.position(), timeline.hart());
    if name.is_empty() {
        let marks = debugger.marks.iter();
        let lines = marks.map(|(name, at)| format!("{name}: {}\n", describe::steps(at.0)));
        return Ok(lines.collect());
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) || ["start", "end"].contains(&name) {
        return Err("a mark needs a name that is not a number, `start` or `end`".into());
    }
    debugger.marks.insert(name.into(), place);
    Ok(format!("`goto {name}` comes back here."))
}

fn breakpoint<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    if text.is_empty() {
        return stops(debugger, "");
    }
    let kind = debugger.subject().code_point(text)?;
    Ok(debugger.add_point(text, kind))
}

fn when<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let kind = debugger
        .subject()
        .when_point(needed(text, "a condition")?)?;
    Ok(debugger.add_point(text, kind))
}

fn watch<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let kind = debugger
        .subject()
        .change_point(needed(text, "an expression")?)?;
    Ok(debugger.add_point(text, kind))
}

fn add_access<C: Target>(
    debugger: &mut Debugger<C>,
    text: &str,
    accesses: Accesses,
) -> Result<String, String> {
    let kind = debugger
        .subject()
        .access_point(needed(text, "an address")?, accesses)?;
    Ok(debugger.add_point(text, kind))
}

fn access<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    add_access(debugger, text, Accesses::All)
}

fn read_access<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    add_access(debugger, text, Accesses::Reads)
}

fn stops<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    if debugger.points.is_empty() {
        return Ok("There are no stops.".into());
    }
    let points = debugger.points.iter();
    let lines = points.map(|point| format!("{}: {}\n", point.id, debugger.describe_point(point)));
    Ok(lines.collect())
}

fn delete<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    if text.is_empty() {
        debugger.points.clear();
        return Ok("All stops are removed.".into());
    }
    let id: u32 = text
        .parse()
        .map_err(|_| "give the number of a stop, as `stops` lists them")?;
    let at = debugger.points.iter().position(|point| point.id == id);
    let at = at.ok_or_else(|| format!("there is no stop {id}"))?;
    debugger.points.remove(at);
    Ok(String::new())
}

fn columns(cells: &[(String, u64)], digits: usize) -> String {
    let width = cells.iter().map(|cell| cell.0.len()).max().unwrap_or(0);
    let mut text = String::new();
    for row in cells.chunks(4) {
        let row = row
            .iter()
            .map(|(name, value)| format!("{name:<width$} {value:0digits$x}"));
        let _ = writeln!(text, "{}", row.collect::<Vec<_>>().join("   "));
    }
    text
}

fn registers<C: Target>(debugger: &mut Debugger<C>, name: &str) -> Result<String, String> {
    if !name.is_empty() {
        return print(debugger, name);
    }
    let machine = debugger.subject().machine();
    let isa = machine.isa();
    let cells = isa.registers.iter().zip(0..);
    let cells = cells.filter(|(_, i)| !isa.is_float(*i));
    let cells = cells.map(|(name, i)| ((*name).into(), machine.register(i)));
    let text = columns(
        &cells.collect::<Vec<_>>(),
        describe::bits(&*machine) as usize / 4,
    );
    Ok(text + "pc   " + &debugger.next_line())
}

fn floats<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    let machine = debugger.subject().machine();
    let isa = machine.isa();
    let floats = isa.registers.iter().zip(0..);
    let floats: Vec<_> = floats.filter(|(_, i)| isa.is_float(*i)).collect();
    if floats.is_empty() {
        return Err("this machine has no floating point".into());
    }
    let width = floats.iter().map(|(name, _)| name.len()).max();
    let width = width.unwrap_or(0).max(4);
    let mut text = String::new();
    for row in floats.chunks(2) {
        let row = row.iter().map(|(name, i)| {
            let bits = machine.register(*i);
            let held = format!("{name:<width$} {bits:016x}");
            match describe::is_number(*i, machine) {
                true => format!("{held} {:<24}", C::float_text(bits)),
                false => held + "  ",
            }
        });
        let row = row.collect::<Vec<_>>().join(" ");
        let _ = writeln!(text, "{}", row.trim_end());
    }
    Ok(text)
}

fn controls<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    let machine = debugger.subject().machine();
    let controls = machine.controls().into_iter();
    let cells: Vec<_> = controls
        .filter_map(|(number, name)| Some((name, machine.control(number)?)))
        .filter(|(_, value)| *value != 0)
        .collect();
    Ok(columns(&cells, describe::bits(&*machine) as usize / 4) + "All others are zero.")
}

fn harts<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    let subject = debugger.subject();
    let (looked_at, computer) = (subject.machine().hart(), subject.machine().computer());
    let mut text = String::new();
    for hart in 0..computer.harts() {
        let machine = OnHart::new(computer, hart);
        let marker = if hart == looked_at { '*' } else { ' ' };
        let line = describe::line(machine, machine.pc(), &machine.scope(subject.symbols()));
        let state = match computer.idle_of(hart) {
            Some(Idle::Interrupt) => "  (asleep)",
            Some(Idle::Event) => "  (waits for an event)",
            Some(Idle::Off) => "  (off)",
            None if hart == computer.hart() => "  (steps next)",
            None => "",
        };
        let _ = writeln!(text, "{marker} {hart}  {line}{state}");
    }
    Ok(text)
}

fn hart<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let harts = debugger.subject().machine().harts();
    let hart = text.parse().ok().filter(|hart| *hart < harts);
    let hart = hart.ok_or_else(|| match harts {
        1 => "this machine has only hart 0".into(),
        _ => format!("give the number of a hart, from 0 to {}", harts - 1),
    })?;
    debugger.subject_mut().timeline.look_at(hart);
    Ok(debugger.here())
}

fn print<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    debugger.subject().show(needed(text, "an expression")?)
}

fn examine<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let subject = debugger.subject();
    // `/8i main` as in GDB, or `8 main` as in NEMU.
    let (format, place) = match text.strip_prefix('/') {
        Some(rest) => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        None => match text.split_once(char::is_whitespace) {
            Some((first, rest)) if first.bytes().all(|b| b.is_ascii_digit()) => (first, rest),
            _ => ("", text),
        },
    };
    let place = needed(place.trim(), "an address")?;
    let addr = subject.eval(place)?;
    let digits = format
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(format.len());
    let (number, unit) = format.split_at(digits);
    // GDB's `x` for hexadecimal says nothing new here.
    let unit = unit.trim_matches('x');
    let count = number.parse::<u64>().ok();
    let size = match unit {
        "i" => return instructions(debugger, addr, count.unwrap_or(10)),
        "s" => return string(debugger, addr),
        "" => u64::from(subject.machine().isa().word),
        "b" => 1,
        "h" => 2,
        "w" => 4,
        "g" => 8,
        _ => {
            return Err(format!(
                "there is no format `{unit}`; there are b, h, w, g, s and i"
            ));
        }
    };
    let count = count.unwrap_or(if size == 1 { 64 } else { 16 });
    let mut out = String::new();
    let per_line = 16 / size;
    for line in 0..count.min(1 << 16).div_ceil(per_line) {
        let start = addr.wrapping_add(16 * line);
        let _ = write!(out, "{start:#010x} ");
        let mut characters = String::new();
        for item in 0..per_line.min(count - line * per_line) {
            let at = start.wrapping_add(item * size);
            let mut bytes = [0; 8];
            if !memory::read(subject.machine(), at, &mut bytes[..size as usize]) {
                let _ = write!(out, " no memory at {at:#x}");
                return Ok(out);
            }
            let digits = 2 * size as usize;
            let _ = write!(out, " {:0digits$x}", u64::from_le_bytes(bytes));
            let shown = |b: &u8| {
                if (b' '..=b'~').contains(b) {
                    char::from(*b)
                } else {
                    '.'
                }
            };
            characters.extend(bytes[..size as usize].iter().map(shown));
        }
        if size == 1 {
            let missing = 3 * (per_line - per_line.min(count - line * per_line)) as usize;
            let _ = write!(out, "{:missing$}  {characters}", "");
        }
        out.push('\n');
    }
    Ok(out)
}

fn string<C: Target>(debugger: &Debugger<C>, addr: u64) -> Result<String, String> {
    let machine = debugger.subject().machine();
    let mut text = vec![];
    let mut byte = [0];
    while text.len() < 4096 {
        if !memory::read(machine, addr.wrapping_add(text.len() as u64), &mut byte) {
            if text.is_empty() {
                return Err(format!("there is no memory at {addr:#x}"));
            }
            break;
        }
        if byte[0] == 0 {
            break;
        }
        text.push(byte[0]);
    }
    Ok(format!("{:?}", String::from_utf8_lossy(&text)))
}

fn instructions<C: Target>(
    debugger: &Debugger<C>,
    mut addr: u64,
    count: u64,
) -> Result<String, String> {
    let subject = debugger.subject();
    let symbols = subject.scope();
    let mut text = String::new();
    for _ in 0..count {
        let Some((_, len, _)) = describe::instruction(subject.machine(), addr, &symbols) else {
            let _ = writeln!(text, "there is no memory at {addr:#x}");
            break;
        };
        let marker = if addr == subject.machine().pc() {
            "=>"
        } else {
            "  "
        };
        let line = describe::line(subject.machine(), addr, &symbols);
        let _ = writeln!(text, "{marker} {line}");
        addr += u64::from(len);
    }
    Ok(text)
}

fn list<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let subject = debugger.subject();
    if !text.is_empty() {
        let addr = subject.eval(text)?;
        return instructions(debugger, addr, 16);
    }
    // Instructions may be two or four bytes long, so those before the pc are
    // only known when there is a place to count from.
    let pc = subject.machine().pc();
    let symbols = subject.scope();
    let start = symbols.function_at(pc).map_or(pc, |function| function.addr);
    let mut before = vec![];
    let mut at = start;
    while at < pc {
        before.push(at);
        let found = describe::instruction(subject.machine(), at, &symbols);
        at += found.map_or(4, |instruction| u64::from(instruction.1));
    }
    let from = before.iter().rev().nth(4).or(before.first()).copied();
    instructions(debugger, from.unwrap_or(pc), 16)
}

fn trace<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let count = count(text, 10)?.min(10_000);
    let subject = debugger.subject();
    let steps = subject.recent(count, &debugger.interrupted);
    let steps = steps.ok_or("interrupted")?.into_iter();
    let lines = steps.map(|done| describe::step(&done, subject.symbols()) + "\n");
    Ok(lines.collect())
}

fn last<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let subject = debugger.subject();
    let location = subject.location(needed(text, "a register or a place in memory")?)?;
    let writer = subject.last_write(location, &debugger.interrupted);
    let writer = writer.ok_or("interrupted")?;
    let hart = writer.done.as_ref().map(|done| done.step.hart);
    let hart = hart.unwrap_or(subject.timeline.hart());
    let (position, line) = match writer.write {
        WrittenBy::Initial | WrittenBy::Earlier => {
            return Ok(format!(
                "{text} has had its value since the start of the recording."
            ));
        }
        WrittenBy::Edit(position) => (position, format!("{text} was changed by hand")),
        WrittenBy::Step(position) => {
            let done = writer.done.ok_or("the step is not in the recording")?;
            let (machine, step) = (done.machine(), &done.step);
            let symbols = machine.scope(subject.symbols());
            let line =
                describe::of_hart(step.hart, machine) + &describe::line(machine, step.pc, &symbols);
            (
                position,
                format!("{line}\n{}", describe::effects(step, machine, &symbols)),
            )
        }
    };
    debugger.marks.insert("last".into(), (position, hart));
    let position = number::grouped(position);
    Ok(format!("At {position}: {line}\n`goto last` goes there."))
}

fn origin<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let subject = debugger.subject();
    let location = subject.location(needed(text, "a register or a place in memory")?)?;
    let origins = subject.origin(location, &debugger.interrupted);
    let origins = origins.ok_or("interrupted")?;
    let mut out = String::new();
    for origin in &origins {
        let (place, value, via) = describe::origin(origin, subject);
        let _ = writeln!(out, "{place} = {value}: {via}");
        if let Some(done) = &origin.done {
            let _ = writeln!(out, "{}", describe::step(done, subject.symbols()));
        }
    }
    if out.is_empty() {
        return Err(format!("{text} cannot be read here"));
    }
    Ok(out)
}

fn stack<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    let subject = debugger.subject();
    let calls = subject.call_stack(&debugger.interrupted);
    let mut out = String::new();
    for (depth, call) in calls.ok_or("interrupted")?.iter().enumerate() {
        let _ = write!(
            out,
            "#{depth:<3} {:<20} {:<34} at {}",
            call.function,
            call.place,
            number::grouped(call.position)
        );
        if call.frame.trap {
            out += ", entered by a trap";
        }
        if call.frame.partial {
            out += ", began before the steps that are looked at here, so its callers are not known";
        }
        out.push('\n');
    }
    Ok(out)
}

fn compare<C: Target>(debugger: &mut Debugger<C>, name: &str) -> Result<String, String> {
    let name = (!name.is_empty()).then_some(name);
    let other = debugger.session.other(debugger.current, name)?;
    let (a, b) = (debugger.subject(), &debugger.session.subjects[other]);
    let result = a.timeline.ask(&debugger.interrupted, |recording| {
        lemu::history::compare(recording, b.timeline.recording())
    });
    let result = result.ok_or("they have no position in common, or this was interrupted")?;
    Ok(describe::comparison(&result, (a, b)))
}

fn output<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    let timeline = &debugger.subject().timeline;
    let position = timeline.position();
    let output = timeline.ask(&debugger.interrupted, |recording| {
        recording.output_at(position).map(<[u8]>::to_vec)
    });
    let output = output.ok_or("interrupted")?;
    Ok(String::from_utf8_lossy(&output).into())
}

fn screen<C: Target>(debugger: &mut Debugger<C>, path: &str) -> Result<String, String> {
    let screen = debugger.subject().machine().screen();
    let screen = screen.ok_or("this machine has no screen")?;
    let path = needed(path, "a file name")?;
    std::fs::write(path, picture::png(&screen)).map_err(|e| format!("{path}: {e}"))?;
    Ok(format!("Wrote {path}, frame {}.", screen.frames))
}

/// `FILE [OFFSET]`
fn add_file<C: Target>(
    debugger: &mut Debugger<C>,
    text: &str,
    user: bool,
) -> Result<String, String> {
    let text = needed(text, "a file name")?;
    let split = text.rsplit_once(char::is_whitespace);
    let split = split.and_then(|(path, offset)| Some((path, number::offset(offset).ok()?)));
    let (path, offset) = split.unwrap_or((text, 0));
    let file = SymbolFile {
        path: path.trim().into(),
        offset,
    };
    debugger.session.add_symbols(debugger.current, &file, user)
}

fn add_symbols<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    add_file(debugger, text, false)
}

fn add_user_symbols<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    add_file(debugger, text, true)
}

fn symbols<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    const MOST: usize = 200;
    let subject = debugger.subject();
    let mut out = String::new();
    let mut list = |symbols: &Symbols, title: String| {
        let all = symbols.functions().chain(symbols.objects());
        let found: Vec<_> = all.filter(|symbol| symbol.name.contains(text)).collect();
        if !found.is_empty() {
            out += &title;
        }
        for symbol in found.iter().take(MOST) {
            let _ = writeln!(
                out,
                "{:#010x} {:>6}  {}",
                symbol.addr, symbol.size, symbol.name
            );
        }
        if found.len() > MOST {
            let _ = writeln!(
                out,
                "and {} more; `symbols TEXT` narrows them down",
                found.len() - MOST
            );
        }
    };
    list(subject.symbols(), String::new());
    for program in subject.symbols().programs() {
        let here = if program.is_in(subject.machine().computer(), subject.machine().hart()) {
            "which this process runs"
        } else {
            "which this process does not run"
        };
        let title = format!("In the program {}, {here}:\n", program.name());
        list(program.symbols(), title);
    }
    if out.is_empty() {
        return Err(if text.is_empty() {
            "the program has no symbols; an ELF file has them, a flat image does not".into()
        } else {
            format!("no symbol contains `{text}`")
        });
    }
    Ok(out)
}

fn info<C: Target>(debugger: &mut Debugger<C>, what: &str) -> Result<String, String> {
    let (what, name) = what.split_once(char::is_whitespace).unwrap_or((what, ""));
    match what {
        "r" | "registers" => registers(debugger, name.trim()),
        "f" | "float" => floats(debugger, ""),
        "b" | "w" | "break" | "breakpoints" | "watchpoints" => stops(debugger, ""),
        "csr" | "csrs" => controls(debugger, ""),
        "s" | "machines" => machines(debugger, ""),
        "harts" | "threads" => harts(debugger, ""),
        "functions" | "symbols" => symbols(debugger, ""),
        _ => Err("there are `info` r, float, b, csr, functions and machines".into()),
    }
}

fn set<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let subject = debugger.subject();
    let names = subject.names();
    let usage = "write `set a0 = 5` or `set *0x80001000 = a0 + 1`";
    let (_, rest) = expr::parse_prefix(needed(text, "a place and a value")?, &names)?;
    let value = rest.strip_prefix('=').ok_or(usage)?;
    let place = text[..text.len() - rest.len()].trim();
    let edit = subject.assign(place, value)?;
    let location = subject.location(place).ok();
    drop(names);
    let kept = debugger
        .session
        .change(debugger.current, |timeline| timeline.edit(edit))?;
    let subject = debugger.subject();
    // Read back, because a register may not keep all bits.
    let shown = match location {
        Some(location) => subject.value(location).unwrap_or_default(),
        None => subject.machine().pc(),
    };
    let wide = matches!(location, Some(Location::Memory { size: 8, .. }));
    let shown = subject.in_words(shown, wide, location);
    Ok(debugger.changed(kept, format!("{place} = {shown}")))
}

/// Replaces `\n`, `\r`, `\t`, `\\` and `\xNN`.
fn unescape(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let (&code, after) = rest.split_first().ok_or("`\\` ends the text")?;
        rest = after;
        bytes.push(match code {
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'\\' => b'\\',
            b'x' => {
                let digits = rest.get(..2).and_then(|d| std::str::from_utf8(d).ok());
                let value = digits.and_then(|digits| u8::from_str_radix(digits, 16).ok());
                rest = rest.get(2..).unwrap_or_default();
                value.ok_or("`\\x` needs two hexadecimal digits")?
            }
            _ => return Err("there are \\n, \\r, \\t, \\\\ and \\xNN".into()),
        });
    }
    Ok(bytes)
}

fn send<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let bytes = unescape(needed(text, "the text")?)?;
    debugger.send(bytes.into_iter().map(C::serial).collect())
}

fn answer<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let value = debugger.subject().eval(needed(text, "a number")?)?;
    debugger.send(vec![C::answer(value)])
}

fn key<C: Target>(debugger: &mut Debugger<C>, name: &str) -> Result<String, String> {
    let code = key_code(name).ok_or_else(|| {
        let keys = lemu::riscv::nemu::KEYS.join(" ");
        format!("there is no key `{name}`; there are {keys}")
    })?;
    debugger.send(vec![C::key(code, true)])?;
    // Long enough for a program that looks 30 times a second.
    let subject = &mut debugger.session.subjects[debugger.current];
    subject
        .timeline
        .forward(5_000_000, &[], &debugger.interrupted, unattended);
    let kept = debugger.send(vec![C::key(code, false)])?;
    Ok(kept + "The key was down for 5,000,000 steps.")
}

fn interrupt<C: Target>(debugger: &mut Debugger<C>, text: &str) -> Result<String, String> {
    let cause = text
        .parse()
        .map_err(|_| format!("give a number to {}", C::INTERRUPT))?;
    let hart = debugger.subject().machine().hart();
    debugger.send(vec![C::interrupt(hart, cause)])
}

fn fork<C: Target>(debugger: &mut Debugger<C>, name: &str) -> Result<String, String> {
    let name = (!name.is_empty()).then_some(name);
    debugger.current = debugger.session.fork(debugger.current, name)?;
    let subject = debugger.subject();
    Ok(format!(
        "This is `{}` now, independent of the others.",
        subject.name
    ))
}

fn machines<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    let mut text = String::new();
    for (index, subject) in debugger.session.subjects.iter().enumerate() {
        let marker = if index == debugger.current { "*" } else { " " };
        let timeline = &subject.timeline;
        let (at, end) = (
            number::grouped(timeline.position()),
            number::grouped(timeline.end()),
        );
        let _ = write!(text, "{marker} {:<12} at {at} of {end}", subject.name);
        if let Some((parent, position)) = &subject.parent {
            let _ = write!(
                text,
                ", shares the past of {parent} up to {}",
                number::grouped(*position)
            );
        }
        text.push('\n');
    }
    Ok(text)
}

fn blickwinkel<C: Target>(debugger: &mut Debugger<C>, _: &str) -> Result<String, String> {
    Ok(above::draw(&debugger.session.subjects, debugger.current))
}

fn switch<C: Target>(debugger: &mut Debugger<C>, name: &str) -> Result<String, String> {
    debugger.current = debugger
        .session
        .find(needed(name, "the name of a machine")?)?;
    Ok(debugger.here())
}

fn save<C: Target>(debugger: &mut Debugger<C>, path: &str) -> Result<String, String> {
    let path = needed(path, "a file name")?;
    debugger.subject().save(Path::new(path))?;
    Ok(format!("`lemu debug {path}` continues here."))
}
