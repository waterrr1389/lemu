//! Looking at positions that are close to each other, one after another.

use super::recording::{Recording, Replay};
use crate::{Computer, Observer, Snapshot};

/// Steps that are not worth a copy: executing them takes about as long.
const CLOSE: u64 = 1 << 8;
/// Copies kept at most. Going back needs fewer, one for each time that a
/// distance can be halved.
const MOST: usize = 64;

/// Answers questions about a [`Recording`] of which each is about a place near
/// the last one, as when somebody goes back step by step.
///
/// The recording itself executes everything from its last snapshot again for
/// each, which may be millions of steps. This leaves copies on the way to a
/// position, closer and closer to it. So the first question takes as long, and
/// each of the following ones only few steps on average, however far back.
///
/// It belongs to one recording, which may grow in between.
#[derive(Clone)]
pub struct Nearby<C: Computer> {
    /// Ascending, and none after the position that was asked for last.
    copies: Vec<Copy<C>>,
}

#[derive(Clone)]
struct Copy<C> {
    state: Snapshot<C>,
    /// How many events it has seen.
    events: usize,
}

impl<C: Computer> Default for Nearby<C> {
    fn default() -> Self {
        Self { copies: vec![] }
    }
}

impl<C: Computer> Nearby<C> {
    /// As [`Recording::at`].
    pub fn at(&mut self, recording: &Recording<C>, position: u64) -> Option<C> {
        Some(self.replay_at(recording, position)?.finish())
    }

    /// As [`Recording::replay`].
    pub fn replay<O: Observer<C>>(
        &mut self,
        recording: &Recording<C>,
        from: u64,
        to: u64,
        observer: &mut O,
    ) -> Option<C> {
        if from > to || to > recording.end() {
            return None;
        }
        let mut replay = self.replay_at(recording, from)?;
        if from < to {
            replay.run(to, observer);
        }
        (!recording.is_cancelled()).then(|| replay.finish())
    }

    /// As [`replay`](Self::replay), but if this is
    /// [cancelled](Recording::with_progress), it returns the machine where it has
    /// got to. The observer has been asked there too, so it knows of everything up to
    /// that position. `None` also if this was cancelled before the first step.
    pub fn replay_until_cancelled<O: Observer<C>>(
        &mut self,
        recording: &Recording<C>,
        from: u64,
        to: u64,
        observer: &mut O,
    ) -> Option<C> {
        if from > to || to > recording.end() {
            return None;
        }
        let mut replay = self.replay_at(recording, from)?;
        if from < to && !replay.run(to, observer) && replay.computer.position() < to {
            observer.stop(&replay.computer);
        }
        Some(replay.finish())
    }

    /// Positions before the one that was asked for last from which it takes no
    /// steps to start, in order. The snapshots of the recording are others.
    pub fn positions(&self) -> impl Iterator<Item = u64> {
        self.copies.iter().map(|copy| copy.state.position())
    }

    fn replay_at<'a>(
        &mut self,
        recording: &'a Recording<C>,
        position: u64,
    ) -> Option<Replay<'a, C>> {
        let mark = recording.mark_before(position)?;
        let after = self
            .copies
            .partition_point(|copy| copy.state.position() <= position);
        self.copies.truncate(after);
        let last = self.copies.last();
        let last = last.filter(|copy| copy.state.position() > recording.position_of(mark));
        let mut replay = match last {
            Some(copy) => Replay::new(
                copy.state.fork(),
                recording.events(),
                copy.events,
                Some(recording),
            ),
            None => {
                self.copies.clear();
                recording.replay_from(mark)
            }
        };
        loop {
            let now = replay.computer.position();
            let left = position - now;
            let far = left > CLOSE;
            let part = if far { left / 2 } else { left };
            replay.go(now + part);
            if recording.is_cancelled() {
                return None;
            }
            if !far {
                return Some(replay);
            }
            self.copies.push(Copy {
                state: Snapshot::of(&mut replay.computer),
                events: replay.next,
            });
            if self.copies.len() > MOST {
                self.copies.remove(0);
            }
        }
    }
}
