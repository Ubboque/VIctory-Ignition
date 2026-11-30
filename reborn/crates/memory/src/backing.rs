use std::collections::{BTreeMap, HashMap};

use victory_reborn_core::{BackingId, Bytes, Generation};

use crate::error::MemoryError;

/// Statistics for the allocator itself. These columns are diagnostic and are
/// never added to registry-owned bytes by the ledger.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BackingStats {
    /// Bytes claimed by live reservations.
    pub reserved: Bytes,
    /// Heap bytes actually backed by physical pages.
    pub committed: Bytes,
    /// Requested bytes inside live reservations.
    pub occupied: Bytes,
    /// Requested bytes inside committed reservations.
    pub committed_occupied: Bytes,
    /// Reserved address space in existing heap chunks, committed or not.
    pub heap_capacity: Bytes,
    /// Committed heap bytes not currently backing a live committed block.
    pub committed_slack: Bytes,
    pub reusable_blocks: usize,
    pub empty_heaps: usize,
    pub reclaimed: Bytes,
    pub reused_blocks: u64,
}

/// Physical backing provider. Implementations may be synthetic for tests or
/// backed by D3D12 heaps later; the registry only knows identities and bytes.
pub trait BackingProvider {
    fn reserve_texture(
        &mut self,
        texture: victory_reborn_core::resource::Texture2d,
    ) -> Result<(BackingId, Generation), MemoryError> {
        self.reserve_or_reuse(texture.logical_bytes().ok_or(MemoryError::OutOfRange)?)
    }
    fn reserve_or_reuse(&mut self, size: Bytes) -> Result<(BackingId, Generation), MemoryError>;
    fn commit(&mut self, id: BackingId, generation: Generation) -> Result<(), MemoryError>;
    fn decommit(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError>;
    fn release(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError>;
    fn stats(&self) -> BackingStats;

    /// Writes committed CPU-visible bytes. Used by synthetic uploads and
    /// content-equality validation; the registry still owns dirty tracking.
    fn write_committed(
        &mut self,
        _id: BackingId,
        _generation: Generation,
        _offset: Bytes,
        _bytes: &[u8],
    ) -> Result<(), MemoryError> {
        Err(MemoryError::NotBacked)
    }

    /// Byte-for-byte comparison of two committed backings. Implementations
    /// that cannot expose bytes must fail closed with `Ok(false)`.
    fn committed_bytes_equal(
        &self,
        _left: (BackingId, Generation),
        _right: (BackingId, Generation),
    ) -> Result<bool, MemoryError> {
        Ok(false)
    }

    /// Final stage of the one bounded reclamation path. Heaps with no live
    /// blocks are dropped after their free lists have been drained by reuse.
    fn reclaim_empty_heaps(&mut self) -> Bytes {
        0
    }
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

    fn write_committed(
        &mut self,
        id: BackingId,
        generation: Generation,
        offset: Bytes,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        let size = self.validate(id, generation)?.size;
        let start = usize::try_from(offset).map_err(|_| MemoryError::TooLarge)?;
        let end = start
            .checked_add(bytes.len())
            .ok_or(MemoryError::TooLarge)?;
        if u64::try_from(end).map_err(|_| MemoryError::TooLarge)? > size {
            return Err(MemoryError::OutOfRange);
        }
        let reservation = self.reservations.get_mut(&id).expect("validated above");
        let data = reservation.bytes.as_mut().ok_or(MemoryError::NotBacked)?;
        data.get_mut(start..end)
            .ok_or(MemoryError::OutOfRange)?
            .copy_from_slice(bytes);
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
            occupied: self.reserved,
            committed_occupied: self.committed,
            heap_capacity: self.reserved,
            committed_slack: 0,
            reusable_blocks: self.free.values().map(Vec::len).sum(),
            empty_heaps: 0,
            reclaimed: self.reclaimed,
            reused_blocks: self.reused_blocks,
        }
    }

    fn committed_bytes_equal(
        &self,
        left: (BackingId, Generation),
        right: (BackingId, Generation),
    ) -> Result<bool, MemoryError> {
        let left = self.validate(left.0, left.1)?;
        let right = self.validate(right.0, right.1)?;
        match (left.bytes.as_deref(), right.bytes.as_deref()) {
            (Some(left), Some(right)) => Ok(left == right),
            _ => Ok(false),
        }
    }
}

const MIN_CLASS: Bytes = 64;
const MIN_CHUNK: Bytes = 1024 * 1024;
const SMALL_LIMIT: Bytes = 16 * 1024 * 1024;
const CHUNK_ALIGN: Bytes = 1024 * 1024;
const CHUNK_FANOUT: Bytes = 64;

fn align_up(value: Bytes, align: Bytes) -> Result<Bytes, MemoryError> {
    if align == 0 {
        return Err(MemoryError::ZeroSize);
    }
    let remainder = value % align;
    if remainder == 0 {
        return Ok(value);
    }
    value
        .checked_add(align - remainder)
        .ok_or(MemoryError::TooLarge)
}

fn size_class(size: Bytes) -> Result<Bytes, MemoryError> {
    if size == 0 {
        return Err(MemoryError::ZeroSize);
    }
    if size <= SMALL_LIMIT {
        align_up(size.max(MIN_CLASS), MIN_CLASS)
    } else {
        align_up(size, CHUNK_ALIGN)
    }
}

#[derive(Clone, Copy, Debug)]
struct FreeBlock {
    id: BackingId,
    chunk: usize,
    offset: Bytes,
    generation: Generation,
}

#[derive(Clone, Debug)]
struct Chunk {
    data: Option<Vec<u8>>,
    committed_blocks: usize,
}

#[derive(Clone, Debug)]
struct Heap {
    class: Bytes,
    chunk_size: Bytes,
    chunks: Vec<Chunk>,
    cursor: Bytes,
    free: Vec<FreeBlock>,
    live: usize,
}

impl Heap {
    fn new(class: Bytes) -> Self {
        let chunk_size = if class <= SMALL_LIMIT {
            align_up(class.saturating_mul(CHUNK_FANOUT), MIN_CHUNK)
                .unwrap_or(class.saturating_mul(CHUNK_FANOUT))
        } else {
            class
        };
        Self {
            class,
            chunk_size,
            chunks: Vec::new(),
            cursor: 0,
            free: Vec::new(),
            live: 0,
        }
    }

