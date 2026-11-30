//! Real D3D12 `BackingProvider` for `UnifiedRegistry`.
//!
//! The registry still owns resource identity, authority, lifetime, dirty
//! ranges, and fence bookkeeping. This provider only owns physical D3D12
//! backing: one real heap and one placed resource per committed backing. It
//! performs no fence wait, exposes no CPU mirror, and fails content equality
//! closed because bytes cannot be read back here.

use std::collections::{BTreeMap, HashMap};

use victory_reborn_core::resource::{Texture2d, TextureFormat};
use victory_reborn_core::{BackingId, Bytes, Generation};
use victory_reborn_memory::{BackingProvider, BackingStats, MemoryError};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_BC3_UNORM, DXGI_FORMAT_BC7_UNORM, DXGI_FORMAT_D32_FLOAT,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};

use crate::{HeapKind, PlacedBuffer, create_buffer_heap};

struct AllocatedBacking {
    heap_bytes: Bytes,
    resource: PhysicalResource,
}

enum PhysicalResource {
    Buffer(PlacedBuffer),
    Texture {
        resource: ID3D12Resource,
        _heap: ID3D12Heap,
    },
}

/// Retains both a placed resource and its heap through an in-flight operation.
/// Registry claims still decide identity, readiness and reclamation.
pub(crate) struct BackingLease {
    pub resource: ID3D12Resource,
    _heap: ID3D12Heap,
}

pub(crate) fn texture_desc(texture: Texture2d) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(texture.width),
        Height: texture.height,
        DepthOrArraySize: 1,
        MipLevels: texture.mip_levels as u16,
        Format: match texture.format {
            TextureFormat::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
            TextureFormat::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
            TextureFormat::Bc1Unorm => DXGI_FORMAT_BC1_UNORM,
            TextureFormat::Bc3Unorm => DXGI_FORMAT_BC3_UNORM,
            TextureFormat::Bc7Unorm => DXGI_FORMAT_BC7_UNORM,
            TextureFormat::Depth32Float => DXGI_FORMAT_D32_FLOAT,
        },
        Flags: if texture.format.is_depth() {
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
        } else {
            D3D12_RESOURCE_FLAG_NONE
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}

struct Reservation {
    texture: Option<Texture2d>,
    size: Bytes,
    generation: Generation,
    allocated: Option<AllocatedBacking>,
}

/// D3D12 implementation of the registry's physical backing contract.
pub struct D3dBackingProvider {
    device: ID3D12Device,
    next: u64,
    reservations: HashMap<BackingId, Reservation>,
    free: BTreeMap<Bytes, Vec<(BackingId, Generation)>>,
    reserved: Bytes,
    committed: Bytes,
    heap_capacity: Bytes,
    reclaimed: Bytes,
    reused_blocks: u64,
}

impl D3dBackingProvider {
    pub fn new(device: &ID3D12Device) -> Self {
        Self {
            device: device.clone(),
            next: 0,
            reservations: HashMap::new(),
            free: BTreeMap::new(),
            reserved: 0,
            committed: 0,
            heap_capacity: 0,
            reclaimed: 0,
            reused_blocks: 0,
        }
    }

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

    /// Returns the real resource for a live committed backing. The provider
    /// never returns a stale-generation resource.
    pub fn resource(
        &self,
        id: BackingId,
        generation: Generation,
    ) -> Result<&ID3D12Resource, MemoryError> {
        let reservation = self.validate(id, generation)?;
        let allocated = reservation
            .allocated
            .as_ref()
            .ok_or(MemoryError::NotBacked)?;
        Ok(match &allocated.resource {
            PhysicalResource::Buffer(buffer) => &buffer.resource,
            PhysicalResource::Texture { resource, .. } => resource,
        })
    }

    fn committed_resources(&self) -> usize {
        self.reservations
            .values()
            .filter(|reservation| reservation.allocated.is_some())
            .count()
    }

    pub(crate) fn lease(
        &self,
        id: BackingId,
        generation: Generation,
    ) -> Result<BackingLease, MemoryError> {
        let allocated = self
            .validate(id, generation)?
            .allocated
            .as_ref()
            .ok_or(MemoryError::NotBacked)?;
        let (resource, heap) = match &allocated.resource {
            PhysicalResource::Buffer(buffer) => (&buffer.resource, &buffer._heap),
            PhysicalResource::Texture { resource, _heap } => (resource, _heap),
        };
        Ok(BackingLease {
            resource: resource.clone(),
            _heap: heap.clone(),
        })
    }

    pub fn report_lines(&self) -> Vec<String> {
        report_stats_lines(&self.stats(), self.committed_resources())
    }
}

/// Labeled report lines for provider counters. Reserved and committed values
/// are provider measurements; heap capacity is derived from D3D12 layouts.
pub fn report_stats_lines(stats: &BackingStats, resource_count: usize) -> Vec<String> {
    vec![
        format!(
            "provider_reserved_bytes={} class=measured source=d3d12_backing_provider",
            stats.reserved
        ),
        format!(
            "provider_committed_bytes={} class=measured source=d3d12_backing_provider",
            stats.committed
        ),
        format!(
            "provider_heap_capacity_bytes={} class=derived source=sum_of_d3d12_heap_layouts",
            stats.heap_capacity
        ),
        format!(
            "provider_committed_resources={} class=measured source=live_allocated_backings",
            resource_count
        ),
        format!(
            "provider_reclaimed_bytes={} class=measured source=d3d12_backing_provider",
            stats.reclaimed
        ),
    ]
}

