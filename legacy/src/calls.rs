//! Call spans, recovered from the jumps a program really made.

use crate::{Program, address_map::AddressMap, target::Kind, trace::Record};

/// A call, or the whole run at depth 0, over the steps `start..end`.
///
/// A function that ends in a tail call is followed at the same depth by the
/// one it jumped to, without a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub start: usize,
    pub end: usize,
    /// Address the function was entered at.
    pub func: u64,
}

/// Frames grouped by depth, ascending in each group.
pub(crate) struct Calls {
    frames: Vec<Frame>,
    /// Start of each depth's group in `frames`, and the end of the last one.
    depths: Vec<usize>,
}

struct Open {
    start: usize,
    func: u64,
    /// `None` if the frame was entered by a jump and has no caller.
    returns_to: Option<u64>,
}

/// Open frames, indexed so that an unwind of any distance is found without
/// searching through a deep recursion.
#[derive(Default)]
struct Stack {
    open: Vec<Open>,
    by_return: AddressMap<Vec<usize>>,
    by_function: AddressMap<Vec<usize>>,
    closed: Vec<(usize, Frame)>,
}

impl Stack {
    fn push(&mut self, frame: Open) {
        let depth = self.open.len();
        if let Some(addr) = frame.returns_to {
            self.by_return.entry(addr).or_default().push(depth);
        }
        self.by_function.entry(frame.func).or_default().push(depth);
        self.open.push(frame);
    }

    /// Closes frames until `depth` of them remain.
    fn unwind(&mut self, depth: usize, end: usize) {
        while self.open.len() > depth {
            let frame = self.open.pop().expect("longer than depth");
            if let Some(addr) = frame.returns_to {
                self.by_return.get_mut(&addr).expect("pushed").pop();
            }
            self.by_function.get_mut(&frame.func).expect("pushed").pop();
            let span = Frame {
                start: frame.start,
                end,
                func: frame.func,
            };
            // A call in the last recorded step has no steps of its own.
            if span.start < end || self.open.is_empty() {
                self.closed.push((self.open.len(), span));
            }
        }
    }
}

fn innermost(index: &AddressMap<Vec<usize>>, addr: u64) -> Option<usize> {
    index.get(&addr)?.last().copied()
}

impl Calls {
    /// Finds the frames and stores each step's depth in its record.
    pub fn new(program: &Program, steps: &mut [Record], end_pc: u64) -> Self {
        let symbols = &program.symbols;
        let mut stack = Stack::default();
        stack.push(Open {
            start: 0,
            func: steps.first().map_or(end_pc, |s| s.pc),
            returns_to: None,
        });
        for i in 0..steps.len() {
            steps[i].depth = (stack.open.len() - 1) as u32;
            let step = &steps[i];
            let op = program.target.decode(step.inst);
            let kind = op.kind;
            if !matches!(kind, Kind::Call | Kind::Return | Kind::Jump) {
                continue;
            }
            let next = steps.get(i + 1).map_or(end_pc, |s| s.pc);
            if kind == Kind::Call {
                stack.push(Open {
                    start: i + 1,
                    func: next,
                    returns_to: Some(step.pc + u64::from(step.len)),
                });
                continue;
            }
            let from = symbols.function_at(step.pc).map(|f| f.addr);
            let to = symbols.function_at(next).map(|f| f.addr);
            if kind == Kind::Return {
                if let Some(depth) = innermost(&stack.by_return, next) {
                    stack.unwind(depth, i + 1);
                    continue;
                }
                // A return to nobody's return address, into the middle of a
                // caller: longjmp to a setjmp that has itself returned.
                if to != from
                    && to != Some(next)
                    && let Some(depth) = to.and_then(|f| innermost(&stack.by_function, f))
                {
                    stack.unwind(depth + 1, i + 1);
                    continue;
                }
            }
            // Assembly may keep its return address in any register. A jump
            // within one function is a jump table even if it lands there.
            let indirect = kind == Kind::Jump && op.rs1 != 0;
            if indirect && (to.is_none() || to != from) {
                let depth = stack.open.len() - 1;
                if stack.open[depth].returns_to == Some(next) {
                    stack.unwind(depth, i + 1);
                    continue;
                }
            }
            if to == Some(next) && from != to {
                let mut returns_to = None;
                // The outermost frame stays open: it stands for the whole run.
                if let depth @ 1.. = stack.open.len() - 1 {
                    returns_to = stack.open[depth].returns_to;
                    stack.unwind(depth, i + 1);
                }
                stack.push(Open {
                    start: i + 1,
                    func: next,
                    returns_to,
                });
            }
        }
        stack.unwind(0, steps.len());

        // Frames of one depth never overlap, so they closed in order.
        stack.closed.sort_by_key(|&(depth, _)| depth);
        let deepest = stack.closed.last().map_or(0, |&(depth, _)| depth);
        let depths = (0..=deepest + 1)
            .map(|depth| stack.closed.partition_point(|&(d, _)| d < depth))
            .collect();
        Self {
            frames: stack.closed.into_iter().map(|(_, frame)| frame).collect(),
            depths,
        }
    }

    pub fn max_depth(&self) -> usize {
        self.depths.len() - 2
    }

    /// Empty for depths the run never reached.
    pub fn at_depth(&self, depth: usize) -> &[Frame] {
        match self.depths.get(depth..) {
            Some(&[start, end, ..]) => &self.frames[start..end],
            _ => &[],
        }
    }

    /// The frame at `depth` containing `step`, which must exist.
    pub fn containing(&self, depth: usize, step: usize) -> &Frame {
        let frames = self.at_depth(depth);
        &frames[frames.partition_point(|f| f.start <= step) - 1]
    }

    pub fn functions(&self) -> impl Iterator<Item = u64> {
        self.frames.iter().map(|f| f.func)
    }
}
