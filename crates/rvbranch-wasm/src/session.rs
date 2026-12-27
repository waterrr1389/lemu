//! What one page works with: a program, its execution, and the position that
//! is on the screen.

use crate::json::{Json, array, hex};
use rvbranch::{
    AccessKind, Computer, Edit, Event, Execution, Input, Location, Machine, Program, Recording,
    Saved, Source, Step, Stop, Wait, WrittenBy,
    riscv::{
        Device, disassemble,
        inst::{Inst, Op},
    },
};

/// Memory for going back quickly. A page has 4 GiB at most, often less.
const SNAPSHOTS: u64 = 256 << 20;
/// Longest execution that is opened: some ten seconds in a browser.
const LONGEST: u64 = 1 << 30;

/// Control registers that hold the address of a trap handler.
const MTVEC: u16 = 0x305;
const STVEC: u16 = 0x105;
/// Causes of the exceptions that a program raises on purpose.
const ENVIRONMENT_CALLS: std::ops::RangeInclusive<u64> = 8..=11;

pub struct Session {
    source: Source,
    program: Program,
    /// The whole execution. Its machine is at the last position.
    run: Execution<Machine>,
    /// If the page looks at the past, an execution that has the same past up
    /// to there and repeats what followed.
    past: Option<Execution<Machine>>,
    /// Why the machine shown cannot go on, or did not.
    stop: Option<Stop<<Machine as Computer>::Trap>>,
    breakpoints: Vec<u64>,
}

impl Session {
    /// Opens a program on the board with this name, or without one on the board
    /// that it seems to be built for. The disk is for the board `virt`.
    pub fn open(name: &str, file: &[u8], board: &str, disk: Option<&[u8]>) -> Result<Self, String> {
        let board = match board {
            "" if disk.is_some() => "virt",
            "" => Program::load(name, file)?.board().name,
            board => board,
        };
        let source = Source {
            name: name.into(),
            file: file.into(),
            board: board.into(),
            rv64: false,
            memory: None,
            disk: disk.map(Into::into),
        };
        let (program, machine) = source.machine()?;
        Ok(Self::new(source, program, Execution::new(machine)))
    }

    /// Opens what [`save`](Self::save) returned, at the same position.
    pub fn open_saved(bytes: &[u8]) -> Result<Self, String> {
        let saved = Saved::from_bytes(bytes)?;
        let (program, run) = saved.open(LONGEST)?;
        let mut session = Self::new(saved.source, program, run);
        session.go(saved.position);
        Ok(session)
    }

    fn new(source: Source, program: Program, mut run: Execution<Machine>) -> Self {
        run.set_memory(SNAPSHOTS);
        Self {
            source,
            program,
            run,
            past: None,
            stop: None,
            breakpoints: vec![],
        }
    }

    /// The whole execution and the position shown.
    pub fn save(&self) -> Vec<u8> {
        Saved::new(self.source.clone(), &self.run, self.position()).to_bytes()
    }

    fn shown(&self) -> &Execution<Machine> {
        self.past.as_ref().unwrap_or(&self.run)
    }

    pub fn machine(&self) -> &Machine {
        self.shown().machine()
    }

