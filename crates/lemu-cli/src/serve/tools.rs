//! What a program can ask for.

use super::{
    arguments::{Arguments, expression},
    present::{self, hex},
};
use crate::{
    debug::{
        describe,
        session::{Done, Session, Subject},
        stops::Detail,
        timeline::Reason,
    },
    load::{self, Loaded, Target},
    number, picture,
    run::Run,
};
use lemu::{
    Location, OnHart, Turns, aarch64,
    history::Stepper,
    riscv::{
        self,
        nemu::{KEYS, key_code},
    },
};
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

/// Steps of a run that names no limit: a few seconds.
const RUN_LIMIT: u64 = 200_000_000;
/// Most steps whose effects are listed at once.
const LISTED: u64 = 200;

/// Something that can be asked for, whatever kind of machine it is about.
pub struct Tool {
    pub name: &'static str,
    pub about: &'static str,
    /// Properties of a JSON schema.
    pub parameters: fn() -> Value,
    pub required: &'static [&'static str],
    /// Whether it only looks.
    looks: bool,
    action: Action,
}

/// What a tool does.
enum Action {
    /// It is about machines of all kinds.
    All(fn(&mut Server, &Arguments) -> Outcome),
    /// It works with a machine of one kind: the same function for each.
    On(Work<riscv::Machine>, Work<aarch64::Machine>),
}

type Work<C> = fn(&mut Machines<C>, &Arguments) -> Outcome;

pub enum Reply {
    Data(Value),
    /// A PNG file, and what there is to say about it.
    Picture(Vec<u8>, Value),
}

impl From<Map<String, Value>> for Reply {
    fn from(data: Map<String, Value>) -> Self {
        Self::Data(data.into())
    }
}

type Outcome = Result<Reply, String>;

impl Tool {
    /// The form of the Model Context Protocol.
    pub fn describe(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.about,
            "inputSchema": {
                "type": "object",
                "properties": (self.parameters)(),
                "required": self.required,
                "additionalProperties": false,
            },
            "annotations": {
                "readOnlyHint": self.looks,
                "destructiveHint": self.name == "remove" || self.name == "save",
                "openWorldHint": false,
            },
        })
    }
}

fn machine() -> Value {
    json!({
        "type": "string",
        "description": "Name of the machine; without it, the one used last",
    })
}

fn hart() -> Value {
    json!({
        "type": "integer",
        "description": "Of several harts, the one whose registers and addresses are meant; \
                        without it, the one used last or that caused the last stop",
    })
}

