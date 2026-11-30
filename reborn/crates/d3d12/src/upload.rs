//! Real CPU-to-GPU buffer upload with verified readback.
//!
//! The probe writes caller bytes to an upload heap, records a copy command list
//! on a copy queue, copies through a default-heap placed buffer, and compares
//! the readback bytes after a queue-local fence completes. No game process,
//! swap chain, shader, or presentation path is involved.

use std::{
    mem::ManuallyDrop,
    ptr, slice,
    time::{Duration, Instant},
};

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

use crate::{DeviceError, HeapKind, RealCommandQueue, create_buffer_heap, heap::buffer_desc};

/// Result of one verified upload. Every field is a direct probe measurement or
/// a caller-supplied policy input; no frame timing is implied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UploadProbe {
    pub payload_bytes: u64,
    pub verified_bytes: u64,
    pub equality: bool,
    pub fence_value: u64,
    pub fence_observed: u64,
    pub wall_ms: f64,
}

impl UploadProbe {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "upload_payload_bytes={} class=policy-input",
                self.payload_bytes
            ),
            format!(
                "upload_verified_bytes={} class=measured source=readback-byte-comparison",
                self.verified_bytes
            ),
            format!(
                "upload_equality={} class=measured source=readback-byte-comparison",
                self.equality
            ),
            format!("upload_fence_value={} class=measured", self.fence_value),
            format!(
                "upload_fence_observed={} class=measured source=get_completed_value",
                self.fence_observed
            ),
            format!(
                "upload_wall_ms={:.3} class=measured source=std_instant",
                self.wall_ms
            ),
        ]
    }
}

fn create_buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    bytes: u64,
    initial_state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, DeviceError> {
    let properties = D3D12_HEAP_PROPERTIES {
        Type: heap_type,
        ..Default::default()
    };
    let mut resource: Option<ID3D12Resource> = None;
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
    .map_err(|error| DeviceError::new("CreateCommittedResource", error))?;
    resource.ok_or_else(|| {
        DeviceError::new(
            "CreateCommittedResource",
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

/// Uploads `payload` to a real default-heap placed buffer and verifies the
/// bytes through a readback resource. The fence must be local to `queue`.
pub fn upload_and_verify(
    device: &ID3D12Device,
    queue: &RealCommandQueue,
    payload: &[u8],
    fence_value: u64,
    timeout: Duration,
) -> Result<UploadProbe, DeviceError> {
    if payload.is_empty() {
        return Err(DeviceError::new(
            "upload_and_verify",
            "payload must not be empty",
        ));
    }
    let bytes = u64::try_from(payload.len())
        .map_err(|_| DeviceError::new("upload_and_verify", "payload exceeds u64 addressability"))?;
    let started = Instant::now();

    let heap = create_buffer_heap(device, HeapKind::Default, bytes, 1)?;
    let destination = heap.place_buffer_with_state(0, bytes, D3D12_RESOURCE_STATE_COPY_DEST)?;
    let upload = create_buffer(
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

    let readback = create_buffer(
        device,
        D3D12_HEAP_TYPE_READBACK,
        bytes,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )?;
    let allocator: ID3D12CommandAllocator =
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY) }
            .map_err(|error| DeviceError::new("CreateCommandAllocator", error))?;
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None) }
            .map_err(|error| DeviceError::new("CreateCommandList", error))?;

    unsafe {
        list.CopyResource(&destination.resource, &upload);
        list.ResourceBarrier(&[transition(
            &destination.resource,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.CopyResource(&readback, &destination.resource);
        list.ResourceBarrier(&[transition(
            &destination.resource,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COMMON,
        )]);
        list.Close()
            .map_err(|error| DeviceError::new("CloseCommandList", error))?;
    }

    let command_list: ID3D12CommandList = list
        .cast()
        .map_err(|error| DeviceError::new("cast command list", error))?;
    unsafe { queue.queue().ExecuteCommandLists(&[Some(command_list)]) };
    queue.signal(fence_value)?;
    let wait = queue.wait_for(fence_value, timeout)?;
    if !wait.is_ready() {
        return Err(DeviceError::new(
            "upload fence wait",
            "queue-local fence did not complete within the probe timeout",
        ));
    }

    let (equality, verified_bytes) = unsafe {
        let mut mapped = ptr::null_mut();
        readback
            .Map(0, None, Some(&mut mapped))
            .map_err(|error| DeviceError::new("ID3D12Resource::Map(readback)", error))?;
        let observed = slice::from_raw_parts(mapped.cast::<u8>(), payload.len());
        let equality = observed == payload;
        let verified_bytes = u64::try_from(observed.len()).unwrap_or(0);
        readback.Unmap(0, None);
        (equality, verified_bytes)
    };

    Ok(UploadProbe {
        payload_bytes: bytes,
        verified_bytes,
        equality,
        fence_value,
        fence_observed: wait_ready_value(wait),
        wall_ms: wall_ms(started.elapsed()),
    })
}

fn wait_ready_value(wait: crate::WaitResult) -> u64 {
    match wait {
        crate::WaitResult::Ready { observed, .. } => observed,
        crate::WaitResult::Timeout { observed, .. } => observed,
    }
}

fn wall_ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_report_is_labeled_and_does_not_claim_frame_timing() {
        let probe = UploadProbe {
            payload_bytes: 64,
            verified_bytes: 64,
            equality: true,
            fence_value: 1,
            fence_observed: 1,
            wall_ms: 0.25,
        };
        let lines = probe.report_lines();
        assert_eq!(lines.len(), 6);
        assert!(lines[1].contains("upload_verified_bytes=64 class=measured"));
        assert!(lines[2].contains("upload_equality=true class=measured"));
        assert!(lines.iter().all(|line| !line.contains("fps")));
    }
}