    fn recording(&self) -> &Recording<Machine> {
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
            let at_breakpoint = |machine: &Machine| {
                machine.position() != from && breakpoints.contains(&machine.pc())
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

    /// Does something to what is shown, which thereby becomes the present: what
    /// had followed is forgotten, unless nothing came of it.
    fn change<E>(
        &mut self,
        change: impl FnOnce(&mut Execution<Machine>) -> Result<(), E>,
    ) -> Result<(), E> {
        match &self.past {
            None => change(&mut self.run)?,
            Some(past) => {
                let mut other = past.clone();
                other.forget_schedule();
                change(&mut other)?;
                self.run = other;
                self.past = None;
            }
        }
        self.stop = None;
        Ok(())
    }

    /// False if the machine has nothing that takes this input.
    pub fn send(&mut self, input: Input) -> bool {
        let send = |run: &mut Execution<Machine>| run.send(input).then_some(()).ok_or(());
        self.change(send).is_ok()
    }

    pub fn edit(&mut self, edit: Edit) -> Result<(), String> {
        self.change(|run| run.edit(edit))
    }

    /// Adds or removes a breakpoint.
    /// Memory at an address of the program, or nothing if not all of it is
    /// there.
    pub fn memory(&self, addr: u64, size: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; size];
        read(self.machine(), addr, &mut bytes).then_some(bytes)
    }

    /// Writes a word at an address of the program.
    pub fn set_word(&mut self, addr: u64, value: u32) -> Result<(), String> {
        let place = self.machine().translate(addr).unwrap_or(addr);
        let bytes = value.to_le_bytes().into();
        self.edit(Edit::Memory { addr: place, bytes })
    }

    pub fn toggle_breakpoint(&mut self, pc: u64) {
        match self.breakpoints.iter().position(|&b| b == pc) {
            Some(index) => {
                self.breakpoints.remove(index);
            }
            None => self.breakpoints.push(pc),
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
        let machine = self.machine();
        let registers = machine.registers().iter().map(|&value| hex(value));
        let pc = machine.pc();
        let display = machine.devices().find_map(|(_, device)| match device {
            Device::Display(display) => Some(display),
            _ => None,
        });
        Json::object()
            .text("name", &self.source.name)
            .text("board", &self.source.board)
            .raw("position", self.position())
            .raw("start", self.recording().start())
            .raw("end", self.recording().end())
            .raw("time", machine.time())
            .raw("bits", machine.bits())
            .hex("pc", pc)
            .maybe("place", self.program.symbols.label(pc).as_deref())
            .raw("registers", array(registers))
            .raw("printed", self.shown().recording().printed())
            .raw("frames", display.map_or(0, |d| d.frames))
            .hex("pixels", display.map_or(0, |d| d.pixels))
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

    /// Instructions around the next one: about `before` ahead of it, and
    /// `count` in all.
    pub fn listing(&self, before: u64, count: usize) -> String {
        let machine = self.machine();
        let pc = machine.pc();
        let mut addr = self.first_listed(pc, before);
        // What follows the code is not instructions.
        let end = self.program.symbols.code_at(pc).map_or(u64::MAX, |r| r.end);
        let mut lines = vec![];
        while lines.len() < count && addr < end {
            let Some((raw, len)) = self.instruction(addr) else {
                break;
            };
            let symbols = &self.program.symbols;
            let asm = disassemble(raw, addr, machine.xlen(), |to| symbols.label(to));
            let function = symbols.function_at(addr).filter(|f| f.addr == addr);
            lines.push(
                Json::object()
                    .hex("addr", addr)
                    .raw("bytes", format_args!("\"{raw:0width$x}\"", width = 2 * len))
                    .text("name", &asm.mnemonic)
                    .text("operands", &asm.operands)
                    .maybe("label", function.map(|f| &*f.name))
                    .raw("breakpoint", self.breakpoints.contains(&addr))
                    .end(),
            );
            addr += len as u64;
        }
        array(lines)
    }

    fn instruction(&self, addr: u64) -> Option<(u32, usize)> {
        instruction_in(self.machine(), addr)
    }

    /// An address from which decoding one instruction after the other arrives
    /// at `pc`. Instructions of two lengths cannot be read backwards.
    fn first_listed(&self, pc: u64, before: u64) -> u64 {
        let earliest = pc.saturating_sub(4 * before);
        if let Some(function) = self.program.symbols.function_at(pc)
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

    /// What gave a place its present value, and if one other place decided
    /// about that value, which. Memory is named by the program's address.
    pub fn last_write(&self, location: Location) -> String {
        let location = match location {
            Location::Memory { addr, size } => Location::Memory {
                addr: self.machine().translate(addr).unwrap_or(addr),
                size,
            },
            other => other,
        };
        let write = self.recording().last_write(location, self.position());
        let (kind, position) = match write {
            Some(WrittenBy::Step(position)) => ("step", position),
            Some(WrittenBy::Edit(position)) => ("edit", position),
            Some(WrittenBy::Initial | WrittenBy::Earlier) | None => {
                ("start", self.recording().start())
            }
        };
        let json = Json::object().text("kind", kind).raw("position", position);
        let step = matches!(write, Some(WrittenBy::Step(_)))
            .then(|| self.step_at(position))
            .flatten();
        let Some((step, inst)) = step else {
            return json.end();
        };
        let place = self.label(step.pc);
        let json = json.maybe("place", place.as_deref());
        let Some(inst) = inst else {
            return json.end();
        };
        let json = json.text("text", &self.text(&inst, step.pc));
        // The step may have made the machine write there, not the instruction.
        let writer = match location {
            Location::Memory { addr, size } => step.accesses.iter().rev().find(|a| {
                let apart = a.addr + u64::from(a.size) <= addr || addr + u64::from(size) <= a.addr;
                a.kind.writes() && !apart
            }),
            _ => None,
        };
        let writer = writer.map(|access| access.kind);
        let json = json.raw("device", writer == Some(AccessKind::Transfer));
        let source = match (location, inst.op) {
            (Location::Register(_), Op::Load { .. }) => {
                let load = step.accesses.iter().find(|a| a.kind == AccessKind::Load);
                load.map(|load| Json::object().hex("addr", load.virt).end())
            }
            (Location::Register(_), Op::Imm(..)) => register(inst.rs1),
            (Location::Memory { .. }, Op::Store { .. }) if writer == Some(AccessKind::Store) => {
                register(inst.rs2)
            }
            _ => None,
        };
        json.raw("source", source.unwrap_or("null".into())).end()
    }

    /// The last instruction up to here that raised an exception other than an
    /// environment call, and the register that held its address, if it was a
    /// load, store or jump. `null` if there is none.
    pub fn failure(&self) -> String {
        let found = if matches!(self.stop, Some(Stop::Fault(_))) {
            Some(self.position())
        } else {
            self.last_exception()
        };
        let Some(position) = found else {
            return "null".into();
        };
        let inst = self.recording().at(position).and_then(|machine| {
            let (raw, _) = instruction_in(&machine, machine.pc())?;
            Inst::decode(raw, machine.xlen())
        });
        let base = inst.and_then(|inst| match inst.op {
            Op::Load { .. } | Op::Store { .. } | Op::Jalr => register(inst.rs1),
            _ => None,
        });
        Json::object()
            .raw("position", position)
            .raw("source", base.unwrap_or("null".into()))
            .end()
    }

    /// The position of the last step that raised an exception.
    fn last_exception(&self) -> Option<u64> {
        let mut before = self.position() + 1;
        loop {
            // The state right after one is at the handler. Whether the handler
            // was entered by an exception, only the step itself tells.
            let entered = self.recording().rfind(before, |machine| {
                let handler = |vector| machine.control(vector).map(|v| v & !3);
                [MTVEC, STVEC].map(handler).contains(&Some(machine.pc()))
            })?;
            let position = entered.checked_sub(1)?;
            if let Some((step, _)) = self.step_at(position)
                && let Some(trap) = step.trap
                && !trap.interrupt
                && !ENVIRONMENT_CALLS.contains(&trap.cause)
            {
                return Some(position);
            }
            before = entered;
        }
    }

    /// What the step from a past position did, and its instruction.
    fn step_at(&self, position: u64) -> Option<(Step, Option<Inst>)> {
        let mut machine = self.recording().at(position)?;
        let step = Step::take(&mut machine).ok()?;
        let inst = step.inst.and_then(|i| Inst::decode(i.0, machine.xlen()));
        Some((step, inst))
    }

    fn text(&self, inst: &Inst, pc: u64) -> String {
        let label = |to| self.program.symbols.label(to);
        inst.disassemble(pc, self.machine().xlen(), label)
            .to_string()
    }

    /// The address that a text names: a symbol or a number in hexadecimal, or
    /// one plus an offset, as in `table+0x10`.
    pub fn find(&self, text: &str) -> Option<u64> {
        let number = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).ok();
        let place = |text: &str| match self.program.symbols.find(text) {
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
        self.program.symbols.label(addr)
    }
}

/// Reads what the program would see at an address. False if not all of it is
/// memory.
fn read(machine: &Machine, addr: u64, bytes: &mut [u8]) -> bool {
    const PAGE: u64 = 4096;
    let first = bytes.len().min((PAGE - addr % PAGE) as usize);
    let (now, rest) = bytes.split_at_mut(first);
    let found = machine
        .translate(addr)
        .is_some_and(|at| machine.read(at, now));
    found && (rest.is_empty() || read(machine, addr.wrapping_add(first as u64), rest))
}

/// The bytes of the instruction at an address, and how many there are.
fn instruction_in(machine: &Machine, addr: u64) -> Option<(u32, usize)> {
    let mut bytes = [0; 4];
    if !read(machine, addr, &mut bytes[..2]) {
        return None;
    }
    if bytes[0] & 3 != 3 {
        return Some((u32::from_le_bytes(bytes), 2));
    }
    let whole = read(machine, addr, &mut bytes);
    whole.then_some((u32::from_le_bytes(bytes), 4))
}

/// A register as the source of a value. `zero` is none.
fn register(index: u8) -> Option<String> {
    (index != 0).then(|| Json::object().raw("register", index).end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &[u8] = include_bytes!("../../../web/programs/system-nemu.elf");
    const FOREVER: u64 = u64::MAX;

    fn type_line(session: &mut Session, line: &str) {
        for byte in line.bytes().chain(*b"\r") {
            assert!(session.send(Input::Serial(byte)));
        }
    }

    fn output(session: &Session) -> String {
        String::from_utf8_lossy(session.output(0)).into_owned()
    }

    #[test]
    fn the_panic_is_traced_back_to_the_write_that_caused_it() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None).unwrap();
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
        let failure = session.failure();
        let number = |json: &str, name: &str| {
            let (_, rest) = json.split_once(&format!("\"{name}\":")).unwrap();
            let digits = rest.split([',', '}']).next().unwrap();
            digits.parse::<u64>().unwrap()
        };
        session.go(number(&failure, "position"));
        let base = Location::Register(number(&failure, "register") as u8);
        assert!(session.last_write(base).contains(&format!("{next:x}")));
    }

    #[test]
    fn the_past_repeats_until_something_else_arrives() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None).unwrap();
        session.advance(1 << 20, 200_000);
        let before = session.position();
        type_line(&mut session, "echo one");
        session.advance(1 << 20, 2_000_000);
        let (end, first) = (session.position(), output(&session));
        assert!(first.contains("one"));

        session.go(before);
        assert!(!output(&session).contains("one"));
        session.advance(end - before, FOREVER);
        assert_eq!((session.position(), output(&session)), (end, first));

        session.go(before);
        type_line(&mut session, "echo two");
        session.advance(1 << 20, 2_000_000);
        assert!(output(&session).contains("two") && !output(&session).contains("one"));
    }

    #[test]
    fn what_cannot_happen_leaves_the_future_as_it_is() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None).unwrap();
        session.advance(1 << 20, 200_000);
        let end = session.position();
        session.go(10);
        assert!(session.edit(Edit::Register(40, 0)).is_err());
        session.go(end);
        assert_eq!(session.position(), end);
    }

    #[test]
    fn a_breakpoint_stops_a_run_once() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None).unwrap();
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
        let mut session = Session::open("mapped", &file, "virt", None).unwrap();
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
            let csr = rvbranch::riscv::csr_number(name).unwrap();
            session.edit(Edit::Control(csr, value)).unwrap();
        }
        session.edit(Edit::Register(2, 0)).unwrap();
        session.advance(2, u64::MAX);
        assert_eq!(session.machine().pc(), 8);
        assert!(
            session.listing(1, 2).contains("ld"),
            "{}",
            session.listing(1, 2)
        );
        assert_eq!(session.memory(4, 4), Some(file[4..8].to_vec()));
        assert_eq!(session.memory(0x4000_0000, 1), None);
        // What was read is followed by the address that the program used.
        let read = session.last_write(Location::Register(10));
        assert!(read.contains("\"addr\":\"4\""), "{read}");
        session.set_word(0x100, 7).unwrap();
        assert_eq!(session.memory(0x100, 4), Some(vec![7, 0, 0, 0]));
        let place = Location::Memory {
            addr: 0x100,
            size: 4,
        };
        assert!(session.last_write(place).contains("edit"));
    }

    #[test]
    fn a_saved_session_opens_where_it_was() {
        let mut session = Session::open("system-nemu.elf", SYSTEM, "nemu", None).unwrap();
        session.advance(1 << 20, 200_000);
        type_line(&mut session, "ps");
        session.advance(1 << 20, 1_000_000);
        session.go(session.position() / 2);
        let opened = Session::open_saved(&session.save()).unwrap();
        assert_eq!(opened.state(), session.state());
        assert!(Session::open_saved(b"RVBRANCH").is_err());
    }
}
