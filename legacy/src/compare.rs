//! Where two runs part, and what that changed in the end.

use crate::{Edit, Trace};
use std::collections::BTreeSet;

/// The result of [`compare`].
pub struct Comparison {
    /// Steps identical in both runs, counted from the start. The states up to
    /// and including this position are equal, except that an edit made exactly
    /// here already distinguishes them.
    pub shared: usize,
    /// The last instruction both runs executed on the same path: they continue
    /// at different addresses. `None` if one path is a prefix of the other.
    pub split: Option<usize>,
    /// Registers that differ at the end.
    pub regs: Vec<(u8, u64, u64)>,
    /// Memory words that differ at the end, by address.
    pub memory: Vec<MemDiff>,
    pub output_differs: bool,
}

/// A word of memory that ended with different values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemDiff {
    pub addr: u64,
    pub size: u8,
    pub a: u64,
    pub b: u64,
}

/// Compares two runs of the same program from the start.
pub fn compare(a: &Trace, b: &Trace) -> Comparison {
    let common = a.len().min(b.len());
    let same_start = a.program().start == b.program().start;
    let shared = if same_start {
        (0..common)
            .find(|&i| a.step(i) != b.step(i))
            .unwrap_or(common)
            .min(first_different_edit(a, b))
    } else {
        0
    };
    let split = (0..=common)
        .find(|&pos| a.state(pos).pc() != b.state(pos).pc())
        .and_then(|pos| pos.checked_sub(1));

    let (end_a, end_b) = (a.state(a.len()), b.state(b.len()));
    let target = &a.program().target;
    let regs = (0..target.registers.len() as u8)
        .map(|r| (r, end_a.reg(r), end_b.reg(r)))
        .filter(|(_, x, y)| x != y)
        .collect();

    let size = target.word;
    let mut words: BTreeSet<u64> = a
        .written_words()
        .chain(b.written_words())
        .copied()
        .collect();
    if !same_start {
        let differing = a.program().start.differing(&b.program().start);
        words.extend(differing.iter().map(|addr| addr - addr % u64::from(size)));
    }
    let memory = words
        .into_iter()
        .filter_map(|addr| {
            let (a, b) = (end_a.value(addr, size)?, end_b.value(addr, size)?);
            (a != b).then_some(MemDiff { addr, size, a, b })
        })
        .collect();

    Comparison {
        shared,
        split,
        regs,
        memory,
        output_differs: a.output_bytes(a.len()).ne(b.output_bytes(b.len())),
    }
}

/// Changed inputs are left out: they show in the steps that read them.
fn first_different_edit(a: &Trace, b: &Trace) -> usize {
    let state_edits = |trace: &Trace| -> Vec<(usize, Edit)> {
        let edits = trace.edits().iter().copied();
        edits
            .filter(|(_, edit)| !matches!(edit, Edit::Input(_)))
            .collect()
    };
    let (a, b) = (state_edits(a), state_edits(b));
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let position = |edits: &[(usize, _)]| edits.get(same).map_or(usize::MAX, |e| e.0);
    position(&a).min(position(&b))
}
