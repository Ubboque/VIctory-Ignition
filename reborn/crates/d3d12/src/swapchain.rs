//! Standalone DXGI swap-chain creation with probe-held back-buffer handles.
//!
//! This module creates a hidden Win32 window and a real flip-discard swap chain
//! on a real D3D12 command queue. It never presents, records command lists,
//! renders, connects Streamline/FSR, or interacts with a game process. The
//! swap chain owns its back-buffer resources; the probe holds COM references
//! obtained with `GetBuffer` only for measurement and drops them on release.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_FRAME_STATISTICS, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory4, IDXGISwapChain3,
};
use windows::Win32::System::Performance::QueryPerformanceFrequency;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DestroyWindow, DispatchMessageW, IsWindow, MSG, PM_REMOVE,
    PeekMessageW, SW_SHOW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
    WS_POPUP,
};
use windows::core::{Interface, w};

use crate::{DeviceError, RealCommandQueue};

/// Hidden window used only as the HWND target for the probe swap chain.
pub struct ProbeWindow(HWND);

impl ProbeWindow {
    pub fn as_hwnd(&self) -> HWND {
        self.0
    }

    /// Bounded desktop event service, outside registry/queue locks. A closed
    /// window is reported to the application, never treated as a valid frame.
    pub fn poll_events(&self) -> bool {
        unsafe {
            let mut message = MSG::default();
            for _ in 0..256 {
                if !PeekMessageW(&mut message, Some(self.0), 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            IsWindow(Some(self.0)).as_bool()
        }
    }
}

impl Drop for ProbeWindow {
    fn drop(&mut self) {
        // SAFETY: this handle was created by `create_probe_window` and is
        // destroyed exactly once when the probe window is dropped.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// Creates a hidden top-level window. It is never shown or message-pumped.
pub fn create_probe_window(width: u32, height: u32) -> Result<ProbeWindow, DeviceError> {
    // SAFETY: `STATIC` is a system window class, and the created window is
    // owned by `ProbeWindow` and destroyed on drop.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Victory Reborn swap-chain probe"),
            WS_POPUP,
            0,
            0,
            width as i32,
            height as i32,
            None,
            None,
            None,
            None,
        )
    }
    .map_err(|error| DeviceError::new("CreateWindowExW(hidden swap-chain probe)", error))?;
    Ok(ProbeWindow(hwnd))
}

/// Visible standalone application target. No placeholder scene is drawn.
pub fn create_application_window(width: u32, height: u32) -> Result<ProbeWindow, DeviceError> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    };
    // SAFETY: local rectangle and system STATIC class. Lifetime belongs to the
    // returned window; the application services its messages on this thread.
    unsafe {
        AdjustWindowRectEx(&mut rect, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0))
            .map_err(|e| DeviceError::new("AdjustWindowRectEx", e))?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Victory Reborn"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| DeviceError::new("CreateWindowExW(application)", e))?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        Ok(ProbeWindow(hwnd))
    }
}

/// Classified facts extracted from the live DXGI and D3D12 objects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SwapChainReport {
    pub width: u32,
    pub height: u32,
    pub format_ordinal: i32,
    pub sample_count: u32,
    pub sample_quality: u32,
    pub buffer_usage_ordinal: u32,
    pub buffer_count: u32,
    pub scaling_ordinal: i32,
    pub swap_effect_ordinal: i32,
    pub alpha_mode_ordinal: i32,
    pub flags: u32,
    pub back_buffer_count: usize,
    pub current_back_buffer_index: u32,
    pub back_buffer_width: u64,
    pub back_buffer_height: u32,
    pub back_buffer_format_ordinal: i32,
}

