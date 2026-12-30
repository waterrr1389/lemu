//! The [`Hart`] whose values are numbers.

use super::{
    cache::{Decoded, Tables},
    inst::{Alu, Exception as Call, Inst, Update, Width},
    machine::{
        ADDRESS_SIZE, ALIGNMENT, EXTERNAL, Exception, Machine, Mark, ONE_WORD, PHYSICAL_BITS, SP,
        Syndrome,
    },
    semantics::{Hart, Made, execute, execute_any, extend},
    sysreg::{
        self, CURRENT_EL, DAIF, ELR, ESR, FAR, IL, NZCV, Operation, Refusal, SCTLR, SCTLR_A,
        SCTLR_SA, SCTLR_SA0, SPSEL, SPSR,
    },
};
use crate::{Access, AccessKind, Observer, Stop, memory::PAGE};

/// Why an instruction did not complete normally. It is out of the way, so that
/// the usual result fits in a register.
type Stopped = Box<Syndrome>;
/// How a run ends.
type Ended = Box<Stop<Exception>>;

/// An exception that comes back to the instruction, unless it is asked for by
/// one.
#[cold]
fn exception(class: u64, iss: u64, far: Option<u64>) -> Stopped {
    Box::new(Syndrome {
        esr: class << 26 | ONE_WORD | iss,
        far,
        after: false,
    })
}

struct Active<'a, O> {
    machine: &'a mut Machine,
    tables: &'a mut Tables,
    observer: &'a mut O,
    /// The encoding of an instruction that is not remembered.
    raw: u32,
}

impl Machine {
    pub(super) fn interpret<O: Observer<Self>>(
        &mut self,
        limit: u64,
        observer: &mut O,
    ) -> Stop<Exception> {
        let tables = self.caches.tables.take();
        let mut tables = tables.unwrap_or_else(|| Tables::new(self.ram.pages()));
        let end = self.steps.saturating_add(limit);
        let mut hart = Active {
            machine: self,
            tables: &mut tables,
            observer,
            raw: 0,
        };
        let stop = loop {
            if hart.observer.stop(hart.machine) {
                break Stop::Met;
            }
            if hart.machine.steps == end {
                break Stop::Limit;
            }
            match hart.advance(hart.machine.core.pc) {
                Ok(next) => hart.machine.core.pc = next,
                Err(stop) => break *stop,
            }
            hart.machine.steps += 1;
        };
        self.caches.tables = Some(tables);
        stop
    }
}

#[inline(always)]
fn low(value: u64, size: u8) -> u64 {
    extend(value, size, false)
}

