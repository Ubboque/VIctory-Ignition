//! Probe-local timestamp resources. Never a second resource registry or a
//! device-wide utilisation measurement. Mapping requires the producing fence.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use crate::{DeviceError, QueueKind, RealCommandQueue};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueTimestampSample {
    pub begin: u64,
    pub end: u64,
    pub frequency_hz: u64,
}

/// One reusable query pair and 16-byte readback, owned by the present session.
/// No resource is published into the registry and no wait occurs here.
pub(crate) struct TimestampProbe {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
}

impl TimestampProbe {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Self, DeviceError> {
        let mut heap = None;
        let mut readback = None;
        // SAFETY: valid descriptors and local out-parameters.
        unsafe {
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: 2,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .map_err(|e| DeviceError::new("CreateQueryHeap(present timestamps)", e))?;
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_READBACK,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 16,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut readback,
                )
                .map_err(|e| DeviceError::new("CreateCommittedResource(timestamp readback)", e))?;
        }
        Ok(Self {
            heap: heap.ok_or_else(|| DeviceError::new("timestamp heap", "null object"))?,
            readback: readback
                .ok_or_else(|| DeviceError::new("timestamp readback", "null object"))?,
        })
    }

    pub(crate) fn begin(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: session owns an open direct list and the query pair.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0) };
    }

    pub(crate) fn end(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: two valid slots, 16-byte buffer, no reuse until fence completion.
        unsafe {
            list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(
                &self.heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                0,
                2,
                &self.readback,
                0,
            );
        }
    }

    pub(crate) fn read_after(
        &self,
        queue: &RealCommandQueue,
        serial: u64,
    ) -> Result<QueueTimestampSample, DeviceError> {
        if queue.kind() != QueueKind::Graphics || queue.completed_value()? < serial {
            return Err(DeviceError::new(
                "timestamp readback",
                "producing graphics fence is not complete",
            ));
        }
        // SAFETY: queries are complete on this queue, which supports timestamps.
        let frequency_hz = unsafe { queue.queue().GetTimestampFrequency() }
            .map_err(|e| DeviceError::new("GetTimestampFrequency(graphics)", e))?;
        if frequency_hz == 0 {
            return Err(DeviceError::new(
                "timestamp readback",
                "zero timestamp frequency",
            ));
        }
        let mut data = std::ptr::null_mut();
        // SAFETY: completed 16-byte buffer; mapping is read only and unmapped.
        let (begin, end) = unsafe {
            self.readback
                .Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut data))
                .map_err(|e| DeviceError::new("Map(timestamp readback)", e))?;
            if data.is_null() {
                self.readback
                    .Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                return Err(DeviceError::new("Map(timestamp readback)", "null mapping"));
            }
            let values = std::slice::from_raw_parts(data.cast::<u64>(), 2);
            let result = (values[0], values[1]);
            self.readback
                .Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            result
        };
        if begin == 0 || end < begin {
            return Err(DeviceError::new(
                "timestamp readback",
                "zero or reversed GPU timestamps",
            ));
        }
        Ok(QueueTimestampSample {
            begin,
            end,
            frequency_hz,
        })
    }
}
