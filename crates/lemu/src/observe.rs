//! What an instruction did, reported by the machine that executed it.
//!
//! Traces, watchpoints, differential testing and statistics all listen to the
//! same events. A run without an observer is compiled without them.

use crate::{Computer, Stop};

/// Follows execution. Every method has an empty default.
///
/// Events belong to the step from the current position. A step that stops the
/// machine does not complete and may still have reported a beginning, so they
/// count once the position has advanced. The order is [`fetch`](Self::fetch) or
/// [`trap`](Self::trap), then effects as they happen.
///
/// What a step did belongs to the hart that makes it, which is
/// [`Computer::hart`] when [`stop`](Self::stop) is asked before the step. After
/// the step, the computer may be about to go on with another one. There is one
/// exception, see [`hart`](Self::hart).
pub trait Observer<C: ?Sized> {
    /// Asked before every step, and once more after the last. True stops the
    /// run there.
    fn stop(&mut self, computer: &C) -> bool {
        let _ = computer;
        false
    }
    /// Another hart than the last question was about makes the step from there,
    /// and `pc` is where it is. That happens when all harts slept and something
    /// from outside woke this one. The position is still the same. After this,
    /// [`stop`](Self::stop) is asked again there, about the step of this hart.
    fn hart(&mut self, hart: u8, pc: u64) {
        let _ = (hart, pc);
    }
    /// The step has started another hart, which was off and goes on at `pc`. All of its
    /// registers and control registers have new values, which nothing else tells.
    fn start_hart(&mut self, hart: u8, pc: u64) {
        let _ = (hart, pc);
    }
    /// The instruction at `pc` is executed. `raw` holds its first bytes, as
    /// many as it has up to four, in the low bits.
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        let _ = (pc, raw, len);
    }
    /// A register got a value, perhaps the one it had.
    fn register(&mut self, index: u8, value: u64) {
        let _ = (index, value);
    }
    /// Memory or a device was accessed.
    fn access(&mut self, access: Access) {
        let _ = access;
    }
    /// A disk exchanged bytes with memory. Those that reached memory are also
    /// reported as [accesses](Self::access).
    fn disk(&mut self, moved: DiskTransfer) {
        let _ = moved;
    }
    /// A control register was written, by an instruction or by entering a
    /// [`trap`](Self::trap). `value` is what was written, before the register
    /// dropped the bits it does not have.
    fn control(&mut self, index: u16, value: u64) {
        let _ = (index, value);
    }
    /// An exception ended the instruction, or an interrupt came before one.
    /// Execution continues at the handler, `to`.
    fn trap(&mut self, trap: Trap, to: u64) {
        let _ = (trap, to);
    }
}

/// Runs without looking.
impl<C: ?Sized> Observer<C> for () {}

/// Bytes that went from a disk to memory or the other way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiskTransfer {
    /// Place of the first byte on the disk.
    pub offset: u64,
    /// Its physical address in memory.
    pub addr: u64,
    /// How many there are.
    pub len: u64,
    /// Whether they were written to the disk.
    pub to_disk: bool,
}

/// One access to memory or to a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Access {
    /// The physical address, as for [`Computer::read`].
    pub addr: u64,
    /// The address that the program used. The two differ if addresses are
    /// translated.
    pub virt: u64,
    /// The bytes transferred, zero-extended.
    pub value: u64,
    /// From 1 to 8. An access that spans two pages is reported in two parts,
    /// since they may be anywhere in memory. 0 for a character that was printed
    /// by a call and not by a store to a device: it has no address.
    pub size: u8,
    /// What it was, and with what.
    pub kind: AccessKind,
}

/// Kinds of accesses. Fetching instructions is not among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccessKind {
    /// Read of memory.
    Load,
    /// Write to memory.
    Store,
    /// Read of a device register. Its value is state of the machine.
    DeviceLoad,
    /// Write to a device register.
    DeviceStore,
    /// A read answered from outside the machine.
    Input,
    /// A character printed on the console.
    Output,
    /// The machine noted in a page table that a page has been used. The value
    /// is the new entry.
    PageTable,
    /// A device wrote to memory by itself, such as a disk. Long ones are
    /// reported in parts.
    Transfer,
}

impl AccessKind {
    /// Whether it leaves something in a place, instead of getting it from
    /// there.
    pub fn writes(self) -> bool {
        !matches!(self, Self::Load | Self::DeviceLoad | Self::Input)
    }

    /// Whether the instruction made the access, and not the machine besides it.
    pub(crate) fn by_instruction(self) -> bool {
        !matches!(self, Self::PageTable | Self::Transfer)
    }
}

/// An exception or interrupt, with the numbers the architecture gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Trap {
    /// Whether it is an interrupt, which no instruction caused.
    pub interrupt: bool,
    /// The number of the cause; interrupts and exceptions are counted apart.
    pub cause: u64,
    /// Further information, such as the address or instruction at fault.
    pub value: u64,
}

/// Everything one step did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// The hart that made it. The registers and control registers are its.
    pub hart: u8,
    /// Address of the instruction, or of the one that an interrupt came before.
    pub pc: u64,
    /// First bytes and length of the instruction, as in [`Observer::fetch`].
    /// `None` if it was not executed: an interrupt came before it, or there is
    /// no such instruction.
    pub inst: Option<(u32, u8)>,
    /// Registers and the values they got.
    pub registers: Vec<(u8, u64)>,
    /// Accesses in the order in which they happened.
    pub accesses: Vec<Access>,
    /// What a disk exchanged with memory.
    pub disk: Vec<DiskTransfer>,
    /// Control registers and what was written to them.
    pub controls: Vec<(u16, u64)>,
    /// The exception that ended it, or the interrupt that it consisted of.
    pub trap: Option<Trap>,
    /// The hart that it started, and the address at which that one goes on. See
    /// [`Observer::start_hart`].
    pub started: Option<(u8, u64)>,
    /// Where execution continues.
    pub next: u64,
}

impl Step {
    /// Executes one step and tells what it did. If the computer stops instead,
    /// the step has not happened.
    pub fn take<C: Computer>(computer: &mut C) -> Result<Self, Stop<C::Trap>> {
        let hart = computer.hart();
        let mut step = Self {
            hart,
            pc: computer.pc_of(hart),
            ..Self::default()
        };
        let before = computer.position();
        let stop = computer.run_with(1, &mut step);
        // The step that ends the program completes too.
        if computer.position() == before {
            return Err(stop);
        }
        step.next = computer.pc_of(hart);
        Ok(step)
    }
}

impl<C: ?Sized> Observer<C> for Step {
    fn hart(&mut self, hart: u8, pc: u64) {
        (self.hart, self.pc) = (hart, pc);
    }
    fn start_hart(&mut self, hart: u8, pc: u64) {
        self.started = Some((hart, pc));
    }
    fn fetch(&mut self, _: u64, raw: u32, len: u8) {
        self.inst = Some((raw, len));
    }
    fn register(&mut self, index: u8, value: u64) {
        self.registers.push((index, value));
    }
    fn access(&mut self, access: Access) {
        self.accesses.push(access);
    }
    fn disk(&mut self, moved: DiskTransfer) {
        self.disk.push(moved);
    }
    fn control(&mut self, index: u16, value: u64) {
        self.controls.push((index, value));
    }
    fn trap(&mut self, trap: Trap, _: u64) {
        self.trap = Some(trap);
    }
}
