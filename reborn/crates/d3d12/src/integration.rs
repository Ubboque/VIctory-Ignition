//! Registry-owned D3D12 resources with queue-scoped fence authority.
//!
//! The registry remains the sole authority for identity, authority, dirty
//! ranges, fences, and reclamation. This module submits real copy work against
//! one committed `D3dBackingProvider` resource, proves bytes with mapped
//! readback, completes only the producing queue's fence, and then exercises the
//! claim → external wait → finalize reclamation path.

use std::{
    mem::ManuallyDrop,
    ptr, slice,
    time::{Duration, Instant},
};

use victory_reborn_core::{
    Bytes, Fence, FenceSerial, FrameId, QueueId, Range64, ResourceClass, ResourceId,
};
use victory_reborn_memory::{PressureController, ReclaimClaim, UnifiedRegistry};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COPY, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE,
    D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATES, D3D12_RESOURCE_TRANSITION_BARRIER,
    ID3D12CommandAllocator, ID3D12CommandList, ID3D12Device, ID3D12GraphicsCommandList,
    ID3D12Resource,
};
use windows::core::Interface;

use crate::{
    D3dBackingProvider, DeviceError, QueueKind, RealCommandQueue, WaitResult, heap::buffer_desc,
};

/// Measured result of one registry-connected real GPU submission.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegistryGpuProbe {
    pub resource_bytes: Bytes,
    pub verified_bytes: Bytes,
    pub equality: bool,
    pub queue_type_ordinal: u32,
    pub queue_id_ordinal: u64,
    pub first_fence_value: u64,
    pub first_fence_observed: u64,
    pub second_fence_value: u64,
    pub second_fence_observed: u64,
    pub fences_before: usize,
    pub fences_after_submit: usize,
    pub fences_after_complete: usize,
    pub claim_count: usize,
    pub reclaimed_bytes: Bytes,
    pub stale_reclaim_rejected: bool,
    pub commit_wall_ms: f64,
    pub first_submit_wall_ms: f64,
    pub verify_submit_wall_ms: f64,
    pub reclaim_wall_ms: f64,
    pub total_wall_ms: f64,
}

impl RegistryGpuProbe {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "registry_gpu_resource_bytes={} class=measured source=registry-record",
                self.resource_bytes
            ),
            format!(
                "registry_gpu_verified_bytes={} class=measured source=mapped-readback-byte-comparison",
                self.verified_bytes
            ),
            format!(
                "registry_gpu_equality={} class=measured source=mapped-readback-byte-comparison",
                self.equality
            ),
            format!(
                "registry_gpu_queue_type_ordinal={} class=measured source=d3d12_command_queue_desc",
                self.queue_type_ordinal
            ),
            format!(
                "registry_gpu_queue_id_ordinal={} class=contract source=core-queue-id",
                self.queue_id_ordinal
            ),
            format!(
                "registry_gpu_fence_1_value={} observed={} class=measured source=queue-local-fence",
                self.first_fence_value, self.first_fence_observed
            ),
            format!(
                "registry_gpu_fence_2_value={} observed={} class=measured source=queue-local-fence",
                self.second_fence_value, self.second_fence_observed
            ),
            format!(
                "registry_gpu_fences_before={} after_submit={} after_complete={} class=measured source=registry-record",
                self.fences_before, self.fences_after_submit, self.fences_after_complete
            ),
            format!(
                "registry_gpu_reclaim_claims={} reclaimed_bytes={} class=measured source=claim-finalize",
                self.claim_count, self.reclaimed_bytes
            ),
            format!(
                "registry_gpu_stale_reclaim_rejected={} class=measured source=generation-revalidation",
                self.stale_reclaim_rejected
            ),
            format!(
                "registry_gpu_commit_wall_ms={:.3} class=measured source=std_instant",
                self.commit_wall_ms
            ),
            format!(
                "registry_gpu_first_submit_wall_ms={:.3} class=measured source=std_instant",
                self.first_submit_wall_ms
            ),
            format!(
                "registry_gpu_verify_submit_wall_ms={:.3} class=measured source=std_instant",
                self.verify_submit_wall_ms
            ),
            format!(
                "registry_gpu_reclaim_wall_ms={:.3} class=measured source=std_instant",
                self.reclaim_wall_ms
            ),
            format!(
                "registry_gpu_total_wall_ms={:.3} class=measured source=std_instant",
                self.total_wall_ms
            ),
            "registry_gpu_release_to_baseline_claimed=false class=contract".to_string(),
            "registry_gpu_gameplay_fps_claim=false class=contract".to_string(),
        ]
    }
}

