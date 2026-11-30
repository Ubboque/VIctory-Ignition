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
}
