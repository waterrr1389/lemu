//! Executes random programs on the AArch64 machine and on QEMU, and compares the
//! two after every step.
//!
//! Where the two differ for a reason that is known, neither executes the
//! instruction, and both go on behind it. [`Difference`] has the reasons.
//!
//! The module `steps` has what random programs show without another machine.
//!
//! `LEMU_ROUNDS` sets how many programs run on each model, `LEMU_SEED` which.
//! Older versions of QEMU differ where 11.1 does not; `../lockstep/build-qemu.sh`
//! builds that one.

#![cfg(unix)]

#[path = "../lockstep/gdb.rs"]
mod gdb;
mod program;
mod qemu;
#[path = "../lockstep/random.rs"]
mod random;
mod steps;

use lemu::{
    Access, AccessKind, Computer, Observer, Stop, Trap,
    aarch64::{
        Config, Machine, disassemble,
        inst::{Inst, Op, TABLE},
    },
};
use program::{BASE, CODE, CODE_SIZE, Control, Program, SIZE, WORDS_OF_SETUP, control};
use qemu::{Qemu, Registers};
use random::Random;
use std::ops::Range;

/// How many steps of a program are compared.
const STEPS: usize = 300;

/// The model of QEMU's processor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// Armv8.0 without LSE.
    A57,
    /// Armv8.2 with it. Programs have nothing of what else it has.
    A76,
}

impl Model {
    fn name(self) -> &'static str {
        match self {
            Self::A57 => "cortex-a57",
            Self::A76 => "cortex-a76",
        }
    }
}

/// What the step did, as our machine reports it.
#[derive(Default, Debug)]
struct Last {
    inst: Option<u32>,
    trap: Option<Trap>,
    stored: Vec<Range<u64>>,
    /// The system register that it wrote first, and the value.
    control: Option<(u16, u64)>,
}

impl Observer<Machine> for Last {
    fn fetch(&mut self, _: u64, raw: u32, _: u8) {
        self.inst = Some(raw);
    }
    fn access(&mut self, access: Access) {
        if access.kind == AccessKind::Store {
            let end = access.addr + u64::from(access.size);
            self.stored.push(access.addr..end);
        }
    }
    fn control(&mut self, index: u16, value: u64) {
        self.control.get_or_insert((index, value));
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.trap = Some(trap);
    }
}

/// Classes of exceptions, from `ESR_EL1`.
fn class(trap: Trap) -> u64 {
    trap.cause >> 26
}

/// Why QEMU does something else than our machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Difference {
    /// QEMU does not check the alignment of the stack pointer. The manual requires
    /// it for loads and stores: `CheckSPAlignment`.
    StackAlignment,
    /// QEMU lets `DC ZVA` write to Device memory. "If the memory region being
    /// zeroed is any type of Device memory, this instruction generates an
    /// Alignment fault": DDI 0601, `DC ZVA`, and `AArch64.S1HasAlignmentFault`.
    ZeroDevice,
    /// QEMU does nothing for maintenance by address. The manual translates the
    /// address, which can fail: `AArch64.DC` and `AArch64.IC`.
    MaintenanceAddress,
    /// QEMU has other devices and more memory there. The machine here has only
    /// RAM.
    OtherBoard,
    /// The size of a physical address is IMPLEMENTATION DEFINED: 40 bits here, 44
    /// in a Cortex-A57.
    PhysicalSize,
    /// An address that is too long and not aligned either. Without `SCTLR_EL1.A`
    /// only the kind of the memory requires alignment, which comes after the size
    /// of the address: `AArch64.S1DisabledOutput`. QEMU has it the other way
    /// round.
    FaultOrder,
    /// QEMU lets an exclusive store succeed if memory has the value that was
    /// loaded, whatever the size, and here a mark counts, which an exception
    /// clears. A store of the processor itself between the two, and another size,
    /// leave open what happens: DDI 0487, "Load-Exclusive and Store-Exclusive
    /// instruction usage restrictions". Without a mark QEMU does not look at the
    /// address. Whether it causes an exception before the mark is checked is
    /// IMPLEMENTATION DEFINED: `AArch64.ExclusiveMonitorsPass`.
    Exclusive,
    /// QEMU exchanges op1 and op2 in the syndrome of `MSR` with an immediate, which
    /// EL0 may not execute. They are where all system instructions have them:
    /// `AArch64.SystemAccessTrapSyndrome`.
    StateSyndrome,
    /// QEMU keeps bits of a system register that are reserved. The fields that DDI
    /// 0601 describes as RES0 or RES1 for this machine's features cannot change
    /// here.
    ReservedBits,
    /// QEMU returns to EL0 in AArch32, which does not exist here, so that the return
    /// is illegal: `ELFromSPSR`.
    AArch32,
    /// No handler could run at this address, or none that both have. Our machine
    /// stops at the next exception, QEMU goes on for ever.
    Vectors,
}

