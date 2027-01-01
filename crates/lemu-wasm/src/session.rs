//! What one page works with: a program, its execution, and the position that
//! is on the screen.

use crate::{
    json::{Json, array, hex, quote},
    kind::{Kind, Origin},
};
use lemu::{
    Access, AccessKind, CallSearch, Computer, Disk, DiskTransfer, Edit, Event, Execution, Frame,
    Location, OnHart, Opening, Program, Recording, Saved, SavedInput, Scope, Search, Sought,
    Source, Step, Stop, Turns, UserProgram, Wait, WrittenBy,
};
use std::sync::Arc;

/// Memory for going back quickly. A page has 4 GiB at most, often less.
const SNAPSHOTS: u64 = 256 << 20;
/// Longest execution that is opened: some ten seconds in a browser.
const LONGEST: u64 = 1 << 30;

/// A program on a machine of the kind `C`, which whoever opens it chooses once,
/// by the instruction set of the program.
pub struct Session<C: Kind> {
    source: Source,
    program: Program,
    /// The whole execution. Its machine is at the last position.
    run: Execution<C>,
    /// If the page looks at the past, an execution that has the same past up
    /// to there and repeats what followed.
    past: Option<Execution<C>>,
    /// The execution that was left when something was changed in its past.
    other: Option<Execution<C>>,
    /// Why the machine shown cannot go on, or did not.
    stop: Option<Stop<C::Trap>>,
    breakpoints: Vec<Breakpoint>,
    question: Option<Question<C>>,
    known: Option<Known>,
}

/// An address to stop at. Processes share addresses, so one in a program that
/// runs in processes counts only in those.
struct Breakpoint {
    addr: u64,
    program: Option<Arc<UserProgram>>,
}

impl Breakpoint {
    fn is_at<C: Computer>(&self, machine: &C) -> bool {
        machine.pc_of(machine.hart()) == self.addr
            && self
                .program
                .as_ref()
                .is_none_or(|p| p.is_in(machine, machine.hart()))
    }
}

/// A question about the past that takes long to answer.
enum Question<C: Computer> {
    Past {
        about: About,
        search: Box<Search<C>>,
    },
    /// Which calls led to a position.
    Calls(Box<CallSearch<C>>),
}

enum About {
    /// What gave a place its value at a position. If the search finds nothing,
    /// it was `otherwise`.
    Write {
        place: Place,
        position: u64,
        otherwise: WrittenBy,
    },
    Failure,
    Execution(Breakpoint),
}

/// Something with a value that a step can write.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Machine(Location),
    /// Bytes on the disk.
    Disk {
        offset: u64,
        size: u8,
    },
}

/// The last write to a place that was found. There is no other one up to
/// the position `until`. Whoever goes through the past step by step asks for the
/// same one each time.
#[derive(Clone, Copy)]
struct Known {
    place: Place,
    write: WrittenBy,
    until: u64,
}

impl<C: Kind> Session<C> {
    /// Opens a program on the board with this name, or without one on the board
    /// that it seems to be built for. The disk is for a board that has a place
    /// for one, and the RAM disk for a program for AArch64.
    pub fn open(
        name: &str,
        file: &[u8],
        board: &str,
        disk: Option<&[u8]>,
        initrd: Option<&[u8]>,
    ) -> Result<Self, String> {
        Self::start(Program::load(name, file)?, file, board, disk, initrd)
    }

    /// As [`open`](Self::open), with the program that was loaded from `file`
    /// already.
    pub fn start(
        program: Program,
        file: &[u8],
        board: &str,
        disk: Option<&[u8]>,
        initrd: Option<&[u8]>,
    ) -> Result<Self, String> {
        let board = match board {
            "" => C::board(&program, disk.is_some()),
            board => board,
        };
        let source = Source {
            name: program.name.clone(),
            file: file.into(),
            board: board.into(),
            rv64: false,
            memory: None,
            disk: disk.map(Into::into),
            initrd: initrd.map(Into::into),
            arguments: None,
            harts: 1,
            turns: Turns::default(),
        };
        let machine = C::boot(&program, &source)?;
        Ok(Self::new(source, program, Execution::new(machine)))
    }

    /// The same program from its first step on, with this command line, or with none
    /// if it is empty. The names that were added, the disk and the RAM disk stay.
    pub fn start_again(&self, append: &str) -> Result<Self, String> {
        let source = Source {
            arguments: (!append.is_empty()).then(|| append.into()),
            ..self.source.clone()
        };
        let program = self.program.clone();
        let machine = C::boot(&program, &source)?;
        Ok(Self::new(source, program, Execution::new(machine)))
    }

    /// The command line of a kernel, empty if it has none. `None` if the program is no
    /// kernel image.
    fn append(&self) -> Option<&str> {
        let append = self.source.arguments.as_deref().unwrap_or_default();
        Program::is_kernel(&self.source.file).then_some(append)
    }

    /// Prepares to open what [`save`](Self::save) returned.
    pub fn open_saved(bytes: &[u8]) -> Result<Reopening<C>, String> {
        Self::reopen(Saved::from_bytes(bytes)?)
    }

    /// Prepares to open an execution that was saved.
    pub fn reopen(saved: Saved) -> Result<Reopening<C>, String> {
        if saved.source.harts > 1 {
            return Err("this page cannot show a machine with several harts yet".into());
        }
        Ok(Reopening {
            opening: saved.opening(LONGEST)?,
            source: saved.source,
            position: saved.position,
        })
    }

    fn new(source: Source, program: Program, mut run: Execution<C>) -> Self {
        run.set_memory(SNAPSHOTS);
        Self {
            source,
            program,
            run,
            past: None,
            other: None,
            stop: None,
            breakpoints: vec![],
            question: None,
            known: None,
        }
    }

    /// The whole execution and the position shown.
    pub fn save(&self) -> Vec<u8> {
        Saved::new(self.source.clone(), &self.run, self.position()).to_bytes()
    }

    fn shown(&self) -> &Execution<C> {
        self.past.as_ref().unwrap_or(&self.run)
    }

    pub fn machine(&self) -> &C {
        self.shown().machine()
    }

