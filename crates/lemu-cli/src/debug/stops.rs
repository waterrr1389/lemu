//! Places and events at which the debugger pauses, forwards and backwards.

use super::{
    expr::{Expr, Owner, Reads},
    view::View,
};
use lemu::{Access, Accesses, Computer, Observer, Watch};
use std::ops::Range;

/// Something to stop for.
#[derive(Clone, Debug)]
pub struct Point {
    pub id: u32,
    /// How it was asked for.
    pub text: String,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub enum Kind {
    /// Before the instruction at an address, if a condition holds. With an
    /// `owner`, only in processes of that program.
    Code {
        addr: u64,
        condition: Option<Expr>,
        owner: Option<Owner>,
    },
    /// Before a step at which a condition begins to hold. Its registers are those
    /// of `hart`, whichever makes the step.
    When { hart: u8, condition: Expr },
    /// After a step that changed a value, which `hart` sees.
    Change { hart: u8, value: Expr },
    /// After a step that accessed memory.
    Access(Watch),
}

/// Why the debugger stopped, and which step was it: for [`Kind::Code`] and
/// [`Kind::When`] the one about to execute, otherwise the one that did it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub id: u32,
    pub step: u64,
    /// The hart that caused it: for [`Kind::Code`] the one about to make the step,
    /// otherwise the one that made the last.
    pub hart: u8,
    pub detail: Detail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    Reached,
    /// The place was reached, but its condition could not be asked, for this
    /// reason. Going on would hide a stop that may have been meant.
    Unasked(String),
    /// The value before and after; `None` where it could not be read.
    Changed(Option<u64>, Option<u64>),
    Accessed(Access),
}

/// Which hits count.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// The first one, which stops the run.
    First,
    /// The last one, found by letting the run go on.
    Last,
}

/// A value that is followed, and when to look at it again.
struct Followed {
    point: usize,
    hart: u8,
    expr: Expr,
    reads: Reads,
    value: Option<u64>,
}

/// Listens to a run for [`Point`]s. One of these may listen to several runs
/// that continue each other.
pub struct Lookout<'a> {
    points: &'a [Point],
    wanted: Wanted,
    /// Reaching a place counts at these positions.
    counted: Range<u64>,
    /// A position at which it does not for some harts, a bit for each: they were
    /// there already.
    passed: (u64, u8),
    /// Positions of edits: what they change was not changed by a step.
    edits: Vec<u64>,
    /// A bit for each address with a code point, by its hash.
    hashes: u64,
    followed: Vec<Followed>,
    watches: Vec<(usize, Watch)>,
    /// The position when asked last. Before that, it is one that no run reaches.
    now: u64,
    /// The hart that was about to go on from there.
    hart: u8,
    /// What the step from there did.
    done: Reads,
    access: Option<(usize, Access)>,
    pub hit: Option<Hit>,
}

fn hash(addr: u64) -> u64 {
    1 << (addr >> 1 & 63)
}

/// Whether a watch is for this access.
pub fn matches(watch: &Watch, access: &Access) -> bool {
    let wanted = match watch.accesses {
        Accesses::Reads => !access.kind.writes(),
        Accesses::Writes => access.kind.writes(),
        Accesses::All => true,
    };
    let within = |addr: u64, start: u64, size: u64| addr.wrapping_sub(start) < size;
    let overlap = within(access.addr, watch.addr, watch.size)
        || within(watch.addr, access.addr, access.size.into());
    wanted && overlap
}

impl<'a> Lookout<'a> {
    fn new(
        points: &'a [Point],
        wanted: Wanted,
        counted: Range<u64>,
        passed: (u64, u8),
        edits: Vec<u64>,
    ) -> Self {
        let mut lookout = Self {
            points,
            wanted,
            counted,
            passed,
            edits,
            hashes: 0,
            followed: vec![],
            watches: vec![],
            now: u64::MAX,
            hart: 0,
            done: Reads::default(),
            access: None,
            hit: None,
        };
        for (index, point) in points.iter().enumerate() {
            match &point.kind {
                Kind::Code { addr, .. } => lookout.hashes |= hash(*addr),
                Kind::When {
                    hart,
                    condition: expr,
                }
                | Kind::Change { hart, value: expr } => lookout.followed.push(Followed {
                    point: index,
                    hart: *hart,
                    expr: expr.clone(),
                    reads: expr.reads(),
                    value: None,
                }),
                Kind::Access(watch) => lookout.watches.push((index, *watch)),
            }
        }
        lookout
    }

