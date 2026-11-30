//! Standalone render-target clear and real DXGI presentation probe.
//!
//! This module creates an RTV heap for the swap-chain back buffers, records a
//! direct command list that clears each current back buffer, waits on the
//! graphics queue's own fence, and calls `Present`. It is not a game path: no
//! shaders, textures, frame generation, Streamline proxy, settings, or
//! readiness marker is involved.

use std::{
    mem::ManuallyDrop,
    time::{Duration, Instant},
};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_DESC,
    D3D12_DESCRIPTOR_HEAP_FLAG_NONE, D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
    D3D12_RESOURCE_TRANSITION_BARRIER, ID3D12CommandAllocator, ID3D12CommandList,
    ID3D12DescriptorHeap, ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::DXGI_PRESENT;
use windows::core::Interface;

use crate::{DeviceError, QueueKind, RealCommandQueue, SwapChainProbe, WaitResult};

/// Measured result of a standalone clear/present sequence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentProbe {
    pub frames_presented: usize,
    pub command_lists_submitted: usize,
    pub fence_value: u64,
    pub fence_observed: u64,
    pub frame_interval_min_ms: f64,
    pub frame_interval_mean_ms: f64,
    pub frame_interval_p95_ms: f64,
    pub frame_interval_max_ms: f64,
    pub present_wall_mean_ms: f64,
    pub present_wall_p95_ms: f64,
    pub frame_cpu_wall_mean_ms: f64,
    pub frame_cpu_wall_p95_ms: f64,
}

impl PresentProbe {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "present_frames={} class=measured source=successful_present_calls",
                self.frames_presented
            ),
            format!(
                "submitted_command_lists={} class=measured source=executecommandlists_calls",
                self.command_lists_submitted
            ),
            format!("present_fence_value={} class=measured", self.fence_value),
            format!(
                "present_fence_observed={} class=measured source=get_completed_value",
                self.fence_observed
            ),
            format!(
                "frame_interval_min_ms={:.3} class=measured source=std_instant",
                self.frame_interval_min_ms
            ),
            format!(
                "frame_interval_mean_ms={:.3} class=measured source=std_instant",
                self.frame_interval_mean_ms
            ),
            format!(
                "frame_interval_p95_ms={:.3} class=measured source=std_instant",
                self.frame_interval_p95_ms
            ),
            format!(
                "frame_interval_max_ms={:.3} class=measured source=std_instant",
                self.frame_interval_max_ms
            ),
            format!(
                "present_wall_mean_ms={:.3} class=measured source=std_instant",
                self.present_wall_mean_ms
            ),
            format!(
                "present_wall_p95_ms={:.3} class=measured source=std_instant",
                self.present_wall_p95_ms
            ),
            format!(
                "frame_cpu_wall_mean_ms={:.3} class=measured source=std_instant",
                self.frame_cpu_wall_mean_ms
            ),
            format!(
                "frame_cpu_wall_p95_ms={:.3} class=measured source=std_instant",
                self.frame_cpu_wall_p95_ms
            ),
            format!(
                "derived_present_rate_hz={:.3} class=derived source=1000_over_mean_frame_interval",
                1000.0 / self.frame_interval_mean_ms
            ),
            "presentation_scope=standalone-hidden-window class=contract".to_string(),
            "gameplay_fps_claim=false class=contract".to_string(),
        ]
    }
}

/// One correlated native present request. `fence_value` belongs to the
/// graphics queue, never to the submission queue that produced the native
/// FrameLoop fence. `native_frame` only correlates the present with a
/// previously accepted native frame; it is not a game frame claim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentFrameRequest {
    pub native_frame: u64,
    pub fence_value: u64,
    pub clear_color: [f32; 4],
    pub timeout: Duration,
}

/// Measured result of one standalone clear/present call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentFrameReceipt {
    pub native_frame: u64,
    pub back_buffer_index: u32,
    pub fence_value: u64,
    pub fence_observed: u64,
    pub present_wall_ms: f64,
    pub frame_cpu_wall_ms: f64,
    pub gpu_timestamps: Option<crate::QueueTimestampSample>,
}

