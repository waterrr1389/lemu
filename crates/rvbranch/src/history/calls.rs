//! Call structure, recovered from the jumps a program really made.
//!
//! Calls nest on a stack, and an operating system has one for each thread. A
//! trap adds the handler to the stack it interrupted. If the handler then
//! returns with another stack pointer than it was entered with, it has switched
//! threads: the interrupted stack is set aside under its stack pointer, and
//! returning with that one brings it back.

use super::address_map::AddressMap;
use super::recording::Recording;
use crate::{Computer, Execution, Flow, Observer, Stop, Symbols, Trap};
use std::sync::Arc;

/// A call as far as it ran without a switch to another thread, or everything
/// around the calls at depth 0. It covers the steps from position `start` to
/// `end`.
///
/// A function that ends in a tail call is followed at the same depth by the
/// one it jumped to, without a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The first step in it. The call is the step before.
    pub start: u64,
    /// The first step after it.
    pub end: u64,
    /// Address the function was entered at.
    pub func: u64,
    /// Tells the stacks of different threads apart.
    pub thread: u32,
    /// Entered by an exception or interrupt instead of a call.
    pub trap: bool,
    /// It was entered before the window, so neither its caller nor its entry
    /// is known. `func` is the function it was in.
    pub partial: bool,
}

struct Open {
    /// Where the visible part of the frame begins.
    start: u64,
    func: u64,
    /// `None` if the frame was entered by a jump and has no caller.
    returns_to: Option<u64>,
    /// The stack pointer when a trap entered it, `None` for other frames.
    trapped_at: Option<u64>,
    partial: bool,
}

impl Open {
    fn visible(&self, thread: u32, end: u64) -> Frame {
        Frame {
            start: self.start,
            end,
            func: self.func,
            thread,
            trap: self.trapped_at.is_some(),
            partial: self.partial,
        }
    }
}

/// Open frames of one thread, indexed so that an unwind of any distance is
/// found without searching through a deep recursion.
#[derive(Default)]
struct Stack {
    thread: u32,
    open: Vec<Open>,
    by_return: AddressMap<Vec<usize>>,
    by_function: AddressMap<Vec<usize>>,
    /// Depths of the frames that a trap entered.
    traps: Vec<usize>,
}

fn innermost(index: &AddressMap<Vec<usize>>, addr: u64) -> Option<usize> {
    index.get(&addr)?.last().copied()
}

/// What call structure needs to know about a step.
pub(super) struct Jump {
    pub pc: u64,
    pub len: u8,
    pub next: u64,
    pub flow: Flow,
    pub trap: bool,
}

pub(super) struct Calls {
    symbols: Arc<Symbols>,
    stack: Stack,
    /// Stacks of other threads by the stack pointer they continue with.
    /// Each comes with the place where it was interrupted.
    suspended: AddressMap<Vec<(Stack, Option<u64>)>>,
    threads: u32,
    /// Frames by depth, ascending at each. The last ones belong to the frames
    /// open now. `None` if only the present matters.
    frames: Option<Vec<Vec<Frame>>>,
    /// Whether threads may have been running before this began.
    partial: bool,
    /// Whether the frame it began in has returned.
    left: bool,
}

const OPEN: u64 = u64::MAX;

impl Calls {
    /// Begins at a position with the machine at `pc`. If `partial`, it may be
    /// in the middle of calls.
    pub fn new(symbols: Arc<Symbols>, position: u64, pc: u64, partial: bool, keep: bool) -> Self {
        let mut calls = Self {
            symbols,
            stack: Stack::default(),
            suspended: AddressMap::default(),
            threads: 1,
            frames: keep.then(Vec::new),
            partial,
            left: false,
        };
        calls.push_bottom(position, pc, partial);
        calls
    }

    fn push_bottom(&mut self, start: u64, pc: u64, partial: bool) {
        let function = self.symbols.function_at(pc).filter(|_| partial);
        let func = function.map_or(pc, |f| f.addr);
        self.push(Open {
            start,
            func,
            returns_to: None,
            trapped_at: None,
            partial,
        });
    }

    /// Depth of the instruction that executes next, 0 outside of calls.
    pub fn depth(&self) -> usize {
        self.stack.open.len() - 1
    }

    /// The open frames, the outermost first, as far as they got until `end`.
    fn open_frames(&self, end: u64) -> Vec<Frame> {
        let thread = self.stack.thread;
        let open = self.stack.open.iter();
        open.map(|frame| frame.visible(thread, end)).collect()
    }

