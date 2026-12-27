//! What every kind of machine has in common.
//!
//! History, debugging and tools are written against [`Computer`], so they work
//! for any instruction set. The trait has only what they need; a machine's own
//! type offers more.

use crate::Observer;

/// Why a machine is not running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop<T> {
    /// The observer or condition asked for it.
    Met,
    /// The instruction budget is used up.
    Limit,
    /// The program ended with this exit code.
    Halted(u64),
    /// Nothing can happen until something arrives from outside.
    Waiting(Wait),
    /// The instruction cannot execute, and no handler could take over.
    Fault(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The next instruction reads a value that is not in the machine. It
    /// completes once an answer has been sent.
    Answer { addr: u64, size: u8 },
    /// The program sleeps, and no timer will wake it.
    Interrupt,
}

/// The picture a computer shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    /// Rows from top to bottom, each pixel as `0x00rrggbb`.
    pub pixels: Vec<u32>,
    /// How many pictures the program has declared complete so far.
    pub frames: u64,
}

/// A deterministic computer whose whole state is a value.
///
/// Two equal computers that are sent the same inputs at the same positions stay
/// equal. The host's clock, threads and files cannot influence one.
pub trait Computer: Clone + PartialEq + Send + Sync + 'static {
    /// What can arrive from outside: key presses, characters, interrupts.
    type Input: Clone + PartialEq + std::fmt::Debug + Send + Sync + 'static;
    /// Names what went wrong. Its text is shown to people.
    type Trap: Copy + PartialEq + std::fmt::Debug + std::fmt::Display + Send + Sync + 'static;

    /// Completed steps since the machine was made. A step executes one
    /// instruction, or takes one interrupt.
    fn position(&self) -> u64;
    fn pc(&self) -> u64;
    fn set_pc(&mut self, pc: u64);
    fn register(&self, index: u8) -> u64;
    /// Bits the register does not have are dropped.
    fn set_register(&mut self, index: u8, value: u64);
    /// Reads memory without side effects. False if any byte is not memory.
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;
    /// Changes memory. False, without any change, if any byte is not RAM.
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool;
    /// Delivers something from outside. False, without any change, if this
    /// machine has nothing that could take it.
    #[must_use]
    fn send(&mut self, input: Self::Input) -> bool;
    /// Runs at most `limit` steps.
    fn run_with<O: Observer<Self>>(&mut self, limit: u64, observer: &mut O) -> Stop<Self::Trap>;
    /// Takes what was printed since the last call.
    fn take_output(&mut self) -> Vec<u8>;
    /// What the screen shows now, if there is one.
    fn screen(&self) -> Option<Screen> {
        None
    }
    /// Makes the following clones cheap by sharing memory with them.
    fn freeze(&mut self);
}

/// A machine set aside, to start any number of others from. It cannot run or
/// change.
#[derive(Clone, PartialEq)]
pub struct Snapshot<C>(C);

impl<C: Computer> Snapshot<C> {
    pub fn of(computer: &mut C) -> Self {
        computer.freeze();
        Self(computer.clone())
    }

    /// An independent machine that continues from here.
    pub fn fork(&self) -> C {
        self.0.clone()
    }
}

impl<C> std::ops::Deref for Snapshot<C> {
    type Target = C;
    fn deref(&self) -> &C {
        &self.0
    }
}