    /// The machine as the hart sees it that makes the next step.
    fn hart(&self) -> OnHart<'_, C> {
        OnHart::next(self.machine())
    }

    fn recording(&self) -> &Recording<C> {
        self.run.recording()
    }

    pub fn position(&self) -> u64 {
        self.shown().position()
    }

    /// Shows another position of the execution, the nearest there is.
    pub fn go(&mut self, position: u64) {
        let position = position.clamp(self.recording().start(), self.recording().end());
        self.stop = None;
        self.past = if position == self.recording().end() {
            None
        } else {
            self.run.fork_at(position)
        };
    }

    /// Runs at most `limit` steps, until the machine's clock shows `time`, or
    /// to a breakpoint. In the past this repeats what happened, and continues
    /// into the unknown from its end. True if it can go on.
    pub fn advance(&mut self, limit: u64, time: u64) -> bool {
        let from = self.position();
        let end = from.saturating_add(limit);
        self.stop = None;
        loop {
            let landmark = self.next_landmark();
            let limit = end.min(landmark) - self.position();
            let breakpoints = &self.breakpoints;
            // The breakpoint that a run starts at does not stop it.
            let at_breakpoint = |machine: &C| {
                machine.position() != from && breakpoints.iter().any(|b| b.is_at(machine))
            };
            let run = self.past.as_mut().unwrap_or(&mut self.run);
            let stop = run.run_until(limit, |machine| {
                machine.time() >= time || at_breakpoint(machine)
            });
            let hit = at_breakpoint(run.machine());
            if self.past.is_some() && self.position() == landmark {
                self.go(landmark);
            }
            match stop {
                _ if hit => self.stop = Some(Stop::Met),
                Stop::Met => return true,
                Stop::Limit if self.position() == end => return true,
                Stop::Limit => continue,
                stop => self.stop = Some(stop),
            }
            return false;
        }
    }

    /// Where a repeated past ends or was changed by an edit.
    fn next_landmark(&self) -> u64 {
        let Some(past) = &self.past else {
            return u64::MAX;
        };
        let events = self.recording().events();
        let later = events.partition_point(|event| event.0 <= past.position());
        let edit = events[later..]
            .iter()
            .find(|event| matches!(event.1, Event::Edit(_)));
        edit.map_or(self.recording().end(), |event| event.0)
    }

    /// Does something to what is shown, which thereby becomes the present. What
    /// had followed is kept as the other future, unless nothing came of it.
    fn change<E>(
        &mut self,
        change: impl FnOnce(&mut Execution<C>) -> Result<(), E>,
    ) -> Result<(), E> {
        match &self.past {
            None => change(&mut self.run)?,
            Some(past) => {
                let mut other = past.clone();
                other.forget_schedule();
                change(&mut other)?;
                self.other = Some(std::mem::replace(&mut self.run, other));
                self.past = None;
            }
        }
        self.forget_answers();
        Ok(())
    }

    fn forget_answers(&mut self) {
        self.stop = None;
        self.question = None;
        self.known = None;
    }

    /// Shows the end of the future that was left when something was changed in
    /// the past, and keeps this one instead. False if there is none.
    pub fn swap_future(&mut self) -> bool {
        let Some(other) = self.other.take() else {
            return false;
        };
        self.other = Some(std::mem::replace(&mut self.run, other));
        self.past = None;
        self.forget_answers();
        true
    }

    /// False if the machine has nothing that takes this input.
    pub fn send(&mut self, input: C::Input) -> bool {
        let send = |run: &mut Execution<C>| run.send(input).then_some(()).ok_or(());
        self.change(send).is_ok()
    }

    /// Answers a program that reads a number. False as for [`send`](Self::send).
    pub fn answer(&mut self, value: u64) -> bool {
        self.send(C::answer(value))
    }

    /// Sends a byte over the serial line.
    pub fn serial(&mut self, byte: u8) -> bool {
        self.send(C::serial(byte))
    }

    /// Presses or releases the key with this code.
    pub fn key(&mut self, code: u8, down: bool) -> bool {
        self.send(C::key(code, down))
    }

    pub fn edit(&mut self, edit: Edit) -> Result<(), String> {
        self.change(|run| run.edit(edit))
    }

    /// Memory at an address of the program, or nothing if not all of it is
    /// there.
    pub fn memory(&self, addr: u64, size: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; size];
        read(self.hart(), addr, &mut bytes).then_some(bytes)
    }

    /// What is on the disk from `offset` on, or nothing if that is not all on it.
    pub fn disk(&self, offset: u64, size: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; size];
        let disk = self.machine().disk()?;
        disk.read(offset, &mut bytes).then_some(bytes)
    }

    /// Writes a word at an address of the program.
    pub fn set_word(&mut self, addr: u64, value: u32) -> Result<(), String> {
        let place = self.hart().translate(addr).unwrap_or(addr);
        let bytes = value.to_le_bytes().into();
        self.edit(Edit::Memory { addr: place, bytes })
    }

    /// Adds or removes a breakpoint.
    pub fn toggle_breakpoint(&mut self, addr: u64) {
        let place = self.breakpoint(addr);
        match self.breakpoints.iter().position(|b| is_same(b, &place)) {
            Some(index) => {
                self.breakpoints.remove(index);
            }
            None => self.breakpoints.push(place),
        }
    }

    fn breakpoint(&self, addr: u64) -> Breakpoint {
        let program = program_at(self.hart(), &self.scope(), addr).cloned();
        Breakpoint { addr, program }
    }

    /// The names that count in the state shown.
    fn scope(&self) -> Scope<'_, C> {
        self.program
            .symbols
            .scope(self.machine(), self.machine().hart())
    }

    /// Takes names from another ELF file. Those of a `user` program count only
    /// in the processes that run it.
    pub fn add_names(&mut self, name: &str, file: &[u8], user: bool) -> Result<(), String> {
        let symbols = Arc::make_mut(&mut self.program.symbols);
        match user {
            true => symbols.add_program(name, file, 0),
            false => symbols.add(file, 0),
        }
    }

    /// What was printed up to the position shown, from its byte `from` on. Of
    /// very much output only the end is kept.
    pub fn output(&self, from: u64) -> &[u8] {
        let recording = self.shown().recording();
        let kept = recording.output();
        let dropped = recording.printed() - kept.len() as u64;
        let from = from.saturating_sub(dropped).min(kept.len() as u64);
        &kept[from as usize..]
    }

    pub fn state(&self) -> String {
        let machine = self.hart();
        let isa = machine.isa();
        let all = 0..isa.registers.len() as u8;
        let is_number = |index: &u8| C::FLOATS_ARE_NUMBERS && isa.is_float(*index);
        let floats = all.clone().filter(is_number);
        let numbers = floats.map(|index| quote(&C::float_text(machine.register(index))));
        let registers = all.map(|index| hex(machine.register(index)));
        let pc = machine.pc();
        let (frames, pixels) = machine.display().unwrap_or_default();
        let zero = machine.zero_register();
        Json::object()
            .text("name", &self.source.name)
            .text("isa", isa.name)
            .text("board", &self.source.board)
            .maybe("append", self.append())
            .raw("position", self.position())
            .raw("start", self.recording().start())
            .raw("end", self.recording().end())
            .raw("time", machine.time())
            .raw("bits", 8 * u32::from(isa.word))
            .hex("pc", pc)
            .maybe("place", name(machine, &self.scope(), pc).as_deref())
            .raw("registers", array(registers))
            .raw("floats", C::FLOATS_ARE_NUMBERS)
            .raw("numbers", array(numbers))
            .raw(
                "zero",
                zero.map_or("null".into(), |index| index.to_string()),
            )
            .raw("sp", isa.stack_pointer)
            .raw("disk", machine.disk().and_then(Disk::size).unwrap_or(0))
            .raw("events", self.recording().events().len())
            .raw("other", self.other.is_some())
            .raw("printed", self.shown().recording().printed())
            .raw("frames", frames)
            .hex("pixels", pixels)
            .raw("stop", self.stop())
            .end()
    }

    fn stop(&self) -> String {
        let (kind, text) = match self.stop {
            None => return "null".into(),
            Some(Stop::Limit | Stop::Met) => ("breakpoint", "At a breakpoint.".into()),
            Some(Stop::Halted(0)) => ("end", "The program ended.".into()),
            Some(Stop::Halted(code)) => {
                ("end", format!("The program ended with exit code {code}."))
            }
            Some(Stop::Waiting(Wait::Interrupt)) => (
                "sleep",
                "The program sleeps until something arrives.".into(),
            ),
            Some(Stop::Waiting(Wait::Answer { addr, .. })) => (
                "answer",
                format!("The program reads a number from {addr:#x}."),
            ),
            Some(Stop::Fault(trap)) => ("fault", format!("Stopped: {trap}.")),
        };
        let failed = matches!(self.stop, Some(Stop::Halted(1..)));
        Json::object()
            .text("kind", kind)
            .text("text", &text)
            .raw("failed", failed)
            .end()
    }

    /// What was typed or answered in the whole execution, line by line, each
    /// with the position at which it began.
    pub fn typed(&self) -> String {
        let mut lines: Vec<(u64, String)> = vec![];
        let mut ended = true;
        for (position, event) in self.recording().events() {
            let Event::Input(input) = event else {
                continue;
            };
            let text = match input.clone().into() {
                SavedInput::Serial(byte) => char::from(byte),
                SavedInput::Answer(value) => {
                    lines.push((*position, value.to_string()));
                    ended = true;
                    continue;
                }
                _ => continue,
            };
            if std::mem::take(&mut ended) {
                lines.push((*position, String::new()));
            }
            let (_, line) = lines.last_mut().expect("one was begun");
            match text {
                '\r' | '\n' => ended = true,
                '\x08' | '\x7f' => drop(line.pop()),
                text => line.push(text),
            }
        }
        array(lines.iter().map(|(position, text)| {
            Json::object()
                .raw("position", position)
                .text("text", text)
                .end()
        }))
    }

    /// Names of all registers. If there are more than 32, those after are for
    /// floating point, or halves of vector registers if `floats` of the
    /// [state](Self::state) is false.
    pub fn registers(&self) -> String {
        array(
            self.machine()
                .isa()
                .registers
                .iter()
                .map(|name| quote(name)),
        )
    }

    /// Instructions around the one at `pc`: about `before` ahead of it, and
    /// `count` in all.
    pub fn listing(&self, pc: u64, before: u64, count: usize) -> String {
        let machine = self.machine();
        let mut addr = self.first_listed(pc, before);
        // What follows the code is not instructions.
        let end = self.program.symbols.code_at(pc).map_or(u64::MAX, |r| r.end);
        let symbols = self.scope();
        let mut lines = vec![];
        while lines.len() < count && addr < end {
            let Some((raw, len)) = self.instruction(addr) else {
                break;
            };
            let asm = machine.disassemble(raw, addr, |to| symbols.label(to));
            let function = symbols.function_at(addr).filter(|f| f.addr == addr);
            lines.push(
                Json::object()
                    .hex("addr", addr)
                    .raw("bytes", format_args!("\"{raw:0width$x}\"", width = 2 * len))
                    .text("name", &asm.mnemonic)
                    .text("operands", &asm.operands)
                    .maybe("label", function.map(|f| &*f.name))
                    .raw("breakpoint", self.has_breakpoint(&symbols, addr))
                    .end(),
            );
            addr += len as u64;
        }
        array(lines)
    }

    fn has_breakpoint(&self, scope: &Scope<C>, addr: u64) -> bool {
        let mut here = self.breakpoints.iter().filter(|b| b.addr == addr);
        here.any(|b| {
            let mut present = scope.programs();
            b.program
                .as_ref()
                .is_none_or(|program| present.any(|p| Arc::ptr_eq(p, program)))
        })
    }

    fn instruction(&self, addr: u64) -> Option<(u32, usize)> {
        instruction_in(self.hart(), addr)
    }

    /// An address from which decoding one instruction after the other arrives
    /// at `pc`. Instructions of two lengths cannot be read backwards.
    fn first_listed(&self, pc: u64, before: u64) -> u64 {
        let earliest = pc.saturating_sub(4 * before);
        if let Some(function) = self.scope().function_at(pc)
            && function.addr >= earliest
        {
            return function.addr;
        }
        (earliest..pc)
            .step_by(2)
            .find(|&start| {
                let mut addr = start;
                while addr < pc {
                    match self.instruction(addr) {
                        Some((_, len)) => addr += len as u64,
                        None => return false,
                    }
                }
                addr == pc
            })
            .unwrap_or(pc)
    }

    /// Asks what gave a place its present value. Memory is named by the
    /// program's address. Each question replaces the one before, and
    /// [`search`](Self::search) finds the answer.
    pub fn ask_write(&mut self, place: Place) {
        let place = match place {
            Place::Machine(Location::Memory { addr, size }) => Place::Machine(Location::Memory {
                addr: self.hart().translate(addr).unwrap_or(addr),
                size,
            }),
            other => other,
        };
        let position = self.position();
        let recording = self.recording();
        let (sought, edit) = match place {
            Place::Machine(location) => (
                Sought::Write(location),
                recording.last_edit(location, position),
            ),
            Place::Disk { offset, size } => {
                let len = size.into();
                (Sought::Disk { offset, len }, None)
            }
        };
        let mut otherwise = edit.map_or(WrittenBy::Initial, WrittenBy::Edit);
        let mut since = edit.unwrap_or(recording.start());
        if let Some(known) = self.known
            && known.place == place
            && valid_from(known.write).max(since) <= position
        {
            if valid_from(known.write) >= since {
                otherwise = known.write;
            }
            since = since.max(position.min(known.until));
        }
        let search = recording.search(sought, since..position);
        let about = About::Write {
            place,
            position,
            otherwise,
        };
        self.question = Some(Question::Past {
            about,
            search: Box::new(search),
        });
    }

    /// Asks when the instruction at `addr` was executed last before here.
    pub fn ask_execution(&mut self, addr: u64) {
        let range = self.recording().start()..self.position();
        self.question = Some(Question::Past {
            about: About::Execution(self.breakpoint(addr)),
            search: Box::new(self.recording().search(Sought::Fetch(addr), range)),
        });
    }

    /// Asks for the last instruction up to here that raised an exception other
    /// than a call of what runs below the program.
    pub fn ask_failure(&mut self) {
        let range = self.recording().start()..self.position();
        self.question = Some(Question::Past {
            about: About::Failure,
            search: Box::new(self.recording().search(Sought::Trap(C::fails), range)),
        });
    }

    /// Asks for the calls that led to the present step. Everything is executed
    /// again for that.
    pub fn ask_calls(&mut self) {
        let recording = self.recording();
        let calls = recording.calls_at(self.position(), &self.program.symbols);
        self.question = Some(Question::Calls(Box::new(calls)));
    }

    /// Looks for the answer by executing about `steps` steps. `None` if it has to
    /// go on after that. Without a question the answer is `null`.
    pub fn search(&mut self, steps: u64) -> Option<String> {
        let (about, found) = match &mut self.question {
            None => return Some("null".into()),
            Some(Question::Calls(search)) => {
                let calls = search.run(steps)?;
                self.question = None;
                return Some(self.calls(&calls));
            }
            // An instruction that nobody handles ends the run, so it is not a
            // step.
            Some(Question::Past { about, .. })
                if matches!(about, About::Failure) && matches!(self.stop, Some(Stop::Fault(_))) =>
            {
                self.question = None;
                return Some(self.failure(self.position()));
            }
            Some(Question::Past { search, .. }) => {
                let found = search.run(steps)?;
                let Some(Question::Past { about, .. }) = self.question.take() else {
                    unreachable!("it was one");
                };
                (about, found)
            }
        };
        match about {
            About::Failure => Some(found.map_or("null".into(), |step| self.failure(step))),
            About::Execution(place) => {
                let Some(step) = found else {
                    return Some("null".into());
                };
                let recording = self.recording();
                if recording
                    .at(step)
                    .is_some_and(|machine| place.is_at(&machine))
                {
                    return Some(Json::object().raw("position", step).end());
                }
                // Another program ran there.
                let range = recording.start()..step;
                self.question = Some(Question::Past {
                    search: Box::new(recording.search(Sought::Fetch(place.addr), range)),
                    about: About::Execution(place),
                });
                None
            }
            About::Write {
                place,
                position,
                otherwise,
            } => {
                let write = found.map_or(otherwise, WrittenBy::Step);
                let until = match self.known {
                    Some(known) if (known.place, known.write) == (place, write) => {
                        known.until.max(position)
                    }
                    _ => position,
                };
                self.known = Some(Known {
                    place,
                    write,
                    until,
                });
                Some(self.written(place, write))
            }
        }
    }

    /// How many steps the search looks at if it finds nothing.
    pub fn search_left(&self) -> u64 {
        match &self.question {
            None => 0,
            Some(Question::Past { search, .. }) => search.left(),
            Some(Question::Calls(search)) => search.left(),
        }
    }

    /// Gives up the question.
    pub fn cancel_search(&mut self) {
        self.question = None;
    }

    /// Calls, the innermost first: the name of the function, the step that
    /// entered it, and whether that was a trap.
    fn calls(&self, calls: &[Frame]) -> String {
        let mut named = vec![];
        // A kernel may have other addresses than the program that it serves. Its
        // callers are named in the state in which the trap came. A process may
        // even have begun with another program, so its calls are named in the
        // state in which each was made.
        let mut before: Option<C> = None;
        for frame in calls.iter().rev() {
            let entered = |machine: &C| {
                let page = OnHart::next(machine).page(frame.func);
                let user = page.is_none_or(|page| page.user);
                user.then(|| self.recording().at(frame.entered())).flatten()
            };
            let own = before.as_ref().and_then(entered);
            let machine = own.as_ref().or(before.as_ref()).unwrap_or(self.machine());
            let machine = OnHart::next(machine);
            let symbols = machine.scope(&self.program.symbols);
            // A trap may enter in the middle of what has a name, such as a table
            // of vectors.
            let entered = symbols.function_at(frame.func);
            let entered = entered.or_else(|| symbols.object_at(frame.func));
            let label = entered.map(|f| of_program(machine, &symbols, frame.func, &f.name));
            let call = frame.call.map_or("null".into(), |step| step.to_string());
            named.push(
                Json::object()
                    .text("name", &label.unwrap_or(format!("{:#x}", frame.func)))
                    .raw("call", call)
                    .raw("trap", frame.trap)
                    .end(),
            );
            if frame.trap
                && let Some(step) = frame.call
            {
                before = self.recording().at(step);
            }
        }
        array(named)
    }

    /// What wrote a place, and if one other place decided about the value,
    /// which.
    fn written(&self, place: Place, write: WrittenBy) -> String {
        let (kind, position) = match write {
            WrittenBy::Step(position) => ("step", position),
            WrittenBy::Edit(position) => ("edit", position),
            WrittenBy::Initial | WrittenBy::Earlier => ("start", self.recording().start()),
        };
        let json = Json::object().text("kind", kind).raw("position", position);
        let before = matches!(write, WrittenBy::Step(_)).then(|| self.recording().at(position));
        let Some(mut machine) = before.flatten() else {
            return json.end();
        };
        let (text, place_name) = {
            let machine = OnHart::next(&machine);
            let symbols = machine.scope(&self.program.symbols);
            let decoded = instruction_in(machine, machine.pc());
            let text = decoded.map(|(raw, _)| {
                let asm = machine.disassemble(raw, machine.pc(), |to| symbols.label(to));
                asm.to_string()
            });
            (text, name(machine, &symbols, machine.pc()))
        };
        let json = json.maybe("place", place_name.as_deref());
        let Ok(step) = Step::take(&mut machine) else {
            return json.end();
        };
        // An interrupt may have come instead.
        if step.inst.is_none() {
            return json.end();
        }
        let json = json.text("text", &text.unwrap_or_default());
        // The step may have made the machine write there, not the instruction.
        let writer = match place {
            Place::Machine(Location::Memory { addr, size }) => {
                let hits = |a: &&Access| {
                    let apart =
                        a.addr + u64::from(a.size) <= addr || addr + u64::from(size) <= a.addr;
                    a.kind.writes() && !apart
                };
                step.accesses.iter().rev().find(hits).map(|a| a.kind)
            }
            Place::Disk { .. } => Some(AccessKind::Transfer),
            _ => None,
        };
        let json = json.raw("device", writer == Some(AccessKind::Transfer));
        let source = match place {
            Place::Disk { offset, .. } => {
                let moved = step.disk.iter().rev();
                let mut moved = moved.filter(|m| m.to_disk);
                let from = moved.find_map(|m| Some(m.addr + within_transfer(m.offset, m, offset)?));
                // Devices know nothing of the addresses that programs use.
                let named = from.filter(|&at| self.hart().translate(at) == Some(at));
                named.map(|at| Json::object().hex("addr", at).end())
            }
            Place::Machine(Location::Memory { addr, .. })
                if writer == Some(AccessKind::Transfer) =>
            {
                let moved = step.disk.iter().rev();
                let mut moved = moved.filter(|m| !m.to_disk);
                let from = moved.find_map(|m| Some(m.offset + within_transfer(m.addr, m, addr)?));
                from.map(|at| Json::object().raw("disk", at).end())
            }
            Place::Machine(location) => {
                let origin = machine.origin(&step, location, writer);
                origin.and_then(|origin| self.origin(origin))
            }
        };
        json.raw("source", source.unwrap_or("null".into())).end()
    }

    /// A place as the source of a value. The register that is always zero is
    /// none.
    fn origin(&self, origin: Origin) -> Option<String> {
        match origin {
            Origin::Register(index) => {
                let zero = self.machine().zero_register() == Some(index);
                (!zero).then(|| Json::object().raw("register", index).end())
            }
            Origin::Memory(addr) => Some(Json::object().hex("addr", addr).end()),
        }
    }

    /// The step that failed, and the register that held its address, if it was a
    /// load, store or jump.
    fn failure(&self, position: u64) -> String {
        let base = self.recording().at(position).and_then(|machine| {
            let hart = OnHart::next(&machine);
            let (raw, _) = instruction_in(hart, hart.pc())?;
            self.origin(Origin::Register(machine.base(raw)?))
        });
        Json::object()
            .raw("position", position)
            .raw("source", base.unwrap_or("null".into()))
            .end()
    }

    /// The address that a text names: a symbol or a number in hexadecimal, or
    /// one plus an offset, as in `table+0x10`.
    pub fn find(&self, text: &str) -> Option<u64> {
        let number = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).ok();
        let symbols = self.scope();
        let place = |text: &str| match symbols.find(text) {
            Some(symbol) => Some(symbol.addr),
            None => number(text),
        };
        let text = text.trim();
        place(text).or_else(|| {
            let (base, offset) = text.rsplit_once('+')?;
            place(base.trim())?.checked_add(number(offset.trim())?)
        })
    }

    pub fn label(&self, addr: u64) -> Option<String> {
        self.scope().label(addr)
    }
}

