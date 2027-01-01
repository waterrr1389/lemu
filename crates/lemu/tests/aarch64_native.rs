//! Executes random programs of EL0 on the AArch64 machine and on the processor of an
//! arm64 Linux, and compares the two after every step. The processor is the judge that
//! QEMU cannot be: `aarch64_lockstep` compares two programs that people wrote from the
//! same manual.
//!
//! Linux is between the processor and the program, and the processor may be newer than
//! Armv8.0. What follows from that are rules: [`may_ever_run`] and [`may_run`] choose the
//! instructions of a program, and [`Rule`] has the reasons for which only our machine
//! looks at one of them. Both then go on behind it.
//!
//! The rules are tested on every computer. The comparison needs an arm64 Linux with
//! pages of 4 KiB, and `aarch64-native/stepper.c`. From the root of the repository:
//!
//! ```sh
//! mkdir -p target
//! cc -O1 -o target/stepper crates/lemu/tests/aarch64-native/stepper.c
//! LEMU_STEPPER=target/stepper cargo test --release --test aarch64_native --locked -- --ignored --nocapture
//! ```
//!
//! `LEMU_ROUNDS` sets how many programs run, `LEMU_SEED` which.

// What a comparison has to have seen of numbers is more in the one with QEMU.
#[allow(dead_code)]
#[path = "aarch64_lockstep/numbers.rs"]
mod numbers;
// The generator has parts for exceptions, page tables and QEMU, which have no use here.
#[allow(dead_code)]
#[path = "aarch64_lockstep/program.rs"]
mod program;
#[path = "lockstep/random.rs"]
mod random;
#[allow(dead_code)]
#[path = "aarch64_lockstep/space.rs"]
mod space;

use lemu::{
    Access, AccessKind, Computer, Observer, Stop, Trap,
    aarch64::{
        Config, Exception, Machine, disassemble,
        inst::{Inst, Op, TABLE},
    },
};
// The generator expects `Model` and `control` here, as in the comparison with QEMU.
use numbers::Happened;
use program::{
    BASE, CODE, CODE_SIZE, DATA, DATA_SIZE, FPCR, FPCR_BITS, FPSR, FPSR_BITS, Model, SIZE, TABLES,
    Vectors, control, is_unpredictable, random_data, random_instruction,
};
use random::Random;
use space::Space;
use std::{collections::BTreeMap, fmt, ops::Range};

/// How many instructions of a program are attempted.
const STEPS: usize = 450;
const PAGE: u64 = 0x1000;
const CODE_AT: u64 = BASE + CODE;
const DATA_AT: u64 = BASE + DATA;
/// Behind the data is nothing.
const END: u64 = DATA_AT + DATA_SIZE;

const NOP: u32 = 0xd503_201f;
/// `CLREX`, `DSB`, `DMB` and `ISB`, whose CRm is 15.
const BARRIERS: [u32; 4] = [0xd503_3f5f, 0xd503_3f9f, 0xd503_3fbf, 0xd503_3fdf];
/// `MSR` of `NZCV`, `FPCR`, `FPSR` and `TPIDR_EL0`, each from `x0`.
const WRITES: [u32; 4] = [0xd51b_4200, 0xd51b_4400, 0xd51b_4420, 0xd51b_d040];
/// What makes `MRS` of `MSR`.
const READS: u32 = 1 << 21;

/// What the processor has besides Armv8.0, as far as it matters here.
#[derive(Clone, Copy)]
struct Features {
    atomics: bool,
    crc32: bool,
}

/// Whether a word is none of those that must never reach the processor. Our decoder has
/// no part in this, so that a mistake there cannot call Linux with random arguments.
fn may_ever_run(raw: u32) -> bool {
    match raw >> 24 {
        // SVC, HVC, SMC, BRK, HLT and DCPS: calls of a system or a debugger.
        0xd4 => false,
        // System instructions. Linux emulates identification registers and traps or
        // emulates some maintenance; counters and the geometry of caches differ. Hints
        // other than NOP wait, or sign pointers on a processor that can. Barriers with
        // other operands, and other parts of PSTATE, got their meaning later.
        0xd5 => {
            let moved = raw & !READS & !31;
            raw == NOP || BARRIERS.contains(&raw) || WRITES.contains(&moved)
        }
        _ => true,
    }
}

/// Whether both have to do the same with an instruction.
fn may_run(machine: &Machine, features: Features, raw: u32) -> bool {
    // A word that is UNDEFINED in Armv8.0 may be an instruction of a later version. Arm's
    // data and QEMU judge these.
    let Some(inst) = Inst::decode(raw) else {
        return false;
    };
    let is_known = match inst.op {
        // UNDEFINED at EL0.
        Op::ExceptionReturn => false,
        // UNDEFINED without the register.
        Op::ReadControl | Op::WriteControl => machine.control(inst.imm as u16).is_some(),
        // Every step is a return from an exception, which clears the mark.
        Op::LoadExclusive { .. } | Op::StoreExclusive { .. } => false,
        // The test runs on every Armv8 processor.
        Op::Atomic { .. } | Op::CompareSwap { .. } => features.atomics,
        Op::Crc32 { .. } => features.crc32,
        _ => true,
    };
    // Each processor chooses what it does with these.
    is_known && !is_unpredictable(raw, &inst)
}

/// One of the few system instructions that may run. Random words are seldom one.
fn system_instruction(random: &mut Random) -> u32 {
    let register = random.below(32) as u32;
    match random.below(7) {
        0 => NOP,
        1..=4 => random.pick(&BARRIERS),
        5 => random.pick(&WRITES) | READS | register,
        _ => random.pick(&WRITES) | register,
    }
}