    fn push(&mut self, frame: Open) {
        let depth = self.stack.open.len();
        if let Some(addr) = frame.returns_to {
            self.stack.by_return.entry(addr).or_default().push(depth);
        }
        self.stack
            .by_function
            .entry(frame.func)
            .or_default()
            .push(depth);
        if frame.trapped_at.is_some() {
            self.stack.traps.push(depth);
        }
        self.show(depth, &frame);
        self.stack.open.push(frame);
    }

    fn show(&mut self, depth: usize, frame: &Open) {
        if let Some(frames) = &mut self.frames {
            if frames.len() == depth {
                frames.push(vec![]);
            }
            frames[depth].push(frame.visible(self.stack.thread, OPEN));
        }
    }

    /// Ends the visible part of the frame at `depth`.
    fn hide(&mut self, depth: usize, end: u64) {
        if let Some(frames) = &mut self.frames
            && let Some(last) = frames[depth].last_mut()
        {
            last.end = end;
            // A frame that is left at once has no steps of its own.
            if last.start == end {
                frames[depth].pop();
            }
        }
    }

    /// Closes frames until `depth` of them remain.
    fn unwind(&mut self, depth: usize, end: u64) {
        while self.stack.open.len() > depth {
            let frame = self.stack.open.pop().expect("longer than depth");
            let at = self.stack.open.len();
            if let Some(addr) = frame.returns_to {
                self.stack.by_return.get_mut(&addr).expect("pushed").pop();
            }
            self.stack
                .by_function
                .get_mut(&frame.func)
                .expect("pushed")
                .pop();
            if frame.trapped_at.is_some() {
                self.stack.traps.pop();
            }
            self.hide(at, end);
        }
    }

    /// Follows a completed step from `position`. `stack_pointer` is its value
    /// after the step.
    pub fn follow(&mut self, position: u64, jump: &Jump, stack_pointer: u64) {
        let end = position + 1;
        let next = jump.next;
        if jump.trap {
            let frame = Open {
                start: end,
                func: next,
                returns_to: Some(jump.pc),
                trapped_at: Some(stack_pointer),
                partial: false,
            };
            return self.push(frame);
        }
        match jump.flow {
            Flow::Next => return,
            Flow::TrapReturn => return self.return_from_trap(end, next, stack_pointer),
            Flow::Call => {
                let frame = Open {
                    start: end,
                    func: next,
                    returns_to: Some(jump.pc.wrapping_add(jump.len.into())),
                    trapped_at: None,
                    partial: false,
                };
                return self.push(frame);
            }
            Flow::Return | Flow::Jump { .. } => {}
        }
        let symbols = self.symbols.clone();
        let from = symbols.function_at(jump.pc).map(|f| f.addr);
        let to = symbols.function_at(next).map(|f| f.addr);
        if jump.flow == Flow::Return {
            if let Some(depth) = innermost(&self.stack.by_return, next) {
                return self.unwind(depth, end);
            }
            // A return to nobody's return address, into the middle of a
            // caller: longjmp to a setjmp that has itself returned.
            if to != from
                && to != Some(next)
                && let Some(depth) = to.and_then(|f| innermost(&self.stack.by_function, f))
            {
                return self.unwind(depth + 1, end);
            }
            if self.stack.open.len() == 1 && self.stack.open[0].partial {
                return self.leave(end, next);
            }
        }
        // Assembly may keep its return address in any register. A jump within
        // one function is a jump table even if it lands there.
        let indirect = jump.flow == Flow::Jump { indirect: true };
        let depth = self.depth();
        if indirect
            && (to.is_none() || to != from)
            && self.stack.open[depth].returns_to == Some(next)
        {
            return self.unwind(depth, end);
        }
        if to == Some(next) && from != to {
            let last = &self.stack.open[depth];
            let (returns_to, partial) = (last.returns_to, last.partial);
            // A complete outermost frame stays open: it stands for everything.
            // A handler stays too, since the return from its trap ends it.
            let replaced = partial || depth > 0 && last.trapped_at.is_none();
            if replaced {
                self.unwind(depth, end);
            }
            self.push(Open {
                start: end,
                func: next,
                returns_to: returns_to.filter(|_| replaced),
                trapped_at: None,
                partial,
            });
        }
    }

    /// Goes on in the unknown caller of the partial frame at the bottom.
    fn leave(&mut self, end: u64, next: u64) {
        self.unwind(0, end);
        self.push_bottom(end, next, true);
        self.left |= self.stack.thread == 0;
    }