/// Whether two breakpoints are the same one.
fn is_same(a: &Breakpoint, b: &Breakpoint) -> bool {
    let programs = (&a.program, &b.program);
    a.addr == b.addr
        && match programs {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        }
}

/// The program that runs in the present process, if `addr` is in its memory.
fn program_at<'a, C: Computer>(
    machine: OnHart<C>,
    symbols: &Scope<'a, C>,
    addr: u64,
) -> Option<&'a Arc<UserProgram>> {
    machine.page(addr).filter(|page| page.user)?;
    symbols.programs().next()
}

/// The label of an address, with the program that it belongs to if that runs in
/// a process.
fn name<C: Computer>(machine: OnHart<C>, symbols: &Scope<C>, addr: u64) -> Option<String> {
    let label = symbols.label(addr)?;
    Some(of_program(machine, symbols, addr, &label))
}

/// A name for an address, with the program that it belongs to if that runs in
/// a process.
fn of_program<C: Computer>(
    machine: OnHart<C>,
    symbols: &Scope<C>,
    addr: u64,
    name: &str,
) -> String {
    match program_at(machine, symbols, addr) {
        Some(program) => format!("{}: {name}", program.name()),
        None => name.into(),
    }
}

/// How far into a transfer `at` is, if it is in it, given where one side of
/// the transfer begins.
fn within_transfer(start: u64, moved: &DiskTransfer, at: u64) -> Option<u64> {
    at.checked_sub(start).filter(|&into| into < moved.len)
}