impl PresentFrameReceipt {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!(
                "present_native_frame={} class=contract source=caller-frame-correlation",
                self.native_frame
            ),
            format!(
                "present_back_buffer_index={} class=measured source=getcurrentbackbufferindex",
                self.back_buffer_index
            ),
            format!(
                "present_fence_value={} class=measured source=graphics_queue_signal",
                self.fence_value
            ),
            format!(
                "present_fence_observed={} class=measured source=get_completed_value",
                self.fence_observed
            ),
            "present_fence_queue=graphics class=contract".to_string(),
            format!(
                "present_single_wall_ms={:.3} class=measured source=std_instant",
                self.present_wall_ms
            ),
            format!(
                "present_single_frame_cpu_wall_ms={:.3} class=measured source=std_instant",
                self.frame_cpu_wall_ms
            ),
            "present_call_returned=true class=measured source=present-hresult-ok".to_string(),
            "present_actual_displayed_frames=unavailable class=unavailable".to_string(),
            "present_gameplay_fps_claim=false class=contract".to_string(),
        ]
    }
}

/// Reusable standalone RTV heap, allocator, and command list for one native
/// present at a time. It holds no swap-chain back-buffer ownership: those
/// resources remain swap-chain-owned. Displayed/FG proxy intents never enter
/// this session, so they cannot signal the graphics queue or become presents.
pub struct StandalonePresentSession {
    producing_queue: Option<windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue>,
    timing: Option<crate::timing::TimestampProbe>,
    timing_error: Option<DeviceError>,
    // Retained to keep the RTV descriptors valid for the reusable command list.
    _rtv_heap: ID3D12DescriptorHeap,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    command_list: ID3D12CommandList,
    rtv_start: D3D12_CPU_DESCRIPTOR_HANDLE,
    rtv_increment: usize,
    buffer_count: u32,
    present_calls: u64,
    last_native_frame: Option<u64>,
    last_fence_value: Option<u64>,
}