    fn ensure_room(&mut self) -> Result<(), MemoryError> {
        let needed = self
            .cursor
            .checked_add(self.class)
            .ok_or(MemoryError::TooLarge)?;
        if self.chunks.is_empty() || needed > self.chunk_size {
            self.chunks.push(Chunk {
                data: None,
                committed_blocks: 0,
            });
            self.cursor = 0;
        }
        Ok(())
    }

    fn capacity(&self) -> Bytes {
        self.chunk_size.saturating_mul(self.chunks.len() as u64)
    }
}

#[derive(Clone, Debug)]
struct Block {
    class: Bytes,
    chunk: usize,
    offset: Bytes,
    size: Bytes,
    generation: Generation,
    committed: bool,
}

/// Size-class pool with real commit/decommit semantics.
///
/// A reservation is a block inside a heap chunk. Several reservations can
/// share one committed chunk, so committed bytes are counted once at the heap
/// level. Released blocks stay on a bounded free list until reuse drains them;
/// only then can a fully empty heap be reclaimed.
#[derive(Debug)]
pub struct PooledBacking {
    next_backing: u64,
    limit: Option<Bytes>,
    heaps: BTreeMap<Bytes, Heap>,
    blocks: HashMap<BackingId, Block>,
    reserved: Bytes,
    committed: Bytes,
    committed_occupied: Bytes,
    reclaimed: Bytes,
    reused_blocks: u64,
}

impl Default for PooledBacking {
    fn default() -> Self {
        Self::with_limit(None)
    }
}

impl PooledBacking {
    pub fn with_limit(limit: Option<Bytes>) -> Self {
        Self {
            next_backing: 1,
            limit,
            heaps: BTreeMap::new(),
            blocks: HashMap::new(),
            reserved: 0,
            committed: 0,
            committed_occupied: 0,
            reclaimed: 0,
            reused_blocks: 0,
        }
    }

    fn block(&self, id: BackingId, generation: Generation) -> Result<&Block, MemoryError> {
        let block = self
            .blocks
            .get(&id)
            .ok_or(MemoryError::UnknownBacking(id))?;
        if block.generation != generation {
            return Err(MemoryError::StaleBacking {
                expected: generation,
                found: block.generation,
            });
        }
        Ok(block)
    }

