use lemu::{
    Access, AccessKind, Computer, Inspect, Step, Stop, Trap, Wait,
    riscv::{
        Config, Exception, Input, Machine, Xlen,
        inst::{Inst, Op},
        instruction_len,
    },
};
use std::fmt;

/// What a design says one completed step did. A field that is `None` is not
/// known, and not compared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Claim {
    pub pc: Option<u64>,
    /// The instruction; of a compressed one the low 16 bits count.
    pub inst: Option<u32>,
    /// The register written and its value, or that none was. Writing `x0` is
    /// writing none. Floating point registers have the numbers from 32.
    pub register: Option<Option<(u8, u64)>>,
    /// Loads and stores in order. The value of a load from a device is what the
    /// device answered, and the reference takes it from here.
    pub accesses: Option<Vec<Access>>,
    /// The exception raised or interrupt taken, or that there was none. An
    /// interrupt is an input: the reference takes it now or explains why it
    /// could not.
    pub trap: Option<Option<Cause>>,
    /// Address of the next instruction.
    pub next: Option<u64>,
    /// The register `fflags` after the step.
    pub fflags: Option<u8>,
}

/// A trap as a design reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cause {
    pub interrupt: bool,
    /// Without the bit that marks interrupts in `mcause`.
    pub cause: u64,
    /// What `mtval` got, if the design has it.
    pub value: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Pc,
    Inst,
    Register,
    Access,
    Trap,
    Next,
    Fflags,
}

/// Where a design and the reference disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// The step as it should have been. `None` if the reference could not make
    /// one; it is then still before the instruction.
    pub step: Option<Step>,
    pub fields: Vec<Field>,
    /// The instruction and every difference, for people.
    pub report: String,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.report)
    }
}

impl std::error::Error for Mismatch {}

/// A machine that follows a design.
#[derive(Clone)]
pub struct Reference {
    pub machine: Machine,
    /// Whether the floating point registers of the design have 32 bits: it has F
    /// without D. The upper halves of those of the machine are not compared then.
    pub single_only: bool,
}

const FFLAGS: u16 = 0x001;
const SSTATUS: u16 = 0x100;
const MSTATUS: u16 = 0x300;
/// Floating point in both: 0 if it is off, 3 if its registers have changed.
const FS: u64 = 3 << 13;

const LOAD_FAULT: u64 = 5;
const STORE_FAULT: u64 = 7;

/// Registers that count time, show interrupt lines, or identify the design.
/// Their values do not follow from the instructions, so a read of one is an
/// input.
fn is_external(csr: u16) -> bool {
    matches!(csr, 0x301 | 0x344 | 0xf11..=0xf15 | 0xb00 | 0xb02 | 0xb80 | 0xb82 | 0xc00..=0xc02 | 0xc80..=0xc82)
}

/// Whether a design says that its store-conditional failed. If the result is
/// not reported or thrown away, only the missing store tells.
fn claims_failed_store(claim: &Claim) -> bool {
    match claim.register {
        Some(Some((_, failed))) => failed != 0,
        _ => claim.accesses.as_ref().is_some_and(Vec::is_empty),
    }
}

/// Whether a step put the value of such a register into another one.
fn reads_external(step: &Step, xlen: Xlen) -> bool {
    let inst = step.inst.and_then(|(raw, _)| Inst::decode(raw, xlen));
    !step.registers.is_empty()
        && inst.is_some_and(|inst| {
            matches!(inst.op, Op::Csr(_) | Op::CsrImm(_)) && is_external(inst.imm as u16)
        })
}

/// The flags with the letters of the specification.
fn flags_text(flags: u8) -> String {
    let names = [(16, "NV"), (8, "DZ"), (4, "OF"), (2, "UF"), (1, "NX")];
    let raised = names.iter().filter(|(bit, _)| flags & bit != 0);
    let raised: Vec<_> = raised.map(|(_, name)| *name).collect();
    if raised.is_empty() {
        "none".into()
    } else {
        format!("{flags:#04x} ({})", raised.join(" "))
    }
}

fn is_store(access: &Access) -> bool {
    use AccessKind::{DeviceStore, Output, Store};
    matches!(access.kind, Store | DeviceStore | Output)
}