    fn return_from_trap(&mut self, end: u64, next: u64, stack_pointer: u64) {
        let open = &self.stack.open;
        let entered_with = |&&depth: &&usize| open[depth].trapped_at == Some(stack_pointer);
        if let Some(&depth) = self.stack.traps.iter().rev().find(entered_with) {
            return self.unwind(depth, end);
        }
        let Some(&handler) = self.stack.traps.last() else {
            // It returns from a trap that nobody saw: one before the window, or
            // one made up to enter a program for the first time.
            return if self.stack.open[0].partial {
                self.leave(end, next)
            } else {
                self.start_thread(end, next)
            };
        };
        let key = self.stack.open[handler].trapped_at.expect("a trap");
        let resumes_at = self.stack.open[handler].returns_to;
        self.unwind(handler, end);
        for depth in 0..self.stack.open.len() {
            self.hide(depth, end);
        }
        let waiting = self.suspended.entry(stack_pointer).or_default();
        // Address spaces may use equal stack pointers. Then the place where the
        // thread was interrupted decides, or the instruction after it.
        let resumed = waiting
            .iter()
            .rposition(|(_, at)| at.is_some_and(|at| next.wrapping_sub(at) <= 4))
            .or(waiting.len().checked_sub(1))
            .map(|i| waiting.remove(i).0);
        let old = match resumed {
            Some(stack) => {
                let old = std::mem::replace(&mut self.stack, stack);
                let mut open = std::mem::take(&mut self.stack.open);
                for (depth, frame) in open.iter_mut().enumerate() {
                    frame.start = end;
                    self.show(depth, frame);
                }
                self.stack.open = open;
                old
            }
            None => self.replace_stack(end, next),
        };
        self.suspended
            .entry(key)
            .or_default()
            .push((old, resumes_at));
    }

    /// Goes on in a thread that is seen for the first time, for good.
    fn start_thread(&mut self, end: u64, next: u64) {
        self.unwind(0, end);
        self.replace_stack(end, next);
    }

    /// Puts an empty stack in place and returns the other one.
    fn replace_stack(&mut self, end: u64, next: u64) -> Stack {
        let stack = Stack {
            thread: self.threads,
            ..Stack::default()
        };
        self.threads += 1;
        let old = std::mem::replace(&mut self.stack, stack);
        self.push_bottom(end, next, self.partial);
        old
    }

    /// The deepest nesting of the steps before `end`.
    pub fn max_depth(&self, end: u64) -> usize {
        let frames = self.frames.as_deref().unwrap_or_default();
        let deepest = frames.iter().rposition(|frames| {
            // Frames that came last may have no steps yet.
            frames.first().is_some_and(|frame| frame.start < end)
        });
        deepest.unwrap_or(0)
    }

    /// Frames at one depth. Those still open end at `OPEN`.
    pub fn at_depth(&self, depth: usize) -> &[Frame] {
        self.frames
            .as_ref()
            .and_then(|f| f.get(depth))
            .map_or(&[], Vec::as_slice)
    }

    /// The frame at `depth` that contains the step from `position`, or would
    /// contain the next one.
    pub fn containing(&self, depth: usize, position: u64) -> Frame {
        let frames = self.at_depth(depth);
        frames[frames.partition_point(|f| f.start <= position) - 1]
    }
}

/// Remembers how recently seen instructions make execution go on.
pub(super) struct Flows(Vec<(u32, Flow)>);

impl Flows {
    const SIZE: usize = 1024;

    pub fn new() -> Self {
        // Zero is no instruction, so these entries match nothing.
        Self(vec![(0, Flow::Next); Self::SIZE])
    }

    pub fn of<C: Computer>(&mut self, computer: &C, raw: u32) -> Flow {
        let slot = &mut self.0[(raw ^ raw >> 12) as usize % Self::SIZE];
        if slot.0 != raw {
            *slot = (raw, computer.flow(raw));
        }
        slot.1
    }
}

/// Listens to a run and keeps the calls that are open.
struct Listener {
    calls: Calls,
    flows: Flows,
    /// The step that is being executed.
    position: u64,
    pc: u64,
    inst: Option<(u32, u8)>,
    trap: bool,
}

impl Listener {
    fn new<C: Computer>(computer: &C, symbols: &Arc<Symbols>, partial: bool) -> Self {
        let (position, pc) = (computer.position(), computer.pc());
        Self {
            calls: Calls::new(symbols.clone(), position, pc, partial, false),
            flows: Flows::new(),
            position,
            pc,
            inst: None,
            trap: false,
        }
    }

