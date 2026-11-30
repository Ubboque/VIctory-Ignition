//! Stable identities. Every identity carries an explicit generation so a
//! stale handle can be rejected after reclamation or descriptor replacement.

/// A presented or simulated frame. Native and displayed frames use separate
/// counters in presentation; this ID identifies one native render.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct FrameId(pub u64);

impl FrameId {
    pub const FIRST: Self = Self(1);
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// Guest virtual resource identity, independent of any backing allocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct ResourceId(pub u64);

impl ResourceId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Physical backing identity. A backing may serve several logical views only
/// when the registry records that sharing explicitly.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct BackingId(pub u64);

impl BackingId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Incremented whenever a resource, backing, or descriptor slot is reused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Generation(pub u64);

impl Generation {
    pub const FIRST: Self = Self(1);
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// Fence serial used by dependency tracking and reclamation. A serial is only
/// meaningful for the queue that produced it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct FenceSerial(pub u64);

impl FenceSerial {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Queue identity. Serials from different queues are never comparable.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct QueueId(pub u64);

impl QueueId {
    pub const GRAPHICS: Self = Self(0);
    pub const COMPUTE: Self = Self(1);
    pub const COPY: Self = Self(2);

    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A fence observation is only valid together with its producing queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Fence {
    pub queue: QueueId,
    pub serial: FenceSerial,
}

impl Fence {
    pub const fn new(queue: QueueId, serial: FenceSerial) -> Self {
        Self { queue, serial }
    }
}

/// Half-open `[start, end)` range. Used for guest addresses, dirty ranges,
/// descriptor ranges, and backing ranges. `end <= start` means empty.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Range64 {
    pub start: u64,
    pub end: u64,
}

impl Range64 {
    pub const fn new(start: u64, len: u64) -> Self {
        Self {
            start,
            end: start.saturating_add(len),
        }
    }

    pub const fn from_endpoints(start: u64, end: u64) -> Self {
        Self { start, end }
    }

    pub const fn len(self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.end <= self.start
    }

    pub const fn contains(self, at: u64) -> bool {
        at >= self.start && at < self.end
    }

    pub const fn contains_range(self, other: Self) -> bool {
        other.start >= self.start && other.end <= self.end
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    /// True for overlapping or exactly adjacent ranges.
    pub const fn touches(self, other: Self) -> bool {
        self.start <= other.end && other.start <= self.end
    }

    /// Merge two ranges if they overlap or are adjacent.
    pub fn union(self, other: Self) -> Option<Self> {
        if !self.touches(other) {
            return None;
        }
        Some(Self::from_endpoints(
            self.start.min(other.start),
            self.end.max(other.end),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_is_half_open_and_saturating() {
        let r = Range64::new(10, 4);
        assert_eq!(r.end, 14);
        assert!(r.contains(10));
        assert!(r.contains(13));
        assert!(!r.contains(14));
        assert_eq!(Range64::new(u64::MAX, 8).end, u64::MAX);
    }

    #[test]
    fn adjacent_and_overlapping_ranges_merge() {
        let a = Range64::new(0, 8);
        let b = Range64::new(8, 4);
        assert_eq!(a.union(b), Some(Range64::new(0, 12)));
        let c = Range64::new(6, 8);
        assert_eq!(a.union(c), Some(Range64::new(0, 14)));
        assert_eq!(a.union(Range64::new(9, 1)), None);
    }

    #[test]
    fn generation_advances() {
        assert_eq!(Generation::FIRST.next().get(), 2);
        assert_eq!(FrameId::FIRST.next(), FrameId::new(2));
    }
}