fn create_committed_buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    bytes: Bytes,
    initial_state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, DeviceError> {
    let properties = D3D12_HEAP_PROPERTIES {
        Type: heap_type,
        ..Default::default()
    };
    let mut resource = None;
    unsafe {
        device.CreateCommittedResource(
            &properties,
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(bytes),
            initial_state,
            None,
            &mut resource,
        )
    }
    .map_err(|error| DeviceError::new("CreateCommittedResource(integration)", error))?;
    resource.ok_or_else(|| {
        DeviceError::new(
            "CreateCommittedResource(integration)",
            "resource handle was not returned",
        )
    })
}

fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: the barrier borrows a live resource for one command
                // list submission and never takes ownership of the handle.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn observed(wait: WaitResult) -> u64 {
    match wait {
        WaitResult::Ready { observed, .. } => observed,
        WaitResult::Timeout { observed, .. } => observed,
    }
}

fn pressure() -> PressureController {
    let mut controller = PressureController::default();
    let _ = controller.update(1, 1);
    controller
}

/// Commits one registry-owned D3D12 buffer, copies a deterministic payload into
/// it through a copy queue, verifies the bytes with a second copy to readback,
/// completes only the copy queue's fences, and reclaims the resource.
pub fn submit_registry_gpu_write(
    device: &ID3D12Device,
    registry: &UnifiedRegistry<D3dBackingProvider>,
    queue: &RealCommandQueue,
    resource_id: u64,
    payload: &[u8],
    frame: u64,
    timeout: Duration,
) -> Result<RegistryGpuProbe, DeviceError> {
    if queue.kind() != QueueKind::Copy {
        return Err(DeviceError::new(
            "submit_registry_gpu_write",
            "this integration checkpoint requires a copy queue",
        ));
    }
    if payload.is_empty() || payload.len() > u32::MAX as usize {
        return Err(DeviceError::new(
            "submit_registry_gpu_write",
            "payload must be non-empty and fit a u32 byte count",
        ));
    }

    let started = Instant::now();
    let bytes = u64::try_from(payload.len())
        .map_err(|_| DeviceError::new("submit_registry_gpu_write", "payload exceeds u64"))?;
    let handle = registry
        .declare_with_id(
            ResourceId::new(resource_id),
            Range64::new(0, bytes),
            ResourceClass::Buffer,
        )
        .map_err(|error| DeviceError::new("declare_with_id", error))?;
    registry
        .materialise(handle, FrameId::new(frame))
        .map_err(|error| DeviceError::new("materialise", error))?;
    let commit_ms = ms(started.elapsed());

    let backing = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record", error))?
        .backing
        .ok_or_else(|| DeviceError::new("record", "materialise did not produce a backing"))?;
    let target = registry
        .with_backing(|provider| provider.resource(backing.0, backing.1).cloned())
        .map_err(|error| DeviceError::new("with_backing(resource)", error))?
        .map_err(|error| DeviceError::new("provider.resource", error))?;

    let fences_before = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(before)", error))?
        .fences
        .len();

    let upload = create_committed_buffer(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        bytes,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    unsafe {
        let mut mapped = ptr::null_mut();
        upload
            .Map(0, None, Some(&mut mapped))
            .map_err(|error| DeviceError::new("ID3D12Resource::Map(upload)", error))?;
        ptr::copy_nonoverlapping(payload.as_ptr(), mapped.cast::<u8>(), payload.len());
        upload.Unmap(0, None);
    }

    let readback = create_committed_buffer(
        device,
        D3D12_HEAP_TYPE_READBACK,
        bytes,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )?;
    let allocator: ID3D12CommandAllocator =
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY) }
            .map_err(|error| DeviceError::new("CreateCommandAllocator(copy)", error))?;
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None) }
            .map_err(|error| DeviceError::new("CreateCommandList(copy)", error))?;
    let command_list: ID3D12CommandList = list
        .cast()
        .map_err(|error| DeviceError::new("cast copy command list", error))?;
    unsafe { list.Close() }
        .map_err(|error| DeviceError::new("CloseCommandList(initial)", error))?;

    let first_serial = 1u64;
    let second_serial = 2u64;
    let queue_id = QueueId::COPY;

    registry
        .submit_gpu_write(handle, Fence::new(queue_id, FenceSerial::new(first_serial)))
        .map_err(|error| DeviceError::new("submit_gpu_write(first)", error))?;

    let first_started = Instant::now();
    unsafe {
        allocator
            .Reset()
            .map_err(|error| DeviceError::new("ResetCommandAllocator(first)", error))?;
        list.Reset(&allocator, None)
            .map_err(|error| DeviceError::new("ResetCommandList(first)", error))?;
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
        list.CopyBufferRegion(&target, 0, &upload, 0, bytes);
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COMMON,
        )]);
        list.Close()
            .map_err(|error| DeviceError::new("CloseCommandList(first)", error))?;
    }
    unsafe {
        queue
            .queue()
            .ExecuteCommandLists(&[Some(command_list.clone())])
    };
    queue.signal(first_serial)?;
    let first_wait = queue.wait_for(first_serial, timeout)?;
    if !first_wait.is_ready() {
        return Err(DeviceError::new(
            "registry copy fence wait",
            "first copy queue fence did not complete",
        ));
    }
    let first_submit_ms = ms(first_started.elapsed());

    registry
        .submit_gpu_write(
            handle,
            Fence::new(queue_id, FenceSerial::new(second_serial)),
        )
        .map_err(|error| DeviceError::new("submit_gpu_write(second)", error))?;
    let fences_after_submit = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(after-submit)", error))?
        .fences
        .len();

    let verify_started = Instant::now();
    unsafe {
        allocator
            .Reset()
            .map_err(|error| DeviceError::new("ResetCommandAllocator(verify)", error))?;
        list.Reset(&allocator, None)
            .map_err(|error| DeviceError::new("ResetCommandList(verify)", error))?;
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.CopyBufferRegion(&readback, 0, &target, 0, bytes);
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COMMON,
        )]);
        list.Close()
            .map_err(|error| DeviceError::new("CloseCommandList(verify)", error))?;
    }
    unsafe { queue.queue().ExecuteCommandLists(&[Some(command_list)]) };
    queue.signal(second_serial)?;
    let second_wait = queue.wait_for(second_serial, timeout)?;
    if !second_wait.is_ready() {
        return Err(DeviceError::new(
            "registry readback fence wait",
            "second copy queue fence did not complete",
        ));
    }
    let verify_submit_ms = ms(verify_started.elapsed());

    let (equality, verified_bytes) = unsafe {
        let mut mapped = ptr::null_mut();
        readback
            .Map(0, None, Some(&mut mapped))
            .map_err(|error| DeviceError::new("ID3D12Resource::Map(readback)", error))?;
        let seen = slice::from_raw_parts(mapped.cast::<u8>(), payload.len());
        let equality = seen == payload;
        let verified_bytes = u64::try_from(seen.len()).unwrap_or(0);
        readback.Unmap(0, None);
        (equality, verified_bytes)
    };

    registry.complete_fence(queue_id, FenceSerial::new(second_serial));
    let fences_after_complete = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(after-complete)", error))?
        .fences
        .len();

    let reclaim_started = Instant::now();
    registry.observe_frame(FrameId::new(frame + 200), &pressure());
    let claims: Vec<ReclaimClaim> = registry.claim_reclaim(&pressure(), 1);
    let claim_count = claims.len();
    // This wait happens after claim_reclaim returned, so no registry shard lock
    // is held. Generation is revalidated inside finalize_reclaim.
    let reclaim_wait = queue.wait_for(second_serial, timeout)?;
    if !reclaim_wait.is_ready() {
        return Err(DeviceError::new(
            "registry reclaim external wait",
            "copy queue fence did not remain complete",
        ));
    }
    let mut reclaimed = 0u64;
    for claim in claims {
        reclaimed = reclaimed.saturating_add(
            registry
                .finalize_reclaim(claim)
                .map_err(|error| DeviceError::new("finalize_reclaim", error))?,
        );
    }
    let reclaim_ms = ms(reclaim_started.elapsed());
    let stale_rejected = registry.reclaim(handle).is_err();

    let queue_type_ordinal = match queue.kind() {
        QueueKind::Graphics => 0,
        QueueKind::Compute => 2,
        QueueKind::Copy => 3,
    };
    Ok(RegistryGpuProbe {
        resource_bytes: bytes,
        verified_bytes,
        equality,
        queue_type_ordinal,
        queue_id_ordinal: queue_id.0,
        first_fence_value: first_serial,
        first_fence_observed: observed(first_wait),
        second_fence_value: second_serial,
        second_fence_observed: observed(second_wait),
        fences_before,
        fences_after_submit,
        fences_after_complete,
        claim_count,
        reclaimed_bytes: reclaimed,
        stale_reclaim_rejected: stale_rejected,
        commit_wall_ms: commit_ms,
        first_submit_wall_ms: first_submit_ms,
        verify_submit_wall_ms: verify_submit_ms,
        reclaim_wall_ms: reclaim_ms,
        total_wall_ms: ms(started.elapsed()),
    })
}

