//! Synthetic present and frame-generation input policy.
//!
//! This does not call DXGI, Streamline, or a swap chain. It models the contract
//! that a real adapter must keep: only native frames are submitted, FG inputs
//! are published in submission order and bounded, a present consumes only a
//! fresh input for its own frame, and displayed frames never re-enter native
//! submission or frame statistics.

use std::collections::VecDeque;

use victory_reborn_core::{Fence, FrameId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentError {
    InvalidPolicy,
    FramegenDisabled,
    StaleFrame,
    OutOfOrderInput(FrameId),
    PendingFull,
}

impl core::fmt::Display for PresentError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidPolicy => write!(f, "invalid present policy"),
            Self::FramegenDisabled => write!(f, "frame generation is disabled"),
            Self::StaleFrame => write!(f, "present frame is stale or repeated"),
            Self::OutOfOrderInput(frame) => {
                write!(f, "framegen input {frame:?} is out of submission order")
            }
            Self::PendingFull => write!(f, "bounded framegen input queue is full"),
        }
    }
}

impl std::error::Error for PresentError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentPolicy {
    pub fg_enabled: bool,
    pub fg_multiplier: u32,
    pub max_pending_fg_inputs: usize,
}

impl PresentPolicy {
    /// Source-defined policy for the target. `2` displayed frames per native
    /// frame with at most `8` pending FG inputs; these are bounds, not measured
    /// device capabilities or frame timings.
    pub const fn bounded_for_target() -> Self {
        Self {
            fg_enabled: true,
            fg_multiplier: 2,
            max_pending_fg_inputs: 8,
        }
    }

