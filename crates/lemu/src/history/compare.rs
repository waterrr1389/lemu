//! What two machines, or two histories, do not have in common.

use super::recording::{Recording, Replay};
use crate::{Access, Computer, Observer, Trap};
use std::ops::Range;

/// Steps executed on both sides before they are compared.
const CHUNK: u64 = 1 << 16;

/// The result of [`compare_machines`]. The first of two values is always that
/// of the first machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Difference {
    /// The machines are equal in everything, also in what is not listed here,
    /// such as devices, inputs that were not read yet, the number of harts and
    /// whose turn it is.
    pub equal: bool,
    /// The positions, if they differ.
    pub position: Option<(u64, u64)>,
    /// The harts that are not in the same state, ascending. One that only one of
    /// the machines has is left out.
    pub harts: Vec<HartDifference>,
    /// Addresses of the words with different contents, in ascending ranges.
    pub memory: Vec<Range<u64>>,
}

/// What differs in one hart of two machines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HartDifference {
    /// Which hart.
    pub hart: u8,
    /// The program counters, if they differ.
    pub pc: Option<(u64, u64)>,
    /// Numbers of registers with different values, and both values.
    pub registers: Vec<(u8, u64, u64)>,
    /// The same for control registers.
    pub controls: Vec<(u16, u64, u64)>,
}

/// Compares two machines as they are now. Memory that they share is skipped, so
/// comparing forks is fast.
pub fn compare_machines<C: Computer>(a: &C, b: &C) -> Difference {
    if a == b {
        return Difference {
            equal: true,
            ..Difference::default()
        };
    }
    let harts = 0..a.harts().min(b.harts());
    Difference {
        equal: false,
        position: pair(a.position(), b.position()),
        harts: harts.filter_map(|hart| in_hart(a, b, hart)).collect(),
        memory: differing_words(a, b),
    }
}

fn pair(x: u64, y: u64) -> Option<(u64, u64)> {
    (x != y).then_some((x, y))
}

/// What differs in a hart that both have. `None` if nothing does.
fn in_hart<C: Computer>(a: &C, b: &C, hart: u8) -> Option<HartDifference> {
    let registers = a.isa().registers.len().min(b.isa().registers.len()) as u8;
    let controls = a.controls().into_iter();
    let found = HartDifference {
        hart,
        pc: pair(a.pc_of(hart), b.pc_of(hart)),
        registers: (0..registers)
            .map(|r| (r, a.register_of(hart, r), b.register_of(hart, r)))
            .filter(|(_, x, y)| x != y)
            .collect(),
        controls: controls
            .filter_map(|(c, _)| Some((c, a.control_of(hart, c)?, b.control_of(hart, c)?)))
            .filter(|(_, x, y)| x != y)
            .collect(),
    };
    let any = found.pc.is_some() || !found.registers.is_empty() || !found.controls.is_empty();
    any.then_some(found)
}

fn differing_words<C: Computer>(a: &C, b: &C) -> Vec<Range<u64>> {
    let word = usize::from(a.isa().word);
    let mut found: Vec<Range<u64>> = vec![];
    let mut add = |range: Range<u64>| match found.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => found.push(range),
    };
    let (mut x, mut y) = (vec![0; 4096], vec![0; 4096]);
    for range in a.differing(b) {
        let mut addr = range.start;
        while addr < range.end {
            // Up to the next multiple, so that words are aligned.
            let size = (4096 - addr % 4096).min(range.end - addr) as usize;
            let (x, y) = (&mut x[..size], &mut y[..size]);
            if a.read(addr, x) && b.read(addr, y) {
                for (i, (x, y)) in x.chunks(word).zip(y.chunks(word)).enumerate() {
                    if x != y {
                        let start = addr + (i * word) as u64;
                        add(start..start + x.len() as u64);
                    }
                }
            } else {
                // Only one of them has this memory.
                add(addr..addr + size as u64);
            }
            addr += size as u64;
        }
    }
    found
}

/// The result of [`compare`]. Positions count for both histories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    /// Both were the same up to this position, where the first event happened
    /// that is not in both, or where one of them ends. `None` if they differ
    /// from the first position that both have.
    pub shared: Option<u64>,
    /// The first step that did something else: it executed another instruction
    /// or left another value, or another hart made it.
    pub diverged: Option<u64>,
    /// The last step that both executed on the same path: they continue at
    /// different addresses, or with different harts.
    pub split: Option<u64>,
    /// Whether they printed different things.
    pub output: bool,
    /// What differs between the machines at the ends.
    pub end: Difference,
}

