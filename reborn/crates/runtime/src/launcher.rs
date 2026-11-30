//! Pure synthetic launcher/handoff model.
//!
//! This consumes AutoTune plans, frame-loop counters, and a caller-supplied gate
//! status. It does not read or write settings, set environment variables, touch
//! readiness markers, start a process, or change any deployed file.
//! `SyntheticReady` is an in-memory policy verdict only.

use victory_reborn_core::config::Preset;

use crate::autotune::AutoTunePlan;
use crate::frame_loop::{FrameLoopStats, GateStatus};
use crate::gate::GateFailure;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LaunchBlock {
    NoPlan,
    GateUnavailable,
    GateFailed(Vec<GateFailure>),
    NoSyntheticFrames,
    RejectedFrames(u64),
    RejectedSettlements(u64),
    ModeMismatch { expected: Preset, actual: Preset },
}

impl core::fmt::Display for LaunchBlock {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoPlan => write!(f, "no AutoTune plan selected"),
            Self::GateUnavailable => write!(f, "gate sample unavailable"),
            Self::GateFailed(failures) => {
                write!(f, "gate reported {} failure(s)", failures.len())
            }
            Self::NoSyntheticFrames => write!(f, "no synthetic native frames observed"),
            Self::RejectedFrames(count) => write!(f, "{count} native frame(s) rejected"),
            Self::RejectedSettlements(count) => {
                write!(f, "{count} settlement(s) rejected")
            }
            Self::ModeMismatch { expected, actual } => {
                write!(f, "mode mismatch: expected {expected:?}, actual {actual:?}")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LaunchVerdict {
    Blocked(Vec<LaunchBlock>),
    SyntheticReady { preset: Preset, plan: AutoTunePlan },
}

impl LaunchVerdict {
    pub fn is_synthetic_ready(&self) -> bool {
        matches!(self, Self::SyntheticReady { .. })
    }

    pub fn blocks(&self) -> &[LaunchBlock] {
        match self {
            Self::Blocked(blocks) => blocks.as_slice(),
            Self::SyntheticReady { .. } => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LauncherStats {
    pub plan_selections: u64,
    pub expected_mode_sets: u64,
    pub gate_observations: u64,
    pub frame_observations: u64,
    pub decisions: u64,
    pub blocked_decisions: u64,
    pub synthetic_ready_decisions: u64,
}

/// In-memory launcher policy state. Every mutator records an observation; no
/// mutator has an external side effect.
#[derive(Clone, Debug, Default)]
pub struct LauncherModel {
    plan: Option<AutoTunePlan>,
    expected_preset: Option<Preset>,
    gate: GateStatus,
    frames: FrameLoopStats,
    stats: LauncherStats,
}

impl LauncherModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn expect_preset(&mut self, preset: Preset) {
        self.expected_preset = Some(preset);
        self.stats.expected_mode_sets = self.stats.expected_mode_sets.saturating_add(1);
    }

    pub fn select_plan(&mut self, plan: AutoTunePlan) {
        self.plan = Some(plan);
        self.stats.plan_selections = self.stats.plan_selections.saturating_add(1);
    }

    pub fn observe_gate(&mut self, gate: GateStatus) {
        self.gate = gate;
        self.stats.gate_observations = self.stats.gate_observations.saturating_add(1);
    }

    pub fn observe_frame_loop(&mut self, frames: FrameLoopStats) {
        self.frames = frames;
        self.stats.frame_observations = self.stats.frame_observations.saturating_add(1);
    }

    pub fn stats(&self) -> LauncherStats {
        self.stats
    }

    /// Produces an in-memory verdict. A ready verdict still requires an external
    /// authorization step; this method never launches or applies settings.
    pub fn decide(&mut self) -> LaunchVerdict {
        self.stats.decisions = self.stats.decisions.saturating_add(1);
        let mut blocks = Vec::new();

        let plan = self.plan;
        if plan.is_none() {
            blocks.push(LaunchBlock::NoPlan);
        }
        if let (Some(expected), Some(selected)) = (self.expected_preset, plan)
            && selected.preset != expected
        {
            blocks.push(LaunchBlock::ModeMismatch {
                expected,
                actual: selected.preset,
            });
        }
        match &self.gate {
            GateStatus::Unavailable => blocks.push(LaunchBlock::GateUnavailable),
            GateStatus::Evaluated(failures) if !failures.is_empty() => {
                blocks.push(LaunchBlock::GateFailed(failures.clone()));
            }
            GateStatus::Evaluated(_) => {}
        }
        if self.frames.run_native_frames == 0 {
            blocks.push(LaunchBlock::NoSyntheticFrames);
        }
        if self.frames.rejected_native_frames != 0 {
            blocks.push(LaunchBlock::RejectedFrames(
                self.frames.rejected_native_frames,
            ));
        }
        if self.frames.rejected_settlements != 0 {
            blocks.push(LaunchBlock::RejectedSettlements(
                self.frames.rejected_settlements,
            ));
        }

        if blocks.is_empty() {
            let selected = plan.expect("a ready verdict requires a selected plan");
            self.stats.synthetic_ready_decisions =
                self.stats.synthetic_ready_decisions.saturating_add(1);
            LaunchVerdict::SyntheticReady {
                preset: selected.preset,
                plan: selected,
            }
        } else {
            self.stats.blocked_decisions = self.stats.blocked_decisions.saturating_add(1);
            LaunchVerdict::Blocked(blocks)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autotune::recommended_plan;
    use crate::gate::{GateSample, GateThresholds, evaluate};
    use victory_reborn_core::hw::HardwareProfile;

    fn plan() -> AutoTunePlan {
        let profile = HardwareProfile::primary_target();
        recommended_plan(&profile, true)
    }

    fn passing_sample() -> GateSample {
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

    fn frame_stats() -> FrameLoopStats {
        FrameLoopStats {
            run_native_frames: 16,
            settled_batches: 16,
            recorded_native_samples: 16,
            ..FrameLoopStats::default()
        }
    }

    #[test]
    fn missing_plan_and_gate_block() {
        let mut launcher = LauncherModel::new();
        let verdict = launcher.decide();
        assert_eq!(
            verdict.blocks(),
            &[
                LaunchBlock::NoPlan,
                LaunchBlock::GateUnavailable,
                LaunchBlock::NoSyntheticFrames,
            ]
        );
        assert!(!verdict.is_synthetic_ready());
    }

    #[test]
    fn gate_failure_blocks_with_callers_failure_list() {
        let mut launcher = LauncherModel::new();
        launcher.select_plan(plan());
        launcher.observe_frame_loop(frame_stats());
        let mut sample = passing_sample();
        sample.native_fps = 29;
        let failures = evaluate(GateThresholds::FINAL, sample);
        launcher.observe_gate(GateStatus::Evaluated(failures.clone()));
        let verdict = launcher.decide();
        assert_eq!(
            verdict,
            LaunchVerdict::Blocked(vec![LaunchBlock::GateFailed(failures)])
        );
    }

    #[test]
    fn passing_synthetic_inputs_produce_ready_verdict_only() {
        let mut launcher = LauncherModel::new();
        let selected = plan();
        launcher.expect_preset(selected.preset);
        launcher.select_plan(selected);
        launcher.observe_frame_loop(frame_stats());
        launcher.observe_gate(GateStatus::Evaluated(Vec::new()));
        let verdict = launcher.decide();
        assert!(verdict.is_synthetic_ready());
        assert_eq!(verdict.blocks(), &[]);
        let LaunchVerdict::SyntheticReady { preset, plan } = verdict else {
            panic!("verdict should be synthetic ready");
        };
        assert_eq!(preset, plan.preset);
        assert_eq!(plan.native_cap_fps, 30);
        assert_eq!(plan.displayed_fps(), 60);
    }

    #[test]
    fn rejected_counters_block_even_with_passing_gate() {
        let mut launcher = LauncherModel::new();
        launcher.select_plan(plan());
        launcher.observe_gate(GateStatus::Evaluated(Vec::new()));
        let mut frames = frame_stats();
        frames.rejected_native_frames = 1;
        frames.rejected_settlements = 2;
        launcher.observe_frame_loop(frames);
        assert_eq!(
            launcher.decide(),
            LaunchVerdict::Blocked(vec![
                LaunchBlock::RejectedFrames(1),
                LaunchBlock::RejectedSettlements(2),
            ])
        );
    }

    #[test]
    fn mode_mismatch_blocks() {
        let mut launcher = LauncherModel::new();
        launcher.expect_preset(Preset::Quality);
        launcher.select_plan(plan());
        launcher.observe_frame_loop(frame_stats());
        launcher.observe_gate(GateStatus::Evaluated(Vec::new()));
        assert_eq!(
            launcher.decide(),
            LaunchVerdict::Blocked(vec![LaunchBlock::ModeMismatch {
                expected: Preset::Quality,
                actual: Preset::Performance,
            }])
        );
    }

    #[test]
    fn observations_and_decisions_are_counted() {
        let mut launcher = LauncherModel::new();
        launcher.expect_preset(Preset::Quality);
        launcher.select_plan(plan());
        launcher.observe_frame_loop(frame_stats());
        launcher.observe_gate(GateStatus::Evaluated(Vec::new()));
        assert!(!launcher.decide().is_synthetic_ready());
        let stats = launcher.stats();
        assert_eq!(stats.plan_selections, 1);
        assert_eq!(stats.expected_mode_sets, 1);
        assert_eq!(stats.gate_observations, 1);
        assert_eq!(stats.frame_observations, 1);
        assert_eq!(stats.decisions, 1);
        assert_eq!(stats.blocked_decisions, 1);
        assert_eq!(stats.synthetic_ready_decisions, 0);
    }
}