fn location() -> Value {
    json!({
        "type": "string",
        "description": "A register (`a0`, `x0`, `mepc`, `elr_el1`), memory (`*0x80001000`, `*counter`, `u8[sp + 3]`), \
                        or an address or object, which means the value there",
    })
}

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "load",
        about: "Make a machine from an ELF file for RISC-V or AArch64, the `Image` of a Linux kernel for \
                AArch64, a flat image, or a run saved by `save`. \
                It stops before the first instruction, or where the run was saved.",
        parameters: || {
            json!({
                "path": {"type": "string"},
                "name": {"type": "string", "description": "What to call the machine; `main` if free"},
                "machine": {
                    "type": "string",
                    "enum": load::board_names(),
                    "description": "Devices around the processor; follows from the program if left out",
                },
                "memory": {"type": "string", "description": "Size of the RAM, such as `32M`"},
                "disk": {
                    "type": "string",
                    "description": "File with the contents of the disk; it is never changed",
                },
                "initrd": {
                    "type": "string",
                    "description": "File with the RAM disk that a kernel for AArch64 finds in memory",
                },
                "append": {
                    "type": "string",
                    "description": "The command line of a kernel for AArch64, such as `console=ttyAMA0`",
                },
                "rv64": {"type": "boolean", "description": "Run a flat image as a 64-bit program"},
                "args": {"type": "string", "description": "The arguments of an AM program; a kernel takes `append`"},
                "harts": {
                    "type": "integer",
                    "description": "How many harts take turns on the memory, from 1 to 8; 1 if left out",
                },
                "turns": {
                    "type": "integer",
                    "description": "Steps of a turn on average; shorter ones show races more often",
                },
                "seed": {
                    "type": "integer",
                    "description": "Another order of the harts for each number; the same one repeats a run",
                },
            })
        },
        required: &["path"],
        looks: false,
        action: Action::All(Server::load),
    },
    Tool {
        name: "run",
        about: "Run to the first of several stops, forwards or backwards in time. Backwards it \
                ends before the step in question. Says why it ended and what was printed.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "stops": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "`break PLACE [if CONDITION]`: before an instruction. \
                                    `when CONDITION`: when it begins to hold. \
                                    `watch EXPRESSION`: after a step that changed the value. \
                                    `access ADDRESS [SIZE]`: after a read or write there.",
                },
                "back": {"type": "boolean"},
                "steps": {
                    "type": ["integer", "string"],
                    "description": "Most steps to run, such as 5000 or `2G`; forwards `200M` if left out",
                },
            })
        },
        required: &[],
        looks: false,
        action: Action::On(run, run),
    },
    Tool {
        name: "step",
        about: "Execute a few instructions and tell what each did. Of several harts, one is \
                stepped while the others take their turns.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "steps": {"type": "integer", "description": "1 if left out"},
                "calls": {
                    "type": "string",
                    "enum": ["into", "over", "out"],
                    "description": "Go into calls (as without this), take them as one step, or run \
                                    until the present function has returned",
                },
                "back": {"type": "boolean"},
            })
        },
        required: &[],
        looks: false,
        action: Action::On(step, step),
    },
    Tool {
        name: "goto",
        about: "Go to any position that has been executed.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "position": {"type": ["integer", "string"], "description": "A step count, `start` or `end`"},
            })
        },
        required: &["position"],
        looks: false,
        action: Action::On(goto, goto),
    },
    Tool {
        name: "registers",
        about: "All registers, and the control registers that are not zero.",
        parameters: || json!({"machine": machine(), "hart": hart()}),
        required: &[],
        looks: true,
        action: Action::On(registers, registers),
    },
    Tool {
        name: "evaluate",
        about: "The values of expressions, such as `a0 - *limit` or `u8[buffer + 2]`.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "expressions": {"type": "array", "items": {"type": "string"}},
            })
        },
        required: &["expressions"],
        looks: true,
        action: Action::On(evaluate, evaluate),
    },
    Tool {
        name: "memory",
        about: "Read memory as words, bytes, or text up to the first zero.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "address": {"type": ["string", "integer"], "description": "An expression, such as `sp`"},
                "size": {"type": ["integer", "string"], "description": "In bytes; 64 if left out"},
                "as": {"type": "string", "enum": ["words", "bytes", "text"]},
            })
        },
        required: &["address"],
        looks: true,
        action: Action::On(memory, memory),
    },
    Tool {
        name: "code",
        about: "Disassemble instructions.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "at": {"type": ["string", "integer"], "description": "Where to begin, such as `main`; the pc if left out"},
                "count": {"type": "integer", "description": "16 if left out"},
            })
        },
        required: &[],
        looks: true,
        action: Action::On(code, code),
    },
    Tool {
        name: "add_symbols",
        about: "Take names from another ELF file: from a kernel that the program loads (`vmlinux`), \
                or with `user` from a program or library that runs in processes. Names of the \
                latter count only where the memory of the process holds the code of the file.",
        parameters: || {
            json!({
                "machine": machine(),
                "path": {"type": "string"},
                "user": {"type": "boolean", "description": "Whether it runs in user mode, in processes"},
                "offset": {
                    "type": "string",
                    "description": "What to add to the addresses in the file, such as `0x2aaaaaa000` \
                                    or `-0x1000`; only if it runs elsewhere than it was linked for",
                },
            })
        },
        required: &["path"],
        looks: false,
        action: Action::On(add_symbols, add_symbols),
    },
    Tool {
        name: "symbols",
        about: "Functions and objects of the program, with address and size.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "containing": {"type": "string", "description": "Part of the name"},
            })
        },
        required: &[],
        looks: true,
        action: Action::On(symbols, symbols),
    },
    Tool {
        name: "stack",
        about: "The open calls, innermost first, with the position each call was made at.",
        parameters: || json!({"machine": machine(), "hart": hart()}),
        required: &[],
        looks: true,
        action: Action::On(stack, stack),
    },
    Tool {
        name: "trace",
        about: "The latest steps before the present position and what each did.",
        parameters: || {
            json!({
                "machine": machine(),
                "steps": {"type": "integer", "description": "10 if left out, at most 200"},
            })
        },
        required: &[],
        looks: true,
        action: Action::On(trace, trace),
    },
    Tool {
        name: "last_write",
        about: "The step that wrote a register or memory last, before the present position.",
        parameters: || json!({"machine": machine(), "hart": hart(), "location": location()}),
        required: &["location"],
        looks: true,
        action: Action::On(last_write, last_write),
    },
    Tool {
        name: "origin",
        about: "Where a value came from: every place it was copied from, the latest first, up to \
                the step that computed it or read it from outside.",
        parameters: || json!({"machine": machine(), "hart": hart(), "location": location()}),
        required: &["location"],
        looks: true,
        action: Action::On(origin, origin),
    },
    Tool {
        name: "change",
        about: "Change registers or memory, or send input. In the past this begins another \
                future; the machine as it was is kept under the name that is returned.",
        parameters: || {
            json!({
                "machine": machine(),
                "hart": hart(),
                "set": {
                    "type": "object",
                    "description": "Values by location, both expressions: {\"a0\": 5, \"*counter\": \"a1 + 1\", \"pc\": \"main\"}. A floating point register of RISC-V also takes a number: {\"fa0\": 1.5}, or \"1.5f\" for single precision",
                },
                "type": {"type": "string", "description": "Text for the serial line; end a command with \\n"},
                "answers": {
                    "type": "array",
                    "items": {"type": ["integer", "string"]},
                    "description": "Numbers for reads that wait for one",
                },
                "press": {"type": "array", "items": {"type": "string"}, "description": "Keys to press, such as `A` or `RETURN`"},
                "release": {"type": "array", "items": {"type": "string"}, "description": "Keys to release; run some steps in between"},
                "interrupt": {
                    "type": "integer",
                    "description": format!(
                        "For RISC-V, {}. For AArch64, {}",
                        riscv::Machine::INTERRUPT,
                        aarch64::Machine::INTERRUPT
                    ),
                },
            })
        },
        required: &[],
        looks: false,
        action: Action::On(change, change),
    },
    Tool {
        name: "fork",
        about: "Copy a machine as it is here, with its past. The copy costs little and goes its own way.",
        parameters: || {
            json!({
                "machine": machine(),
                "name": {"type": "string", "description": "What to call the copy"},
            })
        },
        required: &[],
        looks: false,
        action: Action::On(fork, fork),
    },
    Tool {
        name: "compare",
        about: "Where two machines took different ways, and what differs at their ends.",
        parameters: || {
            json!({"machine": machine(), "with": {
                "type": "string",
                "description": "The other machine; the other future of this one if left out",
            }})
        },
        required: &[],
        looks: true,
        action: Action::On(compare, compare),
    },
    Tool {
        name: "machines",
        about: "All machines, and where each one and its harts are.",
        parameters: || json!({}),
        required: &[],
        looks: true,
        action: Action::All(Server::machines),
    },
    Tool {
        name: "remove",
        about: "Forget a machine.",
        parameters: || json!({"machine": machine()}),
        required: &["machine"],
        looks: false,
        action: Action::All(Server::remove),
    },
    Tool {
        name: "output",
        about: "What the program has printed up to the present position; of a long text the end.",
        parameters: || json!({"machine": machine()}),
        required: &[],
        looks: true,
        action: Action::On(output, output),
    },
    Tool {
        name: "screen",
        about: "The picture on the screen of the machine.",
        parameters: || json!({"machine": machine()}),
        required: &[],
        looks: true,
        action: Action::On(screen, screen),
    },
    Tool {
        name: "save",
        about: "Write the whole run to a file that `load`, `lemu debug` and others can open.",
        parameters: || json!({"machine": machine(), "path": {"type": "string"}}),
        required: &["path"],
        looks: false,
        action: Action::On(save, save),
    },
];

