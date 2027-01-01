//! What every kind of machine has in common.
//!
//! History, debugging and tools are written against [`Computer`], so they work
//! for any instruction set. The trait has only what the library itself calls, in
//! history and in views such as [`OnHart`](crate::OnHart). What a machine shows
//! to people or takes from them is in [`Inspect`], and a machine's own type
//! offers more.

use crate::{Disk, Observer, Step, Trap};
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

/// What a machine waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The next instruction reads a value that is not in the machine. It
    /// completes once an answer has been sent.
    Answer {
        /// Address it reads from.
        addr: u64,
        /// Bytes it reads. An answer is cut to them.
        size: u8,
    },
    /// The program sleeps, and no timer will wake it.
    Interrupt,
}

/// Why a hart makes no steps while others could go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Idle {
    /// It sleeps until an interrupt.
    Interrupt,
    /// It waits until another hart tells it that something has happened. An
    /// interrupt ends this, too, and so does that nobody else can go on.
    Event,
    /// It has not been started, or has turned itself off.
    Off,
}

/// The picture a computer shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    /// Pixels in a row.
    pub width: u32,
    /// Number of rows.
    pub height: u32,
    /// Rows from top to bottom, each pixel as `0x00rrggbb`.
    pub pixels: Vec<u32>,
    /// How many pictures the program has declared complete so far.
    pub frames: u64,
}

/// An instruction as assembly text, in its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asm {
    /// The operation, such as `addi`. Common special cases have the names that
    /// assemblers know, such as `li` or `ret`.
    pub mnemonic: String,
    /// Its operands, separated by commas; may be empty.
    pub operands: String,
    /// Destination of a direct branch or jump.
    pub target: Option<u64>,
}

impl std::fmt::Display for Asm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.mnemonic)?;
        if !self.operands.is_empty() {
            write!(f, " {}", self.operands)?;
        }
        Ok(())
    }
}

/// Names and conventions of an instruction set, for those who show a machine or
/// explain what it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Isa {
    /// What it is called, such as `RV32`.
    pub name: &'static str,
    /// Bytes of an address.
    pub word: u8,
    /// Names of the registers, by number.
    pub registers: &'static [&'static str],
    /// The first of them that is for floating point, or their number if there
    /// is none. See [`is_float`](Self::is_float).
    pub first_float: u8,
    /// Number of the register that calls leave as they found it.
    pub stack_pointer: u8,
}

impl Isa {
    /// Whether a register is for floating point. Those come after the others,
    /// and hold 64 bits however wide the others are. A vector register of 128 bits is
    /// two of them.
    pub fn is_float(&self, register: u8) -> bool {
        register >= self.first_float
    }
}

/// A place in a machine that holds a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    /// A register.
    Register {
        /// The hart that has it.
        hart: u8,
        /// Its number.
        index: u8,
    },
    /// A [control register](Computer::control_of).
    Control {
        /// The hart that has it.
        hart: u8,
        /// Its number.
        index: u16,
    },
    /// Bytes in memory, the lowest one first.
    Memory {
        /// Address of the first one.
        addr: u64,
        /// How many. Values are read from up to eight.
        size: u8,
    },
}

/// Where an instruction makes execution go on, by the conventions of its ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flow {
    /// At the next instruction or at a place in the same function.
    Next,
    /// Somewhere else, without a way back. `indirect` if the address is a
    /// value and not part of the instruction.
    Jump {
        /// Whether the address was computed.
        indirect: bool,
    },
    /// Into a function, which is expected to return.
    Call,
    /// Out of a function, back to its caller.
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
    CopyBefore {
        /// The register that the first instruction wrote.
        shifted: u8,
        /// The register that instruction read the value from.
        from: u8,
    },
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

