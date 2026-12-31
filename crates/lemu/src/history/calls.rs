//! Call structure, recovered from the jumps a program really made.
//!
//! Calls nest on a stack, and an operating system has one for each thread. A
//! trap adds the handler to the stack it interrupted. If the handler then
//! returns with another stack pointer than what it interrupted had, it has
//! switched threads: the interrupted stack is set aside under its stack
//! pointer, and returning with that one brings it back.
//!
//! A kernel also switches threads without a trap: a function saves the return
//! address and the stack pointer, loads those of another thread, and returns
//! there. A return with another stack pointer than the call had tells.
//!
//! Each hart runs a thread. Those set aside belong to nobody, since any hart may
//! go on with them.

use super::address_map::AddressMap;
use super::recording::{Recording, Replay};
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
    /// The first step in it, since the thread went on if it was switched away
    /// from.
    pub start: u64,
    /// The first step after it.
    pub end: u64,
    /// Address the function was entered at. If nothing in the window entered
    /// it, that of the function that the thread was in.
    pub func: u64,
    /// The step that entered it: a call, a jump, or one that trapped. `None` if
    /// nothing in the window did.
    pub call: Option<u64>,
    /// Tells the stacks of different threads apart.
    pub thread: u32,
    /// The hart that the thread ran on.
    pub hart: u8,
    /// Entered by an exception or interrupt instead of a call.
    pub trap: bool,
    /// It was entered before the window, so neither its caller nor its entry
    /// is known. `func` is the function it was in.
    pub partial: bool,
}

impl Frame {
    /// The position in which it was entered, also if other threads ran since.
    /// If that is not known, the first one in it.
    pub fn entered(&self) -> u64 {
        self.call.map_or(self.start, |call| call + 1)
    }
}

struct Open {
    /// Where the visible part of the frame begins.
    start: u64,
    func: u64,
    /// The step that entered it.
    call: Option<u64>,
    /// `None` if the frame was entered by a jump and has no caller.
    returns_to: Option<u64>,
    /// The stack pointer when it was called, `None` for other frames.
    called_with: Option<u64>,
    /// The stack pointer that a return from the trap that entered it leads to
    /// if the thread stays the same, and the address space that was in use.
    /// `None` for other frames.
    trapped_at: Option<(u64, Option<u64>)>,
    partial: bool,
}

impl Open {
    fn visible(&self, thread: u32, hart: u8, end: u64) -> Frame {
        Frame {
            start: self.start,
            end,
            func: self.func,
            call: self.call,
            thread,
            hart,
            trap: self.trapped_at.is_some(),
            partial: self.partial,
        }
    }
}

/// A thread that is set aside.
struct Waiting {
    stack: Stack,
    /// Where it goes on.
    at: Option<u64>,
    /// The address space that was in use when it was left.
    space: Option<u64>,
}

/// Processes use equal addresses, also for their stacks. So where execution goes
/// on in one, this is its address space, which tells it apart. `None` in a
/// kernel, whose threads may run in the address space of any process. A kernel is
/// always in memory; a process may have to wait for the page it goes on in.
fn process<C: Computer>(computer: &C, hart: u8) -> Option<u64> {
    let page = computer.page_of(hart, computer.pc_of(hart));
    let in_kernel = page.is_some_and(|page| !page.user);
    computer.address_space_of(hart).filter(|_| !in_kernel)
}

fn stack_pointer<C: Computer>(computer: &C, hart: u8) -> u64 {
    computer.register_of(hart, computer.isa().stack_pointer)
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
    /// The hart that made it.
    pub hart: u8,
    pub pc: u64,
    pub len: u8,
    pub next: u64,
    pub flow: Flow,
    pub trap: bool,
}