impl SwapChainReport {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "swap_chain_width={} class=measured source=dxgi_swap_chain_desc1",
                self.width
            ),
            format!(
                "swap_chain_height={} class=measured source=dxgi_swap_chain_desc1",
                self.height
            ),
            format!(
                "swap_chain_format_ordinal={} class=measured source=dxgi_swap_chain_desc1",
                self.format_ordinal
            ),
            format!(
                "swap_chain_sample_count={} class=measured source=dxgi_swap_chain_desc1",
                self.sample_count
            ),
            format!(
                "swap_chain_sample_quality={} class=measured source=dxgi_swap_chain_desc1",
                self.sample_quality
            ),
            format!(
                "swap_chain_buffer_usage_ordinal={} class=measured source=dxgi_swap_chain_desc1",
                self.buffer_usage_ordinal
            ),
            format!(
                "swap_chain_buffer_count={} class=measured source=dxgi_swap_chain_desc1",
                self.buffer_count
            ),
            format!(
                "swap_chain_scaling_ordinal={} class=measured source=dxgi_swap_chain_desc1",
                self.scaling_ordinal
            ),
            format!(
                "swap_chain_swap_effect_ordinal={} class=measured source=dxgi_swap_chain_desc1",
                self.swap_effect_ordinal
            ),
            format!(
                "swap_chain_alpha_mode_ordinal={} class=measured source=dxgi_swap_chain_desc1",
                self.alpha_mode_ordinal
            ),
            format!(
                "swap_chain_flags={} class=measured source=dxgi_swap_chain_desc1",
                self.flags
            ),
            format!(
                "back_buffer_handles={} class=measured source=idxgiswapchain_getbuffer",
                self.back_buffer_count
            ),
            format!(
                "current_back_buffer_index={} class=measured source=idxgiswapchain3_getcurrentbackbufferindex",
                self.current_back_buffer_index
            ),
            format!(
                "back_buffer_width={} class=measured source=d3d12_resource_desc",
                self.back_buffer_width
            ),
            format!(
                "back_buffer_height={} class=measured source=d3d12_resource_desc",
                self.back_buffer_height
            ),
            format!(
                "back_buffer_format_ordinal={} class=measured source=d3d12_resource_desc",
                self.back_buffer_format_ordinal
            ),
        ]
    }
}

/// Classified DXGI frame statistics for one standalone swap chain. These are
/// counters from `IDXGISwapChain::GetFrameStatistics`, not game frames,
/// Streamline/FSR output, or proof that a hidden window was visible.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameStatisticsSample {
    pub present_count: u32,
    pub present_refresh_count: u32,
    pub sync_refresh_count: u32,
    pub sync_qpc_time: i64,
    pub sync_gpu_time: i64,
    pub qpc_frequency_hz: i64,
}

impl FrameStatisticsSample {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "dxgi_frame_stats_qpc_frequency_hz={} class=measured source=query-performance-frequency",
                self.qpc_frequency_hz
            ),
            format!(
                "dxgi_frame_stats_present_count={} class=measured source=dxgi_swap_chain_get_frame_statistics",
                self.present_count
            ),
            format!(
                "dxgi_frame_stats_present_refresh_count={} class=measured source=dxgi_swap_chain_get_frame_statistics",
                self.present_refresh_count
            ),
            format!(
                "dxgi_frame_stats_sync_refresh_count={} class=measured source=dxgi_swap_chain_get_frame_statistics",
                self.sync_refresh_count
            ),
            format!(
                "dxgi_frame_stats_sync_qpc_time={} class=measured source=dxgi_swap_chain_get_frame_statistics",
                self.sync_qpc_time
            ),
            format!(
                "dxgi_frame_stats_sync_gpu_time_reserved={} class=measured source=dxgi_swap_chain_get_frame_statistics-not-gpu-timing",
                self.sync_gpu_time
            ),
        ]
    }
}

/// A live swap chain and one held reference per back buffer. Dropping this
/// struct drops the held references and then the swap chain; the probe window
/// must outlive it.
pub struct SwapChainProbe {
    back_buffers: Vec<ID3D12Resource>,
    swap_chain: IDXGISwapChain3,
    report: SwapChainReport,
}

impl SwapChainProbe {
    pub fn report(&self) -> SwapChainReport {
        self.report
    }

    pub fn held_back_buffer_count(&self) -> usize {
        self.back_buffers.len()
    }

    pub(crate) fn swap_chain(&self) -> &IDXGISwapChain3 {
        &self.swap_chain
    }

    /// Reads this swap chain's DXGI frame counters. A failure or all-zero
    /// counters must leave derived display timing unavailable; this method only
    /// exposes the raw measurement.
    pub fn frame_statistics(&self) -> Result<FrameStatisticsSample, DeviceError> {
        let mut stats = DXGI_FRAME_STATISTICS::default();
        let mut qpc_frequency_hz = 0;
        // SAFETY: a valid out-parameter for the system counter frequency.
        unsafe { QueryPerformanceFrequency(&mut qpc_frequency_hz) }
            .map_err(|error| DeviceError::new("QueryPerformanceFrequency", error))?;
        // SAFETY: `stats` is a valid out-parameter and the swap chain is live.
        unsafe { self.swap_chain.GetFrameStatistics(&mut stats) }
            .map_err(|error| DeviceError::new("IDXGISwapChain::GetFrameStatistics", error))?;
        Ok(FrameStatisticsSample {
            present_count: stats.PresentCount,
            present_refresh_count: stats.PresentRefreshCount,
            sync_refresh_count: stats.SyncRefreshCount,
            sync_qpc_time: stats.SyncQPCTime,
            sync_gpu_time: stats.SyncGPUTime,
            qpc_frequency_hz,
        })
    }