impl Reference {
    /// `config.devices` should all be [`Device::External`]: their registers are
    /// in the design.
    ///
    /// [`Device::External`]: lemu::riscv::Device::External
    pub fn new(config: Config) -> Result<Self, String> {
        Ok(Self {
            machine: Machine::new(config)?,
            single_only: false,
        })
    }

    /// Makes the step that the design has completed and compares. After a
    /// mismatch the reference has made the step as it should have been.
    pub fn check(&mut self, claim: &Claim) -> Result<Step, Box<Mismatch>> {
        let before = self.machine.pc();
        let step = match claim.trap {
            Some(Some(cause)) if cause.interrupt => self.interrupt(cause.cause),
            Some(Some(cause)) if matches!(cause.cause, LOAD_FAULT | STORE_FAULT) => {
                self.access_fault(claim, cause.cause)
            }
            _ => self.execute(claim),
        };
        let step = step.map_err(|(fields, reason)| {
            Box::new(Mismatch {
                step: None,
                fields,
                report: format!("{}\n  {reason}", self.describe(before, None)),
            })
        })?;
        let step = self.adopt_external(claim, step);
        if claim.register.is_none() && reads_external(&step, self.machine.xlen()) {
            let raw = step.inst.map(|inst| inst.0);
            return Err(Box::new(Mismatch {
                report: format!(
                    "{}\n  reads a register whose value the design decides; \
                     it must report the register, to tell what it got",
                    self.describe(before, raw)
                ),
                fields: vec![Field::Register],
                step: Some(step),
            }));
        }
        let differences = self.compare(claim, &step);
        if differences.is_empty() {
            return Ok(step);
        }
        let mut report = self.describe(before, step.inst.map(|inst| inst.0));
        for (_, what, design, reference) in &differences {
            report +=
                &format!("\n  {what:<9} design    {design}\n            reference {reference}");
        }
        Err(Box::new(Mismatch {
            fields: differences.iter().map(|difference| difference.0).collect(),
            step: Some(step),
            report,
        }))
    }

    /// Compares all registers, for designs that show them. `registers` may be
    /// the first 16 or 32 only; those for floating point follow.
    pub fn check_registers(&self, registers: &[u64]) -> Result<(), String> {
        let names = self.machine.isa().registers;
        if registers.len() > names.len() {
            let (design, own) = (registers.len(), names.len());
            return Err(format!("the reference has {own} registers, not {design}"));
        }
        let differences: Vec<_> = (0..)
            .zip(names)
            .zip(registers)
            .map(|((index, name), &design)| {
                let reference = self.machine.register(index);
                (name, self.held(index, design), self.held(index, reference))
            })
            .filter(|(_, design, reference)| design != reference)
            .map(|(name, design, reference)| {
                format!("  {name:<9} design {design}  reference {reference}")
            })
            .collect();
        if differences.is_empty() {
            Ok(())
        } else {
            Err(differences.join("\n"))
        }
    }

    fn execute(&mut self, claim: &Claim) -> Result<Step, (Vec<Field>, String)> {
        // A design may let any store-conditional fail.
        if claims_failed_store(claim) && self.next_is_store_conditional() {
            self.machine.cancel_reservation();
        }
        if self.claims_changed_floats(claim) {
            let mstatus = self.machine.control(MSTATUS).unwrap_or(0);
            self.machine.set_control(MSTATUS, mstatus | FS);
        }
        loop {
            match Step::take(&mut self.machine) {
                Ok(step) => return Ok(step),
                Err(Stop::Waiting(Wait::Answer { addr, size })) => {
                    let answer = self.answer(claim, addr, size)?;
                    if !self.machine.send(Input::Answer(answer)) {
                        return Err((vec![], format!("nothing answers a read from {addr:#x}")));
                    }
                }
                // WFI may end for any reason, so a design may go on.
                Err(Stop::Waiting(Wait::Interrupt)) => self.machine.set_pc(self.machine.pc()),
                Err(Stop::Fault(trap)) => return Err((vec![Field::Trap], self.no_handler(trap))),
                Err(stop) => return Err((vec![], format!("the reference cannot go on: {stop:?}"))),
            }
        }
    }

