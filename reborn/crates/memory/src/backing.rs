use std::collections::{BTreeMap, HashMap};

use victory_reborn_core::{BackingId, Bytes, Generation};

use crate::error::MemoryError;

/// Statistics for the allocator itself, never added to registry-owned bytes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BackingStats {
    pub reserved: Bytes,
    pub committed: Bytes,
    pub occupied: Bytes,
    pub reusable_blocks: usize,
    pub reclaimed: Bytes,
    pub reused_blocks: u64,
}

/// Physical backing provider. Implementations may be synthetic for tests or
/// backed by D3D12 heaps later; the registry only knows identities and bytes.
pub trait BackingProvider {
    fn reserve_or_reuse(&mut self, size: Bytes) -> Result<(BackingId, Generation), MemoryError>;
    fn commit(&mut self, id: BackingId, generation: Generation) -> Result<(), MemoryError>;
    fn decommit(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError>;
    fn release(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError>;
    fn stats(&self) -> BackingStats;
}

#[derive(Clone, Debug)]
struct Reservation {
    size: Bytes,
    generation: Generation,
    bytes: Option<Vec<u8>>,
}

/// In-memory provider used by unit tests and architecture checkpoints. It is
/// deliberately honest: commit actually allocates bytes, decommit actually
/// frees them, and reuse only returns an identical released reservation.
#[derive(Debug, Default)]
pub struct SyntheticBacking {
    next: u64,
    reservations: HashMap<BackingId, Reservation>,
    free: BTreeMap<Bytes, Vec<(BackingId, Generation)>>,
    reserved: Bytes,
    committed: Bytes,
    reclaimed: Bytes,
    reused_blocks: u64,
}

impl SyntheticBacking {
    fn validate(&self, id: BackingId, generation: Generation) -> Result<&Reservation, MemoryError> {
        let reservation = self
            .reservations
            .get(&id)
            .ok_or(MemoryError::UnknownBacking(id))?;
        if reservation.generation != generation {
            return Err(MemoryError::StaleBacking {
                expected: generation,
                found: reservation.generation,
            });
        }
        Ok(reservation)
    }
}

impl BackingProvider for SyntheticBacking {
    fn reserve_or_reuse(&mut self, size: Bytes) -> Result<(BackingId, Generation), MemoryError> {
        if size == 0 {
            return Err(MemoryError::ZeroSize);
        }
        if let Some(ids) = self.free.get_mut(&size)
            && let Some((id, previous_generation)) = ids.pop()
        {
            let generation = previous_generation.next();
            self.reservations.insert(
                id,
                Reservation {
                    size,
                    generation,
                    bytes: None,
                },
            );
            self.reserved = self.reserved.saturating_add(size);
            self.reused_blocks = self.reused_blocks.saturating_add(1);
            return Ok((id, generation));
        }
        let id = BackingId::new(self.next);
        self.next = self.next.saturating_add(1);
        self.reservations.insert(
            id,
            Reservation {
                size,
                generation: Generation::FIRST,
                bytes: None,
            },
        );
        self.reserved = self.reserved.saturating_add(size);
        Ok((id, Generation::FIRST))
    }

    fn commit(&mut self, id: BackingId, generation: Generation) -> Result<(), MemoryError> {
        let size = self.validate(id, generation)?.size;
        let len = usize::try_from(size).map_err(|_| MemoryError::TooLarge)?;
        let reservation = self.reservations.get_mut(&id).expect("validated above");
        if reservation.bytes.is_none() {
            reservation.bytes = Some(vec![0u8; len]);
            self.committed = self.committed.saturating_add(size);
        }
        Ok(())
    }

    fn decommit(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError> {
        let size = self.validate(id, generation)?.size;
        let reservation = self.reservations.get_mut(&id).expect("validated above");
        if reservation.bytes.take().is_some() {
            self.committed = self.committed.saturating_sub(size);
            self.reclaimed = self.reclaimed.saturating_add(size);
        }
        Ok(size)
    }

    fn release(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError> {
        let size = self.decommit(id, generation)?;
        self.reservations.remove(&id);
        self.reserved = self.reserved.saturating_sub(size);
        self.free.entry(size).or_default().push((id, generation));
        Ok(size)
    }

    fn stats(&self) -> BackingStats {
        BackingStats {
            reserved: self.reserved,
            committed: self.committed,
            occupied: self.committed,
            reusable_blocks: self.free.values().map(Vec::len).sum(),
            reclaimed: self.reclaimed,
            reused_blocks: self.reused_blocks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_decommit_and_reuse_are_explicit() {
        let mut backing = SyntheticBacking::default();
        let (id, generation) = backing.reserve_or_reuse(1024).unwrap();
        assert_eq!(backing.stats().reserved, 1024);
        assert_eq!(backing.stats().committed, 0);
        backing.commit(id, generation).unwrap();
        assert_eq!(backing.stats().committed, 1024);
        backing.decommit(id, generation).unwrap();
        assert_eq!(backing.stats().committed, 0);
        assert_eq!(backing.stats().reclaimed, 1024);
        backing.release(id, generation).unwrap();
        let (reused, next_generation) = backing.reserve_or_reuse(1024).unwrap();
        assert_eq!(reused, id);
        assert_eq!(next_generation, generation.next());
        assert_eq!(backing.stats().reused_blocks, 1);
    }

    #[test]
    fn stale_generation_is_rejected() {
        let mut backing = SyntheticBacking::default();
        let (id, generation) = backing.reserve_or_reuse(8).unwrap();
        assert_eq!(
            backing.commit(id, generation.next()),
            Err(MemoryError::StaleBacking {
                expected: generation.next(),
                found: generation
            })
        );
    }
}