pub(super) struct Calls {
    symbols: Arc<Symbols>,
    /// The hart that made the step followed last, and the thread that it runs.
    hart: u8,
    stack: Stack,
    /// The threads that the other harts run, by hart. The place of that one is
    /// empty.
    others: Vec<Stack>,
    /// Other threads that were interrupted, by the stack pointer they continue
    /// with.
    suspended: AddressMap<Vec<Waiting>>,
    /// Those that a function switched away from, also by stack pointer. They go
    /// on where that function returns to.
    switched: AddressMap<Vec<Waiting>>,
    /// How many threads there have been. The first ones are those that the harts
    /// began in, with their numbers.
    threads: u32,
    /// Frames by hart and depth, ascending at each. The last ones belong to the
    /// frames open now. `None` if only the present matters.
    frames: Option<Vec<Vec<Vec<Frame>>>>,
    /// Whether threads may have been running before this began.
    partial: bool,
    /// The thread that it began in: that of the hart which made the first step.
    home: u32,
    /// Whether the frame that thread was in has returned.
    left: bool,
}

const OPEN: u64 = u64::MAX;

impl Calls {
    /// Begins with a computer as it is. If `partial`, it may be in the middle of
    /// calls. The frames that ended are kept if `keep`.
    pub fn new<C: Computer>(
        computer: &C,
        symbols: Arc<Symbols>,
        partial: bool,
        keep: bool,
    ) -> Self {
        let harts = usize::from(computer.harts());
        let mut calls = Self {
            symbols,
            hart: 0,
            stack: Stack::default(),
            others: (0..computer.harts())
                .map(|hart| Stack {
                    thread: hart.into(),
                    ..Stack::default()
                })
                .collect(),
            suspended: AddressMap::default(),
            switched: AddressMap::default(),
            threads: computer.harts().into(),
            frames: keep.then(|| vec![vec![]; harts]),
            partial,
            home: computer.hart().into(),
            left: false,
        };
        for hart in 0..computer.harts() {
            calls.turn_to(hart);
            calls.push_bottom(computer.position(), computer.pc_of(hart), partial);
        }
        calls.turn_to(computer.hart());
        calls
    }

    /// Puts the thread that a hart runs in place.
    fn turn_to(&mut self, hart: u8) {
        if hart != self.hart {
            self.others.swap(self.hart.into(), hart.into());
            std::mem::swap(&mut self.stack, &mut self.others[usize::from(self.hart)]);
            self.hart = hart;
        }
    }

    fn stack_of(&self, hart: u8) -> &Stack {
        if hart == self.hart {
            &self.stack
        } else {
            &self.others[usize::from(hart)]
        }
    }

    fn push_bottom(&mut self, start: u64, pc: u64, partial: bool) {
        let function = self.symbols.function_at(pc);
        let func = function.map_or(pc, |f| f.addr);
        self.push(Open {
            start,
            func,
            call: None,
            returns_to: None,
            called_with: None,
            trapped_at: None,
            partial,
        });
    }

    /// Depth of the instruction that a hart executes next, 0 outside of calls.
    pub fn depth(&self, hart: u8) -> usize {
        self.stack_of(hart).open.len() - 1
    }

    /// The open frames of a hart, the outermost first, as far as they got until
    /// `end`.
    fn open_frames(&self, hart: u8, end: u64) -> Vec<Frame> {
        let stack = self.stack_of(hart);
        let open = stack.open.iter();
        open.map(|frame| frame.visible(stack.thread, hart, end))
            .collect()
    }

