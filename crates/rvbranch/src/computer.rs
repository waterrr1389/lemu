//! What every kind of machine has in common.
//!
//! History, debugging and tools are written against [`Computer`], so they work
//! for any instruction set. The trait has only what they need; a machine's own
//! type offers more.

use crate::{Observer, Step};
use std::ops::Range;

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

/// Names and conventions of an instruction set, for those who show a machine or
/// explain what it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Isa {
    pub name: &'static str,
    /// Bytes of an address.
    pub word: u8,
    /// Names of the registers, by number.
    pub registers: &'static [&'static str],
    /// Number of the register that calls and traps leave as they found it.
    pub stack_pointer: u8,
}

/// A place in a machine that holds a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    Register(u8),
    Control(u16),
    Memory { addr: u64, size: u8 },
}

/// Where an instruction makes execution go on, by the conventions of its ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flow {
    /// At the next instruction or at a place in the same function.
    Next,
    /// Somewhere else, without a way back. `indirect` if the address is a
    /// value and not part of the instruction.
    Jump {
        indirect: bool,
    },
    Call,
    Return,
    /// To what an exception or interrupt interrupted.
    TrapReturn,
}

/// How an instruction made a value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Derivation {
    /// It does not depend on the state of the machine.
    Constant,
    /// The value is that of a location before the instruction, perhaps extended
    /// or cut to its low bytes.
    Copy(Location),
    /// As a copy, but made by two instructions: the value is that of register
    /// `from` before the instruction that last wrote register `shifted`.
    CopyBefore { shifted: u8, from: u8 },
    /// Read from outside the machine.
    Input,
    /// Read from a device.
    Device,
    /// Computed from the values of these locations before the instruction.
    Computed(Vec<Location>),
}

/// What a step did with values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Explanation {
    /// Everything it read, also for addresses and conditions.
    pub reads: Vec<Location>,
    /// What it wrote, and how the values were made.
    pub results: Vec<(Location, Derivation)>,
}

/// A deterministic computer whose whole state is a value.
///
/// Two equal computers that are sent the same inputs at the same positions stay
/// equal. The host's clock, threads and files cannot influence one. A step that
/// does not complete leaves its computer equal to what it was.
pub trait Computer: Clone + PartialEq + Send + Sync + 'static {
    /// What can arrive from outside: key presses, characters, interrupts.
    type Input: Clone + PartialEq + std::fmt::Debug + Send + Sync + 'static;
    /// Names what went wrong. Its text is shown to people.
    type Trap: Copy + PartialEq + std::fmt::Debug + std::fmt::Display + Send + Sync + 'static;

    fn isa(&self) -> &'static Isa;
    /// Completed steps since the machine was made. A step executes one
    /// instruction, or takes one interrupt.
    fn position(&self) -> u64;
    fn pc(&self) -> u64;
    fn set_pc(&mut self, pc: u64);
    fn register(&self, index: u8) -> u64;
    /// Bits the register does not have are dropped.
    fn set_register(&mut self, index: u8, value: u64);
    /// A register that controls the machine. `None` if there is none with this
    /// number.
    fn control(&self, index: u16) -> Option<u64>;
    /// Changes a control register, which may keep only some of the bits. False
    /// if there is none with this number.
    fn set_control(&mut self, index: u16, value: u64) -> bool;
    /// Numbers and names of the control registers.
    fn controls(&self) -> Vec<(u16, String)>;
    /// Reads memory without side effects. False if any byte is not memory.
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;
    /// Changes memory. False, without any change, if any byte is not RAM.
    fn write(&mut self, addr: u64, bytes: &[u8]) -> bool;
    /// Delivers something from outside. False, without any change, if this
    /// machine has nothing that could take it.
    #[must_use]
    fn send(&mut self, input: Self::Input) -> bool;
    /// Whether an input is the value for a read that waits. The rest of the
    /// inputs matter from the moment they arrive.
    fn is_answer(input: &Self::Input) -> bool {
        let _ = input;
        false
    }
    /// Where the instruction `raw`, as given to [`Observer::fetch`], makes
    /// execution go on.
    fn flow(&self, raw: u32) -> Flow;
    /// What a completed step did with values. Only the instruction set of this
    /// computer matters, not its state.
    ///
    /// Some values take two instructions to make. `maker` gives the instruction
    /// that last wrote a register before the step, if it is known.
    fn explain(&self, step: &Step, maker: &dyn Fn(u8) -> Option<u32>) -> Explanation;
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
    /// Addresses, in ascending ranges, outside of which the memory of both is
    /// the same.
    fn differing(&self, other: &Self) -> Vec<Range<u64>>;
    /// About how many bytes keeping this computer costs next to `other`, an
    /// older copy of it.
    fn unshared(&self, other: &Self) -> u64 {
        let _ = other;
        size_of::<Self>() as u64
    }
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
