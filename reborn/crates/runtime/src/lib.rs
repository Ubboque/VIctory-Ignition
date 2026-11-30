#![forbid(unsafe_code)]
//! Runtime policy: bounded work and frame pacing measured by stable frame ID.

pub mod frame;
pub mod gate;
pub mod scheduler;
pub mod submission;

pub use submission::{
    SubmissionBatch, SubmissionError, SubmissionLimits, SubmissionQueue, SubmissionStats,
    SubmitItem,
};
