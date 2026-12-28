//! Stopping at places in the program and at accesses to memory, forwards and
//! backwards.

use super::{execution::Execution, recording::Recording, search::overlap};
use crate::{Access, Computer, Observer, Stop};
use std::collections::BTreeSet;

/// Which accesses a [`Watch`] is interested in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Accesses {
    /// Loads, also from devices and from outside.
    Reads,
    /// Stores, also to devices and to the console.
    Writes,
    /// Both.
    All,
}

/// A range of addresses whose accesses are looked for. They are physical, so a
/// range that a program uses under other addresses has to be
/// [translated](Computer::translate_of) first, page by page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Watch {
    /// First address.
    pub addr: u64,
    /// Bytes from there on. An access that touches one of them counts.
    pub size: u64,
    /// Which accesses to look for.
    pub accesses: Accesses,
}

impl Watch {
    fn matches(&self, access: &Access) -> bool {
        let wanted = match self.accesses {
            Accesses::Reads => !access.kind.writes(),
            Accesses::Writes => access.kind.writes(),
            Accesses::All => true,
        };
        wanted && overlap((access.addr, access.size.into()), (self.addr, self.size))
    }
}

/// Places at which a run is interrupted.
///
/// Use them with [`Execution::run_to`] or [`lookout`](Self::lookout), and in the past with
/// [`Recording::next_hit`] and [`Recording::last_hit`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Breakpoints {
    /// Addresses of instructions to stop before.
    pub code: BTreeSet<u64>,
    /// Memory to stop at once it was accessed.
    pub watches: Vec<Watch>,
}

/// What a run was interrupted for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Hit {
    /// For a breakpoint the step that is about to execute, for a watch the one
    /// that made the access.
    pub step: u64,
    /// The access, if it was a watch.
    pub access: Option<Access>,
}

impl Breakpoints {
    /// Whether there is nothing to stop at.
    pub fn is_empty(&self) -> bool {
        self.code.is_empty() && self.watches.is_empty()
    }

    /// Looks for the first hit after the present position of `computer`. A
    /// breakpoint right there does not count, so that running on from one makes
    /// progress. Panics if the computer has several harts, for which this does not
    /// work yet.
    pub fn lookout<C: Computer>(&self, computer: &C) -> Lookout {
        super::assert_one_hart(computer, "a lookout");
        Lookout::new(self, true, computer.position().saturating_add(1), u64::MAX)
    }
}

/// An observer that stops a run at the first hit. It may be used for several
/// runs of one machine in succession, until there is one.
#[derive(Clone, Debug)]
pub struct Lookout {
    places: Breakpoints,
    /// A bit for each address in `code`, by its hash. Most instructions are
    /// told from it to be none of them.
    hashes: u64,
    /// Whether to stop at a hit or go on to a later one.
    stops: bool,
    /// Breakpoints count at positions from here up to `end`.
    start: u64,
    end: u64,
    /// The position of the step that the next access belongs to.
    now: u64,
    access: Option<Access>,
    hit: Option<Hit>,
}

fn hash(addr: u64) -> u64 {
    1 << (addr >> 1 & 63)
}

impl Lookout {
    fn new(places: &Breakpoints, stops: bool, start: u64, end: u64) -> Self {
        Self {
            hashes: places.code.iter().fold(0, |all, &pc| all | hash(pc)),
            places: places.clone(),
            stops,
            start,
            end,
            now: u64::MAX,
            access: None,
            hit: None,
        }
    }

    /// What the run was stopped for.
    pub fn hit(&self) -> Option<Hit> {
        self.hit
    }
}

impl<C: Computer> Observer<C> for Lookout {
    #[inline]
    fn stop(&mut self, computer: &C) -> bool {
        let position = computer.position();
        let access = self.access.take().filter(|_| position > self.now);
        let made = self.now;
        self.now = position;
        let pc = computer.pc_of(computer.hart());
        let hit = if access.is_some() {
            Some(Hit { step: made, access })
        } else {
            None
        };
        let here = (self.start..self.end).contains(&position)
            && self.hashes & hash(pc) != 0
            && self.places.code.contains(&pc);
        let here = here.then_some(Hit {
            step: position,
            access: None,
        });
        // An access came before the step that is about to execute, so it is
        // met first when running and last when looking back.
        let hit = if self.stops {
            hit.or(here)
        } else {
            here.or(hit)
        };
        if hit.is_some() {
            self.hit = hit;
        }
        hit.is_some() && self.stops
    }
    #[inline]
    fn access(&mut self, access: Access) {
        if self.access.is_none() && self.places.watches.iter().any(|w| w.matches(&access)) {
            self.access = Some(access);
        }
    }
}

impl<C: Computer> Execution<C> {
    /// Runs at most `limit` steps to the first hit after the present position.
    /// An error tells why the run ended without one. See
    /// [`Breakpoints::lookout`] for a run in several parts. Panics if the machine
    /// has several harts, for which this does not work yet.
    pub fn run_to(&mut self, limit: u64, places: &Breakpoints) -> Result<Hit, Stop<C::Trap>> {
        let mut lookout = places.lookout(self.machine());
        let stop = self.run_with(limit, &mut lookout);
        lookout.hit.ok_or(stop)
    }
}

impl<C: Computer> Recording<C> {
    /// The first hit after `position`, as [`Execution::run_to`] would find it.
    /// For a watch, that is an access by the step from `position` or a later
    /// one. `None` if there is none, if `position` is not in the recording, or
    /// if this was [cancelled](Self::with_progress). Panics if the machine has
    /// several harts, for which this does not work yet.
    pub fn next_hit(&self, position: u64, places: &Breakpoints) -> Option<Hit> {
        super::assert_one_hart(self.first(), "a search for breakpoints");
        let end = self.end();
        let mut lookout = Lookout::new(places, true, position.checked_add(1)?, end);
        let machine = self.replay(position, end, &mut lookout)?;
        // At the end, the lookout is asked before what arrived there, which may
        // have moved the program counter.
        let here = position < end && places.code.contains(&machine.pc_of(machine.hart()));
        let here = here.then_some(Hit {
            step: end,
            access: None,
        });
        lookout.hit.or(here)
    }

    /// The last hit before `position`: an instruction with a breakpoint, or a
    /// step with an access, whichever is later. Asking again with the
    /// [`step`](Hit::step) of the answer goes on backwards. `None` if there is
    /// none, or if this was [cancelled](Self::with_progress). Panics if the machine
    /// has several harts, for which this does not work yet.
    pub fn last_hit(&self, position: u64, places: &Breakpoints) -> Option<Hit> {
        super::assert_one_hart(self.first(), "a search for breakpoints");
        // Only writes leave traces in the snapshots.
        let writes = |watch: &Watch| watch.accesses == Accesses::Writes;
        let only_writes = places.code.is_empty() && places.watches.iter().all(writes);
        let unwritten = |mark: usize| {
            let mut watches = places.watches.iter();
            watches.all(|watch| self.unwritten_after(mark, watch.addr, watch.size))
        };
        let skip = |mark| only_writes && unwritten(mark);
        self.backwards(0..position, skip, |replay, part| {
            let mut lookout = Lookout::new(places, false, part.start, part.end);
            replay.run(part.end, &mut lookout);
            lookout.hit
        })
    }
}
