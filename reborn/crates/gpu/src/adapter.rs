//! Synthetic adapter boundary over the registry, residency, descriptors, and
//! wait plans. This is not a D3D12 device. It exists so a real device adapter
//! can later replace this module without moving ownership out of the registry.

use victory_reborn_core::{
    BackingId, Bytes, Fence, FenceSerial, FrameId, QueueId, Range64, ResourceClass, ResourceId,
    id::Generation,
};
use victory_reborn_memory::{
    MemoryError, MemoryLedger, PooledBacking, PressureController, ReclaimClaim, ResourceHandle,
    UnifiedRegistry,
};

use crate::{
    ResidencyBudget, ResidencyError, ResidencyStats, ResidencyTracker,
    descriptor::{DescriptorError, DescriptorTable},
    stream::{StreamClass, StreamDecision, StreamError, StreamPlanner, StreamPolicy, StreamStats},
    sync::SyncPlan,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdapterError {
    Memory(MemoryError),
    Residency(ResidencyError),
    Descriptor(DescriptorError),
    Stream(StreamError),
    LocalUsedUnavailable,
}

impl From<MemoryError> for AdapterError {
    fn from(error: MemoryError) -> Self {
        Self::Memory(error)
    }
}

impl From<ResidencyError> for AdapterError {
    fn from(error: ResidencyError) -> Self {
        Self::Residency(error)
    }
}

impl From<DescriptorError> for AdapterError {
    fn from(error: DescriptorError) -> Self {
        Self::Descriptor(error)
    }
}

impl From<StreamError> for AdapterError {
    fn from(error: StreamError) -> Self {
        Self::Stream(error)
    }
}

impl core::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Memory(error) => write!(f, "memory adapter error: {error}"),
            Self::Residency(error) => write!(f, "residency adapter error: {error:?}"),
            Self::Descriptor(error) => write!(f, "descriptor adapter error: {error}"),
            Self::Stream(error) => write!(f, "streaming adapter error: {error}"),
            Self::LocalUsedUnavailable => {
                write!(f, "authoritative local_used measurement was not supplied")
            }
        }
    }
}

impl std::error::Error for AdapterError {}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AdapterStats {
    pub ledger: MemoryLedger,
    pub residency: ResidencyStats,
    pub occupied_descriptors: usize,
    pub wait_plans: usize,
    pub stream: StreamStats,
    pub local_used: Option<Bytes>,
}

/// One synthetic device boundary. The registry remains the only owner of
/// resource identity, authority, dirty ranges, and fences. Residency bytes are
/// supplied by the caller and are never inferred from CPU commits.
pub struct SyntheticGpuAdapter {
    pub registry: UnifiedRegistry<PooledBacking>,
    pub residency: ResidencyTracker,
    pub descriptors: DescriptorTable,
    pub budget: ResidencyBudget,
    local_used: Option<Bytes>,
    wait_plans: usize,
    observed_frame: Option<FrameId>,
    pub planner: StreamPlanner,
}

impl SyntheticGpuAdapter {
    pub fn new(
        shards: usize,
        heap_limit: Option<Bytes>,
        descriptors: usize,
        budget: ResidencyBudget,
    ) -> Self {
        Self {
            registry: UnifiedRegistry::new(shards, PooledBacking::with_limit(heap_limit)),
            residency: ResidencyTracker::default(),
            descriptors: DescriptorTable::new(descriptors),
            budget,
            local_used: None,
            wait_plans: 0,
            observed_frame: None,
            planner: StreamPlanner::new(StreamPolicy::bounded_for_target())
                .expect("bounded streaming policy is valid"),
        }
    }

    /// Supplies the authoritative DXGI/GPU local-used value. Callers must not
    /// pass committed CPU bytes as a substitute.
    pub fn set_local_used(&mut self, bytes: Bytes) {
        self.local_used = Some(bytes);
    }

    pub fn local_used(&self) -> Option<Bytes> {
        self.local_used
    }

    pub fn declare(
        &self,
        id: ResourceId,
        size: Bytes,
        class: ResourceClass,
    ) -> Result<ResourceHandle, MemoryError> {
        self.registry
            .declare_with_id(id, Range64::new(0, size), class)
    }

    pub fn materialise(
        &self,
        handle: ResourceHandle,
        frame: FrameId,
    ) -> Result<BackingId, MemoryError> {
        self.registry.materialise(handle, frame)
    }

    pub fn make_resident(
        &mut self,
        handle: ResourceHandle,
        bytes: Bytes,
    ) -> Result<(), AdapterError> {
        let local_used = self.local_used.ok_or(AdapterError::LocalUsedUnavailable)?;
        self.residency
            .make_resident(handle.id, bytes, self.budget, local_used)?;
        Ok(())
    }

    pub fn publish_view(
        &self,
        view: ResourceHandle,
        owner: ResourceHandle,
        offset: Bytes,
        frame: FrameId,
    ) -> Result<BackingId, MemoryError> {
        self.registry.publish_view(view, owner, offset, frame)
    }