fn some_instruction(machine: &Machine, features: Features, random: &mut Random) -> u32 {
    loop {
        let raw = match random.one_in(40) {
            true => system_instruction(random),
            false => random_instruction(Model::A76, random),
        };
        if may_ever_run(raw) && may_run(machine, features, raw) {
            return raw;
        }
    }
}

// Rights of EL0 in an entry for a page.
const EXECUTE: u64 = 0b11 << 6;
const WRITE: u64 = 1 << 54 | 0b01 << 6;

/// Maps a page of the program to itself. There is one table for each level.
fn map(machine: &mut Machine, addr: u64, rights: u64) {
    const ACCESSED: u64 = 1 << 10;
    let table = |level: u64| BASE + TABLES + level * PAGE;
    let mut put = |level: u64, value: u64| {
        let at = table(level) + 8 * (addr >> (39 - 9 * level) & 511);
        assert!(machine.write(at, &value.to_le_bytes()));
    };
    for level in 0..3 {
        put(level, table(level + 1) | 0b11);
    }
    put(3, addr | rights | ACCESSED | 0b11);
}

/// A machine with the memory of a program, which is empty, and at EL0 as Linux has it.
/// No handler can run, so an exception stops it, unchanged.
fn empty_machine() -> Machine {
    let mut machine = Machine::new(Config {
        ram: vec![(BASE, SIZE as u64)],
        ..Config::default()
    })
    .unwrap();
    for (start, size, rights) in [(CODE_AT, CODE_SIZE, EXECUTE), (DATA_AT, DATA_SIZE, WRITE)] {
        for page in (0..size).step_by(PAGE as usize) {
            map(&mut machine, start + page, rights);
        }
    }
    // Addresses of 48 bits in the lower half, whose top byte does not count, and nothing
    // in the upper one: TBI0, IPS, TG1, EPD1, T1SZ, T0SZ.
    let sizes = 1 << 37 | 2 << 32 | 0b10 << 30 | 1 << 23 | 16 << 16 | 16;
    // SA0, C and M, and not A.
    let system = 1 << 4 | 1 << 2 | 1;
    // FPEN: Linux lets every program use floating point and vectors.
    let vectors = 0b11 << 20;
    for (number, value) in [
        (program::TTBR0, BASE + TABLES),
        (program::TCR, sizes),
        (program::MAIR, 0xff),
        (program::VBAR, 0),
        (program::SCTLR, system),
        (program::CPACR, vectors),
        (program::CURRENT_EL, 0),
    ] {
        assert!(machine.set_control(number, value));
    }
    machine
}

/// A place in memory that a program is not supposed to use like this.
fn elsewhere(random: &mut Random) -> u64 {
    match random.below(4) {
        0 => BASE + random.below(CODE),
        1 => CODE_AT + random.below(CODE_SIZE),
        2 => END + 16 - random.below(32),
        _ => random.value(),
    }
}

/// What a register has at the start. The generator takes some for addresses.
fn first_value(random: &mut Random, index: u8) -> u64 {
    let space = Space::physical();
    match index {
        19..=22 => match random.below(16) {
            0 => elsewhere(random),
            1 => space.odd_data(random),
            _ => {
                let addr = space.some_data(random);
                space.tagged(random, addr)
            }
        },
        23 | 24 => (16 * random.below(32)).wrapping_sub(256),
        25 | 26 | 30 => match random.below(12) {
            0 => space.some_code(random) | 2,
            1 => space.some_data(random),
            2 => elsewhere(random),
            _ => {
                let addr = space.some_code(random);
                space.tagged(random, addr)
            }
        },
        31 => {
            let is_aligned = !random.one_in(16);
            space.some_data(random) + if is_aligned { 0 } else { 1 + random.below(15) }
        }
        _ => match random.below(8) {
            0 => space.some_data(random),
            1 => space.some_code(random),
            _ => random.value(),
        },
    }
}

/// Our machine at the start of a random program.
fn some_program(random: &mut Random, features: Features) -> Machine {
    let mut machine = empty_machine();
    // The register belongs to the C library of the process until the program writes it:
    // `msr tpidr_el0, x0`.
    let mut code = vec![WRITES[3]];
    code.resize_with(CODE_SIZE as usize / 4, || {
        some_instruction(&machine, features, random)
    });
    for (at, raw) in (CODE_AT..).step_by(4).zip(code) {
        assert!(machine.write(at, &raw.to_le_bytes()));
    }
    for at in (DATA_AT..END).step_by(8) {
        assert!(machine.write(at, &random_data(random).to_le_bytes()));
    }
    for index in 0..32 {
        machine.set_register(index, first_value(random, index));
    }
    Vectors::random(random).give_to(&mut machine);
    machine.set_control(program::NZCV, random.next() & 0xf << 28);
    machine.set_pc(CODE_AT);
    machine
}

/// Why the processor does not execute an instruction that our machine has refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Rule {
    /// `LDAR`, `STLR` or an atomic instruction at an address that is not aligned.
    /// FEAT_LSE2 allows some of them.
    Alignment,
    /// The process has something else at this address, such as its C library or stack,
    /// which the program would read, change or execute.
    OtherMemory,
    /// A store that begins in memory and ends where there is none. What the first part
    /// has afterwards is open, as for `Difference::HalfStored` of `aarch64_lockstep`.
    HalfStored,
}

const RULES: [Rule; 3] = [Rule::Alignment, Rule::OtherMemory, Rule::HalfStored];

/// What an exception is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Fetch,
    Load,
    Store,
    ProgramCounter,
    StackPointer,
}