    pub const fn native_only() -> Self {
        Self {
            fg_enabled: false,
            fg_multiplier: 1,
            max_pending_fg_inputs: 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FramegenInput {
    pub frame: FrameId,
    pub fence: Fence,
}

/// Caller-supplied timing samples in microseconds. `None` means unavailable;
/// it is never replaced with a policy value or a synthetic guess.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PresentTiming {
    pub present_to_record_us: Option<u64>,
    pub present_to_submit_us: Option<u64>,
    pub tail_us: Option<u64>,
    pub card_wait_us: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentPlan {
    pub native_frame: FrameId,
    pub present_fence: Fence,
    pub displayed_frames: u32,
    pub framegen_input: Option<FramegenInput>,
    pub cleared_tags: bool,
    pub timing: PresentTiming,
}

impl PresentPlan {
    pub fn framegen_active(&self) -> bool {
        self.framegen_input.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PresentStats {
    pub native_presents: u64,
    pub displayed_frames: u64,
    pub fg_presents: u64,
    pub stale_inputs_cleared: u64,
    pub rejected_inputs: u64,
    pub pending_inputs: usize,
}

#[derive(Clone, Debug)]
pub struct PresentPlanner {
    policy: PresentPolicy,
    pending: VecDeque<FramegenInput>,
    last_presented: Option<FrameId>,
    last_input: Option<FrameId>,
    stats: PresentStats,
}

impl PresentPlanner {
    pub fn new(policy: PresentPolicy) -> Result<Self, PresentError> {
        if policy.fg_multiplier == 0 || policy.fg_multiplier > 6 {
            return Err(PresentError::InvalidPolicy);
        }
        if policy.max_pending_fg_inputs == 0 {
            return Err(PresentError::InvalidPolicy);
        }
        Ok(Self {
            policy,
            pending: VecDeque::with_capacity(policy.max_pending_fg_inputs),
            last_presented: None,
            last_input: None,
            stats: PresentStats::default(),
        })
    }

    pub fn policy(&self) -> PresentPolicy {
        self.policy
    }

    /// Validates a prospective FG input without mutating planner state. The
    /// frame-loop dispatcher calls this before opening a submission frame so a
    /// rejected input cannot leave a half-published native frame behind.
    pub fn preflight_submitted(&self, frame: FrameId) -> Result<(), PresentError> {
        if !self.policy.fg_enabled {
            return Err(PresentError::FramegenDisabled);
        }
        if let Some(last) = self.last_input
            && frame <= last
        {
            return Err(PresentError::OutOfOrderInput(frame));
        }
        if self.pending.len() >= self.policy.max_pending_fg_inputs {
            return Err(PresentError::PendingFull);
        }
        Ok(())
    }

    /// Publishes a FG input after its native submission. The fence must be the
    /// one produced by that submission, so a present cannot use an unsubmitted
    /// or stale list.
    pub fn note_submitted(&mut self, input: FramegenInput) -> Result<(), PresentError> {
        if !self.policy.fg_enabled {
            self.stats.rejected_inputs = self.stats.rejected_inputs.saturating_add(1);
            return Err(PresentError::FramegenDisabled);
        }
        if let Some(last) = self.last_input
            && input.frame <= last
        {
            self.stats.rejected_inputs = self.stats.rejected_inputs.saturating_add(1);
            return Err(PresentError::OutOfOrderInput(input.frame));
        }
        if self.pending.len() >= self.policy.max_pending_fg_inputs {
            self.stats.rejected_inputs = self.stats.rejected_inputs.saturating_add(1);
            return Err(PresentError::PendingFull);
        }
        self.pending.push_back(input);
        self.last_input = Some(input.frame);
        self.stats.pending_inputs = self.pending.len();
        Ok(())
    }

    /// Advances one native present. A fresh input for exactly this frame is
    /// consumed; older inputs are discarded and FG is switched off when no
    /// matching input exists. Displayed FG frames are counted only here.
    pub fn present_native(
        &mut self,
        frame: FrameId,
        present_fence: Fence,
        timing: PresentTiming,
    ) -> Result<PresentPlan, PresentError> {
        if let Some(last) = self.last_presented
            && frame <= last
        {
            return Err(PresentError::StaleFrame);
        }

        let mut stale = 0u64;
        while let Some(front) = self.pending.front() {
            if front.frame >= frame {
                break;
            }
            self.pending.pop_front();
            stale = stale.saturating_add(1);
        }

        let input = if self.policy.fg_enabled
            && self
                .pending
                .front()
                .is_some_and(|front| front.frame == frame)
        {
            self.pending.pop_front()
        } else {
            None
        };
        let framegen_active = input.is_some();
        let displayed_frames = if framegen_active {
            self.policy.fg_multiplier
        } else {
            1
        };
        let plan = PresentPlan {
            native_frame: frame,
            present_fence,
            displayed_frames,
            framegen_input: input,
            cleared_tags: !framegen_active,
            timing,
        };

        self.last_presented = Some(frame);
        self.stats.native_presents = self.stats.native_presents.saturating_add(1);
        self.stats.displayed_frames = self
            .stats
            .displayed_frames
            .saturating_add(u64::from(displayed_frames));
        if framegen_active {
            self.stats.fg_presents = self.stats.fg_presents.saturating_add(1);
        }
        self.stats.stale_inputs_cleared = self.stats.stale_inputs_cleared.saturating_add(stale);
        self.stats.pending_inputs = self.pending.len();
        Ok(plan)
    }

    pub fn stats(&self) -> PresentStats {
        let mut stats = self.stats;
        stats.pending_inputs = self.pending.len();
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_core::{FenceSerial, QueueId};

    fn fence(serial: u64) -> Fence {
        Fence::new(QueueId::GRAPHICS, FenceSerial::new(serial))
    }

    fn input(frame: u64, serial: u64) -> FramegenInput {
        FramegenInput {
            frame: FrameId::new(frame),
            fence: fence(serial),
        }
    }

    #[test]
    fn fresh_input_is_consumed_without_submitting_displayed_frames() {
        let mut planner = PresentPlanner::new(PresentPolicy::bounded_for_target()).unwrap();
        planner.note_submitted(input(1, 10)).unwrap();
        let plan = planner
            .present_native(FrameId::new(1), fence(10), PresentTiming::default())
            .unwrap();
        assert!(plan.framegen_active());
        assert_eq!(plan.displayed_frames, 2);
        assert_eq!(plan.framegen_input, Some(input(1, 10)));
        let stats = planner.stats();
        assert_eq!(stats.native_presents, 1);
        assert_eq!(stats.displayed_frames, 2);
        assert_eq!(stats.fg_presents, 1);
        assert_eq!(stats.pending_inputs, 0);
    }

    #[test]
    fn absent_or_stale_input_clears_tags_and_uses_one_native_display() {
        let mut planner = PresentPlanner::new(PresentPolicy::bounded_for_target()).unwrap();
        planner.note_submitted(input(1, 10)).unwrap();
        let plan = planner
            .present_native(FrameId::new(2), fence(11), PresentTiming::default())
            .unwrap();
        assert!(!plan.framegen_active());
        assert!(plan.cleared_tags);
        assert_eq!(plan.displayed_frames, 1);
        assert_eq!(planner.stats().stale_inputs_cleared, 1);
        assert_eq!(planner.stats().displayed_frames, 1);
    }

    #[test]
    fn pending_inputs_are_bounded_and_order_is_enforced() {
        let mut policy = PresentPolicy::bounded_for_target();
        policy.max_pending_fg_inputs = 1;
        let mut planner = PresentPlanner::new(policy).unwrap();
        planner.note_submitted(input(1, 1)).unwrap();
        assert_eq!(
            planner.note_submitted(input(2, 2)),
            Err(PresentError::PendingFull)
        );
        assert_eq!(planner.stats().rejected_inputs, 1);
        assert_eq!(planner.stats().pending_inputs, 1);
        assert_eq!(
            planner.note_submitted(input(0, 0)),
            Err(PresentError::OutOfOrderInput(FrameId::new(0)))
        );
    }

    #[test]
    fn out_of_order_and_disabled_inputs_fail_closed() {
        let mut planner = PresentPlanner::new(PresentPolicy::bounded_for_target()).unwrap();
        planner.note_submitted(input(2, 2)).unwrap();
        assert_eq!(
            planner.note_submitted(input(1, 1)),
            Err(PresentError::OutOfOrderInput(FrameId::new(1)))
        );
        let mut native = PresentPlanner::new(PresentPolicy::native_only()).unwrap();
        assert_eq!(
            native.note_submitted(input(1, 1)),
            Err(PresentError::FramegenDisabled)
        );
    }

    #[test]
    fn present_frames_must_advance() {
        let mut planner = PresentPlanner::new(PresentPolicy::native_only()).unwrap();
        planner
            .present_native(FrameId::new(4), fence(4), PresentTiming::default())
            .unwrap();
        assert_eq!(
            planner.present_native(FrameId::new(4), fence(4), PresentTiming::default()),
            Err(PresentError::StaleFrame)
        );
    }

    #[test]
    fn preflight_does_not_mutate_pending_state() {
        let mut policy = PresentPolicy::bounded_for_target();
        policy.max_pending_fg_inputs = 1;
        let mut planner = PresentPlanner::new(policy).unwrap();
        assert_eq!(planner.preflight_submitted(FrameId::new(1)), Ok(()));
        assert_eq!(planner.stats().pending_inputs, 0);
        assert_eq!(planner.stats().rejected_inputs, 0);
        planner.note_submitted(input(1, 1)).unwrap();
        assert_eq!(
            planner.preflight_submitted(FrameId::new(2)),
            Err(PresentError::PendingFull)
        );
        assert_eq!(planner.stats().pending_inputs, 1);
        assert_eq!(planner.stats().rejected_inputs, 0);
    }
}
