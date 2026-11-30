use victory_reborn_core::Bytes;

/// Non-overlapping memory ledger.
///
/// `duplicate` and `safely_reclaimable` are separate columns. They must not be
/// added together as savings: one backing can be both duplicated and cold, and
/// shared heaps are not deduplication by themselves.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemoryLedger {
    pub reserved: Bytes,
    pub committed: Bytes,
    pub occupied: Bytes,
    pub committed_occupied: Bytes,
    pub heap_capacity: Bytes,
    pub committed_slack: Bytes,
    pub touched: Bytes,
    pub authoritative: Bytes,
    pub duplicate: Bytes,
    pub idle_retained: Bytes,
    pub safely_reclaimable: Bytes,
    pub reclaimed: Bytes,
    pub reusable_blocks: usize,
    pub reused_blocks: u64,
    pub empty_heaps: usize,
    /// Explicitly identified duplicate bytes. Kept separate from savings.
    pub overlap_guard: Bytes,
    /// OS committed minus tracked committed; never assumed to be zero.
    pub unattributed: Bytes,
}

impl MemoryLedger {
    pub fn reconcile(&mut self, os_committed: Bytes) {
        self.unattributed = os_committed.saturating_sub(self.committed);
    }

    /// Tracked committed bytes only. Callers must not treat this as process
    /// commit without adding `unattributed` from a real OS measurement.
    pub fn tracked_committed(&self) -> Bytes {
        self.committed
    }

    /// Largest measured avoidable backing, without adding separate columns.
    pub fn largest_single_column(&self) -> Bytes {
        self.safely_reclaimable
            .max(self.duplicate)
            .max(self.idle_retained)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconciliation_never_invents_attribution() {
        let mut ledger = MemoryLedger {
            committed: 9 << 30,
            ..Default::default()
        };
        ledger.reconcile(10 << 30);
        assert_eq!(ledger.unattributed, 1 << 30);
        ledger.reconcile(8 << 30);
        assert_eq!(ledger.unattributed, 0);
    }

    #[test]
    fn duplicate_and_reclaimable_are_not_added() {
        let ledger = MemoryLedger {
            duplicate: 100,
            safely_reclaimable: 100,
            ..Default::default()
        };
        assert_eq!(ledger.largest_single_column(), 100);
    }
}