/// The first position at which a write shows.
fn valid_from(write: WrittenBy) -> u64 {
    match write {
        WrittenBy::Step(step) => step + 1,
        WrittenBy::Edit(position) => position,
        WrittenBy::Initial | WrittenBy::Earlier => 0,
    }
}

/// A saved session that is being opened: everything in it is executed again.
pub struct Reopening<C: Kind> {
    opening: Opening<C>,
    source: Source,
    position: u64,
}

impl<C: Kind> Reopening<C> {
    /// Executes at most `steps` steps. True once all of them are done.
    pub fn run(&mut self, steps: u64) -> Result<bool, String> {
        self.opening.run(steps)
    }

    pub fn left(&self) -> u64 {
        self.opening.left()
    }

    /// The session, at the position where it was saved.
    pub fn finish(self) -> Result<Session<C>, String> {
        let (program, run) = self.opening.finish()?;
        let mut session = Session::new(self.source, program, run);
        session.go(self.position);
        Ok(session)
    }
}

/// Reads what the program would see at an address. False if not all of it is
/// memory.
fn read<C: Computer>(machine: OnHart<C>, addr: u64, bytes: &mut [u8]) -> bool {
    const PAGE: u64 = 4096;
    let first = bytes.len().min((PAGE - addr % PAGE) as usize);
    let (now, rest) = bytes.split_at_mut(first);
    let found = machine
        .translate(addr)
        .is_some_and(|at| machine.read(at, now));
    found && (rest.is_empty() || read(machine, addr.wrapping_add(first as u64), rest))
}