    fn committed_bytes(
        &self,
        id: BackingId,
        generation: Generation,
    ) -> Result<Option<&[u8]>, MemoryError> {
        let block = self.block(id, generation)?;
        if !block.committed {
            return Ok(None);
        }
        let heap = self
            .heaps
            .get(&block.class)
            .ok_or(MemoryError::UnknownBacking(id))?;
        let chunk = heap
            .chunks
            .get(block.chunk)
            .ok_or(MemoryError::UnknownBacking(id))?;
        let data = chunk
            .data
            .as_deref()
            .ok_or(MemoryError::UnknownBacking(id))?;
        let start = usize::try_from(block.offset).map_err(|_| MemoryError::TooLarge)?;
        let len = usize::try_from(block.size).map_err(|_| MemoryError::TooLarge)?;
        let end = start.checked_add(len).ok_or(MemoryError::TooLarge)?;
        data.get(start..end)
            .map(Some)
            .ok_or(MemoryError::OutOfRange)
    }
}

impl BackingProvider for PooledBacking {
    fn reserve_or_reuse(&mut self, size: Bytes) -> Result<(BackingId, Generation), MemoryError> {
        let class = size_class(size)?;
        if let Some(heap) = self.heaps.get_mut(&class)
            && let Some(free) = heap.free.pop()
        {
            let generation = free.generation.next();
            self.blocks.insert(
                free.id,
                Block {
                    class,
                    chunk: free.chunk,
                    offset: free.offset,
                    size,
                    generation,
                    committed: false,
                },
            );
            heap.live = heap.live.saturating_add(1);
            self.reserved = self.reserved.saturating_add(size);
            self.reused_blocks = self.reused_blocks.saturating_add(1);
            return Ok((free.id, generation));
        }

        if let Some(limit) = self.limit
            && self.reserved.saturating_add(size) > limit
        {
            return Err(MemoryError::OutOfBudget { need: size, limit });
        }

        let heap = self.heaps.entry(class).or_insert_with(|| Heap::new(class));
        heap.ensure_room()?;
        let id = BackingId::new(self.next_backing);
        self.next_backing = self.next_backing.saturating_add(1);
        let generation = Generation::FIRST;
        self.blocks.insert(
            id,
            Block {
                class,
                chunk: heap.chunks.len() - 1,
                offset: heap.cursor,
                size,
                generation,
                committed: false,
            },
        );
        heap.cursor = heap.cursor.saturating_add(class);
        heap.live = heap.live.saturating_add(1);
        self.reserved = self.reserved.saturating_add(size);
        Ok((id, generation))
    }

    fn commit(&mut self, id: BackingId, generation: Generation) -> Result<(), MemoryError> {
        let (class, chunk_index, size, already_committed) = {
            let block = self.block(id, generation)?;
            (block.class, block.chunk, block.size, block.committed)
        };
        if already_committed {
            return Ok(());
        }
        let heap = self.heaps.get_mut(&class).expect("block class exists");
        let chunk_size = heap.chunk_size;
        let chunk = heap
            .chunks
            .get_mut(chunk_index)
            .expect("block chunk exists");
        if chunk.data.is_none() {
            let len = usize::try_from(chunk_size).map_err(|_| MemoryError::TooLarge)?;
            chunk.data = Some(vec![0u8; len]);
            self.committed = self.committed.saturating_add(chunk_size);
        }
        chunk.committed_blocks = chunk.committed_blocks.saturating_add(1);
        self.committed_occupied = self.committed_occupied.saturating_add(size);
        let block = self.blocks.get_mut(&id).expect("validated above");
        block.committed = true;
        Ok(())
    }

    fn write_committed(
        &mut self,
        id: BackingId,
        generation: Generation,
        offset: Bytes,
        bytes: &[u8],
    ) -> Result<(), MemoryError> {
        let (class, chunk_index, base, start, size) = {
            let block = self.block(id, generation)?;
            if !block.committed {
                return Err(MemoryError::NotBacked);
            }
            let base = usize::try_from(block.offset).map_err(|_| MemoryError::TooLarge)?;
            let start = base
                .checked_add(usize::try_from(offset).map_err(|_| MemoryError::TooLarge)?)
                .ok_or(MemoryError::TooLarge)?;
            let size = usize::try_from(block.size).map_err(|_| MemoryError::TooLarge)?;
            (block.class, block.chunk, base, start, size)
        };
        let end = start
            .checked_add(bytes.len())
            .ok_or(MemoryError::TooLarge)?;
        if end > base.saturating_add(size) {
            return Err(MemoryError::OutOfRange);
        }
        let heap = self
            .heaps
            .get_mut(&class)
            .ok_or(MemoryError::UnknownBacking(id))?;
        let chunk = heap
            .chunks
            .get_mut(chunk_index)
            .ok_or(MemoryError::UnknownBacking(id))?;
        let data = chunk.data.as_mut().ok_or(MemoryError::NotBacked)?;
        data.get_mut(start..end)
            .ok_or(MemoryError::OutOfRange)?
            .copy_from_slice(bytes);
        Ok(())
    }