/// What an address space has at an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    /// The address for [`Computer::read`]. What follows in the same 4096 bytes
    /// of the address space follows there, too.
    pub addr: u64,
    /// Whether it belongs to a process: user mode may use it. False for
    /// everything where addresses are not translated.
    pub user: bool,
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

    /// Names and conventions of its instruction set.
    fn isa(&self) -> &'static Isa;
    /// Completed steps since the machine was made. A step executes one
    /// instruction, or takes one interrupt.
    fn position(&self) -> u64;
    /// How many harts it has: processors that share its memory and devices.
    /// They are numbered from 0. Methods that take the number of one panic if
    /// there is none.
    fn harts(&self) -> u8 {
        1
    }
    /// The hart that makes the next step. Each step is one of one hart.
    fn hart(&self) -> u8 {
        0
    }
    /// Address of the instruction that a hart executes next.
    fn pc_of(&self, hart: u8) -> u64;
    /// Lets a hart go on at another address, which is not checked before its
    /// next step.
    fn set_pc_of(&mut self, hart: u8, pc: u64);
    /// The value of a register, zero-extended. Panics if there is no such
    /// register; [`Isa::registers`] has them all.
    fn register_of(&self, hart: u8, index: u8) -> u64;
    /// Changes a register. Bits it does not have are dropped, and one that is
    /// always zero stays so. Panics as [`register_of`](Self::register_of) does.
    fn set_register_of(&mut self, hart: u8, index: u8, value: u64);
    /// The stack pointer that a hart has once it returns from the trap it has
    /// just taken. A machine whose traps leave the stack pointer alone has
    /// nothing to do here; one that gives the handler another stack pointer
    /// tells that of what was interrupted.
    fn resumed_stack_pointer_of(&self, hart: u8) -> u64 {
        self.register_of(hart, self.isa().stack_pointer)
    }
    /// A register that controls a hart. `None` if there is none with this
    /// number.
    fn control_of(&self, hart: u8, index: u16) -> Option<u64>;
    /// The control register that holds what this one shows. Some are only
    /// another name for a register, or for parts of it, and then a write of one
    /// is a write of the other.
    fn whole(&self, control: u16) -> u16 {
        control
    }
    /// Changes a control register, which may keep only some of the bits. False
    /// if there is none with this number.
    fn set_control_of(&mut self, hart: u8, index: u16, value: u64) -> bool;
    /// Numbers and names of the control registers, which all harts have.
    fn controls(&self) -> Vec<(u16, String)>;
    /// Reads memory without side effects. False if any byte is not memory.
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;
    /// The address for [`read`](Self::read) of what a hart would load from `addr`
    /// now. `None` if it could not. Without side effects.
    fn translate_of(&self, hart: u8, addr: u64) -> Option<u64> {
        let _ = hart;
        Some(addr)
    }
    /// What the address space that a hart uses now has at `addr`, whether or not
    /// the hart may use it now. `None` if it has nothing there. Without side
    /// effects.
    fn page_of(&self, hart: u8, addr: u64) -> Option<Page> {
        let _ = hart;
        Some(Page { addr, user: false })
    }
    /// Tells the address spaces of processes apart, by the one that a hart uses.
    /// What handles a trap from a process is still in that of the process at
    /// first. `None` if there is only one, as without translation.
    fn address_space_of(&self, hart: u8) -> Option<u64> {
        let _ = hart;
        None
    }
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
    /// Whether an input may wake a machine that sleeps. An [`Execution`] hands
    /// it over early then, because a machine that sleeps does not get to a later
    /// position.
    ///
    /// [`Execution`]: crate::Execution
    fn wakes(input: &Self::Input) -> bool {
        let _ = input;
        true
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
    /// Makes the following clones cheap by sharing memory with them.
    fn freeze(&mut self);
    /// Addresses, in ascending ranges, outside of which the memory of both is
    /// the same.
    fn differing(&self, other: &Self) -> Vec<Range<u64>>;
    /// Whether nothing was written to `len` bytes of memory at `addr` between
    /// `earlier`, a state that this computer went through, and now. False if
    /// this is not known, which only makes a search take longer.
    fn unwritten_since(&self, earlier: &Self, addr: u64, len: u64) -> bool {
        let _ = (earlier, addr, len);
        false
    }
    /// The same for `len` bytes on the disk from `offset` on.
    fn disk_unwritten_since(&self, earlier: &Self, offset: u64, len: u64) -> bool {
        let _ = (earlier, offset, len);
        false
    }
    /// About how many bytes keeping this computer costs next to `other`, an
    /// older copy of it.
    fn unshared(&self, other: &Self) -> u64 {
        let _ = other;
        size_of::<Self>() as u64
    }
}

