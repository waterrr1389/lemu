//! What the devices of all machines have in common.

/// Steps for each tick of the 10 MHz clock: a machine behaves like one that
/// executes 100 million instructions per second.
pub const STEPS_PER_TICK: u64 = 10;

/// What a device gives to a load.
pub(crate) enum Loaded {
    Value(u64),
    /// The value has to come from outside.
    Ask,
    Fault,
}

/// What a device makes of a store.
pub(crate) enum Stored {
    Done,
    Print(u8),
    Halt(u64),
    SetTime(u64),
    /// The device now reads and writes memory by itself, see
    /// [`Disk::serve`](crate::riscv::device::Disk::serve).
    Notify,
    Fault,
}
