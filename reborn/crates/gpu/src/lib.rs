#![forbid(unsafe_code)]
//! GPU-side contracts: synchronization, descriptors, and residency.
//! Concrete D3D12 objects are added behind these interfaces, never as global
//! mutable state.

pub mod adapter;
pub mod descriptor;
pub mod device;
pub mod residency;
pub mod stream;
pub mod sync;

pub use adapter::{AdapterError, AdapterStats, SyntheticGpuAdapter};
pub use residency::{ResidencyBudget, ResidencyError, ResidencyStats, ResidencyTracker};
pub use stream::{
    StreamAction, StreamClass, StreamDecision, StreamError, StreamPlanner, StreamPolicy,
    StreamStats,
};
