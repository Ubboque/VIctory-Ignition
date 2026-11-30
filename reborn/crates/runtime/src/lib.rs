#![forbid(unsafe_code)]
//! Runtime policy: bounded work and frame pacing measured by stable frame ID.

pub mod autotune;
pub mod frame;
pub mod frame_loop;
pub mod gate;
pub mod launcher;
pub mod measurement;
pub mod present;
pub mod present_boundary;
pub mod scheduler;
pub mod submission;

pub use autotune::{
    AutoTunePlan, ConsoleProfile, FramegenKind, UpscaleQuality, plan_for_preset, recommend_preset,
    recommended_plan,
};
pub use frame_loop::{
    FrameLoop, FrameLoopError, FrameLoopInput, FrameLoopOutcome, FrameLoopStats, GateStatus,
};
pub use gate::{
    GateFailure, GateField, GateObservation, GateObservationResult, GateSample, GateThresholds,
};
pub use launcher::{LaunchBlock, LaunchVerdict, LauncherModel, LauncherStats};
pub use present::{
    FramegenInput, PresentError, PresentPlan, PresentPlanner, PresentPolicy, PresentStats,
    PresentTiming,
};
pub use present_boundary::{
    DisplayBoundary, DisplayBoundaryStats, DisplayIntent, DisplayKind, PresentBoundaryError,
};
pub use submission::{
    SubmissionBatch, SubmissionError, SubmissionLimits, SubmissionQueue, SubmissionStats,
    SubmitItem,
};