impl<O: Observer<Machine>> Active<'_, O> {
    /// Executes the instruction at `pc`, and says where to go on.
    #[inline(always)]
    fn advance(&mut self, pc: u64) -> Result<u64, Ended> {
        let Some(Decoded { inst, raw }) = self.decoded(pc) else {
            return self.advance_slowly(pc);
        };
        self.observer.fetch(pc, raw, 4);
        match execute(self, &inst) {
            Ok(None) => Ok(pc.wrapping_add(4)),
            Ok(Some(next)) => Ok(next),
            Err(stop) => self.raise(*stop),
        }
    }

    /// The instruction at `pc` if it is in the current page of decoded ones.
    #[inline(always)]
    fn decoded(&self, pc: u64) -> Option<Decoded> {
        // The lowest bits have to be zero, as in `here`.
        if pc & !(PAGE as u64 - 4) != self.machine.caches.here {
            return None;
        }
        self.tables.current.decoded[pc as usize % PAGE / 4]
    }

    /// The same for one that is not. Remembers it if the page is all RAM.
    #[inline(never)]
    fn advance_slowly(&mut self, pc: u64) -> Result<u64, Ended> {
        let place = match self.machine.fetch_place(pc) {
            Ok(place) => place,
            Err(syndrome) => return self.raise(syndrome),
        };
        if self.machine.core.il {
            return self.raise(*exception(0x0e, 0, None));
        }
        let Machine { ram, caches, .. } = &mut *self.machine;
        let (page, at) = (place / PAGE, place % PAGE / 4);
        if ram.is_whole(page) {
            self.tables.enter(page);
            caches.here = pc & !(PAGE as u64 - 1);
        }
        let raw = u32::from_le_bytes(ram.get(place));
        let Some(inst) = Inst::decode(raw) else {
            return self.raise(*exception(0, 0, None));
        };
        if ram.is_whole(page) {
            self.tables.insert(at, Decoded { inst, raw }, ram);
        }
        self.raw = raw;
        self.observer.fetch(pc, raw, 4);
        match execute_any(self, &inst) {
            Ok(None) => Ok(pc.wrapping_add(4)),
            Ok(Some(next)) => Ok(next),
            Err(stop) => self.raise(*stop),
        }
    }

    /// Enters the handler for an exception and reports everything that this
    /// writes.
    #[cold]
    fn raise(&mut self, syndrome: Syndrome) -> Result<u64, Ended> {
        let before = self.machine.core.spsel;
        if !self.machine.enter_exception(syndrome) {
            return Err(Box::new(Stop::Fault(Exception(syndrome.trap()))));
        }
        let handler = self.machine.core.pc;
        self.observer.trap(syndrome.trap(), handler);
        for number in [SPSR, ELR, ESR] {
            self.report_control(number);
        }
        if syndrome.far.is_some() {
            self.report_control(FAR);
        }
        for number in [DAIF, CURRENT_EL, SPSEL, IL] {
            self.report_control(number);
        }
        self.report_stack_pointer(before);
        Ok(handler)
    }

    /// Reports the present value of a system register as a write of it.
    fn report_control(&mut self, number: u16) {
        let value = self.machine.core.read(number).expect("it is in the table");
        self.observer.control(number, value);
    }

    /// Reports the stack pointer if it is another one than with this `SPSel`.
    fn report_stack_pointer(&mut self, before: u8) {
        let core = &self.machine.core;
        if core.spsel != before {
            self.observer.register(SP, core.regs[usize::from(SP)]);
        }
    }

    #[inline(always)]
    fn report(&mut self, addr: u64, size: u8, value: u64, kind: AccessKind) {
        self.observer.access(Access {
            addr,
            virt: addr,
            value: low(value, size),
            size,
            kind,
        });
    }

    /// Where in RAM the bytes of an access are. If it is `strict`, it has to be
    /// aligned in any memory, and that comes before everything else.
    #[inline(always)]
    fn locate(&self, addr: u64, size: u8, strict: bool, writes: bool) -> Result<usize, Stopped> {
        if addr & (u64::from(size) - 1) == 0
            && let Some(place) = self.machine.ram.offset(addr, size.into())
        {
            return Ok(place);
        }
        Err(self.data_abort(addr, size, strict, writes))
    }

    /// Why an access fails. Without translation all data is in Device memory,
    /// where everything has to be aligned.
    #[cold]
    #[inline(never)]
    fn data_abort(&self, addr: u64, size: u8, strict: bool, writes: bool) -> Stopped {
        let core = &self.machine.core;
        let aligned = addr & (u64::from(size) - 1) == 0;
        let enforced = strict || core.control::<SCTLR>() & SCTLR_A != 0;
        let status = if !aligned && enforced {
            ALIGNMENT
        } else if addr >> PHYSICAL_BITS != 0 {
            ADDRESS_SIZE
        } else if !aligned {
            ALIGNMENT
        } else {
            EXTERNAL
        };
        self.abort(addr, status, writes, false)
    }

    /// A data abort. `maintains` says that an instruction for caches or
    /// translations caused it.
    fn abort(&self, addr: u64, status: u64, writes: bool, maintains: bool) -> Stopped {
        // An abort at EL1 has a class of its own.
        let class = 0x24 | u64::from(self.machine.core.el);
        let iss = u64::from(maintains) << 8 | u64::from(writes) << 6 | status;
        exception(class, iss, Some(addr))
    }

    /// Reads an aligned number.
    #[inline(always)]
    fn get(&self, place: usize, size: u8) -> u64 {
        let ram = &self.machine.ram;
        match size {
            1 => ram.get::<1>(place)[0].into(),
            2 => u16::from_le_bytes(ram.get(place)).into(),
            4 => u32::from_le_bytes(ram.get(place)).into(),
            _ => u64::from_le_bytes(ram.get(place)),
        }
    }

    /// Writes an aligned number.
    #[inline(always)]
    fn put(&mut self, place: usize, size: u8, value: u64) {
        let ram = &mut self.machine.ram;
        let guarded = match size {
            1 => ram.set(place, [value as u8]),
            2 => ram.set(place, (value as u16).to_le_bytes()),
            4 => ram.set(place, (value as u32).to_le_bytes()),
            _ => ram.set(place, value.to_le_bytes()),
        };
        if guarded {
            self.tables.changed(place, size.into(), ram);
        }
    }

    /// The numbers of an atomic access with their places.
    fn numbers(place: usize, size: u8, pair: bool) -> impl Iterator<Item = (usize, usize)> {
        (0..=usize::from(pair)).map(move |i| (i, place + i * usize::from(size)))
    }

    /// Loads one or two numbers that are aligned together.
    fn get_numbers(&mut self, addr: u64, place: usize, size: u8, pair: bool) -> [u64; 2] {
        let mut values = [0; 2];
        for (i, at) in Self::numbers(place, size, pair) {
            values[i] = self.get(at, size);
            let addr = addr + i as u64 * u64::from(size);
            self.report(addr, size, values[i], AccessKind::Load);
        }
        values
    }

    /// Stores them.
    fn put_numbers(&mut self, addr: u64, place: usize, size: u8, pair: bool, values: [u64; 2]) {
        for (i, at) in Self::numbers(place, size, pair) {
            self.put(at, size, values[i]);
            let addr = addr + i as u64 * u64::from(size);
            self.report(addr, size, values[i], AccessKind::Store);
        }
    }

    /// The encoding of the instruction that is being executed.
    fn encoding(&self) -> u32 {
        match self.decoded(self.machine.core.pc) {
            Some(decoded) => decoded.raw,
            None => self.raw,
        }
    }

    /// The exception for an instruction that may not do what it wants to.
    #[cold]
    fn refuse(&mut self, refusal: Refusal) -> Stopped {
        let Refusal::Trapped = refusal else {
            return self.undefined();
        };
        let raw = u64::from(self.encoding());
        // op0, op2, op1, CRn, Rt, CRm, and whether it reads.
        let iss = (raw >> 19 & 3) << 20
            | (raw >> 5 & 7) << 17
            | (raw >> 16 & 7) << 14
            | (raw >> 12 & 15) << 10
            | (raw & 31) << 5
            | (raw >> 8 & 15) << 1
            | raw >> 21 & 1;
        exception(0x18, iss, None)
    }
}

