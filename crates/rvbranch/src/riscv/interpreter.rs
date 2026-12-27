//! The [`Hart`] whose values are numbers.

use super::{
    Exception, Machine,
    csr::{MACHINE, MCAUSE, MEPC, MIE, MPIE, MPP, MSTATUS, MTVAL, USER},
    device::{Device, Loaded, Stored},
    inst::{Alu, CsrOp, Inst, System, Test, Width},
    machine::{Ebreak, Misaligned},
    semantics::{Hart, execute},
};
use crate::{Access, AccessKind, Observer, Stop, Trap, Wait};

/// Entries of the decode cache.
const DECODED: usize = 4096;

/// Why an instruction did not complete normally.
pub(super) enum Break {
    Exception(Trap),
    /// The outside answered with an error, which has been taken from the
    /// answers.
    BusError(Trap),
    Wait(Wait),
    Halt(u64),
}

fn exception(cause: u64, value: u64) -> Break {
    Break::Exception(Trap {
        interrupt: false,
        cause,
        value,
    })
}

fn bus_error(cause: u64, value: u64) -> Break {
    Break::BusError(Trap {
        interrupt: false,
        cause,
        value,
    })
}

struct Active<'a, O, const RV64: bool> {
    machine: &'a mut Machine,
    observer: &'a mut O,
    raw: u32,
    len: u8,
    /// Where to continue.
    next: u64,
    /// Whether the observer has heard of this instruction. It does so before
    /// the first effect: until then the step can still stop the machine.
    reported: bool,
}

impl Machine {
    #[inline(always)]
    pub(super) fn interpret<O: Observer<Self>, const RV64: bool>(
        &mut self,
        limit: u64,
        observer: &mut O,
    ) -> Stop<Exception> {
        // Held outside the machine, so that instructions can be borrowed from
        // it while they change the machine.
        let mut decoded = std::mem::take(&mut *self.decoded);
        let end = self.steps.saturating_add(limit);
        let stop = loop {
            if observer.stop(self) {
                break Stop::Met;
            }
            if let Some(code) = self.halted {
                break Stop::Halted(code);
            }
            if self.steps == end {
                break Stop::Limit;
            }
            if let Err(stop) = self.advance::<O, RV64>(&mut decoded, observer) {
                break stop;
            }
            self.steps += 1;
        };
        *self.decoded = decoded;
        stop
    }

    /// Everything a step does except counting it.
    #[inline(always)]
    fn advance<O: Observer<Self>, const RV64: bool>(
        &mut self,
        decoded: &mut Vec<(u64, Inst)>,
        observer: &mut O,
    ) -> Result<(), Stop<Exception>> {
        if self.steps >= *self.quiet_until
            && let Some(cause) = self.awake()?
        {
            let trap = Trap {
                interrupt: true,
                cause: cause.into(),
                value: 0,
            };
            self.injected &= !(1 << cause);
            self.enter_trap(trap);
            self.report_trap(trap, observer);
            return Ok(());
        }
        let pc = self.pc;
        let fault = |cause, value| Trap {
            interrupt: false,
            cause,
            value,
        };
        let Some(raw) = self.fetch(pc) else {
            let absent = self.first_absent(pc, 4);
            return self.raise(fault(1, absent), observer);
        };
        // The slot follows from the address, which is known before the
        // encoding is; comparing the encoding keeps modified code correct. One
        // is added so that nothing matches a slot that was never filled.
        let tag = u64::from(raw) + 1;
        let slot = pc as usize / 2 % DECODED;
        if decoded.get(slot).is_none_or(|entry| entry.0 != tag) && !self.decode(raw, slot, decoded)
        {
            return self.raise(fault(2, raw.into()), observer);
        }
        let inst = &decoded[slot].1;
        let next = pc.wrapping_add(inst.len.into());
        let mut hart = Active::<O, RV64> {
            machine: self,
            observer,
            raw,
            len: inst.len,
            reported: false,
            next: if RV64 { next } else { u64::from(next as u32) },
        };
        let result = execute(&mut hart, inst);
        match result {
            Ok(()) => {
                hart.report();
                self.pc = hart.next;
            }
            Err(ref stop @ (Break::Exception(trap) | Break::BusError(trap))) => {
                let reported = hart.reported;
                if !self.enter_trap(trap) {
                    if matches!(stop, Break::BusError(_)) {
                        self.answers.push_front(None);
                    }
                    return Err(Stop::Fault(Exception(trap)));
                }
                if !reported {
                    observer.fetch(pc, raw, inst.len);
                }
                self.report_trap(trap, observer);
            }
            Err(Break::Wait(wait)) => return Err(Stop::Waiting(wait)),
            Err(Break::Halt(code)) => {
                hart.report();
                self.halted = Some(code);
            }
        }
        Ok(())
    }

