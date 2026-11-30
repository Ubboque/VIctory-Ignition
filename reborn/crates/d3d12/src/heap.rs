//! Real D3D12 heap-backed buffer allocation.
//!
//! This module creates actual `ID3D12Heap` and `ID3D12Resource` objects. It
//! does not create a game process, swap chain, command queue, or shader work.
//! Heap sharing here means multiple placed resources in one real heap; it is
//! not content deduplication and never proves byte equality.

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATES, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
    ID3D12Device, ID3D12Heap, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use crate::DeviceError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeapKind {
    Default,
}

impl HeapKind {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
        }
    }
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    if alignment <= 1 {
        return Some(value);
    }
    let remainder = value % alignment;
    if remainder == 0 {
        return Some(value);
    }
    value.checked_add(alignment - remainder)
}

pub(crate) fn buffer_desc(bytes: u64) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: Default::default(),
        ..Default::default()
    }
}

/// Derived placement layout. `allocation_size` and `alignment` come from
/// `GetResourceAllocationInfo`; the stride and heap size are derived from those
/// device-reported values and the caller's buffer count.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeapLayout {
    pub allocation_size: u64,
    pub alignment: u64,
    pub stride: u64,
    pub heap_bytes: u64,
    pub buffer_count: usize,
}

impl HeapLayout {
    pub fn derive(
        requested_bytes: u64,
        buffer_count: usize,
        allocation_size: u64,
        alignment: u64,
    ) -> Result<Self, DeviceError> {
        if requested_bytes == 0 || buffer_count == 0 {
            return Err(DeviceError::new(
                "HeapLayout::derive",
                "bytes and buffer count must be non-zero",
            ));
        }
        if allocation_size == 0 || allocation_size == u64::MAX {
            return Err(DeviceError::new(
                "HeapLayout::derive",
                "D3D12 returned an unusable allocation size",
            ));
        }
        let alignment = alignment.max(1);
        let stride = align_up(allocation_size, alignment)
            .ok_or_else(|| DeviceError::new("HeapLayout::derive", "aligned stride overflowed"))?;
        let count = u64::try_from(buffer_count)
            .map_err(|_| DeviceError::new("HeapLayout::derive", "buffer count exceeds u64"))?;
        let heap_bytes = stride
            .checked_mul(count)
            .ok_or_else(|| DeviceError::new("HeapLayout::derive", "heap size overflowed"))?;
        Ok(Self {
            allocation_size,
            alignment,
            stride,
            heap_bytes,
            buffer_count,
        })
    }

    /// Emits layout lines with explicit evidence classes. Device-reported
    /// fields are measured; stride and total heap size are derived.
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "resource_allocation_size_bytes={} class=measured source=d3d12_get_resource_allocation_info",
                self.allocation_size
            ),
            format!(
                "resource_alignment_bytes={} class=measured source=d3d12_get_resource_allocation_info",
                self.alignment
            ),
            format!(
                "placed_buffer_stride_bytes={} class=derived source=allocation_size_and_alignment",
                self.stride
            ),
            format!(
                "requested_buffer_count={} class=derived source=caller-request-and-layout",
                self.buffer_count
            ),
            format!(
                "heap_size_bytes={} class=derived source=stride_times_buffer_count",
                self.heap_bytes
            ),
        ]
    }
}

/// A real D3D12 heap. The heap handle is kept live by every placed resource
/// created from it.
pub struct RealHeap {
    pub device: ID3D12Device,
    pub heap: ID3D12Heap,
    pub kind: HeapKind,
    pub layout: HeapLayout,
}

impl RealHeap {
    /// Places a buffer in the common state at an aligned offset. No content
    /// equality is implied when several buffers share this heap.
    pub fn place_buffer(&self, offset: u64, bytes: u64) -> Result<PlacedBuffer, DeviceError> {
        self.place_buffer_with_state(offset, bytes, D3D12_RESOURCE_STATE_COMMON)
    }