/// Measured result of one registry-owned frame submitted through one queue-local
/// fence. This is the unit the runtime frame loop can settle head-of-flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegistryGpuFrame {
    pub resource_bytes: Bytes,
    pub verified_bytes: Bytes,
    pub equality: bool,
    pub queue_id_ordinal: u64,
    pub fence_value: u64,
    pub fence_observed: u64,
    pub fences_before: usize,
    pub fences_after_submit: usize,
    pub fences_after_complete: usize,
    pub claim_count: usize,
    pub reclaimed_bytes: Bytes,
    pub stale_reclaim_rejected: bool,
    pub gpu_wall_ms: f64,
    pub copy_back_wall_ms: f64,
    pub total_wall_ms: f64,
}

impl RegistryGpuFrame {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "registry_frame_resource_bytes={} class=measured source=registry-record",
                self.resource_bytes
            ),
            format!(
                "registry_frame_verified_bytes={} class=measured source=mapped-readback-byte-comparison",
                self.verified_bytes
            ),
            format!(
                "registry_frame_equality={} class=measured source=mapped-readback-byte-comparison",
                self.equality
            ),
            format!(
                "registry_frame_queue_id_ordinal={} class=contract source=core-queue-id",
                self.queue_id_ordinal
            ),
            format!(
                "registry_frame_fence_value={} observed={} class=measured source=queue-local-fence",
                self.fence_value, self.fence_observed
            ),
            format!(
                "registry_frame_fences_before={} after_submit={} after_complete={} class=measured source=registry-record",
                self.fences_before, self.fences_after_submit, self.fences_after_complete
            ),
            format!(
                "registry_frame_reclaim_claims={} reclaimed_bytes={} class=measured source=claim-finalize",
                self.claim_count, self.reclaimed_bytes
            ),
            format!(
                "registry_frame_stale_reclaim_rejected={} class=measured source=generation-revalidation",
                self.stale_reclaim_rejected
            ),
            format!(
                "registry_frame_gpu_wall_ms={:.3} class=measured source=std_instant",
                self.gpu_wall_ms
            ),
            format!(
                "registry_frame_copy_back_wall_ms={:.3} class=measured source=std_instant-after-queue-fence",
                self.copy_back_wall_ms
            ),
            format!(
                "registry_frame_total_wall_ms={:.3} class=measured source=std_instant",
                self.total_wall_ms
            ),
            "registry_frame_release_to_baseline_claimed=false class=contract".to_string(),
            "registry_frame_gameplay_fps_claim=false class=contract".to_string(),
        ]
    }
}

