//! What the debugger and the interface for programs have in common: machines
//! by name, and what can be asked about them.

use super::{
    describe,
    expr::{self, Expr, Names},
    stops::{Detail, Kind, Point},
    timeline::{Reason, Timeline},
};
use crate::load::Loaded;
use rvbranch::{Edit, Execution, Location, Machine, Origin, Program, Step, Stop, Symbols, Write};
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

/// A machine under a name, with the program it runs.
pub struct Subject {
    pub name: String,
    pub origin: Arc<Origin>,
    pub program: Arc<Program>,
    pub timeline: Timeline,
    /// Where it was forked: the name of the other one, and the position.
    pub parent: Option<(String, u64)>,
}

/// Something that gave a value to a location.
pub struct Writer {
    pub write: Write,
    /// What the step did, if a step it was.
    pub step: Option<Step>,
}

impl Subject {
    pub fn new(name: &str, loaded: Loaded) -> Result<Self, String> {
        let mut timeline = Timeline::new(loaded.run);
        timeline.go_to(loaded.position)?;
        Ok(Self {
            name: name.into(),
            origin: Arc::new(loaded.origin),
            program: Arc::new(loaded.program),
            timeline,
            parent: None,
        })
    }

    pub fn machine(&self) -> &Machine {
        self.timeline.machine()
    }

    pub fn symbols(&self) -> &Symbols {
        &self.program.symbols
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

    /// `PLACE [if CONDITION]`
    pub fn code_point(&self, text: &str) -> Result<Kind, String> {
        let names = self.names();
        // gdb writes an address as `*0x80000000`.
        let start = text.strip_prefix('*');
        let start = start.filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        let (place, rest) = expr::parse_prefix(start.unwrap_or(text), &names)?;
        let condition = match rest.strip_prefix("if ") {
            Some(condition) => Some(expr::parse(condition, &names)?),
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
        })
    }

    /// A register, control register or place in memory: `a0`, `mepc`,
    /// `*counter`, `u8[sp + 3]`, or the name of an object.
    pub fn location(&self, text: &str) -> Result<Location, String> {
        let location = match self.parse(text)? {
            Expr::Register(index) => Location::Register(index),
            Expr::Control(index) => Location::Control(index),
            Expr::Load(addr, size) => Location::Memory {
                addr: addr.eval(self.machine())?,
                size,
            },
            Expr::Number(addr) if self.symbols().object_at(addr).is_some() => {
                let size = self
                    .symbols()
                    .object_at(addr)
                    .map_or(0, |object| object.size);
                Location::Memory {
                    addr,
                    size: size.clamp(1, 255) as u8,
                }
            }
            _ => {
                return Err(format!(
                    "`{text}` does not name a place that holds a value; \
                     name a register, or memory as `*ADDRESS` or `u8[ADDRESS]`"
                ));
            }
        };
        Ok(location)
    }