/// Compares two histories position by position. `None` if they have no position
/// in common, or if one of them was [cancelled](Recording::with_progress).
///
/// Where they are the same follows from their events. After that both are
/// executed again side by side until their paths part, which takes as long as
/// that does.
pub fn compare<C: Computer>(a: &Recording<C>, b: &Recording<C>) -> Option<Comparison> {
    let start = a.start().max(b.start());
    let end = a.end().min(b.end());
    if start > end {
        return None;
    }
    let shared = (a.at(start)? == b.at(start)?).then(|| {
        let mut later = [a, b].map(|side| {
            let first = side.events().partition_point(|e| e.0 <= start);
            side.events()[first..].iter()
        });
        loop {
            let [x, y] = later.each_mut().map(Iterator::next);
            if x.is_none() && y.is_none() {
                return end;
            }
            if x != y {
                let position = |event: Option<&(u64, _)>| event.map_or(end, |e| e.0);
                return position(x).min(position(y)).min(end);
            }
        }
    });
    let (diverged, split) = follow(a, b, shared.unwrap_or(start), end)?;
    Some(Comparison {
        shared,
        diverged,
        split,
        output: (a.printed(), a.output_tail()) != (b.printed(), b.output_tail()),
        end: compare_machines(&a.at(a.end())?, &b.at(b.end())?),
    })
}

/// The hart that makes the next step, and the address of its instruction.
fn next<C: Computer>(computer: &C) -> (u8, u64) {
    let hart = computer.hart();
    (hart, computer.pc_of(hart))
}

/// Where a step was made, as [`next`] tells, and a hash of what it did.
type Digest = ((u8, u64), u64);

/// The first step with another effect and the last one before the paths part,
/// of the steps from position `from` to `end`. `None` if cancelled.
fn follow<C: Computer>(
    a: &Recording<C>,
    b: &Recording<C>,
    from: u64,
    end: u64,
) -> Option<(Option<u64>, Option<u64>)> {
    let mut sides = [a.replay_at(from)?, b.replay_at(from)?];
    let mut diverged = None;
    let mut now = from;
    loop {
        let [x, y] = &sides;
        if next(&x.computer) != next(&y.computer) {
            // The step before led to different places, unless this is the start
            // of both.
            let split = now
                .checked_sub(1)
                .filter(|_| now > a.start().max(b.start()));
            return Some((diverged.or((now < end).then_some(now)), split));
        }
        // From equal states, equal events lead to equal states.
        let same_future = x.events[x.next..] == y.events[y.next..];
        if now == end || same_future && x.computer == y.computer {
            return Some((diverged, None));
        }
        let to = end.min(now + CHUNK);
        let [x, y] = sides.each_mut().map(|side| Digests::of(side, to));
        if a.is_cancelled() || b.is_cancelled() {
            return None;
        }
        let first = |differs: fn(&Digest, &Digest) -> bool| {
            let step = x.iter().zip(&y).position(|(x, y)| differs(x, y))?;
            Some(now + step as u64)
        };
        diverged = diverged.or(first(|x, y| x != y));
        if let Some(position) = first(|x, y| x.0 != y.0) {
            return Some((diverged, Some(position - 1)));
        }
        now = to;
    }
}

/// Collects a digest of each step.
struct Digests {
    done: Vec<Digest>,
    end: u64,
    at: (u8, u64),
    hash: u64,
}

impl Digests {
    fn of<C: Computer>(replay: &mut Replay<C>, to: u64) -> Vec<Digest> {
        let mut digests = Self {
            done: Vec::with_capacity((to - replay.computer.position()) as usize),
            end: replay.computer.position(),
            at: next(&replay.computer),
            hash: 0,
        };
        replay.run(to, &mut digests);
        digests.done
    }

    fn add(&mut self, value: u64) {
        let mixed = (self.hash ^ value).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.hash = mixed ^ mixed >> 32;
    }
}

impl<C: Computer> Observer<C> for Digests {
    fn stop(&mut self, computer: &C) -> bool {
        if computer.position() > self.end {
            self.done.push((self.at, std::mem::take(&mut self.hash)));
            self.end += 1;
        }
        self.at = next(computer);
        false
    }
    fn fetch(&mut self, _: u64, raw: u32, _: u8) {
        self.add(raw.into());
    }
    fn start_hart(&mut self, hart: u8, pc: u64) {
        self.add(hart.into());
        self.add(pc);
    }
    fn register(&mut self, index: u8, value: u64) {
        self.add(index.into());
        self.add(value);
    }
    fn access(&mut self, access: Access) {
        self.add(access.addr);
        self.add(access.value);
        self.add(u64::from(access.size) << 8 | access.kind as u64);
    }
    fn control(&mut self, index: u16, value: u64) {
        self.add(index.into());
        self.add(value);
    }
    fn trap(&mut self, trap: Trap, to: u64) {
        self.add(trap.cause << 1 | u64::from(trap.interrupt));
        self.add(trap.value);
        self.add(to);
    }
}