/// What an exclusive load has marked, as far as QEMU is concerned.
#[derive(Clone, Copy)]
struct Marked {
    addr: u64,
    size: usize,
    value: [u8; 16],
}

fn memory_at(machine: &Machine, addr: u64, size: usize) -> [u8; 16] {
    let mut bytes = [0; 16];
    machine.read(addr, &mut bytes[..size]);
    bytes
}

/// Bytes of which an access has to have an aligned address.
fn width(op: Op) -> u64 {
    match op {
        Op::Load { size, .. }
        | Op::Store { size, .. }
        | Op::LoadPair { size, .. }
        | Op::StorePair { size, .. } => size.into(),
        _ => 1,
    }
}

/// Bytes that an exclusive access transfers together.
fn exclusive_size(size: u8, pair: bool) -> usize {
    usize::from(size) << u8::from(pair)
}

/// A machine at the first instruction of a random program that is random itself.
/// Also the memory it began with, and the registers it has got since.
fn begin(model: Model, random: &mut Random) -> (Machine, Program) {
    let program = Program::new(model, random);
    let mut machine = Machine::new(Config {
        ram: vec![(BASE, SIZE as u64)],
        ..Config::default()
    })
    .unwrap();
    assert!(machine.write(BASE, &program.image));
    for _ in 0..WORDS_OF_SETUP {
        machine.step().expect("the start of the program works");
    }
    // Without these the start would be longer.
    for (index, &value) in (0..).zip(&program.general) {
        machine.set_register(index, value);
    }
    (machine, program)
}

/// One program on both machines.
struct Round<'a> {
    model: Model,
    random: Random,
    machine: Machine,
    qemu: &'a mut Qemu,
    marked: Option<Marked>,
    history: Vec<String>,
    /// How often each row of the table completed.
    completed: Vec<usize>,
    skipped: usize,
}

impl<'a> Round<'a> {
    fn new(model: Model, qemu: &'a mut Qemu, seed: u64) -> Self {
        let mut random = Random(seed);
        let (machine, Program { image, general }) = begin(model, &mut random);
        qemu.restart(BASE);
        qemu.write(BASE, &image);
        for _ in 0..WORDS_OF_SETUP {
            qemu.step(0);
        }
        qemu.set_general(&general);
        Self {
            model,
            random,
            machine,
            qemu,
            marked: None,
            history: vec![],
            completed: vec![0; TABLE.len()],
            skipped: 0,
        }
    }

    /// Why the step that our machine has just made is not the one that QEMU is
    /// going to make. `before` is the machine before it.
    fn difference(&self, before: &Machine, last: &Last, stop: Stop<()>) -> Option<Difference> {
        let inst = last.inst.and_then(Inst::decode);
        if stop != Stop::Limit {
            return Some(Difference::Vectors);
        }
        if let Some(trap) = last.trap {
            let (class, status, addr) = (class(trap), trap.cause & 0x3f, trap.value);
            let zeroes = |inst: Inst| inst.op == Op::System && inst.imm as u16 == program::DC_ZVA;
            let data = matches!(class, 0x24 | 0x25);
            let exclusive = |inst: Inst| matches!(inst.op, Op::StoreExclusive { .. });
            return match class {
                0x24 | 0x25 if inst.is_some_and(exclusive) => Some(Difference::Exclusive),
                0x18 if inst.is_some_and(|inst| inst.op == Op::SetState) => {
                    Some(Difference::StateSyndrome)
                }
                0x26 => Some(Difference::StackAlignment),
                0x24 | 0x25 if inst.is_some_and(zeroes) => Some(Difference::ZeroDevice),
                _ if data && trap.cause >> 8 & 1 == 1 => Some(Difference::MaintenanceAddress),
                0x24 | 0x25 if status == 0 && inst.is_some_and(|i| addr % width(i.op) != 0) => {
                    Some(Difference::FaultOrder)
                }
                0x20 | 0x21 | 0x24 | 0x25 => {
                    let tail = addr >> 40 != 0 && addr >> 44 == 0;
                    if status == 0 && tail && self.model == Model::A57 {
                        return Some(Difference::PhysicalSize);
                    }
                    // Between the 128 MiB of RAM and the high devices is nothing.
                    let absent = 0x4800_0000..0x40_0000_0000;
                    (status == 0x10 && !absent.contains(&addr)).then_some(Difference::OtherBoard)
                }
                _ => None,
            };
        }
        let inst = inst?;
        match inst.op {
            Op::WriteControl => {
                let (number, value) = last.control?;
                match control(number)? {
                    Control { valid, .. } if !valid(value) => Some(match number {
                        program::SPSR if value >> 4 & 1 == 1 => Difference::AArch32,
                        program::VBAR => Difference::Vectors,
                        _ => Difference::ReservedBits,
                    }),
                    _ => None,
                }
            }
            Op::StoreExclusive { size, pair, .. } => {
                let addr = before.register(inst.rn);
                let size = exclusive_size(size, pair);
                let theirs = self.marked.is_some_and(|marked| {
                    marked.addr == addr && marked.value == memory_at(before, addr, marked.size)
                });
                // QEMU has this address where there is no mark.
                let theirs = theirs || addr == u64::MAX;
                let ours = !last.stored.is_empty();
                // How much of the marked bytes QEMU compares then is its own affair.
                let other = self
                    .marked
                    .is_some_and(|marked| marked.addr == addr && marked.size != size);
                (theirs != ours || other).then_some(Difference::Exclusive)
            }
            _ => None,
        }
    }