    /// Places a buffer with an explicit initial state. Upload probes use
    /// `COPY_DEST`; ordinary registry backing uses the common state.
    pub fn place_buffer_with_state(
        &self,
        offset: u64,
        bytes: u64,
        initial_state: D3D12_RESOURCE_STATES,
    ) -> Result<PlacedBuffer, DeviceError> {
        if bytes == 0 || bytes > self.layout.stride {
            return Err(DeviceError::new(
                "RealHeap::place_buffer",
                "buffer size is outside the derived stride",
            ));
        }
        if !offset.is_multiple_of(self.layout.alignment) {
            return Err(DeviceError::new(
                "RealHeap::place_buffer",
                "offset is not aligned for this heap layout",
            ));
        }
        let end = offset.checked_add(bytes).ok_or_else(|| {
            DeviceError::new("RealHeap::place_buffer", "resource range overflowed")
        })?;
        if end > self.layout.heap_bytes {
            return Err(DeviceError::new(
                "RealHeap::place_buffer",
                "resource range exceeds the heap",
            ));
        }
        let mut resource: Option<ID3D12Resource> = None;
        unsafe {
            self.device.CreatePlacedResource(
                &self.heap,
                offset,
                &buffer_desc(bytes),
                initial_state,
                None,
                &mut resource,
            )
        }
        .map_err(|error| DeviceError::new("CreatePlacedResource", error))?;
        let resource = resource.ok_or_else(|| {
            DeviceError::new("CreatePlacedResource", "resource handle was not returned")
        })?;
        Ok(PlacedBuffer {
            _heap: self.heap.clone(),
            resource,
            bytes,
            offset,
        })
    }

    pub fn report_lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "heap_kind={} class=policy-input",
            self.kind.label()
        )];
        lines.extend(self.layout.report_lines());
        lines
    }
}

/// A real placed buffer. The heap field is deliberately kept alive here so a
/// resource cannot outlive the heap that backs it.
pub struct PlacedBuffer {
    pub resource: ID3D12Resource,
    pub(crate) _heap: ID3D12Heap,
    pub bytes: u64,
    pub offset: u64,
}

/// Creates a real D3D12 heap and returns its derived layout. Memory commitment
/// must be confirmed separately with process-scoped DXGI queries.
pub fn create_buffer_heap(
    device: &ID3D12Device,
    kind: HeapKind,
    requested_bytes: u64,
    buffer_count: usize,
) -> Result<RealHeap, DeviceError> {
    let desc = buffer_desc(requested_bytes);
    let info = unsafe { device.GetResourceAllocationInfo(0, &[desc]) };
    let layout = HeapLayout::derive(
        requested_bytes,
        buffer_count,
        info.SizeInBytes,
        info.Alignment,
    )?;
    let heap_desc = D3D12_HEAP_DESC {
        SizeInBytes: layout.heap_bytes,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: match kind {
                HeapKind::Default => D3D12_HEAP_TYPE_DEFAULT,
            },
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    unsafe { device.CreateHeap(&heap_desc, &mut heap) }
        .map_err(|error| DeviceError::new("CreateHeap", error))?;
    let heap =
        heap.ok_or_else(|| DeviceError::new("CreateHeap", "heap handle was not returned"))?;
    Ok(RealHeap {
        device: device.clone(),
        heap,
        kind,
        layout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_up_uses_device_alignment() {
        assert_eq!(align_up(100, 64), Some(128));
        assert_eq!(align_up(128, 64), Some(128));
        assert_eq!(align_up(0, 64), Some(0));
        assert_eq!(align_up(1, 1), Some(1));
    }

    #[test]
    fn layout_derivation_is_bounded_and_labeled() {
        let layout = HeapLayout::derive(1024, 4, 1024, 64).expect("layout");
        assert_eq!(layout.stride, 1024);
        assert_eq!(layout.heap_bytes, 4096);
        let lines = layout.report_lines();
        assert_eq!(lines.len(), 5);
        assert!(lines[0].contains("class=measured source=d3d12_get_resource_allocation_info"));
        assert!(lines[2].contains("class=derived source=allocation_size_and_alignment"));
        assert!(lines[4].contains("heap_size_bytes=4096"));
    }

    #[test]
    fn layout_rejects_zero_and_invalid_inputs() {
        assert!(HeapLayout::derive(0, 1, 1024, 64).is_err());
        assert!(HeapLayout::derive(1024, 0, 1024, 64).is_err());
        assert!(HeapLayout::derive(1024, 1, u64::MAX, 64).is_err());
        assert!(HeapLayout::derive(u64::MAX, 2, u64::MAX, 64).is_err());
    }
}