    /// Whether a hart is in the frame that this began in, or where that has
    /// returned to.
    fn is_home(&self, hart: u8) -> bool {
        self.stack_of(hart).thread == self.home && (self.left || self.depth(hart) == 0)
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
            let frames = &mut frames[usize::from(self.hart)];
            if frames.len() == depth {
                frames.push(vec![]);
            }
            frames[depth].push(frame.visible(self.stack.thread, self.hart, OPEN));
        }
    }

    /// Ends the visible part of the frame at `depth`.
    fn hide(&mut self, depth: usize, end: u64) {
        if let Some(frames) = &mut self.frames
            && let frames = &mut frames[usize::from(self.hart)]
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

    /// A step has started a hart, which goes on at `pc` from position `end` on and has
    /// no calls yet.
    pub fn start_hart(&mut self, hart: u8, pc: u64, end: u64) {
        let present = self.hart;
        self.turn_to(hart);
        self.unwind(0, end);
        self.push_bottom(end, pc, false);
        self.left |= self.stack.thread == self.home;
        self.turn_to(present);
    }

    /// Follows a completed step from `position`, with the computer as it is
    /// after the step.
    pub fn follow<C: Computer>(&mut self, position: u64, jump: &Jump, computer: &C) {
        if !jump.trap && jump.flow == Flow::Next {
            return;
        }
        let hart = jump.hart;
        self.turn_to(hart);
        let stack_pointer = stack_pointer(computer, hart);
        let end = position + 1;
        let next = jump.next;
        if jump.trap {
            let frame = Open {
                start: end,
                func: next,
                call: Some(position),
                returns_to: Some(jump.pc),
                called_with: None,
                trapped_at: Some((
                    computer.resumed_stack_pointer_of(hart),
                    computer.address_space_of(hart),
                )),
                partial: false,
            };
            return self.push(frame);
        }
        match jump.flow {
            Flow::Next => return,
            Flow::TrapReturn => return self.return_from_trap(end, next, computer, hart),
            Flow::Call => {
                let frame = Open {
                    start: end,
                    func: next,
                    call: Some(position),
                    returns_to: Some(jump.pc.wrapping_add(jump.len.into())),
                    called_with: Some(stack_pointer),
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
            if self.switch(end, next, computer, hart) {
                return;
            }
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
            // The first threads begin with the program, so nobody called them. A
            // later one may begin inside calls, as a process that is forked does.
            let is_first = (self.stack.thread as usize) < self.others.len();
            let is_called = self.stack.open[0].partial || !is_first;
            if self.stack.open.len() == 1 && is_called {
                return self.leave(end, next);
            }
        }
        // Assembly may keep its return address in any register. A jump within
        // one function is a jump table even if it lands there.
        let indirect = jump.flow == Flow::Jump { indirect: true };
        let depth = self.stack.open.len() - 1;
        if indirect
            && (to.is_none() || to != from)
            && self.stack.open[depth].returns_to == Some(next)
        {
            return self.unwind(depth, end);
        }
        if to == Some(next) && from != to {
            let last = &self.stack.open[depth];
            let (returns_to, called_with) = (last.returns_to, last.called_with);
            let partial = last.partial;
            // A complete outermost frame stays open: it stands for everything.
            // A handler stays too, since the return from its trap ends it.
            let replaced = partial || depth > 0 && last.trapped_at.is_none();
            if replaced {
                self.unwind(depth, end);
            }
            self.push(Open {
                start: end,
                func: next,
                call: (!partial).then_some(position),
                returns_to: returns_to.filter(|_| replaced),
                called_with: called_with.filter(|_| replaced),
                trapped_at: None,
                partial,
            });
        }
    }

    /// Goes on in the unknown caller of the frame at the bottom.
    fn leave(&mut self, end: u64, next: u64) {
        let partial = self.stack.open[0].partial;
        self.unwind(0, end);
        self.push_bottom(end, next, partial);
        self.left |= self.stack.thread == self.home;
    }

    /// Follows a return to `next` if it leads to another thread. False if it
    /// stays in this one.
    fn switch<C: Computer>(&mut self, end: u64, next: u64, computer: &C, hart: u8) -> bool {
        // Most that a function takes from the stack for its caller, which some
        // compilers let save the registers.
        const SAVED: u64 = 256;
        let last = self.stack.open.last().expect("the bottom is always open");
        let (Some(at), Some(key)) = (last.returns_to, last.called_with) else {
            return false;
        };
        let stack_pointer = stack_pointer(computer, hart);
        if key == stack_pointer {
            return false;
        }
        let known = self.switched.get_mut(&stack_pointer).and_then(|waiting| {
            let process = process(computer, hart);
            let fits = |thread: &Waiting| {
                thread.at == Some(next) && (process.is_none() || thread.space == process)
            };
            let last = waiting.iter().rposition(fits)?;
            Some(waiting.remove(last).stack)
        });
        let resumed = known.is_some();
        // A longjmp goes back to where one of the open calls was made.
        let open = self.stack.open.iter();
        let is_ours = |frame: &Open| frame.called_with == Some(stack_pointer);
        let saved = next == at && key.wrapping_sub(stack_pointer) <= SAVED;
        if !resumed && (saved || open.rev().any(is_ours)) {
            return false;
        }
        let stack = self.go_on_with(known, end, next);
        self.switched.entry(key).or_default().push(Waiting {
            stack,
            at: Some(at),
            space: computer.address_space_of(hart),
        });
        if resumed && let Some(depth) = innermost(&self.stack.by_return, next) {
            self.unwind(depth, end);
        }
        true
    }

    fn return_from_trap<C: Computer>(&mut self, end: u64, next: u64, computer: &C, hart: u8) {
        let stack_pointer = stack_pointer(computer, hart);
        let process = process(computer, hart);
        let is_here = |space| process.is_none() || space == process;
        let open = &self.stack.open;
        let entered_with = |&&depth: &&usize| {
            let trapped = open[depth].trapped_at;
            trapped.is_some_and(|(with, space)| with == stack_pointer && is_here(space))
        };
        if let Some(&depth) = self.stack.traps.iter().rev().find(entered_with) {
            return self.unwind(depth, end);
        }
        // The place where the thread was interrupted has to fit, or the
        // instruction after it.
        let resumed = |waiting: &mut Vec<Waiting>| {
            let fits = |thread: &Waiting| {
                let near = |at| next.wrapping_sub(at) <= 4;
                thread.at.is_some_and(near) && is_here(thread.space)
            };
            let last = waiting.iter().rposition(fits)?;
            Some(waiting.remove(last).stack)
        };
        let Some(&handler) = self.stack.traps.last() else {
            // The handler of another hart may have taken a thread that was set
            // aside since. What it interrupted itself is not known.
            let known = self.suspended.get_mut(&stack_pointer).and_then(resumed);
            if known.is_some() {
                let old = self.go_on_with(known, end, next);
                if old.thread == self.home {
                    (self.home, self.left) = (self.stack.thread, true);
                }
                return;
            }
            // It returns from a trap that nobody saw: one before the window, or
            // one made up to enter a program for the first time.
            return if self.stack.open[0].partial {
                self.leave(end, next)
            } else {
                self.start_thread(end, next)
            };
        };
        let (key, space) = self.stack.open[handler].trapped_at.expect("a trap");
        let resumes_at = self.stack.open[handler].returns_to;
        self.unwind(handler, end);
        let waiting = self.suspended.entry(stack_pointer).or_default();
        // If none fits, this one is new, as after an exec.
        let resumed = resumed(waiting);
        let stack = self.go_on_with(resumed, end, next);
        self.suspended.entry(key).or_default().push(Waiting {
            stack,
            at: resumes_at,
            space,
        });
    }

    /// Goes on in a thread that was set aside, or in a new one, and gives the
    /// stack that is left.
    fn go_on_with(&mut self, resumed: Option<Stack>, end: u64, next: u64) -> Stack {
        for depth in 0..self.stack.open.len() {
            self.hide(depth, end);
        }
        let Some(stack) = resumed else {
            return self.replace_stack(end, next);
        };
        let old = std::mem::replace(&mut self.stack, stack);
        let mut open = std::mem::take(&mut self.stack.open);
        for (depth, frame) in open.iter_mut().enumerate() {
            frame.start = end;
            self.show(depth, frame);
        }
        self.stack.open = open;
        old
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
        let deepest = frames.iter().filter_map(|frames| {
            frames.iter().rposition(|frames| {
                // Frames that came last may have no steps yet.
                frames.first().is_some_and(|frame| frame.start < end)
            })
        });
        deepest.max().unwrap_or(0)
    }

    /// Frames of a hart at one depth. Those still open end at `OPEN`.
    pub fn at_depth(&self, hart: u8, depth: usize) -> &[Frame] {
        self.frames
            .as_ref()
            .and_then(|f| f.get(usize::from(hart))?.get(depth))
            .map_or(&[], Vec::as_slice)
    }

    /// The frame of a hart at `depth` that contains its step from `position`, or
    /// would contain its next one. Between two of its steps, others go on.
    pub fn containing(&self, hart: u8, depth: usize, position: u64) -> Frame {
        let frames = self.at_depth(hart, depth);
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
    /// The step that is being executed, and by which hart.
    position: u64,
    hart: u8,
    pc: u64,
    inst: Option<(u32, u8)>,
    trap: bool,
    /// The hart that it has started, and where that goes on.
    started: Option<(u8, u64)>,
}

impl Listener {
    fn new<C: Computer>(computer: &C, symbols: &Arc<Symbols>, partial: bool) -> Self {
        let (position, hart) = (computer.position(), computer.hart());
        let pc = computer.pc_of(hart);
        Self {
            calls: Calls::new(computer, symbols.clone(), partial, false),
            flows: Flows::new(),
            position,
            hart,
            pc,
            inst: None,
            trap: false,
            started: None,
        }
    }

    /// Takes note of the step that led to the present state, if there was one.
    fn follow<C: Computer>(&mut self, computer: &C) -> Option<Jump> {
        if computer.position() == self.position {
            // It may have been changed from outside.
            self.go_on(computer);
            return None;
        }
        let next = computer.pc_of(self.hart);
        let (raw, len) = self.inst.take().unwrap_or((0, 0));
        let trap = std::mem::take(&mut self.trap);
        let jump = Jump {
            hart: self.hart,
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
            self.calls.follow(self.position, &jump, computer);
        }
        if let Some((hart, pc)) = self.started.take() {
            self.calls.start_hart(hart, pc, self.position + 1);
        }
        self.position = computer.position();
        self.go_on(computer);
        Some(jump)
    }

    fn go_on<C: Computer>(&mut self, computer: &C) {
        self.hart = computer.hart();
        self.pc = computer.pc_of(self.hart);
    }
}

impl<C: Computer> Observer<C> for Listener {
    fn stop(&mut self, computer: &C) -> bool {
        self.follow(computer);
        false
    }
    fn hart(&mut self, hart: u8, pc: u64) {
        (self.hart, self.pc) = (hart, pc);
    }
    fn start_hart(&mut self, hart: u8, pc: u64) {
        self.started = Some((hart, pc));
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
    ///
    /// Of several harts, this is about the thread that makes the next step. It is
    /// followed when another hart goes on with it, and what other threads do in
    /// between does not count.
    pub fn over<C: Computer>(computer: &C, symbols: &Arc<Symbols>) -> Self {
        Self::new(computer, symbols, false)
    }

    /// Stops where the present function has returned to, for the same thread as
    /// [`over`](Self::over).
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
}

impl<C: Computer> Observer<C> for Stepper {
    fn stop(&mut self, computer: &C) -> bool {
        let was_home = self.listener.calls.is_home(self.listener.hart);
        let Some(jump) = self.listener.follow(computer) else {
            return false;
        };
        if jump.trap && was_home {
            self.interrupted = Some(jump.pc);
        }
        // After an interrupt or a page fault, the instruction is still to come.
        let again = jump.flow == Flow::TrapReturn && self.interrupted == Some(jump.next);
        self.listener.calls.is_home(jump.hart) && (self.listener.calls.left || !self.out && !again)
    }
    fn hart(&mut self, hart: u8, pc: u64) {
        Observer::<C>::hart(&mut self.listener, hart, pc);
    }
    fn start_hart(&mut self, hart: u8, pc: u64) {
        Observer::<C>::start_hart(&mut self.listener, hart, pc);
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
    /// would be in, the outermost first. Their `end` is `position`. For the calls
    /// of a certain hart, use [`calls_at`](Self::calls_at) and
    /// [`CallSearch::of`].
    ///
    /// This says the same as a [`Trace`](super::Trace) from the start, and needs
    /// no memory for the steps, but executes all of them again. `None` if the
    /// position is not in the recording or if this was cancelled.
    pub fn call_stack(&self, position: u64, symbols: &Arc<Symbols>) -> Option<Vec<Frame>> {
        if !(self.start()..=self.end()).contains(&position) {
            return None;
        }
        let mut search = self.calls_at(position, symbols);
        loop {
            let stack = search.run(1 << 24);
            if self.is_cancelled() {
                return None;
            }
            if stack.is_some() {
                return stack;
            }
        }
    }

    /// Prepares to find the [`call_stack`](Self::call_stack) at `position` in
    /// parts. A position after the end counts as the end.
    pub fn calls_at(&self, position: u64, symbols: &Arc<Symbols>) -> CallSearch<C> {
        let computer = self.replay_from(0).computer;
        CallSearch {
            listener: Listener::new(&computer, symbols, false),
            state: Some((computer, 0)),
            position: position.clamp(self.start(), self.end()),
            hart: None,
            recording: self.clone(),
        }
    }
}

/// The search for the calls that are open at some position, done in parts like
/// a [`Search`](super::Search). [`Recording::calls_at`] makes one.
pub struct CallSearch<C: Computer> {
    recording: Recording<C>,
    listener: Listener,
    /// The machine on its way, and the index of the event that comes next.
    state: Option<(C, usize)>,
    position: u64,
    /// Whose calls, if not those of the hart that makes the step there.
    hart: Option<u8>,
}

impl<C: Computer> CallSearch<C> {
    /// Looks for the calls of this hart, whether or not it makes the step from the
    /// position. Panics if there is none with this number.
    #[must_use]
    pub fn of(self, hart: u8) -> Self {
        assert!(
            hart < self.recording.first().harts(),
            "there is no hart {hart}"
        );
        Self {
            hart: Some(hart),
            ..self
        }
    }

    /// Executes at most `steps` steps, and gives the calls once it is there.
    pub fn run(&mut self, steps: u64) -> Option<Vec<Frame>> {
        let (computer, next) = self.state.take()?;
        let events = self.recording.events();
        let mut replay = Replay::new(computer, events, next, Some(&self.recording));
        let until = replay.computer.position().saturating_add(steps);
        // What an edit does to the machine is not the work of the step before
        // it, so the listener looks at each such position before and after.
        while let Some(&(at, _)) = replay.events.get(replay.next)
            && at < self.position.min(until)
        {
            replay.run(at, &mut self.listener);
        }
        replay.run(self.position.min(until), &mut self.listener);
        let done = replay.computer.position() >= self.position;
        let hart = self.hart.unwrap_or(replay.computer.hart());
        self.state = Some((replay.computer, replay.next));
        done.then(|| self.listener.calls.open_frames(hart, self.position))
    }

    /// How many steps are left.
    pub fn left(&self) -> u64 {
        let now = self.state.as_ref().map_or(0, |state| state.0.position());
        self.position.saturating_sub(now)
    }
}

impl<C: Computer> Execution<C> {
    /// Executes a step and, if it enters a function or handler, everything up
    /// to the return from there. `Met` means that it got there within `limit`
    /// steps. Use a [`Stepper`] to do this in several parts. With several
    /// harts, this is about the thread that makes the step.
    pub fn step_over(&mut self, limit: u64, symbols: &Arc<Symbols>) -> Stop<C::Trap> {
        let mut stepper = Stepper::over(self.machine(), symbols);
        self.run_with(limit, &mut stepper)
    }

    /// Runs until the present function has returned. With several
    /// harts, this is about the thread that makes the next step.
    pub fn step_out(&mut self, limit: u64, symbols: &Arc<Symbols>) -> Stop<C::Trap> {
        let mut stepper = Stepper::out(self.machine(), symbols);
        self.run_with(limit, &mut stepper)
    }
}