/// Parameters for one registry-owned native probe frame.
pub struct RegistryGpuFrameRequest<'a> {
    pub resource_id: u64,
    pub payload: &'a [u8],
    pub serial: u64,
    pub frame: u64,
    pub timeout: Duration,
}

/// Commits one registry-owned frame, performs one upload-and-readback copy in a
/// single command list, signals one queue-local fence, completes that fence,
/// and reclaims through the generation-checked contract. One call corresponds
/// to one `SubmissionBatch` fence in the runtime frame loop.
pub fn submit_registry_gpu_frame(
    device: &ID3D12Device,
    registry: &UnifiedRegistry<D3dBackingProvider>,
    queue: &RealCommandQueue,
    request: RegistryGpuFrameRequest<'_>,
) -> Result<RegistryGpuFrame, DeviceError> {
    let RegistryGpuFrameRequest {
        resource_id,
        payload,
        serial,
        frame,
        timeout,
    } = request;
    if queue.kind() != QueueKind::Copy {
        return Err(DeviceError::new(
            "submit_registry_gpu_frame",
            "this runtime checkpoint requires a copy queue",
        ));
    }
    if serial == 0 {
        return Err(DeviceError::new(
            "submit_registry_gpu_frame",
            "fence serial must be non-zero so a signal is observable",
        ));
    }
    if payload.is_empty() || payload.len() > u32::MAX as usize {
        return Err(DeviceError::new(
            "submit_registry_gpu_frame",
            "payload must be non-empty and fit a u32 byte count",
        ));
    }

    let started = Instant::now();
    let bytes = u64::try_from(payload.len())
        .map_err(|_| DeviceError::new("submit_registry_gpu_frame", "payload exceeds u64"))?;
    let handle = registry
        .declare_with_id(
            ResourceId::new(resource_id),
            Range64::new(0, bytes),
            ResourceClass::Buffer,
        )
        .map_err(|error| DeviceError::new("declare_with_id(frame)", error))?;
    registry
        .materialise(handle, FrameId::new(frame))
        .map_err(|error| DeviceError::new("materialise(frame)", error))?;

    let backing = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(frame)", error))?
        .backing
        .ok_or_else(|| {
            DeviceError::new("record(frame)", "materialise did not produce a backing")
        })?;
    let target = registry
        .with_backing(|provider| provider.resource(backing.0, backing.1).cloned())
        .map_err(|error| DeviceError::new("with_backing(resource/frame)", error))?
        .map_err(|error| DeviceError::new("provider.resource(frame)", error))?;
    let fences_before = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(before/frame)", error))?
        .fences
        .len();

    let upload = create_committed_buffer(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        bytes,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    unsafe {
        let mut mapped = ptr::null_mut();
        upload
            .Map(0, None, Some(&mut mapped))
            .map_err(|error| DeviceError::new("ID3D12Resource::Map(upload/frame)", error))?;
        ptr::copy_nonoverlapping(payload.as_ptr(), mapped.cast::<u8>(), payload.len());
        upload.Unmap(0, None);
    }
    let readback = create_committed_buffer(
        device,
        D3D12_HEAP_TYPE_READBACK,
        bytes,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )?;

    let allocator: ID3D12CommandAllocator =
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY) }
            .map_err(|error| DeviceError::new("CreateCommandAllocator(frame)", error))?;
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None) }
            .map_err(|error| DeviceError::new("CreateCommandList(frame)", error))?;
    let command_list: ID3D12CommandList = list
        .cast()
        .map_err(|error| DeviceError::new("cast frame command list", error))?;
    unsafe { list.Close() }
        .map_err(|error| DeviceError::new("CloseCommandList(initial/frame)", error))?;

    let queue_id = QueueId::COPY;
    registry
        .submit_gpu_write(handle, Fence::new(queue_id, FenceSerial::new(serial)))
        .map_err(|error| DeviceError::new("submit_gpu_write(frame)", error))?;
    let fences_after_submit = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(after-submit/frame)", error))?
        .fences
        .len();

    let gpu_started = Instant::now();
    unsafe {
        allocator
            .Reset()
            .map_err(|error| DeviceError::new("ResetCommandAllocator(frame)", error))?;
        list.Reset(&allocator, None)
            .map_err(|error| DeviceError::new("ResetCommandList(frame)", error))?;
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
        list.CopyBufferRegion(&target, 0, &upload, 0, bytes);
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.CopyBufferRegion(&readback, 0, &target, 0, bytes);
        list.ResourceBarrier(&[transition(
            &target,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COMMON,
        )]);
        list.Close()
            .map_err(|error| DeviceError::new("CloseCommandList(frame)", error))?;
    }
    unsafe { queue.queue().ExecuteCommandLists(&[Some(command_list)]) };
    queue.signal(serial)?;
    let wait = queue.wait_for(serial, timeout)?;
    if !wait.is_ready() {
        return Err(DeviceError::new(
            "registry frame fence wait",
            "copy queue fence did not complete",
        ));
    }
    let gpu_wall_ms = ms(gpu_started.elapsed());

    // Readback is observable only after this queue's own fence completed. This
    // interval measures the CPU-visible map/compare/unmap wall, not GPU copy
    // execution and not an OS memory release.
    let copy_back_started = Instant::now();
    let (equality, verified_bytes) = unsafe {
        let mut mapped = ptr::null_mut();
        readback
            .Map(0, None, Some(&mut mapped))
            .map_err(|error| DeviceError::new("ID3D12Resource::Map(readback/frame)", error))?;
        let seen = slice::from_raw_parts(mapped.cast::<u8>(), payload.len());
        let equality = seen == payload;
        let verified_bytes = u64::try_from(seen.len()).unwrap_or(0);
        readback.Unmap(0, None);
        (equality, verified_bytes)
    };
    let copy_back_wall_ms = ms(copy_back_started.elapsed());

    registry.complete_fence(queue_id, FenceSerial::new(serial));
    let fences_after_complete = registry
        .record(handle)
        .map_err(|error| DeviceError::new("record(after-complete/frame)", error))?
        .fences
        .len();

    registry.observe_frame(FrameId::new(frame + 200), &pressure());
    let claims: Vec<ReclaimClaim> = registry.claim_reclaim(&pressure(), 1);
    let claim_count = claims.len();
    // Claim returns before this external wait; finalize revalidates generation.
    let reclaim_wait = queue.wait_for(serial, timeout)?;
    if !reclaim_wait.is_ready() {
        return Err(DeviceError::new(
            "registry frame reclaim external wait",
            "copy queue fence did not remain complete",
        ));
    }
    let mut reclaimed = 0u64;
    for claim in claims {
        reclaimed = reclaimed.saturating_add(
            registry
                .finalize_reclaim(claim)
                .map_err(|error| DeviceError::new("finalize_reclaim(frame)", error))?,
        );
    }
    let stale_rejected = registry.reclaim(handle).is_err();

    Ok(RegistryGpuFrame {
        resource_bytes: bytes,
        verified_bytes,
        equality,
        queue_id_ordinal: queue_id.0,
        fence_value: serial,
        fence_observed: observed(wait),
        fences_before,
        fences_after_submit,
        fences_after_complete,
        claim_count,
        reclaimed_bytes: reclaimed,
        stale_reclaim_rejected: stale_rejected,
        gpu_wall_ms,
        copy_back_wall_ms,
        total_wall_ms: ms(started.elapsed()),
    })
}