    /// The design raised an access fault: by itself, or because a device
    /// answered with an error. The machine takes that answer only if it is
    /// needed and explains the fault; otherwise it executes the instruction.
    fn access_fault(&mut self, claim: &Claim, cause: u64) -> Result<Step, (Vec<Field>, String)> {
        for bus_error in [false, true] {
            // Tried on a copy, because an error that nothing takes would wait
            // for a later access.
            let mut machine = self.machine.snapshot().fork();
            // It may sleep, and WFI may end for any reason.
            machine.set_pc(machine.pc());
            if bus_error && !machine.send(Input::BusError) {
                break;
            }
            match Step::take(&mut machine) {
                Ok(step) if step.trap.is_some_and(|t| !t.interrupt && t.cause == cause) => {
                    self.machine = machine;
                    return Ok(step);
                }
                Err(Stop::Fault(trap)) if trap.0.cause == cause => {
                    return Err((vec![Field::Trap], self.no_handler(trap)));
                }
                _ => {}
            }
        }
        self.execute(claim)
    }

    fn next_is_store_conditional(&self) -> bool {
        self.next()
            .is_some_and(|inst| matches!(inst.op, Op::StoreConditional { .. }))
    }

    /// Whether a design reads from `mstatus` or `sstatus` that floating point has changed. It
    /// may say so although nothing has, or know no other state but off.
    fn claims_changed_floats(&self, claim: &Claim) -> bool {
        let reads = |inst: Inst| {
            matches!(inst.op, Op::Csr(_) | Op::CsrImm(_))
                && matches!(inst.imm as u16, SSTATUS | MSTATUS)
        };
        matches!(claim.register, Some(Some((_, value))) if value & FS == FS)
            && self.machine.control(MSTATUS).unwrap_or(0) & FS != 0
            && self.next().is_some_and(reads)
    }

    fn next(&self) -> Option<Inst> {
        Inst::decode(self.code(self.machine.pc())?, self.machine.xlen())
    }

    /// The instruction at `pc` in the present address space. Its halves may be
    /// in different pages.
    fn code(&self, pc: u64) -> Option<u32> {
        let half = |addr| {
            let mut bytes = [0; 2];
            let place = self.machine.page(addr)?.addr;
            let read = self.machine.read(place, &mut bytes);
            read.then(|| u16::from_le_bytes(bytes))
        };
        let low = half(pc)?;
        let high = match instruction_len(low) {
            2 => 0,
            _ => half(pc.wrapping_add(2))?,
        };
        Some(u32::from(high) << 16 | u32::from(low))
    }

    /// What the device gave the design.
    fn answer(&self, claim: &Claim, addr: u64, size: u8) -> Result<u64, (Vec<Field>, String)> {
        let loads = claim.accesses.as_deref();
        match loads.map(|all| all.iter().find(|access| !is_store(access))) {
            Some(Some(load)) => Ok(load.value),
            Some(None) => Err((
                vec![Field::Access],
                format!("reads {size} bytes from the device at {addr:#x}; the design read nothing"),
            )),
            // The loaded value is all that is known. The machine keeps the bits
            // that the access has.
            None => match claim.register {
                Some(Some((_, value))) => Ok(value),
                _ => Err((
                    vec![],
                    format!(
                        "reads {size} bytes from the device at {addr:#x}; \
                         the design must report the access or the register, to tell what it got"
                    ),
                )),
            },
        }
    }

    fn no_handler(&self, trap: Exception) -> String {
        format!("{trap}, and there is no handler to continue with")
    }

    fn interrupt(&mut self, cause: u64) -> Result<Step, (Vec<Field>, String)> {
        // Tried on a copy, because a refused interrupt must leave no trace.
        let mut machine = self.machine.snapshot().fork();
        let known = u8::try_from(cause)
            .is_ok_and(|cause| machine.send(Input::Interrupt { hart: 0, cause }));
        if known
            && let Ok(step) = Step::take(&mut machine)
            && step
                .trap
                .is_some_and(|trap| trap.interrupt && trap.cause == cause)
        {
            self.machine = machine;
            return Ok(step);
        }
        let csr = |number| self.machine.control(number).unwrap_or(0);
        Err((
            vec![Field::Trap],
            format!(
                "the design took interrupt {cause}, which cannot be taken here: \
                 mstatus {:#x}, mie {:#x}, privilege {}",
                csr(0x300),
                csr(0x304),
                self.machine.privilege()
            ),
        ))
    }

    /// Takes the value of a counter from the design, once it is clear that the
    /// instruction reads one into the register the design wrote.
    fn adopt_external(&mut self, claim: &Claim, mut step: Step) -> Step {
        if reads_external(&step, self.machine.xlen())
            && let [(index, value)] = &mut step.registers[..]
            && let Some(Some((claimed, theirs))) = claim.register
            && claimed == *index
        {
            self.machine.set_register(claimed, theirs);
            *value = self.machine.register(claimed);
        }
        step
    }

