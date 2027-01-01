//! The [`Hart`] whose values are numbers.

use super::{
    Device,
    cache::{Decoded, Tables},
    cores::NotStarted,
    inst::{Alu, Exception as Call, Inst, Update, Width},
    machine::{Core, Exception, FIRST_VECTOR, Machine, Mark, ONE_WORD, SP, Syndrome},
    paging::{ALIGNMENT, EXTERNAL, EXTERNAL_ON_WALK, Leaf, Use, failed_par},
    semantics::{Elements, Hart, Made, QC, Way, execute, execute_any, extend},
    sysreg::{
        self, CURRENT_EL, DAIF, ELR, ESR, FAR, FPCR, FPSR, IL, INTERFACE_STATE, NZCV, Operation,
        PAR, Refusal, SCTLR, SCTLR_A, SCTLR_C, SCTLR_NTWE, SCTLR_NTWI, SCTLR_SA, SCTLR_SA0, SPSEL,
        SPSR,
    },
};
use crate::{
    Access, AccessKind, Observer, Stop, Trap, Wait,
    device::{Loaded, Stored},
    memory::{NOT_OWN, PAGE},
    translation::{Translation, find, remember, slot},
    virtio::QUEUE,
};

/// Why an instruction did not complete normally.
pub(super) enum Break {
    Exception(Syndrome),
    /// The outside answered with an error. These are the answers that were taken,
    /// the error as the last one.
    BusError(Syndrome, Vec<Option<u64>>),
    Wait(Wait),
    Halt(u64),
}

/// Out of the way, so that the usual result fits in a register.
type Stopped = Box<Break>;
/// How a run ends.
type Ended = Box<Stop<Exception>>;

/// An exception that comes back to the instruction, unless it is asked for by
/// one.
fn syndrome(class: u64, iss: u64, far: Option<u64>) -> Syndrome {
    Syndrome {
        esr: class << 26 | ONE_WORD | iss,
        far,
        after: false,
    }
}

#[cold]
fn exception(class: u64, iss: u64, far: Option<u64>) -> Stopped {
    Box::new(Break::Exception(syndrome(class, iss, far)))
}

// Functions of the firmware (PSCI, DEN 0022). Some take addresses and exist twice:
// the second number is for arguments of 64 bits.
const PSCI_VERSION: u32 = 0x8400_0000;
const CPU_OFF: u32 = 0x8400_0002;
const CPU_ON: u32 = 0x8400_0003;
const CPU_ON_64: u32 = 0xc400_0003;
const AFFINITY_INFO: u32 = 0x8400_0004;
const AFFINITY_INFO_64: u32 = 0xc400_0004;
const MIGRATE_INFO_TYPE: u32 = 0x8400_0006;
const SYSTEM_OFF: u32 = 0x8400_0008;
const SYSTEM_RESET: u32 = 0x8400_0009;
const PSCI_FEATURES: u32 = 0x8400_000a;
const FUNCTIONS: [u32; 10] = [
    PSCI_VERSION,
    CPU_OFF,
    CPU_ON,
    CPU_ON_64,
    AFFINITY_INFO,
    AFFINITY_INFO_64,
    MIGRATE_INFO_TYPE,
    SYSTEM_OFF,
    SYSTEM_RESET,
    PSCI_FEATURES,
];
// What they return.
const SUCCESS: u64 = 0;
const INVALID_PARAMETERS: u64 = -2_i64 as u64;
const ALREADY_ON: u64 = -4_i64 as u64;
const INVALID_ADDRESS: u64 = -9_i64 as u64;
/// `AFFINITY_INFO`: the core is off.
const OFF: u64 = 1;
/// `MIGRATE_INFO_TYPE`: there is no Trusted OS that would have to be migrated.
const NOTHING_TO_MIGRATE: u64 = 2;

/// The immediate of the `HLT` that calls a debugger (semihosting for AArch64).
const SEMIHOSTING: u16 = 0xf000;
const SYS_WRITEC: u32 = 0x03;
const SYS_WRITE0: u32 = 0x04;
const SYS_EXIT: u32 = 0x18;
const SYS_EXIT_EXTENDED: u32 = 0x20;
/// `ADP_Stopped_ApplicationExit`, the only reason to end that has a code.
const APPLICATION_EXIT: u64 = 0x20026;

/// What a call returns that fails or is not supported.
const FAILURE: u64 = u64::MAX;

/// The bytes of an access that are in one page.
#[derive(Clone, Copy)]
struct Spot {
    virt: u64,
    phys: u64,
    size: u8,
    /// Their place in RAM. If it is not RAM, a device has them.
    place: Option<usize>,
}

/// A number that is in one page, or in two that are RAM.
#[derive(Clone, Copy)]
struct Number {
    first: Spot,
    rest: Option<Spot>,
}