/// What a computer has to show to people, and what they send to it, which its
/// history never asks for. Whoever shows any kind of machine is written against
/// this.
pub trait Inspect: Computer {
    /// Whether a register from [`Isa::first_float`] on holds a number of floating point.
    /// If not, its bits can be anything, as those of half a vector register.
    const FLOATS_ARE_NUMBERS: bool;

    /// What the screen shows now, if there is one.
    fn screen(&self) -> Option<Screen> {
        None
    }
    /// Bytes of the instruction whose lowest 16 bits are `first`. What is no
    /// instruction has the length of one, too.
    fn instruction_len(&self, first: u16) -> u8;
    /// The instruction `raw` at `pc` in assembly, or its bytes as data if there
    /// is no such instruction. `name` tells what the address that it jumps to
    /// is called.
    fn disassemble(&self, raw: u32, pc: u64, name: impl FnOnce(u64) -> Option<String>) -> Asm;
    /// The register that is always zero, if the instruction set has one.
    fn zero_register(&self) -> Option<u8>;
    /// The level of privilege that a hart is in. A higher one may do more.
    fn level_of(&self, hart: u8) -> u8;
    /// Why a hart makes no step when it would be its turn. `None` if it does.
    fn idle_of(&self, hart: u8) -> Option<Idle>;
    /// What the bits of a register for floating point stand for: a number, or the bits
    /// themselves where nothing tells what they mean, as in a vector register.
    fn float_text(bits: u64) -> String;
    /// The name for a trap that was no interrupt.
    fn fault(trap: Trap) -> Self::Trap;
    /// Value of the machine's clock, which has 10 million ticks in a second
    /// and follows the step count.
    fn time(&self) -> u64;
    /// Whether it has a serial line, which takes characters one by one.
    fn has_serial(&self) -> bool;
    /// The disk, if the machine has one with something on it. Of several, the
    /// first.
    fn disk(&self) -> Option<&Disk>;
    /// The RAM, as ascending ranges of addresses.
    fn memory(&self) -> impl Iterator<Item = Range<u64>>;
    /// The input that is the value for a load that waits.
    fn answer(value: u64) -> Self::Input;
    /// The input that is a character for the serial line.
    fn serial(byte: u8) -> Self::Input;
    /// The input that is a key pressed or released.
    fn key(code: u8, down: bool) -> Self::Input;
    /// The input that makes an interrupt pending. What `number` means, and
    /// whether somebody else decides which hart gets it, is up to the instruction
    /// set.
    fn interrupt(hart: u8, number: u8) -> Self::Input;
    /// The input that gives the turn to a hart for so many steps.
    fn turn(hart: u8, steps: u64) -> Self::Input;
    /// Whether an input changes how the harts take turns.
    fn sets_turns(input: &Self::Input) -> bool;
    /// Why the machine does not take an input that [`send`](Computer::send)
    /// refused.
    fn refusal(&self, input: &Self::Input) -> String;
}

/// A machine set aside, to start any number of others from. It cannot run or
/// change.
#[derive(Clone, PartialEq)]
pub struct Snapshot<C>(C);

impl<C: Computer> Snapshot<C> {
    /// Sets a copy aside. The computer itself stays as it is, and shares its
    /// memory with the copy from now on.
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