/// The machines of every kind. A name belongs to one of them all.
pub struct Server {
    riscv: Machines<riscv::Machine>,
    aarch64: Machines<aarch64::Machine>,
    /// The kind of the machine that is meant when none is named.
    current: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Riscv,
    Aarch64,
}

impl Server {
    pub fn new(interrupted: Arc<AtomicBool>) -> Self {
        Self {
            riscv: Machines::new(Arc::clone(&interrupted)),
            aarch64: Machines::new(interrupted),
            current: Kind::Riscv,
        }
    }

    pub fn call(&mut self, tool: &Tool, arguments: &Arguments) -> Outcome {
        let result = match tool.action {
            Action::All(run) => run(self, arguments),
            Action::On(riscv, aarch64) => {
                self.choose(arguments)?;
                match self.current {
                    Kind::Riscv => riscv(&mut self.riscv, arguments),
                    Kind::Aarch64 => aarch64(&mut self.aarch64, arguments),
                }
            }
        };
        // A call may have added machines or taken some away.
        self.riscv.session.others = self.aarch64.names();
        self.aarch64.session.others = self.riscv.names();
        result
    }

    /// Finds out which kind of machine a call is about.
    fn choose(&mut self, arguments: &Arguments) -> Result<(), String> {
        if let Some(name) = arguments.text("machine")? {
            self.current = match self.riscv.session.find(name) {
                Ok(_) => Kind::Riscv,
                Err(_) if self.aarch64.session.find(name).is_ok() => Kind::Aarch64,
                Err(error) => return Err(error),
            };
        }
        Ok(())
    }