    /// Binds a generation-checked descriptor. If publication loses the slot
    /// race, the registry reference is released instead of leaving a dangling
    /// descriptor reference behind.
    pub fn bind_descriptor(
        &mut self,
        handle: ResourceHandle,
        index: usize,
    ) -> Result<Generation, AdapterError> {
        self.registry.bind_descriptor(handle)?;
        match self
            .descriptors
            .publish(index, handle.id, handle.generation)
        {
            Ok(generation) => Ok(generation),
            Err(error) => {
                let _ = self.registry.unbind_descriptor(handle);
                Err(error.into())
            }
        }
    }

    /// Clears a descriptor slot using the generation returned by
    /// `bind_descriptor()`. The resource generation and descriptor slot
    /// generation advance independently.
    pub fn unbind_descriptor(
        &mut self,
        handle: ResourceHandle,
        index: usize,
        descriptor_generation: Generation,
    ) -> Result<Generation, AdapterError> {
        let generation = self.descriptors.clear(index, descriptor_generation)?;
        self.registry.unbind_descriptor(handle)?;
        Ok(generation)
    }

    pub fn submit_gpu_write(
        &self,
        handle: ResourceHandle,
        fence: Fence,
    ) -> Result<(), MemoryError> {
        self.registry.submit_gpu_write(handle, fence)
    }

    pub fn complete_fence(&self, queue: QueueId, observed: FenceSerial) -> usize {
        self.registry.complete_fence(queue, observed)
    }

    /// Builds the required claim → release → wait → reacquire → validate
    /// sequence without performing any wait inside this adapter.
    pub fn plan_wait(
        &mut self,
        frame: FrameId,
        handle: ResourceHandle,
        needed: FenceSerial,
    ) -> SyncPlan {
        self.wait_plans = self.wait_plans.saturating_add(1);
        SyncPlan::for_wait(frame, handle.id, handle.generation, needed)
    }

    pub fn observe_frame(&mut self, frame: FrameId, pressure: &PressureController) {
        self.observed_frame = Some(frame);
        self.registry.observe_frame(frame, pressure);
    }

    pub fn claim_reclaim(&self, pressure: &PressureController, max: usize) -> Vec<ReclaimClaim> {
        self.registry.claim_reclaim(pressure, max)
    }

    /// Records an observed texture/geometry use. This is policy input only;
    /// backing is still committed exclusively by `materialise()`.
    pub fn observe_stream(
        &mut self,
        handle: ResourceHandle,
        bytes: Bytes,
        class: StreamClass,
        frame: FrameId,
    ) {
        self.observed_frame = Some(frame);
        self.planner.observe(handle, bytes, class, frame);
    }

    pub fn claim_stream(
        &mut self,
        id: victory_reborn_core::ResourceId,
    ) -> Result<(), AdapterError> {
        Ok(self.planner.claim(id)?)
    }

    pub fn release_stream(
        &mut self,
        id: victory_reborn_core::ResourceId,
    ) -> Result<(), AdapterError> {
        Ok(self.planner.release(id)?)
    }

    /// Produces bounded streaming decisions. `local_used` must already have
    /// been supplied from an authoritative source.
    pub fn plan_stream(&self, frame: FrameId) -> Result<Vec<StreamDecision>, AdapterError> {
        let local_used = self.local_used.ok_or(AdapterError::LocalUsedUnavailable)?;
        Ok(self.planner.plan(frame, self.budget, local_used)?)
    }

    /// Finalises a previously claimed resource and releases a matching
    /// residency claim if one existed. A missing residency claim is not an
    /// error because not every resource is streamed.
    pub fn finalize_reclaim(&mut self, claim: ReclaimClaim) -> Result<Bytes, AdapterError> {
        let reclaimed = self.registry.finalize_reclaim(claim)?;
        match self.residency.release(claim.handle.id) {
            Ok(_) | Err(ResidencyError::UnknownResource(_)) => {}
            Err(error) => return Err(error.into()),
        }
        Ok(reclaimed)
    }

    pub fn ledger(&self, os_committed: Bytes) -> MemoryLedger {
        self.registry.ledger(os_committed)
    }