/// What the step did, as our machine reports it.
#[derive(Default)]
struct Last {
    raw: Option<u32>,
    stored: Vec<Range<u64>>,
}

impl Observer<Machine> for Last {
    fn fetch(&mut self, _: u64, raw: u32, _: u8) {
        self.raw = Some(raw);
    }
    fn access(&mut self, access: Access) {
        if access.kind == AccessKind::Store {
            // The program used the same address, perhaps with another top byte.
            let end = access.addr + u64::from(access.size);
            self.stored.push(access.addr..end);
        }
    }
}

/// A step that the processor has to make, too.
#[allow(dead_code)] // Without a processor nobody compares it.
struct Made {
    /// `None` if it could not be fetched.
    inst: Option<Inst>,
    /// The instruction in words.
    text: String,
    stored: Vec<Range<u64>>,
    /// The exception and its address. Our machine is still before the instruction.
    fault: Option<(Kind, u64)>,
}

/// What happened in some programs.
struct Counts {
    attempted: usize,
    /// How often each row of the table completed.
    completed: Vec<usize>,
    /// What the instructions did that compute with numbers or on lanes.
    happened: Happened,
    faults: BTreeMap<Kind, usize>,
    /// How often a rule kept an instruction from the processor.
    rules: BTreeMap<Rule, usize>,
}

impl Counts {
    fn new() -> Self {
        Self {
            attempted: 0,
            completed: vec![0; TABLE.len()],
            happened: Happened::default(),
            faults: BTreeMap::new(),
            rules: BTreeMap::from(RULES.map(|rule| (rule, 0))),
        }
    }

    fn add(&mut self, other: &Self) {
        self.attempted += other.attempted;
        for (sum, count) in self.completed.iter_mut().zip(&other.completed) {
            *sum += count;
        }
        self.happened.add(&other.happened);
        for (&kind, count) in &other.faults {
            *self.faults.entry(kind).or_default() += count;
        }
        for (&rule, count) in &other.rules {
            *self.rules.entry(rule).or_default() += count;
        }
    }

    /// How many of 100 attempted instructions are for the processor.
    fn percentage(&self) -> usize {
        let refused = self.rules.values().sum::<usize>();
        100 * (self.attempted - refused) / self.attempted
    }

    /// Rows that completed less often than that, although they can.
    fn rare(&self, features: Features, least: usize) -> Vec<String> {
        let counted = TABLE.iter().zip(&self.completed);
        let rare = counted.filter(|(row, count)| **count < least && can_complete(row.op, features));
        rare.map(|(row, count)| format!("{} {:#010x}: {count}", row.name, row.bits))
            .collect()
    }
}

/// Whether an instruction can complete in a program of this test.
fn can_complete(op: Op, features: Features) -> bool {
    match op {
        // They never run.
        Op::Exception(_) | Op::SetState | Op::System | Op::SystemResult => false,
        // UNDEFINED at EL0.
        Op::ExceptionReturn => false,
        // The mark does not outlive a step.
        Op::LoadExclusive { .. } | Op::StoreExclusive { .. } => false,
        Op::Atomic { .. } | Op::CompareSwap { .. } => features.atomics,
        Op::Crc32 { .. } => features.crc32,
        _ => true,
    }
}

/// What went wrong, and after which instructions.
struct Failure {
    seed: u64,
    recent: Vec<String>,
    different: Vec<String>,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self {
            seed,
            recent,
            different,
        } = self;
        let (recent, different) = (recent.join("\n  "), different.join("\n    "));
        write!(f, "seed {seed}:\n  {recent}\n    {different}")
    }
}

/// One program on our machine.
struct Round {
    seed: u64,
    random: Random,
    machine: Machine,
    /// Where the process has memory besides that of the program.
    others: Vec<Range<u64>>,
    history: Vec<String>,
    counts: Counts,
}

impl Round {
    fn new(seed: u64, features: Features) -> Self {
        let mut random = Random(seed);
        let machine = some_program(&mut random, features);
        Self {
            seed,
            random,
            machine,
            others: vec![],
            history: vec![],
            counts: Counts::new(),
        }
    }

    fn failure(&self, different: Vec<String>) -> Failure {
        let old = self.history.len().saturating_sub(12);
        Failure {
            seed: self.seed,
            recent: self.history[old..].to_vec(),
            different,
        }
    }

    /// The next instruction, if there is one.
    fn upcoming(&self) -> Option<Inst> {
        let mut word = [0; 4];
        let pc = self.machine.pc();
        let is_code = (CODE_AT..DATA_AT).contains(&pc) && self.machine.read(pc, &mut word);
        Inst::decode(u32::from_le_bytes(word)).filter(|_| is_code)
    }

    /// Changes our machine for the sake of the next instruction. Whether it did, so that the
    /// processor needs its registers again.
    fn prepare(&mut self) -> bool {
        let Some(inst) = self.upcoming() else {
            return false;
        };
        let changes = numbers::prepare(&mut self.random, &mut self.machine, &inst).is_some();
        self.clean_source(&inst) || changes
    }

    /// Takes bits out of the register that an instruction writes to `FPCR` or `FPSR`
    /// which only processors with later or optional features keep, and which would change
    /// what follows: `FZ16`, `AH`, `FIZ`, `NEP`, `EBF`, `Len`, `Stride` and enabled traps;
    /// N, Z, C and V for AArch32. Whether there were any.
    fn clean_source(&mut self, inst: &Inst) -> bool {
        let bits = match (inst.op, inst.imm as u16) {
            (Op::WriteControl, FPCR) => FPCR_BITS,
            (Op::WriteControl, FPSR) => FPSR_BITS,
            _ => return false,
        };
        // Number 31 is zero there.
        let is_unclean = inst.rd != 31 && self.machine.register(inst.rd) & !bits != 0;
        if is_unclean {
            let value = self.machine.register(inst.rd) & bits;
            self.machine.set_register(inst.rd, value);
        }
        is_unclean
    }