    /// Makes a machine of the kind that the program is for.
    fn load(&mut self, arguments: &Arguments) -> Outcome {
        // Either kind knows the names of all.
        let session = &self.riscv.session;
        let name = match arguments.text("name")? {
            Some(name) => session.new_name(name)?,
            None => session
                .new_name("main")
                .unwrap_or_else(|_| session.free_name("main")),
        };
        let board = arguments.text("machine")?.map(load::board).transpose()?;
        let options = load::Options {
            program: PathBuf::from(arguments.text("path")?.unwrap_or_default()),
            machine: board,
            memory: arguments.text("memory")?.map(number::size).transpose()?,
            disk: arguments.text("disk")?.map(PathBuf::from),
            initrd: arguments.text("initrd")?.map(PathBuf::from),
            append: arguments.text("append")?.map(Into::into),
            symbols: vec![],
            user_symbols: vec![],
            rv64: arguments.flag("rv64")?,
            args: arguments.text("args")?.map(Into::into),
        };
        let harts = harts(arguments)?;
        match load::load(&options, harts, Some(&self.riscv.interrupted))? {
            load::Any::Riscv(loaded) => {
                let result = self.riscv.add(&name, loaded)?;
                self.current = Kind::Riscv;
                Ok(result)
            }
            load::Any::Aarch64(loaded) => {
                let result = self.aarch64.add(&name, loaded)?;
                self.current = Kind::Aarch64;
                Ok(result)
            }
        }
    }

    fn machines(&mut self, _: &Arguments) -> Outcome {
        let machines = [self.riscv.list(), self.aarch64.list()].concat();
        Ok(Reply::Data(json!({ "machines": machines })))
    }

    fn remove(&mut self, arguments: &Arguments) -> Outcome {
        self.choose(arguments)?;
        let left = match self.current {
            Kind::Riscv => self.riscv.remove(arguments)?,
            Kind::Aarch64 => self.aarch64.remove(arguments)?,
        };
        if left == 0 {
            self.current = match self.current {
                Kind::Riscv => Kind::Aarch64,
                Kind::Aarch64 => Kind::Riscv,
            };
        }
        self.machines(arguments)
    }
}

/// The machines of one kind.
pub struct Machines<C: Target> {
    session: Session<C>,
    /// The machine that is meant when none is named.
    current: usize,
    interrupted: Arc<AtomicBool>,
}

impl<C: Target> Machines<C> {
    pub fn new(interrupted: Arc<AtomicBool>) -> Self {
        Self {
            session: Session::default(),
            current: 0,
            interrupted,
        }
    }

    /// Chooses the machine a call is about.
    fn choose(&mut self, arguments: &Arguments) -> Result<&mut Subject<C>, String> {
        if let Some(name) = arguments.text("machine")? {
            self.current = self.session.find(name)?;
        }
        let subject = self.session.subjects.get_mut(self.current);
        let subject = subject.ok_or("no machine is loaded; call `load` first")?;
        if let Some(hart) = arguments.count("hart")? {
            let harts = subject.machine().harts();
            let known = u8::try_from(hart).ok().filter(|hart| *hart < harts);
            let known = known
                .ok_or_else(|| format!("there is no hart {hart}; {} has {harts}", subject.name))?;
            subject.timeline.look_at(known);
        }
        Ok(subject)
    }

    fn names(&self) -> Vec<String> {
        let subjects = self.session.subjects.iter();
        subjects.map(|subject| subject.name.clone()).collect()
    }

    fn list(&self) -> Vec<Value> {
        let machines = self.session.subjects.iter().map(|subject| {
            let mut result = present::here(subject);
            result.insert("program".into(), subject.program.name.clone().into());
            if subject.machine().harts() > 1 {
                result.insert("harts".into(), present::harts(subject));
            }
            if let Some((parent, position)) = &subject.parent {
                let parent = json!({"machine": parent, "until": position});
                result.insert("shares_the_past_of".into(), parent);
            }
            Value::Object(result)
        });
        machines.collect()
    }

    /// Forgets the machine a call is about, and tells how many are left.
    fn remove(&mut self, arguments: &Arguments) -> Result<usize, String> {
        self.choose(arguments)?;
        self.session.subjects.remove(self.current);
        let left = self.session.subjects.len();
        self.current = left.saturating_sub(1);
        Ok(left)
    }

    /// Takes a machine that was loaded, and tells where it is.
    fn add(&mut self, name: &str, loaded: Loaded<C>) -> Outcome {
        let subject = Subject::new(name, loaded)?;
        let mut result = present::here(&subject);
        result.insert("isa".into(), subject.machine().isa().name.into());
        result.insert("board".into(), subject.source.board.clone().into());
        let functions = subject.symbols().functions().count();
        result.insert("functions".into(), functions.into());
        self.session.subjects.push(subject);
        self.current = self.session.subjects.len() - 1;
        Ok(result.into())
    }
}

