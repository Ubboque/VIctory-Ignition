#![forbid(unsafe_code)]
//! Project 10GB memory foundation.
//!
//! The registry owns resource identity and authority. The backing allocator
//! owns physical bytes. They are separate so several logical views can name
//! one backing without pretending that a shared heap deduplicated data.

pub mod backing;
pub mod dirty;
pub mod error;
pub mod ledger;
pub mod pressure;
pub mod registry;

pub use backing::{BackingProvider, BackingStats, PooledBacking, SyntheticBacking};
pub use dirty::DirtyRanges;
pub use error::MemoryError;
pub use ledger::MemoryLedger;
pub use pressure::PressureController;
pub use registry::{ReclaimClaim, ResourceHandle, ResourceRecord, UnifiedRegistry};
