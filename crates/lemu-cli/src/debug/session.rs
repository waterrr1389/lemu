//! What the debugger and the interface for programs have in common: machines
//! by name, and what can be asked about them.

use super::{
    describe,
    expr::{self, Expr, Names, Owner, Reads},
    memory,
    stops::{Condition, Detail, Kind, Point},
    timeline::{Reason, Timeline},
};
use crate::{
    load::{Loaded, SymbolFile, Target},
    number,
};
use lemu::{
    Accesses, Edit, Execution, Flow, Location, OnHart, Program, Saved, Scope, Source, Step, Stop,
    Symbols, Watch, WrittenBy,
    history::{Frame, Hop, Trace, Via},
};
use std::{
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

/// A machine under a name, with the program it runs.
pub struct Subject<C: Target> {
    pub name: String,
    pub source: Arc<Source>,
    pub program: Arc<Program>,
    pub timeline: Timeline<C>,
    /// Where it was forked: the name of the other one, and the position.
    pub parent: Option<(String, u64)>,
}

/// Steps that are indexed at once for questions about calls and origins. Each
/// takes some 100 bytes.
const WINDOW: u64 = 1 << 20;
/// Longest way of a value that is followed.
const MAX_HOPS: usize = 256;

/// An open call.
pub struct Call {
    pub function: String,
    /// Where it is: the present instruction, or the one that made the next call.
    pub pc: u64,
    /// The same with its name.
    pub place: String,
    pub position: u64,
    pub frame: Frame,
}

/// A step in the recording.
pub struct Done<C: Target> {
    pub position: u64,
    pub step: Step,
    /// A machine with the address space and in the mode in which it was made.
    machine: Rc<C>,
}

impl<C: Target> Done<C> {
    /// The machine, as the hart saw it that made the step.
    pub fn machine(&self) -> OnHart<'_, C> {
        OnHart::new(&self.machine, self.step.hart)
    }
}

/// A place a value has been, and the step that brought it there.
pub struct Origins<C: Target> {
    pub hop: Hop,
    pub done: Option<Done<C>>,
}

/// Something that gave a value to a location.
pub struct Writer<C: Target> {
    pub write: WrittenBy,
    /// The step, if a step it was.
    pub done: Option<Done<C>>,
}

impl<C: Target> Subject<C> {
    pub fn new(name: &str, loaded: Loaded<C>) -> Result<Self, String> {
        let mut timeline = Timeline::new(loaded.run);
        timeline.go_to(loaded.position)?;
        timeline.look_at(timeline.machine().hart());
        Ok(Self {
            name: name.into(),
            source: Arc::new(loaded.source),
            program: Arc::new(loaded.program),
            timeline,
            parent: None,
        })
    }

