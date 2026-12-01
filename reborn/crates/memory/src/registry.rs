use std::{
    collections::{HashMap, HashSet},
    sync::{
        RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use victory_reborn_core::{
    BackingId, Bytes, Fence, FenceSerial, FrameId, QueueId, Range64, ResourceClass,
    id::{Generation, ResourceId},
    state::{Authority, BackingState, Lifetime, Temperature},
};

use crate::{
    backing::{BackingProvider, SyntheticBacking},
    dirty::DirtyRanges,
    error::MemoryError,
    ledger::MemoryLedger,
    pressure::PressureController,
};

type Shard = HashMap<ResourceId, ResourceRecord>;

/// A generation-checked reference to a declared resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceHandle {
    pub id: ResourceId,
    pub generation: Generation,
}

impl ResourceHandle {
    pub fn is_same_generation(self, other: Self) -> bool {
        self.id == other.id && self.generation == other.generation
    }
}

/// One authoritative registry record. Multiple logical views may point at the
/// same `backing`; that fact is recorded explicitly with `backing_owner` and
/// `view_refs`, never inferred from heap placement.
#[derive(Clone, Debug)]
pub struct ResourceRecord {
    pub texture: Option<victory_reborn_core::resource::Texture2d>,
    /// Valid content on the backing owner, never physical sparse residency.
    pub initialized_mips: u32,
    /// Exclusive asynchronous upload claim; blocks publication and GPU readers.
    pub transfer_claimed: bool,
    pub handle: ResourceHandle,
    /// Set only by `reclaim`; one redeclare consumes this tombstone so a
    /// second reuse without another reclaim fails closed.
    pub reclaimed: bool,
    pub guest: Range64,
    pub class: ResourceClass,
    pub size: Bytes,
    pub authority: Authority,
    pub backing_state: BackingState,
    pub backing: Option<(BackingId, Generation)>,
    /// `None` for an owner. `Some(owner)` means this record is a coherent view
    /// of the owner's single backing allocation.
    pub backing_owner: Option<ResourceId>,
    pub backing_offset: Bytes,
    pub view_refs: u32,
    pub temperature: Temperature,
    pub lifetime: Lifetime,
    pub dirty: DirtyRanges,
    pub last_access: Option<FrameId>,
    pub descriptor_refs: u32,
    pub command_refs: u32,
    pub fences: Vec<Fence>,
    pub touched: Bytes,
    pub authoritative: Bytes,
    /// Bytes of a separate full CPU copy. Shared heap placement is not counted.
    pub duplicate: Bytes,
    /// Physical backing for the CPU copy, materialised only on real CPU read
    /// of GPU-authoritative contents.
    pub cpu_mirror: Option<(BackingId, Generation)>,
    /// A real CPU read has claimed a separate mirror allocation. The claim is
    /// held only while `materialise()` creates it, so concurrent reads cannot
    /// create two mirrors for one GPU-authoritative owner.
    pub mirror_claiming: bool,
    pub uploads: u64,
    pub readbacks: u64,
    pub idle_retained: Bytes,
}

impl ResourceRecord {
    fn new(handle: ResourceHandle, guest: Range64, class: ResourceClass) -> Self {
        Self {
            texture: None,
            initialized_mips: 0,
            transfer_claimed: false,
            handle,
            reclaimed: false,
            guest,
            class,
            size: guest.len(),
            authority: Authority::Coherent,
            backing_state: BackingState::Unbacked,
            backing: None,
            backing_owner: None,
            backing_offset: 0,
            view_refs: 0,
            temperature: Temperature::Cold,
            lifetime: Lifetime::NONE,
            dirty: DirtyRanges::default(),
            last_access: None,
            descriptor_refs: 0,
            command_refs: 0,
            fences: Vec::new(),
            touched: 0,
            authoritative: 0,
            duplicate: 0,
            cpu_mirror: None,
            mirror_claiming: false,
            uploads: 0,
            readbacks: 0,
            idle_retained: 0,
        }
    }

    fn has_dependencies(&self) -> bool {
        self.descriptor_refs > 0
            || self.command_refs > 0
            || self.view_refs > 0
            || self.backing_owner.is_some()
            || self.mirror_claiming
            || self.transfer_claimed
            || !self.fences.is_empty()
    }

    fn update_dependency_flags(&mut self) {
        self.lifetime.referenced = self.descriptor_refs > 0
            || self.command_refs > 0
            || self.view_refs > 0
            || self.backing_owner.is_some()
            || self.mirror_claiming
            || self.transfer_claimed;
        self.lifetime.in_flight = !self.fences.is_empty();
        if self.lifetime.referenced || self.lifetime.in_flight {
            self.lifetime.reclaimable = false;
        }
    }

    fn maybe_reclaimable(&mut self) {
        self.update_dependency_flags();
        if !self.has_dependencies()
            && self.backing_owner.is_none()
            && self.temperature == Temperature::Cold
            && self.backing_state == BackingState::Backed
        {
            self.lifetime.reclaimable = true;
        }
    }
}

/// A reclamation snapshot taken under a registry shard read lock. It carries
/// the resource generation so finalisation can detect reuse after an external
/// fence wait.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReclaimClaim {
    pub handle: ResourceHandle,
}

/// Sharded unified registry. There is no global resource lock and no blocking
/// GPU wait inside any method.
pub struct UnifiedRegistry<B: BackingProvider = SyntheticBacking> {
    shards: Vec<RwLock<Shard>>,
    backing: RwLock<B>,
    next_resource: AtomicU64,
}

impl<B: BackingProvider> UnifiedRegistry<B> {
    pub fn new(shards: usize, backing: B) -> Self {
        assert!(shards > 0, "a registry needs at least one shard");
        Self {
            shards: (0..shards).map(|_| RwLock::new(HashMap::new())).collect(),
            backing: RwLock::new(backing),
            next_resource: AtomicU64::new(1),
        }
    }

    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    /// Number of non-reclaimed records currently owned by the registry. This
    /// is a measured ownership count for diagnostics, not a capacity estimate.
    pub fn live_count(&self) -> Result<usize, MemoryError> {
        let mut count = 0usize;
        for shard in &self.shards {
            let shard = shard.read().map_err(|_| MemoryError::BusyReferences)?;
            count += shard.values().filter(|record| !record.reclaimed).count();
        }
        Ok(count)
    }

    /// Returns a generation-checked snapshot of one authoritative record. The
    /// returned record is a copy; it cannot mutate registry state.
    pub fn record(&self, handle: ResourceHandle) -> Result<ResourceRecord, MemoryError> {
        let shard = self
            .shard(handle.id)
            .read()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        Ok(record.clone())
    }

    /// Reads backing-provider state without exposing mutable access. Real
    /// backing implementations can report physical resources while the registry
    /// keeps sole authority over resource lifetime and reclamation.
    pub fn with_backing<T>(&self, reader: impl FnOnce(&B) -> T) -> Result<T, MemoryError> {
        let backing = self
            .backing
            .read()
            .map_err(|_| MemoryError::BusyReferences)?;
        Ok(reader(&backing))
    }

    fn shard_index(&self, id: ResourceId) -> usize {
        id.get() as usize % self.shards.len()
    }

    fn shard(&self, id: ResourceId) -> &RwLock<Shard> {
        &self.shards[self.shard_index(id)]
    }

    fn validate(handle: ResourceHandle, record: &ResourceRecord) -> Result<(), MemoryError> {
        if record.handle.generation != handle.generation {
            return Err(MemoryError::StaleHandle {
                expected: handle.generation,
                found: record.handle.generation,
            });
        }
        Ok(())
    }

    pub fn declare(
        &self,
        guest: Range64,
        class: ResourceClass,
    ) -> Result<ResourceHandle, MemoryError> {
        if guest.is_empty() {
            return Err(MemoryError::ZeroSize);
        }
        let id = ResourceId::new(self.next_resource.fetch_add(1, Ordering::Relaxed));
        self.declare_with_id(id, guest, class)
    }

    pub fn declare_with_id(
        &self,
        id: ResourceId,
        guest: Range64,
        class: ResourceClass,
    ) -> Result<ResourceHandle, MemoryError> {
        self.declare_typed_with_id(id, guest, class, None)
    }