    /// Both go on somewhere without a step.
    fn go_on_at(&mut self, pc: u64) {
        self.machine.set_pc(pc);
        self.qemu.set_pc(pc);
    }

    /// The instruction that is next, if both can execute it.
    fn upcoming(&self) -> Option<u32> {
        let mut word = [0; 4];
        // What cannot be fetched is an exception, which is comparable.
        if !self.machine.read(self.machine.pc(), &mut word) || !self.machine.pc().is_multiple_of(4)
        {
            return Some(0);
        }
        let raw = u32::from_le_bytes(word);
        program::is_comparable(self.model, raw).then_some(raw)
    }

    /// One step of both.
    fn step(&mut self) -> Result<(), String> {
        let pc = self.machine.pc();
        let in_program = (BASE..BASE + SIZE as u64).contains(&pc);
        if in_program && !(BASE + CODE..BASE + CODE + CODE_SIZE).contains(&pc) {
            // Data makes a program that is mostly not comparable.
            let pc = program::some_code(&mut self.random);
            self.go_on_at(pc);
            return Ok(());
        }
        if self.upcoming().is_none() {
            self.skipped += 1;
            self.go_on_at(pc + 4);
            return Ok(());
        }
        let before = self.machine.clone();
        let mut last = Last::default();
        let stop = match self.machine.run_with(1, &mut last) {
            Stop::Fault(_) => Stop::Fault(()),
            _ => Stop::Limit,
        };
        let text = last.inst.map(|raw| disassemble(raw, pc, |_| None));
        self.history.push(format!(
            "EL{} {pc:#x}: {:32} {:x?}",
            before.exception_level(),
            text.as_deref().unwrap_or("-"),
            last.trap.map(|trap| (trap.cause, trap.value))
        ));
        if let Some(difference) = self.difference(&before, &last, stop) {
            self.history
                .push(format!("    not executed: {difference:?}"));
            self.machine = before;
            self.skipped += 1;
            // Behind a place without code is none either.
            let next = if last.inst.is_some() {
                pc + 4
            } else {
                program::some_code(&mut self.random)
            };
            self.go_on_at(next);
            return Ok(());
        }
        self.qemu.step(0);
        let mut different = vec![];
        let inst = last
            .inst
            .and_then(Inst::decode)
            .filter(|_| last.trap.is_none());
        self.note(&before, inst);
        let theirs = self.agree(last.trap.is_some(), inst, &mut different);
        self.compare_registers(theirs, &mut different);
        if last.trap.is_some() {
            for name in ["esr_el1", "elr_el1", "spsr_el1", "far_el1"] {
                self.compare_control(name, &mut different);
            }
        }
        for stored in last.stored {
            self.compare_memory(stored, &mut different);
        }
        self.outcome(different)
    }

