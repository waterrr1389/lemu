//! The [`Hart`] whose values are numbers.

use super::{
    Exception, Machine,
    cache::{Decoded, Tables},
    csr::{
        FCSR, FS, MACHINE, MCAUSE, MEPC, MIE, MIP, MPIE, MPP, MPRV, MSTATUS, MTVAL, SCAUSE, SEI,
        SEPC, SIE, SIP, SPIE, SPP, STVAL, SUPERVISOR, TSR, TVM, TW, USER,
    },
    device::Device,
    float::{Flags, Format, Rounding, host},
    hart::Reservation,
    inst::{Alu, CsrOp, Fpu, Inst, System, Test, Width, instruction_len},
    machine::{Ebreak, Misaligned},
    paging::Mode,
    pmp::Use,
    semantics::{Hart, execute, execute_any},
    virtio::QUEUE,
};
use crate::{
    Access, AccessKind, Observer, Stop, Trap, Wait,
    device::{Loaded, Stored},
    memory::PAGE,
    translation::{Translation, find, remember, slot},
};

/// Why an instruction did not complete normally.
#[derive(Clone, Copy)]
pub(super) enum Break {
    Exception(Trap),
    /// The outside answered with an error, which has been taken from the
    /// answers.
    BusError(Trap),
    Wait(Wait),
    Halt(u64),
}

/// Out of the way, so that the usual result fits in a register.
type Stopped = Box<Break>;
/// How a run ends.
type Ended = Box<Stop<Exception>>;

fn trap(cause: u64, value: u64) -> Trap {
    Trap {
        interrupt: false,
        cause,
        value,
    }
}

#[cold]
fn exception(cause: u64, value: u64) -> Stopped {
    Box::new(Break::Exception(trap(cause, value)))
}

/// Makes the compiler keep a branch.
#[cold]
#[inline]
fn rare() {}

/// Where the bytes of an access are.
#[derive(Clone, Copy)]
struct Spot {
    phys: u64,
    /// Their place in RAM, if it is RAM.
    place: Option<usize>,
}

struct Active<'a, O, const RV64: bool> {
    machine: &'a mut Machine,
    tables: &'a mut Tables,
    observer: &'a mut O,
    /// Whether the arithmetic of this thread can be used, once that was needed.
    host_floats: Option<bool>,
    /// The encoding of an instruction that is not remembered.
    raw: u32,
    /// Page table entries that a step has changed: their place and contents
    /// before, and the position of the step. If it does not complete, they are
    /// restored.
    updated: Vec<(usize, u64)>,
    updated_at: u64,
    /// The reservations that this ended, with their harts.
    ended: Vec<(u8, Reservation)>,
    /// Such changes that the observer has not heard of.
    unreported: Vec<Access>,
}

