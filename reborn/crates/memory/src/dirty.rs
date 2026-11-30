use victory_reborn_core::{Bytes, id::Range64};

/// Merge overlapping and adjacent dirty ranges into a non-overlapping set.
pub fn normalize(ranges: &mut Vec<Range64>) {
    ranges.retain(|r| !r.is_empty());
    ranges.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<Range64> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        if let Some(last) = merged.last_mut()
            && let Some(joined) = last.union(range)
        {
            *last = joined;
            continue;
        }
        merged.push(range);
    }
    *ranges = merged;
}

/// Dirty ranges for one resource. Always normalized when read or taken.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirtyRanges {
    ranges: Vec<Range64>,
}

impl DirtyRanges {
    pub fn mark(&mut self, range: Range64) {
        if range.is_empty() {
            return;
        }
        self.ranges.push(range);
        // Normalise eagerly past a small threshold so a hot resource cannot
        // accumulate an unbounded list of overlapping ranges.
        if self.ranges.len() >= 64 {
            normalize(&mut self.ranges);
        }
    }

    pub fn take(&mut self) -> Vec<Range64> {
        normalize(&mut self.ranges);
        std::mem::take(&mut self.ranges)
    }

    pub fn snapshot(&self) -> Vec<Range64> {
        let mut copy = self.ranges.clone();
        normalize(&mut copy);
        copy
    }

    pub fn covered_bytes(&self) -> Bytes {
        self.snapshot()
            .into_iter()
            .fold(0, |sum, range| sum.saturating_add(range.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_overlap_adjacency_and_drops_empty() {
        let mut dirty = DirtyRanges::default();
        dirty.mark(Range64::new(0, 16));
        dirty.mark(Range64::new(16, 8));
        dirty.mark(Range64::new(12, 4));
        dirty.mark(Range64::new(64, 0));
        dirty.mark(Range64::new(100, 4));
        assert_eq!(
            dirty.take(),
            vec![Range64::new(0, 24), Range64::new(100, 4)]
        );
    }

    #[test]
    fn covered_bytes_never_double_counts() {
        let mut dirty = DirtyRanges::default();
        dirty.mark(Range64::new(0, 100));
        dirty.mark(Range64::new(50, 100));
        assert_eq!(dirty.covered_bytes(), 150);
    }
}