/// How many harts a new machine gets, and their turns.
fn harts(arguments: &Arguments) -> Result<(u8, Turns), String> {
    let harts = arguments.count("harts")?.unwrap_or(1);
    let harts = u8::try_from(harts).ok().filter(|n| (1..=8).contains(n));
    let harts = harts.ok_or("`harts` is a number from 1 to 8")?;
    let mean = arguments.count("turns")?;
    let mean = mean.map(|steps| u32::try_from(steps).ok().filter(|steps| *steps > 0));
    let mean = match mean {
        Some(None) => return Err("`turns` is a number of steps from 1 on".into()),
        Some(mean) => mean,
        None => None,
    };
    let seed = arguments.count("seed")?;
    if harts < 2 && (mean.is_some() || seed.is_some()) {
        return Err("`turns` and `seed` need `harts` of at least 2".into());
    }
    load::turns(harts, mean, seed).map(|turns| (harts, turns))
}

fn run<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let back = arguments.flag("back")?;
    let steps = arguments.count("steps")?;
    let subject = machines.choose(arguments)?;
    let points = arguments.expressions("stops")?;
    let points = points
        .iter()
        .zip(1..)
        .map(|(text, id)| subject.point(id, text));
    let points = points.collect::<Result<Vec<_>, _>>()?;
    let mut printed = vec![];
    subject.timeline.discard_output();
    let limit = steps.unwrap_or(if back { u64::MAX } else { RUN_LIMIT });
    let reason = if back {
        subject.timeline.back(limit, &points, &interrupted)
    } else {
        let timeline = &mut subject.timeline;
        timeline.forward(limit, &points, &interrupted, |run| {
            printed.extend(run.take_output());
        })
    };
    let mut result = present::here(subject);
    let mut why = stopped(&reason, limit, subject.machine());
    if reason == Reason::Limit && !points.is_empty() {
        why += " without a stop; `run` again goes on";
    }
    result.insert("stopped".into(), why.into());
    if let Reason::Hit(hit) = &reason {
        let point = points.iter().find(|point| point.id == hit.id);
        result.insert("stop".into(), point.map(|point| point.text.clone()).into());
        match &hit.detail {
            Detail::Reached => {}
            Detail::Unasked(why) => {
                let why = format!("the condition cannot be asked here: {why}");
                result.insert("problem".into(), why.into());
            }
            Detail::Changed(old, new) => {
                result.insert("before".into(), old.map(hex).into());
                result.insert("after".into(), new.map(hex).into());
            }
            Detail::Accessed(_) => {}
        }
        if matches!(hit.detail, Detail::Changed(..) | Detail::Accessed(_)) {
            let done = subject.step_at(hit.step);
            let done = done.map(|done| present::step(subject, &done));
            result.insert("step".into(), done.into());
        }
    }
    present::output(&mut result, &printed);
    Ok(result.into())
}

/// Why a movement ended, and what can be done about it.
fn stopped<C: Target>(reason: &Reason<C::Trap>, limit: u64, machine: OnHart<C>) -> String {
    use lemu::{Stop, Wait};
    match reason {
        Reason::Hit(_) => "at a stop".into(),
        Reason::Limit => format!("after {}", describe::steps(limit)),
        Reason::Start => "at the start of the recording".into(),
        Reason::Interrupted => "interrupted".into(),
        Reason::Held { hart } => format!("hart {hart} cannot go on alone"),
        Reason::Idle { hart, steps } => {
            format!(
                "hart {hart} has not made a step in {}; it {}, and `step` again waits on",
                describe::steps(*steps),
                describe::why_idle(&*machine, *hart)
            )
        }
        Reason::Stopped(stop) => {
            let hint = match stop {
                Stop::Waiting(Wait::Answer { .. }) => "; `change` with `answers` sends one",
                Stop::Waiting(Wait::Interrupt) if describe::is_off(&*machine) => "",
                Stop::Waiting(Wait::Interrupt) => "; `change` with `interrupt` sends one",
                Stop::Fault(_) => "; `trace`, `stack` and `origin` show how it came to this",
                _ => "",
            };
            describe::stop(stop, machine) + hint
        }
    }
}

