//! Executes random programs on the AArch64 machine and on QEMU, and compares the
//! two after every step.
//!
//! Where the two differ for a reason that is known, neither executes the
//! instruction, and both go on behind it. [`Difference`] has the reasons, and says
//! where less than that is left out.
//!
//! The module `shared` compares three cores that share memory. The module `steps` has
//! what random programs show without another machine.
//!
//! `LEMU_ROUNDS` sets how many programs run on each model, `LEMU_SEED` which.
//! Older versions of QEMU differ where 11.1 does not; `../lockstep/build-qemu.sh`
//! builds that one.

#![cfg(unix)]

#[path = "../lockstep/gdb.rs"]
mod gdb;
mod numbers;
mod program;
mod qemu;
#[path = "../lockstep/random.rs"]
mod random;
mod shared;
mod space;
mod steps;

use lemu::{
    Access, AccessKind, Computer, Observer, OnHart, Stop, Trap,
    aarch64::{
        Config, Machine, disassemble,
        inst::{Inst, Lanes, Mode, Op, Structure, TABLE},
    },
};
use numbers::{Happened, prepare};
use program::{
    BASE, CODE, CODE_SIZE, Control, Model, Program, SIZE, TABLES, TRANSLATION, WORDS_OF_SETUP,
    control,
};
use qemu::{Gic, Qemu, Registers};
use random::Random;
use space::{ABSENT, Space};
use std::{collections::BTreeMap, ops::Range};

/// How many steps of a program are compared.
const STEPS: usize = 600;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
    /// QEMU has other devices and more memory there, maybe with something that is
    /// taken for page tables. The machine here has only RAM.
    OtherBoard,
    /// The size of a physical address is IMPLEMENTATION DEFINED: 40 bits here, 44
    /// in a Cortex-A57.
    PhysicalSize,
    /// An address that is too long and not aligned either. Without `SCTLR_EL1.A`
    /// only the kind of the memory requires alignment, which comes after the size
    /// of the address: `AArch64.S1DisabledOutput`. QEMU has it the other way
    /// round.
    FaultOrder,
    /// Nothing answers in the first of two pages. QEMU translates the address of the
    /// second one before that. Such an access is several ones, and nothing says which
    /// of their faults comes first: "Relaxed virtual memory in Armv8-A" (Simner and
    /// others, 2022) has that from Arm.
    TwoFaults,
    /// Nothing answers in the second of two pages. QEMU has stored in the first one by
    /// then, and here nothing has been stored. Those are several accesses, too.
    ///
    /// Of a pair of vector registers QEMU has stored the first one whatever the fault of
    /// the second one is, and of a structure the elements before the one that faults. So
    /// does the manual, which stores one after the other. In Arm's Sail model these are
    /// `execute_aarch64_instrs_memory_pair_simdfp_post_idx`, and for structures
    /// `execute_aarch64_instrs_memory_vector_multiple_no_wb` and
    /// `execute_aarch64_instrs_memory_vector_single_no_wb`. Such memory may change before
    /// the exception, and need not.
    HalfStored,
    /// The second register of a load of two vector registers faults. QEMU has changed
    /// the first one by then. The manual changes both after both loads: the same
    /// function in the Sail model. Everything but the first register is compared, and
    /// QEMU gets that from here.
    ///
    /// Of a structure an element behind the first one faults. QEMU has changed registers by
    /// then, and so has the manual, which writes each element before it loads the next:
    /// the two functions for structures. Here none has changed. Everything but the
    /// registers of the structure is compared, and QEMU gets these from here.
    HalfLoaded,
    /// An element of a structure with all lanes is in Device memory and not aligned. QEMU
    /// loads and stores it, though not one of a single lane. The manual has an alignment
    /// fault for each access of this kind: `AArch64.S1HasAlignmentFault`.
    LanesInDevice,
    /// An access that is not aligned begins in Normal memory and goes on in a page of
    /// Device memory. That is CONSTRAINED UNPREDICTABLE: DDI 0487, "Crossing a page
    /// boundary with different memory types or Shareability attributes". It is not
    /// allowed here, as an access that is all in Device memory is not.
    TwoKinds,
    /// QEMU lets an exclusive store succeed if memory has the value that was
    /// loaded, whatever the size, and here a mark counts, which an exception
    /// clears. A store of the processor itself between the two, and another size,
    /// leave open what happens: DDI 0487, "Load-Exclusive and Store-Exclusive
    /// instruction usage restrictions". QEMU translates the address if it is the marked
    /// one, whatever the value, and ours if there is a mark. Whether a store that
    /// fails causes an exception for its address is IMPLEMENTATION DEFINED:
    /// `AArch64.ExclusiveMonitorsPass`.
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
    /// After an illegal return the program counter of QEMU has all of `ELR_EL1`, also
    /// a top byte that is not part of an address. In the manual this return is a
    /// branch like any other: `AArch64.ExceptionReturn` uses `AArch64.BranchAddr`.
    IllegalReturn,
    /// QEMU does not look at `SCTLR_EL1.C` when `AT` tells the kind of memory. Without
    /// it no Normal memory is cached: `AArch64.S1Translate`.
    NotCached,
    /// `TCR_EL1` has a size for which it is IMPLEMENTATION DEFINED what happens, or a
    /// granule that `ID_AA64MMFR0_EL1` does not have here.
    Sizes,
    /// `ICC_SGI1R_EL1` names an SGI that is in Group 0 at one of its targets. With one
    /// Security state it reaches that one: IHI 0069G, table 12-14, "Yes, provided
    /// GICD_CTLR.DS == 1". In QEMU it does not.
    SgiGroup,
    /// No handler could run at this address, or none that both have. Our machine
    /// stops at the next exception, QEMU goes on for ever.
    Vectors,
}