    /// The interrupt to take now, unless the hart sleeps.
    #[cold]
    fn awake(&mut self) -> Result<Option<u8>, Stop<Exception>> {
        if self.asleep {
            return Err(Stop::Waiting(Wait::Interrupt));
        }
        Ok(self.due_interrupt())
    }

    /// The first of the bytes from `addr` that is not in RAM, where an access
    /// to them fails.
    #[cold]
    fn first_absent(&self, addr: u64, len: u8) -> u64 {
        let absent = |at: &u64| !crate::Computer::read(self, *at, &mut [0]);
        let bytes = (0..u64::from(len)).map(|i| addr.wrapping_add(i));
        bytes.into_iter().find(absent).unwrap_or(addr)
    }

    /// Fills a slot. False if there is no such instruction.
    #[cold]
    fn decode(&self, raw: u32, slot: usize, decoded: &mut Vec<(u64, Inst)>) -> bool {
        if raw & 3 != 3 && !self.compressed {
            return false;
        }
        let Some(inst) = Inst::decode(raw, self.xlen) else {
            return false;
        };
        if decoded.is_empty() {
            decoded.resize(DECODED, (0, inst));
        }
        decoded[slot] = (u64::from(raw) + 1, inst);
        true
    }

    #[cold]
    fn raise<O: Observer<Self>>(
        &mut self,
        trap: Trap,
        observer: &mut O,
    ) -> Result<(), Stop<Exception>> {
        if !self.enter_trap(trap) {
            return Err(Stop::Fault(Exception(trap)));
        }
        self.report_trap(trap, observer);
        Ok(())
    }

    /// Reports a trap that was entered, and the registers that it wrote.
    #[cold]
    fn report_trap<O: Observer<Self>>(&self, trap: Trap, observer: &mut O) {
        observer.trap(trap, self.pc);
        let c = &self.csrs;
        let written = [
            (MSTATUS, c.mstatus),
            (MEPC, c.mepc),
            (MCAUSE, c.mcause),
            (MTVAL, c.mtval),
        ];
        for (csr, value) in written {
            observer.control(csr, value);
        }
    }

    /// The instruction at `pc`; a compressed one has zeros above it.
    #[inline(always)]
    pub(super) fn fetch(&self, pc: u64) -> Option<u32> {
        let Some(offset) = self.ram[0].offset(pc, 4) else {
            return self.fetch_elsewhere(pc);
        };
        let raw = u32::from_le_bytes(self.ram[0].get(offset));
        Some(if raw & 3 == 3 { raw } else { raw & 0xffff })
    }

    #[cold]
    fn fetch_elsewhere(&self, pc: u64) -> Option<u32> {
        let mut bytes = [0; 4];
        if !crate::Computer::read(self, pc, &mut bytes[..2]) {
            return None;
        }
        if bytes[0] & 3 == 3 && !crate::Computer::read(self, pc, &mut bytes) {
            return None;
        }
        Some(u32::from_le_bytes(bytes))
    }
}

/// Sign-extends the low `size` bytes.
#[inline(always)]
fn extend(value: u64, size: u8) -> u64 {
    match size {
        1 => value as i8 as u64,
        2 => value as i16 as u64,
        4 => value as i32 as u64,
        _ => value,
    }
}

fn low(value: u64, size: u8) -> u64 {
    value & u64::MAX >> (64 - 8 * u32::from(size))
}

