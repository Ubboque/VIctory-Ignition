//! Bounded frame-loop dispatcher.
//!
//! This connects AutoTune, native submission, present/FG policy, native-only
//! frame statistics, and the pure final gate evaluator. It does not call DXGI,
//! D3D12, Streamline, a swap chain, or a game loop. A standalone adapter may
//! drive it from measured probe timings and real queue fences; the dispatcher
//! itself never substitutes a measurement or a policy value for an unavailable
//! one.

use victory_reborn_core::config::RebuildConfig;
use victory_reborn_core::hw::HardwareProfile;
use victory_reborn_core::{Fence, FenceSerial, FrameId, QueueId};

use crate::autotune::AutoTunePlan;
use crate::frame::FrameStats;
use crate::gate::{
    self, GateFailure, GateObservation, GateObservationResult, GateSample, GateThresholds,
};
use crate::present::{
    FramegenInput, PresentError, PresentPlan, PresentPlanner, PresentPolicy, PresentStats,
    PresentTiming,
};
use crate::scheduler::WorkerBudget;
use crate::submission::{
    SubmissionBatch, SubmissionError, SubmissionLimits, SubmissionQueue, SubmissionStats,
    SubmitItem,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameLoopError {
    InvalidHistoryCapacity,
    InvalidUploadRingBytes,
    IdentityMismatch,
    Submission(SubmissionError),
    Present(PresentError),
}

impl core::fmt::Display for FrameLoopError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidHistoryCapacity => write!(f, "frame history capacity must be positive"),
            Self::InvalidUploadRingBytes => write!(f, "upload ring budget must be positive"),
            Self::IdentityMismatch => write!(f, "present identity does not match submission"),
            Self::Submission(error) => write!(f, "submission failed: {error}"),
            Self::Present(error) => write!(f, "present failed: {error}"),
        }
    }
}

impl std::error::Error for FrameLoopError {}

impl From<SubmissionError> for FrameLoopError {
    fn from(value: SubmissionError) -> Self {
        Self::Submission(value)
    }
}

impl From<PresentError> for FrameLoopError {
    fn from(value: PresentError) -> Self {
        Self::Present(value)
    }
}