    fn decommit(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError> {
        let (class, chunk_index, size, was_committed) = {
            let block = self.block(id, generation)?;
            (block.class, block.chunk, block.size, block.committed)
        };
        if !was_committed {
            return Ok(size);
        }
        let heap = self.heaps.get_mut(&class).expect("block class exists");
        let chunk_size = heap.chunk_size;
        let chunk = heap
            .chunks
            .get_mut(chunk_index)
            .expect("block chunk exists");
        chunk.committed_blocks = chunk.committed_blocks.saturating_sub(1);
        self.committed_occupied = self.committed_occupied.saturating_sub(size);
        if chunk.committed_blocks == 0 && chunk.data.take().is_some() {
            self.committed = self.committed.saturating_sub(chunk_size);
            self.reclaimed = self.reclaimed.saturating_add(chunk_size);
        }
        let block = self.blocks.get_mut(&id).expect("validated above");
        block.committed = false;
        Ok(size)
    }

    fn release(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError> {
        let (class, chunk, offset, size) = {
            let block = self.block(id, generation)?;
            (block.class, block.chunk, block.offset, block.size)
        };
        self.decommit(id, generation)?;
        self.blocks.remove(&id);
        self.reserved = self.reserved.saturating_sub(size);
        let heap = self.heaps.get_mut(&class).expect("block class exists");
        heap.live = heap.live.saturating_sub(1);
        heap.free.push(FreeBlock {
            id,
            chunk,
            offset,
            generation,
        });
        Ok(size)
    }

    fn reclaim_empty_heaps(&mut self) -> Bytes {
        let empty: Vec<Bytes> = self
            .heaps
            .iter()
            .filter(|(_, heap)| heap.live == 0)
            .map(|(class, _)| *class)
            .collect();
        let mut reclaimed: Bytes = 0;
        for class in empty {
            if let Some(heap) = self.heaps.remove(&class) {
                let capacity = heap.capacity();
                self.reclaimed = self.reclaimed.saturating_add(capacity);
                reclaimed = reclaimed.saturating_add(capacity);
            }
        }
        reclaimed
    }

    fn stats(&self) -> BackingStats {
        let mut heap_capacity: Bytes = 0;
        let mut reusable_blocks: usize = 0;
        let mut empty_heaps: usize = 0;
        for heap in self.heaps.values() {
            heap_capacity = heap_capacity.saturating_add(heap.capacity());
            reusable_blocks = reusable_blocks.saturating_add(heap.free.len());
            if heap.live == 0 {
                empty_heaps = empty_heaps.saturating_add(1);
            }
        }
        BackingStats {
            reserved: self.reserved,
            committed: self.committed,
            occupied: self.reserved,
            committed_occupied: self.committed_occupied,
            heap_capacity,
            committed_slack: self.committed.saturating_sub(self.committed_occupied),
            reusable_blocks,
            empty_heaps,
            reclaimed: self.reclaimed,
            reused_blocks: self.reused_blocks,
        }
    }

    fn committed_bytes_equal(
        &self,
        left: (BackingId, Generation),
        right: (BackingId, Generation),
    ) -> Result<bool, MemoryError> {
        match (
            self.committed_bytes(left.0, left.1)?,
            self.committed_bytes(right.0, right.1)?,
        ) {
            (Some(left), Some(right)) => Ok(left == right),
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Mutex},
        thread,
    };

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

    #[test]
    fn committed_contents_are_compared_byte_for_byte() {
        let mut backing = SyntheticBacking::default();
        let (a, ga) = backing.reserve_or_reuse(4).unwrap();
        let (b, gb) = backing.reserve_or_reuse(4).unwrap();
        backing.commit(a, ga).unwrap();
        backing.commit(b, gb).unwrap();
        assert!(backing.committed_bytes_equal((a, ga), (b, gb)).unwrap());
        backing.write_committed(a, ga, 0, &[1, 2, 3, 4]).unwrap();
        assert!(!backing.committed_bytes_equal((a, ga), (b, gb)).unwrap());
        backing.write_committed(b, gb, 0, &[1, 2, 3, 4]).unwrap();
        assert!(backing.committed_bytes_equal((a, ga), (b, gb)).unwrap());
        assert!(matches!(
            backing.write_committed(a, ga, 3, &[0, 0]),
            Err(MemoryError::OutOfRange)
        ));
    }

    #[test]
    fn pooled_committed_contents_are_compared_byte_for_byte() {
        let mut backing = PooledBacking::default();
        let (a, ga) = backing.reserve_or_reuse(64).unwrap();
        let (b, gb) = backing.reserve_or_reuse(64).unwrap();
        backing.commit(a, ga).unwrap();
        backing.commit(b, gb).unwrap();
        assert!(backing.committed_bytes_equal((a, ga), (b, gb)).unwrap());
        backing.write_committed(a, ga, 0, &[9]).unwrap();
        assert!(!backing.committed_bytes_equal((a, ga), (b, gb)).unwrap());
        backing.write_committed(b, gb, 0, &[9]).unwrap();
        assert!(backing.committed_bytes_equal((a, ga), (b, gb)).unwrap());
        assert!(matches!(
            backing.write_committed(b, gb.next(), 0, &[1]),
            Err(MemoryError::StaleBacking { .. })
        ));
    }

    #[test]
    fn pooled_blocks_share_one_committed_chunk() {
        let mut backing = PooledBacking::default();
        let (a, ga) = backing.reserve_or_reuse(64).unwrap();
        let (b, gb) = backing.reserve_or_reuse(64).unwrap();
        backing.commit(a, ga).unwrap();
        backing.commit(b, gb).unwrap();
        let stats = backing.stats();
        assert_eq!(stats.reserved, 128);
        assert_eq!(stats.occupied, 128);
        assert_eq!(stats.committed, MIN_CHUNK);
        assert_eq!(stats.committed_occupied, 128);
        assert_eq!(stats.committed_slack, MIN_CHUNK - 128);
        backing.decommit(a, ga).unwrap();
        assert_eq!(backing.stats().committed, MIN_CHUNK);
        backing.decommit(b, gb).unwrap();
        assert_eq!(backing.stats().committed, 0);
        assert_eq!(backing.stats().reclaimed, MIN_CHUNK);
    }

    #[test]
    fn pooled_release_reuses_block_and_bumps_generation() {
        let mut backing = PooledBacking::default();
        let (id, generation) = backing.reserve_or_reuse(1024).unwrap();
        backing.commit(id, generation).unwrap();
        assert_eq!(backing.release(id, generation).unwrap(), 1024);
        let (reused, next_generation) = backing.reserve_or_reuse(1024).unwrap();
        assert_eq!(reused, id);
        assert_eq!(next_generation, generation.next());
        assert_eq!(backing.stats().reused_blocks, 1);
        assert_eq!(
            backing.commit(id, generation),
            Err(MemoryError::StaleBacking {
                expected: generation,
                found: next_generation
            })
        );
        backing.commit(id, next_generation).unwrap();
    }

    #[test]
    fn empty_heap_reclaim_is_explicit() {
        let mut backing = PooledBacking::default();
        let (id, generation) = backing.reserve_or_reuse(64).unwrap();
        assert_eq!(backing.stats().empty_heaps, 0);
        backing.release(id, generation).unwrap();
        assert_eq!(backing.stats().empty_heaps, 1);
        assert_eq!(backing.reclaim_empty_heaps(), MIN_CHUNK);
        assert_eq!(backing.stats().heap_capacity, 0);
        assert_eq!(backing.stats().empty_heaps, 0);
    }

    #[test]
    fn budget_rejects_fresh_reservation_but_allows_reuse() {
        let mut backing = PooledBacking::with_limit(Some(1024));
        let (id, generation) = backing.reserve_or_reuse(1024).unwrap();
        backing.release(id, generation).unwrap();
        let (reused, next_generation) = backing.reserve_or_reuse(1024).unwrap();
        assert_eq!(reused, id);
        assert_eq!(
            backing.reserve_or_reuse(1024),
            Err(MemoryError::OutOfBudget {
                need: 1024,
                limit: 1024
            })
        );
        backing.release(reused, next_generation).unwrap();
    }

    #[test]
    fn concurrent_pool_stress_preserves_invariants() {
        let backing = Arc::new(Mutex::new(PooledBacking::with_limit(Some(32 << 20))));
        let mut threads = Vec::new();
        for worker in 0..8 {
            let backing = Arc::clone(&backing);
            threads.push(thread::spawn(move || {
                for iteration in 0..200 {
                    let size = [64u64, 256, 1024, 4096][(worker + iteration) % 4];
                    let (id, generation) = backing.lock().unwrap().reserve_or_reuse(size).unwrap();
                    backing.lock().unwrap().commit(id, generation).unwrap();
                    backing.lock().unwrap().decommit(id, generation).unwrap();
                    backing.lock().unwrap().release(id, generation).unwrap();
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let stats = backing.lock().unwrap().stats();
        assert_eq!(stats.reserved, 0);
        assert_eq!(stats.committed, 0);
        assert_eq!(stats.committed_slack, 0);
        assert!(stats.committed <= stats.heap_capacity);
        assert!(stats.reused_blocks > 0);
    }
}
