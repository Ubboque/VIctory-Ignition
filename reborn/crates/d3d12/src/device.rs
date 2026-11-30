//! Real DXGI adapter detection and `ID3D12Device` creation.

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_FLAGS,
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
    DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory4,
};

const MAX_ADAPTERS: u32 = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceError {
    pub operation: &'static str,
    pub detail: String,
}

impl DeviceError {
    pub(crate) fn new(operation: &'static str, error: impl core::fmt::Display) -> Self {
        Self {
            operation,
            detail: error.to_string(),
        }
    }
}

impl core::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}: {}", self.operation, self.detail)
    }
}

impl std::error::Error for DeviceError {}

/// Adapter facts reported by DXGI. These are measured driver/API values.
/// Memory fields are adapter capacities, not current allocation or VRAM usage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterInfo {
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_memory: u64,
    pub dedicated_system_memory: u64,
    pub shared_system_memory: u64,
    pub luid_low: u32,
    pub luid_high: u32,
    pub software: bool,
}

/// Device probe result. The feature level is the requested level that creation
/// accepted, not a measured maximum feature level.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceProbe {
    pub adapter_index: u32,
    pub adapter: AdapterInfo,
    pub node_count: u32,
    pub requested_feature_level: u32,
}

impl DeviceProbe {
    /// Emits labeled lines for raw evidence. Every value is measured from DXGI
    /// or D3D12; none is estimated or inferred.
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!("adapter_index={} class=measured", self.adapter_index),
            format!(
                "adapter_description={} class=measured",
                self.adapter.description
            ),
            format!(
                "adapter_vendor_id=0x{:08X} class=measured",
                self.adapter.vendor_id
            ),
            format!(
                "adapter_device_id=0x{:08X} class=measured",
                self.adapter.device_id
            ),
            format!(
                "dedicated_video_memory_bytes={} class=measured source=dxgi_adapter_desc1",
                self.adapter.dedicated_video_memory
            ),
            format!(
                "dedicated_system_memory_bytes={} class=measured source=dxgi_adapter_desc1",
                self.adapter.dedicated_system_memory
            ),
            format!(
                "shared_system_memory_bytes={} class=measured source=dxgi_adapter_desc1",
                self.adapter.shared_system_memory
            ),
            format!(
                "adapter_luid={:08X}:{:08X} class=measured",
                self.adapter.luid_high, self.adapter.luid_low
            ),
            format!("software_adapter={} class=measured", self.adapter.software),
            format!("device_node_count={} class=measured", self.node_count),
            format!(
                "accepted_feature_level=0x{:04X} class=measured source=requested-and-accepted",
                self.requested_feature_level
            ),
        ]
    }
}

/// One process-scoped DXGI video-memory segment. These are live OS accounting
/// values for this process, not total GPU usage and not adapter capacities.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoMemorySegment {
    pub budget: u64,
    pub current_usage: u64,
    pub available_for_reservation: u64,
    pub current_reservation: u64,
}

/// Current dedicated/local and shared/non-local video-memory accounting for
/// this process, obtained from `IDXGIAdapter3::QueryVideoMemoryInfo`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoMemorySample {
    pub dedicated: VideoMemorySegment,
    pub shared: VideoMemorySegment,
}

impl VideoMemorySample {
    /// Emits labeled lines for raw evidence. All values are measured OS
    /// accounting values for the probing process, not gameplay VRAM results.
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "dedicated_video_budget_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.dedicated.budget
            ),
            format!(
                "dedicated_video_current_usage_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.dedicated.current_usage
            ),
            format!(
                "dedicated_video_available_for_reservation_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.dedicated.available_for_reservation
            ),
            format!(
                "dedicated_video_current_reservation_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.dedicated.current_reservation
            ),
            format!(
                "shared_video_budget_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.shared.budget
            ),
            format!(
                "shared_video_current_usage_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.shared.current_usage
            ),
            format!(
                "shared_video_available_for_reservation_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.shared.available_for_reservation
            ),
            format!(
                "shared_video_current_reservation_bytes={} class=measured scope=process source=dxgi_query_video_memory_info",
                self.shared.current_reservation
            ),
        ]
    }
}

/// A real D3D12 device. Dropping this handle releases the device; the probe
/// never keeps a background thread or a persistent process-wide device.
pub struct RealDevice {
    pub device: ID3D12Device,
    pub adapter3: IDXGIAdapter3,
    pub info: DeviceProbe,
}

impl RealDevice {
    /// Queries current process-scoped video-memory accounting. No allocation,
    /// wait, game launch, or settings change occurs here.
    pub fn query_video_memory(&self) -> Result<VideoMemorySample, DeviceError> {
        let mut dedicated = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe {
            self.adapter3
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut dedicated)
                .map_err(|error| DeviceError::new("QueryVideoMemoryInfo(local)", error))?;
            self.adapter3
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .map_err(|error| DeviceError::new("QueryVideoMemoryInfo(shared)", error))?;
        }
        let segment = |info: &DXGI_QUERY_VIDEO_MEMORY_INFO| VideoMemorySegment {
            budget: info.Budget,
            current_usage: info.CurrentUsage,
            available_for_reservation: info.AvailableForReservation,
            current_reservation: info.CurrentReservation,
        };
        Ok(VideoMemorySample {
            dedicated: segment(&dedicated),
            shared: segment(&shared),
        })
    }
}