    fn declare_typed_with_id(
        &self,
        id: ResourceId,
        guest: Range64,
        class: ResourceClass,
        texture: Option<victory_reborn_core::resource::Texture2d>,
    ) -> Result<ResourceHandle, MemoryError> {
        if guest.is_empty() {
            return Err(MemoryError::ZeroSize);
        }
        self.next_resource
            .fetch_max(id.get().saturating_add(1), Ordering::Relaxed);
        let handle = ResourceHandle {
            id,
            generation: Generation::FIRST,
        };
        let mut shard = self
            .shard(id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        if shard.contains_key(&id) {
            return Err(MemoryError::BusyReferences);
        }
        let mut record = ResourceRecord::new(handle, guest, class);
        record.texture = texture;
        shard.insert(id, record);
        Ok(handle)
    }

    /// Removes a just-declared, never-backed record after a downstream table
    /// registration failed. This is intentionally narrower than reclaim: it
    /// cannot discard a materialised or generation-bumped record.
    pub fn withdraw_declared(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.handle.generation != Generation::FIRST
            || record.backing.is_some()
            || record.backing_state != BackingState::Unbacked
            || record.has_dependencies()
        {
            return Err(MemoryError::BusyReferences);
        }
        shard.remove(&handle.id);
        Ok(())
    }

    /// Re-opens a reclaimed registry record as a new buffer generation. The
    /// record is retained by the registry after `reclaim` (so its generation
    /// can be checked), but it must be fully retired and dependency-free. The
    /// returned handle is the registry's next generation for this id, not the
    /// stale handle that reclaimed it.
    pub fn redeclare_reclaimed_with_id(
        &self,
        id: ResourceId,
        guest: Range64,
        class: ResourceClass,
    ) -> Result<ResourceHandle, MemoryError> {
        self.redeclare_reclaimed(id, guest, class, None)
    }

    /// Texture counterpart to `redeclare_reclaimed_with_id`. The reclaimed
    /// record's old texture shape is replaced, never reused implicitly.
    pub fn redeclare_reclaimed_texture_with_id(
        &self,
        id: ResourceId,
        texture: victory_reborn_core::resource::Texture2d,
    ) -> Result<ResourceHandle, MemoryError> {
        let bytes = texture.logical_bytes().ok_or(MemoryError::OutOfRange)?;
        self.redeclare_reclaimed(
            id,
            Range64::new(0, bytes),
            ResourceClass::Texture,
            Some(texture),
        )
    }

    fn redeclare_reclaimed(
        &self,
        id: ResourceId,
        guest: Range64,
        class: ResourceClass,
        texture: Option<victory_reborn_core::resource::Texture2d>,
    ) -> Result<ResourceHandle, MemoryError> {
        if guest.is_empty() {
            return Err(MemoryError::ZeroSize);
        }
        self.next_resource
            .fetch_max(id.get().saturating_add(1), Ordering::Relaxed);
        let mut shard = self
            .shard(id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard.get_mut(&id).ok_or(MemoryError::UnknownResource(id))?;
        // Reclaim is the authority that increments generation. A FIRST
        // generation record has never been through that path, so allowing it
        // here would turn a duplicate declare into an implicit reuse.
        if !record.reclaimed
            || record.backing.is_some()
            || record.backing_state != BackingState::Unbacked
            || record.lifetime != Lifetime::NONE
            || record.has_dependencies()
        {
            return Err(MemoryError::BusyReferences);
        }
        let handle = record.handle;
        record.reclaimed = false;
        record.texture = texture;
        record.initialized_mips = 0;
        record.transfer_claimed = false;
        record.guest = guest;
        record.class = class;
        record.size = guest.len();
        record.authority = Authority::Coherent;
        record.backing = None;
        record.backing_owner = None;
        record.backing_offset = 0;
        record.view_refs = 0;
        record.temperature = Temperature::Cold;
        record.dirty = DirtyRanges::default();
        record.last_access = None;
        record.descriptor_refs = 0;
        record.command_refs = 0;
        record.fences.clear();
        record.touched = 0;
        record.authoritative = 0;
        record.duplicate = 0;
        record.cpu_mirror = None;
        record.mirror_claiming = false;
        record.uploads = 0;
        record.readbacks = 0;
        record.idle_retained = 0;
        Ok(handle)
    }

    /// Declares typed texture identity with no physical commitment.
    pub fn declare_texture_with_id(
        &self,
        id: ResourceId,
        texture: victory_reborn_core::resource::Texture2d,
    ) -> Result<ResourceHandle, MemoryError> {
        let bytes = texture.logical_bytes().ok_or(MemoryError::OutOfRange)?;
        self.declare_typed_with_id(
            id,
            Range64::new(0, bytes),
            ResourceClass::Texture,
            Some(texture),
        )
    }

    /// Called by the hardware boundary only after verified upload completion.
    pub fn complete_texture_mip(
        &self,
        handle: ResourceHandle,
        mip: u32,
        frame: FrameId,
    ) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        let texture = record.texture.ok_or(MemoryError::OutOfRange)?;
        if texture.dimensions(mip).is_none() {
            return Err(MemoryError::OutOfRange);
        }
        if record.backing.is_none() || record.backing_owner.is_some() {
            return Err(MemoryError::NotBacked);
        }
        if !record.fences.is_empty() {
            return Err(MemoryError::BusyReferences);
        }
        if !record.dirty.snapshot().is_empty() {
            return Err(MemoryError::DirtyPending);
        }
        record.initialized_mips |= 1 << mip;
        record.authority = Authority::Coherent;
        record.uploads = record.uploads.saturating_add(1);
        record.last_access = Some(frame);
        record.temperature = Temperature::Hot;
        Ok(())
    }

    pub fn texture_mips(&self, handle: ResourceHandle) -> Result<u32, MemoryError> {
        let view = self.record(handle)?;
        if view.texture.is_none() || view.backing.is_none() {
            return Err(MemoryError::NotBacked);
        }
        if let Some(owner_id) = view.backing_owner {
            let shard = self
                .shard(owner_id)
                .read()
                .map_err(|_| MemoryError::BusyReferences)?;
            let owner = shard
                .get(&owner_id)
                .ok_or(MemoryError::UnknownResource(owner_id))?;
            if owner.backing != view.backing {
                return Err(MemoryError::BusyReferences);
            }
            Ok(owner.initialized_mips)
        } else {
            Ok(view.initialized_mips)
        }
    }

    /// Upload readiness for immutable vertex buffers, resolving live owner state
    /// for shared views. Merely committing backing does not initialize data.
    pub fn verified_buffer_uploads(&self, handle: ResourceHandle) -> Result<u64, MemoryError> {
        let view = self.record(handle)?;
        if view.texture.is_some() || view.backing.is_none() {
            return Err(MemoryError::NotBacked);
        }
        if view.transfer_claimed {
            return Err(MemoryError::BusyReferences);
        }
        if let Some(owner_id) = view.backing_owner {
            let shard = self
                .shard(owner_id)
                .read()
                .map_err(|_| MemoryError::BusyReferences)?;
            let owner = shard
                .get(&owner_id)
                .ok_or(MemoryError::UnknownResource(owner_id))?;
            if owner.backing != view.backing
                || owner.transfer_claimed
                || owner.backing_state != BackingState::Backed
            {
                return Err(MemoryError::BusyReferences);
            }
            Ok(owner.uploads)
        } else {
            Ok(view.uploads)
        }
    }

    /// Draw readiness for a texture or buffer, resolving a shared view's live
    /// owner. An asynchronous upload claim blocks every reader, including one
    /// holding a view, until verification releases it.
    pub fn reader_ready(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let view = self.record(handle)?;
        if view.transfer_claimed {
            return Err(MemoryError::BusyReferences);
        }
        if view.backing.is_none() || view.backing_state != BackingState::Backed {
            return Err(MemoryError::NotBacked);
        }
        if let Some(owner_id) = view.backing_owner {
            let shard = self
                .shard(owner_id)
                .read()
                .map_err(|_| MemoryError::BusyReferences)?;
            let owner = shard
                .get(&owner_id)
                .ok_or(MemoryError::UnknownResource(owner_id))?;
            if owner.backing != view.backing
                || owner.transfer_claimed
                || owner.backing_state != BackingState::Backed
            {
                return Err(MemoryError::BusyReferences);
            }
        }
        Ok(())
    }

    /// A meaningful access updates recency and authority but never commits
    /// backing by itself. `materialise` is the explicit commit decision.
    pub fn touch(
        &self,
        handle: ResourceHandle,
        frame: FrameId,
        authority: Authority,
    ) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        record.authority = authority;
        record.last_access = Some(frame);
        record.temperature = Temperature::Hot;
        record.lifetime = record.lifetime.with_referenced();
        Ok(())
    }

