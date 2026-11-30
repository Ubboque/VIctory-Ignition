use core::fmt;

use victory_reborn_core::{
    BackingId, Bytes,
    id::{FenceSerial, Generation, ResourceId},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryError {
    ZeroSize,
    TooLarge,
    OutOfRange,
    UnknownResource(ResourceId),
    StaleHandle {
        expected: Generation,
        found: Generation,
    },
    UnknownBacking(BackingId),
    StaleBacking {
        expected: Generation,
        found: Generation,
    },
    CommitInProgress,
    DirtyPending,
    ContentMismatch,
    NotBacked,
    BusyReferences,
    NotReclaimable,
    OutOfBudget {
        need: Bytes,
        limit: Bytes,
    },
    /// A physical backing backend failed in a way the registry cannot classify.
    /// The static operation label keeps this error Copy and fail-closed.
    Backend(&'static str),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroSize => write!(f, "zero-sized allocation"),
            Self::TooLarge => write!(f, "allocation exceeds usize addressability"),
            Self::OutOfRange => write!(f, "dirty range is outside the resource"),
            Self::UnknownResource(id) => write!(f, "unknown resource {}", id.get()),
            Self::StaleHandle { expected, found } => {
                write!(
                    f,
                    "stale resource generation: expected {}, found {}",
                    expected.get(),
                    found.get()
                )
            }
            Self::UnknownBacking(id) => write!(f, "unknown backing {}", id.get()),
            Self::StaleBacking { expected, found } => {
                write!(
                    f,
                    "stale backing generation: expected {}, found {}",
                    expected.get(),
                    found.get()
                )
            }
            Self::CommitInProgress => write!(f, "backing commit already claimed"),
            Self::DirtyPending => write!(f, "CPU dirty ranges must be uploaded before GPU write"),
            Self::ContentMismatch => write!(f, "backing contents are not proven identical"),
            Self::NotBacked => write!(f, "resource has no backing"),
            Self::BusyReferences => {
                write!(f, "resource still has descriptors, commands, or fences")
            }
            Self::NotReclaimable => write!(f, "resource is not reclaimable"),
            Self::OutOfBudget { need, limit } => {
                write!(f, "need {need} bytes but budget is {limit}")
            }
            Self::Backend(operation) => write!(f, "backing backend failed: {operation}"),
        }
    }
}

impl std::error::Error for MemoryError {}

/// A wait result is not an error: a fence simply has not reached the observed
/// serial yet. This keeps blocking waits out of registry methods.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FenceStatus {
    Ready(FenceSerial),
    Pending {
        observed: FenceSerial,
        needed: FenceSerial,
    },
}