impl<O: Observer<Machine>, const RV64: bool> Active<'_, O, RV64> {
    /// The observer, which has heard of this instruction.
    #[inline(always)]
    fn report(&mut self) -> &mut O {
        if !self.reported {
            self.reported = true;
            self.observer.fetch(self.machine.pc, self.raw, self.len);
        }
        self.observer
    }

    #[inline(always)]
    fn canonical(value: u64) -> u64 {
        if RV64 { value } else { u64::from(value as u32) }
    }

    #[inline(always)]
    fn read(&mut self, addr: u64, size: u8) -> Result<u64, Break> {
        let ram = &self.machine.ram[0];
        let Some(offset) = ram.offset(addr, size.into()) else {
            return self.read_elsewhere(addr, size);
        };
        let value = match size {
            1 => ram.get::<1>(offset)[0].into(),
            2 => u16::from_le_bytes(ram.get(offset)).into(),
            4 => u32::from_le_bytes(ram.get(offset)).into(),
            _ => u64::from_le_bytes(ram.get(offset)),
        };
        self.report().access(Access {
            addr,
            value,
            size,
            kind: AccessKind::Load,
        });
        Ok(value)
    }

    #[inline(never)]
    fn read_elsewhere(&mut self, addr: u64, size: u8) -> Result<u64, Break> {
        let mut bytes = [0; 8];
        if crate::Computer::read(self.machine, addr, &mut bytes[..size.into()]) {
            let value = u64::from_le_bytes(bytes);
            self.report().access(Access {
                addr,
                value,
                size,
                kind: AccessKind::Load,
            });
            return Ok(value);
        }
        let time = self.machine.time();
        let found = self
            .machine
            .devices
            .iter_mut()
            .find(|(range, _)| range.contains(&addr) && u64::from(size) <= range.end - addr);
        let Some((range, device)) = found else {
            return Err(exception(5, self.machine.first_absent(addr, size)));
        };
        let (value, kind) = match device.load(addr - range.start, size, time) {
            Loaded::Value(value) => (value, AccessKind::DeviceLoad),
            Loaded::Ask => match self.machine.answers.pop_front() {
                Some(Some(value)) => (low(value, size), AccessKind::Input),
                Some(None) => return Err(bus_error(5, addr)),
                None => return Err(Break::Wait(Wait::Answer { addr, size })),
            },
            Loaded::Fault => return Err(exception(5, addr)),
        };
        self.machine.reconsider_interrupts();
        self.report().access(Access {
            addr,
            value,
            size,
            kind,
        });
        Ok(value)
    }

    #[inline(always)]
    fn write(&mut self, addr: u64, size: u8, value: u64, agreed: bool) -> Result<(), Break> {
        let ram = &mut self.machine.ram[0];
        let Some(offset) = ram.offset(addr, size.into()) else {
            return self.write_elsewhere(addr, size, value, agreed);
        };
        match size {
            1 => ram.set(offset, [value as u8]),
            2 => ram.set(offset, (value as u16).to_le_bytes()),
            4 => ram.set(offset, (value as u32).to_le_bytes()),
            _ => ram.set(offset, value.to_le_bytes()),
        }
        self.report().access(Access {
            addr,
            value: low(value, size),
            size,
            kind: AccessKind::Store,
        });
        Ok(())
    }

    #[inline(never)]
    fn write_elsewhere(
        &mut self,
        addr: u64,
        size: u8,
        value: u64,
        agreed: bool,
    ) -> Result<(), Break> {
        let value = low(value, size);
        let bytes = value.to_le_bytes();
        if crate::Computer::write(self.machine, addr, &bytes[..size.into()]) {
            self.report().access(Access {
                addr,
                value,
                size,
                kind: AccessKind::Store,
            });
            return Ok(());
        }
        let time = self.machine.time();
        let found = self
            .machine
            .devices
            .iter_mut()
            .find(|(range, _)| range.contains(&addr) && u64::from(size) <= range.end - addr);
        let Some((range, device)) = found else {
            return Err(exception(7, self.machine.first_absent(addr, size)));
        };
        let answers = &mut self.machine.answers;
        if matches!(device, Device::External) && !agreed && answers.front() == Some(&None) {
            answers.pop_front();
            return Err(bus_error(7, addr));
        }
        let stored = device.store(addr - range.start, size, value, time);
        let mut kind = AccessKind::DeviceStore;
        match stored {
            Stored::Done => {}
            Stored::Print(byte) => {
                self.machine.output.push(byte);
                kind = AccessKind::Output;
            }
            Stored::SetTime(new) => {
                let clock = self.machine.clock.wrapping_add(new.wrapping_sub(time));
                self.machine.clock = clock;
            }
            Stored::Halt(_) => {}
            Stored::Fault => return Err(exception(7, addr)),
        }
        self.machine.reconsider_interrupts();
        self.report().access(Access {
            addr,
            value,
            size,
            kind,
        });
        match stored {
            Stored::Halt(code) => Err(Break::Halt(code)),
            _ => Ok(()),
        }
    }

    #[inline(always)]
    fn traps_misaligned(&self, addr: u64, size: u8) -> bool {
        addr & (u64::from(size) - 1) != 0 && self.machine.misaligned == Misaligned::Trap
    }

    /// Atomics must be aligned; `cause` is the exception if not.
    fn aligned(addr: u64, size: u8, cause: u64) -> Result<(), Break> {
        if addr.is_multiple_of(size.into()) {
            Ok(())
        } else {
            Err(exception(cause, addr))
        }
    }

    fn illegal<T>(&self) -> Result<T, Break> {
        Err(exception(2, self.raw.into()))
    }
}