/// What an exclusive load has marked, as far as QEMU is concerned.
#[derive(Clone, Copy)]
struct Marked {
    /// Also with a top byte that is not part of it.
    addr: u64,
    size: usize,
    value: [u8; 16],
}

/// The physical address, whoever may use it.
fn physical(machine: &Machine, addr: u64) -> Option<u64> {
    machine.page_of(0, addr).map(|page| page.addr)
}

/// Whether the instruction there is one of the random ones.
fn is_in_code(machine: &Machine, pc: u64) -> bool {
    let code = BASE + CODE..BASE + CODE + CODE_SIZE;
    physical(machine, pc).is_some_and(|addr| code.contains(&addr))
}

/// Without the top byte if `TCR_EL1` says that it is not part of the address.
fn cleaned(machine: &Machine, addr: u64) -> u64 {
    let half = addr >> 55 & 1;
    let ignored = machine.control(program::TCR).unwrap() >> (37 + half) & 1 == 1;
    match ignored {
        true => ((addr << 8) as i64 >> 8) as u64,
        false => addr,
    }
}

fn memory_at(machine: &Machine, addr: u64, size: usize) -> [u8; 16] {
    let mut bytes = [0; 16];
    if let Some(addr) = physical(machine, addr) {
        machine.read(addr, &mut bytes[..size]);
    }
    bytes
}

fn overlap(one: &Range<u64>, other: &Range<u64>) -> bool {
    one.start < other.end && other.start < one.end
}

/// Whether the access of QEMU at an address has bytes in another page than the first one.
fn has_two_pages(inst: &Inst, addr: u64) -> bool {
    let bytes = match inst.op {
        Op::LoadPair { .. } | Op::StorePair { .. } => 2 * width(inst),
        // QEMU takes lanes that follow each other 8 bytes at a time, from the base on.
        Op::LoadStructure(Structure {
            lanes: Lanes::InOrder,
            ..
        })
        | Op::StoreStructure(Structure {
            lanes: Lanes::InOrder,
            ..
        }) => 8,
        // QEMU accesses two vector registers one after the other, and so all elements of
        // other structures.
        _ => width(inst),
    };
    addr % 4096 + bytes > 4096
}

/// Bytes of which an access has to have an aligned address.
fn width(inst: &Inst) -> u64 {
    match inst.op {
        Op::Load { size, .. }
        | Op::Store { size, .. }
        | Op::LoadPair { size, .. }
        | Op::StorePair { size, .. }
        | Op::LoadVector { size, .. }
        | Op::StoreVector { size, .. }
        | Op::LoadVectorPair { size, .. }
        | Op::StoreVectorPair { size, .. } => size.into(),
        Op::LoadStructure(_) | Op::StoreStructure(_) => inst.element_size().into(),
        _ => 1,
    }
}

/// The vector registers that an instruction names, those that it writes first.
fn named_vectors(inst: &Inst) -> impl Iterator<Item = u8> {
    let written = inst.vectors_written();
    let read = inst.vectors_read();
    let other = read.filter(|register| inst.vectors_written().all(|other| other != *register));
    written.chain(other)
}

/// Whether an abort is that of the second one of two vector registers, or of an element
/// of a structure behind the first one.
fn is_behind_first(before: &Machine, inst: &Inst, trap: Trap) -> bool {
    let base = before.register(inst.rn);
    let addr = match inst.op {
        Op::LoadVectorPair { mode, .. } | Op::StoreVectorPair { mode, .. } => match mode {
            Mode::After => base,
            _ => base.wrapping_add(inst.imm),
        },
        Op::LoadStructure(_) | Op::StoreStructure(_) => base,
        _ => return false,
    };
    matches!(class(trap), 0x24 | 0x25) && trap.value.wrapping_sub(addr) >= width(inst)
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
    program.vectors.give_to(&mut machine);
    (machine, program)
}

