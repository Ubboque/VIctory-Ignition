//! Bounded copy-queue uploads. The registry is the only resource authority;
//! slots retain staging and temporary verification payloads, not a content cache.
use crate::scene::{barrier, buffer};
use crate::{
    DeviceError, QueueKind, RealCommandQueue, backing::BackingLease, create_command_queue,
};
use std::time::{Duration, Instant};
use victory_reborn_core::{Fence, FenceSerial, FrameId, QueueId, Range64};
use victory_reborn_memory::{MemoryError, ResourceHandle, UnifiedRegistry};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

type Registry = UnifiedRegistry<crate::D3dBackingProvider>;
pub const SLOTS: usize = 2;
pub const MAX_ITEMS: usize = 8;
const WAIT: Duration = Duration::from_secs(10);

fn error(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::new("copy transfers", e)
}

fn nanos(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
}

pub struct TransferRequest {
    pub handle: ResourceHandle,
    pub frame: FrameId,
    /// None is a full immutable buffer; Some is one immutable texture mip.
    pub mip: Option<u32>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TransferStats {
    pub batches_submitted: u64,
    pub batches_completed: u64,
    pub items_submitted: u64,
    pub items_verified: u64,
    pub buffer_items_verified: u64,
    pub texture_items_verified: u64,
    pub bytes_submitted: u64,
    pub bytes_verified: u64,
    pub buffer_bytes_verified: u64,
    pub texture_bytes_verified: u64,
    pub nonblocking_polls: u64,
    pub pending_polls: u64,
    pub backpressure: u64,
    pub capacity_waits: u64,
    pub required_waits: u64,
    pub required_wait_ns: u64,
    pub max_required_wait_ns: u64,
    pub capacity_wait_ns: u64,
    pub max_capacity_wait_ns: u64,
    pub peak_in_flight: usize,
    pub peak_queued_bytes: u64,
    pub batches_submitted_while_pending: u64,
    pub max_batch_items: usize,
    /// Last successful submission's major walls, for spike attribution.
    pub last_materialise_ns: u64,
    pub last_map_copy_ns: u64,
    pub last_record_ns: u64,
    pub last_execute_ns: u64,
}

impl TransferStats {
    pub fn required_wait_ms(&self) -> f64 {
        self.required_wait_ns as f64 / 1_000_000.0
    }

    pub fn max_required_wait_ms(&self) -> f64 {
        self.max_required_wait_ns as f64 / 1_000_000.0
    }

    pub fn capacity_wait_ms(&self) -> f64 {
        self.capacity_wait_ns as f64 / 1_000_000.0
    }