    pub fn report_lines(&self) -> Vec<String> {
        let mut lines = self.report.report_lines();
        lines.extend([
            "back_buffer_ownership=swap-chain-owned; probe-holds-com-references class=contract"
                .to_string(),
            "render_target_views_at_creation=0 class=fact".to_string(),
            "present_calls_at_creation=0 class=fact".to_string(),
            "submitted_command_lists_at_creation=0 class=fact".to_string(),
        ]);
        lines
    }
}

fn resource_report(resource: &ID3D12Resource) -> (u64, u32, i32) {
    // SAFETY: `resource` is a live COM resource handle returned by GetBuffer.
    let desc: D3D12_RESOURCE_DESC = unsafe { resource.GetDesc() };
    (desc.Width, desc.Height, desc.Format.0)
}

/// Creates one flip-discard swap chain on `queue` and captures all back-buffer
/// handles. No present, render target view, or command submission is performed.
pub fn create_swap_chain(
    window: &ProbeWindow,
    queue: &RealCommandQueue,
    width: u32,
    height: u32,
    buffer_count: u32,
) -> Result<SwapChainProbe, DeviceError> {
    if width == 0 || height == 0 || buffer_count == 0 {
        return Err(DeviceError::new(
            "create_swap_chain",
            "width, height, and buffer count must be non-zero",
        ));
    }

    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }
        .map_err(|error| DeviceError::new("CreateDXGIFactory2", error))?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: buffer_count,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        ..Default::default()
    };
    let swap_chain: IDXGISwapChain3 = unsafe {
        factory.CreateSwapChainForHwnd(queue.queue(), window.as_hwnd(), &desc, None, None)
    }
    .map_err(|error| DeviceError::new("CreateSwapChainForHwnd", error))?
    .cast()
    .map_err(|error| DeviceError::new("cast swap chain to IDXGISwapChain3", error))?;

    let mut back_buffers = Vec::with_capacity(usize::try_from(buffer_count).unwrap_or(usize::MAX));
    for index in 0..buffer_count {
        let resource: ID3D12Resource = unsafe { swap_chain.GetBuffer(index) }
            .map_err(|error| DeviceError::new("IDXGISwapChain::GetBuffer", error))?;
        back_buffers.push(resource);
    }
    let first = back_buffers
        .first()
        .ok_or_else(|| DeviceError::new("create_swap_chain", "no back-buffer handles returned"))?;
    let (back_buffer_width, back_buffer_height, back_buffer_format_ordinal) =
        resource_report(first);
    let current_index = unsafe { swap_chain.GetCurrentBackBufferIndex() };
    if current_index >= buffer_count {
        return Err(DeviceError::new(
            "GetCurrentBackBufferIndex",
            "DXGI returned an index outside the requested buffer count",
        ));
    }

    let actual: DXGI_SWAP_CHAIN_DESC1 =
        unsafe { swap_chain.GetDesc1() }.map_err(|error| DeviceError::new("GetDesc1", error))?;
    let report = SwapChainReport {
        width: actual.Width,
        height: actual.Height,
        format_ordinal: actual.Format.0,
        sample_count: actual.SampleDesc.Count,
        sample_quality: actual.SampleDesc.Quality,
        buffer_usage_ordinal: actual.BufferUsage.0,
        buffer_count: actual.BufferCount,
        scaling_ordinal: actual.Scaling.0,
        swap_effect_ordinal: actual.SwapEffect.0,
        alpha_mode_ordinal: actual.AlphaMode.0,
        flags: actual.Flags,
        back_buffer_count: back_buffers.len(),
        current_back_buffer_index: current_index,
        back_buffer_width,
        back_buffer_height,
        back_buffer_format_ordinal,
    };

    Ok(SwapChainProbe {
        back_buffers,
        swap_chain,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_chain_report_is_labeled_and_does_not_claim_present_or_frames() {
        let report = SwapChainReport {
            width: 64,
            height: 64,
            format_ordinal: 28,
            sample_count: 1,
            sample_quality: 0,
            buffer_usage_ordinal: 16,
            buffer_count: 2,
            scaling_ordinal: 1,
            swap_effect_ordinal: 4,
            alpha_mode_ordinal: 0,
            flags: 0,
            back_buffer_count: 2,
            current_back_buffer_index: 0,
            back_buffer_width: 64,
            back_buffer_height: 64,
            back_buffer_format_ordinal: 28,
        };
        let lines = report.report_lines();
        assert_eq!(lines.len(), 16);
        assert!(lines[0].contains("swap_chain_width=64 class=measured"));
        assert!(lines[11].contains("back_buffer_handles=2 class=measured"));
        assert!(lines.iter().all(|line| !line.contains("fps")));
    }
}