    /// Attempts the next instruction. `None` if the processor must not, in which case
    /// our machine is already where both go on.
    fn attempt(&mut self) -> Result<Option<Made>, Failure> {
        let pc = self.machine.pc();
        let computes = |inst: Inst| matches!(inst.op, Op::Float(_) | Op::Vector(_));
        let before = self.upcoming().is_some_and(computes);
        let before = before.then(|| self.machine.clone());
        let mut last = Last::default();
        let stop = self.machine.run_with(1, &mut last);
        self.counts.attempted += 1;
        let text = match last.raw {
            Some(raw) => disassemble(raw, pc, |_| None).to_string(),
            None => "nothing to execute".into(),
        };
        let mut line = format!("{pc:#x}: {text}");
        let inst = last.raw.and_then(Inst::decode);
        let mut made = Made {
            inst,
            text,
            stored: last.stored,
            fault: None,
        };
        let trap = match stop {
            Stop::Limit => {
                self.history.push(line);
                let inst = inst.expect("it was executed");
                if let Some(before) = before {
                    self.counts.happened.count(&before, &self.machine, &inst);
                }
                let encoding = inst.encoding();
                let row = TABLE.iter().position(|row| std::ptr::eq(row, encoding));
                self.counts.completed[row.expect("it is a row of the table")] += 1;
                return Ok(Some(made));
            }
            Stop::Fault(Exception(trap)) => trap,
            other => {
                self.history.push(line);
                return Err(self.failure(vec![format!("our machine: {other:?}")]));
            }
        };
        line += &format!("    {}", Exception(trap));
        let rule = self.rule(trap, inst);
        if let Some(rule) = rule {
            line += &format!(", not executed: {rule:?}");
        }
        self.history.push(line);
        if let Some(rule) = rule {
            *self.counts.rules.entry(rule).or_default() += 1;
            self.go_on();
            return Ok(None);
        }
        made.fault = self.fault(trap);
        let Some((kind, _)) = made.fault else {
            let cause = trap.cause;
            return Err(self.failure(vec![format!("no signal is known for {cause:#x}")]));
        };
        *self.counts.faults.entry(kind).or_default() += 1;
        Ok(Some(made))
    }

    /// Goes on behind an instruction that has caused an exception, or at another place
    /// if there is none.
    fn go_on(&mut self) {
        let pc = self.machine.pc();
        let is_code = pc.is_multiple_of(4) && (CODE_AT..DATA_AT).contains(&pc);
        self.machine.set_pc(match is_code {
            true => pc + 4,
            false => Space::physical().some_code(&mut self.random),
        });
    }

    fn rule(&self, trap: Trap, inst: Option<Inst>) -> Option<Rule> {
        let (class, status) = (trap.cause >> 26, trap.cause & 0x3f);
        // The top byte is no part of it.
        let addr = trap.value << 8 >> 8;
        let is_ordered = |inst: Inst| {
            matches!(
                inst.op,
                Op::LoadAcquire { .. }
                    | Op::StoreRelease { .. }
                    | Op::Atomic { .. }
                    | Op::CompareSwap { .. }
            )
        };
        // No instruction accesses more bytes: a structure of four vector registers.
        let bytes = addr..addr + 64;
        let is_there = |other: &Range<u64>| bytes.start < other.end && other.start < bytes.end;
        match class {
            0x24 if status == 0x21 && inst.is_some_and(is_ordered) => Some(Rule::Alignment),
            0x20 | 0x24 if self.others.iter().any(is_there) => Some(Rule::OtherMemory),
            0x24 if addr == END && self.stores_before_end() => Some(Rule::HalfStored),
            _ => None,
        }
    }

    /// Whether the next instruction would store something in the data if there were also
    /// a page behind it.
    fn stores_before_end(&self) -> bool {
        let mut other = self.machine.clone();
        map(&mut other, END, WRITE);
        let mut last = Last::default();
        other.run_with(1, &mut last);
        last.stored.iter().any(|stored| stored.start < END)
    }

    /// What Linux makes a signal of, with its address.
    fn fault(&self, trap: Trap) -> Option<(Kind, u64)> {
        // No translation, or no right to do this.
        let is_mapping = matches!(trap.cause & 0x3c, 0x04 | 0x0c);
        let addr = trap.value;
        match trap.cause >> 26 {
            0x20 if is_mapping => Some((Kind::Fetch, addr)),
            0x24 if is_mapping && trap.cause >> 6 & 1 == 1 => Some((Kind::Store, addr)),
            0x24 if is_mapping => Some((Kind::Load, addr)),
            0x22 => Some((Kind::ProgramCounter, addr)),
            // The exception itself has no address.
            0x26 => Some((Kind::StackPointer, self.machine.register(31))),
            _ => None,
        }
    }
}