/// What an access was that caused an abort.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Fetch,
    Load,
    Store,
}

/// Ways to use floating point and vectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Use {
    /// `MRS` and `MSR` of `FPCR` and `FPSR`.
    Control,
    /// A load or store.
    Memory,
    /// An instruction with numbers for floating point in registers.
    Numbers,
    /// One on the lanes of registers.
    Lanes,
}

/// One program on both machines.
struct Round<'a> {
    model: Model,
    random: Random,
    machine: Machine,
    qemu: &'a mut Qemu,
    space: Space,
    marked: Option<Marked>,
    history: Vec<String>,
    counts: Counts,
}

/// What happened in some rounds.
struct Counts {
    /// How often each row of the table completed.
    completed: Vec<usize>,
    /// How often there were aborts, by the kind of access and the status.
    aborts: BTreeMap<(Kind, u64), usize>,
    /// How often floating point and vectors were used at an exception level, with a
    /// value of `FPEN` in `CPACR_EL1`: trapped where that value says so, and completed
    /// where it does not.
    uses: BTreeMap<(u8, u64, Use), usize>,
    /// What the instructions did that compute with numbers or on lanes.
    happened: Happened,
    /// Aborts because an address of 16 bytes is only a multiple of 8.
    half_aligned: usize,
    /// How often each row that moves the base of a structure completed, by the size of
    /// the structure and by a register.
    moved: Vec<[usize; 2]>,
    /// Loads of structures that faulted behind the first element, and where all but their
    /// registers was compared.
    half_loaded: usize,
    /// Words that are no instruction and were compared as such: in the space of floating point
    /// and vectors, and in that of SVE.
    undefined: [usize; 2],
    /// Instructions that were not compared, and the reasons for those that were
    /// supposed to be.
    skipped: usize,
    differences: BTreeMap<Difference, usize>,
}

impl Counts {
    fn new() -> Self {
        Self {
            completed: vec![0; TABLE.len()],
            aborts: BTreeMap::new(),
            uses: BTreeMap::new(),
            happened: Happened::default(),
            half_aligned: 0,
            moved: vec![[0; 2]; TABLE.len()],
            half_loaded: 0,
            undefined: [0; 2],
            skipped: 0,
            differences: BTreeMap::new(),
        }
    }

    fn add(&mut self, other: &Self) {
        for (sum, count) in self.completed.iter_mut().zip(&other.completed) {
            *sum += count;
        }
        for (&abort, count) in &other.aborts {
            *self.aborts.entry(abort).or_default() += count;
        }
        for (&case, count) in &other.uses {
            *self.uses.entry(case).or_default() += count;
        }
        self.happened.add(&other.happened);
        self.half_aligned += other.half_aligned;
        let moved = self.moved.as_flattened_mut().iter_mut();
        for (sum, count) in moved.zip(other.moved.as_flattened()) {
            *sum += count;
        }
        self.half_loaded += other.half_loaded;
        for (sum, count) in self.undefined.iter_mut().zip(other.undefined) {
            *sum += count;
        }
        self.skipped += other.skipped;
        for (&difference, count) in &other.differences {
            *self.differences.entry(difference).or_default() += count;
        }
    }
}

impl<'a> Round<'a> {
    fn new(model: Model, qemu: &'a mut Qemu, seed: u64) -> Self {
        let mut random = Random(seed);
        let (machine, program) = begin(model, &mut random);
        let Program {
            image,
            general,
            vectors,
            space,
        } = program;
        qemu.restart(BASE);
        qemu.write(BASE, &image);
        qemu.first_step(BASE);
        for _ in 1..WORDS_OF_SETUP {
            qemu.step(0);
        }
        qemu.set_general(&general);
        qemu.set_vectors(&vectors);
        Self {
            model,
            random,
            machine,
            qemu,
            space,
            marked: None,
            history: vec![],
            counts: Counts::new(),
        }
    }

    /// Whether only the model has a physical address.
    fn is_in_tail(&self, addr: u64) -> bool {
        self.model == Model::A57 && addr >> 40 != 0 && addr >> 44 == 0
    }