/// Why an access fails: the status and the address that `ESR_EL1` and `FAR_EL1` get.
struct Fault {
    status: u64,
    virt: u64,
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
        if let Some(code) = self.halted {
            return match observer.stop(self) {
                true => Stop::Met,
                false => Stop::Halted(code),
            };
        }
        let tables = self.caches.tables.take();
        let mut tables = tables.unwrap_or_else(|| Tables::new(self.ram.pages()));
        let end = self.steps.saturating_add(limit);
        self.reconsider_interrupts();
        // A copy of a machine has the marks but no guards.
        let marked: Vec<_> = self.parked_marks().collect();
        for place in marked {
            tables.mark(place, &mut self.ram);
        }
        let mut hart = Active {
            machine: self,
            tables: &mut tables,
            observer,
            raw: 0,
        };
        let stop = loop {
            if hart.machine.steps < *hart.machine.quiet_until {
                if hart.observer.stop(hart.machine) {
                    break Stop::Met;
                }
            } else {
                // Before the observer looks, so that it sees who steps next.
                if hart.machine.turn_is_over() {
                    hart.change_turns();
                }
                if hart.observer.stop(hart.machine) {
                    break Stop::Met;
                }
                match hart.attend(end) {
                    Ok(false) => {}
                    Ok(true) => {
                        hart.machine.steps += 1;
                        continue;
                    }
                    Err(stop) => break *stop,
                }
            }
            match hart.advance(hart.machine.core.pc) {
                Ok(next) => hart.machine.core.pc = next,
                Err(stop) => {
                    // The step that ends the program completes.
                    if hart.machine.halted.is_some() {
                        hart.machine.steps += 1;
                        if hart.observer.stop(hart.machine) {
                            break Stop::Met;
                        }
                    }
                    break *stop;
                }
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

/// Whether an address is a multiple of `unit`, a power of two.
fn is_aligned(virt: u64, unit: u8) -> bool {
    virt & (u64::from(unit) - 1) == 0
}

/// Whether numbers of this size from `at` on are all in one page, and `at` is a multiple
/// of `unit`, which is at least the size.
#[inline(always)]
fn is_within(at: usize, size: u8, unit: u8, count: usize) -> bool {
    let (len, unit) = (count * usize::from(size), usize::from(unit));
    // What is no longer than it is aligned always is in one.
    at & (unit - 1) == 0 && (len <= unit || at + len <= PAGE)
}

impl<O: Observer<Machine>> Active<'_, O> {
    /// Lets another core go on if this turn is over.
    #[cold]
    #[inline(never)]
    fn change_turns(&mut self) {
        let Core { id, mark, .. } = self.machine.core;
        self.machine.settle();
        if self.machine.core.id != id
            && let Some(mark) = mark
        {
            self.tables.mark(mark.place, &mut self.machine.ram);
        }
    }

    /// Does what is not part of every step. True if an interrupt was taken.
    #[cold]
    fn attend(&mut self, end: u64) -> Result<bool, Ended> {
        let machine = &mut *self.machine;
        if machine.steps == end {
            return Err(Box::new(Stop::Limit));
        }
        if machine.core.asleep || !machine.core.on {
            return Err(Box::new(Stop::Waiting(Wait::Interrupt)));
        }
        let Some(signal) = machine.due_interrupt() else {
            *machine.quiet_until = end.min(*machine.quiet_until).min(machine.order.end());
            return Ok(false);
        };
        let trap = Trap {
            interrupt: true,
            cause: signal.id.into(),
            value: signal.fast.into(),
        };
        let before = machine.core.spsel;
        if !machine.enter_interrupt(signal.fast) {
            return Err(Box::new(Stop::Fault(Exception(trap))));
        }
        self.report_entry(trap, &[SPSR, ELR], before);
        Ok(true)
    }

    /// Executes the instruction at `pc`, and says where to go on.
    #[inline(always)]
    fn advance(&mut self, pc: u64) -> Result<u64, Ended> {
        let Some(&Decoded { inst, raw }) = self.decoded(pc) else {
            return self.advance_slowly(pc);
        };
        self.observer.fetch(pc, raw, 4);
        match execute(self, &inst) {
            Ok(None) => Ok(pc.wrapping_add(4)),
            Ok(Some(next)) => Ok(self.machine.core.branch_target(next)),
            Err(stop) => self.end(*stop),
        }
    }

    /// The instruction at `pc` if it is in the current page of decoded ones.
    ///
    /// A reference, to be copied once it is known to be there: the compiler copies an
    /// `Option` in parts that overlap, and the host waits in every step to read across them.
    #[inline(always)]
    fn decoded(&self, pc: u64) -> Option<&Decoded> {
        // The lowest bits have to be zero, as in `here`.
        if pc & !(PAGE as u64 - 4) != self.machine.caches.here {
            return None;
        }
        self.tables.current.decoded[pc as usize % PAGE / 4].as_ref()
    }

    /// The same for one that is not. Remembers it if the page is all RAM.
    #[inline(never)]
    fn advance_slowly(&mut self, pc: u64) -> Result<u64, Ended> {
        let place = match self.fetch_place(pc) {
            Ok(place) => place,
            Err(syndrome) => return self.raise(syndrome),
        };
        if self.machine.core.il {
            return self.raise(syndrome(0x0e, 0, None));
        }
        let Machine { ram, caches, .. } = &mut *self.machine;
        let (page, at) = (place / PAGE, place % PAGE / 4);
        let is_whole = ram.is_whole(page);
        if is_whole {
            self.tables.enter(page);
            caches.here = pc & !(PAGE as u64 - 1);
        }
        let known = self.decoded(pc).copied();
        let ram = &mut self.machine.ram;
        let raw = u32::from_le_bytes(ram.get(place));
        let Some(inst) = known.map(|known| known.inst).or_else(|| Inst::decode(raw)) else {
            return self.raise(syndrome(0, 0, None));
        };
        if is_whole && known.is_none() {
            self.tables.insert(at, Decoded { inst, raw }, ram);
        }
        self.raw = raw;
        self.observer.fetch(pc, raw, 4);
        match execute_any(self, &inst) {
            Ok(None) => Ok(pc.wrapping_add(4)),
            Ok(Some(next)) => Ok(self.machine.core.branch_target(next)),
            Err(stop) => self.end(*stop),
        }
    }

    /// Where in RAM the instruction at `pc` is, or why it cannot be fetched.
    fn fetch_place(&mut self, pc: u64) -> Result<usize, Syndrome> {
        let el = self.machine.core.el;
        let tag = self.tag(el);
        if pc.is_multiple_of(4)
            && let Some(found) = find(&self.tables.fetch, tag, pc)
        {
            return Ok(found.page as usize * PAGE + pc as usize % PAGE);
        }
        let (place, leaf) = self.machine.fetch_place(pc, el)?;
        self.depend_on(&leaf);
        let page = place / PAGE;
        if self.machine.ram.is_whole(page) {
            remember(&mut self.tables.fetch, tag, pc, leaf.phys, page, NOT_OWN);
        }
        Ok(place)
    }

    /// Ends an instruction that did not complete normally, and says where to go
    /// on.
    #[cold]
    fn end(&mut self, stop: Break) -> Result<u64, Ended> {
        match stop {
            Break::Exception(syndrome) => self.raise(syndrome),
            Break::BusError(syndrome, taken) => {
                let raised = self.raise(syndrome);
                if raised.is_err() {
                    for answer in taken.into_iter().rev() {
                        self.machine.answers.push_front(answer);
                    }
                }
                raised
            }
            Break::Wait(wait) => Err(Box::new(Stop::Waiting(wait))),
            Break::Halt(code) => {
                self.machine.halted = Some(code);
                Err(Box::new(Stop::Halted(code)))
            }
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
        let written: &[u16] = match syndrome.far {
            Some(_) => &[SPSR, ELR, ESR, FAR],
            None => &[SPSR, ELR, ESR],
        };
        self.report_entry(syndrome.trap(), written, before);
        Ok(self.machine.core.pc)
    }

    /// Reports that a handler was entered, which has written these registers for
    /// it. `before` is what `SPSel` was.
    fn report_entry(&mut self, trap: Trap, written: &[u16], before: u8) {
        self.observer.trap(trap, self.machine.core.pc);
        for &number in written.iter().chain(&[DAIF, CURRENT_EL, SPSEL, IL]) {
            self.report_control(number);
        }
        self.report_stack_pointer(before);
    }

    /// Reports the present value of a system register as a write of it.
    fn report_control(&mut self, number: u16) {
        let value = self.machine.read_control(&self.machine.core, number);
        let value = value.expect("it is in the table");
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
    fn report(&mut self, addr: u64, virt: u64, size: u8, value: u64, kind: AccessKind) {
        self.observer.access(Access {
            addr,
            virt,
            value: low(value, size),
            size,
            kind,
        });
    }

    /// The tag of translations for an exception level, whose rights count.
    #[inline(always)]
    fn tag(&mut self, el: u8) -> u64 {
        let caches = &self.machine.caches;
        let known = match el == self.machine.core.el {
            true => caches.tag,
            false => caches.unprivileged,
        };
        if known == 0 { self.new_tag(el) } else { known }
    }

    #[inline(never)]
    fn new_tag(&mut self, el: u8) -> u64 {
        let Machine { core, caches, .. } = &mut *self.machine;
        let tag = caches.tag_of(core.mode(el), self.tables);
        match el == core.el {
            true => caches.tag = tag,
            false => caches.unprivileged = tag,
        }
        tag
    }

    /// Notes which table entries something remembered was made from.
    fn depend_on(&mut self, leaf: &Leaf) {
        for place in leaf.entries.into_iter().flatten() {
            self.tables.walked(place, &mut self.machine.ram);
        }
    }

    /// Where an access within one page goes. `aligned` tells whether the whole
    /// access is.
    fn resolve(
        &mut self,
        virt: u64,
        size: u8,
        usage: Use,
        el: u8,
        aligned: bool,
    ) -> Result<Spot, Fault> {
        let tag = self.tag(el);
        let mode = self.machine.core.mode(el);
        let table = match usage {
            Use::Store => &self.tables.store,
            _ => &self.tables.load,
        };
        if (aligned || find(&self.tables.normal, tag, virt).is_some())
            && let Some(found) = find(table, tag, virt)
        {
            let at = virt as usize % PAGE;
            return Ok(Spot {
                virt,
                phys: found.phys + at as u64,
                size,
                place: Some(found.page as usize * PAGE + at),
            });
        }
        let fault = |status| Fault { status, virt };
        let leaf = self.machine.translate(virt, &mode).map_err(fault)?;
        if leaf.is_device() && !aligned {
            return Err(fault(ALIGNMENT));
        }
        leaf.check(usage, el).map_err(fault)?;
        self.depend_on(&leaf);
        let phys = leaf.phys;
        let place = self.machine.ram.offset(phys, size.into());
        let Some(at) = place else {
            return match self.answers(phys, size) && aligned {
                true => Ok(Spot {
                    virt,
                    phys,
                    size,
                    place,
                }),
                false => {
                    // The bytes of an unaligned access are accessed one by one.
                    let ram = &self.machine.ram;
                    let absent = |i: &u64| ram.offset(phys + i, 1).is_none();
                    let mut bytes = 0..if aligned { 1 } else { u64::from(size) };
                    let first = bytes.find(absent).unwrap_or(0);
                    Err(Fault {
                        status: EXTERNAL,
                        virt: virt.wrapping_add(first),
                    })
                }
            };
        };
        let page = at / PAGE;
        let ram = &self.machine.ram;
        if ram.is_whole(page) {
            let (table, own) = match usage {
                Use::Store => (&mut self.tables.store, ram.free_place(page)),
                _ => (&mut self.tables.load, ram.own_place(page)),
            };
            remember(table, tag, virt, phys, page, own);
            if !leaf.is_device() {
                remember(&mut self.tables.normal, tag, virt, phys, page, NOT_OWN);
            }
        }
        Ok(Spot {
            virt,
            phys,
            size,
            place,
        })
    }

    /// Whether a device has what an access asks for.
    fn answers(&mut self, phys: u64, size: u8) -> bool {
        let device = self.machine.device(phys, size);
        device.is_some_and(|(device, offset)| device.answers(offset, size))
    }

    /// Where a number is, or why it cannot be accessed. `aligned` tells whether the
    /// access is that it belongs to.
    fn locate(
        &mut self,
        virt: u64,
        size: u8,
        aligned: bool,
        way: Way,
        usage: Use,
    ) -> Result<Number, Stopped> {
        let core = &self.machine.core;
        let writes = usage == Use::Store;
        // This comes before everything else.
        if !aligned && (way == Way::Ordered || core.control::<SCTLR>() & SCTLR_A != 0) {
            return Err(self.abort(virt, ALIGNMENT, writes, false));
        }
        let el = if way == Way::Unprivileged { 0 } else { core.el };
        let left = PAGE as u64 - virt % PAGE as u64;
        let part = left.min(size.into()) as u8;
        let mut parts = || {
            let first = self.resolve(virt, part, usage, el, aligned)?;
            let rest = match part < size {
                true => {
                    let second = virt.wrapping_add(part.into());
                    Some(self.resolve(second, size - part, usage, el, aligned)?)
                }
                false => None,
            };
            Ok(Number { first, rest })
        };
        parts().map_err(|fault: Fault| self.abort(fault.virt, fault.status, writes, false))
    }

    /// The same for numbers that are read and written at once. A fault is that of a
    /// load, if a load would have it, too. They have to be writable even if
    /// nothing is written.
    fn locate_atomic(&mut self, virt: u64, size: u8) -> Result<(u64, usize), Stopped> {
        self.locate_in_ram(virt, size, Use::Load)?;
        self.locate_in_ram(virt, size, Use::Store)
    }

    /// The same for numbers that have to be in RAM and aligned.
    fn locate_in_ram(&mut self, virt: u64, size: u8, usage: Use) -> Result<(u64, usize), Stopped> {
        let aligned = is_aligned(virt, size);
        let number = self.locate(virt, size, aligned, Way::Ordered, usage)?;
        let Spot { phys, place, .. } = number.first;
        match place {
            Some(place) => Ok((phys, place)),
            None => Err(self.abort(virt, EXTERNAL, usage == Use::Store, false)),
        }
    }

    /// A data abort. `maintains` says that an instruction for caches or
    /// translations caused it.
    fn abort(&self, virt: u64, status: u64, writes: bool, maintains: bool) -> Stopped {
        Box::new(Break::Exception(
            self.abort_syndrome(virt, status, writes, maintains),
        ))
    }

    fn abort_syndrome(&self, virt: u64, status: u64, writes: bool, maintains: bool) -> Syndrome {
        // An abort at EL1 has a class of its own.
        let class = 0x24 | u64::from(self.machine.core.el);
        let iss = u64::from(maintains) << 8 | u64::from(writes) << 6 | status;
        syndrome(class, iss, Some(virt))
    }

    /// Whether the outside answers for a number.
    fn is_external(&mut self, number: &Number) -> bool {
        let Spot {
            phys, size, place, ..
        } = number.first;
        place.is_none() && matches!(self.machine.device(phys, size), Some((Device::External, _)))
    }

    /// What becomes of an access that the outside refuses with the answer after
    /// so many others.
    fn bus_error(&mut self, virt: u64, writes: bool, others: usize) -> Stopped {
        let taken = self.machine.answers.drain(..=others).collect();
        let syndrome = self.abort_syndrome(virt, EXTERNAL, writes, false);
        Box::new(Break::BusError(syndrome, taken))
    }

    /// The bytes of a number that has been located.
    fn read(&mut self, number: &Number) -> Result<u64, Stopped> {
        let (mut value, mut bits) = (0, 0);
        for spot in [Some(number.first), number.rest].into_iter().flatten() {
            let Some(place) = spot.place else {
                return self.read_device(spot);
            };
            let mut bytes = [0; 8];
            self.machine
                .ram
                .read(place, &mut bytes[..usize::from(spot.size)]);
            let part = u64::from_le_bytes(bytes);
            self.report(spot.phys, spot.virt, spot.size, part, AccessKind::Load);
            value |= part << bits;
            bits += 8 * u32::from(spot.size);
        }
        Ok(value)
    }

    fn write(&mut self, number: &Number, mut value: u64) -> Result<(), Stopped> {
        for spot in [Some(number.first), number.rest].into_iter().flatten() {
            let Some(place) = spot.place else {
                return self.write_device(spot, value);
            };
            let len = usize::from(spot.size);
            if self.machine.ram.write(place, &value.to_le_bytes()[..len]) {
                self.changed(place, len);
            }
            self.report(spot.phys, spot.virt, spot.size, value, AccessKind::Store);
            // There is a rest only if this was not all of 8 bytes.
            value = value.unbounded_shr(8 * u32::from(spot.size));
        }
        Ok(())
    }

    fn read_device(&mut self, spot: Spot) -> Result<u64, Stopped> {
        let Spot {
            virt, phys, size, ..
        } = spot;
        let accessor = self.machine.accessor();
        let (device, offset) = self.machine.device(phys, size).expect("it was located");
        let (value, kind) = match device.load(offset, size, accessor) {
            Loaded::Value(value) => {
                // Some are taken by reading them.
                self.machine.devices_changed();
                (value, AccessKind::DeviceLoad)
            }
            Loaded::Ask => match self.machine.answers.front() {
                Some(&Some(value)) => {
                    self.machine.answers.pop_front();
                    (low(value, size), AccessKind::Input)
                }
                Some(None) => return Err(self.bus_error(virt, false, 0)),
                None => return Err(Box::new(Break::Wait(Wait::Answer { addr: phys, size }))),
            },
            Loaded::Fault => return Err(self.abort(virt, EXTERNAL, false, false)),
        };
        self.report(phys, virt, size, value, kind);
        Ok(value)
    }

    fn write_device(&mut self, spot: Spot, value: u64) -> Result<(), Stopped> {
        let Spot {
            virt, phys, size, ..
        } = spot;
        let accessor = self.machine.accessor();
        let (device, offset) = self.machine.device(phys, size).expect("it was located");
        let stored = device.store(offset, size, low(value, size), accessor);
        let kind = match stored {
            Stored::Done | Stored::Notify => AccessKind::DeviceStore,
            Stored::Print(byte) => {
                self.machine.output.push(byte);
                AccessKind::Output
            }
            Stored::Fault => return Err(self.abort(virt, EXTERNAL, true, false)),
            Stored::Halt(_) | Stored::SetTime(_) => {
                unreachable!("no device of this machine does that")
            }
        };
        self.report(phys, virt, size, value, kind);
        if matches!(stored, Stored::Notify) {
            self.serve(phys);
        }
        self.machine.devices_changed();
        Ok(())
    }

    /// Lets the disk at `phys` do everything it has been asked for.
    fn serve(&mut self, phys: u64) {
        for _ in 0..QUEUE {
            let Machine { ram, devices, .. } = &mut *self.machine;
            let served = devices.iter_mut().find_map(|(range, device)| match device {
                Device::Disk(disk) if range.contains(&phys) => disk.serve(ram),
                _ => None,
            });
            let Some(served) = served else { break };
            for (addr, bytes) in &served.writes {
                let place = self.machine.ram.offset(*addr, bytes.len());
                let place = place.expect("the disk checks this");
                self.machine.core.notice_store(place, bytes.len());
                if self.machine.ram.write(place, bytes) {
                    self.changed(place, bytes.len());
                }
            }
            for &moved in &served.moved {
                self.observer.disk(moved);
            }
            for part in served.accesses() {
                self.observer.access(part);
            }
        }
    }

    /// Loads `count` numbers, and gives zeros behind them. Whatever can go wrong with a
    /// later one is found out before the first one is loaded, because a device may notice
    /// that.
    #[inline(never)]
    fn load_slowly<const N: usize>(
        &mut self,
        virt: u64,
        size: u8,
        unit: u8,
        way: Way,
        count: usize,
    ) -> Result<[u64; N], Stopped> {
        let numbers = self.locate_all::<N>(virt, size, unit, way, Use::Load, count)?;
        let mut answers = 0;
        for number in numbers.iter().flatten() {
            if self.is_external(number) {
                let Spot { virt, phys, .. } = number.first;
                match self.machine.answers.get(answers) {
                    Some(Some(_)) => answers += 1,
                    Some(None) => return Err(self.bus_error(virt, false, answers)),
                    None => return Err(Box::new(Break::Wait(Wait::Answer { addr: phys, size }))),
                }
            }
        }
        let mut values = [0; N];
        for (value, number) in values.iter_mut().zip(numbers.iter().flatten()) {
            *value = self.read(number)?;
        }
        Ok(values)
    }

    /// The same for a store.
    #[inline(never)]
    fn store_slowly<const N: usize>(
        &mut self,
        virt: u64,
        size: u8,
        unit: u8,
        way: Way,
        values: [u64; N],
        count: usize,
    ) -> Result<(), Stopped> {
        let numbers = self.locate_all::<N>(virt, size, unit, way, Use::Store, count)?;
        if self.machine.answers.front() == Some(&None)
            && let Some(number) = numbers
                .iter()
                .flatten()
                .find(|number| self.is_external(number))
        {
            return Err(self.bus_error(number.first.virt, true, 0));
        }
        for (number, value) in numbers.iter().flatten().zip(values) {
            self.write(number, value)?;
        }
        Ok(())
    }

    fn locate_all<const N: usize>(
        &mut self,
        virt: u64,
        size: u8,
        unit: u8,
        way: Way,
        usage: Use,
        count: usize,
    ) -> Result<[Option<Number>; N], Stopped> {
        // The next register or element begins at the next multiple.
        let aligned = is_aligned(virt, unit);
        let mut numbers = [None; N];
        for (i, number) in (0..).zip(&mut numbers[..count]) {
            let virt = virt.wrapping_add(i * u64::from(size));
            *number = Some(self.locate(virt, size, aligned, way, usage)?);
        }
        Ok(numbers)
    }

    /// Loads `count` numbers from a page whose translation is remembered, if the address
    /// is a multiple of `unit`.
    #[inline(always)]
    fn load_known<const N: usize>(
        &mut self,
        virt: u64,
        size: u8,
        unit: u8,
        count: usize,
    ) -> Option<[u64; N]> {
        let at = virt as usize % PAGE;
        if !is_within(at, size, unit, count) {
            return None;
        }
        let tag = self.machine.caches.tag;
        let &Translation { phys, own, .. } = find(&self.tables.load, tag, virt)?;
        let mut values = [0; N];
        for (i, value) in values.iter_mut().enumerate().take(count) {
            let at = at + i * usize::from(size);
            let ram = &self.machine.ram;
            let read = match size {
                1 => ram.get_own::<1>(own, at).map(|bytes| bytes[0].into()),
                2 => ram
                    .get_own(own, at)
                    .map(|bytes| u16::from_le_bytes(bytes).into()),
                4 => ram
                    .get_own(own, at)
                    .map(|bytes| u32::from_le_bytes(bytes).into()),
                _ => ram.get_own(own, at).map(u64::from_le_bytes),
            };
            *value = read.unwrap_or_else(|| self.get_shared(virt, at, size));
            let offset = (i * usize::from(size)) as u64;
            let (addr, virt) = (phys + at as u64, virt.wrapping_add(offset));
            self.report(addr, virt, size, *value, AccessKind::Load);
        }
        Some(values)
    }

    /// Stores them. False if it is not remembered.
    #[inline(always)]
    fn store_known<const N: usize>(
        &mut self,
        virt: u64,
        size: u8,
        unit: u8,
        values: [u64; N],
        count: usize,
    ) -> bool {
        let at = virt as usize % PAGE;
        if !is_within(at, size, unit, count) {
            return false;
        }
        let tag = self.machine.caches.tag;
        let Some(&Translation {
            phys, own, page, ..
        }) = find(&self.tables.store, tag, virt)
        else {
            return false;
        };
        for (i, value) in values.into_iter().enumerate().take(count) {
            let at = at + i * usize::from(size);
            let ram = &mut self.machine.ram;
            let done = match size {
                1 => ram.set_own(own, at, [value as u8]),
                2 => ram.set_own(own, at, (value as u16).to_le_bytes()),
                4 => ram.set_own(own, at, (value as u32).to_le_bytes()),
                _ => ram.set_own(own, at, value.to_le_bytes()),
            };
            if !done {
                self.put_shared(virt, page as usize * PAGE + at, size, value);
            }
            let offset = (i * usize::from(size)) as u64;
            let (addr, virt) = (phys + at as u64, virt.wrapping_add(offset));
            self.report(addr, virt, size, value, AccessKind::Store);
        }
        true
    }

    /// Reads from a page with a translation that was not the machine's own when
    /// it was translated.
    #[inline(never)]
    fn get_shared(&mut self, virt: u64, at: usize, size: u8) -> u64 {
        let entry = slot(&mut self.tables.load, virt);
        let page = entry.page as usize;
        entry.own = self.machine.ram.own_place(page);
        self.get(page * PAGE + at, size)
    }

    /// The same for a store, or if the page is guarded.
    #[inline(never)]
    fn put_shared(&mut self, virt: u64, place: usize, size: u8, value: u64) {
        self.put(place, size, value);
        slot(&mut self.tables.store, virt).own = self.machine.ram.free_place(place / PAGE);
    }

    /// Carries out a call to the firmware.
    #[cold]
    fn call_firmware(&mut self) -> Result<(), Stopped> {
        // The number has 32 bits, and so have the arguments unless it says otherwise.
        const WIDE: u32 = 1 << 30;
        let function = self.register(0) as u32;
        let size = if function & WIDE == 0 { 4 } else { 8 };
        let arguments = [1, 2, 3].map(|index| low(self.register(index), size));
        let result = match function {
            PSCI_VERSION => 1 << 16 | 1,
            PSCI_FEATURES if FUNCTIONS.contains(&(arguments[0] as u32)) => SUCCESS,
            CPU_ON | CPU_ON_64 => {
                let [hart, entry, argument] = arguments;
                match self.machine.start_core(hart, entry, argument) {
                    Ok(hart) => {
                        self.observer.start_hart(hart, entry);
                        SUCCESS
                    }
                    Err(NotStarted::Absent) => INVALID_PARAMETERS,
                    Err(NotStarted::On) => ALREADY_ON,
                    Err(NotStarted::Address) => INVALID_ADDRESS,
                }
            }
            CPU_OFF => {
                self.machine.stop_core();
                return Ok(());
            }
            AFFINITY_INFO | AFFINITY_INFO_64 => self.affinity_info(arguments[0], arguments[1]),
            MIGRATE_INFO_TYPE => NOTHING_TO_MIGRATE,
            SYSTEM_OFF | SYSTEM_RESET => return Err(Box::new(Break::Halt(0))),
            _ => FAILURE,
        };
        self.set_register(0, result);
        Ok(())
    }

    /// Whether the cores with an affinity are on, of which the fields below `level` do
    /// not count.
    fn affinity_info(&self, affinity: u64, level: u64) -> u64 {
        let harts = self.machine.order.harts();
        match level {
            0 if affinity < harts.into() => match self.machine.state(affinity as u8).on {
                true => SUCCESS,
                false => OFF,
            },
            // All cores have 0 in the other fields, and the one that asks is on. The
            // field for level 3 is apart from the others.
            1..=3 if affinity >> [8, 16, 32][level as usize - 1] == 0 => SUCCESS,
            _ => INVALID_PARAMETERS,
        }
    }

    /// Carries out a call to a debugger. What cannot be read is not printed.
    #[cold]
    fn call_debugger(&mut self) -> Result<(), Stopped> {
        let (operation, argument) = (self.register(0) as u32, self.register(1));
        match operation {
            SYS_WRITEC => {
                if let Some(byte) = self.get_bytes(argument, 1) {
                    self.print(byte as u8);
                }
            }
            SYS_WRITE0 => {
                let addrs = (0..).map(|i| argument.wrapping_add(i));
                let bytes = addrs.map(|addr| {
                    let (_, place) = self.find_byte(addr)?;
                    Some(self.machine.ram.get::<1>(place)[0])
                });
                let text: Option<Vec<u8>> = bytes.take_while(|&byte| byte != Some(0)).collect();
                let Some(text) = text else { return Ok(()) };
                let len = text.len() as u64 + 1;
                for at in (0..len).step_by(8) {
                    self.get_bytes(argument.wrapping_add(at), (len - at).min(8) as u8);
                }
                for byte in text {
                    self.print(byte);
                }
            }
            SYS_EXIT | SYS_EXIT_EXTENDED => {
                let reason = self.get_bytes(argument, 8);
                let code = self.get_bytes(argument.wrapping_add(8), 8);
                let (Some(reason), Some(code)) = (reason, code) else {
                    self.set_register(0, FAILURE);
                    return Ok(());
                };
                let code = if reason == APPLICATION_EXIT { code } else { 1 };
                return Err(Box::new(Break::Halt(code)));
            }
            _ => self.set_register(0, FAILURE),
        }
        Ok(())
    }

    /// Reads a number for a debugger, which need not be aligned.
    fn get_bytes(&mut self, virt: u64, size: u8) -> Option<u64> {
        let left = PAGE as u64 - virt % PAGE as u64;
        let part = left.min(size.into()) as u8;
        let spot = |virt, size| {
            let (phys, place) = self.find_byte(virt)?;
            // A RAM may end within a page.
            self.machine.ram.offset(phys, usize::from(size))?;
            Some(Spot {
                virt,
                phys,
                size,
                place: Some(place),
            })
        };
        let first = spot(virt, part)?;
        let rest = match part < size {
            true => Some(spot(virt.wrapping_add(part.into()), size - part)?),
            false => None,
        };
        self.read(&Number { first, rest }).ok()
    }

    /// The physical address of a byte in RAM that this exception level may read, and
    /// its place.
    fn find_byte(&self, virt: u64) -> Option<(u64, usize)> {
        let core = &self.machine.core;
        let mode = core.mode(core.el);
        let phys = self.machine.physical(virt, Use::Load, &mode).ok()?;
        Some((phys, self.machine.ram.offset(phys, 1)?))
    }

    /// Prints a character without any device.
    fn print(&mut self, byte: u8) {
        self.machine.output.push(byte);
        self.observer.access(Access {
            addr: 0,
            virt: 0,
            value: byte.into(),
            size: 0,
            kind: AccessKind::Output,
        });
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
            self.changed(place, size.into());
        }
    }

    /// To be called before a store that exchanges aligned numbers for others. If they are
    /// there already, somebody has the lock that this would take.
    fn notice_lock(&mut self, place: usize, size: u8, pair: bool, values: [u64; 2]) {
        if self.machine.parked.is_empty() {
            return;
        }
        let mut bytes = [0; 16];
        for (bytes, value) in bytes.chunks_mut(size.into()).zip(values) {
            bytes.copy_from_slice(&value.to_le_bytes()[..size.into()]);
        }
        let new = &bytes[..usize::from(size) << u8::from(pair)];
        let mut old = [0; 16];
        let old = &mut old[..new.len()];
        self.machine.ram.read(place, old);
        if old == new {
            self.machine.wait_for_others();
        }
    }

    /// To be called when bytes in guarded pages have changed.
    #[inline]
    fn changed(&mut self, place: usize, len: usize) {
        if !self.machine.parked.is_empty() {
            self.end_parked_marks(place, len);
        }
        let Machine { ram, caches, .. } = &mut *self.machine;
        self.tables.changed(place, len, ram, caches);
    }

    #[inline(never)]
    fn end_parked_marks(&mut self, place: usize, len: usize) {
        self.machine.end_parked_marks(place, len);
        for page in place / PAGE..=(place + len - 1) / PAGE {
            let mut marks = self.machine.parked_marks();
            if !marks.any(|mark| mark / PAGE == page) {
                self.tables.unmark(page);
            }
        }
    }

    /// Loads one or two numbers that are aligned together.
    fn get_numbers(
        &mut self,
        virt: u64,
        (phys, place): (u64, usize),
        size: u8,
        pair: bool,
    ) -> [u64; 2] {
        let mut values = [0; 2];
        for (i, value) in values.iter_mut().enumerate().take(1 + usize::from(pair)) {
            let offset = i * usize::from(size);
            *value = self.get(place + offset, size);
            let (addr, virt) = (phys + offset as u64, virt + offset as u64);
            self.report(addr, virt, size, *value, AccessKind::Load);
        }
        values
    }

    /// Stores them.
    fn put_numbers(
        &mut self,
        virt: u64,
        (phys, place): (u64, usize),
        size: u8,
        pair: bool,
        values: [u64; 2],
    ) {
        for (i, value) in values.into_iter().enumerate().take(1 + usize::from(pair)) {
            let offset = i * usize::from(size);
            self.put(place + offset, size, value);
            let (addr, virt) = (phys + offset as u64, virt + offset as u64);
            self.report(addr, virt, size, value, AccessKind::Store);
        }
    }

    /// Fills the block of 64 bytes around an address with zeros.
    fn clear_block(&mut self, virt: u64) -> Result<(), Stopped> {
        const BLOCK: u8 = 64;
        let el = self.machine.core.el;
        // "If the memory region being zeroed is any type of Device memory, this
        // instruction generates an Alignment fault" (DDI 0601, DC ZVA), as an
        // access does there that is not aligned.
        let start = virt & !(u64::from(BLOCK) - 1);
        let spot = self.resolve(start, BLOCK, Use::Store, el, false);
        let spot = spot.map_err(|fault| self.abort(virt, fault.status, true, false))?;
        let place = spot.place.expect("no device has unaligned bytes");
        for at in (0..usize::from(BLOCK)).step_by(8) {
            self.put(place + at, 8, 0);
            let (addr, virt) = (spot.phys + at as u64, start + at as u64);
            self.report(addr, virt, 8, 0, AccessKind::Store);
        }
        Ok(())
    }

    /// Tells in `PAR_EL1` what an address stands for.
    fn translate(&mut self, virt: u64, usage: Use, el: u8) -> Result<(), Stopped> {
        let mode = self.machine.core.mode(el);
        let leaf = self.machine.translate(virt, &mode);
        let found = leaf.and_then(|leaf| leaf.check(usage, el).map(|()| leaf));
        let result = match found {
            Ok(leaf) => leaf.as_par(self.machine.core.control::<SCTLR>() & SCTLR_C != 0),
            // A table that is not there is no answer, but an abort of this
            // instruction.
            Err(status) if status & !3 == EXTERNAL_ON_WALK => {
                return Err(self.abort(virt, status, true, true));
            }
            Err(status) => failed_par(status),
        };
        self.machine.core.write(PAR, result);
        self.report_control(PAR);
        Ok(())
    }

    /// Reads a register of the CPU interface of a GICv3, which may acknowledge an
    /// interrupt.
    #[cold]
    fn read_interface(&mut self, number: u16) -> u64 {
        let before = self.interface();
        let accessor = self.machine.accessor();
        let gic = self.machine.gic3_mut().expect("it has the register");
        let value = gic.read_control(accessor.core, number, accessor.timers[accessor.core]);
        self.machine.reconsider_interrupts();
        self.report_interface(before, number);
        value
    }

    #[cold]
    fn write_interface(&mut self, number: u16, value: u64) {
        let before = self.interface();
        self.machine.write_control(number, value);
        self.machine.reconsider_interrupts();
        self.observer.control(number, value);
        self.report_interface(before, number);
    }

    /// What the registers of the CPU interface have that keep something.
    fn interface(&self) -> [Option<u64>; INTERFACE_STATE.len()] {
        INTERFACE_STATE.map(|number| self.machine.read_control(&self.machine.core, number))
    }

    /// Reports those of them that an access of another one has changed.
    fn report_interface(&mut self, before: [Option<u64>; INTERFACE_STATE.len()], accessed: u16) {
        for (number, before) in INTERFACE_STATE.into_iter().zip(before) {
            let now = self.machine.read_control(&self.machine.core, number);
            if number != accessed && now != before {
                self.report_control(number);
            }
        }
    }

    /// Sets bits of `FPSR`, and reports it if one of them was not set.
    fn add_status(&mut self, raised: u64) {
        let core = &mut self.machine.core;
        let before = core.control::<FPSR>();
        let status = before | raised;
        if status != before {
            core.write(FPSR, status);
            self.observer.control(FPSR, status);
        }
    }

    /// The results of `f` for some halves, each with its number and its operands. The bits of
    /// `FPSR` that it gives for all of them are set together.
    fn compute_halves<const N: usize, const M: usize>(
        &mut self,
        operands: [[u64; N]; M],
        f: impl Fn(u8, [u64; N]) -> (u64, u64),
    ) -> [u64; M] {
        let (mut raised, mut halves) = (0, 0..);
        let results = operands.map(|operands| {
            let half = halves.next().expect("it counts on");
            let (value, status) = f(half, operands);
            raised |= status;
            value
        });
        self.add_status(raised);
        results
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
        match refusal {
            Refusal::Undefined => return self.undefined(),
            // Any condition, as for each instruction of AArch64.
            Refusal::NoVectors => return exception(0x07, 0x1e << 20, None),
            Refusal::Trapped => {}
        }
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
    fn vector(&mut self, half: u8) -> u64 {
        self.machine.core.vectors[usize::from(half)]
    }
    fn set_vector(&mut self, half: u8, value: u64) {
        self.machine.core.vectors[usize::from(half)] = value;
        self.observer.register(FIRST_VECTOR + half, value);
    }
    fn need_vectors(&mut self) -> Result<(), Stopped> {
        match sysreg::has_vectors(&self.machine.core) {
            true => Ok(()),
            false => Err(self.refuse(Refusal::NoVectors)),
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
    fn compute_float<const N: usize>(
        &mut self,
        operands: [u64; N],
        f: impl FnOnce([u64; N], u64) -> (u64, u64),
    ) -> u64 {
        let (value, raised) = f(operands, self.machine.core.control::<FPCR>());
        self.add_status(raised);
        value
    }
    fn compute_saturated<const N: usize, const M: usize>(
        &mut self,
        operands: [[u64; N]; M],
        f: impl Fn(u8, [u64; N]) -> (u64, bool),
    ) -> [u64; M] {
        self.compute_halves(operands, |half, operands| {
            let (value, is_saturated) = f(half, operands);
            (value, if is_saturated { QC } else { 0 })
        })
    }
    fn compute_float_halves<const N: usize, const M: usize>(
        &mut self,
        operands: [[u64; N]; M],
        f: impl Fn(u8, [u64; N], u64) -> (u64, u64),
    ) -> [u64; M] {
        let settings = self.machine.core.control::<FPCR>();
        self.compute_halves(operands, |half, operands| f(half, operands, settings))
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
    fn load(&mut self, addr: u64, size: u8, way: Way) -> Result<u64, Stopped> {
        if way != Way::Unprivileged
            && let Some([value]) = self.load_known(addr, size, size, 1)
        {
            return Ok(value);
        }
        self.load_slowly(addr, size, size, way, 1)
            .map(|[value]| value)
    }
    #[inline(always)]
    fn store(&mut self, addr: u64, size: u8, way: Way, value: u64) -> Result<(), Stopped> {
        if way != Way::Unprivileged && self.store_known(addr, size, size, [value], 1) {
            return Ok(());
        }
        self.store_slowly(addr, size, size, way, [value], 1)
    }
    #[inline(always)]
    fn load_several<const N: usize>(
        &mut self,
        addr: u64,
        size: u8,
        unit: u8,
    ) -> Result<[u64; N], Stopped> {
        match self.load_known(addr, size, unit, N) {
            Some(values) => Ok(values),
            None => self.load_slowly(addr, size, unit, Way::Plain, N),
        }
    }
    #[inline(always)]
    fn store_several<const N: usize>(
        &mut self,
        addr: u64,
        size: u8,
        unit: u8,
        values: [u64; N],
    ) -> Result<(), Stopped> {
        if self.store_known(addr, size, unit, values, N) {
            return Ok(());
        }
        self.store_slowly(addr, size, unit, Way::Plain, values, N)
    }
    fn load_elements(
        &mut self,
        addr: u64,
        size: u8,
        count: usize,
    ) -> Result<Elements<u64>, Stopped> {
        match self.load_known(addr, size, size, count) {
            Some(elements) => Ok(elements),
            None => self.load_slowly(addr, size, size, Way::Plain, count),
        }
    }
    fn store_elements(
        &mut self,
        addr: u64,
        size: u8,
        count: usize,
        elements: Elements<u64>,
    ) -> Result<(), Stopped> {
        if self.store_known(addr, size, size, elements, count) {
            return Ok(());
        }
        self.store_slowly(addr, size, size, Way::Plain, elements, count)
    }

    fn load_exclusive(&mut self, addr: u64, size: u8, pair: bool) -> Result<[u64; 2], Stopped> {
        let all = size << u8::from(pair);
        let found = self.locate_in_ram(addr, all, Use::Load)?;
        let values = self.get_numbers(addr, found, size, pair);
        let core = &mut self.machine.core;
        core.clear_mark();
        core.mark = Some(Mark {
            virt: addr,
            place: found.1,
            size: all,
        });
        Ok(values)
    }
    /// A store that finds no mark for this address fails before the address is
    /// translated, so it causes only alignment faults. The architecture allows
    /// that, and leaves open what becomes of a mark for the same bytes with
    /// another size or by another address: it does not count.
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
        let core = &mut self.machine.core;
        let Some(mark) = core.mark.filter(|m| (m.virt, m.size) == (addr, all)) else {
            let was_taken = core.has_lost_mark;
            core.clear_mark();
            if was_taken {
                self.machine.give_time_to_retry();
            }
            return Ok(1);
        };
        // If this fails and nothing handles it, the mark has to be as before.
        let found = self.locate_in_ram(addr, all, Use::Store)?;
        self.machine.core.clear_mark();
        // The address may stand for another place by now.
        if found.1 != mark.place {
            return Ok(1);
        }
        self.notice_lock(mark.place, size, pair, values);
        self.put_numbers(addr, found, size, pair, values);
        Ok(0)
    }
    fn clear_exclusive(&mut self) {
        self.machine.core.clear_mark();
    }
    fn atomic(&mut self, f: Update, addr: u64, size: u8, value: u64) -> Result<u64, Stopped> {
        let found = self.locate_atomic(addr, size)?;
        let [old, _] = self.get_numbers(addr, found, size, false);
        let new = f.on(size, old, value);
        if matches!(f, Update::Swap) {
            self.notice_lock(found.1, size, false, [new, 0]);
        }
        self.put_numbers(addr, found, size, false, [new, 0]);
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
        let found = self.locate_atomic(addr, size << u8::from(pair))?;
        let old = self.get_numbers(addr, found, size, pair);
        if old == expected.map(|value| low(value, size)) {
            self.put_numbers(addr, found, size, pair, new);
        }
        Ok(old)
    }

    fn control(&mut self, number: u16) -> Result<u64, Stopped> {
        let machine = &self.machine;
        let core = &machine.core;
        let has_interface = || machine.gic3().is_some();
        if let Err(refusal) = sysreg::check(core, number, false, has_interface) {
            return Err(self.refuse(refusal));
        }
        if sysreg::is_of_interface(number) {
            return Ok(self.read_interface(number));
        }
        Ok(self.machine.read_control(core, number).unwrap_or(0))
    }
    fn set_control(&mut self, number: u16, value: u64) -> Result<(), Stopped> {
        let machine = &self.machine;
        let has_interface = || machine.gic3().is_some();
        if let Err(refusal) = sysreg::check(&machine.core, number, true, has_interface) {
            return Err(self.refuse(refusal));
        }
        if sysreg::is_of_interface(number) {
            self.write_interface(number, value);
            return Ok(());
        }
        let before = self.machine.core.spsel;
        self.machine.write_control(number, value);
        if sysreg::is_for_translation(number) {
            self.machine.caches.forget_mode();
        }
        // Few registers matter to interrupts, but few writes are to others.
        self.machine.reconsider_interrupts();
        self.observer.control(number, value);
        self.report_stack_pointer(before);
        Ok(())
    }
    fn maintain(&mut self, number: u16, operand: u64) -> Result<(), Stopped> {
        let operation = match sysreg::operation(&self.machine.core, number) {
            Ok(operation) => operation,
            Err(refusal) => return Err(self.refuse(refusal)),
        };
        let core = &self.machine.core;
        // Rights that the operand has to give, if any.
        let needed = match operation {
            Operation::Nothing => return Ok(()),
            Operation::Zero => return self.clear_block(operand),
            Operation::Translate { el, usage } => return self.translate(operand, usage, el),
            Operation::Invalidate => Some(Use::Store),
            Operation::Address => (core.el == 0).then_some(Use::Load),
        };
        let leaf = self.machine.translate(operand, &core.mode(core.el));
        let checked = leaf.and_then(|leaf| match needed {
            Some(usage) => leaf.check(usage, core.el),
            None => Ok(()),
        });
        checked.map_err(|status| self.abort(operand, status, true, true))
    }
    #[cold]
    fn exception(&mut self, kind: Call, number: u16) -> Result<(), Stopped> {
        let machine = &self.machine;
        let privileged = machine.core.el == 1;
        let (class, after) = match kind {
            Call::Svc => (0x15, true),
            Call::Brk => (0x3c, false),
            Call::Hvc if machine.psci && privileged => return self.call_firmware(),
            Call::Hlt if machine.semihosting && privileged && number == SEMIHOSTING => {
                return self.call_debugger();
            }
            // There is no EL2 and no EL3, and nothing halts the processor.
            Call::Hvc | Call::Smc | Call::Hlt => return Err(self.undefined()),
        };
        let syndrome = syndrome(class, number.into(), None);
        Err(Box::new(Break::Exception(Syndrome { after, ..syndrome })))
    }
    #[cold]
    fn hint(&mut self, number: u16) -> Result<(), Stopped> {
        const WFE: u16 = 2;
        const WFI: u16 = 3;
        const SEV: u16 = 4;
        const SEVL: u16 = 5;
        let machine = &mut *self.machine;
        // EL1 may forbid EL0 to wait, but there is nothing to forbid if the
        // instruction would not.
        let may_wait =
            |bit| match machine.core.el == 0 && machine.core.control::<SCTLR>() & bit == 0 {
                // Any condition, and which of the instructions it is.
                true => Err(exception(0x01, 0x1e << 20 | u64::from(number == WFE), None)),
                false => Ok(()),
            };
        match number {
            WFE if machine.core.event => machine.core.event = false,
            WFE => {
                may_wait(SCTLR_NTWE)?;
                machine.wait_for_event();
            }
            WFI if machine.signal().is_none() => {
                may_wait(SCTLR_NTWI)?;
                machine.sleep();
            }
            SEV => machine.send_event(),
            SEVL => machine.core.event = true,
            _ => {}
        }
        Ok(())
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