    pub fn stats(&self, os_committed: Bytes) -> AdapterStats {
        AdapterStats {
            ledger: self.ledger(os_committed),
            residency: self.residency.stats(),
            occupied_descriptors: self.descriptors.occupied_slots(),
            wait_plans: self.wait_plans,
            stream: self
                .planner
                .stats(self.observed_frame.unwrap_or(FrameId::FIRST)),
            local_used: self.local_used,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamAction;
    use victory_reborn_core::FenceSerial;

    fn budget() -> ResidencyBudget {
        ResidencyBudget {
            dxgi_local_budget: 1024,
            fg_reserve: 64,
            upscale_reserve: 32,
            render_target_reserve: 128,
            transient_reserve: 64,
        }
    }

    fn pressure() -> PressureController {
        PressureController::default()
    }

    #[test]
    fn adapter_requires_authoritative_local_used() {
        let mut adapter = SyntheticGpuAdapter::new(2, Some(1024), 4, budget());
        let handle = adapter
            .declare(ResourceId::new(1), 64, ResourceClass::Buffer)
            .unwrap();
        adapter.materialise(handle, FrameId::new(1)).unwrap();
        assert_eq!(
            adapter.make_resident(handle, 64),
            Err(AdapterError::LocalUsedUnavailable)
        );
        adapter.set_local_used(256);
        assert_eq!(adapter.make_resident(handle, 64), Ok(()));
    }

    #[test]
    fn descriptor_binding_is_generation_checked_and_released() {
        let mut adapter = SyntheticGpuAdapter::new(2, Some(1024), 4, budget());
        let handle = adapter
            .declare(ResourceId::new(2), 64, ResourceClass::Buffer)
            .unwrap();
        adapter.materialise(handle, FrameId::new(1)).unwrap();
        let generation = adapter.bind_descriptor(handle, 0).unwrap();
        assert_eq!(generation, handle.generation.next());
        assert_eq!(adapter.stats(0).occupied_descriptors, 1);
        let other = adapter
            .declare(ResourceId::new(5), 64, ResourceClass::Buffer)
            .unwrap();
        adapter.materialise(other, FrameId::new(1)).unwrap();
        assert!(matches!(
            adapter.bind_descriptor(other, 0),
            Err(AdapterError::Descriptor(DescriptorError::StaleGeneration))
        ));
        assert_eq!(adapter.stats(0).occupied_descriptors, 1);
        assert_eq!(
            adapter.unbind_descriptor(handle, 0, generation).unwrap(),
            generation.next()
        );
        assert_eq!(adapter.stats(0).occupied_descriptors, 0);
    }

    #[test]
    fn wait_plan_is_built_without_performing_a_wait() {
        let mut adapter = SyntheticGpuAdapter::new(2, Some(1024), 4, budget());
        let handle = adapter
            .declare(ResourceId::new(3), 64, ResourceClass::Buffer)
            .unwrap();
        let plan = adapter.plan_wait(FrameId::new(7), handle, FenceSerial::new(9));
        assert!(plan.has_safe_lock_order());
        assert_eq!(adapter.stats(0).wait_plans, 1);
    }

    #[test]
    fn finalize_reclaim_releases_residency_and_backing() {
        let mut adapter = SyntheticGpuAdapter::new(2, Some(1024), 4, budget());
        let handle = adapter
            .declare(ResourceId::new(4), 128, ResourceClass::Buffer)
            .unwrap();
        adapter.materialise(handle, FrameId::new(1)).unwrap();
        adapter.set_local_used(256);
        adapter.make_resident(handle, 128).unwrap();
        adapter.observe_frame(FrameId::new(200), &pressure());
        let claims = adapter.claim_reclaim(&pressure(), 4);
        assert_eq!(claims.len(), 1);
        assert_eq!(adapter.finalize_reclaim(claims[0]).unwrap(), 128);
        let stats = adapter.stats(0);
        assert_eq!(stats.residency.resident_resources, 0);
        assert_eq!(stats.ledger.committed, 0);
    }

    #[test]
    fn stream_plan_requires_authoritative_local_used() {
        let mut adapter = SyntheticGpuAdapter::new(2, Some(1024), 4, budget());
        let handle = adapter
            .declare(ResourceId::new(6), 64, ResourceClass::Buffer)
            .unwrap();
        adapter.materialise(handle, FrameId::new(1)).unwrap();
        adapter.observe_stream(handle, 64, StreamClass::Texture, FrameId::new(10));
        assert_eq!(
            adapter.plan_stream(FrameId::new(11)),
            Err(AdapterError::LocalUsedUnavailable)
        );
        adapter.set_local_used(0);
        assert!(adapter.plan_stream(FrameId::new(11)).unwrap().is_empty());
    }

    #[test]
    fn stream_deload_candidate_still_requires_registry_dependency_check() {
        let mut adapter = SyntheticGpuAdapter::new(2, Some(1024), 4, budget());
        let handle = adapter
            .declare(ResourceId::new(7), 64, ResourceClass::Buffer)
            .unwrap();
        adapter.materialise(handle, FrameId::new(1)).unwrap();
        adapter.set_local_used(0);
        adapter.make_resident(handle, 64).unwrap();
        adapter.observe_stream(handle, 64, StreamClass::Geometry, FrameId::new(1));

        let decisions = adapter.plan_stream(FrameId::new(100)).unwrap();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].action, StreamAction::DeloadCandidate);

        adapter.claim_stream(handle.id).unwrap();
        assert!(adapter.plan_stream(FrameId::new(100)).unwrap().is_empty());
        adapter.release_stream(handle.id).unwrap();
        assert_eq!(adapter.plan_stream(FrameId::new(100)).unwrap().len(), 1);

        let generation = adapter.bind_descriptor(handle, 0).unwrap();
        adapter.observe_frame(FrameId::new(200), &pressure());
        assert!(adapter.claim_reclaim(&pressure(), 4).is_empty());
        adapter.unbind_descriptor(handle, 0, generation).unwrap();
        assert_eq!(adapter.claim_reclaim(&pressure(), 4).len(), 1);
    }
}