fn step<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let back = arguments.flag("back")?;
    let steps = arguments.count("steps")?.unwrap_or(1);
    let calls = arguments.text("calls")?.unwrap_or("into");
    let subject = machines.choose(arguments)?;
    let before = subject.timeline.position();
    let mut printed = vec![];
    subject.timeline.discard_output();
    let mut reason = Reason::Limit;
    let mut listed = None;
    match (calls, back) {
        ("into", false) => {
            let timeline = &mut subject.timeline;
            let live = |run: &mut Run<C>| printed.extend(run.take_output());
            if steps <= LISTED {
                let made;
                (reason, made) = timeline.each_step(steps, &interrupted, live);
                let made = made.into_iter().filter_map(|at| subject.step_at(at));
                listed = Some(made.collect());
            } else {
                reason = timeline.steps(steps, &interrupted, live);
            }
        }
        ("into", true) => reason = subject.timeline.steps_back(steps, &interrupted),
        ("over" | "out", _) => {
            for _ in 0..steps {
                if back {
                    subject.go_back(calls == "out", &interrupted)?;
                    continue;
                }
                let new = if calls == "out" {
                    Stepper::out
                } else {
                    Stepper::over
                };
                let symbols = Arc::clone(&subject.program.symbols);
                let stepper = |machine: &C| new(machine, &symbols);
                let timeline = &mut subject.timeline;
                reason = timeline.step(stepper, &[], &interrupted, |run| {
                    printed.extend(run.take_output());
                });
                if reason != Reason::Limit {
                    break;
                }
            }
        }
        (other, _) => return Err(format!("`calls` is into, over or out, not `{other}`")),
    }
    let mut result = present::here(subject);
    if reason != Reason::Limit {
        result.insert(
            "stopped".into(),
            stopped(&reason, steps, subject.machine()).into(),
        );
    }
    let after = subject.timeline.position();
    if listed.is_none() && (1..=LISTED).contains(&after.saturating_sub(before)) {
        let mut done = subject
            .recent(after - before, &interrupted)
            .ok_or("interrupted")?;
        let hart = subject.timeline.hart();
        done.retain(|done| done.step.hart == hart);
        listed = Some(done);
    }
    if let Some(done) = listed.filter(|done: &Vec<Done<C>>| !done.is_empty()) {
        let done = done.iter().map(|done| present::step(subject, done));
        result.insert("steps".into(), done.collect::<Vec<_>>().into());
    }
    present::output(&mut result, &printed);
    Ok(result.into())
}

fn goto<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let subject = machines.choose(arguments)?;
    let timeline = &mut subject.timeline;
    let position = match arguments.get("position").and_then(Value::as_str) {
        Some("start") => timeline.recording().start(),
        Some("end") => timeline.end(),
        _ => arguments.count("position")?.unwrap_or(0),
    };
    timeline.go_to(position)?;
    // The number of a step means that one, whichever hart makes it.
    let numbered = arguments
        .get("position")
        .is_some_and(|position| !matches!(position.as_str(), Some("start" | "end")));
    if numbered && arguments.get("hart").is_none() {
        timeline.look_at(timeline.machine().hart());
    }
    Ok(present::here(subject).into())
}

fn registers<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let subject = machines.choose(arguments)?;
    let machine = subject.machine();
    let names = machine.isa().registers.iter().zip(0..);
    let registers = names.map(|(name, i)| {
        let value = describe::held(i, machine.register(i), machine);
        ((*name).into(), value.into())
    });
    let controls = machine.controls().into_iter();
    let controls = controls.filter_map(|(number, name)| Some((name, machine.control(number)?)));
    let controls = controls.filter(|(_, value)| *value != 0);
    let controls = controls.map(|(name, value)| (name, hex(value)));
    let mut result = present::here(subject);
    result.insert("registers".into(), Value::Object(registers.collect()));
    result.insert("csrs".into(), Value::Object(controls.collect()));
    Ok(result.into())
}

fn evaluate<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let subject = machines.choose(arguments)?;
    let mut result = Map::new();
    for text in arguments.expressions("expressions")? {
        // One that fails does not hide the others.
        let value = match subject.show(&text) {
            Ok(value) => value.into(),
            Err(error) => json!({"error": error}),
        };
        result.insert(text, value);
    }
    Ok(result.into())
}