    /// The edit that gives a location a value.
    pub fn assignment(&self, place: &str, value: u64) -> Result<Edit, String> {
        if let Expr::Pc = self.parse(place)? {
            return Ok(Edit::Pc(value));
        }
        Ok(match self.location(place)? {
            Location::Register(index) => Edit::Register(index, value),
            Location::Control(index) => Edit::Control(index, value),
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
    pub fn last_write(&self, location: Location, interrupted: &AtomicBool) -> Option<Writer> {
        let position = self.timeline.position();
        self.timeline.ask(interrupted, |recording| {
            let write = recording.last_write(location, position)?;
            let step = match write {
                Write::Step(step) => {
                    let mut machine = recording.at(step)?;
                    Step::take(&mut machine).ok()
                }
                _ => None,
            };
            Some(Writer { write, step })
        })
    }

    /// The steps before the present position, oldest first.
    pub fn recent(&self, count: u64) -> Vec<(u64, Step)> {
        let end = self.timeline.position();
        let start = end
            .saturating_sub(count)
            .max(self.timeline.recording().start());
        (start..end)
            .filter_map(|position| {
                // Nearby positions are cheap: replaying starts at a snapshot.
                let mut machine = self.timeline.recording().at(position)?;
                Some((position, Step::take(&mut machine).ok()?))
            })
            .collect()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let position = self.timeline.position();
        let origin = Origin::clone(&self.origin);
        let saved = rvbranch::Saved::new(origin, self.timeline.execution(), position);
        std::fs::write(path, saved.to_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Why a movement ended, in words.
    pub fn explain(&self, reason: &Reason, points: &[Point]) -> String {
        match reason {
            Reason::Limit => String::new(),
            Reason::Start => "This is the start of the recording.".into(),
            Reason::Interrupted => "Interrupted.".into(),
            Reason::Stopped(stop) => {
                let text = describe::stop(stop);
                let mut letters = text.chars();
                let first = letters.next().map(|c| c.to_ascii_uppercase());
                let hint = match stop {
                    Stop::Waiting(rvbranch::Wait::Answer { .. }) => " (`answer N` sends one)",
                    Stop::Waiting(rvbranch::Wait::Interrupt) => " (`interrupt N` sends one)",
                    _ => "",
                };
                format!("{}{}.{hint}", first.unwrap_or_default(), letters.as_str())
            }
            Reason::Hit(hit) => {
                let point = points.iter().find(|point| point.id == hit.id);
                let text = point.map_or("", |point| &point.text);
                let show = |value: Option<u64>| {
                    value.map_or("unreadable".into(), |value| format!("{value:#x}"))
                };
                match &hit.detail {
                    Detail::Reached => format!("Stopped at {}: {text}", hit.id),
                    Detail::Changed(old, new) => {
                        let (old, new) = (show(*old), show(*new));
                        format!(
                            "Stopped at {}: {text} went from {old} to {new} in step {}",
                            hit.id, hit.step
                        )
                    }
                    Detail::Accessed(access) => {
                        let access = describe::access(access);
                        format!("Stopped at {}: {text}: step {} {access}", hit.id, hit.step)
                    }
                }
            }
        }
    }
}

/// The subjects of one debugger or client.
#[derive(Default)]
pub struct Session {
    pub subjects: Vec<Subject>,
}

impl Session {
    pub fn find(&self, name: &str) -> Result<usize, String> {
        let found = self
            .subjects
            .iter()
            .position(|subject| subject.name == name);
        found.ok_or_else(|| {
            let names: Vec<_> = self.subjects.iter().map(|s| s.name.as_str()).collect();
            if names.is_empty() {
                "no machine is loaded".into()
            } else {
                format!(
                    "there is no machine called {name}; there are {}",
                    names.join(", ")
                )
            }
        })
    }

    /// A name that is free, such as `main.2` beside `main`.
    pub fn free_name(&self, base: &str) -> String {
        let base = base.split('.').next().unwrap_or(base);
        let mut names = (2..).map(|number| format!("{base}.{number}"));
        names
            .find(|name| self.find(name).is_err())
            .expect("numbers do not run out")
    }

    /// Adds a fork of a subject, from the position it is looked at.
    pub fn fork(&mut self, index: usize, name: Option<&str>) -> Result<usize, String> {
        let name = match name {
            Some(name) if self.find(name).is_ok() => {
                return Err(format!("there is a machine called {name} already"));
            }
            Some(name) => name.into(),
            None => self.free_name(&self.subjects[index].name),
        };
        let from = &self.subjects[index];
        let fork = Subject {
            name,
            origin: from.origin.clone(),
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
        change: impl FnOnce(&mut Timeline) -> Result<Option<Timeline>, String>,
    ) -> Result<Option<String>, String> {
        let position = self.subjects[index].timeline.position();
        let Some(old) = change(&mut self.subjects[index].timeline)? else {
            return Ok(None);
        };
        let kept = self.free_name(&self.subjects[index].name);
        let subject = &mut self.subjects[index];
        let old = Subject {
            name: kept.clone(),
            origin: subject.origin.clone(),
            program: subject.program.clone(),
            timeline: old,
            parent: subject.parent.take(),
        };
        subject.parent = Some((kept.clone(), position));
        self.subjects.push(old);
        Ok(Some(kept))
    }
}

/// Used where nobody exchanges input and output while a machine runs.
pub fn unattended(_: &mut Execution<Machine>) {}
