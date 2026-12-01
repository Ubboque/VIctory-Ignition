//! Real D3D12 device boundary.
//!
//! Unsafe is confined to this crate. Every other reborn crate keeps
//! `#![forbid(unsafe_code)]`. This crate does not launch a game, touch settings,
//! change readiness, or deploy anything. It creates a device only when an
//! explicit probe is requested.
//!
//! All values reported from DXGI or D3D12 are labeled `measured` by the caller;
//! capacities are adapter-reported limits, not current VRAM usage.

pub mod backing;
pub mod device;
pub mod heap;
pub mod integration;
pub mod present;
pub mod process;
pub mod queue;
pub mod scene;
pub mod swapchain;
pub mod timing;
pub mod transfer;
pub mod upload;

pub use backing::{D3dBackingProvider, report_stats_lines as report_backing_stats_lines};
pub use device::{
    AdapterInfo, DeviceError, DeviceProbe, RealDevice, VideoMemorySample, VideoMemorySegment,
    detect_device,
};
pub use heap::{HeapKind, HeapLayout, PlacedBuffer, RealHeap, create_buffer_heap};
pub use integration::{
    RegistryGpuFrame, RegistryGpuFrameRequest, RegistryGpuProbe, submit_registry_gpu_frame,
    submit_registry_gpu_write,
};
pub use present::{
    PresentFrameReceipt, PresentFrameRequest, PresentProbe, StandalonePresentSession,
    present_clear_frames,
};
pub use process::{ProcessMemory, process_memory};
pub use queue::{QueueKind, RealCommandQueue, WaitResult, create_command_queue};
pub use swapchain::{
    FrameStatisticsSample, ProbeWindow, SwapChainProbe, SwapChainReport, create_probe_window, create_application_window,
    create_swap_chain,
};
pub use timing::QueueTimestampSample;
pub use upload::{UploadProbe, upload_and_verify};