fn ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_gpu_report_is_labeled_and_denies_gameplay_fps() {
        let probe = RegistryGpuProbe {
            resource_bytes: 4096,
            verified_bytes: 4096,
            equality: true,
            queue_type_ordinal: 3,
            queue_id_ordinal: 2,
            first_fence_value: 1,
            first_fence_observed: 1,
            second_fence_value: 2,
            second_fence_observed: 2,
            fences_before: 0,
            fences_after_submit: 2,
            fences_after_complete: 0,
            claim_count: 1,
            reclaimed_bytes: 4096,
            stale_reclaim_rejected: true,
            commit_wall_ms: 0.1,
            first_submit_wall_ms: 0.2,
            verify_submit_wall_ms: 0.3,
            reclaim_wall_ms: 0.4,
            total_wall_ms: 1.0,
        };
        let lines = probe.report_lines();
        assert_eq!(lines.len(), 17);
        assert!(lines[2].contains("registry_gpu_equality=true class=measured"));
        assert!(lines[15].contains("release_to_baseline_claimed=false"));
        assert!(lines[16].contains("gameplay_fps_claim=false"));
    }

    #[test]
    fn registry_gpu_frame_report_is_labeled_and_denies_gameplay_fps() {
        let frame = RegistryGpuFrame {
            resource_bytes: 4096,
            verified_bytes: 4096,
            equality: true,
            queue_id_ordinal: 2,
            fence_value: 7,
            fence_observed: 7,
            fences_before: 0,
            fences_after_submit: 1,
            fences_after_complete: 0,
            claim_count: 1,
            reclaimed_bytes: 4096,
            stale_reclaim_rejected: true,
            gpu_wall_ms: 0.5,
            copy_back_wall_ms: 0.25,
            total_wall_ms: 1.0,
        };
        let lines = frame.report_lines();
        assert_eq!(lines.len(), 13);
        assert!(lines[2].contains("registry_frame_equality=true class=measured"));
        assert!(lines[9].contains("registry_frame_copy_back_wall_ms=0.250 class=measured"));
        assert!(lines[11].contains("release_to_baseline_claimed=false"));
        assert!(lines[12].contains("gameplay_fps_claim=false"));
    }
}