impl<O: Observer<Machine>> Hart for Active<'_, O> {
    type Value = u64;
    type Stop = Stopped;

    #[inline(always)]
    fn constant(&mut self, value: u64) -> u64 {
        value
    }
    #[inline(always)]
    fn register(&mut self, index: u8) -> u64 {
        match index & 31 {
            31 => 0,
            index => self.machine.core.regs[usize::from(index)],
        }
    }
    #[inline(always)]
    fn set_register(&mut self, index: u8, value: u64) {
        if index & 31 != 31 {
            self.machine.core.regs[usize::from(index & 31)] = value;
            self.observer.register(index, value);
        }
    }
    #[inline(always)]
    fn stack_pointer(&mut self) -> u64 {
        self.machine.core.regs[usize::from(SP)]
    }
    #[inline(always)]
    fn set_stack_pointer(&mut self, value: u64) {
        self.machine.core.regs[usize::from(SP)] = value;
        self.observer.register(SP, value);
    }
    #[inline(always)]
    fn stack_base(&mut self) -> Result<u64, Stopped> {
        let core = &self.machine.core;
        let sp = core.regs[usize::from(SP)];
        if sp & 15 != 0 {
            let checked = if core.el == 0 { SCTLR_SA0 } else { SCTLR_SA };
            if core.control::<SCTLR>() & checked != 0 {
                return Err(exception(0x26, 0, None));
            }
        }
        Ok(sp)
    }
    #[inline(always)]
    fn flags(&mut self) -> u64 {
        self.machine.core.nzcv
    }
    #[inline(always)]
    fn set_flags(&mut self, value: u64) {
        self.machine.core.nzcv = value;
        self.observer.control(NZCV, value);
    }
    #[inline(always)]
    fn relative(&mut self, page: bool, offset: u64) -> u64 {
        let pc = self.machine.core.pc;
        let base = if page { pc & !0xfff } else { pc };
        base.wrapping_add(offset)
    }

    #[inline(always)]
    fn alu(&mut self, f: Alu, width: Width, a: u64, b: u64) -> u64 {
        f.on(width, a, b)
    }
    #[inline(always)]
    fn compute<const N: usize>(
        &mut self,
        _: Made,
        operands: [u64; N],
        f: impl FnOnce([u64; N]) -> u64,
    ) -> u64 {
        f(operands)
    }
    #[inline(always)]
    fn branch(&mut self, taken: u64, offset: u64) -> Option<u64> {
        // The host predicts this, and need not wait for the next address.
        if taken != 0 {
            Some(self.relative(false, offset))
        } else {
            None
        }
    }

    #[inline(always)]
    fn load(&mut self, addr: u64, size: u8, ordered: bool) -> Result<u64, Stopped> {
        let place = self.locate(addr, size, ordered, false)?;
        let value = self.get(place, size);
        self.report(addr, size, value, AccessKind::Load);
        Ok(value)
    }
    #[inline(always)]
    fn store(&mut self, addr: u64, size: u8, ordered: bool, value: u64) -> Result<(), Stopped> {
        let place = self.locate(addr, size, ordered, true)?;
        self.put(place, size, value);
        self.report(addr, size, value, AccessKind::Store);
        Ok(())
    }
    #[inline(always)]
    fn load_pair(&mut self, addr: u64, size: u8) -> Result<[u64; 2], Stopped> {
        let second = addr.wrapping_add(size.into());
        let place = self.locate(addr, size, false, false)?;
        let other = self.locate(second, size, false, false)?;
        let values = [self.get(place, size), self.get(other, size)];
        self.report(addr, size, values[0], AccessKind::Load);
        self.report(second, size, values[1], AccessKind::Load);
        Ok(values)
    }
    #[inline(always)]
    fn store_pair(&mut self, addr: u64, size: u8, values: [u64; 2]) -> Result<(), Stopped> {
        let second = addr.wrapping_add(size.into());
        let place = self.locate(addr, size, false, true)?;
        let other = self.locate(second, size, false, true)?;
        self.put(place, size, values[0]);
        self.put(other, size, values[1]);
        self.report(addr, size, values[0], AccessKind::Store);
        self.report(second, size, values[1], AccessKind::Store);
        Ok(())
    }

    fn load_exclusive(&mut self, addr: u64, size: u8, pair: bool) -> Result<[u64; 2], Stopped> {
        let all = size << u8::from(pair);
        let place = self.locate(addr, all, true, false)?;
        let values = self.get_numbers(addr, place, size, pair);
        self.machine.core.mark = Some(Mark { place, size: all });
        Ok(values)
    }
    /// A mark that is missing is found before the address is translated, so that
    /// a store which fails causes only alignment faults. The architecture allows
    /// that, and leaves open what becomes of a mark for the same bytes with
    /// another size: it does not count.
    fn store_exclusive(
        &mut self,
        addr: u64,
        size: u8,
        pair: bool,
        values: [u64; 2],
    ) -> Result<u64, Stopped> {
        let all = size << u8::from(pair);
        if addr & (u64::from(all) - 1) != 0 {
            return Err(self.abort(addr, ALIGNMENT, true, false));
        }
        let place = self.machine.ram.offset(addr, all.into());
        let mark = self.machine.core.mark.take();
        match place {
            Some(place) if mark == Some(Mark { place, size: all }) => {
                self.put_numbers(addr, place, size, pair, values);
                Ok(0)
            }
            _ => Ok(1),
        }
    }
    fn clear_exclusive(&mut self) {
        self.machine.core.mark = None;
    }
    fn atomic(&mut self, f: Update, addr: u64, size: u8, value: u64) -> Result<u64, Stopped> {
        // Its faults are those of a load.
        let place = self.locate(addr, size, true, false)?;
        let old = self.get(place, size);
        self.report(addr, size, old, AccessKind::Load);
        let new = f.on(size, old, value);
        self.put(place, size, new);
        self.report(addr, size, new, AccessKind::Store);
        Ok(old)
    }
    fn compare_swap(
        &mut self,
        addr: u64,
        size: u8,
        pair: bool,
        expected: [u64; 2],
        new: [u64; 2],
    ) -> Result<[u64; 2], Stopped> {
        let place = self.locate(addr, size << u8::from(pair), true, false)?;
        let old = self.get_numbers(addr, place, size, pair);
        if old == expected.map(|value| low(value, size)) {
            self.put_numbers(addr, place, size, pair, new);
        }
        Ok(old)
    }

    fn control(&mut self, number: u16) -> Result<u64, Stopped> {
        let core = &self.machine.core;
        if let Err(refusal) = sysreg::check(core, number, false) {
            return Err(self.refuse(refusal));
        }
        Ok(self.machine.core.read(number).unwrap_or(0))
    }
    fn set_control(&mut self, number: u16, value: u64) -> Result<(), Stopped> {
        let core = &self.machine.core;
        if let Err(refusal) = sysreg::check(core, number, true) {
            return Err(self.refuse(refusal));
        }
        let before = self.machine.core.spsel;
        self.machine.core.write(number, value);
        self.observer.control(number, value);
        self.report_stack_pointer(before);
        Ok(())
    }
    fn maintain(&mut self, number: u16, operand: u64) -> Result<(), Stopped> {
        let operation = match sysreg::operation(&self.machine.core, number) {
            Ok(operation) => operation,
            Err(refusal) => return Err(self.refuse(refusal)),
        };
        let beyond = operand >> PHYSICAL_BITS != 0;
        match operation {
            Operation::Nothing => Ok(()),
            Operation::Address if beyond => Err(self.abort(operand, ADDRESS_SIZE, true, true)),
            Operation::Address => Ok(()),
            // It is a store, and Device memory does not allow this one: "If the
            // memory region being zeroed is any type of Device memory, this
            // instruction generates an Alignment fault" (DDI 0601, DC ZVA).
            Operation::Zero if beyond => Err(self.abort(operand, ADDRESS_SIZE, true, false)),
            Operation::Zero => Err(self.abort(operand, ALIGNMENT, true, false)),
        }
    }
    #[cold]
    fn exception(&mut self, kind: Call, number: u16) -> Stopped {
        let (class, after) = match kind {
            Call::Svc => (0x15, true),
            Call::Brk => (0x3c, false),
            // There is no EL2 and no EL3, and nothing halts the processor.
            Call::Hvc | Call::Smc | Call::Hlt => return self.undefined(),
        };
        let syndrome = *exception(class, number.into(), None);
        Box::new(Syndrome { after, ..syndrome })
    }
    #[cold]
    fn undefined(&mut self) -> Stopped {
        exception(0, 0, None)
    }
    fn exception_return(&mut self) -> Result<u64, Stopped> {
        if self.machine.core.el == 0 {
            return Err(self.undefined());
        }
        let before = self.machine.core.spsel;
        // An illegal return leaves the level and the stack pointer as they are.
        let written: &[u16] = match self.machine.leave_exception() {
            true => &[NZCV, DAIF, CURRENT_EL, SPSEL, IL],
            false => &[NZCV, DAIF, IL],
        };
        for &number in written {
            self.report_control(number);
        }
        self.report_stack_pointer(before);
        Ok(self.machine.core.pc)
    }
}