fn memory<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    use crate::debug::memory::read;
    const MOST: u64 = 1 << 16;
    let subject = machines.choose(arguments)?;
    let place = arguments.expression("address")?.unwrap_or_default();
    let addr = subject.eval(&place)?;
    let form = arguments.text("as")?.unwrap_or("words");
    let default = if form == "text" { 4096 } else { 64 };
    let size = arguments.count("size")?.unwrap_or(default);
    if size > MOST {
        return Err(format!(
            "`size` is at most {MOST}; read a large range in parts"
        ));
    }
    let machine = subject.machine();
    // Up to the end of the memory, which may come before the end of the range.
    let mut bytes = vec![];
    for at in 0..size {
        let mut byte = [0];
        if !read(machine, addr.wrapping_add(at), &mut byte) || form == "text" && byte == [0] {
            break;
        }
        bytes.push(byte[0]);
    }
    if bytes.is_empty() && !read(machine, addr, &mut [0]) {
        return Err(format!("there is no memory at {addr:#x}"));
    }
    let content: Value = match form {
        "text" => String::from_utf8_lossy(&bytes).into(),
        "bytes" => {
            let bytes: Vec<_> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            bytes.join(" ").into()
        }
        "words" => {
            let words = bytes.chunks(machine.isa().word.into()).map(|chunk| {
                let word = chunk
                    .iter()
                    .rev()
                    .fold(0, |word, byte| word << 8 | u64::from(*byte));
                hex(word)
            });
            words.collect::<Vec<_>>().into()
        }
        other => return Err(format!("`as` is words, bytes or text, not `{other}`")),
    };
    let label = subject.scope().label(addr);
    let mut result = json!({"address": hex(addr), "in": label, form: content});
    if form != "text" && (bytes.len() as u64) < size {
        result["memory_ends_after"] = bytes.len().into();
    }
    Ok(Reply::Data(result))
}

fn code<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let subject = machines.choose(arguments)?;
    let (machine, symbols) = (subject.machine(), subject.scope());
    let mut addr = match arguments.expression("at")? {
        Some(place) => subject.eval(&place)?,
        None => machine.pc(),
    };
    let count = arguments.count("count")?.unwrap_or(16).min(1000);
    let mut lines = vec![];
    for _ in 0..count {
        let Some((_, len, text)) = describe::instruction(machine, addr, &symbols) else {
            break;
        };
        lines.push(json!({
            "address": hex(addr),
            "in": symbols.label(addr),
            "instruction": text,
        }));
        addr = addr.wrapping_add(len.into());
    }
    if lines.is_empty() && count > 0 {
        return Err(format!("there is no memory at {addr:#x}"));
    }
    Ok(Reply::Data(json!({"pc": hex(machine.pc()), "code": lines})))
}

fn add_symbols<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let offset = arguments.text("offset")?.map(number::offset).transpose()?;
    let file = load::SymbolFile {
        path: PathBuf::from(arguments.text("path")?.unwrap_or_default()),
        offset: offset.unwrap_or(0),
    };
    machines.choose(arguments)?;
    let added = machines
        .session
        .add_symbols(machines.current, &file, arguments.flag("user")?)?;
    Ok(Reply::Data(json!({"added": added})))
}

fn symbols<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    const MOST: usize = 200;
    let subject = machines.choose(arguments)?;
    let part = arguments.text("containing")?.unwrap_or("");
    let symbols = subject.symbols();
    let mut left_out = 0;
    let mut list = |symbols: &mut dyn Iterator<Item = &lemu::Symbol>| {
        let found: Vec<_> = symbols
            .filter(|symbol| symbol.name.contains(part))
            .collect();
        left_out += found.len().saturating_sub(MOST);
        let found = found.iter().take(MOST);
        let found = found.map(|s| (s.name.clone(), json!([hex(s.addr), s.size])));
        Value::Object(found.collect())
    };
    let functions = list(&mut symbols.functions());
    let objects = list(&mut symbols.objects());
    let mut result = json!({
        "form": "name: [address, size]",
        "functions": functions,
        "objects": objects,
    });
    if !symbols.programs().is_empty() {
        let programs = symbols.programs().iter().map(|program| {
            let names = json!({
                "in_this_process": program.is_in(subject.machine().computer(), subject.machine().hart()),
                "functions": list(&mut program.symbols().functions()),
                "objects": list(&mut program.symbols().objects()),
            });
            (program.name().to_owned(), names)
        });
        result["user_programs"] = Value::Object(programs.collect());
    }
    if left_out > 0 {
        result["left_out"] = left_out.into();
    }
    Ok(Reply::Data(result))
}

fn stack<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let subject = machines.choose(arguments)?;
    let calls = subject.call_stack(&interrupted).ok_or("interrupted")?;
    let calls = calls.iter().map(|call| {
        let mut result = json!({
            "function": call.function,
            "pc": hex(call.pc),
            "position": call.position,
        });
        if call.frame.trap {
            result["entered_by"] = "trap".into();
        }
        if call.frame.partial {
            result["callers"] = "not known: it was called long before this position".into();
        }
        result
    });
    Ok(Reply::Data(json!({"calls": calls.collect::<Vec<_>>()})))
}

fn trace<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let steps = arguments.count("steps")?.unwrap_or(10).min(LISTED);
    let subject = machines.choose(arguments)?;
    let done = subject.recent(steps, &interrupted).ok_or("interrupted")?;
    let done = done.iter().map(|done| present::step(subject, done));
    Ok(Reply::Data(json!({"steps": done.collect::<Vec<_>>()})))
}

