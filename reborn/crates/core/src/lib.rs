#![forbid(unsafe_code)]
//! Foundational types for the rebuilt architecture.
//!
//! Nothing in this crate owns resources, allocations, locks, or GPU state.
//! It only defines the vocabulary that every subsystem must use consistently.

pub mod config;
pub mod hw;
pub mod id;
pub mod resource;
pub mod run_identity;
pub mod state;
pub mod telemetry;

pub use run_identity::{ClassCounts, LabeledValue, NumberClass, RunIdentity};

pub use id::{BackingId, Fence, FenceSerial, FrameId, Generation, QueueId, Range64, ResourceId};
pub use state::{Authority, BackingState, Lifetime, Pressure, ResourceClass, Temperature};

/// Byte counts are always unsigned; `0` means "no bytes", never "unknown".
/// Unknown measurements are represented as `None` in their owning record.
pub type Bytes = u64;

/// Saturating sum used by telemetry so an accounting bug cannot wrap into a
/// plausible small number.
pub fn saturating_sum<I>(values: I) -> Bytes
where
    I: IntoIterator<Item = Bytes>,
{
    values.into_iter().fold(0, Bytes::saturating_add)
}