/// Creates a device on the first non-software DXGI adapter that accepts
/// D3D_FEATURE_LEVEL_12_0. A software adapter never satisfies this probe.
pub fn detect_device() -> Result<RealDevice, DeviceError> {
    let mut last_failure: Option<DeviceError> = None;
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))
            .map_err(|error| DeviceError::new("CreateDXGIFactory2", error))?;
        for index in 0..MAX_ADAPTERS {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            let desc = adapter
                .GetDesc1()
                .map_err(|error| DeviceError::new("IDXGIAdapter1::GetDesc1", error))?;
            let software = desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
            if software {
                continue;
            }
            let mut device: Option<ID3D12Device> = None;
            if let Err(error) = D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) {
                last_failure = Some(DeviceError::new("D3D12CreateDevice", error));
                continue;
            }
            let device = device.ok_or_else(|| {
                DeviceError::new("D3D12CreateDevice", "device handle was not returned")
            })?;
            let luid = device.GetAdapterLuid();
            let adapter3: IDXGIAdapter3 = factory
                .EnumAdapterByLuid(luid)
                .map_err(|error| DeviceError::new("IDXGIFactory4::EnumAdapterByLuid", error))?;
            let info = DeviceProbe {
                adapter_index: index,
                adapter: AdapterInfo {
                    description: String::from_utf16_lossy(&desc.Description)
                        .trim_end_matches('\0')
                        .to_string(),
                    vendor_id: desc.VendorId,
                    device_id: desc.DeviceId,
                    dedicated_video_memory: desc.DedicatedVideoMemory as u64,
                    dedicated_system_memory: desc.DedicatedSystemMemory as u64,
                    shared_system_memory: desc.SharedSystemMemory as u64,
                    luid_low: luid.LowPart,
                    luid_high: luid.HighPart as u32,
                    software,
                },
                node_count: device.GetNodeCount(),
                requested_feature_level: 0x1200,
            };
            return Ok(RealDevice {
                device,
                adapter3,
                info,
            });
        }
    }
    Err(last_failure.unwrap_or_else(|| {
        DeviceError::new("detect_device", "no non-software DXGI adapter was found")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe() -> DeviceProbe {
        DeviceProbe {
            adapter_index: 0,
            adapter: AdapterInfo {
                description: "Test Adapter".into(),
                vendor_id: 0x10DE,
                device_id: 0x2484,
                dedicated_video_memory: 12 * 1024 * 1024 * 1024,
                dedicated_system_memory: 0,
                shared_system_memory: 8 * 1024 * 1024 * 1024,
                luid_low: 7,
                luid_high: 0,
                software: false,
            },
            node_count: 1,
            requested_feature_level: 0x1200,
        }
    }

    #[test]
    fn report_labels_every_value_as_measured() {
        let lines = probe().report_lines();
        assert_eq!(lines.len(), 11);
        assert!(lines.iter().all(|line| line.contains("class=measured")));
        assert!(lines.iter().any(|line| line.contains(
            "dedicated_video_memory_bytes=12884901888 class=measured source=dxgi_adapter_desc1"
        )));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("adapter_vendor_id=0x000010DE"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("device_node_count=1"))
        );
    }

    #[test]
    fn adapter_capacities_are_not_current_usage() {
        let probe = probe();
        // The report states source and class, never a usage or free claim.
        assert!(
            probe
                .report_lines()
                .iter()
                .all(|line| !line.contains("used="))
        );
        assert_eq!(
            probe.adapter.dedicated_video_memory,
            12 * 1024 * 1024 * 1024
        );
    }

    fn memory_sample() -> VideoMemorySample {
        let segment = VideoMemorySegment {
            budget: 10 * 1024 * 1024 * 1024,
            current_usage: 512 * 1024 * 1024,
            available_for_reservation: 9 * 1024 * 1024 * 1024,
            current_reservation: 0,
        };
        VideoMemorySample {
            dedicated: segment,
            shared: segment,
        }
    }

    #[test]
    fn video_memory_report_is_process_scoped_and_measured() {
        let lines = memory_sample().report_lines();
        assert_eq!(lines.len(), 8);
        assert!(
            lines
                .iter()
                .all(|line| line.contains("class=measured scope=process"))
        );
        assert!(
            lines
                .iter()
                .all(|line| line.contains("source=dxgi_query_video_memory_info"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("dedicated_video_current_usage_bytes=536870912"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("shared_video_current_usage_bytes=536870912"))
        );
    }

    #[test]
    fn video_memory_report_never_claims_savings_or_total_gpu_usage() {
        let lines = memory_sample().report_lines();
        assert!(lines.iter().all(|line| !line.contains("saving")));
        assert!(lines.iter().all(|line| !line.contains("free=")));
        assert!(lines.iter().all(|line| !line.contains("total_gpu")));
    }

    #[test]
    fn device_error_keeps_operation_and_detail() {
        let error = DeviceError::new("probe", "detail");
        assert_eq!(error.operation, "probe");
        assert_eq!(error.to_string(), "probe: detail");
    }
}