#[derive(Clone, Debug)]
pub struct FrameLoopInput {
    pub frame: FrameId,
    pub fence_queue: QueueId,
    pub fence_serial: FenceSerial,
    pub items: Vec<SubmitItem>,
    /// Caller-supplied native frame time in milliseconds. A caller may supply
    /// a measured standalone probe timing; no timing is inferred by the
    /// dispatcher.
    pub native_ms: f64,
    pub present_timing: PresentTiming,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum GateStatus {
    #[default]
    Unavailable,
    Evaluated(Vec<GateFailure>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrameLoopOutcome {
    pub batch: SubmissionBatch,
    pub present: PresentPlan,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrameLoopStats {
    pub run_native_frames: u64,
    pub rejected_native_frames: u64,
    pub settled_batches: u64,
    pub rejected_settlements: u64,
    pub recorded_native_samples: u64,
    pub gate_evaluations: u64,
    pub gate_unavailable: u64,
    pub gate_incomplete_observations: u64,
    pub gate_failures: u64,
}

/// One bounded, in-process frame-loop model. It owns no threads and performs
/// no waits; fence completion is supplied explicitly through `settle_head`.
#[derive(Clone, Debug)]
pub struct FrameLoop {
    plan: AutoTunePlan,
    thresholds: GateThresholds,
    worker: WorkerBudget,
    queue: SubmissionQueue,
    present: PresentPlanner,
    frames: FrameStats,
    loop_stats: FrameLoopStats,
    peak_in_flight: usize,
}

impl FrameLoop {
    pub fn new(
        profile: &HardwareProfile,
        plan: AutoTunePlan,
        history_capacity: usize,
    ) -> Result<Self, FrameLoopError> {
        if history_capacity == 0 {
            return Err(FrameLoopError::InvalidHistoryCapacity);
        }
        if plan.upload_ring_bytes == 0 {
            return Err(FrameLoopError::InvalidUploadRingBytes);
        }
        let config = RebuildConfig::for_preset(profile, plan.preset);
        let limits = SubmissionLimits::bounded_for_target(plan.upload_ring_bytes);
        let policy = PresentPolicy {
            fg_enabled: plan.frame_multiplier > 1,
            fg_multiplier: plan.frame_multiplier,
            max_pending_fg_inputs: 8,
        };
        Ok(Self {
            plan,
            thresholds: GateThresholds::FINAL,
            worker: WorkerBudget::from_config(&config),
            queue: SubmissionQueue::new(limits)?,
            present: PresentPlanner::new(policy)?,
            frames: FrameStats::new(history_capacity),
            loop_stats: FrameLoopStats::default(),
            peak_in_flight: 0,
        })
    }

    /// Runs exactly one native frame. Displayed/FG frames are counted by the
    /// present planner only and never reach `SubmissionQueue`.
    pub fn run_native_frame(
        &mut self,
        input: FrameLoopInput,
    ) -> Result<FrameLoopOutcome, FrameLoopError> {
        let result = self.run_native_frame_inner(input);
        if result.is_err() {
            self.loop_stats.rejected_native_frames =
                self.loop_stats.rejected_native_frames.saturating_add(1);
        }
        result
    }

    fn run_native_frame_inner(
        &mut self,
        input: FrameLoopInput,
    ) -> Result<FrameLoopOutcome, FrameLoopError> {
        if self.present.policy().fg_enabled {
            self.present.preflight_submitted(input.frame)?;
        }
        self.queue.preflight_items(&input.items)?;
        self.queue.begin_frame(input.frame)?;
        for item in input.items {
            self.queue.push(item)?;
        }
        let batch = self
            .queue
            .end_frame(input.fence_queue, input.fence_serial)?;
        if self.present.policy().fg_enabled {
            self.present.note_submitted(FramegenInput {
                frame: input.frame,
                fence: batch.fence,
            })?;
        }
        let present =
            self.present
                .present_native(input.frame, batch.fence, input.present_timing)?;
        if present.native_frame != input.frame || present.present_fence != batch.fence {
            return Err(FrameLoopError::IdentityMismatch);
        }

        self.frames.record(input.frame, input.native_ms);
        self.loop_stats.run_native_frames = self.loop_stats.run_native_frames.saturating_add(1);
        self.peak_in_flight = self.peak_in_flight.max(self.queue.stats().in_flight);
        Ok(FrameLoopOutcome { batch, present })
    }

    /// Settles the next in-flight batch only when its fence matches. This is
    /// the external completion boundary; no wait is performed here.
    pub fn settle_head(&mut self, fence: Fence) -> Result<SubmissionBatch, FrameLoopError> {
        match self.queue.complete(fence) {
            Ok(batch) => {
                self.loop_stats.settled_batches = self.loop_stats.settled_batches.saturating_add(1);
                Ok(batch)
            }
            Err(error) => {
                self.loop_stats.rejected_settlements =
                    self.loop_stats.rejected_settlements.saturating_add(1);
                Err(error.into())
            }
        }
    }

    /// Evaluates only a caller-supplied measured sample. With `None`, the gate
    /// reports unavailable; the dispatcher never invents a passing sample.
    pub fn evaluate_gate(&mut self, sample: Option<GateSample>) -> GateStatus {
        let Some(sample) = sample else {
            self.loop_stats.gate_unavailable = self.loop_stats.gate_unavailable.saturating_add(1);
            return GateStatus::Unavailable;
        };
        let failures = gate::evaluate(self.thresholds, sample);
        self.loop_stats.gate_evaluations = self.loop_stats.gate_evaluations.saturating_add(1);
        self.loop_stats.gate_failures = self
            .loop_stats
            .gate_failures
            .saturating_add(failures.len() as u64);
        GateStatus::Evaluated(failures)
    }

    /// Evaluates a fully labeled observation. An incomplete observation is
    /// counted as unavailable and never produces a gate sample or a pass.
    pub fn evaluate_gate_observation(
        &mut self,
        observation: GateObservation,
    ) -> GateObservationResult {
        let result = gate::evaluate_observation(self.thresholds, observation);
        if result.complete {
            self.loop_stats.gate_evaluations = self.loop_stats.gate_evaluations.saturating_add(1);
            self.loop_stats.gate_failures = self
                .loop_stats
                .gate_failures
                .saturating_add(result.failures.len() as u64);
        } else {
            self.loop_stats.gate_unavailable = self.loop_stats.gate_unavailable.saturating_add(1);
            self.loop_stats.gate_incomplete_observations = self
                .loop_stats
                .gate_incomplete_observations
                .saturating_add(1);
        }
        result
    }

    pub fn plan(&self) -> AutoTunePlan {
        self.plan
    }

    pub fn worker_budget(&self) -> WorkerBudget {
        self.worker
    }

    pub fn thresholds(&self) -> GateThresholds {
        self.thresholds
    }

    pub fn frame_stats(&self) -> &FrameStats {
        &self.frames
    }

    pub fn submission_stats(&self) -> SubmissionStats {
        self.queue.stats()
    }

    pub fn submission_limits(&self) -> SubmissionLimits {
        self.queue.limits()
    }

    pub fn present_stats(&self) -> PresentStats {
        self.present.stats()
    }

    pub fn in_flight_frames(&self) -> Vec<FrameId> {
        self.queue.in_flight_frames()
    }

    pub fn peak_in_flight(&self) -> usize {
        self.peak_in_flight
    }

    pub fn stats(&self) -> FrameLoopStats {
        let mut stats = self.loop_stats;
        stats.recorded_native_samples = self.frames.len() as u64;
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autotune::recommended_plan;
    use victory_reborn_core::ResourceId;

    fn profile_plan() -> (HardwareProfile, AutoTunePlan) {
        let profile = HardwareProfile::primary_target();
        let plan = recommended_plan(&profile, true);
        (profile, plan)
    }

    fn input(frame: u64) -> FrameLoopInput {
        FrameLoopInput {
            frame: FrameId::new(frame),
            fence_queue: QueueId::GRAPHICS,
            fence_serial: FenceSerial::new(frame),
            items: vec![SubmitItem {
                resource: ResourceId::new(7000 + frame),
                queue: QueueId::GRAPHICS,
                bytes: 4096,
            }],
            native_ms: 16.0 + frame as f64,
            present_timing: PresentTiming {
                present_to_record_us: Some(100 + frame),
                present_to_submit_us: Some(200 + frame),
                tail_us: Some(60 + frame),
                card_wait_us: Some(8),
            },
        }
    }

    fn passing_gate_sample() -> GateSample {
        GateSample {
            committed: 9 * 1024 * 1024 * 1024,
            shared_gpu: 1024 * 1024 * 1024,
            cpu_prepare_ms: 24,
            gpu_idle_ms: 4,
            native_fps: 30,
            displayed_fps: 60,
            p99_ms: 39,
            p999_ms: 49,
            copy_back_ms: 4,
            refresh_ms: 4,
            freezes: 0,
            corruption: false,
            unbounded_growth: false,
        }
    }

    #[test]
    fn invalid_configuration_fails_closed() {
        let (profile, plan) = profile_plan();
        assert_eq!(
            FrameLoop::new(&profile, plan, 0).err(),
            Some(FrameLoopError::InvalidHistoryCapacity)
        );
        let mut bad_plan = plan;
        bad_plan.upload_ring_bytes = 0;
        assert_eq!(
            FrameLoop::new(&profile, bad_plan, 8).err(),
            Some(FrameLoopError::InvalidUploadRingBytes)
        );
    }

    #[test]
    fn dispatcher_keeps_native_and_displayed_frames_separate() {
        let (profile, plan) = profile_plan();
        let mut dispatcher = FrameLoop::new(&profile, plan, 16).unwrap();
        let mut batches = Vec::new();

        for frame in 1..=3 {
            let outcome = dispatcher.run_native_frame(input(frame)).unwrap();
            assert!(outcome.present.framegen_active());
            assert_eq!(outcome.present.displayed_frames, 2);
            assert_eq!(outcome.batch.frame, FrameId::new(frame));
            batches.push(outcome.batch);
            if dispatcher.submission_stats().in_flight
                >= dispatcher.submission_limits().max_in_flight
            {
                let head_frame = dispatcher.in_flight_frames()[0];
                let head = batches
                    .iter()
                    .find(|batch| batch.frame == head_frame)
                    .unwrap()
                    .clone();
                dispatcher.settle_head(head.fence).unwrap();
            }
        }
        while dispatcher.submission_stats().in_flight > 0 {
            let head_frame = dispatcher.in_flight_frames()[0];
            let batch = batches
                .iter()
                .find(|batch| batch.frame == head_frame)
                .unwrap()
                .clone();
            dispatcher.settle_head(batch.fence).unwrap();
        }

        let submit = dispatcher.submission_stats();
        let present = dispatcher.present_stats();
        let stats = dispatcher.stats();
        assert_eq!(stats.run_native_frames, 3);
        assert_eq!(stats.rejected_native_frames, 0);
        assert_eq!(stats.settled_batches, 3);
        assert_eq!(stats.recorded_native_samples, 3);
        assert_eq!(present.native_presents, 3);
        assert_eq!(present.displayed_frames, 6);
        assert_eq!(present.fg_presents, 3);
        assert_eq!(submit.submitted_batches, 3);
        assert_eq!(submit.completed_batches, 3);
        assert_eq!(submit.rejected_submissions, 0);
        assert_eq!(dispatcher.frame_stats().len(), 3);
        assert!(dispatcher.worker_budget().total() <= 16);
    }

    #[test]
    fn oversized_frame_is_rejected_before_opening_submission() {
        let (profile, plan) = profile_plan();
        let mut dispatcher = FrameLoop::new(&profile, plan, 8).unwrap();
        let mut oversized = input(1);
        oversized.items[0].bytes = plan.upload_ring_bytes.saturating_add(1);
        assert_eq!(
            dispatcher.run_native_frame(oversized),
            Err(FrameLoopError::Submission(SubmissionError::TooManyBytes))
        );
        assert_eq!(dispatcher.stats().rejected_native_frames, 1);
        assert_eq!(dispatcher.submission_stats().in_flight, 0);
        assert!(dispatcher.run_native_frame(input(1)).is_ok());
    }

    #[test]
    fn settlement_is_head_of_flight_only() {
        let (profile, plan) = profile_plan();
        let mut dispatcher = FrameLoop::new(&profile, plan, 8).unwrap();
        let first = dispatcher.run_native_frame(input(1)).unwrap().batch;
        let second = dispatcher.run_native_frame(input(2)).unwrap().batch;
        assert_eq!(
            dispatcher.settle_head(second.fence),
            Err(FrameLoopError::Submission(
                SubmissionError::CompletionOutOfOrder(second.fence)
            ))
        );
        assert_eq!(dispatcher.stats().rejected_settlements, 1);
        assert_eq!(dispatcher.settle_head(first.fence).unwrap(), first);
        assert_eq!(dispatcher.settle_head(second.fence).unwrap(), second);
    }

    #[test]
    fn native_only_plan_has_no_framegen_input() {
        let (profile, mut plan) = profile_plan();
        plan.frame_multiplier = 1;
        let mut dispatcher = FrameLoop::new(&profile, plan, 8).unwrap();
        let outcome = dispatcher.run_native_frame(input(1)).unwrap();
        assert!(!outcome.present.framegen_active());
        assert_eq!(outcome.present.displayed_frames, 1);
        assert_eq!(dispatcher.present_stats().displayed_frames, 1);
    }

    #[test]
    fn gate_is_unavailable_unless_caller_supplies_sample() {
        let (profile, plan) = profile_plan();
        let mut dispatcher = FrameLoop::new(&profile, plan, 8).unwrap();
        assert_eq!(dispatcher.evaluate_gate(None), GateStatus::Unavailable);
        let stats = dispatcher.stats();
        assert_eq!(stats.gate_unavailable, 1);
        assert_eq!(stats.gate_evaluations, 0);
        assert_eq!(stats.gate_failures, 0);
        assert_eq!(
            dispatcher.evaluate_gate(Some(passing_gate_sample())),
            GateStatus::Evaluated(Vec::new())
        );
    }

    #[test]
    fn incomplete_gate_observation_stays_unavailable_in_frame_loop() {
        let (profile, plan) = profile_plan();
        let mut dispatcher = FrameLoop::new(&profile, plan, 8).unwrap();
        let result = dispatcher
            .evaluate_gate_observation(GateObservation::all_unavailable("test: no sample"));
        assert!(!result.complete);
        assert!(result.sample.is_none());
        let stats = dispatcher.stats();
        assert_eq!(stats.gate_unavailable, 1);
        assert_eq!(stats.gate_incomplete_observations, 1);
        assert_eq!(stats.gate_evaluations, 0);
        assert_eq!(stats.gate_failures, 0);
    }
}