    /// Follows what QEMU remembers of exclusive loads, and counts instructions.
    fn note(&mut self, before: &Machine, inst: Option<Inst>) {
        let Some(inst) = inst else { return };
        let row = TABLE
            .iter()
            .position(|row| std::ptr::eq(row, inst.encoding()));
        self.completed[row.expect("it is a row of the table")] += 1;
        match inst.op {
            Op::LoadExclusive { size, pair, .. } => {
                let addr = before.register(inst.rn);
                let size = exclusive_size(size, pair);
                self.marked = Some(Marked {
                    addr,
                    size,
                    value: memory_at(before, addr, size),
                });
            }
            Op::StoreExclusive { .. } | Op::ClearExclusive | Op::ExceptionReturn => {
                self.marked = None;
            }
            _ => {}
        }
    }

    /// QEMU's registers, after it got from us what may differ.
    ///
    /// QEMU clears the flags when an exception is taken. The manual keeps them:
    /// `AArch64.TakeException` changes other parts of PSTATE only. If a system
    /// register was read that has bits which depend on the model, only the others
    /// have to agree.
    fn agree(
        &mut self,
        trapped: bool,
        inst: Option<Inst>,
        different: &mut Vec<String>,
    ) -> Registers {
        let mut theirs = self.qemu.registers();
        if trapped && theirs.pstate >> 28 == 0 {
            theirs.pstate |= self.machine.control(program::NZCV).unwrap();
            self.qemu.set_pstate(theirs.pstate);
        }
        let Some(inst) = inst.filter(|inst| inst.op == Op::ReadControl && inst.rd != 31) else {
            return theirs;
        };
        let index = usize::from(inst.rd);
        let (ours, value) = (self.machine.register(inst.rd), theirs.general[index]);
        let comparable = control(inst.imm as u16).map_or(u64::MAX, |control| control.comparable);
        if (ours ^ value) & comparable != 0 {
            let number = inst.imm;
            different.push(format!("[{number:#x}]: {ours:#x}, QEMU {value:#x}"));
        } else if ours != value {
            self.qemu.set_register(index, ours);
            theirs.general[index] = ours;
        }
        theirs
    }

    fn compare_registers(&self, theirs: Registers, different: &mut Vec<String>) {
        for (i, theirs) in (0..).zip(theirs.general) {
            let ours = self.machine.register(i);
            if ours != theirs {
                let name = self.machine.isa().registers[usize::from(i)];
                different.push(format!("{name}: {ours:#x}, QEMU {theirs:#x}"));
            }
        }
        if self.machine.pc() != theirs.pc {
            let ours = self.machine.pc();
            different.push(format!("pc: {ours:#x}, QEMU {:#x}", theirs.pc));
        }
        let part = |number| self.machine.control(number).expect("it exists");
        let ours = part(program::NZCV)
            | part(program::DAIF)
            | part(program::CURRENT_EL)
            | part(program::SPSEL)
            | part(program::IL) << 20;
        // The others belong to features that programs do not use.
        let theirs = theirs.pstate & 0xf010_03df;
        if ours != theirs {
            different.push(format!("pstate: {ours:#x}, QEMU {theirs:#x}"));
        }
    }

    fn compare_control(&mut self, name: &str, different: &mut Vec<String>) {
        let controls = self.machine.controls();
        let (number, _) = controls.iter().find(|control| control.1 == name).unwrap();
        let comparable = control(*number).map_or(u64::MAX, |control| control.comparable);
        let ours = self.machine.control(*number).unwrap() & comparable;
        let Some(theirs) = self.qemu.control(name) else {
            return;
        };
        let theirs = theirs & comparable;
        if ours != theirs {
            different.push(format!("{name}: {ours:#x}, QEMU {theirs:#x}"));
        }
    }

    /// The first bytes that differ.
    fn compare_memory(&mut self, range: Range<u64>, different: &mut Vec<String>) {
        let mut ours = vec![0; (range.end - range.start) as usize];
        assert!(self.machine.read(range.start, &mut ours));
        let theirs = self.qemu.read(range.start, ours.len());
        let bytes = range.zip(ours.into_iter().zip(theirs));
        let found = bytes.filter(|(_, (ours, theirs))| ours != theirs).take(8);
        different.extend(
            found.map(|(addr, (ours, theirs))| format!("[{addr:#x}]: {ours:#x}, QEMU {theirs:#x}")),
        );
    }

    fn outcome(&self, different: Vec<String>) -> Result<(), String> {
        if different.is_empty() {
            return Ok(());
        }
        let recent = self.history.len().saturating_sub(12);
        Err(format!(
            "{}\n  sctlr_el1 {:#x}\n  {}",
            self.history[recent..].join("\n  "),
            self.machine.control(program::SCTLR).unwrap(),
            different.join("\n  ")
        ))
    }

