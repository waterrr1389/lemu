//! What an instruction did, reported by the machine that executed it.
//!
//! Traces, watchpoints, differential testing and statistics all listen to the
//! same events. A run without an observer is compiled without them.

/// Follows execution. Every method has an empty default.
///
/// Events belong to the step that is about to complete; a step that stops the
/// machine reports none. The order is [`fetch`](Self::fetch) or
/// [`trap`](Self::trap), then effects as they happen.
pub trait Observer<C: ?Sized> {
    /// Asked before every step, and once more after the last. True stops the
    /// run there.
    fn stop(&mut self, computer: &C) -> bool {
        let _ = computer;
        false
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
    fn access(&mut self, access: Access) {
        let _ = access;
    }
    /// A control register was written; `value` is what was written, before the
    /// register dropped the bits it does not have.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Access {
    pub addr: u64,
    /// The bytes transferred, zero-extended.
    pub value: u64,
    pub size: u8,
    pub kind: AccessKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccessKind {
    Load,
    Store,
    /// Read of a device register. Its value is state of the machine.
    DeviceLoad,
    DeviceStore,
    /// A read answered from outside the machine.
    Input,
    /// A character printed on the console.
    Output,
}

/// An exception or interrupt, with the numbers the architecture gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Trap {
    pub interrupt: bool,
    pub cause: u64,
    /// Further information, such as the address or instruction at fault.
    pub value: u64,
}