    pub fn machine(&self) -> OnHart<'_, C> {
        OnHart::new(self.timeline.machine(), self.timeline.hart())
    }

    pub fn symbols(&self) -> &Symbols {
        &self.program.symbols
    }

    /// The names that count at the present position.
    pub fn scope(&self) -> Scope<'_, C> {
        self.machine().scope(self.symbols())
    }

    pub fn names(&self) -> Names<'_> {
        Names::new(self.machine(), self.symbols())
    }

    pub fn parse(&self, text: &str) -> Result<Expr, String> {
        expr::parse(text, &self.names())
    }

    pub fn eval(&self, text: &str) -> Result<u64, String> {
        self.parse(text)?.eval(self.machine())
    }

    /// The value of an expression in the notations people look for.
    pub fn show(&self, text: &str) -> Result<String, String> {
        let expression = self.parse(text)?;
        let register = match expression {
            Expr::Register(register) => Some(Location::Register {
                hart: self.machine().hart(),
                index: register,
            }),
            _ => None,
        };
        let (value, wide) = expression.value(self.machine())?;
        Ok(self.in_words(value, wide, register))
    }

    /// The same for a value that is in a `location`, if it is in any. It may be
    /// `wide`: of 64 bits although registers have fewer.
    pub fn in_words(&self, value: u64, wide: bool, location: Option<Location>) -> String {
        let machine = self.machine();
        match location {
            Some(Location::Register {
                index: register, ..
            }) if describe::is_number(register, machine) => {
                describe::held(register, value, machine)
            }
            _ => {
                let bits = if wide { 64 } else { describe::bits(&*machine) };
                describe::value(value, bits, &self.scope())
            }
        }
    }

    /// `PLACE [if CONDITION]`
    pub fn code_point(&self, text: &str) -> Result<Kind<C>, String> {
        let names = self.names().anywhere();
        // gdb writes an address as `*0x80000000`.
        let start = text.strip_prefix('*');
        let start = start.filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        let (place, rest) = expr::parse_prefix(start.unwrap_or(text), &names)?;
        let condition = match rest.strip_prefix("if ") {
            Some(condition) => {
                let condition: Arc<dyn Condition<C>> =
                    Arc::new(self.condition(condition, place.owner())?);
                Some(condition)
            }
            None if rest.is_empty() => None,
            None => {
                return Err(format!(
                    "`{rest}` was not expected; a condition begins with `if`"
                ));
            }
        };
        Ok(Kind::Code {
            addr: place.eval(self.machine())?,
            condition,
            owner: place.owner().cloned(),
        })
    }

    /// Something to ask whenever the machine is at a place that belongs to
    /// `owner`, or at any if there is none. A name that several programs have is
    /// that of `owner`. The variables of another program are found where they are
    /// now, whatever process runs then.
    fn condition(&self, text: &str, owner: Option<&Owner>) -> Result<Expr, String> {
        let names = || self.names().inside(owner);
        let expression = expr::parse(text, &names().anywhere())?;
        if expression.other_owner(owner).is_none() {
            return Ok(expression);
        }
        self.placed(text, expr::parse(text, &names())?)
    }

    /// `expression`, which is `text`, about the memory that it uses now,
    /// whatever process runs later.
    fn placed(&self, text: &str, expression: Expr) -> Result<Expr, String> {
        let expression = expression.placed(self.machine());
        match expression.owner() {
            None => Ok(expression),
            Some(owner) => Err(format!(
                "`{text}` needs a variable of {} that is in memory now",
                owner.0.name()
            )),
        }
    }

    /// `CONDITION`, to be asked before every step, whatever process or kernel
    /// runs then. So it is about the memory that it uses now: otherwise it would
    /// begin to hold whenever a variable comes back into view.
    pub fn when_point(&self, text: &str) -> Result<Kind<C>, String> {
        let expression = self.placed(text, self.condition(text, None)?)?;
        match expression.unplaced(self.machine()) {
            None => Ok(Kind::When {
                hart: self.timeline.hart(),
                condition: expression,
            }),
            Some(addr) => Err(format!(
                "`{text}` needs memory at {addr:#x}, which is not there now; \
                 set this stop where it is"
            )),
        }
    }

    /// An address to run to, or a condition.
    pub fn until_point(&self, text: &str) -> Result<Kind<C>, String> {
        match expr::parse(text, &self.names().anywhere())? {
            Expr::Number(_) | Expr::Local(..) => self.code_point(text),
            _ => self.when_point(text),
        }
    }

    /// A value to follow.
    pub fn change_point(&self, text: &str) -> Result<Kind<C>, String> {
        let expression = self.parse(text)?;
        if expression.reads() != Reads::default() {
            return Ok(Kind::Change {
                hart: self.timeline.hart(),
                value: self.placed(text, expression)?,
            });
        }
        // The address of an object never changes. Its value is meant.
        let addr = expression.eval(self.machine())?;
        let object = self.scope().object_at(addr);
        let value = match object.map(|object| (object.addr == addr, object.size)) {
            // The word there may have more than this variable.
            Some((true, size @ (1 | 2 | 4 | 8))) => format!("u{}[{text}]", 8 * size),
            Some(_) if matches!(expression, Expr::Number(_) | Expr::Local(..)) => {
                format!("*{text}")
            }
            Some(_) => format!("*({text})"),
            None => return Err(format!("`{text}` never changes")),
        };
        Err(format!(
            "`{text}` is an address, which never changes; `watch {value}` follows the value there"
        ))
    }

    /// `ADDRESS [SIZE]`. Without a size, a named object counts as a whole, and
    /// anything else as a word.
    pub fn access_point(&self, text: &str, accesses: Accesses) -> Result<Kind<C>, String> {
        let names = self.names();
        let (addr, rest) = expr::parse_prefix(text, &names)?;
        let addr = addr.eval(self.machine())?;
        let size = if rest.is_empty() {
            let object = self.scope().object_at(addr);
            let object = object.filter(|object| object.addr == addr && object.size > 0);
            object.map_or(names.word.into(), |object| object.size)
        } else {
            number::size(rest)?
        };
        let physical = memory::physical(self.machine(), addr, size);
        let addr = physical.ok_or_else(|| {
            format!("{size} bytes at {addr:#x} do not lie together in memory; watch each page")
        })?;
        Ok(Kind::Access(Watch {
            addr,
            size,
            accesses,
        }))
    }

    /// A stop as the debugger's commands name it: `break main if a0 == 1`.
    pub fn point(&self, id: u32, text: &str) -> Result<Point<C>, String> {
        let (command, rest) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
        let rest = rest.trim();
        let kind = match command {
            _ if rest.is_empty() => Err(format!("`{text}` does not say what to stop for")),
            "break" => self.code_point(rest),
            "when" => self.when_point(rest),
            "watch" => self.change_point(rest),
            "access" => self.access_point(rest, Accesses::All),
            "rwatch" => self.access_point(rest, Accesses::Reads),
            _ => Err(format!(
                "`{text}` is no stop; write `break PLACE [if CONDITION]`, `when CONDITION`, \
                 `watch EXPRESSION`, or `access ADDRESS [SIZE]`"
            )),
        }?;
        Ok(Point {
            id,
            text: text.into(),
            kind,
        })
    }

    /// The step from a position in the recording.
    pub fn step_at(&self, position: u64) -> Option<Done<C>> {
        let machine = self.timeline.at(position)?;
        Some(Done {
            position,
            step: Step::take(&mut machine.clone()).ok()?,
            machine: Rc::new(machine),
        })
    }

    /// A register, control register or place in memory: `a0`, `mepc`,
    /// `*counter`, `u8[sp + 3]`. An address means the word there, or the object
    /// if it is a small one.
    pub fn location(&self, text: &str) -> Result<Location, String> {
        let machine = self.machine();
        let expr = self.parse(text)?;
        let addr = match &expr {
            Expr::Register(index) => {
                return Ok(Location::Register {
                    hart: machine.hart(),
                    index: *index,
                });
            }
            Expr::Control(index) => {
                return Ok(Location::Control {
                    hart: machine.hart(),
                    index: *index,
                });
            }
            Expr::Load(addr, size) => {
                return self.memory_location(addr.eval(machine)?, *size);
            }
            Expr::LoadPhysical(addr, size) => {
                return Ok(Location::Memory {
                    addr: addr.eval(machine)?,
                    size: *size,
                });
            }
            Expr::Pc | Expr::Step => None,
            address => Some(address.eval(machine)?),
        };
        let addr = addr.filter(|addr| memory::read(machine, *addr, &mut [0]));
        let addr = addr.ok_or_else(|| {
            format!(
                "`{text}` does not name a place that holds a value; \
                 name a register, or memory by its address or as `u8[ADDRESS]`"
            )
        })?;
        let object = self.scope().object_at(addr);
        let object = object.filter(|object| object.addr == addr && (1..=8).contains(&object.size));
        let size = object.map_or(machine.isa().word, |object| object.size as u8);
        self.memory_location(addr, size)
    }

    fn memory_location(&self, addr: u64, size: u8) -> Result<Location, String> {
        let physical = memory::physical(self.machine(), addr, size.into());
        physical
            .map(|addr| Location::Memory { addr, size })
            .ok_or_else(|| {
                format!("the program has no {size} bytes together in memory at {addr:#x}")
            })
    }

    /// The value a location has here. `None` if there is no such place.
    pub fn value(&self, location: Location) -> Option<u64> {
        let machine = self.machine();
        match location {
            Location::Register { hart, index } => Some(machine.register_of(hart, index)),
            Location::Control { hart, index } => machine.control_of(hart, index),
            Location::Memory { addr, size } => {
                let mut bytes = [0; 8];
                let read = machine.read(addr, &mut bytes[..usize::from(size)]);
                read.then_some(u64::from_le_bytes(bytes))
            }
        }
    }

    /// The edit for `PLACE = VALUE`. A floating point register takes a number,
    /// or its bits as an expression that is not a decimal number.
    pub fn assign(&self, place: &str, value: &str) -> Result<Edit, String> {
        if let Expr::Register(register) = self.parse(place)?
            && describe::is_number(register, self.machine())
            && let Some(bits) = number::float(value)
        {
            return Ok(Edit::Register {
                hart: self.machine().hart(),
                index: register,
                value: bits,
            });
        }
        self.assignment(place, self.eval(value)?)
    }

    /// The edit that gives a location a value.
    fn assignment(&self, place: &str, value: u64) -> Result<Edit, String> {
        if let Expr::Pc = self.parse(place)? {
            return Ok(Edit::Pc {
                hart: self.machine().hart(),
                value,
            });
        }
        Ok(match self.location(place)? {
            Location::Register { hart, index } => Edit::Register { hart, index, value },
            Location::Control { hart, index } => Edit::Control { hart, index, value },
            Location::Memory { addr, size } => {
                let size = usize::from(size).min(8);
                if size < 8 && value >> (8 * size) != 0 {
                    return Err(format!("{value:#x} does not fit into {size} bytes"));
                }
                Edit::Memory {
                    addr,
                    bytes: value.to_le_bytes()[..size].into(),
                }
            }
        })
    }

    /// What gave a location its present value. `None` if interrupted.
    pub fn last_write(&self, location: Location, interrupted: &AtomicBool) -> Option<Writer<C>> {
        let position = self.timeline.position();
        self.timeline.ask(interrupted, |recording| {
            let write = recording.last_write(location, position)?;
            let done = match write {
                WrittenBy::Step(step) => self.step_at(step),
                _ => None,
            };
            Some(Writer { write, done })
        })
    }

    /// What the program did shortly before a position, indexed. `None` if
    /// interrupted.
    fn trace(&self, end: u64, steps: u64, interrupted: &AtomicBool) -> Option<Trace<C>> {
        let start = self.timeline.recording().start();
        let window = end.saturating_sub(steps).max(start)..end;
        self.timeline.ask(interrupted, |recording| {
            Trace::new(recording, window, self.program.symbols.clone())
        })
    }

    /// The open calls of the hart that is looked at, as they are at a position,
    /// outermost first. `None` if interrupted.
    fn frames(&self, position: u64, interrupted: &AtomicBool) -> Option<Vec<Frame>> {
        let hart = self.timeline.hart();
        let trace = self.trace(position, WINDOW, interrupted)?;
        let frames = trace.call_stack_of(hart, position);
        if !frames[0].partial || trace.begin() == self.timeline.recording().start() {
            return Some(frames);
        }
        // Someone was called before the window. This looks at the whole past.
        self.timeline.ask(interrupted, |recording| {
            let mut search = recording.calls_at(position, &self.program.symbols).of(hart);
            loop {
                let stack = search.run(1 << 24);
                if interrupted.load(Relaxed) {
                    return None;
                }
                if stack.is_some() {
                    return stack;
                }
            }
        })
    }

    /// The open calls here, innermost first, with the place each one is at.
    /// `None` if interrupted.
    pub fn call_stack(&self, interrupted: &AtomicBool) -> Option<Vec<Call>> {
        let mut position = self.timeline.position();
        let mut calls = vec![];
        for frame in self.frames(position, interrupted)?.into_iter().rev() {
            // Each in the address space that it ran in, and on the hart that made
            // the call: the thread may have gone on on another one since.
            let machine = self.timeline.at(position)?;
            let machine = match calls.is_empty() {
                true => OnHart::new(&machine, self.timeline.hart()),
                false => OnHart::next(&machine),
            };
            let scope = machine.scope(self.symbols());
            // It was entered at another function if that one ended in a jump to
            // this one, or if a new process began there and returned. A name that
            // is known to be another's is worse than none.
            let named = |addr| scope.function_at(addr).map(|f| f.name.clone());
            let bare = match named(frame.func) {
                Some(_) => machine.pc(),
                None => frame.func,
            };
            let function = named(machine.pc()).unwrap_or_else(|| format!("{bare:#x}"));
            calls.push(Call {
                function,
                pc: machine.pc(),
                place: describe::place(machine.pc(), &scope),
                position,
                frame,
            });
            match frame.call {
                Some(call) => position = call,
                None => break,
            }
        }
        Some(calls)
    }

    /// Steps back over a call or out of one, to where its thread was then.
    ///
    /// Over the handler of an interrupt, that is the same place in the program: the
    /// interrupt came between two instructions. So this goes on to the one before, or
    /// stays there if that cannot be told.
    pub fn go_back(&mut self, out: bool, interrupted: &AtomicBool) -> Result<(), String> {
        let mut step = self.step_back(out, interrupted)?;
        loop {
            let (to, over) = step;
            self.timeline.go_to(to)?;
            // At the start, nobody may have been there but another hart.
            if to > self.timeline.recording().start() {
                self.timeline.look_at(self.timeline.machine().hart());
            }
            let trap = || self.step_at(to)?.step.trap;
            if !over || !trap().is_some_and(|trap| trap.interrupt) {
                return Ok(());
            }
            step = match self.step_back(out, interrupted) {
                Ok(step) => step,
                Err(_) => return Ok(()),
            };
        }
    }

    /// The position a step back over or out of a call leads to, and whether it goes
    /// over one.
    fn step_back(&self, out: bool, interrupted: &AtomicBool) -> Result<(u64, bool), String> {
        const INTERRUPTED: &str = "interrupted";
        let (position, hart) = (self.timeline.position(), self.timeline.hart());
        let trace = self
            .trace(position, WINDOW, interrupted)
            .ok_or(INTERRUPTED)?;
        let start = self.timeline.recording().start();
        let last = self.timeline.own_step(1, interrupted);
        let last = last.map_err(|()| INTERRUPTED)?;
        let returned = last.and_then(|last| trace.step(last).or(Some(self.step_at(last)?.step)));
        let returned = returned.and_then(|step| step.inst).is_some_and(|(raw, _)| {
            let flow = self.machine().flow(raw);
            matches!(flow, Flow::Return | Flow::TrapReturn)
        });
        if !out && !returned {
            return Ok((last.unwrap_or(start), false));
        }
        // What was entered before the window looks like the function that it
        // returned to.
        if trace.begin() == start || trace.frame_of(hart, position).0 > 0 {
            let to = if out {
                trace.step_out_of(hart, position, false)
            } else {
                trace.step_over_of(hart, position, false)
            };
            if to > trace.begin() || trace.begin() == start {
                return Ok((to, !out));
            }
        }
        // The call was made before the window. The frame that begins with it is
        // open just before the return, or here for a step out.
        let frames = |position| self.frames(position, interrupted).ok_or(INTERRUPTED);
        let here = frames(position)?;
        let entered = if out {
            here.last().copied()
        } else {
            frames(last.unwrap_or(start))?.get(here.len()).copied()
        };
        let call = entered.and_then(|frame| frame.call);
        let to = call.ok_or("nothing here called this function")?;
        Ok((to, !out))
    }

    /// Where the value in a location came from: every place it was copied from,
    /// the latest first, until it was computed or read. `None` if interrupted.
    pub fn origin(&self, location: Location, interrupted: &AtomicBool) -> Option<Vec<Origins<C>>> {
        let (mut location, mut position) = (location, self.timeline.position());
        let mut all: Vec<Origins<C>> = vec![];
        loop {
            let trace = self.trace(position, WINDOW, interrupted)?;
            let mut hops = trace.origin(location, position);
            let last = hops
                .last()
                .map(|hop| (hop.location, hop.position, hop.via.clone()));
            // Traces cover little; what is older is found with a search for the
            // step to begin the next one at.
            let write = match last {
                Some((place, at, Via::Earlier)) => {
                    location = place;
                    let write = self
                        .timeline
                        .ask(interrupted, |r| r.last_write(place, at))?;
                    hops.pop();
                    Some(write)
                }
                _ => None,
            };
            let changed = |position, via| Hop {
                position,
                step: None,
                location,
                value: trace.value(location, trace.begin()).unwrap_or(0),
                via,
            };
            let next = match write {
                Some(WrittenBy::Step(step)) => Some(step + 1),
                Some(WrittenBy::Edit(at)) => {
                    hops.push(changed(at, Via::Edited));
                    None
                }
                Some(_) => {
                    hops.push(changed(self.timeline.recording().start(), Via::Initial));
                    None
                }
                None => None,
            };
            let hops = hops.into_iter().map(|hop| {
                let done = hop.step.and_then(|position| {
                    Some(Done {
                        position,
                        step: trace.step(position)?,
                        machine: Rc::new(trace.machine(position)?),
                    })
                });
                Origins { hop, done }
            });
            all.extend(hops);
            match next {
                Some(next) if all.len() < MAX_HOPS => position = next,
                _ => return Some(all),
            }
        }
    }

    /// The steps before the present position, oldest first. `None` if
    /// interrupted.
    pub fn recent(&self, count: u64, interrupted: &AtomicBool) -> Option<Vec<Done<C>>> {
        let end = self.timeline.position();
        let trace = self.trace(end, count, interrupted)?;
        let mut all: Vec<Done<C>> = vec![];
        for position in trace.begin()..end {
            let Some(step) = trace.step(position) else {
                continue;
            };
            // Only such steps lead to another mode or address space of their hart.
            let same = all.last().filter(|before| {
                let before = &before.step;
                before.hart == step.hart && before.trap.is_none() && before.controls.is_empty()
            });
            let machine = match same {
                Some(before) => Rc::clone(&before.machine),
                None => Rc::new(trace.machine(position)?),
            };
            all.push(Done {
                position,
                step,
                machine,
            });
        }
        Some(all)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let position = self.timeline.position();
        let source = Source::clone(&self.source);
        let saved = Saved::new(source, self.timeline.execution(), position);
        std::fs::write(path, saved.to_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Why a movement ended, in words.
    pub fn explain(&self, reason: &Reason<C::Trap>, points: &[Point<C>]) -> String {
        match reason {
            Reason::Limit => String::new(),
            Reason::Start => "This is the start of the recording.".into(),
            Reason::Interrupted => "Interrupted.".into(),
            Reason::Held { hart } if self.timeline.is_past() => format!(
                "Hart {hart} went no further in its turn. Only at the end of the recording can \
                 it go on alone."
            ),
            Reason::Held { hart } => {
                let why = describe::why_idle(self.machine().computer(), *hart);
                format!("Hart {hart} {why}, and the others are not to go on.")
            }
            Reason::Idle { hart, steps } => format!(
                "Hart {hart} has not made a step in the last {}. It {}; the same command \
                 again waits on.",
                describe::steps(*steps),
                describe::why_idle(self.machine().computer(), *hart)
            ),
            Reason::Stopped(stop) => {
                let text = describe::stop(stop, self.machine());
                let mut letters = text.chars();
                let first = letters.next().map(|c| c.to_ascii_uppercase());
                let hint = match stop {
                    Stop::Waiting(lemu::Wait::Answer { .. }) => " (`answer N` sends one)",
                    Stop::Waiting(lemu::Wait::Interrupt) if !describe::is_off(&*self.machine()) => {
                        " (`interrupt N` sends one)"
                    }
                    _ => "",
                };
                format!("{}{}.{hint}", first.unwrap_or_default(), letters.as_str())
            }
            Reason::Hit(hit) => {
                let point = points.iter().find(|point| point.id == hit.id);
                let text = point.map_or("", |point| &point.text);
                let register = match point.map(|point| &point.kind) {
                    Some(Kind::Change {
                        value: Expr::Register(register),
                        ..
                    }) => Some(*register),
                    _ => None,
                };
                let show = |value: Option<u64>| match (value, register) {
                    (None, _) => "unreadable".into(),
                    (Some(value), Some(r)) => describe::held(r, value, self.machine()),
                    (Some(value), None) => format!("{value:#x}"),
                };
                match &hit.detail {
                    Detail::Reached => format!("Stopped at {}: {text}", hit.id),
                    Detail::Unasked(why) => format!(
                        "Stopped at {}: {text}, whose condition cannot be asked here: {why}",
                        hit.id
                    ),
                    Detail::Changed(old, new) => {
                        let (old, new) = (show(*old), show(*new));
                        format!(
                            "Stopped at {}: {text} went from {old} to {new} in step {}",
                            hit.id, hit.step
                        )
                    }
                    Detail::Accessed(access) => {
                        let machine = self.timeline.at(hit.step);
                        let machine = machine.as_ref().map(OnHart::next);
                        let scope = machine.map(|machine| machine.scope(self.symbols()));
                        let access = describe::access(access, scope.as_ref());
                        format!("Stopped at {}: {text}: step {} {access}", hit.id, hit.step)
                    }
                }
            }
        }
    }
}

/// The subjects of one debugger or client.
pub struct Session<C: Target> {
    pub subjects: Vec<Subject<C>>,
    /// Names of machines of other kinds that the client has beside these.
    pub others: Vec<String>,
}

impl<C: Target> Default for Session<C> {
    fn default() -> Self {
        Self {
            subjects: vec![],
            others: vec![],
        }
    }
}

impl<C: Target> Session<C> {
    /// Adds the names of another file to a machine and to all that were forked
    /// from it or from the same one. Says what is known now.
    pub fn add_symbols(
        &mut self,
        index: usize,
        file: &SymbolFile,
        user: bool,
    ) -> Result<String, String> {
        let old = Arc::clone(&self.subjects[index].program);
        let mut program = Program::clone(&old);
        file.add_to(Arc::make_mut(&mut program.symbols), user)?;
        let program = Arc::new(program);
        for subject in &mut self.subjects {
            if Arc::ptr_eq(&subject.program, &old) {
                subject.program = Arc::clone(&program);
            }
        }
        let subject = &self.subjects[index];
        let name = file.name();
        let programs = subject.symbols().programs();
        let Some(added) = programs.iter().find(|p| user && p.name() == name) else {
            let functions = subject.symbols().functions().count();
            return Ok(format!(
                "{} functions are known now.",
                number::grouped(functions as u64)
            ));
        };
        let functions = added.symbols().functions().count();
        let here = if added.is_in(subject.machine().computer(), subject.machine().hart()) {
            "this process does"
        } else {
            "this place has something else, or nothing yet"
        };
        Ok(format!(
            "{functions} functions of {name}. They count where a process holds its code; {here}."
        ))
    }

    pub fn find(&self, name: &str) -> Result<usize, String> {
        let found = self
            .subjects
            .iter()
            .position(|subject| subject.name == name);
        found.ok_or_else(|| {
            let others = self.others.iter().map(String::as_str);
            let names = self.subjects.iter().map(|s| s.name.as_str());
            let names: Vec<_> = names.chain(others).collect();
            if names.contains(&name) {
                format!("{name} is a machine for another instruction set")
            } else if names.is_empty() {
                "no machine is loaded".into()
            } else {
                format!(
                    "there is no machine called {name}; there are {}",
                    names.join(", ")
                )
            }
        })
    }

    /// The machine to compare one with: the one named, or the other future of
    /// the same past.
    pub fn other(&self, index: usize, name: Option<&str>) -> Result<usize, String> {
        let this = &self.subjects[index];
        let related = this
            .parent
            .as_ref()
            .and_then(|(parent, _)| self.find(parent).ok())
            .or_else(|| {
                let children = |s: &Subject<C>| s.parent.as_ref().is_some_and(|p| p.0 == this.name);
                self.subjects.iter().rposition(children)
            });
        match name {
            Some(name) if name != this.name => self.find(name),
            None if related.is_some() => related.ok_or_else(String::new),
            _ => Err(match related {
                Some(related) => format!(
                    "`{}` is this machine itself; its other future is `{}`",
                    this.name, self.subjects[related].name
                ),
                None => "name another machine; `machines` lists them".into(),
            }),
        }
    }

    /// The name for another machine, unless there is one with it.
    pub fn new_name(&self, name: &str) -> Result<String, String> {
        if self.is_taken(name) {
            Err(format!("there is a machine called {name} already"))
        } else {
            Ok(name.into())
        }
    }

    fn is_taken(&self, name: &str) -> bool {
        self.find(name).is_ok() || self.others.iter().any(|other| other == name)
    }

    /// A name that is free, such as `main.2` beside `main`.
    pub fn free_name(&self, base: &str) -> String {
        let base = base.split('.').next().unwrap_or(base);
        let mut names = (2..).map(|number| format!("{base}.{number}"));
        names
            .find(|name| !self.is_taken(name))
            .expect("numbers do not run out")
    }

    /// Adds a fork of a subject, from the position it is looked at.
    pub fn fork(&mut self, index: usize, name: Option<&str>) -> Result<usize, String> {
        let name = match name {
            Some(name) => self.new_name(name)?,
            None => self.free_name(&self.subjects[index].name),
        };
        let from = &self.subjects[index];
        let fork = Subject {
            name,
            source: from.source.clone(),
            program: from.program.clone(),
            timeline: from.timeline.fork(),
            parent: Some((from.name.clone(), from.timeline.position())),
        };
        self.subjects.push(fork);
        Ok(self.subjects.len() - 1)
    }

    /// Changes a machine. If that begins another future, the old one is kept
    /// as a machine of its own, whose name is returned.
    pub fn change(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut Timeline<C>) -> Result<Option<Timeline<C>>, String>,
    ) -> Result<Option<String>, String> {
        let position = self.subjects[index].timeline.position();
        let Some(old) = change(&mut self.subjects[index].timeline)? else {
            return Ok(None);
        };
        let kept = self.free_name(&self.subjects[index].name);
        let subject = &mut self.subjects[index];
        let old = Subject {
            name: kept.clone(),
            source: subject.source.clone(),
            program: subject.program.clone(),
            timeline: old,
            parent: subject.parent.take(),
        };
        subject.parent = Some((kept.clone(), position));
        self.subjects.push(old);
        Ok(Some(kept))
    }

    /// Takes back a [`change`](Self::change) that kept a machine as `kept`: that
    /// one has its place and name again, at `position`, and what the change led
    /// to is dropped. Returns where the machine is among the others now.
    pub fn drop_change(
        &mut self,
        index: usize,
        kept: &str,
        position: u64,
    ) -> Result<usize, String> {
        let old = self.find(kept)?;
        self.subjects[old].timeline.go_to(position)?;
        self.subjects.swap(index, old);
        let changed = self.subjects.remove(old);
        let index = if old < index { index - 1 } else { index };
        // Others may have been forked from the kept one under that name.
        for subject in &mut self.subjects {
            if let Some((parent, _)) = &mut subject.parent
                && parent == kept
            {
                parent.clone_from(&changed.name);
            }
        }
        self.subjects[index].name = changed.name;
        Ok(index)
    }
}

/// Used where nobody exchanges input and output while a machine runs.
pub fn unattended<C: Target>(_: &mut Execution<C>) {}
