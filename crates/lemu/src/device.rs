//! What the devices of all machines have in common.

/// Steps for each tick of the 10 MHz clock: a machine behaves like one that
/// executes 100 million instructions per second.
pub const STEPS_PER_TICK: u64 = 10;
pub(crate) const TICKS_PER_SECOND: u32 = 10_000_000;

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
    /// [`Disk::serve`](crate::Disk::serve).
    Notify,
    Fault,
}

/// `size` bytes at `offset` of a 64-bit register, if they lie inside it.
pub(crate) fn part(register: u64, offset: u64, size: u8) -> Loaded {
    if offset + u64::from(size) > 8 {
        return Loaded::Fault;
    }
    let mask = u64::MAX >> (64 - 8 * u32::from(size));
    Loaded::Value(register >> (8 * offset) & mask)
}