#[test]
fn words_that_must_never_run_are_refused() {
    let count = (0xd400_0000..0xd600_0000).filter(|&raw| may_ever_run(raw));
    // NOP, the barriers and CLREX, and two directions of four registers from each of 32.
    assert_eq!(count.count(), 1 + 4 + 2 * 4 * 32);

    for (name, raw) in [
        ("svc #0", 0xd400_0001),
        ("svc #0xffff", 0xd41f_ffe1),
        ("hvc #0", 0xd400_0002),
        ("hvc #0xffff", 0xd41f_ffe2),
        ("smc #0", 0xd400_0003),
        ("smc #0xffff", 0xd41f_ffe3),
        ("brk #0", 0xd420_0000),
        ("brk #0xffff", 0xd43f_ffe0),
        ("hlt #0", 0xd440_0000),
        ("hlt #0xffff", 0xd45f_ffe0),
        ("dcps1 #0", 0xd4a0_0001),
        ("dcps1 #0xffff", 0xd4bf_ffe1),
        ("yield", 0xd503_203f),
        ("wfe", 0xd503_205f),
        ("wfi", 0xd503_207f),
        ("sev", 0xd503_209f),
        ("paciasp", 0xd503_233f),
        ("bti c", 0xd503_245f),
        ("sb", 0xd503_30ff),
        ("dsb ish", 0xd503_3b9f),
        ("clrex #0", 0xd503_305f),
        ("msr daifset, #2", 0xd503_42df),
        ("dc zva, x0", 0xd50b_7420),
        ("dc cvac, x0", 0xd50b_7a20),
        ("ic ivau, x0", 0xd50b_7520),
        ("mrs x0, ctr_el0", 0xd53b_0020),
        ("mrs x0, cntvct_el0", 0xd53b_e040),
        ("mrs x0, tpidrro_el0", 0xd53b_d060),
        ("mrs x0, id_aa64isar0_el1", 0xd538_0600),
    ] {
        assert!(!may_ever_run(raw), "{name}");
    }
    for (name, raw) in [
        ("nop", 0xd503_201f),
        ("dsb sy", 0xd503_3f9f),
        ("dmb sy", 0xd503_3fbf),
        ("isb", 0xd503_3fdf),
        ("clrex", 0xd503_3f5f),
        ("mrs x0, nzcv", 0xd53b_4200),
        ("mrs x0, fpcr", 0xd53b_4400),
        ("mrs x0, fpsr", 0xd53b_4420),
        ("mrs x0, tpidr_el0", 0xd53b_d040),
        ("msr nzcv, x0", 0xd51b_4200),
        ("msr fpcr, x0", 0xd51b_4400),
        ("msr fpsr, x0", 0xd51b_4420),
        ("msr tpidr_el0, x0", 0xd51b_d040),
    ] {
        assert!(may_ever_run(raw), "{name}");
    }
}

#[test]
fn programs_reach_every_instruction() {
    let features = Features {
        atomics: true,
        crc32: true,
    };
    let excepted = TABLE.iter().filter(|row| !can_complete(row.op, features));
    assert_eq!(excepted.count(), 33);
    let mut counts = Counts::new();
    for seed in 1..=200 {
        let mut round = Round::new(seed, features);
        for _ in 0..STEPS {
            round.prepare();
            match round.attempt() {
                Ok(Some(made)) if made.fault.is_some() => round.go_on(),
                Ok(_) => {}
                Err(failure) => panic!("{failure}"),
            }
        }
        counts.add(&round.counts);
    }
    println!("{:?}, not executed: {:?}", counts.faults, counts.rules);
    println!("flags of FPSR: {:?}", counts.happened.flags(false));
    let lanes = counts.happened.lanes();
    assert_eq!(lanes.len(), 2 * 68 + 2 * 22 + 2 * 109 + 2 * 20);
    println!(
        "instructions on lanes, {} cases:\n{}",
        lanes.len(),
        numbers::lines(&lanes)
    );
    let rare = counts.rare(features, 10);
    assert!(rare.is_empty(), "seldom completed:\n{}", rare.join("\n"));
    let percentage = counts.percentage();
    assert!(percentage >= 80, "a processor gets only {percentage} %");
}