    /// Runs to the end, and tells whether that was reached.
    fn run(&mut self) -> Result<bool, String> {
        let start = self.machine.position();
        let steps = |machine: &Machine| (machine.position() - start) as usize;
        while steps(&self.machine) < STEPS && self.skipped < STEPS {
            self.step()?;
        }
        let mut different = vec![];
        let part = |number| self.machine.control(number).unwrap();
        // QEMU shows an old value for the stack pointer in use, which is compared as
        // `sp`.
        let used = match part(program::CURRENT_EL) | part(program::SPSEL) {
            0b101 => "sp_el1",
            _ => "sp_el0",
        };
        for (_, name) in self.machine.controls() {
            // `il` has no register in QEMU, and is compared with PSTATE.
            if name != "il" && name != used {
                self.compare_control(&name, &mut different);
            }
        }
        self.compare_memory(BASE..BASE + SIZE as u64, &mut different);
        self.outcome(different)?;
        Ok(steps(&self.machine) == STEPS)
    }
}

/// What came of several rounds.
struct Summary {
    completed: Vec<usize>,
    finished: usize,
    skipped: usize,
    failures: Vec<String>,
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// Runs the programs with these seeds, several at a time.
fn compare(model: Model, seeds: Range<u64>) -> Summary {
    const WORKERS: u64 = 4;
    let mut all = Summary {
        completed: vec![0; TABLE.len()],
        finished: 0,
        skipped: 0,
        failures: vec![],
    };
    let parts: Vec<Vec<_>> = std::thread::scope(|scope| {
        let work = |worker| {
            let seeds = seeds.clone().filter(move |seed| seed % WORKERS == worker);
            scope.spawn(move || {
                let mut qemu = Qemu::start(model.name());
                let run = |seed| {
                    let mut round = Round::new(model, &mut qemu, seed);
                    let result = round.run();
                    let result = result
                        .map_err(|text| format!("{} with seed {seed}:\n  {text}", model.name()));
                    (result, round.completed, round.skipped)
                };
                seeds.map(run).collect()
            })
        };
        let workers: Vec<_> = (0..WORKERS).map(work).collect();
        let join = |worker: std::thread::ScopedJoinHandle<_>| worker.join().unwrap();
        workers.into_iter().map(join).collect()
    });
    for (result, completed, skipped) in parts.into_iter().flatten() {
        for (sum, count) in all.completed.iter_mut().zip(completed) {
            *sum += count;
        }
        all.skipped += skipped;
        match result {
            Ok(finished) => all.finished += usize::from(finished),
            Err(failure) => all.failures.push(failure),
        }
    }
    all
}

/// Rows that need not complete, and why.
fn may_be_rare(op: Op) -> bool {
    match op {
        // These end with an exception, whatever happens.
        Op::Exception(_) => true,
        // No operation with a result exists without optional features.
        Op::SystemResult => true,
        _ => false,
    }
}

#[test]
#[ignore = "needs qemu-system-aarch64"]
fn random_programs() {
    let first = number("LEMU_SEED").unwrap_or(1);
    let rounds = number("LEMU_ROUNDS").unwrap_or(1000);
    let seeds = first..first + rounds;
    let mut completed = vec![0; TABLE.len()];
    let mut failures = vec![];
    for model in [Model::A57, Model::A76] {
        let summary = compare(model, seeds.clone());
        println!(
            "{}: {} of {rounds} programs reached their end, {} instructions were not compared",
            model.name(),
            summary.finished,
            summary.skipped
        );
        for (sum, count) in completed.iter_mut().zip(&summary.completed) {
            *sum += count;
        }
        assert!(
            !summary.failures.is_empty() || summary.finished as u64 * 10 >= rounds * 9,
            "too many programs ended early"
        );
        failures.extend(summary.failures);
    }
    let shown = failures.iter().take(6).cloned().collect::<Vec<_>>();
    assert!(
        failures.is_empty(),
        "{} programs differ\n{}",
        failures.len(),
        shown.join("\n")
    );
    let rare = TABLE.iter().zip(completed).filter(|(row, count)| {
        // With fewer rounds, chance decides.
        rounds >= 1000 && *count < 50 && !may_be_rare(row.op)
    });
    let rare: Vec<_> = rare
        .map(|(row, count)| format!("{} {:#010x}: {count}", row.name, row.bits))
        .collect();
    assert!(rare.is_empty(), "seldom completed:\n{}", rare.join("\n"));
}