impl Machine {
    #[inline(always)]
    pub(super) fn interpret<O: Observer<Self>, const RV64: bool>(
        &mut self,
        limit: u64,
        observer: &mut O,
    ) -> Stop<Exception> {
        let tables = self.caches.tables.take();
        let mut tables = tables.unwrap_or_else(|| Tables::new(self.ram.pages()));
        let end = self.steps.saturating_add(limit);
        self.reconsider_interrupts();
        // A copy of a machine has the reservations but no guards.
        let reserved: Vec<_> = self.parked_reservations().collect();
        for (_, reservation) in reserved {
            tables.reserve(reservation.place, &mut self.ram);
        }
        let mut hart = Active::<O, RV64> {
            machine: self,
            tables: &mut tables,
            observer,
            host_floats: None,
            raw: 0,
            updated: vec![],
            updated_at: 0,
            ended: vec![],
            unreported: vec![],
        };
        // The loop keeps it in a register of the host.
        let mut pc = hart.machine.hart.pc;
        let stop = loop {
            if hart.machine.steps < *hart.machine.quiet_until {
                if hart.observer.stop(hart.machine) {
                    break Stop::Met;
                }
            } else {
                // Before the observer looks, so that it sees who steps next.
                if hart.machine.turn_is_over() {
                    hart.change_turns();
                    pc = hart.machine.hart.pc;
                }
                if hart.observer.stop(hart.machine) {
                    break Stop::Met;
                }
                match hart.attend(end) {
                    Ok(false) => {}
                    Ok(true) => {
                        hart.machine.steps += 1;
                        pc = hart.machine.hart.pc;
                        continue;
                    }
                    Err(stop) => break *stop,
                }
            }
            match hart.advance(pc) {
                Ok(next) => pc = next,
                Err(stop) => {
                    hart.restore();
                    break *stop;
                }
            }
            hart.machine.hart.pc = pc;
            hart.machine.steps += 1;
        };
        self.caches.tables = Some(tables);
        // It was limited to the end of this run.
        self.reconsider_interrupts();
        stop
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

#[inline(always)]
fn low(value: u64, size: u8) -> u64 {
    value & u64::MAX >> (64 - 8 * u32::from(size))
}

impl<O: Observer<Machine>, const RV64: bool> Active<'_, O, RV64> {
    /// Lets another hart go on if this turn is over.
    #[cold]
    #[inline(never)]
    fn change_turns(&mut self) {
        let (hart, reserved) = (self.machine.hart.id, self.machine.hart.reservation);
        self.machine.settle();
        if self.machine.hart.id != hart
            && let Some(reservation) = reserved
        {
            self.tables
                .reserve(reservation.place, &mut self.machine.ram);
        }
    }

    /// Does what is not part of every step. True if an interrupt was taken.
    #[cold]
    fn attend(&mut self, end: u64) -> Result<bool, Ended> {
        let machine = &mut *self.machine;
        if let Some(code) = machine.halted {
            return Err(Box::new(Stop::Halted(code)));
        }
        if machine.steps == end {
            return Err(Box::new(Stop::Limit));
        }
        if machine.hart.asleep {
            return Err(Box::new(Stop::Waiting(Wait::Interrupt)));
        }
        let Some(cause) = machine.due_interrupt() else {
            *machine.quiet_until = end.min(*machine.quiet_until).min(machine.turn_end);
            return Ok(false);
        };
        machine.hart.injected &= !(1 << cause);
        let trap = Trap {
            interrupt: true,
            cause: cause.into(),
            value: 0,
        };
        machine.enter_trap(trap);
        self.report_trap(trap);
        Ok(true)
    }

    /// Executes the instruction at `pc`, and says where to go on.
    #[inline(always)]
    fn advance(&mut self, pc: u64) -> Result<u64, Ended> {
        if !self.is_decoded(pc)
            && let Some(next) = self.prepare(pc)?
        {
            return Ok(next);
        }
        let Decoded { inst, raw } = self.tables.current.decoded[pc as usize % PAGE / 2];
        self.observer.fetch(pc, raw, inst.len);
        match execute(self, &inst) {
            // Branches, which the host predicts, instead of a sum, for which the
            // next step would have to wait.
            Ok(None) if inst.len == 2 => Ok(Self::canonical(pc.wrapping_add(2))),
            Ok(None) => {
                rare();
                Ok(Self::canonical(pc.wrapping_add(4)))
            }
            Ok(Some(next)) => Ok(next),
            Err(stop) => self.end(*stop),
        }
    }

    /// Whether the instruction at `pc` is in the current page of decoded ones.
    #[inline(always)]
    fn is_decoded(&self, pc: u64) -> bool {
        let at = pc as usize % PAGE / 2;
        pc & !(PAGE as u64 - 1) == self.machine.caches.here
            && self.tables.current.decoded[at].inst.len != 0
    }

    /// Sees to it that the instruction at `pc` is decoded. If it cannot be
    /// remembered it is executed at once. The result says where to go on then,
    /// and also after a trap.
    #[inline(never)]
    fn prepare(&mut self, pc: u64) -> Result<Option<u64>, Ended> {
        let tag = self.fetch_tag();
        if let Some(&Translation { page, .. }) = find(&self.tables.fetch, tag, pc) {
            self.tables.enter(page as usize);
            self.machine.caches.here = pc & !(PAGE as u64 - 1);
            if self.is_decoded(pc) {
                return Ok(None);
            }
        }
        let Decoded { inst, raw } = match self.fetch(pc) {
            Ok(decoded) => decoded,
            Err(trap) => return self.raise(trap).map(Some),
        };
        self.raw = raw;
        let next = match execute_any(self, &inst) {
            Ok(None) => Self::canonical(pc.wrapping_add(inst.len.into())),
            Ok(Some(next)) => next,
            Err(stop) => self.end(*stop)?,
        };
        Ok(Some(next))
    }

    /// Ends an instruction that did not complete normally, and says where to go
    /// on.
    #[cold]
    fn end(&mut self, stop: Break) -> Result<u64, Ended> {
        match stop {
            Break::Exception(trap) => self.raise(trap),
            Break::BusError(trap) => {
                let raised = self.raise(trap);
                if raised.is_err() {
                    self.machine.answers.push_front(None);
                }
                raised
            }
            Break::Wait(wait) => Err(Box::new(Stop::Waiting(wait))),
            Break::Halt(code) => {
                self.machine.halted = Some(code);
                self.machine.reconsider_interrupts();
                Ok(self.machine.hart.pc)
            }
        }
    }

    #[cold]
    fn raise(&mut self, trap: Trap) -> Result<u64, Ended> {
        if !self.machine.enter_trap(trap) {
            return Err(Box::new(Stop::Fault(Exception(trap))));
        }
        self.report_trap(trap);
        Ok(self.machine.hart.pc)
    }

    /// Reports a trap that was entered, and the registers that it wrote.
    #[cold]
    fn report_trap(&mut self, trap: Trap) {
        self.observer.trap(trap, self.machine.hart.pc);
        self.report_updates();
        let c = &self.machine.hart.csrs;
        let written = match self.machine.hart.privilege {
            SUPERVISOR => [(SEPC, c.sepc), (SCAUSE, c.scause), (STVAL, c.stval)],
            _ => [(MEPC, c.mepc), (MCAUSE, c.mcause), (MTVAL, c.mtval)],
        };
        self.observer.control(MSTATUS, c.mstatus);
        for (csr, value) in written {
            self.observer.control(csr, value);
        }
    }

    fn report_updates(&mut self) {
        for access in self.unreported.drain(..) {
            self.observer.access(access);
        }
    }

    /// Undoes what a step that did not complete changed in page tables.
    #[cold]
    fn restore(&mut self) {
        if self.updated_at != self.machine.steps {
            return;
        }
        for (place, entry) in std::mem::take(&mut self.updated).into_iter().rev() {
            self.set_entry(place, entry);
        }
        for (hart, reservation) in std::mem::take(&mut self.ended) {
            if let Some(hart) = &mut self.machine.parked[usize::from(hart)] {
                hart.reservation = Some(reservation);
            }
            self.tables
                .reserve(reservation.place, &mut self.machine.ram);
        }
        self.machine.caches.forget_rights();
    }

    /// Writes a page table entry without giving up what is known from it.
    fn set_entry(&mut self, place: usize, entry: u64) {
        let size = usize::from(self.machine.entry_size());
        if self.machine.ram.write(place, &entry.to_le_bytes()[..size]) {
            self.end_reservations(place, size);
            self.tables.forget_code(place, size);
        }
    }

    /// To be called when bytes in guarded pages have changed.
    #[inline]
    fn changed(&mut self, place: usize, len: usize) {
        self.end_reservations(place, len);
        let Machine { ram, caches, .. } = &mut *self.machine;
        self.tables.changed(place, len, ram, caches);
    }

    /// Ends what the other harts have reserved of these bytes.
    #[inline]
    fn end_reservations(&mut self, place: usize, len: usize) {
        if !self.machine.parked.is_empty() {
            self.end_parked_reservations(place, len);
        }
    }

    #[inline(never)]
    fn end_parked_reservations(&mut self, place: usize, len: usize) {
        self.machine.end_parked_reservations(place, len);
        for page in place / PAGE..=(place + len - 1) / PAGE {
            let mut reserved = self.machine.parked_reservations();
            if !reserved.any(|(_, reservation)| reservation.place / PAGE == page) {
                self.tables.unreserve(page);
            }
        }
    }

    /// Decodes the instruction at `pc`, and reports it.
    fn fetch(&mut self, pc: u64) -> Result<Decoded, Trap> {
        let tag = self.fetch_tag();
        // A part of an instruction that cannot be fetched is what the trap
        // tells about, so the two halves are looked up one by one.
        let half = |hart: &mut Self, at: u64| {
            let at = Self::canonical(at);
            let place = match find(&hart.tables.fetch, tag, at) {
                Some(found) => {
                    hart.tables.code(found.page as usize).page * PAGE + at as usize % PAGE
                }
                None => {
                    let spot = hart.locate(at, 2, Use::Fetch)?;
                    spot.place.ok_or(trap(1, at))?
                }
            };
            Ok((u16::from_le_bytes(hart.machine.ram.get(place)), place))
        };
        let (first, place) = half(self, pc)?;
        let mut raw = u32::from(first);
        let whole = instruction_len(first) == 4;
        if whole {
            raw |= u32::from(half(self, pc.wrapping_add(2))?.0) << 16;
        }
        let known = whole || self.machine.compressed;
        let inst = known.then(|| Inst::decode(raw, self.machine.xlen));
        let inst = inst.flatten().ok_or(trap(2, raw.into()))?;
        let decoded = Decoded { inst, raw };
        let at = place % PAGE;
        let tag = self.fetch_tag();
        if at + usize::from(inst.len) <= PAGE
            && let Some(&Translation { page, .. }) = find(&self.tables.fetch, tag, pc)
        {
            let ram = &mut self.machine.ram;
            self.tables.insert(page as usize, at / 2, decoded, ram);
        }
        self.observer.fetch(pc, raw, inst.len);
        self.report_updates();
        Ok(decoded)
    }

    fn fetch_tag(&mut self) -> u64 {
        if self.machine.caches.fetch == 0 {
            let mode = self.machine.fetch_mode(&self.machine.hart);
            self.machine.caches.fetch = self.tag(mode);
        }
        self.machine.caches.fetch
    }

    fn data_tag(&mut self) -> u64 {
        if self.machine.caches.data == 0 {
            let mode = self.machine.data_mode(&self.machine.hart);
            self.machine.caches.data = self.tag(mode);
        }
        self.machine.caches.data
    }

    #[inline(never)]
    fn tag(&mut self, mode: Mode) -> u64 {
        let protection = self.machine.protection();
        self.machine.caches.tag(mode, protection, self.tables)
    }

    /// Translates the address of an access within one page, and checks whether
    /// it is allowed. Remembers the translation if it holds for the whole page.
    #[inline(never)]
    fn locate(&mut self, virt: u64, size: u8, usage: Use) -> Result<Spot, Trap> {
        let (mode, tag) = match usage {
            Use::Fetch => (
                self.machine.fetch_mode(&self.machine.hart),
                self.fetch_tag(),
            ),
            _ => (self.machine.data_mode(&self.machine.hart), self.data_tag()),
        };
        let walk = self.machine.walk(&self.machine.hart, virt, usage, mode);
        let walk = walk.map_err(|cause| trap(cause, virt))?;
        if let Some((addr, place, entry)) = walk.update {
            self.update_entry(addr, place, entry);
        }
        let Machine {
            ram, hart, caches, ..
        } = &mut *self.machine;
        let pmp = &hart.csrs.pmp;
        let phys = walk.phys;
        if !pmp.allows(phys, size.into(), usage, mode.level) {
            return Err(trap(usage.access_fault(), virt));
        }
        for place in walk.entries.into_iter().flatten() {
            self.tables.walked(place, ram);
        }
        let place = ram.offset(phys, size.into());
        let start = phys & !(PAGE as u64 - 1);
        if let Some(page) = place.map(|place| place / PAGE)
            && ram.is_whole(page)
            && pmp.is_uniform(start, PAGE as u64)
        {
            let tables = &mut *self.tables;
            let own = match usage {
                Use::Store => ram.free_place(page),
                _ => ram.own_place(page),
            };
            let (table, page) = match usage {
                Use::Fetch => {
                    let page = tables.code_page(page, caches);
                    (&mut tables.fetch, page)
                }
                Use::Load => (&mut tables.load, page),
                Use::Store => (&mut tables.store, page),
            };
            remember(table, tag, virt, phys, page, own);
        }
        Ok(Spot { phys, place })
    }

    /// Marks a page as accessed or written in its page table entry.
    #[cold]
    fn update_entry(&mut self, addr: u64, place: usize, entry: u64) {
        let size = self.machine.entry_size();
        let mut old = [0; 8];
        self.machine.ram.read(place, &mut old[..size.into()]);
        if self.updated_at != self.machine.steps {
            self.updated.clear();
            self.ended.clear();
            self.updated_at = self.machine.steps;
        }
        self.updated.push((place, u64::from_le_bytes(old)));
        let reserved = self.machine.parked_reservations();
        let len = usize::from(size);
        self.ended
            .extend(reserved.filter(|(_, r)| r.overlaps(place, len)));
        self.set_entry(place, entry);
        self.unreported.push(Access {
            addr,
            virt: addr,
            value: entry,
            size,
            kind: AccessKind::PageTable,
        });
    }

    /// As [`locate`](Self::locate) for data, and reports what that changed.
    fn locate_data(&mut self, virt: u64, size: u8, usage: Use) -> Result<Spot, Stopped> {
        let spot = self.locate(virt, size, usage);
        self.report_updates();
        let spot = spot.map_err(|trap| exception(trap.cause, trap.value))?;
        if spot.place.is_none() && self.device(spot.phys, size).is_none() {
            // The first byte that is not there is the one at fault.
            let ram = &self.machine.ram;
            let absent = |i: &u64| ram.offset(spot.phys.wrapping_add(*i), 1).is_none();
            let first = (0..u64::from(size)).find(absent).unwrap_or(0);
            return Err(exception(usage.access_fault(), virt.wrapping_add(first)));
        }
        Ok(spot)
    }

    /// The device that has all these bytes, and the offset in it.
    fn device(&mut self, phys: u64, size: u8) -> Option<(&mut Device, u64)> {
        let mut devices = self.machine.devices.iter_mut();
        let (range, device) = devices
            .find(|(range, _)| range.contains(&phys) && u64::from(size) <= range.end - phys)?;
        Some((device, phys - range.start))
    }

    #[inline(always)]
    fn canonical(value: u64) -> u64 {
        if RV64 { value } else { u64::from(value as u32) }
    }

    /// Reads a number that is in one page.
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

    /// Writes a number that is in one page.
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
            self.changed(place, size.into());
        }
    }

    /// Reads from a page with a translation that was not the machine's own when
    /// it was translated.
    #[inline(never)]
    fn get_shared(&mut self, virt: u64, size: u8) -> u64 {
        let entry = slot(&mut self.tables.load, virt);
        let page = entry.page as usize;
        entry.own = self.machine.ram.own_place(page);
        self.get(page * PAGE + virt as usize % PAGE, size)
    }

    /// The same for a store, or if the page is guarded.
    #[inline(never)]
    fn put_shared(&mut self, virt: u64, size: u8, value: u64) {
        let page = slot(&mut self.tables.store, virt).page as usize;
        self.put(page * PAGE + virt as usize % PAGE, size, value);
        slot(&mut self.tables.store, virt).own = self.machine.ram.free_place(page);
    }

    #[inline(always)]
    fn read(&mut self, virt: u64, size: u8) -> Result<u64, Stopped> {
        let tag = self.machine.caches.data;
        if virt & (u64::from(size) - 1) == 0
            && let Some(&Translation { phys, own, .. }) = find(&self.tables.load, tag, virt)
        {
            let at = virt as usize % PAGE;
            let ram = &self.machine.ram;
            let value = match size {
                1 => ram.get_own::<1>(own, at).map(|bytes| bytes[0].into()),
                2 => ram
                    .get_own(own, at)
                    .map(|bytes| u16::from_le_bytes(bytes).into()),
                4 => ram
                    .get_own(own, at)
                    .map(|bytes| u32::from_le_bytes(bytes).into()),
                _ => ram.get_own(own, at).map(u64::from_le_bytes),
            };
            let value = value.unwrap_or_else(|| self.get_shared(virt, size));
            self.observer.access(Access {
                addr: phys + at as u64,
                virt,
                value,
                size,
                kind: AccessKind::Load,
            });
            return Ok(value);
        }
        self.read_slowly(virt, size)
    }

    #[inline(never)]
    fn read_slowly(&mut self, virt: u64, size: u8) -> Result<u64, Stopped> {
        let misaligned = virt & (u64::from(size) - 1) != 0;
        if misaligned && self.machine.misaligned == Misaligned::Trap {
            return Err(exception(4, virt));
        }
        let first = self.first_part(virt, size);
        let spot = self.resolve(virt, first, Use::Load)?;
        if first < size {
            let second = Self::canonical(virt.wrapping_add(first.into()));
            let rest = self.resolve(second, size - first, Use::Load)?;
            let (Some(place), Some(rest_place)) = (spot.place, rest.place) else {
                return Err(exception(5, virt));
            };
            let mut bytes = [0; 8];
            let (low, high) = bytes[..size.into()].split_at_mut(first.into());
            self.machine.ram.read(place, low);
            self.machine.ram.read(rest_place, high);
            let value = u64::from_le_bytes(bytes);
            let bits = 8 * u32::from(first);
            self.report(spot.phys, virt, value, first, AccessKind::Load);
            let kind = AccessKind::Load;
            self.report(rest.phys, second, value >> bits, size - first, kind);
            return Ok(value);
        }
        if let Some(place) = spot.place {
            let value = self.get(place, size);
            self.report(spot.phys, virt, value, size, AccessKind::Load);
            return Ok(value);
        }
        self.read_device(spot.phys, virt, size, 5)
    }

    /// How many bytes of an access are in the page where it begins.
    fn first_part(&self, virt: u64, size: u8) -> u8 {
        let left = PAGE as u64 - virt % PAGE as u64;
        left.min(size.into()) as u8
    }

    fn report(&mut self, addr: u64, virt: u64, value: u64, size: u8, kind: AccessKind) {
        self.observer.access(Access {
            addr,
            virt,
            value: low(value, size),
            size,
            kind,
        });
    }

    /// `cause` is the exception if the device refuses.
    fn read_device(&mut self, phys: u64, virt: u64, size: u8, cause: u64) -> Result<u64, Stopped> {
        let time = self.machine.time();
        let (device, offset) = self
            .device(phys, size)
            .ok_or_else(|| exception(cause, virt))?;
        let (value, kind) = match device.load(offset, size, time) {
            Loaded::Value(value) => (value, AccessKind::DeviceLoad),
            Loaded::Ask => match self.machine.answers.pop_front() {
                Some(Some(value)) => (low(value, size), AccessKind::Input),
                Some(None) => return Err(Box::new(Break::BusError(trap(cause, virt)))),
                None => {
                    let wait = Wait::Answer { addr: phys, size };
                    return Err(Box::new(Break::Wait(wait)));
                }
            },
            Loaded::Fault => return Err(exception(cause, virt)),
        };
        self.machine.devices_changed();
        self.report(phys, virt, value, size, kind);
        Ok(value)
    }

    #[inline(always)]
    fn write(&mut self, virt: u64, size: u8, value: u64) -> Result<(), Stopped> {
        let tag = self.machine.caches.data;
        if virt & (u64::from(size) - 1) == 0
            && let Some(&Translation { phys, own, .. }) = find(&self.tables.store, tag, virt)
        {
            let at = virt as usize % PAGE;
            let ram = &mut self.machine.ram;
            let done = match size {
                1 => ram.set_own(own, at, [value as u8]),
                2 => ram.set_own(own, at, (value as u16).to_le_bytes()),
                4 => ram.set_own(own, at, (value as u32).to_le_bytes()),
                _ => ram.set_own(own, at, value.to_le_bytes()),
            };
            if !done {
                self.put_shared(virt, size, value);
            }
            self.observer.access(Access {
                addr: phys + at as u64,
                virt,
                value: low(value, size),
                size,
                kind: AccessKind::Store,
            });
            return Ok(());
        }
        self.write_slowly(virt, size, value)
    }

    #[inline(never)]
    fn write_slowly(&mut self, virt: u64, size: u8, value: u64) -> Result<(), Stopped> {
        let misaligned = virt & (u64::from(size) - 1) != 0;
        if misaligned && self.machine.misaligned == Misaligned::Trap {
            return Err(exception(6, virt));
        }
        let first = self.first_part(virt, size);
        let spot = self.resolve(virt, first, Use::Store)?;
        if first < size {
            // Nothing is written unless both parts can be.
            let second = Self::canonical(virt.wrapping_add(first.into()));
            let rest = self.resolve(second, size - first, Use::Store)?;
            let (Some(place), Some(rest_place)) = (spot.place, rest.place) else {
                return Err(exception(7, virt));
            };
            let bits = 8 * u32::from(first);
            self.put_bytes(place, first, value);
            self.put_bytes(rest_place, size - first, value >> bits);
            self.report(spot.phys, virt, value, first, AccessKind::Store);
            let kind = AccessKind::Store;
            self.report(rest.phys, second, value >> bits, size - first, kind);
            return Ok(());
        }
        if let Some(place) = spot.place {
            self.put(place, size, value);
            self.report(spot.phys, virt, value, size, AccessKind::Store);
            return Ok(());
        }
        let external = matches!(self.device(spot.phys, size), Some((Device::External, _)));
        if external && self.machine.answers.front() == Some(&None) {
            self.machine.answers.pop_front();
            return Err(Box::new(Break::BusError(trap(7, virt))));
        }
        self.write_device(spot.phys, virt, size, value)
    }

    /// Writes any number of bytes, up to 8, in one page.
    fn put_bytes(&mut self, place: usize, count: u8, value: u64) {
        let count = usize::from(count);
        if self.machine.ram.write(place, &value.to_le_bytes()[..count]) {
            self.changed(place, count);
        }
    }

    fn write_device(&mut self, phys: u64, virt: u64, size: u8, value: u64) -> Result<(), Stopped> {
        let value = low(value, size);
        let time = self.machine.time();
        let (device, offset) = self.device(phys, size).ok_or_else(|| exception(7, virt))?;
        let stored = device.store(offset, size, value, time);
        let mut kind = AccessKind::DeviceStore;
        match stored {
            Stored::Done | Stored::Halt(_) | Stored::Notify => {}
            Stored::Print(byte) => {
                self.machine.output.push(byte);
                kind = AccessKind::Output;
            }
            Stored::SetTime(new) => {
                let clock = self.machine.clock.wrapping_add(new.wrapping_sub(time));
                self.machine.clock = clock;
            }
            Stored::Fault => return Err(exception(7, virt)),
        }
        self.report(phys, virt, value, size, kind);
        if matches!(stored, Stored::Notify) {
            self.serve(phys);
        }
        self.machine.devices_changed();
        match stored {
            Stored::Halt(code) => Err(Box::new(Break::Halt(code))),
            _ => Ok(()),
        }
    }

    /// Lets the disk at `phys` do everything it has been asked for.
    fn serve(&mut self, phys: u64) {
        for _ in 0..QUEUE {
            let Machine {
                ram,
                caches,
                devices,
                ..
            } = &mut *self.machine;
            let served = devices.iter_mut().find_map(|(range, device)| match device {
                Device::Disk(disk) if range.contains(&phys) => disk.serve(ram),
                _ => None,
            });
            let Some(served) = served else { break };
            for moved in served.moved {
                self.observer.disk(moved);
            }
            for (addr, bytes) in served.writes {
                let place = ram.offset(addr, bytes.len()).expect("the disk checks this");
                if ram.write(place, &bytes) {
                    self.tables.changed(place, bytes.len(), ram, caches);
                }
                for (i, part) in (0..).zip(bytes.chunks(8)) {
                    let mut value = [0; 8];
                    value[..part.len()].copy_from_slice(part);
                    let addr = addr + 8 * i;
                    self.observer.access(Access {
                        addr,
                        virt: addr,
                        value: u64::from_le_bytes(value),
                        size: part.len() as u8,
                        kind: AccessKind::Transfer,
                    });
                }
            }
            // It may have written what a hart has reserved.
            self.machine.hart.reservation = None;
            for hart in self.machine.parked.iter_mut().flatten() {
                hart.reservation = None;
            }
        }
    }

    /// Atomics must be aligned; `cause` is the exception if not.
    fn aligned(addr: u64, size: u8, cause: u64) -> Result<(), Stopped> {
        if addr.is_multiple_of(size.into()) {
            Ok(())
        } else {
            Err(exception(cause, addr))
        }
    }

    /// Where an access within one page goes.
    #[inline(always)]
    fn resolve(&mut self, virt: u64, size: u8, usage: Use) -> Result<Spot, Stopped> {
        let tag = self.data_tag();
        let table = match usage {
            Use::Store => &self.tables.store,
            _ => &self.tables.load,
        };
        if let Some(found) = find(table, tag, virt) {
            let at = virt as usize % PAGE;
            return Ok(Spot {
                phys: found.phys + at as u64,
                place: Some(found.page as usize * PAGE + at),
            });
        }
        self.locate_data(virt, size, usage)
    }

    /// Notes in `mstatus` that there is something to save.
    #[inline(always)]
    fn floats_changed(&mut self) {
        let mstatus = self.machine.hart.csrs.mstatus | FS;
        if mstatus != self.machine.hart.csrs.mstatus {
            self.machine.hart.csrs.mstatus = mstatus;
            self.observer.control(MSTATUS, mstatus);
        }
    }

    #[cold]
    fn illegal<T>(&self) -> Result<T, Stopped> {
        let pc = self.machine.hart.pc;
        let raw = if self.is_decoded(pc) {
            self.tables.current.decoded[pc as usize % PAGE / 2].raw
        } else {
            self.raw
        };
        Err(exception(2, raw.into()))
    }
}

