//! Which steps executed each instruction.

use crate::address_map::AddressMap;

pub(crate) struct Visits {
    /// Step indices grouped by pc, ascending in each group.
    steps: Vec<u32>,
    /// Group of each executed pc.
    groups: AddressMap<u32>,
    /// Start of each group in `steps`, and the end of the last one.
    starts: Vec<u32>,
}

impl Visits {
    pub fn new(pcs: impl ExactSizeIterator<Item = u64>) -> Self {
        let mut groups = AddressMap::default();
        let mut group_of = Vec::with_capacity(pcs.len());
        let mut sizes: Vec<u32> = vec![];
        // The pc and group that last followed each group. Most instructions
        // have one successor, which saves the lookup.
        let mut followers: Vec<(u64, u32)> = vec![];
        let mut last = None;
        for pc in pcs {
            let group = match last {
                Some(last) if followers[last as usize].0 == pc => followers[last as usize].1,
                _ => *groups.entry(pc).or_insert_with(|| {
                    sizes.push(0);
                    // Odd, so no instruction address equals it.
                    followers.push((u64::MAX, 0));
                    sizes.len() as u32 - 1
                }),
            };
            if let Some(last) = last {
                followers[last as usize] = (pc, group);
            }
            last = Some(group);
            sizes[group as usize] += 1;
            group_of.push(group);
        }

        let mut starts = Vec::with_capacity(sizes.len() + 1);
        let mut total = 0;
        for size in sizes {
            starts.push(total);
            total += size;
        }
        let mut next = starts.clone();
        starts.push(total);
        let mut steps = vec![0; group_of.len()];
        for (step, group) in (0..).zip(group_of) {
            let slot = &mut next[group as usize];
            steps[*slot as usize] = step;
            *slot += 1;
        }
        Self {
            steps,
            groups,
            starts,
        }
    }

    pub fn of(&self, pc: u64) -> &[u32] {
        match self.groups.get(&pc) {
            Some(&group) => {
                let group = group as usize;
                &self.steps[self.starts[group] as usize..self.starts[group + 1] as usize]
            }
            None => &[],
        }
    }
}