impl<O: Observer<Machine>, const RV64: bool> Hart for Active<'_, O, RV64> {
    type Value = u64;
    type Stop = Break;

    #[inline(always)]
    fn constant(&mut self, value: i64) -> u64 {
        Self::canonical(value as u64)
    }
    #[inline(always)]
    fn register(&mut self, index: u8) -> u64 {
        self.machine.regs[usize::from(index & 31)]
    }
    #[inline(always)]
    fn set_register(&mut self, index: u8, value: u64) {
        if index != 0 {
            self.machine.regs[usize::from(index & 31)] = value;
            self.report().register(index, value);
        }
    }
    #[inline(always)]
    fn relative(&mut self, offset: i64) -> u64 {
        Self::canonical(self.machine.pc.wrapping_add_signed(offset))
    }
    #[inline(always)]
    fn compute(&mut self, f: Alu, width: Width, a: u64, b: u64) -> u64 {
        if !RV64 {
            f.on_u32(a as u32, b as u32).into()
        } else if width == Width::Word {
            extend(f.on_u32(a as u32, b as u32).into(), 4)
        } else {
            f.on_u64(a, b)
        }
    }

    #[inline(always)]
    fn branch(&mut self, test: Test, a: u64, b: u64, offset: i64) -> Result<(), Break> {
        let wide = |value| if RV64 { value } else { extend(value, 4) };
        if test.holds(wide(a), wide(b)) {
            let target = self.relative(offset);
            self.jump(target)?;
        }
        Ok(())
    }
    #[inline(always)]
    fn jump(&mut self, target: u64) -> Result<(), Break> {
        let target = target & !1;
        if target & 2 != 0 && !self.machine.compressed {
            return Err(exception(0, target));
        }
        self.next = target;
        Ok(())
    }

    #[inline(always)]
    fn load(&mut self, addr: u64, size: u8, signed: bool) -> Result<u64, Break> {
        if self.traps_misaligned(addr, size) {
            return Err(exception(4, addr));
        }
        let value = self.read(addr, size)?;
        Ok(if signed {
            Self::canonical(extend(value, size))
        } else {
            value
        })
    }
    #[inline(always)]
    fn store(&mut self, addr: u64, size: u8, value: u64) -> Result<(), Break> {
        if self.traps_misaligned(addr, size) {
            return Err(exception(6, addr));
        }
        self.write(addr, size, value, false)
    }
    fn load_reserved(&mut self, addr: u64, size: u8) -> Result<u64, Break> {
        Self::aligned(addr, size, 4)?;
        let value = self.load(addr, size, true)?;
        self.machine.reservation = Some((addr, size));
        Ok(value)
    }
    fn store_conditional(&mut self, addr: u64, size: u8, value: u64) -> Result<u64, Break> {
        Self::aligned(addr, size, 6)?;
        let held = self.machine.reservation == Some((addr, size));
        if held {
            self.write(addr, size, value, false)?;
        }
        self.machine.reservation = None;
        Ok(u64::from(!held))
    }
    fn amo(&mut self, f: Alu, addr: u64, size: u8, value: u64) -> Result<u64, Break> {
        Self::aligned(addr, size, 6)?;
        let mut devices = self.machine.devices.iter();
        if devices.any(|(range, device)| range.contains(&addr) && !device.has_atomics()) {
            return Err(exception(7, addr));
        }
        // An atomic access that fails is a failed store, also in its read.
        let old = self.read(addr, size).map_err(|stop| match stop {
            Break::Exception(trap) => exception(7, trap.value),
            Break::BusError(trap) => bus_error(7, trap.value),
            stop => stop,
        })?;
        let new = match size {
            4 => f.on_u32(old as u32, value as u32).into(),
            _ => f.on_u64(old, value),
        };
        // The outside has agreed to the whole access with its answer.
        self.write(addr, size, new, true)?;
        Ok(Self::canonical(extend(old, size)))
    }

    fn csr(&mut self, csr: u16, change: Option<(CsrOp, u64)>) -> Result<u64, Break> {
        let machine = &mut *self.machine;
        let read_only = csr >> 10 == 3;
        if u16::from(machine.privilege) < csr >> 8 & 3 || read_only && change.is_some() {
            return self.illegal();
        }
        // Lower levels see only the counters that machine mode shares.
        let counter = 1u64.checked_shl(u32::from(csr) & 0x1f).unwrap_or(0);
        let hidden = machine.privilege < MACHINE && machine.csrs.mcounteren & counter == 0;
        if csr >> 8 == 0xc && hidden {
            return self.illegal();
        }
        let Some(old) = machine.csr(csr) else {
            return self.illegal();
        };
        if let Some((op, operand)) = change {
            let new = match op {
                CsrOp::Write => operand,
                CsrOp::Set => old | operand,
                CsrOp::Clear => old & !operand,
            };
            // The next instruction reads what was written, so this one does not
            // count.
            machine.set_csr_at(machine.steps + 1, csr, new);
            self.report().control(csr, new);
        }
        Ok(old)
    }

    fn system(&mut self, system: System) -> Result<(), Break> {
        let machine = &mut *self.machine;
        match system {
            // One hart sees its own accesses in order, and instructions are
            // always fetched from memory.
            System::Fence | System::FenceI => {}
            System::Ecall => return Err(exception(8 + u64::from(machine.privilege), 0)),
            System::Ebreak => {
                return Err(match machine.ebreak {
                    Ebreak::Halt => Break::Halt(machine.regs[10]),
                    Ebreak::Trap => exception(3, machine.pc),
                });
            }
            System::Mret if machine.privilege == MACHINE => {
                let c = &mut machine.csrs;
                let level = (c.mstatus & MPP) >> 11;
                let enabled = c.mstatus & MPIE != 0;
                c.mstatus &= !(MIE | MPP);
                c.mstatus |= MPIE | (u64::from(enabled) * MIE);
                if level as u8 != MACHINE {
                    c.mstatus &= !(1 << 17);
                }
                machine.privilege = if level == 0 { USER } else { MACHINE };
                self.next = c.mepc;
                let mstatus = c.mstatus;
                machine.reconsider_interrupts();
                self.report().control(MSTATUS, mstatus);
            }
            System::Wfi => {
                if machine.privilege < MACHINE && machine.csrs.mstatus & 1 << 21 != 0 {
                    return self.illegal();
                }
                machine.sleep();
            }
            System::Mret | System::Sret | System::SfenceVma => return self.illegal(),
        }
        Ok(())
    }
}