fn located<C: Target>(subject: &Subject<C>, arguments: &Arguments) -> Result<Location, String> {
    subject.location(arguments.text("location")?.unwrap_or_default())
}

fn last_write<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let subject = machines.choose(arguments)?;
    let location = located(subject, arguments)?;
    let writer = subject
        .last_write(location, &interrupted)
        .ok_or("interrupted")?;
    Ok(Reply::Data(present::writer(subject, &writer)))
}

fn origin<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let subject = machines.choose(arguments)?;
    let location = located(subject, arguments)?;
    let origins = subject
        .origin(location, &interrupted)
        .ok_or("interrupted")?;
    let origins = origins.iter().map(|origin| {
        let (place, value, how) = describe::origin(origin, subject);
        let mut result = json!({"place": place, "value": value, "how": how});
        if let Some(done) = &origin.done {
            result["step"] = present::step(subject, done);
        }
        result
    });
    Ok(Reply::Data(json!({"origins": origins.collect::<Vec<_>>()})))
}

fn change<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let subject = machines.choose(arguments)?;
    // Everything is understood before anything is changed.
    let mut edits = vec![];
    if let Some(set) = arguments.get("set") {
        let set = set.as_object().ok_or("`set` is an object: {\"a0\": 5}")?;
        for (place, value) in set {
            let value = match value {
                Value::Number(number) => number.to_string(),
                value => expression("set", value)?,
            };
            edits.push(subject.assign(place, &value)?);
        }
    }
    let mut inputs = vec![];
    if let Some(text) = arguments.text("type")? {
        inputs.extend(text.bytes().map(C::serial));
    }
    for answer in arguments.expressions("answers")? {
        inputs.push(C::answer(subject.eval(&answer)?));
    }
    for (name, down) in [("press", true), ("release", false)] {
        for key in arguments.expressions(name)? {
            let code = key_code(&key);
            let code = code
                .ok_or_else(|| format!("there is no key `{key}`; there are {}", KEYS.join(" ")))?;
            inputs.push(C::key(code, down));
        }
    }
    if let Some(cause) = arguments.count("interrupt")? {
        let cause = u8::try_from(cause);
        let cause = cause.map_err(|_| format!("give `interrupt` a number to {}", C::INTERRUPT))?;
        inputs.push(C::interrupt(subject.machine().hart(), cause));
    }
    if edits.is_empty() && inputs.is_empty() {
        return Err(
            "nothing to change; give `set`, `type`, `answers`, `press`, `release` or \
                    `interrupt`"
                .into(),
        );
    }
    let index = machines.current;
    let kept = machines
        .session
        .change(index, |timeline| timeline.change_all(edits, inputs))?;
    let mut result = present::here(&machines.session.subjects[index]);
    if let Some(kept) = kept {
        result.insert("as_it_was".into(), kept.into());
    }
    Ok(result.into())
}

fn fork<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let name = arguments.text("name")?;
    machines.choose(arguments)?;
    machines.current = machines.session.fork(machines.current, name)?;
    Ok(present::here(&machines.session.subjects[machines.current]).into())
}

fn compare<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    machines.choose(arguments)?;
    let other = machines
        .session
        .other(machines.current, arguments.text("with")?)?;
    let subjects = &machines.session.subjects;
    let (a, b) = (&subjects[machines.current], &subjects[other]);
    let result = a.timeline.ask(&interrupted, |recording| {
        lemu::history::compare(recording, b.timeline.recording())
    });
    let result = result.ok_or("they have no position in common, or this was interrupted")?;
    Ok(Reply::Data(present::comparison(&result, a, b)))
}

fn output<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let interrupted = Arc::clone(&machines.interrupted);
    let timeline = &machines.choose(arguments)?.timeline;
    let position = timeline.position();
    let printed = timeline.ask(&interrupted, |recording| {
        recording.output_at(position).map(<[u8]>::to_vec)
    });
    let mut result = Map::new();
    result.insert("position".into(), position.into());
    result.insert("output".into(), "".into());
    present::output(&mut result, &printed.ok_or("interrupted")?);
    Ok(result.into())
}

fn screen<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let subject = machines.choose(arguments)?;
    let screen = subject.machine().screen();
    let screen =
        screen.ok_or("this machine has no screen; `load` with `machine`: `nemu` has one")?;
    let about = json!({
        "position": subject.timeline.position(),
        "width": screen.width,
        "height": screen.height,
        "frames": screen.frames,
    });
    Ok(Reply::Picture(picture::png(&screen), about))
}

fn save<C: Target>(machines: &mut Machines<C>, arguments: &Arguments) -> Outcome {
    let path = arguments.text("path")?.unwrap_or_default();
    machines.choose(arguments)?.save(Path::new(path))?;
    Ok(Reply::Data(json!({"saved": path})))
}