/// The other side, and the comparison.
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
mod native {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        path::Path,
        process::{Child, ChildStdin, Command, Stdio},
        sync::mpsc::{Receiver, channel},
        time::Duration,
    };

    /// `x0` to `x30`, `sp`, `pc` and the flags, as `NZCV` has them.
    type Registers = [u64; 34];
    const SP: usize = 31;
    const PC: usize = 32;
    const FLAGS: usize = 33;
    /// The halves of V0 to V31, FPSR and FPCR.
    type VectorState = [u64; 66];
    const STATUS: usize = 64;
    const SETTINGS: usize = 65;

    const SIGBUS: u64 = 7;
    const SIGSEGV: u64 = 11;

    /// A signal that an instruction caused.
    #[derive(Debug, PartialEq, Eq)]
    struct Signal {
        number: u64,
        code: u64,
        addr: u64,
    }

    /// Runs programs on the processor, one after the other. `aarch64-native/stepper.c`
    /// describes the commands.
    struct Stepper {
        process: Child,
        commands: ChildStdin,
        answers: Receiver<String>,
    }

    impl Stepper {
        fn new() -> Self {
            let path = std::env::var("LEMU_STEPPER").expect("LEMU_STEPPER names the stepper");
            // Cargo runs tests in the folder of the package.
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let mut process = Command::new(root.join(path))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("the stepper has been built");
            let commands = process.stdin.take().unwrap();
            let lines = BufReader::new(process.stdout.take().unwrap()).lines();
            let (sender, answers) = channel();
            std::thread::spawn(move || {
                lines
                    .map_while(Result::ok)
                    .try_for_each(|line| sender.send(line))
            });
            Self {
                process,
                commands,
                answers,
            }
        }

        fn ask(&mut self, command: &str) -> String {
            let name = command.split(' ').next().unwrap();
            // If it has ended, it has said why.
            writeln!(self.commands, "{command}")
                .unwrap_or_else(|e| panic!("the stepper does not take {name}: {e}"));
            self.answers
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|e| panic!("the stepper does not answer to {name}: {e}"))
        }

        /// Makes a program with places in memory, their rights and contents. The number
        /// of its process.
        fn start(&mut self, memory: &[(u64, &str, Vec<u8>)]) -> u64 {
            let mut command = "start".to_string();
            for (addr, rights, bytes) in memory {
                command += &format!(" {addr:x} {rights} ");
                command.extend(bytes.iter().map(|byte| format!("{byte:02x}")));
            }
            numbers(&self.ask(&command))[0]
        }

        fn set(&mut self, registers: &Registers) {
            assert_eq!(self.ask(&with_numbers("set", registers)), "ok");
        }

        fn set_vectors(&mut self, vectors: &VectorState) {
            assert_eq!(self.ask(&with_numbers("set-vectors", vectors)), "ok");
        }

        fn vectors(&mut self) -> VectorState {
            numbers(&self.ask("vectors")).try_into().unwrap()
        }

        fn step(&mut self) -> (Registers, Option<Signal>) {
            let answer = numbers(&self.ask("step"));
            let (registers, rest) = answer.split_at(FLAGS + 1);
            let signal = match *rest {
                [] => None,
                [number, code, addr] => Some(Signal { number, code, addr }),
                _ => panic!("no such answer: {answer:x?}"),
            };
            (registers.try_into().unwrap(), signal)
        }

        fn read(&mut self, addr: u64, len: usize) -> Vec<u8> {
            let answer = self.ask(&format!("read {addr:x} {len:x}"));
            let bytes = answer.as_bytes().chunks(2);
            let bytes = bytes.map(|digits| str::from_utf8(digits).unwrap());
            bytes
                .map(|digits| u8::from_str_radix(digits, 16).unwrap())
                .collect()
        }
    }

    impl Drop for Stepper {
        /// The program ends with it.
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    fn with_numbers(name: &str, numbers: &[u64]) -> String {
        let numbers = numbers.iter().map(|number| format!(" {number:x}"));
        numbers.fold(name.to_string(), |line, number| line + &number)
    }

    fn numbers(line: &str) -> Vec<u64> {
        line.split(' ')
            .map(|number| u64::from_str_radix(number, 16).unwrap())
            .collect()
    }

    /// Where a process has memory, except for that of the program.
    fn others(process: u64) -> Vec<Range<u64>> {
        let maps = std::fs::read_to_string(format!("/proc/{process}/maps")).unwrap();
        let ranges = maps.lines().map(|line| {
            let (start, rest) = line.split_once('-').unwrap();
            let (end, _) = rest.split_once(' ').unwrap();
            let [start, end] = [start, end].map(|addr| u64::from_str_radix(addr, 16).unwrap());
            start..end
        });
        let program = BASE..BASE + SIZE as u64;
        ranges
            .filter(|range| !program.contains(&range.start))
            .collect()
    }

    fn features() -> Features {
        let info = std::fs::read_to_string("/proc/cpuinfo").unwrap();
        let line = info.lines().find(|line| line.starts_with("Features"));
        let has = |name| line.is_some_and(|line| line.split_whitespace().any(|word| word == name));
        Features {
            atomics: has("atomics"),
            crc32: has("crc32"),
        }
    }

    /// One program on both.
    struct Comparison<'a> {
        round: Round,
        stepper: &'a mut Stepper,
    }

    fn memory(machine: &Machine, range: Range<u64>) -> Vec<u8> {
        let mut bytes = vec![0; (range.end - range.start) as usize];
        assert!(machine.read(range.start, &mut bytes));
        bytes
    }

    fn registers(machine: &Machine) -> Registers {
        std::array::from_fn(|i| match i {
            PC => machine.pc(),
            FLAGS => machine.control(program::NZCV).unwrap(),
            _ => machine.register(i as u8),
        })
    }

    fn vectors(machine: &Machine) -> VectorState {
        std::array::from_fn(|i| match i {
            STATUS => machine.control(FPSR).unwrap(),
            SETTINGS => machine.control(FPCR).unwrap(),
            _ => machine.register(32 + i as u8),
        })
    }

    impl<'a> Comparison<'a> {
        fn new(seed: u64, features: Features, stepper: &'a mut Stepper) -> Self {
            let mut round = Round::new(seed, features);
            let process = stepper.start(&[
                (CODE_AT, "rx", memory(&round.machine, CODE_AT..DATA_AT)),
                (DATA_AT, "rw", memory(&round.machine, DATA_AT..END)),
            ]);
            round.others = others(process);
            let mut comparison = Self { round, stepper };
            comparison.follow();
            comparison
        }

        /// Gives the processor all registers of our machine.
        fn follow(&mut self) {
            self.stepper.set(&registers(&self.round.machine));
            self.stepper.set_vectors(&vectors(&self.round.machine));
        }

        /// One step of both. `change` may change our machine between its step and the
        /// comparison.
        fn step(&mut self, change: impl FnOnce(&mut Machine, &Made)) -> Result<(), Failure> {
            if self.round.prepare() {
                self.follow();
            }
            let Some(made) = self.round.attempt()? else {
                self.follow();
                return Ok(());
            };
            let (theirs, signal) = self.stepper.step();
            change(&mut self.round.machine, &made);
            let mut different = vec![];
            let agree = match (made.fault, &signal) {
                (None, None) => true,
                (Some((kind, addr)), Some(signal)) => {
                    let number = match kind {
                        Kind::Fetch | Kind::Load | Kind::Store => SIGSEGV,
                        Kind::ProgramCounter | Kind::StackPointer => SIGBUS,
                    };
                    // Linux may leave the top byte out.
                    signal.number == number && signal.addr << 8 == addr << 8
                }
                _ => false,
            };
            if !agree {
                let ours = made.fault;
                different.push(format!("signal: {ours:x?}, processor {signal:x?}"));
            }
            // A load of several registers may have changed some of them before its fault.
            let is_open = |register: usize| {
                let pair = made
                    .inst
                    .filter(|inst| made.fault.is_some() && matches!(inst.op, Op::LoadPair { .. }));
                pair.is_some_and(|inst| [inst.rd, inst.ra].contains(&(register as u8)))
                    && register != SP
            };
            let ours = registers(&self.round.machine);
            for (i, (ours, theirs)) in ours.into_iter().zip(theirs).enumerate() {
                if ours != theirs && !is_open(i) {
                    let name = match i {
                        PC => "pc",
                        FLAGS => "nzcv",
                        _ => self.round.machine.isa().registers[i],
                    };
                    different.push(format!("{name}: {ours:#x}, processor {theirs:#x}"));
                }
            }
            let is_open = |half: usize| {
                let register = half as u8 / 2;
                let inst = made.inst.filter(|_| made.fault.is_some());
                inst.is_some_and(|inst| match inst.op {
                    Op::LoadVectorPair { .. } => [inst.rd, inst.ra].contains(&register),
                    Op::LoadStructure(_) => inst.structure_registers().any(|r| r == register),
                    _ => false,
                })
            };
            let ours = vectors(&self.round.machine);
            for (i, (ours, mut theirs)) in ours.into_iter().zip(self.stepper.vectors()).enumerate()
            {
                let name = match i {
                    STATUS => "fpsr",
                    SETTINGS => "fpcr",
                    _ => self.round.machine.isa().registers[32 + i],
                };
                if i == STATUS {
                    theirs &= FPSR_BITS;
                }
                if ours != theirs && !is_open(i) {
                    different.push(format!("{name}: {ours:#x}, processor {theirs:#x}"));
                }
            }
            for stored in &made.stored {
                self.compare_memory(stored.clone(), &mut different);
            }
            self.outcome(different)?;
            if made.fault.is_some() {
                self.round.go_on();
                self.follow();
            }
            Ok(())
        }

        /// The first bytes that differ.
        fn compare_memory(&mut self, range: Range<u64>, different: &mut Vec<String>) {
            let ours = memory(&self.round.machine, range.clone());
            let theirs = self.stepper.read(range.start, ours.len());
            let bytes = range.zip(ours.into_iter().zip(theirs));
            let found = bytes.filter(|(_, (ours, theirs))| ours != theirs).take(8);
            different.extend(found.map(|(addr, (ours, theirs))| {
                format!("[{addr:#x}]: {ours:#x}, processor {theirs:#x}")
            }));
        }

        fn outcome(&self, different: Vec<String>) -> Result<(), Failure> {
            match different.is_empty() {
                true => Ok(()),
                false => Err(self.round.failure(different)),
            }
        }

        fn run(&mut self) -> Result<(), Failure> {
            for _ in 0..STEPS {
                self.step(|_, _| {})?;
            }
            let mut different = vec![];
            self.compare_memory(CODE_AT..END, &mut different);
            self.outcome(different)
        }
    }

    fn number(name: &str) -> Option<u64> {
        std::env::var(name).ok()?.parse().ok()
    }

    #[test]
    #[ignore = "needs LEMU_STEPPER"]
    fn programs_agree_with_the_processor() {
        let first = number("LEMU_SEED").unwrap_or(1);
        let rounds = number("LEMU_ROUNDS").unwrap_or(1000);
        let features = features();
        for (name, is_there) in [("atomics", features.atomics), ("crc32", features.crc32)] {
            if !is_there {
                println!("the processor does not have {name}, whose instructions do not run");
            }
        }
        let mut stepper = Stepper::new();
        let mut counts = Counts::new();
        let mut failures = vec![];
        for seed in first..first + rounds {
            let mut comparison = Comparison::new(seed, features, &mut stepper);
            failures.extend(comparison.run().err());
            counts.add(&comparison.round.counts);
        }
        let percentage = counts.percentage();
        println!(
            "{rounds} programs from seed {first}, {} differ",
            failures.len()
        );
        println!(
            "{} instructions attempted, the processor executed {percentage} %",
            counts.attempted
        );
        println!("not executed: {:?}", counts.rules);
        println!("signals: {:?}", counts.faults);
        let flags = counts.happened.flags(false);
        println!("flags of FPSR: {flags:?}");
        let lanes = counts.happened.lanes();
        println!(
            "instructions on lanes, {} cases:\n{}",
            lanes.len(),
            numbers::lines(&lanes)
        );
        let able = TABLE.iter().zip(&counts.completed);
        let able = able.filter(|(row, _)| can_complete(row.op, features));
        println!(
            "{} rows of the table completed, each at least {} times",
            able.clone().count(),
            able.map(|(_, count)| count).min().unwrap()
        );
        let shown: Vec<_> = failures.iter().take(6).map(Failure::to_string).collect();
        assert!(failures.is_empty(), "programs differ\n{}", shown.join("\n"));
        // With fewer rounds, chance decides.
        if rounds < 1000 {
            return;
        }
        let rare = counts.rare(features, 20);
        assert!(rare.is_empty(), "seldom completed:\n{}", rare.join("\n"));
        let rare = numbers::rare(&flags, 20);
        assert!(rare.is_empty(), "seldom set:\n{}", rare.join("\n"));
        let rare = numbers::rare(&lanes, 20);
        assert!(rare.is_empty(), "seldom happened:\n{}", rare.join("\n"));
        assert!(percentage >= 80);
        for kind in [
            Kind::Fetch,
            Kind::Load,
            Kind::Store,
            Kind::ProgramCounter,
            Kind::StackPointer,
        ] {
            let count = counts.faults.get(&kind).copied().unwrap_or(0);
            assert!(count >= 20, "seldom a signal for {kind:?}: {count}");
        }
    }

    #[test]
    #[ignore = "needs LEMU_STEPPER"]
    fn the_stepper_tells_what_a_step_did() {
        let code: [u32; 6] = [
            0xab02_0020, // adds x0, x1, x2
            0xf900_0263, // str x3, [x19]
            0xf940_0284, // ldr x4, [x20]
            0xf900_02a3, // str x3, [x21]
            0xd61f_02c0, // br x22
            0xf940_03e4, // ldr x4, [sp]
        ];
        let at = |index: u64| CODE_AT + 4 * index;
        let bytes: Vec<u8> = code.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        let mut stepper = Stepper::new();
        stepper.start(&[(CODE_AT, "rx", bytes), (DATA_AT, "rw", vec![0xee; 32])]);

        let mut registers: Registers = std::array::from_fn(|i| 0x0101_0101 * i as u64);
        registers[1] = u64::MAX;
        registers[2] = 1;
        registers[3] = 0x1122_3344_5566_7788;
        registers[19] = DATA_AT + 8;
        registers[20] = BASE;
        registers[21] = at(1);
        registers[22] = at(2) + 2;
        registers[SP] = DATA_AT + 16;
        registers[PC] = at(0);
        registers[FLAGS] = 0b1001 << 28;
        let vectors: VectorState = std::array::from_fn(|i| match i {
            STATUS => 0x0800_0095,
            SETTINGS => 0x0540_0000,
            _ => 0x0123_4567_89ab_cdef_u64.rotate_left(i as u32) ^ i as u64,
        });
        stepper.set_vectors(&vectors);

        // The sum is 0 and has a carry.
        stepper.set(&registers);
        registers[0] = 0;
        registers[PC] = at(1);
        registers[FLAGS] = 0b0110 << 28;
        assert_eq!(stepper.step(), (registers, None));

        registers[PC] = at(2);
        assert_eq!(stepper.step(), (registers, None));
        let mut expected = vec![0xee; 32];
        expected[8..16].copy_from_slice(&[0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!(stepper.read(DATA_AT, 32), expected);

        // Nothing is mapped, and nothing may be written there: SEGV_MAPERR, SEGV_ACCERR.
        let signal = |number, code, addr| Some(Signal { number, code, addr });
        assert_eq!(stepper.step(), (registers, signal(SIGSEGV, 1, BASE)));
        registers[PC] = at(3);
        stepper.set(&registers);
        assert_eq!(stepper.step(), (registers, signal(SIGSEGV, 2, at(1))));

        // The branch works, and what follows it cannot be fetched: BUS_ADRALN.
        registers[PC] = at(4);
        stepper.set(&registers);
        registers[PC] = at(2) + 2;
        assert_eq!(stepper.step(), (registers, None));
        assert_eq!(stepper.step(), (registers, signal(SIGBUS, 1, at(2) + 2)));

        registers[SP] = DATA_AT + 8;
        registers[PC] = at(5);
        stepper.set(&registers);
        assert_eq!(stepper.step(), (registers, signal(SIGBUS, 1, DATA_AT + 8)));

        assert_eq!(stepper.vectors(), vectors);
    }

    /// Changes one bit of our machine after a step that has stored something, and expects
    /// that the comparison tells of nothing else than `name`.
    fn is_found(seed: u64, name: &str, change: impl Fn(&mut Machine, u64)) {
        let mut stepper = Stepper::new();
        let mut comparison = Comparison::new(seed, features(), &mut stepper);
        let mut changed = None;
        let failure = (0..STEPS).find_map(|_| {
            let step = comparison.step(|machine, made| {
                if let Some(stored) = made.stored.first() {
                    change(machine, stored.start);
                    changed = Some((made.text.clone(), stored.start));
                }
            });
            step.err()
        });
        let failure = failure.unwrap_or_else(|| panic!("{name} is not compared"));
        let (text, addr) = changed.expect("nothing else differs");
        let name = name.replace("stored", &format!("[{addr:#x}]"));
        println!("{failure}");
        assert_eq!(failure.different.len(), 1);
        assert!(failure.different[0].starts_with(&format!("{name}: ")));
        assert!(failure.recent.last().unwrap().ends_with(&text));
        assert!(failure.to_string().starts_with(&format!("seed {seed}:")));
    }

    #[test]
    #[ignore = "needs LEMU_STEPPER"]
    fn a_difference_is_found() {
        is_found(1, "x3", |machine, _| {
            machine.set_register(3, machine.register(3) ^ 1 << 40);
        });
        is_found(2, "nzcv", |machine, _| {
            let flags = machine.control(program::NZCV).unwrap();
            machine.set_control(program::NZCV, flags ^ 1 << 29);
        });
        is_found(3, "stored", |machine, addr| {
            let byte = memory(machine, addr..addr + 1)[0];
            assert!(machine.write(addr, &[byte ^ 0x10]));
        });
        const V5_HI: u8 = 32 + 2 * 5 + 1;
        is_found(4, "v5.hi", |machine, _| {
            machine.set_register(V5_HI, machine.register(V5_HI) ^ 1 << 60);
        });
        is_found(5, "fpsr", |machine, _| {
            let status = machine.control(FPSR).unwrap();
            machine.set_control(FPSR, status ^ 1 << 4);
        });
    }
}