    /// Why the step that our machine has just made is not the one that QEMU is
    /// going to make. `before` is the machine before it.
    fn difference(&self, before: &Machine, last: &Last, stop: Stop<()>) -> Option<Difference> {
        let inst = last.inst.and_then(Inst::decode);
        if stop != Stop::Limit {
            return Some(Difference::Vectors);
        }
        let is_translating = before.control(program::SCTLR).unwrap() & 1 == 1;
        if let Some(trap) = last.trap {
            let (class, status, addr) = (class(trap), trap.cause & 0x3f, trap.value);
            let zeroes = |inst: Inst| inst.op == Op::System && inst.imm as u16 == program::DC_ZVA;
            let data = matches!(class, 0x24 | 0x25);
            let has_all_lanes = |inst: Inst| {
                let structure = inst.op.structure();
                let lanes = structure.map(|structure| structure.lanes);
                matches!(lanes, Some(Lanes::InOrder | Lanes::InTurns))
            };
            // One that does not belong to the last load.
            let is_other_store = |inst: Inst| {
                let Op::StoreExclusive { size, pair, .. } = inst.op else {
                    return false;
                };
                let addr = before.register(inst.rn);
                let size = exclusive_size(size, pair);
                let belongs = |marked: Marked| (marked.addr, marked.size) == (addr, size);
                !self.marked.is_some_and(belongs)
            };
            return match class {
                0x24 | 0x25 if inst.is_some_and(is_other_store) => Some(Difference::Exclusive),
                0x18 if inst.is_some_and(|inst| inst.op == Op::SetState) => {
                    Some(Difference::StateSyndrome)
                }
                0x26 => Some(Difference::StackAlignment),
                0x24 | 0x25 if inst.is_some_and(zeroes) => Some(Difference::ZeroDevice),
                _ if data && trap.cause >> 8 & 1 == 1 => Some(Difference::MaintenanceAddress),
                0x24 | 0x25
                    if status == 0
                        && !is_translating
                        && inst.is_some_and(|i| addr % width(&i) != 0) =>
                {
                    Some(Difference::FaultOrder)
                }
                // The address of the fault is that of the second page.
                0x24 | 0x25
                    if status == 0x21
                        && addr % 4096 == 0
                        && inst.is_some_and(|inst| width(&inst) > 1) =>
                {
                    Some(Difference::TwoKinds)
                }
                0x24 | 0x25
                    if status == 0x21
                        && is_translating
                        && before.control(program::SCTLR).unwrap() >> 1 & 1 == 0
                        && inst.is_some_and(has_all_lanes) =>
                {
                    Some(Difference::LanesInDevice)
                }
                0x24 | 0x25
                    if trap.cause >> 6 & 1 == 1
                        && inst.is_some_and(|inst| is_behind_first(before, &inst, trap)) =>
                {
                    Some(Difference::HalfStored)
                }
                0x24 | 0x25
                    if status == 0x10
                        && trap.cause >> 6 & 1 == 1
                        && addr % 4096 == 0
                        && inst.is_some_and(|inst| width(&inst) > 1) =>
                {
                    Some(Difference::HalfStored)
                }
                0x24 | 0x25 if status == 0x10 && inst.is_some_and(|i| has_two_pages(&i, addr)) => {
                    Some(Difference::TwoFaults)
                }
                0x20 | 0x21 | 0x24 | 0x25 => {
                    let tail = self.is_in_tail(cleaned(before, addr));
                    if status == 0 && !is_translating && tail {
                        return Some(Difference::PhysicalSize);
                    }
                    let is_absent =
                        || physical(before, addr).is_some_and(|addr| ABSENT.contains(&addr));
                    (status == 0x10 && !is_absent()).then_some(Difference::OtherBoard)
                }
                _ => None,
            };
        }
        let tables = BASE + TABLES..BASE + SIZE as u64;
        let mut stored = last.stored.iter().filter(|stored| overlap(stored, &tables));
        let is_unknown = |stored: &Range<u64>| {
            let (addr, mut entry) = (stored.start & !7, [0; 8]);
            self.machine.read(addr, &mut entry);
            !self
                .space
                .has_change(addr - BASE, u64::from_le_bytes(entry))
        };
        if stored.any(is_unknown) {
            return Some(Difference::OtherBoard);
        }
        let inst = inst?;
        match inst.op {
            Op::WriteControl => {
                let (number, value) = last.control?;
                match control(number)? {
                    Control { valid, .. } if !valid(&self.space, value) => Some(match number {
                        program::SPSR if value >> 4 & 1 == 1 => Difference::AArch32,
                        program::VBAR => Difference::Vectors,
                        program::TTBR0 | program::TTBR1 if value & 1 == 0 => Difference::OtherBoard,
                        program::TCR if !self.space.has_sizes(value) => Difference::Sizes,
                        _ => Difference::ReservedBits,
                    }),
                    _ => None,
                }
            }
            Op::ExceptionReturn => {
                let is_illegal = self.machine.control(program::IL) == Some(1);
                let target = before.control(program::ELR).unwrap();
                (is_illegal && target != cleaned(before, target))
                    .then_some(Difference::IllegalReturn)
            }
            Op::System => {
                let (number, value) = last.control?;
                let is_cached = before.control(program::SCTLR).unwrap() >> 2 & 1 == 1;
                let is_normal = value & 1 == 0 && value >> 60 != 0;
                if number != program::PAR {
                    None
                } else if is_normal && !is_cached {
                    Some(Difference::NotCached)
                } else {
                    // The status is that of an address that is too long.
                    let is_too_long = value & 0x7f == 1 && !is_translating;
                    let addr = cleaned(before, before.register(inst.rd));
                    (is_too_long && self.is_in_tail(addr)).then_some(Difference::PhysicalSize)
                }
            }
            Op::StoreExclusive { size, pair, .. } => {
                let addr = before.register(inst.rn);
                let same = match self.marked.filter(|marked| marked.addr == addr) {
                    // How much of the marked bytes QEMU compares otherwise is its own
                    // affair.
                    Some(marked) if marked.size == exclusive_size(size, pair) => {
                        let is_unchanged = marked.value == memory_at(before, addr, marked.size);
                        let succeeds = !last.stored.is_empty();
                        succeeds && is_unchanged
                    }
                    Some(_) => false,
                    // QEMU has this address where there is no mark.
                    None => last.stored.is_empty() && addr != u64::MAX,
                };
                (!same).then_some(Difference::Exclusive)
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
        let (mut word, pc) = ([0; 4], self.machine.pc());
        // What cannot be fetched is an exception, which is comparable.
        let addr = physical(&self.machine, pc).filter(|_| pc.is_multiple_of(4));
        if !addr.is_some_and(|addr| self.machine.read(addr, &mut word)) {
            return Some(0);
        }
        let raw = u32::from_le_bytes(word);
        program::is_comparable(self.model, raw).then_some(raw)
    }

    /// One step of both.
    fn step(&mut self) -> Result<(), String> {
        let pc = self.machine.pc();
        let addr = physical(&self.machine, pc);
        let in_program = addr.is_some_and(|addr| (BASE..BASE + SIZE as u64).contains(&addr));
        if in_program && !is_in_code(&self.machine, pc) {
            // Data makes a program that is mostly not comparable.
            let pc = self.space.some_code(&mut self.random);
            self.go_on_at(pc);
            return Ok(());
        }
        let Some(upcoming) = self.upcoming() else {
            self.counts.skipped += 1;
            self.go_on_at(pc + 4);
            return Ok(());
        };
        let inst = Inst::decode(upcoming);
        let changed = inst.and_then(|inst| prepare(&mut self.random, &mut self.machine, &inst));
        if let Some(changed) = changed {
            self.qemu.set_fpsr(0);
            for index in changed {
                self.copy_vector(index);
            }
        }
        let before = self.machine.clone();
        let mut last = Last::default();
        let stop = match self.machine.run_with(1, &mut last) {
            Stop::Fault(_) => Stop::Fault(()),
            _ => Stop::Limit,
        };
        let text = last
            .inst
            .map(|raw| disassemble(raw, pc, |_| None).to_string());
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
            self.counts.skipped += 1;
            *self.counts.differences.entry(difference).or_default() += 1;
            // Behind a place without code is none either.
            let next = if last.inst.is_some() {
                pc + 4
            } else {
                self.space.some_code(&mut self.random)
            };
            self.go_on_at(next);
            return Ok(());
        }
        self.qemu.step(0);
        let tables = BASE + TABLES..BASE + SIZE as u64;
        if last.stored.iter().any(|stored| overlap(stored, &tables))
            || last
                .control
                .is_some_and(|(number, _)| TRANSLATION.contains(&number))
        {
            self.qemu.forget_translations();
        }
        let mut different = vec![];
        let decoded = last.inst.and_then(Inst::decode);
        if let Some(inst) = decoded {
            self.count_vectors(&before, &inst, last.trap);
            let changed = match inst.op {
                Op::LoadVectorPair { .. } => 1,
                Op::LoadStructure(_) => 4,
                _ => 0,
            };
            if let Some(trap) = last.trap
                && changed > 0
                && is_behind_first(&before, &inst, trap)
            {
                for index in named_vectors(&inst).take(changed) {
                    self.copy_vector(index);
                }
                let count = self.counts.differences.entry(Difference::HalfLoaded);
                *count.or_default() += 1;
                let is_structure = inst.op.structure().is_some();
                self.counts.half_loaded += usize::from(is_structure);
            }
            for index in named_vectors(&inst) {
                self.compare_vector(index, &mut different);
            }
        }
        if inst.is_none() {
            let spaces = [upcoming >> 26 & 3 == 3, upcoming >> 25 & 15 == 2];
            for (count, is_there) in self.counts.undefined.iter_mut().zip(spaces) {
                *count += usize::from(is_there);
            }
        }
        let inst = decoded.filter(|_| last.trap.is_none());
        self.note(&before, inst);
        let theirs = self.agree(last.trap.is_some(), inst, &mut different);
        compare_registers(OnHart::next(&self.machine), theirs, &mut different);
        self.compare_status(&mut different);
        if let Some(trap) = last.trap {
            for name in ["esr_el1", "elr_el1", "spsr_el1", "far_el1"] {
                self.compare_control(name, &mut different);
            }
            self.count(trap);
        } else if last
            .control
            .is_some_and(|(number, _)| number == program::PAR)
        {
            self.compare_control("par_el1", &mut different);
        }
        for stored in last.stored {
            compare_memory(&self.machine, self.qemu, stored, &mut different);
        }
        self.outcome(different)?;
        // Handlers are random, too, and often end with the same exception again.
        if last.trap.is_some() && self.random.one_in(4) {
            let pc = self.space.some_code(&mut self.random);
            self.go_on_at(pc);
        }
        Ok(())
    }

    fn count(&mut self, trap: Trap) {
        let kind = match class(trap) {
            0x20 | 0x21 => Kind::Fetch,
            0x24 | 0x25 if trap.cause >> 6 & 1 == 1 => Kind::Store,
            0x24 | 0x25 => Kind::Load,
            _ => return,
        };
        *self
            .counts
            .aborts
            .entry((kind, trap.cause & 0x3f))
            .or_default() += 1;
    }

    /// Counts uses of floating point and vectors, and what only they can cause.
    fn count_vectors(&mut self, before: &Machine, inst: &Inst, trap: Option<Trap>) {
        let kind = match inst.op {
            Op::ReadControl | Op::WriteControl
                if matches!(inst.imm as u16, program::FPCR | program::FPSR) =>
            {
                Use::Control
            }
            Op::Float(_) => Use::Numbers,
            Op::Vector(_) => Use::Lanes,
            _ if named_vectors(inst).next().is_some() => Use::Memory,
            _ => return,
        };
        let level = before.exception_level();
        let allowed = before.control(program::CPACR).unwrap() >> 20 & 3;
        let is_trapped = match allowed {
            1 => level == 0,
            3 => false,
            _ => true,
        };
        let happened = match trap {
            Some(trap) => is_trapped && class(trap) == 7,
            None => !is_trapped,
        };
        if happened {
            let case = (level, allowed, kind);
            *self.counts.uses.entry(case).or_default() += 1;
        }
        let is_half_aligned = trap.is_some_and(|trap| {
            let aborts = matches!(class(trap), 0x24 | 0x25) && trap.cause & 0x3f == 0x21;
            aborts && width(inst) == 16 && trap.value % 16 == 8
        });
        self.counts.half_aligned += usize::from(is_half_aligned);
    }

    /// Follows what QEMU remembers of exclusive loads, and counts instructions.
    fn note(&mut self, before: &Machine, inst: Option<Inst>) {
        let Some(inst) = inst else { return };
        let row = TABLE
            .iter()
            .position(|row| std::ptr::eq(row, inst.encoding()));
        let row = row.expect("it is a row of the table");
        self.counts.completed[row] += 1;
        self.counts.happened.count(before, &self.machine, &inst);
        if inst.op.structure().is_some_and(|s| s.moves_base) {
            self.counts.moved[row][usize::from(inst.rm != 31)] += 1;
        }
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

    fn compare_status(&mut self, different: &mut Vec<String>) {
        let ours = self.machine.control(program::FPSR).unwrap();
        let theirs = self.qemu.fpsr();
        if ours != theirs {
            different.push(format!("fpsr: {ours:#x}, QEMU {theirs:#x}"));
        }
    }

    /// Gives QEMU a vector register of ours.
    fn copy_vector(&mut self, index: u8) {
        let halves = [0, 1].map(|half| self.machine.register(32 + 2 * index + half));
        self.qemu.set_vector(index, halves);
    }

    fn compare_vector(&mut self, index: u8, different: &mut Vec<String>) {
        let theirs = self.qemu.vector(index);
        for (register, theirs) in (32 + 2 * index..).zip(theirs) {
            let ours = self.machine.register(register);
            if ours != theirs {
                let name = self.machine.isa().registers[usize::from(register)];
                different.push(format!("{name}: {ours:#x}, QEMU {theirs:#x}"));
            }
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

    fn outcome(&self, different: Vec<String>) -> Result<(), String> {
        if different.is_empty() {
            return Ok(());
        }
        let recent = self.history.len().saturating_sub(12);
        Err(format!(
            "{}\n  ttbr0, ttbr1, tcr, mair, sctlr: {:x?}\n  {}",
            self.history[recent..].join("\n  "),
            TRANSLATION.map(|number| self.machine.control(number).unwrap()),
            different.join("\n  ")
        ))
    }

    /// Runs to the end, and tells whether that was reached.
    fn run(&mut self) -> Result<bool, String> {
        let start = self.machine.position();
        let steps = |machine: &Machine| (machine.position() - start) as usize;
        while steps(&self.machine) < STEPS && self.counts.skipped < STEPS {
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
        for index in 0..32 {
            self.compare_vector(index, &mut different);
        }
        let all = BASE..BASE + SIZE as u64;
        compare_memory(&self.machine, self.qemu, all, &mut different);
        self.outcome(different)?;
        Ok(steps(&self.machine) == STEPS)
    }
}

fn compare_registers(ours: OnHart<Machine>, theirs: Registers, different: &mut Vec<String>) {
    for (i, theirs) in (0..).zip(theirs.general) {
        let value = ours.register(i);
        if value != theirs {
            let name = ours.isa().registers[usize::from(i)];
            different.push(format!("{name}: {value:#x}, QEMU {theirs:#x}"));
        }
    }
    if ours.pc() != theirs.pc {
        different.push(format!("pc: {:#x}, QEMU {:#x}", ours.pc(), theirs.pc));
    }
    let part = |number| ours.control(number).expect("it exists");
    let state = part(program::NZCV)
        | part(program::DAIF)
        | part(program::CURRENT_EL)
        | part(program::SPSEL)
        | part(program::IL) << 20;
    // The others belong to features that programs do not use.
    let theirs = theirs.pstate & 0xf010_03df;
    if state != theirs {
        different.push(format!("pstate: {state:#x}, QEMU {theirs:#x}"));
    }
}

/// The first bytes that differ.
fn compare_memory(
    machine: &Machine,
    qemu: &mut Qemu,
    range: Range<u64>,
    different: &mut Vec<String>,
) {
    let mut ours = vec![0; (range.end - range.start) as usize];
    assert!(machine.read(range.start, &mut ours));
    let theirs = qemu.read(range.start, ours.len());
    let bytes = range.zip(ours.into_iter().zip(theirs));
    let found = bytes.filter(|(_, (ours, theirs))| ours != theirs).take(8);
    different.extend(
        found.map(|(addr, (ours, theirs))| format!("[{addr:#x}]: {ours:#x}, QEMU {theirs:#x}")),
    );
}

/// What came of several rounds.
struct Summary {
    counts: Counts,
    finished: usize,
    failures: Vec<String>,
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// Runs the programs with these seeds, several at a time.
fn compare(model: Model, seeds: Range<u64>) -> Summary {
    const WORKERS: u64 = 4;
    let mut all = Summary {
        counts: Counts::new(),
        finished: 0,
        failures: vec![],
    };
    let parts: Vec<Vec<_>> = std::thread::scope(|scope| {
        let work = |worker| {
            let seeds = seeds.clone().filter(move |seed| seed % WORKERS == worker);
            scope.spawn(move || {
                let mut qemu = Qemu::start(model.name(), 1, Gic::V2);
                let run = |seed| {
                    let mut round = Round::new(model, &mut qemu, seed);
                    let result = round.run();
                    let result = result
                        .map_err(|text| format!("{} with seed {seed}:\n  {text}", model.name()));
                    (result, round.counts)
                };
                seeds.map(run).collect()
            })
        };
        let workers: Vec<_> = (0..WORKERS).map(work).collect();
        let join = |worker: std::thread::ScopedJoinHandle<_>| worker.join().unwrap();
        workers.into_iter().map(join).collect()
    });
    for (result, counts) in parts.into_iter().flatten() {
        all.counts.add(&counts);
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

/// Every fault status that an access can have, with each level at which it can occur.
fn statuses(kind: Kind) -> impl Iterator<Item = u64> {
    // Size of an address, no translation, not accessed, not allowed, nothing there, and
    // no table there. An entry of the first level is always for a table.
    let levels = [(0x00, 0), (0x04, 0), (0x08, 1), (0x0c, 1), (0x14, 0)];
    let by_level = levels.into_iter();
    let by_level = by_level.flat_map(|(status, first)| (first..4).map(move |i| status + i));
    // A program counter that is not aligned is an exception of its own.
    let aligned = (kind != Kind::Fetch).then_some(0x21);
    by_level.chain([0x10]).chain(aligned)
}

#[test]
#[ignore = "needs qemu-system-aarch64"]
fn random_programs() {
    let first = number("LEMU_SEED").unwrap_or(1);
    let rounds = number("LEMU_ROUNDS").unwrap_or(1000);
    let seeds = first..first + rounds;
    let mut counts = Counts::new();
    let mut failures = vec![];
    for model in [Model::A57, Model::A76] {
        let summary = compare(model, seeds.clone());
        println!(
            "{}: {} of {rounds} programs reached their end, {} instructions were not compared: {:?}",
            model.name(),
            summary.finished,
            summary.counts.skipped,
            summary.counts.differences
        );
        counts.add(&summary.counts);
        assert!(
            !summary.failures.is_empty() || summary.finished as u64 * 10 >= rounds * 9,
            "too many programs ended early"
        );
        failures.extend(summary.failures);
    }
    println!("aborts: {:x?}", counts.aborts);
    println!(
        "uses of floating point and vectors by level and FPEN: {:?}",
        counts.uses
    );
    let happened = [false, true].map(|lanes| {
        let (flags, others) = (counts.happened.flags(lanes), counts.happened.others(lanes));
        [flags, others].concat()
    });
    println!("instructions with numbers: {:?}", happened[0]);
    println!("instructions with numbers in lanes: {:?}", happened[1]);
    let lanes = counts.happened.lanes();
    println!(
        "instructions on lanes, {} cases:\n{}",
        lanes.len(),
        numbers::lines(&lanes)
    );
    println!(
        "aborts of 16 bytes at a multiple of 8: {}",
        counts.half_aligned
    );
    let moving = TABLE.iter().zip(&counts.moved);
    let moving = moving.filter(|(row, _)| row.op.structure().is_some_and(|s| s.moves_base));
    println!("structures that moved their base by their size and by a register:");
    for (row, count) in moving.clone() {
        println!("  {} {:#010x}: {count:?}", row.name, row.bits);
    }
    println!(
        "loads of structures that faulted behind their first element: {}",
        counts.half_loaded
    );
    println!(
        "words without an instruction of floating point and vectors, and of SVE: {:?}",
        counts.undefined
    );
    let shown = failures.iter().take(6).cloned().collect::<Vec<_>>();
    assert!(
        failures.is_empty(),
        "{} programs differ\n{}",
        failures.len(),
        shown.join("\n")
    );
    let rare = TABLE.iter().zip(&counts.completed).filter(|(row, count)| {
        // With fewer rounds, chance decides.
        rounds >= 1000 && **count < 20 && !may_be_rare(row.op)
    });
    let rare: Vec<_> = rare
        .map(|(row, count)| format!("{} {:#010x}: {count}", row.name, row.bits))
        .collect();
    let completed = TABLE.iter().zip(&counts.completed);
    let least = completed.filter(|(row, _)| !may_be_rare(row.op));
    let least = least.map(|(_, count)| count).min().unwrap();
    println!("each row that can complete did so at least {least} times");
    assert!(rare.is_empty(), "seldom completed:\n{}", rare.join("\n"));

    let mut rare = vec![];
    for kind in [Kind::Fetch, Kind::Load, Kind::Store] {
        for status in statuses(kind) {
            let count = counts.aborts.get(&(kind, status)).copied().unwrap_or(0);
            if rounds >= 1000 && count < 20 {
                rare.push(format!("{kind:?} with the status {status:#x}: {count}"));
            }
        }
    }
    for level in 0..2 {
        for allowed in 0..4 {
            for kind in [Use::Control, Use::Memory, Use::Numbers, Use::Lanes] {
                let case = (level, allowed, kind);
                let count = counts.uses.get(&case).copied().unwrap_or(0);
                if rounds >= 1000 && count < 20 {
                    rare.push(format!("EL{level} with FPEN {allowed}, {kind:?}: {count}"));
                }
            }
        }
    }
    if rounds >= 1000 {
        rare.extend(numbers::rare(&happened.concat(), 20));
        rare.extend(numbers::rare(&lanes, 20));
    }
    if rounds >= 1000 && counts.half_aligned < 20 {
        rare.push(format!(
            "16 bytes at a multiple of 8: {}",
            counts.half_aligned
        ));
    }
    for (row, count) in moving {
        if rounds >= 1000 && count.iter().any(|&count| count < 20) {
            let (name, bits) = (row.name, row.bits);
            rare.push(format!("the base of {name} {bits:#010x} moved: {count:?}"));
        }
    }
    if rounds >= 1000 && counts.half_loaded < 20 {
        rare.push(format!(
            "a structure loaded in part: {}",
            counts.half_loaded
        ));
    }
    for (count, least) in counts.undefined.into_iter().zip([500, 100]) {
        if rounds >= 1000 && count < least {
            rare.push(format!("words without an instruction: {count} of {least}"));
        }
    }
    assert!(rare.is_empty(), "seldom happened:\n{}", rare.join("\n"));
}