/// The bytes of the instruction at an address, and how many there are.
fn instruction_in<C: Kind>(machine: OnHart<C>, addr: u64) -> Option<(u32, usize)> {
    // Not as a load would see it, which may go elsewhere. The halves may be in
    // different pages.
    let half = |addr: u64, bytes: &mut [u8]| {
        let page = machine.page(addr);
        page.is_some_and(|page| machine.read(page.addr, bytes))
    };
    let mut bytes = [0; 4];
    if !half(addr, &mut bytes[..2]) {
        return None;
    }
    if machine.instruction_len(u16::from_le_bytes([bytes[0], bytes[1]])) == 2 {
        return Some((u32::from_le_bytes(bytes), 2));
    }
    let whole = half(addr.wrapping_add(2), &mut bytes[2..]);
    whole.then_some((u32::from_le_bytes(bytes), 4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemu::riscv::{Input, Machine};

    type Session = super::Session<Machine>;

    /// A register of the only hart.
    fn register(index: u8) -> Location {
        Location::Register { hart: 0, index }
    }

    const SYSTEM: &[u8] = include_bytes!("../../../web/programs/system-nemu.elf");
    const FOREVER: u64 = u64::MAX;

    fn type_line(session: &mut Session, line: &str) {
        for byte in line.bytes().chain(*b"\r") {
            assert!(session.send(Input::Serial(byte)));
        }
    }

    /// The answer to the present question, found in small parts.
    fn answer(session: &mut Session) -> String {
        loop {
            if let Some(answer) = session.search(1000) {
                return answer;
            }
        }
    }

    fn last_write(session: &mut Session, location: Location) -> String {
        session.ask_write(Place::Machine(location));
        answer(session)
    }

    fn reopen(bytes: &[u8]) -> Result<Session, String> {
        let mut opening = Session::open_saved(bytes)?;
        while !opening.run(1000)? {}
        opening.finish()
    }

    fn output(session: &Session) -> String {
        String::from_utf8_lossy(session.output(0)).into_owned()
    }

    #[test]
    fn the_panic_is_traced_back_to_the_write_that_caused_it() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        type_line(&mut session, "rename 1 primefinder");
        assert!(!session.advance(1 << 24, FOREVER));
        assert!(
            session.state().contains("exit code 1"),
            "{}",
            session.state()
        );
        assert!(output(&session).contains("kernel panic: exception 5"));

        let next = session.find("tasks+0x101c").unwrap();
        let Some(WrittenBy::Step(position)) = session.recording().last_write(
            Location::Memory {
                addr: next,
                size: 4,
            },
            session.position(),
        ) else {
            panic!("the pointer was written by a step");
        };
        session.go(position);
        assert_eq!(session.position(), position);
        assert!(session.state().contains(r#""place":"rename"#));

        // From the panic there, without knowing the address.
        session.go(session.recording().end());
        session.ask_failure();
        let failure = answer(&mut session);
        let number = |json: &str, name: &str| {
            let (_, rest) = json.split_once(&format!("\"{name}\":")).unwrap();
            let digits = rest.split([',', '}']).next().unwrap();
            digits.parse::<u64>().unwrap()
        };
        session.go(number(&failure, "position"));
        let base = register(number(&failure, "register") as u8);
        assert!(last_write(&mut session, base).contains(&format!("{next:x}")));
    }

    #[test]
    fn the_past_repeats_until_something_else_arrives() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        let before = session.position();
        type_line(&mut session, "echo one");
        session.advance(1 << 20, 2_000_000);
        let (end, first) = (session.position(), output(&session));
        assert!(first.contains("one"));

        session.go(before);
        assert!(!output(&session).contains("one"));
        session.advance(end - before, FOREVER);
        assert_eq!((session.position(), output(&session)), (end, first.clone()));

        session.go(before);
        type_line(&mut session, "echo two");
        session.advance(1 << 20, 2_000_000);
        assert!(output(&session).contains("two") && !output(&session).contains("one"));
        assert_eq!(
            session.typed(),
            format!(r#"[{{"position":{before},"text":"echo two"}}]"#)
        );

        // The first future is still there, and so is the second.
        let second = session.state();
        assert!(session.swap_future());
        assert_eq!((session.position(), output(&session)), (end, first));
        assert!(session.typed().contains("echo one"));
        assert!(session.swap_future());
        assert_eq!(session.state(), second);
    }

    #[test]
    fn what_cannot_happen_leaves_the_future_as_it_is() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        let end = session.position();
        session.go(10);
        assert!(
            session
                .edit(Edit::Register {
                    hart: 0,
                    index: 40,
                    value: 0
                })
                .is_err()
        );
        session.go(end);
        assert_eq!(session.position(), end);
    }

    #[test]
    fn a_breakpoint_stops_a_run_once() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        let entry = session.find("trap_entry").unwrap();
        session.toggle_breakpoint(entry);
        assert!(!session.advance(1 << 20, FOREVER));
        let first = session.position();
        assert_eq!(session.machine().pc(), entry);
        assert!(!session.advance(1 << 20, FOREVER));
        assert!(session.position() > first && session.machine().pc() == entry);
    }

    #[test]
    fn a_program_is_shown_by_its_own_addresses() {
        const TABLE: u64 = 0x8000_1000;
        let program = [
            0x3020_0073u32, // mret
            0x0041_3503,    // ld a0, 4(sp)
            0x0000_0013,    // nop
        ];
        let file: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
        let mut session = Session::open("mapped", &file, "virt", None, None).unwrap();
        // The first GiB of addresses is the RAM.
        let entry: u64 = 0x8000_0000 >> 12 << 10 | 0xcf;
        session
            .edit(Edit::Memory {
                addr: TABLE,
                bytes: entry.to_le_bytes().into(),
            })
            .unwrap();
        for (name, value) in [
            ("satp", 8 << 60 | TABLE >> 12),
            ("pmpaddr0", u64::MAX >> 10),
            ("pmpcfg0", 0xf),
            ("mepc", 4),
            ("mstatus", 1 << 11),
        ] {
            let csr = lemu::riscv::csr_number(name).unwrap();
            session
                .edit(Edit::Control {
                    hart: 0,
                    index: csr,
                    value,
                })
                .unwrap();
        }
        session
            .edit(Edit::Register {
                hart: 0,
                index: 2,
                value: 0,
            })
            .unwrap();
        session.advance(2, u64::MAX);
        assert_eq!(session.machine().pc(), 8);
        assert!(
            session.listing(8, 1, 2).contains("ld"),
            "{}",
            session.listing(8, 1, 2)
        );
        assert_eq!(session.memory(4, 4), Some(file[4..8].to_vec()));
        assert_eq!(session.memory(0x4000_0000, 1), None);
        // What was read is followed by the address that the program used.
        let read = last_write(&mut session, register(10));
        assert!(read.contains("\"addr\":\"4\""), "{read}");
        session.set_word(0x100, 7).unwrap();
        assert_eq!(session.memory(0x100, 4), Some(vec![7, 0, 0, 0]));
        let place = Location::Memory {
            addr: 0x100,
            size: 4,
        };
        assert!(last_write(&mut session, place).contains("edit"));
    }

    #[test]
    fn code_is_what_is_fetched_even_if_loads_go_elsewhere() {
        let program = [
            0x0010_0513u32, // li a0, 1
            0x0000_006f,    // j .
        ];
        let file: Vec<u8> = program.iter().flat_map(|i| i.to_le_bytes()).collect();
        let mut session = Session::open("firmware", &file, "virt", None, None).unwrap();
        // For supervisor mode, other memory is at the start of RAM.
        for (addr, value) in [
            (0x8000_1010, 0x2000_0801u32),
            (0x8000_2000, 0x2010_00c7),
            (0x8040_0000, 0x0020_0513), // li a0, 2
        ] {
            let bytes = value.to_le_bytes().into();
            session.edit(Edit::Memory { addr, bytes }).unwrap();
        }
        for (name, value) in [
            ("satp", 8 << 60 | 0x8_0001),
            ("pmpaddr0", u64::MAX >> 10),
            ("pmpcfg0", 0x1f),
            ("mstatus", 1 << 17 | 1 << 11), // MPRV, for supervisor mode
        ] {
            let csr = lemu::riscv::csr_number(name).unwrap();
            session
                .edit(Edit::Control {
                    hart: 0,
                    index: csr,
                    value,
                })
                .unwrap();
        }
        let loaded = 0x0020_0513u32.to_le_bytes().to_vec();
        assert_eq!(session.memory(0x8000_0000, 4), Some(loaded));
        let listing = session.listing(0x8000_0000, 0, 1);
        assert!(listing.contains("\"a0, 1\""), "{listing}");
        session.advance(1, u64::MAX);
        let written = last_write(&mut session, register(10));
        assert!(written.contains("li a0, 1"), "{written}");
    }

    #[test]
    fn floating_point_registers_are_numbers() {
        let kernel = include_bytes!("../../../web/programs/xv6/kernel");
        let session = Session::open("kernel", kernel, "virt", None, None).unwrap();
        let numbers = array(vec![quote("0.0"); 32]);
        let expected = format!(r#""floats":true,"numbers":{numbers},"#);
        assert!(session.state().contains(&expected), "{}", session.state());
    }

    #[test]
    fn a_saved_session_opens_where_it_was() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        type_line(&mut session, "ps");
        session.advance(1 << 20, 1_000_000);
        session.go(session.position() / 2);
        let opened = reopen(&session.save()).unwrap();
        assert_eq!(opened.state(), session.state());
        assert!(reopen(b"LEMU").is_err());
    }

    #[test]
    fn a_saved_machine_with_several_harts_is_refused() {
        let session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        let source = Source {
            harts: 2,
            ..session.source.clone()
        };
        let run = Execution::new(source.machine::<Machine>().unwrap().1);
        let saved = Saved::new(source, &run, 0).to_bytes();
        let refused = Session::open_saved(&saved).err().unwrap();
        assert!(refused.contains("several harts"), "{refused}");
    }

    #[test]
    fn an_answer_is_the_same_whatever_was_asked_before() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        session
            .edit(Edit::Register {
                hart: 0,
                index: 9,
                value: 5,
            })
            .unwrap();
        session.advance(1000, FOREVER);
        type_line(&mut session, "ps");
        session.advance(1 << 18, 400_000);
        let end = session.position();
        let events = session.recording().events().to_vec();
        let edit = events.iter().find(|e| matches!(e.1, Event::Edit(_)));
        let edit = edit.unwrap().0;
        let tasks = session.find("tasks").unwrap();
        let word = Location::Memory {
            addr: tasks,
            size: 4,
        };
        // Neighbours, far jumps, and both sides of the edit.
        let near = [edit - 1, edit, edit + 1, edit + 1, edit, edit - 1];
        let far = [end, end / 3, end - 1, end / 2, end, 0, 1, end];
        for location in [register(9), register(3), word] {
            for position in near.into_iter().chain(far).chain(near) {
                session.go(position);
                let found = last_write(&mut session, location);
                let expected = session.recording().last_write(location, position);
                assert_eq!(
                    found,
                    session.written(Place::Machine(location), expected.unwrap())
                );
            }
        }
    }

    #[test]
    fn a_question_ends_with_what_it_was_about() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        session.ask_write(Place::Machine(register(3)));
        assert_eq!(session.search(1), None);
        assert!(session.search_left() > 0);
        type_line(&mut session, "ps");
        assert_eq!(session.search_left(), 0);
        assert_eq!(session.search(1).as_deref(), Some("null"));
        session.ask_write(Place::Machine(register(3)));
        session.cancel_search();
        assert_eq!(session.search(1).as_deref(), Some("null"));
    }

    #[test]
    fn typed_lines_are_as_the_program_keeps_them() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        let first = session.position();
        type_line(&mut session, "pz\x08s");
        session.advance(100_000, FOREVER);
        let second = session.position();
        assert!(session.send(Input::Serial(b'e')));
        assert_eq!(
            session.typed(),
            format!(r#"[{{"position":{first},"text":"ps"}},{{"position":{second},"text":"e"}}]"#)
        );
    }

    #[test]
    fn the_last_run_of_a_function_is_found() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        let entry = session.find("trap_entry").unwrap();
        session.ask_execution(entry);
        let found = answer(&mut session);
        let last = session
            .recording()
            .rfind(session.position(), |m| m.pc() == entry);
        assert_eq!(found, format!(r#"{{"position":{}}}"#, last.unwrap()));
        session.go(0);
        session.ask_execution(entry);
        assert_eq!(answer(&mut session), "null");
    }

    #[test]
    fn data_is_followed_to_the_disk_and_from_there() {
        const TABLE: u64 = 0x8000_1000;
        const HEADER: u64 = 0x8000_4000;
        const DATA: u64 = 0x8000_5000;
        const STATUS: u64 = 0x8000_6000;
        // sw a1, 0(a0)
        let program = 0x00b5_2023u32.to_le_bytes();
        let mut session = Session::open("disk", &program, "virt", Some(&[3; 1024]), None).unwrap();
        let write = |session: &mut Session, addr, bytes: Vec<u8>| {
            session.edit(Edit::Memory { addr, bytes }).unwrap();
        };
        let store = |session: &mut Session, offset: u64, value| {
            session
                .edit(Edit::Pc {
                    hart: 0,
                    value: 0x8000_0000,
                })
                .unwrap();
            let device = Edit::Register {
                hart: 0,
                index: 10,
                value: 0x1000_1000 + offset,
            };
            session.edit(device).unwrap();
            session
                .edit(Edit::Register {
                    hart: 0,
                    index: 11,
                    value,
                })
                .unwrap();
            assert!(session.advance(1, FOREVER));
        };
        for (offset, value) in [
            (0x70, 11),
            (0x38, 8),
            (0x80, TABLE),
            (0x90, 0x8000_2000),
            (0xa0, 0x8000_3000),
            (0x44, 1),
            (0x70, 15),
        ] {
            store(&mut session, offset, value & 0xffff_ffff);
        }
        // Reads the second sector, and writes it to the first.
        for (count, kind, sector) in [(1u16, 0u64, 1u64), (2, 1, 0)] {
            let header = [kind, sector].map(u64::to_le_bytes).concat();
            write(&mut session, HEADER, header);
            let flags = if kind == 0 { 3 } else { 1 };
            let parts = [(HEADER, 16u32, 1u16), (DATA, 512, flags), (STATUS, 1, 2)];
            for (i, (addr, len, flags)) in (0..).zip(parts) {
                let entry = [
                    &addr.to_le_bytes()[..],
                    &len.to_le_bytes(),
                    &flags.to_le_bytes(),
                    &(i as u16 + 1).to_le_bytes(),
                ];
                write(&mut session, TABLE + 16 * i, entry.concat());
            }
            write(&mut session, 0x8000_2002, count.to_le_bytes().into());
            store(&mut session, 0x50, 0);
        }
        let end = session.position();
        assert_eq!(session.disk(4, 4), Some(vec![3; 4]));
        assert_eq!(session.disk(1022, 4), None);
        session.ask_write(Place::Disk { offset: 8, size: 4 });
        let written = answer(&mut session);
        assert!(written.contains(&format!(r#""position":{}"#, end - 1)));
        assert!(
            written.contains(r#""source":{"addr":"80005008"}"#),
            "{written}"
        );
        let word = Location::Memory {
            addr: DATA + 8,
            size: 4,
        };
        let read = last_write(&mut session, word);
        assert!(read.contains(&format!(r#""position":{}"#, end - 2)));
        assert!(read.contains(r#""source":{"disk":520}"#), "{read}");
        session.ask_write(Place::Disk {
            offset: 520,
            size: 4,
        });
        assert!(answer(&mut session).contains("start"));
    }

    #[test]
    fn the_calls_that_led_here_are_named() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None, None).unwrap();
        session.advance(1 << 20, 200_000);
        session.ask_calls();
        assert!(session.search_left() > 0);
        let calls = answer(&mut session);
        let place = session.label(session.machine().pc()).unwrap();
        let function = place.split('+').next().unwrap();
        assert!(
            calls.starts_with(&format!(r#"[{{"name":"{function}","call":"#)),
            "{calls}"
        );
        assert!(calls.ends_with(r#""call":null,"trap":false}]"#), "{calls}");
    }
}

#[cfg(test)]
mod aarch64;