impl BackingProvider for D3dBackingProvider {
    fn reserve_texture(
        &mut self,
        texture: Texture2d,
    ) -> Result<(BackingId, Generation), MemoryError> {
        let bytes = texture.logical_bytes().ok_or(MemoryError::OutOfRange)?;
        let (id, generation) = self.reserve_or_reuse(bytes)?;
        self.reservations
            .get_mut(&id)
            .expect("new reservation")
            .texture = Some(texture);
        Ok((id, generation))
    }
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
                    texture: None,
                    size,
                    generation,
                    allocated: None,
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
                texture: None,
                size,
                generation: Generation::FIRST,
                allocated: None,
            },
        );
        self.reserved = self.reserved.saturating_add(size);
        Ok((id, Generation::FIRST))
    }

    fn commit(&mut self, id: BackingId, generation: Generation) -> Result<(), MemoryError> {
        let size = self.validate(id, generation)?.size;
        let reservation = self
            .reservations
            .get_mut(&id)
            .expect("reservation validated above");
        if reservation.allocated.is_some() {
            return Ok(());
        }
        if let Some(texture) = reservation.texture {
            let desc = texture_desc(texture);
            // SAFETY: validated typed descriptor, local object outputs.
            let (resource, heap, heap_bytes) = unsafe {
                let info = self.device.GetResourceAllocationInfo(0, &[desc]);
                if info.SizeInBytes == 0 || info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                    return Err(MemoryError::Backend("invalid texture allocation info"));
                }
                let mut heap = None;
                self.device
                    .CreateHeap(
                        &D3D12_HEAP_DESC {
                            SizeInBytes: info.SizeInBytes,
                            Alignment: info.Alignment,
                            Properties: D3D12_HEAP_PROPERTIES {
                                Type: D3D12_HEAP_TYPE_DEFAULT,
                                ..Default::default()
                            },
                            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES,
                        },
                        &mut heap,
                    )
                    .map_err(|_| MemoryError::Backend("create texture heap"))?;
                let heap = heap.ok_or(MemoryError::Backend("null texture heap"))?;
                let mut resource = None;
                self.device
                    .CreatePlacedResource(
                        &heap,
                        0,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut resource,
                    )
                    .map_err(|_| MemoryError::Backend("create placed texture"))?;
                (
                    resource.ok_or(MemoryError::Backend("null placed texture"))?,
                    heap,
                    info.SizeInBytes,
                )
            };
            reservation.allocated = Some(AllocatedBacking {
                heap_bytes,
                resource: PhysicalResource::Texture {
                    resource,
                    _heap: heap,
                },
            });
            self.committed = self.committed.saturating_add(size);
            self.heap_capacity = self.heap_capacity.saturating_add(heap_bytes);
            return Ok(());
        }
        let heap = create_buffer_heap(&self.device, HeapKind::Default, size, 1)
            .map_err(|_| MemoryError::Backend("create_buffer_heap"))?;
        let heap_bytes = heap.layout.heap_bytes;
        let resource = heap
            .place_buffer(0, size)
            .map_err(|_| MemoryError::Backend("create_placed_resource"))?;
        reservation.allocated = Some(AllocatedBacking {
            heap_bytes,
            resource: PhysicalResource::Buffer(resource),
        });
        self.committed = self.committed.saturating_add(size);
        self.heap_capacity = self.heap_capacity.saturating_add(heap_bytes);
        Ok(())
    }

    fn decommit(&mut self, id: BackingId, generation: Generation) -> Result<Bytes, MemoryError> {
        let size = self.validate(id, generation)?.size;
        let reservation = self
            .reservations
            .get_mut(&id)
            .expect("reservation validated above");
        if let Some(allocated) = reservation.allocated.take() {
            self.committed = self.committed.saturating_sub(size);
            self.heap_capacity = self.heap_capacity.saturating_sub(allocated.heap_bytes);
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
            heap_capacity: self.heap_capacity,
            committed_slack: self.heap_capacity.saturating_sub(self.committed),
            reusable_blocks: self.free.values().map(Vec::len).sum(),
            empty_heaps: 0,
            reclaimed: self.reclaimed,
            reused_blocks: self.reused_blocks,
        }
    }

    fn write_committed(
        &mut self,
        _id: BackingId,
        _generation: Generation,
        _offset: Bytes,
        _bytes: &[u8],
    ) -> Result<(), MemoryError> {
        // No CPU mirror exists for a default-heap D3D12 resource. Uploads are a
        // separate subsystem and must not be simulated here.
        Err(MemoryError::NotBacked)
    }

    fn committed_bytes_equal(
        &self,
        left: (BackingId, Generation),
        right: (BackingId, Generation),
    ) -> Result<bool, MemoryError> {
        self.validate(left.0, left.1)?;
        self.validate(right.0, right.1)?;
        // Without a verified readback, contents are unknown. Fail closed.
        Ok(false)
    }

    fn reclaim_empty_heaps(&mut self) -> Bytes {
        // Heaps are dropped synchronously by decommit/release; no empty heap
        // is retained by this provider.
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_lines_are_labeled_and_do_not_claim_savings() {
        let stats = BackingStats {
            reserved: 4,
            committed: 2,
            heap_capacity: 8,
            reclaimed: 1,
            ..Default::default()
        };
        let lines = report_stats_lines(&stats, 1);
        assert_eq!(lines.len(), 5);
        assert!(lines[0].contains("provider_reserved_bytes=4 class=measured"));
        assert!(lines[2].contains("provider_heap_capacity_bytes=8 class=derived"));
        assert!(lines[3].contains("provider_committed_resources=1 class=measured"));
        assert!(lines.iter().all(|line| !line.contains("saving")));
    }
}