    pub fn max_capacity_wait_ms(&self) -> f64 {
        self.max_capacity_wait_ns as f64 / 1_000_000.0
    }
}

#[derive(Clone, Copy)]
struct Layout {
    offset: u64,
    row_bytes: u64,
    rows: u32,
    pitch: u32,
    end: u64,
    footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
}

fn align_512(value: u64) -> Option<u64> {
    value.checked_add(511).map(|v| v & !511)
}

struct Item {
    request: TransferRequest,
    lease: BackingLease,
    layout: Layout,
}
struct Batch {
    serial: u64,
    items: Vec<Item>,
}
struct Slot {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    command: ID3D12CommandList,
    upload: ID3D12Resource,
    verify: ID3D12Resource,
    pending: Option<Batch>,
}
struct Objects {
    device: ID3D12Device,
    queue: RealCommandQueue,
    slots: Vec<Slot>,
}

pub struct TransferQueue {
    objects: Option<Objects>,
    capacity: u64,
    serial: u64,
    poisoned: bool,
    stats: TransferStats,
}

impl Drop for TransferQueue {
    fn drop(&mut self) {
        if self
            .objects
            .as_ref()
            .is_some_and(|o| o.slots.iter().any(|s| s.pending.is_some()))
        {
            // No unproven submission may free its allocator, staging, placed
            // resource OR heap. Retain this bounded capsule until process exit.
            if let Some(objects) = self.objects.take() {
                std::mem::forget(objects);
            }
        }
    }
}

impl TransferQueue {
    pub fn new(device: &ID3D12Device, capacity: u64) -> Result<Self, DeviceError> {
        if capacity == 0 || capacity > 64 << 20 {
            return Err(error("slot capacity must be 1..64 MiB"));
        }
        let queue = create_command_queue(device, QueueKind::Copy)?;
        let mut slots = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            // SAFETY: valid device, copy allocator/list types agree. Initially
            // closed; a slot resets only after its own producing fence completes.
            let (allocator, list, command) = unsafe {
                let allocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
                    .map_err(error)?;
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)
                    .map_err(error)?;
                list.Close().map_err(error)?;
                let command = list.cast().map_err(error)?;
                (allocator, list, command)
            };
            slots.push(Slot {
                allocator,
                list,
                command,
                upload: buffer(
                    device,
                    capacity,
                    D3D12_HEAP_TYPE_UPLOAD,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                )?,
                verify: buffer(
                    device,
                    capacity,
                    D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )?,
                pending: None,
            });
        }
        Ok(Self {
            objects: Some(Objects {
                device: device.clone(),
                queue,
                slots,
            }),
            capacity,
            serial: 0,
            poisoned: false,
            stats: TransferStats::default(),
        })
    }

    pub fn stats(&self) -> TransferStats {
        self.stats
    }

    /// Bounded upload plus readback staging retained by every slot. This is
    /// provider-owned probe memory, not registry backing or process RAM.
    pub fn staging_bytes(&self) -> u64 {
        self.capacity.saturating_mul(2).saturating_mul(SLOTS as u64)
    }

    pub fn slot_capacity(&self) -> u64 {
        self.capacity
    }

    pub fn in_flight(&self) -> usize {
        self.objects
            .as_ref()
            .expect("live transfers")
            .slots
            .iter()
            .filter(|s| s.pending.is_some())
            .count()
    }
    pub fn pending(&self, handle: ResourceHandle) -> bool {
        self.objects
            .as_ref()
            .expect("live transfers")
            .slots
            .iter()
            .filter_map(|s| s.pending.as_ref())
            .any(|b| b.items.iter().any(|i| i.request.handle == handle))
    }

    fn queued_bytes(&self) -> u64 {
        self.objects
            .as_ref()
            .expect("live transfers")
            .slots
            .iter()
            .filter_map(|slot| slot.pending.as_ref())
            .flat_map(|batch| batch.items.iter())
            .fold(0u64, |total, item| {
                total.saturating_add(item.request.bytes.len() as u64)
            })
    }

    fn layout(
        &self,
        registry: &Registry,
        request: &TransferRequest,
        offset: u64,
    ) -> Result<Layout, DeviceError> {
        let record = registry.record(request.handle).map_err(error)?;
        if request.bytes.is_empty() || record.backing_owner.is_some() {
            return Err(error("upload requires nonempty owner data"));
        }
        let offset = align_512(offset).ok_or_else(|| error("staging offset overflow"))?;
        let layout = if let Some(mip) = request.mip {
            let shape = record
                .texture
                .ok_or_else(|| error("mip requires typed texture"))?;
            let (width, height) = shape.dimensions(mip).ok_or_else(|| error("invalid mip"))?;
            let expected = shape
                .mip_bytes(mip)
                .ok_or_else(|| error("invalid mip size"))?;
            if request.bytes.len() as u64 != expected || record.initialized_mips & (1 << mip) != 0 {
                return Err(error(
                    "mip size mismatch or immutable mip already initialized",
                ));
            }
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let (mut rows, mut row_bytes, mut total) = (0, 0, 0);
            // SAFETY: validated texture and mip, valid output locations.
            unsafe {
                self.objects
                    .as_ref()
                    .expect("live transfers")
                    .device
                    .GetCopyableFootprints(
                        &crate::backing::texture_desc(shape),
                        mip,
                        1,
                        offset,
                        Some(&mut footprint),
                        Some(&mut rows),
                        Some(&mut row_bytes),
                        Some(&mut total),
                    );
            }
            // `total` includes the trailing row's alignment padding. Using a
            // last-row-only span could under-size the verify copy destination.
            let end = offset
                .checked_add(total)
                .ok_or_else(|| error("texture footprint overflow"))?;
            let expected_rows = shape
                .format
                .block_rows(height)
                .ok_or_else(|| error("texture block rows overflow"))?;
            let expected_row_bytes = shape
                .format
                .row_bytes(width)
                .ok_or_else(|| error("texture block row bytes overflow"))?;
            if total == 0
                || footprint.Offset != offset
                || rows != expected_rows
                || row_bytes != expected_row_bytes
            {
                return Err(error("invalid texture footprint"));
            }
            Layout {
                offset,
                row_bytes,
                rows,
                pitch: footprint.Footprint.RowPitch,
                end,
                footprint: Some(footprint),
            }
        } else {
            if record.texture.is_some()
                || record.size != request.bytes.len() as u64
                || record.uploads != 0
            {
                return Err(error("buffer must match full immutable resource"));
            }
            let length = request.bytes.len() as u64;
            Layout {
                offset,
                row_bytes: length,
                rows: 1,
                pitch: 0,
                end: offset
                    .checked_add(length)
                    .ok_or_else(|| error("buffer footprint overflow"))?,
                footprint: None,
            }
        };
        if layout.end > self.capacity {
            return Err(error("batch exceeds bounded staging capacity"));
        }
        Ok(layout)
    }

    /// None is explicit backpressure: no slot or an owner is still referenced.
    /// No request is retained on rejection. Successful batches pin registry
    /// claims and retain only transient payloads until full readback verification.
    pub fn try_submit(
        &mut self,
        registry: &Registry,
        requests: Vec<TransferRequest>,
    ) -> Result<Option<u64>, DeviceError> {
        if self.poisoned {
            return Err(error("transfer queue is poisoned"));
        }
        if requests.is_empty() || requests.len() > MAX_ITEMS {
            return Err(error("batch must contain 1..8 items"));
        }
        let serial = self
            .serial
            .checked_add(1)
            .filter(|s| *s < u64::MAX)
            .ok_or_else(|| error("copy serial exhausted"))?;
        let item_count = requests.len() as u64;
        let submitted_bytes = requests.iter().fold(0u64, |total, request| {
            total.saturating_add(request.bytes.len() as u64)
        });
        let Some(slot_index) = self
            .objects
            .as_ref()
            .expect("live transfers")
            .slots
            .iter()
            .position(|s| s.pending.is_none())
        else {
            self.stats.backpressure += 1;
            return Ok(None);
        };
        let overlap = self.in_flight() > 0;
        let mut layouts = Vec::with_capacity(requests.len());
        let mut end = 0;
        for (index, request) in requests.iter().enumerate() {
            if requests[..index]
                .iter()
                .any(|other| other.handle.id == request.handle.id)
            {
                return Err(error("one transfer per physical owner per batch"));
            }
            let layout = self.layout(registry, request, end)?;
            end = layout.end;
            layouts.push(layout);
        }
        let mut claimed = Vec::with_capacity(requests.len());
        for request in &requests {
            if let Err(e) = registry.claim_transfer(request.handle) {
                for h in claimed {
                    registry.release_transfer(h).map_err(error)?;
                }
                if e == MemoryError::BusyReferences {
                    self.stats.backpressure += 1;
                    return Ok(None);
                }
                return Err(error(e));
            }
            claimed.push(request.handle);
        }
        let mut items = Vec::with_capacity(requests.len());
        let prepare_started = Instant::now();
        let prepare = (|| {
            // An earlier competing transfer may have finished between planning
            // and this exclusive claim. Revalidate immutable-content readiness.
            for (request, layout) in requests.iter().zip(&layouts) {
                self.layout(registry, request, layout.offset)?;
            }
            for (request, layout) in requests.into_iter().zip(layouts) {
                registry
                    .materialise(request.handle, request.frame)
                    .map_err(error)?;
                let backing = registry
                    .record(request.handle)
                    .map_err(error)?
                    .backing
                    .ok_or_else(|| error("materialised backing absent"))?;
                let lease = registry
                    .with_backing(|p| p.lease(backing.0, backing.1))
                    .map_err(error)?
                    .map_err(error)?;
                items.push(Item {
                    request,
                    lease,
                    layout,
                });
            }
            Ok::<_, DeviceError>(())
        })();
        if let Err(e) = prepare {
            for h in claimed {
                registry.release_transfer(h).map_err(error)?;
            }
            return Err(e);
        }
        self.serial = serial;
        let o = self.objects.as_mut().expect("live transfers");
        let slot = &mut o.slots[slot_index];
        // Retain first: every later failure is fail-closed, including Signal.
        slot.pending = Some(Batch { serial, items });
        let mut map_copy_ns = 0u64;
        let mut record_ns = 0u64;
        let mut execute_ns = 0u64;
        let submitted = (|| {
            // SAFETY: this free slot has no outstanding GPU work. Every target
            // has an exclusive registry claim and retained resource/heap lease.
            unsafe {
                let record_started = Instant::now();
                slot.allocator.Reset().map_err(error)?;
                slot.list.Reset(&slot.allocator, None).map_err(error)?;
                let mut mapped = std::ptr::null_mut();
                let map_started = Instant::now();
                slot.upload.Map(0, None, Some(&mut mapped)).map_err(error)?;
                for item in &slot.pending.as_ref().expect("batch").items {
                    let l = item.layout;
                    for row in 0..l.rows as usize {
                        std::ptr::copy_nonoverlapping(
                            item.request.bytes.as_ptr().add(row * l.row_bytes as usize),
                            mapped
                                .cast::<u8>()
                                .add(l.offset as usize + row * l.pitch as usize),
                            l.row_bytes as usize,
                        );
                    }
                }
                slot.upload.Unmap(0, None);
                map_copy_ns = nanos(map_started.elapsed());
                for item in &slot.pending.as_ref().expect("batch").items {
                    let target = &item.lease.resource;
                    let mut transition = barrier(
                        target,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    );
                    if let Some(mip) = item.request.mip {
                        (*transition.Anonymous.Transition).Subresource = mip;
                    }
                    slot.list.ResourceBarrier(&[transition]);
                    if let Some(footprint) = item.layout.footprint {
                        let texture = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(target),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                SubresourceIndex: item.request.mip.expect("texture mip"),
                            },
                        };
                        let upload = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&slot.upload),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: footprint,
                            },
                        };
                        let verify = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&slot.verify),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: footprint,
                            },
                        };
                        slot.list
                            .CopyTextureRegion(&texture, 0, 0, 0, &upload, None);
                        let mut transition = barrier(
                            target,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        );
                        (*transition.Anonymous.Transition).Subresource =
                            item.request.mip.expect("mip");
                        slot.list.ResourceBarrier(&[transition]);
                        slot.list
                            .CopyTextureRegion(&verify, 0, 0, 0, &texture, None);
                    } else {
                        slot.list.CopyBufferRegion(
                            target,
                            0,
                            &slot.upload,
                            item.layout.offset,
                            item.layout.row_bytes,
                        );
                        slot.list.ResourceBarrier(&[barrier(
                            target,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )]);
                        slot.list.CopyBufferRegion(
                            &slot.verify,
                            item.layout.offset,
                            target,
                            0,
                            item.layout.row_bytes,
                        );
                    }
                    let mut transition = barrier(
                        target,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    );
                    if let Some(mip) = item.request.mip {
                        (*transition.Anonymous.Transition).Subresource = mip;
                    }
                    slot.list.ResourceBarrier(&[transition]);
                    if item.request.mip.is_none() {
                        registry
                            .mark_dirty(item.request.handle, Range64::new(0, item.layout.row_bytes))
                            .map_err(error)?;
                        registry
                            .take_dirty_for_upload(item.request.handle)
                            .map_err(error)?;
                    }
                    registry
                        .submit_gpu_write(
                            item.request.handle,
                            Fence::new(QueueId::COPY, FenceSerial::new(serial)),
                        )
                        .map_err(error)?;
                }
                slot.list.Close().map_err(error)?;
                record_ns = nanos(record_started.elapsed());
                let execute_started = Instant::now();
                o.queue
                    .queue()
                    .ExecuteCommandLists(&[Some(slot.command.clone())]);
                o.queue.signal(serial)?;
                execute_ns = nanos(execute_started.elapsed());
            }
            Ok::<_, DeviceError>(())
        })();
        if let Err(e) = submitted {
            self.poisoned = true;
            return Err(e);
        }
        self.stats.last_materialise_ns = nanos(prepare_started.elapsed());
        self.stats.last_map_copy_ns = map_copy_ns;
        self.stats.last_record_ns = record_ns;
        self.stats.last_execute_ns = execute_ns;
        self.stats.batches_submitted += 1;
        self.stats.items_submitted = self.stats.items_submitted.saturating_add(item_count);
        self.stats.bytes_submitted = self.stats.bytes_submitted.saturating_add(submitted_bytes);
        if overlap {
            self.stats.batches_submitted_while_pending += 1;
        }
        self.stats.max_batch_items = self
            .stats
            .max_batch_items
            .max(slot.pending.as_ref().expect("batch").items.len());
        self.stats.peak_in_flight = self.stats.peak_in_flight.max(self.in_flight());
        self.stats.peak_queued_bytes = self.stats.peak_queued_bytes.max(self.queued_bytes());
        Ok(Some(serial))
    }

    /// Nonblocking completion poll. Only the COPY fence is observed/cleared.
    /// Mapped comparisons and publication occur after its actual completion.
    pub fn poll(&mut self, registry: &Registry) -> Result<usize, DeviceError> {
        if self.poisoned {
            return Err(error("transfer queue is poisoned"));
        }
        self.stats.nonblocking_polls += 1;
        let result = self.poll_inner(registry);
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    fn poll_inner(&mut self, registry: &Registry) -> Result<usize, DeviceError> {
        let o = self.objects.as_mut().expect("live transfers");
        let completed = o.queue.completed_value()?;
        let mut count = 0;
        for slot in &mut o.slots {
            let Some(batch) = slot.pending.as_ref() else {
                continue;
            };
            if batch.serial > completed {
                self.stats.pending_polls += 1;
                continue;
            }
            // SAFETY: copy fence proves this slot and every readback row ready.
            // Each footprint was bounded before submission. No GPU mapping wait.
            let identical = unsafe {
                let mut mapped = std::ptr::null_mut();
                slot.verify.Map(0, None, Some(&mut mapped)).map_err(error)?;
                let identical = batch.items.iter().all(|item| {
                    let l = item.layout;
                    (0..l.rows as usize).all(|row| {
                        std::slice::from_raw_parts(
                            mapped
                                .cast::<u8>()
                                .add(l.offset as usize + row * l.pitch as usize),
                            l.row_bytes as usize,
                        ) == &item.request.bytes
                            [row * l.row_bytes as usize..(row + 1) * l.row_bytes as usize]
                    })
                });
                slot.verify
                    .Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                identical
            };
            if !identical {
                return Err(error("copy batch readback differs from payload"));
            }
            registry.complete_fence(QueueId::COPY, FenceSerial::new(completed));
            for item in &batch.items {
                if let Some(mip) = item.request.mip {
                    registry
                        .complete_texture_mip(item.request.handle, mip, item.request.frame)
                        .map_err(error)?;
                } else {
                    registry
                        .complete_upload(item.request.handle, item.request.frame)
                        .map_err(error)?;
                }
            }
            for item in &batch.items {
                registry
                    .release_transfer(item.request.handle)
                    .map_err(error)?;
                let bytes = item.request.bytes.len() as u64;
                self.stats.items_verified = self.stats.items_verified.saturating_add(1);
                self.stats.bytes_verified = self.stats.bytes_verified.saturating_add(bytes);
                if item.request.mip.is_some() {
                    self.stats.texture_items_verified =
                        self.stats.texture_items_verified.saturating_add(1);
                    self.stats.texture_bytes_verified =
                        self.stats.texture_bytes_verified.saturating_add(bytes);
                } else {
                    self.stats.buffer_items_verified =
                        self.stats.buffer_items_verified.saturating_add(1);
                    self.stats.buffer_bytes_verified =
                        self.stats.buffer_bytes_verified.saturating_add(bytes);
                }
                count += 1;
            }
            slot.pending = None;
            self.stats.batches_completed += 1;
        }
        Ok(count)
    }

    /// Required first-use backpressure only, before draw/presentation markers.
    /// Speculative uploads use poll(), never this blocking path.
    pub fn wait_for_resource(
        &mut self,
        registry: &Registry,
        handle: ResourceHandle,
    ) -> Result<(), DeviceError> {
        self.poll(registry)?;
        let o = self.objects.as_ref().expect("live transfers");
        let serial = o
            .slots
            .iter()
            .filter_map(|s| s.pending.as_ref())
            .find(|b| b.items.iter().any(|i| i.request.handle == handle))
            .map(|b| b.serial);
        if let Some(serial) = serial {
            let (ready, waited_ns) = {
                let started = Instant::now();
                let ready = o.queue.wait_for(serial, WAIT)?.is_ready();
                (ready, nanos(started.elapsed()))
            };
            self.stats.required_waits += 1;
            self.stats.required_wait_ns = self.stats.required_wait_ns.saturating_add(waited_ns);
            self.stats.max_required_wait_ns = self.stats.max_required_wait_ns.max(waited_ns);
            if !ready {
                self.poisoned = true;
                return Err(error("required upload timed out"));
            }
            self.poll(registry)?;
        }
        Ok(())
    }

    /// Required allocation admission may wait for the oldest slot only. This
    /// never drains graphics/compute queues and is outside presentation.
    pub fn wait_for_capacity(&mut self, registry: &Registry) -> Result<(), DeviceError> {
        self.poll(registry)?;
        if self.in_flight() < SLOTS {
            return Ok(());
        }
        let (ready, waited_ns) = {
            let o = self.objects.as_ref().expect("live transfers");
            let serial = o
                .slots
                .iter()
                .filter_map(|s| s.pending.as_ref().map(|b| b.serial))
                .min()
                .expect("full slots");
            let started = Instant::now();
            let ready = o.queue.wait_for(serial, WAIT)?.is_ready();
            (ready, nanos(started.elapsed()))
        };
        self.stats.capacity_waits += 1;
        self.stats.capacity_wait_ns = self.stats.capacity_wait_ns.saturating_add(waited_ns);
        self.stats.max_capacity_wait_ns = self.stats.max_capacity_wait_ns.max(waited_ns);
        if !ready {
            self.poisoned = true;
            return Err(error("required transfer capacity timed out"));
        }
        self.poll(registry)?;
        Ok(())
    }

    pub fn drain(&mut self, registry: &Registry) -> Result<(), DeviceError> {
        let handles: Vec<_> = self
            .objects
            .as_ref()
            .expect("live transfers")
            .slots
            .iter()
            .filter_map(|s| s.pending.as_ref())
            .flat_map(|b| b.items.iter().map(|i| i.request.handle))
            .collect();
        for handle in handles {
            self.wait_for_resource(registry, handle)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staging_alignment_preserves_rows_and_rejects_overflow() {
        assert_eq!(align_512(0), Some(0));
        assert_eq!(align_512(4), Some(512));
        assert_eq!(align_512(512), Some(512));
        assert_eq!(align_512(u64::MAX), None);
    }

    #[test]
    #[ignore = "explicit opt-in: creates hardware device and copy queue"]
    fn hardware_copy_slots_backpressure_and_generation_publication() {
        use victory_reborn_core::{ResourceClass, ResourceId};
        let device = crate::detect_device().unwrap();
        let registry = Registry::new(8, crate::D3dBackingProvider::new(&device.device));
        let mut transfers = TransferQueue::new(&device.device, 2 << 20).unwrap();
        let handles: Vec<_> = (0..3)
            .map(|id| {
                registry
                    .declare_with_id(
                        ResourceId::new(80000 + id),
                        Range64::new(0, 1 << 20),
                        ResourceClass::Buffer,
                    )
                    .unwrap()
            })
            .collect();
        let request = |index: usize| TransferRequest {
            handle: handles[index],
            frame: FrameId::FIRST,
            mip: None,
            bytes: vec![index as u8 + 13; 1 << 20],
        };
        assert!(
            transfers
                .try_submit(&registry, vec![request(0)])
                .unwrap()
                .is_some()
        );
        assert!(
            transfers
                .try_submit(&registry, vec![request(1)])
                .unwrap()
                .is_some()
        );
        assert_eq!(transfers.in_flight(), 2);
        assert!(
            transfers
                .try_submit(&registry, vec![request(2)])
                .unwrap()
                .is_none()
        );
        assert!(registry.record(handles[2]).unwrap().backing.is_none());
        assert_eq!(
            registry.bind_command(handles[0]),
            Err(MemoryError::BusyReferences)
        );
        registry.complete_fence(QueueId::GRAPHICS, FenceSerial::new(1000));
        assert_eq!(
            registry.record(handles[0]).unwrap().fences[0].queue,
            QueueId::COPY
        );
        transfers.drain(&registry).unwrap();
        assert_eq!(transfers.in_flight(), 0);
        assert_eq!(transfers.stats().items_verified, 2);
        assert_eq!(transfers.stats().peak_in_flight, 2);
        for handle in &handles[..2] {
            assert_eq!(registry.record(*handle).unwrap().uploads, 1);
        }
        assert!(
            transfers
                .try_submit(&registry, vec![request(2)])
                .unwrap()
                .is_some()
        );
        transfers.drain(&registry).unwrap();
        registry.observe_frame(
            FrameId::new(300),
            &victory_reborn_memory::PressureController::default(),
        );
        for claim in
            registry.claim_reclaim(&victory_reborn_memory::PressureController::default(), 3)
        {
            registry.finalize_reclaim(claim).unwrap();
        }
        assert!(transfers.try_submit(&registry, vec![request(0)]).is_err());
        let mut next = handles[0];
        next.generation = next.generation.next();
        assert_eq!(registry.record(next).unwrap().uploads, 0);
        assert!(
            transfers
                .try_submit(
                    &registry,
                    vec![TransferRequest {
                        handle: next,
                        frame: FrameId::new(301),
                        mip: None,
                        bytes: vec![91; 1 << 20]
                    }]
                )
                .unwrap()
                .is_some()
        );
        transfers.drain(&registry).unwrap();
        assert_eq!(transfers.stats().items_verified, 4);
        assert_eq!(transfers.stats().buffer_items_verified, 4);
        assert_eq!(transfers.stats().texture_items_verified, 0);
        assert_eq!(transfers.stats().bytes_submitted, 4 << 20);
        assert_eq!(transfers.staging_bytes(), (2 << 20) * 2 * SLOTS as u64);
        assert!(transfers.stats().peak_queued_bytes >= 1 << 20);
        assert!(transfers.stats().batches_submitted_while_pending >= 1);
        println!("hardware_copy_stats={:?}", transfers.stats());
    }
}