impl StandalonePresentSession {
    /// Creates the per-back-buffer RTVs and one reusable direct command list.
    /// No work is submitted and no present is called.
    pub fn new(device: &ID3D12Device, swap_chain: &SwapChainProbe) -> Result<Self, DeviceError> {
        let buffer_count = swap_chain.report().buffer_count;
        if buffer_count == 0 {
            return Err(DeviceError::new(
                "StandalonePresentSession::new",
                "swap chain reported zero back buffers",
            ));
        }
        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: buffer_count,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .map_err(|error| DeviceError::new("CreateDescriptorHeap(RTV)", error))?;
        let increment =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) }
                as usize;
        let start = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        for index in 0..buffer_count {
            let resource: ID3D12Resource = unsafe { swap_chain.swap_chain().GetBuffer(index) }
                .map_err(|error| DeviceError::new("IDXGISwapChain::GetBuffer(rtv)", error))?;
            let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + usize::try_from(index).unwrap_or(usize::MAX) * increment,
            };
            unsafe { device.CreateRenderTargetView(&resource, None, handle) };
        }

        let allocator: ID3D12CommandAllocator =
            unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                .map_err(|error| DeviceError::new("CreateCommandAllocator(direct)", error))?;
        let list: ID3D12GraphicsCommandList = unsafe {
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
        }
        .map_err(|error| DeviceError::new("CreateCommandList(direct)", error))?;
        let command_list: ID3D12CommandList = list
            .cast()
            .map_err(|error| DeviceError::new("cast direct command list", error))?;
        // A newly created command list starts open. Close it once so the first
        // allocator reset is not attempted while the list still references it.
        unsafe { list.Close() }
            .map_err(|error| DeviceError::new("CloseCommandList(initial)", error))?;

        let (timing, timing_error) = match crate::timing::TimestampProbe::new(device) {
            Ok(probe) => (Some(probe), None),
            Err(error) => (None, Some(error)),
        };
        Ok(Self {
            producing_queue: None,
            timing,
            timing_error,
            _rtv_heap: rtv_heap,
            allocator,
            list,
            command_list,
            rtv_start: start,
            rtv_increment: increment,
            buffer_count,
            present_calls: 0,
            last_native_frame: None,
            last_fence_value: None,
        })
    }

    /// Clears the current back buffer, signals and observes only `queue`'s own
    /// fence, then calls `Present` exactly once. Frame and fence values must
    /// advance; stale or repeated requests fail before touching the GPU.
    pub fn present_one(
        &mut self,
        swap_chain: &SwapChainProbe,
        queue: &RealCommandQueue,
        request: PresentFrameRequest,
    ) -> Result<PresentFrameReceipt, DeviceError> {
        if queue.kind() != QueueKind::Graphics {
            return Err(DeviceError::new(
                "StandalonePresentSession::present_one",
                "presentation requires a graphics/direct queue",
            ));
        }
        if self
            .producing_queue
            .as_ref()
            .is_some_and(|previous| previous.as_raw() != queue.queue().as_raw())
        {
            return Err(DeviceError::new(
                "StandalonePresentSession::present_one",
                "session cannot change its producing graphics queue",
            ));
        }
        if let Some(last) = self.last_native_frame
            && request.native_frame <= last
        {
            return Err(DeviceError::new(
                "StandalonePresentSession::present_one",
                "native frame correlation must strictly advance",
            ));
        }
        if let Some(last) = self.last_fence_value
            && request.fence_value <= last
        {
            return Err(DeviceError::new(
                "StandalonePresentSession::present_one",
                "graphics fence value must strictly advance",
            ));
        }

        let frame_started = Instant::now();
        unsafe {
            self.allocator
                .Reset()
                .map_err(|error| DeviceError::new("ResetCommandAllocator", error))?;
            self.list
                .Reset(&self.allocator, None)
                .map_err(|error| DeviceError::new("ResetCommandList", error))?;
        }

        let index = unsafe { swap_chain.swap_chain().GetCurrentBackBufferIndex() };
        if index >= self.buffer_count {
            return Err(DeviceError::new(
                "GetCurrentBackBufferIndex",
                "index outside the swap-chain buffer count",
            ));
        }
        let back_buffer: ID3D12Resource = unsafe { swap_chain.swap_chain().GetBuffer(index) }
            .map_err(|error| DeviceError::new("IDXGISwapChain::GetBuffer(frame)", error))?;
        let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.rtv_start.ptr
                + usize::try_from(index).unwrap_or(usize::MAX) * self.rtv_increment,
        };
        unsafe {
            if let Some(timing) = &self.timing {
                timing.begin(&self.list);
            }
            self.list.ResourceBarrier(&[transition(
                &back_buffer,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            self.list
                .ClearRenderTargetView(rtv, &request.clear_color, None);
            self.list.ResourceBarrier(&[transition(
                &back_buffer,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
            if let Some(timing) = &self.timing {
                timing.end(&self.list);
            }
            self.list
                .Close()
                .map_err(|error| DeviceError::new("CloseCommandList(present)", error))?;
        }

        unsafe {
            queue
                .queue()
                .ExecuteCommandLists(&[Some(self.command_list.clone())])
        };
        queue.signal(request.fence_value)?;
        let wait = queue.wait_for(request.fence_value, request.timeout)?;
        if !wait.is_ready() {
            return Err(DeviceError::new(
                "present fence wait",
                "graphics fence did not complete within the probe timeout",
            ));
        }

        let present_started = Instant::now();
        unsafe { swap_chain.swap_chain().Present(1, DXGI_PRESENT(0)) }
            .ok()
            .map_err(|error| DeviceError::new("IDXGISwapChain::Present", error))?;
        let present_wall_ms = ms(present_started.elapsed());

        // After Present: no diagnostic map or additional wait is inserted in
        // the fence-to-Present interval. Failure leaves timing unavailable.
        let gpu_timestamps = match self
            .timing
            .as_ref()
            .map(|timing| timing.read_after(queue, request.fence_value))
        {
            Some(Ok(sample)) => Some(sample),
            Some(Err(error)) => {
                self.timing_error = Some(error);
                None
            }
            None => None,
        };

        self.present_calls = self.present_calls.saturating_add(1);
        self.last_native_frame = Some(request.native_frame);
        self.last_fence_value = Some(request.fence_value);
        self.producing_queue = Some(queue.queue().clone());
        Ok(PresentFrameReceipt {
            native_frame: request.native_frame,
            back_buffer_index: index,
            fence_value: request.fence_value,
            fence_observed: observed_value(wait),
            present_wall_ms,
            frame_cpu_wall_ms: ms(frame_started.elapsed()),
            gpu_timestamps,
        })
    }

    pub fn report_lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "session_present_calls={} class=measured source=successful-present-calls",
                self.present_calls
            ),
            format!(
                "session_back_buffer_count={} class=measured source=dxgi-swap-chain-desc1",
                self.buffer_count
            ),
            "session_back_buffer_ownership=swap-chain-owned class=contract".to_string(),
            "session_fence_domain=graphics-only class=contract".to_string(),
            "session_displayed_fg_presents=unavailable class=unavailable".to_string(),
        ];
        if let Some(error) = &self.timing_error {
            lines.push(format!(
                "session_gpu_timing_error={error} class=measured source=d3d12-timestamp-api"
            ));
        }
        lines.push("session_timestamp_backing=probe-local-query-pair-and-16-byte-readback-not-registry-owned class=contract".to_string());
        lines
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Summary {
    min: f64,
    mean: f64,
    p95: f64,
    max: f64,
}

fn summarize(values: &[f64]) -> Summary {
    if values.is_empty() {
        return Summary::default();
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let p95_index = ((sorted.len() - 1) * 95) / 100;
    Summary {
        min: sorted[0],
        mean,
        p95: sorted[p95_index],
        max: sorted[sorted.len() - 1],
    }
}

fn ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

fn transition(
    resource: &ID3D12Resource,
    before: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
    after: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: the barrier borrows a live back-buffer resource for
                // one command list and never takes ownership of the handle.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn observed_value(wait: WaitResult) -> u64 {
    match wait {
        WaitResult::Ready { observed, .. } => observed,
        WaitResult::Timeout { observed, .. } => observed,
    }
}

/// Clears and presents `frames` back buffers. The queue must be graphics/direct,
/// and the swap chain must already have RTV-capable back buffer resources.
pub fn present_clear_frames(
    device: &ID3D12Device,
    queue: &RealCommandQueue,
    swap_chain: &SwapChainProbe,
    frames: usize,
    clear_color: [f32; 4],
    timeout: Duration,
) -> Result<PresentProbe, DeviceError> {
    if queue.kind() != QueueKind::Graphics {
        return Err(DeviceError::new(
            "present_clear_frames",
            "presentation requires a graphics/direct queue",
        ));
    }
    if frames == 0 {
        return Err(DeviceError::new(
            "present_clear_frames",
            "frame count must be non-zero",
        ));
    }
    let buffer_count_u32 = swap_chain.report().buffer_count;
    let buffer_count = usize::try_from(buffer_count_u32)
        .map_err(|_| DeviceError::new("present_clear_frames", "buffer count exceeds usize"))?;

    let rtv_heap: ID3D12DescriptorHeap = unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            NumDescriptors: buffer_count_u32,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        })
    }
    .map_err(|error| DeviceError::new("CreateDescriptorHeap(RTV)", error))?;
    let increment =
        unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) } as usize;
    let start = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
    for index in 0..buffer_count {
        let resource: ID3D12Resource =
            unsafe { swap_chain.swap_chain().GetBuffer(index as u32) }
                .map_err(|error| DeviceError::new("IDXGISwapChain::GetBuffer(rtv)", error))?;
        let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + index * increment,
        };
        unsafe { device.CreateRenderTargetView(&resource, None, handle) };
    }

    let allocator: ID3D12CommandAllocator =
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
            .map_err(|error| DeviceError::new("CreateCommandAllocator(direct)", error))?;
    let list: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) }
            .map_err(|error| DeviceError::new("CreateCommandList(direct)", error))?;
    let command_list: ID3D12CommandList = list
        .cast()
        .map_err(|error| DeviceError::new("cast direct command list", error))?;
    // A newly created command list starts open. Close it once so the first
    // allocator reset is not attempted while the list still references it.
    unsafe { list.Close() }
        .map_err(|error| DeviceError::new("CloseCommandList(initial)", error))?;

    let mut frame_intervals = Vec::with_capacity(frames.saturating_sub(1));
    let mut present_walls = Vec::with_capacity(frames);
    let mut frame_cpu_walls = Vec::with_capacity(frames);
    let mut previous_start: Option<Instant> = None;
    let mut last_observed = 0u64;

    for frame in 0..frames {
        let frame_started = Instant::now();
        if let Some(previous) = previous_start {
            frame_intervals.push(ms(frame_started.duration_since(previous)));
        }
        previous_start = Some(frame_started);

        unsafe {
            allocator
                .Reset()
                .map_err(|error| DeviceError::new("ResetCommandAllocator", error))?;
            list.Reset(&allocator, None)
                .map_err(|error| DeviceError::new("ResetCommandList", error))?;
        }

        let index = unsafe { swap_chain.swap_chain().GetCurrentBackBufferIndex() };
        if index >= buffer_count_u32 {
            return Err(DeviceError::new(
                "GetCurrentBackBufferIndex",
                "index outside the swap-chain buffer count",
            ));
        }
        let back_buffer: ID3D12Resource = unsafe { swap_chain.swap_chain().GetBuffer(index) }
            .map_err(|error| DeviceError::new("IDXGISwapChain::GetBuffer(frame)", error))?;
        let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: start.ptr + usize::try_from(index).unwrap_or(0) * increment,
        };

        unsafe {
            list.ResourceBarrier(&[transition(
                &back_buffer,
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            list.ClearRenderTargetView(rtv, &clear_color, None);
            list.ResourceBarrier(&[transition(
                &back_buffer,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
            list.Close()
                .map_err(|error| DeviceError::new("CloseCommandList(present)", error))?;
        }

        unsafe {
            queue
                .queue()
                .ExecuteCommandLists(&[Some(command_list.clone())])
        };
        let fence_value = (frame + 1) as u64;
        queue.signal(fence_value)?;
        let wait = queue.wait_for(fence_value, timeout)?;
        if !wait.is_ready() {
            return Err(DeviceError::new(
                "present fence wait",
                "graphics fence did not complete within the probe timeout",
            ));
        }
        last_observed = observed_value(wait);

        let present_started = Instant::now();
        unsafe { swap_chain.swap_chain().Present(1, DXGI_PRESENT(0)) }
            .ok()
            .map_err(|error| DeviceError::new("IDXGISwapChain::Present", error))?;
        present_walls.push(ms(present_started.elapsed()));
        frame_cpu_walls.push(ms(frame_started.elapsed()));
    }

    let intervals = summarize(&frame_intervals);
    let presents = summarize(&present_walls);
    let cpu = summarize(&frame_cpu_walls);
    Ok(PresentProbe {
        frames_presented: frames,
        command_lists_submitted: frames,
        fence_value: frames as u64,
        fence_observed: last_observed,
        frame_interval_min_ms: intervals.min,
        frame_interval_mean_ms: intervals.mean,
        frame_interval_p95_ms: intervals.p95,
        frame_interval_max_ms: intervals.max,
        present_wall_mean_ms: presents.mean,
        present_wall_p95_ms: presents.p95,
        frame_cpu_wall_mean_ms: cpu.mean,
        frame_cpu_wall_p95_ms: cpu.p95,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_report_is_labeled_and_does_not_claim_gameplay_fps() {
        let probe = PresentProbe {
            frames_presented: 30,
            command_lists_submitted: 30,
            fence_value: 30,
            fence_observed: 30,
            frame_interval_min_ms: 16.0,
            frame_interval_mean_ms: 16.7,
            frame_interval_p95_ms: 17.2,
            frame_interval_max_ms: 18.0,
            present_wall_mean_ms: 0.4,
            present_wall_p95_ms: 0.7,
            frame_cpu_wall_mean_ms: 0.9,
            frame_cpu_wall_p95_ms: 1.2,
        };
        let lines = probe.report_lines();
        assert_eq!(lines.len(), 15);
        assert!(lines[0].contains("present_frames=30 class=measured"));
        assert!(lines[12].contains("class=derived source=1000_over_mean_frame_interval"));
        assert!(lines.iter().all(|line| !line.contains("gameplay_fps=true")));
    }

    #[test]
    fn summarize_returns_bounded_statistics() {
        let summary = summarize(&[4.0, 1.0, 3.0, 2.0]);
        assert_eq!(summary.min, 1.0);
        assert_eq!(summary.mean, 2.5);
        assert_eq!(summary.max, 4.0);
        assert!(summary.p95 >= 1.0 && summary.p95 <= 4.0);
    }

    #[test]
    fn single_present_receipt_keeps_display_claims_unavailable() {
        let receipt = PresentFrameReceipt {
            native_frame: 7,
            back_buffer_index: 1,
            fence_value: 1007,
            fence_observed: 1007,
            present_wall_ms: 0.2,
            frame_cpu_wall_ms: 0.8,
            gpu_timestamps: None,
        };
        let lines = receipt.report_lines();
        assert_eq!(lines.len(), 10);
        assert!(lines[0].contains("present_native_frame=7 class=contract"));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("present_fence_queue=graphics class=contract"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("present_actual_displayed_frames=unavailable"))
        );
        assert!(
            lines
                .iter()
                .all(|line| !line.contains("present_gameplay_fps_claim=true"))
        );
    }
}