    /// Takes note of the step that led to the present state, if there was one.
    fn follow<C: Computer>(&mut self, computer: &C) -> Option<Jump> {
        let next = computer.pc();
        if computer.position() == self.position {
            // It may have been changed from outside.
            self.pc = next;
            return None;
        }
        let (raw, len) = self.inst.take().unwrap_or((0, 0));
        let trap = std::mem::take(&mut self.trap);
        let jump = Jump {
            pc: self.pc,
            len,
            next,
            flow: match trap || len == 0 {
                true => Flow::Next,
                false => self.flows.of(computer, raw),
            },
            trap,
        };
        if trap || jump.flow != Flow::Next {
            let stack_pointer = computer.register(computer.isa().stack_pointer);
            self.calls.follow(self.position, &jump, stack_pointer);
        }
        self.position = computer.position();
        self.pc = next;
        Some(jump)
    }
}

impl<C: Computer> Observer<C> for Listener {
    fn stop(&mut self, computer: &C) -> bool {
        self.follow(computer);
        false
    }
    fn fetch(&mut self, _: u64, raw: u32, len: u8) {
        self.inst = Some((raw, len));
    }
    fn trap(&mut self, _: Trap, _: u64) {
        self.trap = true;
    }
}

/// An observer that stops a run once the machine is out of what a step enters,
/// or out of the present function. It may be used for several runs of one
/// machine in succession.
///
/// Other threads that run in between, and handlers of interrupts, do not count.
pub struct Stepper {
    listener: Listener,
    out: bool,
    /// Where a trap interrupted the present function.
    interrupted: Option<u64>,
}

impl Stepper {
    /// Stops at the next instruction of the present function, or in its caller.
    pub fn over<C: Computer>(computer: &C, symbols: &Arc<Symbols>) -> Self {
        Self::new(computer, symbols, false)
    }

    /// Stops where the present function has returned to.
    pub fn out<C: Computer>(computer: &C, symbols: &Arc<Symbols>) -> Self {
        Self::new(computer, symbols, true)
    }

    fn new<C: Computer>(computer: &C, symbols: &Arc<Symbols>, out: bool) -> Self {
        Self {
            listener: Listener::new(computer, symbols, true),
            out,
            interrupted: None,
        }
    }

    fn is_home(&self) -> bool {
        let calls = &self.listener.calls;
        calls.stack.thread == 0 && calls.depth() == 0
    }
}

impl<C: Computer> Observer<C> for Stepper {
    fn stop(&mut self, computer: &C) -> bool {
        let was_home = self.is_home();
        let Some(jump) = self.listener.follow(computer) else {
            return false;
        };
        if jump.trap && was_home {
            self.interrupted = Some(jump.pc);
        }
        // After an interrupt or a page fault, the instruction is still to come.
        let again = jump.flow == Flow::TrapReturn && self.interrupted == Some(jump.next);
        self.is_home() && (self.listener.calls.left || !self.out && !again)
    }
    fn fetch(&mut self, pc: u64, raw: u32, len: u8) {
        Observer::<C>::fetch(&mut self.listener, pc, raw, len);
    }
    fn trap(&mut self, trap: Trap, to: u64) {
        Observer::<C>::trap(&mut self.listener, trap, to);
    }
}

impl<C: Computer> Recording<C> {
    /// The calls that the step from `position` is in, or that the next one
    /// would be in, the outermost first. Their `end` is `position`.
    ///
    /// This says the same as a [`Trace`](super::Trace) from the start, and needs
    /// no memory for the steps, but executes all of them again. `None` if the
    /// position is not in the recording or if this was cancelled.
    pub fn call_stack(&self, position: u64, symbols: &Arc<Symbols>) -> Option<Vec<Frame>> {
        if !(self.start()..=self.end()).contains(&position) {
            return None;
        }
        let mut replay = self.replay_at(self.start())?;
        let mut listener = Listener::new(&replay.computer, symbols, false);
        // What an edit does to the machine is not the work of the step before
        // it, so the listener looks at each such position before and after.
        while let Some(&(at, _)) = replay.events.get(replay.next)
            && at < position
        {
            replay.run(at, &mut listener);
            if self.is_cancelled() {
                return None;
            }
        }
        replay.run(position, &mut listener);
        (!self.is_cancelled()).then(|| listener.calls.open_frames(position))
    }
}

impl<C: Computer> Execution<C> {
    /// Executes a step and, if it enters a function or handler, everything up
    /// to the return from there. `Met` means that it got there within `limit`
    /// steps. Use a [`Stepper`] to do this in several parts.
    pub fn step_over(&mut self, limit: u64, symbols: &Arc<Symbols>) -> Stop<C::Trap> {
        let mut stepper = Stepper::over(self.machine(), symbols);
        self.run_with(limit, &mut stepper)
    }

    /// Runs until the present function has returned.
    pub fn step_out(&mut self, limit: u64, symbols: &Arc<Symbols>) -> Stop<C::Trap> {
        let mut stepper = Stepper::out(self.machine(), symbols);
        self.run_with(limit, &mut stepper)
    }
}