    /// Commits backing only on demand. Concurrent first access to the same
    /// resource is coalesced by the shard lock: only one commit is begun.
    pub fn materialise(
        &self,
        handle: ResourceHandle,
        frame: FrameId,
    ) -> Result<BackingId, MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.backing_owner.is_some() {
            return Err(MemoryError::NotBacked);
        }
        if let Some((id, _)) = record.backing {
            if record.backing_state == BackingState::Backed {
                return Ok(id);
            }
            return Err(MemoryError::CommitInProgress);
        }
        let size = record.size;
        let (backing_id, backing_generation) = {
            let mut provider = self
                .backing
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            match record.texture {
                Some(texture) => provider.reserve_texture(texture)?,
                None => provider.reserve_or_reuse(size)?,
            }
        };
        record.backing = Some((backing_id, backing_generation));
        record.backing_state = BackingState::Committing;
        let commit = self
            .backing
            .write()
            .map_err(|_| MemoryError::BusyReferences)?
            .commit(backing_id, backing_generation);
        if let Err(error) = commit {
            record.backing = None;
            record.backing_state = BackingState::Unbacked;
            record.initialized_mips = 0;
            let _ = self
                .backing
                .write()
                .map_err(|_| MemoryError::BusyReferences)?
                .release(backing_id, backing_generation);
            return Err(error);
        }
        record.backing_state = BackingState::Backed;
        record.touched = record.touched.saturating_add(size);
        record.authoritative = size;
        record.last_access = Some(frame);
        record.temperature = Temperature::Hot;
        record.update_dependency_flags();
        Ok(backing_id)
    }

    /// Publishes a second logical view over an existing authoritative backing.
    /// The backing is not duplicated and is counted once by the ledger.
    pub fn publish_view(
        &self,
        view: ResourceHandle,
        owner: ResourceHandle,
        backing_offset: Bytes,
        frame: FrameId,
    ) -> Result<BackingId, MemoryError> {
        if view.id == owner.id {
            return Err(MemoryError::BusyReferences);
        }
        let view_index = self.shard_index(view.id);
        let owner_index = self.shard_index(owner.id);
        if view_index == owner_index {
            let mut shard = self.shards[view_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            Self::apply_publish_view_same_shard(&mut shard, view, owner, backing_offset, frame)
        } else if view_index < owner_index {
            let mut view_shard = self.shards[view_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let mut owner_shard = self.shards[owner_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            Self::apply_publish_view(
                &mut view_shard,
                &mut owner_shard,
                view,
                owner,
                backing_offset,
                frame,
            )
        } else {
            let mut owner_shard = self.shards[owner_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let mut view_shard = self.shards[view_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            Self::apply_publish_view(
                &mut view_shard,
                &mut owner_shard,
                view,
                owner,
                backing_offset,
                frame,
            )
        }
    }

    fn owner_backing(
        owner_record: &ResourceRecord,
    ) -> Result<(BackingId, Generation), MemoryError> {
        if owner_record.transfer_claimed {
            return Err(MemoryError::BusyReferences);
        }
        if owner_record.backing_state != BackingState::Backed {
            return Err(MemoryError::NotBacked);
        }
        owner_record.backing.ok_or(MemoryError::NotBacked)
    }

    fn apply_publish_view(
        view_shard: &mut Shard,
        owner_shard: &mut Shard,
        view: ResourceHandle,
        owner: ResourceHandle,
        backing_offset: Bytes,
        frame: FrameId,
    ) -> Result<BackingId, MemoryError> {
        let (backing, owner_size, owner_texture) = {
            let owner_record = owner_shard
                .get(&owner.id)
                .ok_or(MemoryError::UnknownResource(owner.id))?;
            Self::validate(owner, owner_record)?;
            (
                Self::owner_backing(owner_record)?,
                owner_record.size,
                owner_record.texture,
            )
        };
        let end = backing_offset
            .checked_add(view_shard.get(&view.id).map(|r| r.size).unwrap_or(0))
            .ok_or(MemoryError::OutOfRange)?;
        if end > owner_size {
            return Err(MemoryError::OutOfRange);
        }
        {
            let view_record = view_shard
                .get_mut(&view.id)
                .ok_or(MemoryError::UnknownResource(view.id))?;
            Self::validate(view, view_record)?;
            if view_record.texture != owner_texture
                || (owner_texture.is_some() && backing_offset != 0)
            {
                return Err(MemoryError::OutOfRange);
            }
            if view_record.backing.is_some() || view_record.backing_state != BackingState::Unbacked
            {
                return Err(MemoryError::BusyReferences);
            }
            view_record.backing = Some(backing);
            view_record.backing_state = BackingState::Backed;
            view_record.backing_owner = Some(owner.id);
            view_record.backing_offset = backing_offset;
            view_record.authority = Authority::Coherent;
            view_record.touched = 0;
            view_record.authoritative = 0;
            view_record.duplicate = 0;
            view_record.cpu_mirror = None;
            view_record.mirror_claiming = false;
            view_record.uploads = 0;
            view_record.readbacks = 0;
            view_record.idle_retained = 0;
            view_record.last_access = Some(frame);
            view_record.temperature = Temperature::Hot;
            view_record.lifetime = Lifetime::referenced();
        }
        let owner_record = owner_shard
            .get_mut(&owner.id)
            .ok_or(MemoryError::UnknownResource(owner.id))?;
        owner_record.view_refs = owner_record.view_refs.saturating_add(1);
        owner_record.update_dependency_flags();
        Ok(backing.0)
    }

    fn apply_publish_view_same_shard(
        shard: &mut Shard,
        view: ResourceHandle,
        owner: ResourceHandle,
        backing_offset: Bytes,
        frame: FrameId,
    ) -> Result<BackingId, MemoryError> {
        let (backing, owner_size, owner_texture) = {
            let owner_record = shard
                .get(&owner.id)
                .ok_or(MemoryError::UnknownResource(owner.id))?;
            Self::validate(owner, owner_record)?;
            (
                Self::owner_backing(owner_record)?,
                owner_record.size,
                owner_record.texture,
            )
        };
        let view_size = {
            let view_record = shard
                .get(&view.id)
                .ok_or(MemoryError::UnknownResource(view.id))?;
            Self::validate(view, view_record)?;
            if view_record.texture != owner_texture
                || (owner_texture.is_some() && backing_offset != 0)
            {
                return Err(MemoryError::OutOfRange);
            }
            if view_record.backing.is_some() || view_record.backing_state != BackingState::Unbacked
            {
                return Err(MemoryError::BusyReferences);
            }
            view_record.size
        };
        let end = backing_offset
            .checked_add(view_size)
            .ok_or(MemoryError::OutOfRange)?;
        if end > owner_size {
            return Err(MemoryError::OutOfRange);
        }
        {
            let view_record = shard
                .get_mut(&view.id)
                .ok_or(MemoryError::UnknownResource(view.id))?;
            view_record.backing = Some(backing);
            view_record.backing_state = BackingState::Backed;
            view_record.backing_owner = Some(owner.id);
            view_record.backing_offset = backing_offset;
            view_record.authority = Authority::Coherent;
            view_record.touched = 0;
            view_record.authoritative = 0;
            view_record.duplicate = 0;
            view_record.cpu_mirror = None;
            view_record.mirror_claiming = false;
            view_record.uploads = 0;
            view_record.readbacks = 0;
            view_record.idle_retained = 0;
            view_record.last_access = Some(frame);
            view_record.temperature = Temperature::Hot;
            view_record.lifetime = Lifetime::referenced();
        }
        let owner_record = shard
            .get_mut(&owner.id)
            .ok_or(MemoryError::UnknownResource(owner.id))?;
        owner_record.view_refs = owner_record.view_refs.saturating_add(1);
        owner_record.update_dependency_flags();
        Ok(backing.0)
    }

    fn validate_share_source(record: &ResourceRecord) -> Result<(), MemoryError> {
        if record.backing_owner.is_some()
            || record.backing_state != BackingState::Backed
            || record.backing.is_none()
        {
            return Err(MemoryError::NotBacked);
        }
        if !record.dirty.snapshot().is_empty() {
            return Err(MemoryError::DirtyPending);
        }
        if record.authority != Authority::Coherent {
            return Err(MemoryError::ContentMismatch);
        }
        if record.has_dependencies() || record.cpu_mirror.is_some() || record.duplicate != 0 {
            return Err(MemoryError::BusyReferences);
        }
        Ok(())
    }

    fn validate_share_target(record: &ResourceRecord) -> Result<(), MemoryError> {
        if record.backing_owner.is_some()
            || record.backing_state != BackingState::Backed
            || record.backing.is_none()
        {
            return Err(MemoryError::NotBacked);
        }
        if !record.dirty.snapshot().is_empty() {
            return Err(MemoryError::DirtyPending);
        }
        if record.authority != Authority::Coherent {
            return Err(MemoryError::ContentMismatch);
        }
        Ok(())
    }

    fn prove_and_release_duplicate_backing(
        &self,
        duplicate: (BackingId, Generation),
        canonical: (BackingId, Generation),
    ) -> Result<Bytes, MemoryError> {
        let equal = self
            .backing
            .read()
            .map_err(|_| MemoryError::BusyReferences)?
            .committed_bytes_equal(duplicate, canonical)?;
        if !equal {
            return Err(MemoryError::ContentMismatch);
        }
        self.backing
            .write()
            .map_err(|_| MemoryError::BusyReferences)?
            .release(duplicate.0, duplicate.1)
    }

    fn apply_shared_backing_fields(
        record: &mut ResourceRecord,
        canonical: ResourceHandle,
        frame: FrameId,
    ) {
        record.backing_owner = Some(canonical.id);
        record.backing_offset = 0;
        record.authority = Authority::Coherent;
        record.touched = 0;
        record.authoritative = 0;
        record.duplicate = 0;
        record.cpu_mirror = None;
        record.mirror_claiming = false;
        record.uploads = 0;
        record.readbacks = 0;
        record.idle_retained = 0;
        record.last_access = Some(frame);
        record.temperature = Temperature::Hot;
        record.lifetime = Lifetime::referenced();
        let _ = record.dirty.take();
    }

    /// Replaces a proven byte-identical committed backing with a coherent view
    /// of another owner's backing and releases the duplicate physical bytes.
    /// Providers that cannot expose committed bytes fail closed.
    pub fn share_identical_backing(
        &self,
        duplicate: ResourceHandle,
        canonical: ResourceHandle,
        frame: FrameId,
    ) -> Result<Bytes, MemoryError> {
        if duplicate.id == canonical.id {
            return Err(MemoryError::BusyReferences);
        }
        let duplicate_index = self.shard_index(duplicate.id);
        let canonical_index = self.shard_index(canonical.id);
        if duplicate_index == canonical_index {
            let mut shard = self.shards[duplicate_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            self.apply_share_identical_same_shard(&mut shard, duplicate, canonical, frame)
        } else if duplicate_index < canonical_index {
            let mut duplicate_shard = self.shards[duplicate_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let mut canonical_shard = self.shards[canonical_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            self.apply_share_identical_backing(
                &mut duplicate_shard,
                &mut canonical_shard,
                duplicate,
                canonical,
                frame,
            )
        } else {
            let mut canonical_shard = self.shards[canonical_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let mut duplicate_shard = self.shards[duplicate_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            self.apply_share_identical_backing(
                &mut duplicate_shard,
                &mut canonical_shard,
                duplicate,
                canonical,
                frame,
            )
        }
    }

    fn apply_share_identical_backing(
        &self,
        duplicate_shard: &mut Shard,
        canonical_shard: &mut Shard,
        duplicate: ResourceHandle,
        canonical: ResourceHandle,
        frame: FrameId,
    ) -> Result<Bytes, MemoryError> {
        let (duplicate_backing, canonical_backing) = {
            let duplicate_record = duplicate_shard
                .get(&duplicate.id)
                .ok_or(MemoryError::UnknownResource(duplicate.id))?;
            Self::validate(duplicate, duplicate_record)?;
            let canonical_record = canonical_shard
                .get(&canonical.id)
                .ok_or(MemoryError::UnknownResource(canonical.id))?;
            Self::validate(canonical, canonical_record)?;
            Self::validate_share_source(duplicate_record)?;
            Self::validate_share_target(canonical_record)?;
            if duplicate_record.size != canonical_record.size
                || duplicate_record.texture != canonical_record.texture
                || duplicate_record.initialized_mips != canonical_record.initialized_mips
            {
                return Err(MemoryError::ContentMismatch);
            }
            let duplicate_backing = duplicate_record.backing.ok_or(MemoryError::NotBacked)?;
            let canonical_backing = canonical_record.backing.ok_or(MemoryError::NotBacked)?;
            (duplicate_backing, canonical_backing)
        };
        let released =
            self.prove_and_release_duplicate_backing(duplicate_backing, canonical_backing)?;
        {
            let record = duplicate_shard
                .get_mut(&duplicate.id)
                .ok_or(MemoryError::UnknownResource(duplicate.id))?;
            Self::validate(duplicate, record)?;
            Self::apply_shared_backing_fields(record, canonical, frame);
            record.backing = Some(canonical_backing);
        }
        let owner = canonical_shard
            .get_mut(&canonical.id)
            .ok_or(MemoryError::UnknownResource(canonical.id))?;
        Self::validate(canonical, owner)?;
        owner.view_refs = owner.view_refs.saturating_add(1);
        owner.update_dependency_flags();
        Ok(released)
    }

    fn apply_share_identical_same_shard(
        &self,
        shard: &mut Shard,
        duplicate: ResourceHandle,
        canonical: ResourceHandle,
        frame: FrameId,
    ) -> Result<Bytes, MemoryError> {
        let (duplicate_backing, canonical_backing) = {
            let duplicate_record = shard
                .get(&duplicate.id)
                .ok_or(MemoryError::UnknownResource(duplicate.id))?;
            Self::validate(duplicate, duplicate_record)?;
            let canonical_record = shard
                .get(&canonical.id)
                .ok_or(MemoryError::UnknownResource(canonical.id))?;
            Self::validate(canonical, canonical_record)?;
            Self::validate_share_source(duplicate_record)?;
            Self::validate_share_target(canonical_record)?;
            if duplicate_record.size != canonical_record.size
                || duplicate_record.texture != canonical_record.texture
                || duplicate_record.initialized_mips != canonical_record.initialized_mips
            {
                return Err(MemoryError::ContentMismatch);
            }
            let duplicate_backing = duplicate_record.backing.ok_or(MemoryError::NotBacked)?;
            let canonical_backing = canonical_record.backing.ok_or(MemoryError::NotBacked)?;
            (duplicate_backing, canonical_backing)
        };
        let released =
            self.prove_and_release_duplicate_backing(duplicate_backing, canonical_backing)?;
        {
            let record = shard
                .get_mut(&duplicate.id)
                .ok_or(MemoryError::UnknownResource(duplicate.id))?;
            Self::validate(duplicate, record)?;
            Self::apply_shared_backing_fields(record, canonical, frame);
            record.backing = Some(canonical_backing);
        }
        let owner = shard
            .get_mut(&canonical.id)
            .ok_or(MemoryError::UnknownResource(canonical.id))?;
        Self::validate(canonical, owner)?;
        owner.view_refs = owner.view_refs.saturating_add(1);
        owner.update_dependency_flags();
        Ok(released)
    }

    /// Removes a coherent view without touching the owner's backing bytes.
    pub fn withdraw_view(&self, view: ResourceHandle) -> Result<(), MemoryError> {
        let owner_id = {
            let shard = self
                .shard(view.id)
                .read()
                .map_err(|_| MemoryError::BusyReferences)?;
            let record = shard
                .get(&view.id)
                .ok_or(MemoryError::UnknownResource(view.id))?;
            Self::validate(view, record)?;
            record.backing_owner.ok_or(MemoryError::NotReclaimable)?
        };
        let view_index = self.shard_index(view.id);
        let owner_index = self.shard_index(owner_id);
        if view_index == owner_index {
            let mut shard = self.shards[view_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            Self::clear_view_fields(&mut shard, view, owner_id)?;
            let owner_record = shard
                .get_mut(&owner_id)
                .ok_or(MemoryError::UnknownResource(owner_id))?;
            owner_record.view_refs = owner_record.view_refs.saturating_sub(1);
            owner_record.maybe_reclaimable();
            Ok(())
        } else if view_index < owner_index {
            let mut view_shard = self.shards[view_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let mut owner_shard = self.shards[owner_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            Self::withdraw_view_into(&mut view_shard, &mut owner_shard, view, owner_id)
        } else {
            let mut owner_shard = self.shards[owner_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let mut view_shard = self.shards[view_index]
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            Self::withdraw_view_into(&mut view_shard, &mut owner_shard, view, owner_id)
        }
    }

    fn clear_view_fields(
        shard: &mut Shard,
        view: ResourceHandle,
        owner_id: ResourceId,
    ) -> Result<(), MemoryError> {
        let record = shard
            .get_mut(&view.id)
            .ok_or(MemoryError::UnknownResource(view.id))?;
        Self::validate(view, record)?;
        if record.backing_owner != Some(owner_id) {
            return Err(MemoryError::NotReclaimable);
        }
        if record.command_refs > 0
            || record.descriptor_refs > 0
            || !record.fences.is_empty()
            || record.view_refs > 0
        {
            return Err(MemoryError::BusyReferences);
        }
        record.backing = None;
        record.backing_state = BackingState::Unbacked;
        record.initialized_mips = 0;
        record.backing_owner = None;
        record.backing_offset = 0;
        record.authority = Authority::Coherent;
        record.touched = 0;
        record.authoritative = 0;
        record.duplicate = 0;
        record.cpu_mirror = None;
        record.mirror_claiming = false;
        record.uploads = 0;
        record.readbacks = 0;
        record.idle_retained = 0;
        record.lifetime = Lifetime::NONE;
        let _ = record.dirty.take();
        Ok(())
    }

    fn withdraw_view_into(
        view_shard: &mut Shard,
        owner_shard: &mut Shard,
        view: ResourceHandle,
        owner_id: ResourceId,
    ) -> Result<(), MemoryError> {
        Self::clear_view_fields(view_shard, view, owner_id)?;
        let owner_record = owner_shard
            .get_mut(&owner_id)
            .ok_or(MemoryError::UnknownResource(owner_id))?;
        owner_record.view_refs = owner_record.view_refs.saturating_sub(1);
        owner_record.maybe_reclaimable();
        Ok(())
    }

    /// Marks a resource-relative range as CPU-dirty. Dirty-range merging is
    /// bounded so a hot resource cannot accumulate an unbounded list.
    pub fn mark_dirty(&self, handle: ResourceHandle, range: Range64) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if range.end > record.size {
            return Err(MemoryError::OutOfRange);
        }
        record.authority = Authority::Cpu;
        record.lifetime = record.lifetime.with_referenced();
        record.dirty.mark(range);
        Ok(())
    }

    pub fn take_dirty(&self, handle: ResourceHandle) -> Result<Vec<Range64>, MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        Ok(record.dirty.take())
    }

    /// Returns dirty ranges that must be uploaded before GPU authority is
    /// accepted. Authority remains `Cpu` until `complete_upload()` runs, so a
    /// failed upload cannot be mistaken for a coherent resource.
    pub fn take_dirty_for_upload(
        &self,
        handle: ResourceHandle,
    ) -> Result<Vec<Range64>, MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.authority != Authority::Cpu {
            return Ok(Vec::new());
        }
        Ok(record.dirty.take())
    }

    /// Called only after the upload has completed. It never fabricates upload
    /// success from an empty range list.
    pub fn complete_upload(
        &self,
        handle: ResourceHandle,
        frame: FrameId,
    ) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if !record.dirty.snapshot().is_empty() {
            return Err(MemoryError::DirtyPending);
        }
        record.authority = Authority::Coherent;
        record.uploads = record.uploads.saturating_add(1);
        record.last_access = Some(frame);
        record.temperature = Temperature::Hot;
        Ok(())
    }

    /// Creates a temporary internal resource and commits it through
    /// `materialise()`, then transfers its backing to the owner record. This
    /// keeps `materialise()` as the only registry entry point that commits
    /// backing bytes.
    fn materialise_internal_mirror(
        &self,
        size: Bytes,
        frame: FrameId,
    ) -> Result<(BackingId, Generation), MemoryError> {
        let id = ResourceId::new(self.next_resource.fetch_add(1, Ordering::Relaxed));
        let handle = self.declare_with_id(id, Range64::new(0, size), ResourceClass::Buffer)?;
        self.materialise(handle, frame)?;
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.backing_state != BackingState::Backed || record.has_dependencies() {
            return Err(MemoryError::BusyReferences);
        }
        let backing = record.backing.ok_or(MemoryError::NotBacked)?;
        shard.remove(&handle.id);
        Ok(backing)
    }

    /// A real CPU read of GPU-authoritative contents materialises a separate
    /// CPU mirror. Declares and speculative touches never do this.
    pub fn cpu_read(
        &self,
        handle: ResourceHandle,
        frame: FrameId,
        range: Range64,
    ) -> Result<(), MemoryError> {
        let size = {
            let mut shard = self
                .shard(handle.id)
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let record = shard
                .get_mut(&handle.id)
                .ok_or(MemoryError::UnknownResource(handle.id))?;
            Self::validate(handle, record)?;
            if record.transfer_claimed {
                return Err(MemoryError::BusyReferences);
            }
            if range.end > record.size {
                return Err(MemoryError::OutOfRange);
            }
            record.last_access = Some(frame);
            record.temperature = Temperature::Hot;
            record.lifetime = record.lifetime.with_referenced();
            if record.authority != Authority::Gpu {
                record.readbacks = record.readbacks.saturating_add(1);
                record.authority = Authority::Coherent;
                return Ok(());
            }
            if record.backing_owner.is_some() {
                return Err(MemoryError::NotBacked);
            }
            if record.cpu_mirror.is_some() {
                record.readbacks = record.readbacks.saturating_add(1);
                record.authority = Authority::Coherent;
                return Ok(());
            }
            if record.mirror_claiming {
                return Err(MemoryError::BusyReferences);
            }
            record.mirror_claiming = true;
            record.size
        };

        let mirror = self.materialise_internal_mirror(size, frame);
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let Some(record) = shard.get_mut(&handle.id) else {
            return Err(MemoryError::UnknownResource(handle.id));
        };
        record.mirror_claiming = false;
        match mirror {
            Ok(backing) => {
                Self::validate(handle, record)?;
                record.cpu_mirror = Some(backing);
                record.duplicate = size;
                record.readbacks = record.readbacks.saturating_add(1);
                record.authority = Authority::Coherent;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Releases a CPU mirror through the same bounded backing path. Duplicate
    /// bytes return to zero; the primary backing is untouched.
    pub fn release_cpu_mirror(&self, handle: ResourceHandle) -> Result<Bytes, MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        let Some((id, generation)) = record.cpu_mirror.take() else {
            return Ok(0);
        };
        let reclaimed = self
            .backing
            .write()
            .map_err(|_| MemoryError::BusyReferences)?
            .release(id, generation)?;
        record.duplicate = 0;
        Ok(reclaimed)
    }

    pub fn mark_coherent(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        let _ = record.dirty.take();
        record.authority = Authority::Coherent;
        Ok(())
    }

    pub fn note_duplicate(&self, handle: ResourceHandle, bytes: Bytes) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        record.duplicate = bytes;
        Ok(())
    }

    pub fn bind_descriptor(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.transfer_claimed {
            return Err(MemoryError::BusyReferences);
        }
        record.descriptor_refs = record.descriptor_refs.saturating_add(1);
        record.update_dependency_flags();
        Ok(())
    }

    pub fn unbind_descriptor(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        record.descriptor_refs = record.descriptor_refs.saturating_sub(1);
        record.maybe_reclaimable();
        Ok(())
    }

    pub fn bind_command(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.transfer_claimed {
            return Err(MemoryError::BusyReferences);
        }
        record.command_refs = record.command_refs.saturating_add(1);
        record.update_dependency_flags();
        Ok(())
    }

    pub fn unbind_command(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        record.command_refs = record.command_refs.saturating_sub(1);
        record.maybe_reclaimable();
        Ok(())
    }

    /// Claims an owner exclusively for an asynchronous upload. Existing views
    /// are conservatively rejected: their read fences are separate records.
    /// This performs no wait and no allocation.
    pub fn claim_transfer(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.has_dependencies() || record.cpu_mirror.is_some() {
            return Err(MemoryError::BusyReferences);
        }
        record.transfer_claimed = true;
        record.update_dependency_flags();
        Ok(())
    }

    /// Releases an upload claim after verification, or cancels it before GPU
    /// submission. A producing fence that is still outstanding blocks release.
    pub fn release_transfer(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if !record.transfer_claimed || !record.fences.is_empty() {
            return Err(MemoryError::BusyReferences);
        }
        record.transfer_claimed = false;
        record.maybe_reclaimable();
        Ok(())
    }

    /// Pins a read-only GPU use to its producing queue without changing content
    /// authority. The caller completes the fence only after an external wait.
    pub fn submit_gpu_read(&self, handle: ResourceHandle, fence: Fence) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if record.transfer_claimed {
            return Err(MemoryError::BusyReferences);
        }
        if record.backing_state != BackingState::Backed {
            return Err(MemoryError::NotBacked);
        }
        if !record.dirty.snapshot().is_empty() {
            return Err(MemoryError::DirtyPending);
        }
        if fence.serial.get() == 0 || fence.serial.get() == u64::MAX {
            return Err(MemoryError::Backend("invalid read fence serial"));
        }
        record.fences.push(fence);
        record.update_dependency_flags();
        Ok(())
    }

    /// Records that GPU work on a specific queue owns the newest contents and
    /// is still outstanding. The caller still has to wait outside registry
    /// locks before reclaiming.
    pub fn submit_gpu_write(
        &self,
        handle: ResourceHandle,
        fence: Fence,
    ) -> Result<(), MemoryError> {
        let owner_id = {
            let mut shard = self
                .shard(handle.id)
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            let record = shard
                .get_mut(&handle.id)
                .ok_or(MemoryError::UnknownResource(handle.id))?;
            Self::validate(handle, record)?;
            if record.authority == Authority::Cpu && !record.dirty.snapshot().is_empty() {
                return Err(MemoryError::DirtyPending);
            }
            record.authority = Authority::Gpu;
            record.fences.push(fence);
            record.update_dependency_flags();
            record.backing_owner
        };
        if let Some(owner_id) = owner_id {
            let mut owner_shard = self
                .shard(owner_id)
                .write()
                .map_err(|_| MemoryError::BusyReferences)?;
            if let Some(owner) = owner_shard.get_mut(&owner_id) {
                owner.authority = Authority::Gpu;
            }
        }
        Ok(())
    }

    /// Called only after the queue fence wait has completed outside the
    /// registry. Serials from other queues are never compared or cleared.
    pub fn complete_fence(&self, queue: QueueId, observed: FenceSerial) -> usize {
        let mut completed: usize = 0;
        for shard in &self.shards {
            let mut shard = shard.write().expect("registry shard poisoned");
            for record in shard.values_mut() {
                let before = record.fences.len();
                record
                    .fences
                    .retain(|fence| fence.queue != queue || fence.serial > observed);
                completed = completed.saturating_add(before.saturating_sub(record.fences.len()));
                record.maybe_reclaimable();
            }
        }
        completed
    }

    /// Marks one explicitly identified resource cold without running a global
    /// temperature pass over unrelated live assets. This is used by bounded
    /// scratch-resource reclamation probes.
    pub fn mark_cold(&self, handle: ResourceHandle) -> Result<(), MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        record.temperature = Temperature::Cold;
        record.maybe_reclaimable();
        Ok(())
    }

    /// Temperature pass. Hot recency and authority remain independent axes.
    pub fn observe_frame(&self, frame: FrameId, pressure: &PressureController) {
        let idle = pressure.idle_frames();
        for shard in &self.shards {
            let mut shard = shard.write().expect("registry shard poisoned");
            for record in shard.values_mut() {
                let age = record
                    .last_access
                    .map(|last| frame.get().saturating_sub(last.get()))
                    .unwrap_or(u64::MAX);
                record.temperature = if age <= 2 {
                    Temperature::Hot
                } else if age < idle {
                    Temperature::Warm
                } else {
                    Temperature::Cold
                };
                record.idle_retained =
                    if record.temperature == Temperature::Cold && record.backing_owner.is_none() {
                        record.backing.map(|_| record.size).unwrap_or(0)
                    } else {
                        0
                    };
                record.maybe_reclaimable();
            }
        }
    }

    pub fn reclaim_candidates(
        &self,
        _pressure: &PressureController,
        max: usize,
    ) -> Vec<ResourceHandle> {
        let mut candidates = Vec::new();
        for shard in &self.shards {
            let shard = shard.read().expect("registry shard poisoned");
            for record in shard.values() {
                if candidates.len() >= max {
                    return candidates;
                }
                if record.lifetime.reclaimable
                    && record.temperature == Temperature::Cold
                    && record.backing_owner.is_none()
                    && !record.has_dependencies()
                    && record.backing_state == BackingState::Backed
                {
                    candidates.push(record.handle);
                }
            }
        }
        candidates
    }

    /// Phase 1 of the bounded reclamation sequence: claim candidates while
    /// shard locks are held, then release them before any fence wait.
    pub fn claim_reclaim(&self, pressure: &PressureController, max: usize) -> Vec<ReclaimClaim> {
        self.reclaim_candidates(pressure, max)
            .into_iter()
            .map(|handle| ReclaimClaim { handle })
            .collect()
    }

    /// Final phase after the caller has completed any queue fence wait outside
    /// registry locks. Generation and reclaimability are revalidated here; a
    /// stale claim fails closed instead of releasing reused backing.
    pub fn finalize_reclaim(&self, claim: ReclaimClaim) -> Result<Bytes, MemoryError> {
        self.reclaim(claim.handle)
    }

    /// Releases backing and bumps generation. A stale handle cannot reclaim a
    /// reused allocation. No fence wait happens here.
    pub fn reclaim(&self, handle: ResourceHandle) -> Result<Bytes, MemoryError> {
        let mut shard = self
            .shard(handle.id)
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let record = shard
            .get_mut(&handle.id)
            .ok_or(MemoryError::UnknownResource(handle.id))?;
        Self::validate(handle, record)?;
        if !record.lifetime.reclaimable
            || record.temperature != Temperature::Cold
            || record.backing_owner.is_some()
        {
            return Err(MemoryError::NotReclaimable);
        }
        if record.has_dependencies() {
            return Err(MemoryError::BusyReferences);
        }
        let (backing_id, backing_generation) = record.backing.ok_or(MemoryError::NotBacked)?;
        let mirror = record.cpu_mirror.take();
        let mut backing = self
            .backing
            .write()
            .map_err(|_| MemoryError::BusyReferences)?;
        let mirror_reclaimed = if let Some((id, generation)) = mirror {
            backing.release(id, generation)?
        } else {
            0
        };
        let reclaimed = backing
            .release(backing_id, backing_generation)?
            .saturating_add(mirror_reclaimed);
        drop(backing);
        record.backing_state = BackingState::Retiring;
        record.backing = None;
        record.backing_state = BackingState::Unbacked;
        record.initialized_mips = 0;
        record.backing_offset = 0;
        record.view_refs = 0;
        record.handle.generation = record.handle.generation.next();
        record.reclaimed = true;
        record.lifetime = Lifetime::NONE;
        record.authority = Authority::Coherent;
        record.touched = 0;
        record.authoritative = 0;
        record.duplicate = 0;
        record.cpu_mirror = None;
        record.mirror_claiming = false;
        record.uploads = 0;
        record.readbacks = 0;
        record.idle_retained = 0;
        let _ = record.dirty.take();
        Ok(reclaimed)
    }

    /// Final stage of the bounded reclamation path. It acquires only the
    /// backing lock and never touches a registry shard or waits on a fence.
    pub fn reclaim_empty_heaps(&self) -> Bytes {
        self.backing
            .write()
            .expect("allocator poisoned")
            .reclaim_empty_heaps()
    }

    /// Builds the non-overlapping ledger. `os_committed` must come from a real
    /// process measurement; pass 0 when unavailable.
    pub fn ledger(&self, os_committed: Bytes) -> MemoryLedger {
        let mut ledger = MemoryLedger::default();
        let mut seen_backings: HashSet<(BackingId, Generation)> = HashSet::new();
        for shard in &self.shards {
            let shard = shard.read().expect("registry shard poisoned");
            for record in shard.values() {
                ledger.duplicate = ledger.duplicate.saturating_add(record.duplicate);
                if record.backing_owner.is_some() {
                    // Coherent views are not additional bytes.
                    continue;
                }
                let fresh_backing = record
                    .backing
                    .filter(|_| record.backing_state == BackingState::Backed)
                    .is_some_and(|backing| seen_backings.insert(backing));
                if fresh_backing {
                    ledger.occupied = ledger.occupied.saturating_add(record.size);
                }
                ledger.touched = ledger.touched.saturating_add(record.touched);
                ledger.authoritative = ledger.authoritative.saturating_add(record.authoritative);
                ledger.idle_retained = ledger.idle_retained.saturating_add(record.idle_retained);
                if record.lifetime.reclaimable && !record.has_dependencies() {
                    ledger.safely_reclaimable =
                        ledger.safely_reclaimable.saturating_add(record.size);
                }
            }
        }
        let stats = self.backing.read().expect("allocator poisoned").stats();
        ledger.reserved = stats.reserved;
        ledger.committed = stats.committed;
        ledger.committed_occupied = stats.committed_occupied;
        ledger.heap_capacity = stats.heap_capacity;
        ledger.committed_slack = stats.committed_slack;
        ledger.reclaimed = stats.reclaimed;
        ledger.reusable_blocks = stats.reusable_blocks;
        ledger.reused_blocks = stats.reused_blocks;
        ledger.empty_heaps = stats.empty_heaps;
        ledger.overlap_guard = ledger.duplicate;
        ledger.reconcile(os_committed);
        ledger
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, mpsc},
        time::Duration,
    };

    use super::*;

    fn declare(registry: &UnifiedRegistry, id: u64, size: u64) -> ResourceHandle {
        registry
            .declare_with_id(
                ResourceId::new(id),
                Range64::new(0, size),
                ResourceClass::Buffer,
            )
            .unwrap()
    }

    #[test]
    fn live_count_tracks_registry_ownership() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        assert_eq!(registry.live_count().unwrap(), 0);
        let handle = declare(&registry, 74, 512);
        assert_eq!(registry.live_count().unwrap(), 1);
        registry.withdraw_declared(handle).unwrap();
        assert_eq!(registry.live_count().unwrap(), 0);
    }

    #[test]
    fn a_fresh_unbacked_declaration_can_be_withdrawn() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let handle = declare(&registry, 73, 512);
        registry.withdraw_declared(handle).unwrap();
        assert!(matches!(
            registry.record(handle),
            Err(MemoryError::UnknownResource(_))
        ));
        assert!(
            registry
                .declare_with_id(
                    ResourceId::new(73),
                    Range64::new(0, 512),
                    ResourceClass::Buffer,
                )
                .is_ok()
        );
    }

    #[test]
    fn a_reclaimed_record_can_be_redeclared_only_as_a_new_generation() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let first = declare(&registry, 71, 512);
        registry.materialise(first, FrameId::new(1)).unwrap();
        registry.mark_cold(first).unwrap();
        registry.reclaim(first).unwrap();
        let second = registry
            .redeclare_reclaimed_with_id(
                ResourceId::new(71),
                Range64::new(0, 512),
                ResourceClass::Buffer,
            )
            .unwrap();
        assert_eq!(second.id, first.id);
        assert!(second.generation > first.generation);
        assert!(registry.record(second).unwrap().backing.is_none());
        assert!(matches!(
            registry.redeclare_reclaimed_with_id(
                ResourceId::new(71),
                Range64::new(0, 512),
                ResourceClass::Buffer,
            ),
            Err(MemoryError::BusyReferences)
        ));
        registry.materialise(second, FrameId::new(2)).unwrap();
        assert!(matches!(
            registry.reclaim(first),
            Err(MemoryError::StaleHandle { .. })
        ));
    }

    #[test]
    fn a_fresh_record_is_not_treated_as_reclaimed_reuse() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let _ = declare(&registry, 72, 512);
        assert!(matches!(
            registry.redeclare_reclaimed_with_id(
                ResourceId::new(72),
                Range64::new(0, 512),
                ResourceClass::Buffer,
            ),
            Err(MemoryError::BusyReferences)
        ));
    }

    #[test]
    fn readonly_diagnostics_do_not_mutate_the_registry() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let h = declare(&registry, 11, 256);
        let before = registry.ledger(0);
        let record = registry.record(h).expect("record snapshot");
        assert_eq!(record.backing, None);
        let committed = registry
            .with_backing(|backing| backing.stats().committed)
            .expect("backing snapshot");
        assert_eq!(committed, 0);
        let after = registry.ledger(0);
        assert_eq!(before, after);
    }

    #[test]
    fn backing_is_committed_only_on_demand() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let h = declare(&registry, 1, 256);
        assert_eq!(registry.ledger(0).committed, 0);
        registry.materialise(h, FrameId::new(1)).unwrap();
        assert_eq!(registry.ledger(0).committed, 256);
    }

    #[test]
    fn concurrent_first_access_coalesces_to_one_backing() {
        let registry = Arc::new(UnifiedRegistry::new(4, SyntheticBacking::default()));
        let h = declare(&registry, 9, 4096);
        let (tx, rx) = mpsc::channel();
        let mut threads = Vec::new();
        for _ in 0..8 {
            let registry = Arc::clone(&registry);
            let tx = tx.clone();
            threads.push(std::thread::spawn(move || {
                tx.send(registry.materialise(h, FrameId::new(1)).unwrap())
                    .unwrap();
            }));
        }
        drop(tx);
        for thread in threads {
            thread.join().unwrap();
        }
        let ids: Vec<BackingId> = rx.into_iter().collect();
        assert_eq!(ids.len(), 8);
        assert!(ids.iter().all(|id| *id == ids[0]));
        assert_eq!(registry.ledger(0).committed, 4096);
    }

    #[test]
    fn dirty_ranges_are_merged_and_relative() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let h = declare(&registry, 3, 256);
        registry.mark_dirty(h, Range64::new(0, 64)).unwrap();
        registry.mark_dirty(h, Range64::new(64, 64)).unwrap();
        assert_eq!(registry.take_dirty(h).unwrap(), vec![Range64::new(0, 128)]);
        assert!(matches!(
            registry.mark_dirty(h, Range64::new(200, 100)),
            Err(MemoryError::OutOfRange)
        ));
    }

    #[test]
    fn queue_specific_fence_completion_then_reclaim_invalidates_old_handle() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let h = declare(&registry, 4, 512);
        let graphics = Fence::new(QueueId::GRAPHICS, FenceSerial::new(7));
        let copy = Fence::new(QueueId::COPY, FenceSerial::new(3));
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry.submit_gpu_write(h, graphics).unwrap();
        registry.submit_gpu_write(h, copy).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        assert!(
            registry
                .reclaim_candidates(&PressureController::default(), 8)
                .is_empty()
        );
        assert_eq!(
            registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(7)),
            1
        );
        assert!(
            registry
                .reclaim_candidates(&PressureController::default(), 8)
                .is_empty()
        );
        assert_eq!(
            registry.complete_fence(QueueId::COPY, FenceSerial::new(3)),
            1
        );
        let candidates = registry.reclaim_candidates(&PressureController::default(), 8);
        assert_eq!(candidates, vec![h]);
        assert_eq!(registry.reclaim(h).unwrap(), 512);
        assert!(matches!(
            registry.reclaim(h),
            Err(MemoryError::StaleHandle { .. })
        ));
    }

    #[test]
    fn referenced_and_in_flight_can_overlap_then_clear() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let h = declare(&registry, 6, 64);
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry.bind_descriptor(h).unwrap();
        registry
            .submit_gpu_write(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(2)))
            .unwrap();
        let shard = registry.shard(h.id).read().unwrap();
        let lifetime = shard.get(&h.id).unwrap().lifetime;
        assert!(lifetime.referenced && lifetime.in_flight && !lifetime.reclaimable);
        drop(shard);
        registry.unbind_descriptor(h).unwrap();
        let shard = registry.shard(h.id).read().unwrap();
        let lifetime = shard.get(&h.id).unwrap().lifetime;
        assert!(!lifetime.referenced && lifetime.in_flight);
        drop(shard);
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(2));
    }

    #[test]
    fn coherent_view_does_not_duplicate_backing_bytes() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let owner = declare(&registry, 10, 1024);
        let view = declare(&registry, 11, 256);
        registry.materialise(owner, FrameId::new(1)).unwrap();
        registry
            .publish_view(view, owner, 512, FrameId::new(1))
            .unwrap();
        let ledger = registry.ledger(1024);
        assert_eq!(ledger.committed, 1024);
        assert_eq!(ledger.occupied, 1024);
        assert_eq!(ledger.duplicate, 0);
        assert!(
            registry
                .reclaim_candidates(&PressureController::default(), 8)
                .is_empty()
        );
        registry.withdraw_view(view).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        assert_eq!(
            registry.reclaim_candidates(&PressureController::default(), 8),
            vec![owner]
        );
    }

    #[test]
    fn ledger_keeps_duplicate_and_reclaimable_separate() {
        let registry = UnifiedRegistry::new(1, SyntheticBacking::default());
        let h = declare(&registry, 5, 1024);
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry.note_duplicate(h, 1024).unwrap();
        let ledger = registry.ledger(2048);
        assert_eq!(ledger.committed, 1024);
        assert_eq!(ledger.duplicate, 1024);
        assert_eq!(ledger.safely_reclaimable, 0);
        assert_eq!(ledger.unattributed, 1024);
        assert_eq!(ledger.largest_single_column(), 1024);
    }

    #[test]
    fn cpu_mirror_is_materialised_only_after_gpu_authority_and_real_cpu_read() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let h = declare(&registry, 20, 1024);
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry.mark_dirty(h, Range64::new(0, 256)).unwrap();
        assert!(matches!(
            registry.submit_gpu_write(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1))),
            Err(MemoryError::DirtyPending)
        ));
        assert_eq!(
            registry.take_dirty_for_upload(h).unwrap(),
            vec![Range64::new(0, 256)]
        );
        registry.complete_upload(h, FrameId::new(2)).unwrap();
        registry
            .submit_gpu_write(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1)))
            .unwrap();
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(1));
        assert_eq!(registry.ledger(2048).duplicate, 0);

        registry
            .cpu_read(h, FrameId::new(3), Range64::new(0, 128))
            .unwrap();
        let ledger = registry.ledger(2048);
        assert_eq!(ledger.committed, 2048);
        assert_eq!(ledger.duplicate, 1024);
        assert_eq!(ledger.unattributed, 0);
        assert_eq!(registry.release_cpu_mirror(h).unwrap(), 1024);
        assert_eq!(registry.ledger(1024).committed, 1024);
        assert_eq!(registry.ledger(1024).duplicate, 0);
    }

    #[test]
    fn concurrent_cpu_reads_create_one_mirror() {
        let registry = Arc::new(UnifiedRegistry::new(4, SyntheticBacking::default()));
        let h = declare(&registry, 30, 2048);
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry
            .submit_gpu_write(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1)))
            .unwrap();
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(1));

        let mut threads = Vec::new();
        for _ in 0..8 {
            let registry = Arc::clone(&registry);
            threads.push(std::thread::spawn(move || {
                let result = registry.cpu_read(h, FrameId::new(2), Range64::new(0, 64));
                assert!(result.is_ok() || matches!(result, Err(MemoryError::BusyReferences)));
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let ledger = registry.ledger(0);
        assert_eq!(ledger.committed, 4096);
        assert_eq!(ledger.duplicate, 2048);
        assert_eq!(registry.release_cpu_mirror(h).unwrap(), 2048);
        let ledger = registry.ledger(0);
        assert_eq!(ledger.committed, 2048);
        assert_eq!(ledger.duplicate, 0);
    }

    #[test]
    fn identical_committed_backings_are_shared_only_after_proof() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let canonical = declare(&registry, 50, 1024);
        let duplicate = declare(&registry, 51, 1024);
        registry.materialise(canonical, FrameId::new(1)).unwrap();
        registry.materialise(duplicate, FrameId::new(1)).unwrap();
        assert_eq!(registry.ledger(0).committed, 2048);

        assert_eq!(
            registry
                .share_identical_backing(duplicate, canonical, FrameId::new(2))
                .unwrap(),
            1024
        );
        let ledger = registry.ledger(0);
        assert_eq!(ledger.committed, 1024);
        assert_eq!(ledger.occupied, 1024);
        assert_eq!(ledger.duplicate, 0);

        let shard = registry.shard(duplicate.id).read().unwrap();
        assert_eq!(
            shard.get(&duplicate.id).unwrap().backing_owner,
            Some(canonical.id)
        );
        drop(shard);
        assert!(
            registry
                .reclaim_candidates(&PressureController::default(), 8)
                .is_empty()
        );

        registry.withdraw_view(duplicate).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        assert_eq!(
            registry.reclaim_candidates(&PressureController::default(), 8),
            vec![canonical]
        );
    }

    #[test]
    fn different_backing_contents_fail_closed() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let canonical = declare(&registry, 52, 4);
        let duplicate = declare(&registry, 53, 4);
        registry.materialise(canonical, FrameId::new(1)).unwrap();
        let duplicate_backing = registry.materialise(duplicate, FrameId::new(1)).unwrap();
        let generation = registry
            .shard(duplicate.id)
            .read()
            .unwrap()
            .get(&duplicate.id)
            .unwrap()
            .backing
            .unwrap()
            .1;
        registry
            .backing
            .write()
            .unwrap()
            .write_committed(duplicate_backing, generation, 0, &[1, 2, 3, 4])
            .unwrap();
        assert!(matches!(
            registry.share_identical_backing(duplicate, canonical, FrameId::new(2)),
            Err(MemoryError::ContentMismatch)
        ));
        let ledger = registry.ledger(0);
        assert_eq!(ledger.committed, 8);
        assert_eq!(ledger.occupied, 8);
    }

    #[test]
    fn gpu_authority_and_dirty_sources_are_not_shared() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let canonical = declare(&registry, 54, 64);
        let gpu_source = declare(&registry, 55, 64);
        let dirty_source = declare(&registry, 56, 64);
        registry.materialise(canonical, FrameId::new(1)).unwrap();
        registry.materialise(gpu_source, FrameId::new(1)).unwrap();
        registry.materialise(dirty_source, FrameId::new(1)).unwrap();
        registry
            .submit_gpu_write(
                gpu_source,
                Fence::new(QueueId::GRAPHICS, FenceSerial::new(1)),
            )
            .unwrap();
        registry
            .mark_dirty(dirty_source, Range64::new(0, 8))
            .unwrap();
        assert!(matches!(
            registry.share_identical_backing(gpu_source, canonical, FrameId::new(2)),
            Err(MemoryError::ContentMismatch)
        ));
        assert!(matches!(
            registry.share_identical_backing(dirty_source, canonical, FrameId::new(2)),
            Err(MemoryError::DirtyPending)
        ));
        assert_eq!(registry.ledger(0).committed, 192);
    }

    #[test]
    fn alias_propagates_gpu_authority_and_stale_owner_cannot_publish_view() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let owner = declare(&registry, 21, 1024);
        let view = declare(&registry, 22, 256);
        registry.materialise(owner, FrameId::new(1)).unwrap();
        registry
            .publish_view(view, owner, 512, FrameId::new(1))
            .unwrap();
        registry
            .submit_gpu_write(view, Fence::new(QueueId::COPY, FenceSerial::new(4)))
            .unwrap();
        let owner_authority = {
            let shard = registry.shard(owner.id).read().unwrap();
            shard.get(&owner.id).unwrap().authority
        };
        assert_eq!(owner_authority, Authority::Gpu);
        registry.complete_fence(QueueId::COPY, FenceSerial::new(4));
        registry.withdraw_view(view).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        assert_eq!(registry.reclaim(owner).unwrap(), 1024);
        assert!(matches!(
            registry.publish_view(view, owner, 0, FrameId::new(2)),
            Err(MemoryError::StaleHandle { .. })
        ));
    }

    #[test]
    fn concurrent_fence_completion_and_reclaim_stress() {
        let registry = Arc::new(UnifiedRegistry::new(4, SyntheticBacking::default()));
        let mut threads = Vec::new();
        for worker in 0..6u64 {
            let registry = Arc::clone(&registry);
            threads.push(std::thread::spawn(move || {
                let queue = QueueId::new(100 + worker);
                for iteration in 0..80u64 {
                    let id = 1000 + worker * 100 + iteration;
                    let handle = declare(&registry, id, 512);
                    registry.materialise(handle, FrameId::new(1)).unwrap();
                    let serial = FenceSerial::new(iteration + 1);
                    registry
                        .submit_gpu_write(handle, Fence::new(queue, serial))
                        .unwrap();
                    registry.observe_frame(FrameId::new(1000), &PressureController::default());
                    assert!(
                        !registry
                            .reclaim_candidates(&PressureController::default(), 1024)
                            .contains(&handle)
                    );
                    registry.complete_fence(queue, serial);
                    assert!(
                        registry
                            .reclaim_candidates(&PressureController::default(), 1024)
                            .contains(&handle)
                    );
                    assert_eq!(registry.reclaim(handle).unwrap(), 512);
                    assert!(matches!(
                        registry.reclaim(handle),
                        Err(MemoryError::StaleHandle { .. })
                    ));
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let ledger = registry.ledger(0);
        assert_eq!(ledger.committed, 0);
        assert_eq!(ledger.duplicate, 0);
    }

    #[test]
    fn reclaim_claim_releases_lock_before_external_wait() {
        let registry = Arc::new(UnifiedRegistry::new(2, SyntheticBacking::default()));
        let h = declare(&registry, 40, 512);
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        let claims = registry.claim_reclaim(&PressureController::default(), 8);
        assert_eq!(claims.len(), 1);

        let (tx, rx) = mpsc::channel();
        let concurrent = Arc::clone(&registry);
        std::thread::spawn(move || {
            concurrent
                .touch(h, FrameId::new(201), Authority::Gpu)
                .unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
        assert!(matches!(
            registry.finalize_reclaim(claims[0]),
            Err(MemoryError::NotReclaimable)
        ));
    }

    #[test]
    fn stale_reclaim_claim_fails_closed_and_can_be_retried() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let h = declare(&registry, 41, 256);
        registry.materialise(h, FrameId::new(1)).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        let claim = registry.claim_reclaim(&PressureController::default(), 8)[0];
        assert_eq!(registry.finalize_reclaim(claim).unwrap(), 256);
        assert!(matches!(
            registry.finalize_reclaim(claim),
            Err(MemoryError::StaleHandle { .. })
        ));
        assert!(
            registry
                .claim_reclaim(&PressureController::default(), 8)
                .is_empty()
        );
    }
    #[test]
    fn texture_mips_publish_only_after_completion_and_reset_on_reclaim() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let shape = victory_reborn_core::resource::Texture2d {
            width: 4,
            height: 4,
            mip_levels: 3,
            format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
        };
        let owner = registry
            .declare_texture_with_id(ResourceId::new(920), shape)
            .unwrap();
        let view = registry
            .declare_texture_with_id(ResourceId::new(921), shape)
            .unwrap();
        assert_eq!(registry.ledger(0).committed, 0);
        assert_eq!(
            registry.complete_texture_mip(owner, 2, FrameId::FIRST),
            Err(MemoryError::NotBacked)
        );
        registry.materialise(owner, FrameId::FIRST).unwrap();
        registry
            .submit_gpu_write(owner, Fence::new(QueueId::COPY, FenceSerial::new(7)))
            .unwrap();
        assert_eq!(
            registry.complete_texture_mip(owner, 2, FrameId::FIRST),
            Err(MemoryError::BusyReferences)
        );
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(100));
        assert_eq!(registry.texture_mips(owner).unwrap(), 0);
        registry.complete_fence(QueueId::COPY, FenceSerial::new(7));
        registry
            .complete_texture_mip(owner, 2, FrameId::FIRST)
            .unwrap();
        registry
            .publish_view(view, owner, 0, FrameId::FIRST)
            .unwrap();
        assert_eq!(registry.texture_mips(view).unwrap(), 4);
        registry
            .complete_texture_mip(owner, 1, FrameId::FIRST)
            .unwrap();
        assert_eq!(registry.texture_mips(view).unwrap(), 6);
        registry.withdraw_view(view).unwrap();
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        let claim = registry.claim_reclaim(&PressureController::default(), 2)[0];
        registry.finalize_reclaim(claim).unwrap();
        let new = ResourceHandle {
            generation: owner.generation.next(),
            ..owner
        };
        registry.materialise(new, FrameId::new(201)).unwrap();
        assert_eq!(registry.texture_mips(new).unwrap(), 0);
        assert!(registry.texture_mips(owner).is_err());
    }

    #[test]
    fn texture_views_require_identical_shapes_and_zero_offsets() {
        for shards in [1, 8] {
            let registry = UnifiedRegistry::new(shards, SyntheticBacking::default());
            let a = victory_reborn_core::resource::Texture2d {
                width: 8,
                height: 4,
                mip_levels: 1,
                format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
            };
            let b = victory_reborn_core::resource::Texture2d {
                width: 4,
                height: 8,
                mip_levels: 1,
                format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
            };
            let owner = registry
                .declare_texture_with_id(ResourceId::new(930), a)
                .unwrap();
            let wrong = registry
                .declare_texture_with_id(ResourceId::new(931), b)
                .unwrap();
            let buffer = declare(&registry, 932, a.logical_bytes().unwrap());
            registry.materialise(owner, FrameId::FIRST).unwrap();
            assert_eq!(
                registry.publish_view(wrong, owner, 0, FrameId::FIRST),
                Err(MemoryError::OutOfRange)
            );
            assert_eq!(
                registry.publish_view(buffer, owner, 0, FrameId::FIRST),
                Err(MemoryError::OutOfRange)
            );
            assert_eq!(registry.record(owner).unwrap().view_refs, 0);
            registry.materialise(wrong, FrameId::FIRST).unwrap();
            assert_eq!(
                registry.share_identical_backing(wrong, owner, FrameId::FIRST),
                Err(MemoryError::ContentMismatch)
            );
        }
    }

    #[test]
    fn concurrent_texture_first_access_retains_the_declared_shape() {
        let registry = Arc::new(UnifiedRegistry::new(2, SyntheticBacking::default()));
        let shape = victory_reborn_core::resource::Texture2d {
            width: 128,
            height: 128,
            mip_levels: 8,
            format: victory_reborn_core::resource::TextureFormat::Rgba8Unorm,
        };
        let handle = registry
            .declare_texture_with_id(ResourceId::new(940), shape)
            .unwrap();
        std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for _ in 0..8 {
                let registry = &registry;
                threads.push(
                    scope.spawn(move || registry.materialise(handle, FrameId::FIRST).unwrap()),
                );
            }
            let ids: Vec<_> = threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect();
            assert!(ids.iter().all(|id| *id == ids[0]));
        });
        assert_eq!(registry.record(handle).unwrap().texture, Some(shape));
        assert_eq!(registry.ledger(0).committed, shape.logical_bytes().unwrap());
    }

    #[test]
    fn in_flight_shared_vertex_views_cannot_be_withdrawn() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let owner = declare(&registry, 910, 4096);
        let view = declare(&registry, 911, 4096);
        registry.materialise(owner, FrameId::new(1)).unwrap();
        registry
            .publish_view(view, owner, 0, FrameId::new(1))
            .unwrap();
        registry
            .submit_gpu_read(view, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1)))
            .unwrap();
        assert_eq!(
            registry.withdraw_view(view),
            Err(MemoryError::BusyReferences)
        );
        assert_eq!(registry.record(owner).unwrap().view_refs, 1);
        registry.complete_fence(QueueId::COPY, FenceSerial::new(1));
        assert_eq!(
            registry.withdraw_view(view),
            Err(MemoryError::BusyReferences)
        );
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(1));
        registry.withdraw_view(view).unwrap();
        assert_eq!(registry.record(owner).unwrap().view_refs, 0);
    }

    #[test]
    fn repeated_large_content_dedup_and_reclaim_do_not_retain_backing() {
        const BYTES: u64 = 2 << 20;
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let mut owner = declare(&registry, 912, BYTES);
        let duplicate = declare(&registry, 913, BYTES);
        for cycle in 0..24u64 {
            let frame = FrameId::new(cycle * 256 + 1);
            registry.materialise(owner, frame).unwrap();
            registry.materialise(duplicate, frame).unwrap();
            let payload = vec![cycle as u8; BYTES as usize];
            for handle in [owner, duplicate] {
                let (backing, generation) = registry.record(handle).unwrap().backing.unwrap();
                registry
                    .backing
                    .write()
                    .unwrap()
                    .write_committed(backing, generation, 0, &payload)
                    .unwrap();
            }
            assert_eq!(registry.ledger(0).committed, BYTES * 2);
            assert_eq!(
                registry
                    .share_identical_backing(duplicate, owner, frame)
                    .unwrap(),
                BYTES
            );
            assert_eq!(registry.ledger(0).committed, BYTES);
            registry.withdraw_view(duplicate).unwrap();
            registry.observe_frame(
                FrameId::new(frame.get() + 121),
                &PressureController::default(),
            );
            let claim = registry.claim_reclaim(&PressureController::default(), 2)[0];
            assert_eq!(registry.finalize_reclaim(claim).unwrap(), BYTES);
            assert!(registry.record(owner).is_err());
            owner.generation = owner.generation.next();
            assert_eq!(registry.ledger(0).committed, 0);
            assert_eq!(registry.with_backing(|p| p.stats().committed).unwrap(), 0);
        }
    }

    #[test]
    fn read_fences_preserve_authority_and_prevent_early_reclamation() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let h = declare(&registry, 901, 4096);
        assert_eq!(
            registry.submit_gpu_read(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1))),
            Err(MemoryError::NotBacked)
        );
        registry.materialise(h, FrameId::new(1)).unwrap();
        let authority = registry.record(h).unwrap().authority;
        registry
            .submit_gpu_read(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1)))
            .unwrap();
        assert_eq!(registry.record(h).unwrap().authority, authority);
        registry.observe_frame(FrameId::new(200), &PressureController::default());
        assert!(
            registry
                .claim_reclaim(&PressureController::default(), 8)
                .is_empty()
        );
        registry.complete_fence(QueueId::COPY, FenceSerial::new(100));
        assert_eq!(registry.record(h).unwrap().fences.len(), 1);
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(1));
        let claim = registry.claim_reclaim(&PressureController::default(), 8)[0];
        registry.finalize_reclaim(claim).unwrap();
        assert!(
            registry
                .submit_gpu_read(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(2)))
                .is_err()
        );
    }

    #[test]
    fn dirty_and_sentinel_reads_fail_without_recording_a_fence() {
        let registry = UnifiedRegistry::new(2, SyntheticBacking::default());
        let h = declare(&registry, 902, 4096);
        registry.materialise(h, FrameId::new(1)).unwrap();
        assert!(
            registry
                .submit_gpu_read(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(u64::MAX)))
                .is_err()
        );
        registry.mark_dirty(h, Range64::new(0, 32)).unwrap();
        assert_eq!(
            registry.submit_gpu_read(h, Fence::new(QueueId::GRAPHICS, FenceSerial::new(1))),
            Err(MemoryError::DirtyPending)
        );
        assert!(registry.record(h).unwrap().fences.is_empty());
    }

    #[test]
    fn transfer_claim_blocks_readers_views_and_reclaim_until_own_fence_and_release() {
        for shards in [1, 8] {
            let registry = UnifiedRegistry::new(shards, SyntheticBacking::default());
            let owner = declare(&registry, 700, 4096);
            let view = declare(&registry, 701, 4096);
            registry.claim_transfer(owner).unwrap();
            registry.materialise(owner, FrameId::FIRST).unwrap();
            assert_eq!(
                registry.claim_transfer(owner),
                Err(MemoryError::BusyReferences)
            );
            assert_eq!(
                registry.bind_command(owner),
                Err(MemoryError::BusyReferences)
            );
            assert_eq!(
                registry.bind_descriptor(owner),
                Err(MemoryError::BusyReferences)
            );
            assert_eq!(
                registry.publish_view(view, owner, 0, FrameId::FIRST),
                Err(MemoryError::BusyReferences)
            );
            let copy = Fence::new(QueueId::COPY, FenceSerial::new(7));
            registry.submit_gpu_write(owner, copy).unwrap();
            assert_eq!(
                registry.submit_gpu_read(owner, Fence::new(QueueId::GRAPHICS, FenceSerial::new(9))),
                Err(MemoryError::BusyReferences)
            );
            registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(100));
            assert_eq!(
                registry.release_transfer(owner),
                Err(MemoryError::BusyReferences)
            );
            registry.complete_fence(QueueId::COPY, copy.serial);
            registry.complete_upload(owner, FrameId::FIRST).unwrap();
            registry.observe_frame(FrameId::new(200), &PressureController::default());
            assert!(
                registry
                    .claim_reclaim(&PressureController::default(), 8)
                    .is_empty()
            );
            registry.release_transfer(owner).unwrap();
            registry
                .publish_view(view, owner, 0, FrameId::new(200))
                .unwrap();
            assert_eq!(
                registry.claim_transfer(owner),
                Err(MemoryError::BusyReferences)
            );
            assert_eq!(
                registry.claim_transfer(view),
                Err(MemoryError::BusyReferences)
            );
            registry.withdraw_view(view).unwrap();
            registry.claim_transfer(owner).unwrap();
            registry.release_transfer(owner).unwrap();
            assert_eq!(
                registry.release_transfer(owner),
                Err(MemoryError::BusyReferences)
            );
        }
    }

    #[test]
    fn concurrent_transfer_claim_and_draw_binding_cannot_both_succeed() {
        use std::sync::{Arc, Barrier};
        for _ in 0..32 {
            let registry = Arc::new(UnifiedRegistry::new(8, SyntheticBacking::default()));
            let handle = declare(&registry, 710, 4096);
            let barrier = Arc::new(Barrier::new(2));
            let workers: Vec<_> = [false, true]
                .into_iter()
                .map(|upload| {
                    let registry = Arc::clone(&registry);
                    let barrier = Arc::clone(&barrier);
                    std::thread::spawn(move || {
                        barrier.wait();
                        let accepted = if upload {
                            registry.claim_transfer(handle)
                        } else {
                            registry.bind_command(handle)
                        }
                        .is_ok();
                        barrier.wait();
                        if accepted {
                            if upload {
                                registry.release_transfer(handle).unwrap();
                            } else {
                                registry.unbind_command(handle).unwrap();
                            }
                        }
                        accepted
                    })
                })
                .collect();
            assert_eq!(
                workers
                    .into_iter()
                    .map(|w| usize::from(w.join().unwrap()))
                    .sum::<usize>(),
                1
            );
            assert!(!registry.record(handle).unwrap().transfer_claimed);
        }
    }

    #[test]
    fn committed_buffer_and_shared_view_require_verified_owner_content() {
        let registry = UnifiedRegistry::new(8, SyntheticBacking::default());
        let owner = declare(&registry, 720, 4096);
        let view = declare(&registry, 721, 4096);
        registry.materialise(owner, FrameId::FIRST).unwrap();
        assert_eq!(registry.verified_buffer_uploads(owner).unwrap(), 0);
        registry
            .publish_view(view, owner, 0, FrameId::FIRST)
            .unwrap();
        assert_eq!(registry.verified_buffer_uploads(view).unwrap(), 0);
        registry.complete_upload(owner, FrameId::FIRST).unwrap();
        assert_eq!(registry.verified_buffer_uploads(view).unwrap(), 1);
        registry.withdraw_view(view).unwrap();
        registry.claim_transfer(owner).unwrap();
        assert!(registry.verified_buffer_uploads(owner).is_err());
        assert_eq!(
            registry.cpu_read(owner, FrameId::FIRST, Range64::new(0, 4)),
            Err(MemoryError::BusyReferences)
        );
        registry.release_transfer(owner).unwrap();
    }

    #[test]
    fn reader_and_upload_readiness_fail_closed_during_transfer_claim() {
        for shards in [1, 8] {
            let registry = UnifiedRegistry::new(shards, SyntheticBacking::default());
            let owner = declare(&registry, 730, 4096);
            let view = declare(&registry, 731, 4096);
            registry.materialise(owner, FrameId::FIRST).unwrap();
            registry.complete_upload(owner, FrameId::FIRST).unwrap();
            registry
                .publish_view(view, owner, 0, FrameId::FIRST)
                .unwrap();
            assert_eq!(registry.reader_ready(owner), Ok(()));
            assert_eq!(registry.reader_ready(view), Ok(()));
            assert_eq!(registry.verified_buffer_uploads(view), Ok(1));
            // A live view pins its owner, so refinement must wait for the
            // application to withdraw the view rather than upload underneath it.
            assert_eq!(
                registry.claim_transfer(owner),
                Err(MemoryError::BusyReferences)
            );
            registry.withdraw_view(view).unwrap();
            registry.claim_transfer(owner).unwrap();
            assert_eq!(
                registry.reader_ready(owner),
                Err(MemoryError::BusyReferences)
            );
            assert_eq!(
                registry.verified_buffer_uploads(owner),
                Err(MemoryError::BusyReferences)
            );
            registry.release_transfer(owner).unwrap();
            assert_eq!(registry.reader_ready(owner), Ok(()));
        }
    }
}