    fn compare(&self, claim: &Claim, step: &Step) -> Vec<(Field, &'static str, String, String)> {
        let mut found = vec![];
        let mut differ = |field, what, design: String, reference: String| {
            if design != reference {
                found.push((field, what, design, reference));
            }
        };
        let hex = |value: u64| format!("{:#010x}", self.narrow(value));
        if let Some(pc) = claim.pc {
            differ(Field::Pc, "pc", hex(pc), hex(step.pc));
        }
        if let (Some(design), Some((raw, len))) = (claim.inst, step.inst) {
            let design = if len == 2 { design & 0xffff } else { design };
            differ(Field::Inst, "encoding", hex(design.into()), hex(raw.into()));
        }
        let trap = |cause: Cause| {
            let kind = if cause.interrupt {
                "interrupt"
            } else {
                "exception"
            };
            let value = cause.value.map(|value| format!(", mtval {}", hex(value)));
            format!("{kind} {}{}", cause.cause, value.unwrap_or_default())
        };
        if let Some(claimed) = claim.trap {
            let known = claimed.is_none_or(|cause| cause.value.is_some());
            let taken = step.trap.map(
                |Trap {
                     interrupt,
                     cause,
                     value,
                 }| Cause {
                    interrupt,
                    cause,
                    value: known.then_some(value),
                },
            );
            let text = |cause: Option<Cause>| cause.map_or("none".into(), trap);
            differ(Field::Trap, "trap", text(claimed), text(taken));
        }
        if let Some(claimed) = claim.register {
            let text = |write: Option<(u8, u64)>| match write {
                Some((index, value)) if index != 0 => {
                    let names = self.machine.isa().registers;
                    let name = names.get(usize::from(index)).unwrap_or(&"?");
                    format!("{name} = {}", self.held(index, value))
                }
                _ => "none".into(),
            };
            let written = step.registers.last().copied();
            differ(Field::Register, "register", text(claimed), text(written));
        }
        if let Some(claimed) = &claim.accesses {
            let text = |accesses: &[Access]| {
                let each = accesses.iter().map(|access| {
                    let kind = if is_store(access) { "store" } else { "load" };
                    let mask = u64::MAX >> (64 - 8 * u32::from(access.size.clamp(1, 8)));
                    let (addr, value) = (hex(access.addr), access.value & mask);
                    format!("{kind} {addr}, {} bytes, {value:#x}", access.size)
                });
                let all: Vec<_> = each.collect();
                if all.is_empty() {
                    "none".into()
                } else {
                    all.join("; ")
                }
            };
            differ(Field::Access, "access", text(claimed), text(&step.accesses));
        }
        if let Some(claimed) = claim.fflags {
            let raised = self.machine.control(FFLAGS);
            let raised = raised.map_or("no such register".into(), |flags| flags_text(flags as u8));
            differ(Field::Fflags, "fflags", flags_text(claimed), raised);
        }
        if let Some(next) = claim.next {
            differ(Field::Next, "next pc", hex(next), hex(step.next));
        }
        found
    }

    fn describe(&self, pc: u64, raw: Option<u32>) -> String {
        let raw = raw.or_else(|| self.code(pc));
        let asm = raw.map(|raw| {
            lemu::riscv::disassemble(raw, pc, self.machine.xlen(), |_| None).to_string()
        });
        let asm = asm.as_deref().unwrap_or("no instruction");
        let position = self.machine.position();
        format!("step {position}, pc {pc:#010x}: {asm}")
    }

    /// What the design can hold of a value in this register, and for floating
    /// point the number.
    fn held(&self, register: u8, value: u64) -> String {
        if !self.machine.isa().is_float(register) {
            return format!("{:#010x}", self.narrow(value));
        }
        if self.single_only {
            // Text for a single needs the ones that a wider register has.
            let single = value | 0xffff_ffff << 32;
            return format!("{:#010x} ({})", value as u32, Machine::float_text(single));
        }
        format!("{value:#018x} ({})", Machine::float_text(value))
    }

    fn narrow(&self, value: u64) -> u64 {
        value & u64::MAX >> (64 - self.machine.bits())
    }
}