impl<O: Observer<Machine>, const RV64: bool> Hart for Active<'_, O, RV64> {
    type Value = u64;
    type Stop = Stopped;

    #[inline(always)]
    fn constant(&mut self, value: i64) -> u64 {
        Self::canonical(value as u64)
    }
    #[inline(always)]
    fn register(&mut self, index: u8) -> u64 {
        self.machine.hart.regs[usize::from(index & 31)]
    }
    #[inline(always)]
    fn set_register(&mut self, index: u8, value: u64) {
        if index != 0 {
            self.machine.hart.regs[usize::from(index & 31)] = value;
            self.observer.register(index, value);
        }
    }
    #[inline(always)]
    fn relative(&mut self, offset: i64) -> u64 {
        Self::canonical(self.machine.hart.pc.wrapping_add_signed(offset))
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
    fn branch(&mut self, test: Test, a: u64, b: u64, offset: i64) -> Result<Option<u64>, Stopped> {
        let wide = |value| if RV64 { value } else { extend(value, 4) };
        if !test.holds(wide(a), wide(b)) {
            return Ok(None);
        }
        let target = self.relative(offset);
        self.jump(target).map(Some)
    }
    #[inline(always)]
    fn jump(&mut self, target: u64) -> Result<u64, Stopped> {
        let target = target & !1;
        if target & 2 != 0 && !self.machine.compressed {
            return Err(exception(0, target));
        }
        Ok(target)
    }

    #[inline(always)]
    fn load(&mut self, addr: u64, size: u8, signed: bool) -> Result<u64, Stopped> {
        let value = self.read(addr, size)?;
        Ok(if signed {
            Self::canonical(extend(value, size))
        } else {
            value
        })
    }
    #[inline(always)]
    fn store(&mut self, addr: u64, size: u8, value: u64) -> Result<(), Stopped> {
        self.write(addr, size, value)
    }
    /// Only RAM can be reserved.
    fn load_reserved(&mut self, addr: u64, size: u8) -> Result<u64, Stopped> {
        Self::aligned(addr, size, 4)?;
        let spot = self.resolve(addr, size, Use::Load)?;
        let place = spot.place.ok_or_else(|| exception(5, addr))?;
        let value = self.get(place, size);
        self.report(spot.phys, addr, value, size, AccessKind::Load);
        self.machine.hart.reservation = Some(Reservation {
            virt: addr,
            place,
            size,
        });
        Ok(Self::canonical(extend(value, size)))
    }
    fn store_conditional(&mut self, addr: u64, size: u8, value: u64) -> Result<u64, Stopped> {
        Self::aligned(addr, size, 6)?;
        // The address must be good even if nothing is stored.
        let spot = self.resolve(addr, size, Use::Store)?;
        let Some(place) = spot.place else {
            return Err(exception(7, addr));
        };
        let reserved = self.machine.hart.reservation.take();
        let wanted = Reservation {
            virt: addr,
            place,
            size,
        };
        if reserved != Some(wanted) {
            return Ok(1);
        }
        self.put(place, size, value);
        self.report(spot.phys, addr, value, size, AccessKind::Store);
        Ok(0)
    }
    fn amo(&mut self, f: Alu, addr: u64, size: u8, value: u64) -> Result<u64, Stopped> {
        Self::aligned(addr, size, 6)?;
        // An atomic access that fails is a failed store, also in its read.
        let spot = self.resolve(addr, size, Use::Store)?;
        let old = match spot.place {
            Some(place) => {
                let old = self.get(place, size);
                self.report(spot.phys, addr, old, size, AccessKind::Load);
                old
            }
            None => {
                let device = self.device(spot.phys, size);
                if !device.is_some_and(|(device, _)| device.has_atomics()) {
                    return Err(exception(7, addr));
                }
                self.read_device(spot.phys, addr, size, 7)?
            }
        };
        let new = match size {
            4 => f.on_u32(old as u32, value as u32).into(),
            _ => f.on_u64(old, value),
        };
        match spot.place {
            Some(place) => {
                self.put(place, size, new);
                self.report(spot.phys, addr, new, size, AccessKind::Store);
                // Somebody has the lock that this asks for, and cannot give it back
                // while the turn lasts.
                if f == Alu::Second && new == old {
                    self.machine.wait_for_others();
                }
            }
            // The outside has agreed to the whole access with its answer.
            None => self.write_device(spot.phys, addr, size, new)?,
        }
        Ok(Self::canonical(extend(old, size)))
    }

    fn csr(&mut self, csr: u16, change: Option<(CsrOp, u64)>) -> Result<u64, Stopped> {
        let machine = &mut *self.machine;
        if !machine.may_access(csr, change.is_some()) {
            return self.illegal();
        }
        let Some(old) = machine.csr(&machine.hart, csr) else {
            return self.illegal();
        };
        if let Some((op, operand)) = change {
            let mut kept = old;
            if csr == MIP || csr == SIP {
                // What a device does with this line is not software's to keep.
                kept = kept & !SEI | machine.hart.csrs.mip & SEI;
            }
            let new = match op {
                CsrOp::Write => operand,
                CsrOp::Set => kept | operand,
                CsrOp::Clear => kept & !operand,
            };
            // The next instruction reads what was written, so this one does not
            // count.
            machine.set_csr_at(machine.steps + 1, csr, new);
            self.observer.control(csr, new);
            // Registers of supervisor mode that are parts of others.
            let whole = match csr {
                0x100 => Some((MSTATUS, self.machine.hart.csrs.mstatus)),
                0x104 => Some((0x304, self.machine.hart.csrs.mie)),
                SIP => Some((MIP, self.machine.pending(&self.machine.hart))),
                0x001 | 0x002 => Some((FCSR, self.machine.hart.csrs.fcsr)),
                _ => None,
            };
            if let Some((csr, value)) = whole {
                self.observer.control(csr, value);
            }
            if matches!(csr, 0x001..=0x003) {
                self.floats_changed();
            }
        }
        Ok(old)
    }

    #[inline(always)]
    fn need_floats(&mut self) -> Result<(), Stopped> {
        // Always off if there are none.
        if self.machine.hart.csrs.mstatus & FS == 0 {
            return self.illegal();
        }
        Ok(())
    }
    #[inline(always)]
    fn float(&mut self, index: u8) -> u64 {
        self.machine.hart.floats[usize::from(index & 31)]
    }
    #[inline(always)]
    fn set_float(&mut self, index: u8, format: Format, value: u64) {
        let value = format.boxed(value);
        self.machine.hart.floats[usize::from(index & 31)] = value;
        self.observer.register(32 + (index & 31), value);
        self.floats_changed();
    }
    #[inline(always)]
    fn calculate<const N: usize>(
        &mut self,
        f: Fpu,
        format: Format,
        rounding: Option<u8>,
        operands: [u64; N],
    ) -> Result<u64, Stopped> {
        let mode = match rounding {
            Some(7) => (self.machine.hart.csrs.fcsr >> 5) as u8,
            Some(mode) => mode,
            None => 0,
        };
        let Some(mode) = Rounding::numbered(mode) else {
            return self.illegal();
        };
        let raised = Flags(self.machine.hart.csrs.fcsr as u8 & 0x1f);
        let host = *self.host_floats.get_or_insert_with(host::is_usable);
        let (value, flags) = f.on(format, mode, raised, &operands, host);
        // A flag that was already set changes nothing.
        let fcsr = self.machine.hart.csrs.fcsr | u64::from(flags.0);
        if fcsr != self.machine.hart.csrs.fcsr {
            self.machine.hart.csrs.fcsr = fcsr;
            self.observer.control(FCSR, fcsr);
            self.floats_changed();
        }
        Ok(if f.gives_integer() {
            Self::canonical(value)
        } else {
            value
        })
    }

    fn system(&mut self, system: System) -> Result<Option<u64>, Stopped> {
        let machine = &mut *self.machine;
        let level = machine.hart.privilege;
        let forbids = |bit| machine.hart.csrs.mstatus & bit != 0;
        let allowed = match system {
            System::Mret => level == MACHINE,
            System::Sret | System::SfenceVma => {
                let bit = if system == System::Sret { TSR } else { TVM };
                let supervisor = level == SUPERVISOR && !forbids(bit);
                machine.supervisor && (level == MACHINE || supervisor)
            }
            // User mode cannot wait where supervisor mode could run instead.
            System::Wfi => {
                level == MACHINE || !(forbids(TW) || level == USER && machine.supervisor)
            }
            _ => true,
        };
        if !allowed {
            return self.illegal();
        }
        match system {
            // One hart sees its own accesses in order, and instructions and
            // page tables are as good as always read from memory.
            System::Fence | System::FenceI | System::SfenceVma => {}
            System::Ecall => return Err(exception(8 + u64::from(level), 0)),
            System::Ebreak => {
                return Err(match machine.ebreak {
                    Ebreak::Halt => Box::new(Break::Halt(machine.hart.regs[10])),
                    Ebreak::Trap => exception(3, machine.hart.pc),
                });
            }
            System::Mret | System::Sret => {
                let c = &mut machine.hart.csrs;
                let (next, to) = if system == System::Mret {
                    let to = (c.mstatus & MPP) >> 11;
                    let enabled = u64::from(c.mstatus & MPIE != 0);
                    c.mstatus = c.mstatus & !(MIE | MPP) | MPIE | (enabled * MIE);
                    (c.mepc, to as u8)
                } else {
                    let to = u8::from(c.mstatus & SPP != 0);
                    let enabled = u64::from(c.mstatus & SPIE != 0);
                    c.mstatus = c.mstatus & !(SIE | SPP) | SPIE | (enabled * SIE);
                    (c.sepc, to)
                };
                if to != MACHINE {
                    c.mstatus &= !MPRV;
                }
                let mstatus = c.mstatus;
                machine.hart.privilege = to;
                machine.caches.forget_mode();
                machine.reconsider_interrupts();
                self.observer.control(MSTATUS, mstatus);
                return Ok(Some(next));
            }
            System::Wfi => machine.sleep(),
        }
        Ok(None)
    }
}