    /// Stops a run at the first hit after `position`, where it starts. The harts
    /// in `passed`, a bit for each, may stand at a place there and go on from it;
    /// another one that is about to go on from there has not been told about.
    pub fn first(points: &'a [Point], position: u64, passed: u8, edits: Vec<u64>) -> Self {
        let counted = position..u64::MAX;
        Self::new(points, Wanted::First, counted, (position, passed), edits)
    }

    /// Finds the last hit before `before` in a stretch of the past that ends
    /// there or earlier.
    pub fn last(points: &'a [Point], before: u64, edits: Vec<u64>) -> Self {
        Self::new(points, Wanted::Last, 0..before, (0, 0), edits)
    }

    fn found(&mut self, index: usize, (step, hart): (u64, u8), detail: Detail) {
        // Several at one place: running stops at the first of them, and looking
        // back meets the later step first.
        let newer = self.hit.as_ref().is_none_or(|hit| match self.wanted {
            Wanted::First => false,
            Wanted::Last => step >= hit.step,
        });
        if newer {
            self.hit = Some(Hit {
                id: self.points[index].id,
                step,
                hart,
                detail,
            });
        }
    }

    /// Looks at the values that the last step may have changed. That is `None` where
    /// this begins to listen, otherwise its position and hart.
    fn follow<C: Computer>(&mut self, computer: &C, last: Option<(u64, u8)>, position: u64) {
        let done = std::mem::take(&mut self.done);
        let edited = self.edits.binary_search(&position).is_ok();
        let mut followed = std::mem::take(&mut self.followed);
        for value in &mut followed {
            let reads = value.reads;
            let concerned = last.is_none()
                || edited
                || reads.other
                || reads.memory && done.memory
                || reads.mapping && done.mapping
                || reads.registers & done.registers != 0
                    && last.is_some_and(|last| last.1 == value.hart);
            if !concerned {
                continue;
            }
            let new = value.expr.eval(View::new(computer, value.hart)).ok();
            let old = std::mem::replace(&mut value.value, new);
            let Some(last) = last.filter(|_| old != new) else {
                continue;
            };
            match self.points[value.point].kind {
                Kind::When { .. } => {
                    let holds = |value: Option<u64>| value.is_some_and(|value| value != 0);
                    if holds(new) && !holds(old) && self.counted.contains(&position) {
                        self.found(value.point, (position, last.1), Detail::Reached);
                    }
                }
                _ if !edited => self.found(value.point, last, Detail::Changed(old, new)),
                _ => {}
            }
        }
        self.followed = followed;
    }
}

impl<C: Computer> Observer<C> for Lookout<'_> {
    #[inline]
    fn stop(&mut self, computer: &C) -> bool {
        let (position, hart) = (computer.position(), computer.hart());
        let last = (self.now, self.hart);
        // Two runs that continue each other ask twice here.
        if last == (position, hart) {
            return self.hit.is_some() && self.wanted == Wanted::First;
        }
        (self.now, self.hart) = (position, hart);
        // In between, something from outside may have let another hart go on. Then
        // there was no step, but that hart may stand at a place.
        let last = (last.0 < position).then_some(last);
        if let Some((index, access)) = self.access.take()
            && let Some(last) = last
        {
            self.found(index, last, Detail::Accessed(access));
        }
        if !self.followed.is_empty() {
            self.follow(computer, last, position);
        }
        let pc = computer.pc_of(hart);
        if self.hashes & hash(pc) != 0
            && self.counted.contains(&position)
            && !(self.passed.0 == position && self.passed.1 >> hart & 1 != 0)
        {
            for (index, point) in self.points.iter().enumerate() {
                if let Kind::Code {
                    addr,
                    condition,
                    owner,
                } = &point.kind
                    && *addr == pc
                    && owner
                        .as_ref()
                        .is_none_or(|owner| owner.is_at(View::next(computer), pc))
                {
                    match condition
                        .as_ref()
                        .map_or(Ok(1), |c| c.eval(View::next(computer)))
                    {
                        Ok(0) => {}
                        Ok(_) => self.found(index, (position, hart), Detail::Reached),
                        Err(why) => self.found(index, (position, hart), Detail::Unasked(why)),
                    }
                }
            }
        }
        self.hit.is_some() && self.wanted == Wanted::First
    }
    #[inline]
    fn register(&mut self, index: u8, _: u64) {
        self.done.registers |= 1 << (index & 63);
    }
    #[inline]
    fn control(&mut self, _: u16, _: u64) {
        self.done.mapping = true;
    }
    #[inline]
    fn access(&mut self, access: Access) {
        self.done.memory = true;
        if self.access.is_none()
            && let Some((index, _)) = self.watches.iter().find(|(_, w)| matches(w, &access))
        {
            self.access = Some((*index, access));
        }
    }
}
