//! Bounded native/display boundary for a standalone present adapter.
//!
//! `FrameLoop` owns the only submission queue. This module only converts an
//! already-accepted `PresentPlan` into display intents: one native intent and,
//! when policy says FG is active, policy-only proxy intents that reuse the
//! native submission fence. Proxy intents never open a submission frame, signal
//! a fence, enter native frame statistics, or claim a Streamline/FSR frame was
//! generated. A real adapter must call a swap chain at most once per native
//! intent and must keep its own graphics-queue fence separate.

use victory_reborn_core::{Fence, FrameId};

use crate::present::PresentPlan;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentBoundaryError {
    StaleFrame(FrameId),
    FenceMismatch {
        frame: FrameId,
        expected: Fence,
        actual: Fence,
    },
    InvalidDisplayCount(FrameId),
}

impl core::fmt::Display for PresentBoundaryError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::StaleFrame(frame) => write!(f, "display frame {frame:?} is stale or repeated"),
            Self::FenceMismatch {
                frame,
                expected,
                actual,
            } => write!(
                f,
                "display frame {frame:?} FG input fence {actual:?} does not match {expected:?}"
            ),
            Self::InvalidDisplayCount(frame) => {
                write!(f, "display frame {frame:?} has zero displayed intents")
            }
        }
    }
}

impl std::error::Error for PresentBoundaryError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayKind {
    Native,
    FramegenProxy,
}

impl DisplayKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::FramegenProxy => "framegen-proxy",
        }
    }
}

/// One display intent. `fence` is always the native submission fence carried
/// by the accepted `PresentPlan`; a proxy intent never creates a new fence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayIntent {
    pub kind: DisplayKind,
    pub native_frame: FrameId,
    pub fence: Fence,
    pub display_index: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisplayBoundaryStats {
    pub native_intents: u64,
    pub proxy_intents: u64,
    pub rejected_frames: u64,
    pub fence_mismatches: u64,
    pub invalid_display_counts: u64,
}

/// Pure, in-memory boundary from native present plans to display intents.
#[derive(Clone, Debug, Default)]
pub struct DisplayBoundary {
    last_frame: Option<FrameId>,
    stats: DisplayBoundaryStats,
}

impl DisplayBoundary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Accepts one native present plan and returns its bounded display intents.
    /// Every accepted plan yields exactly one native intent; remaining intents
    /// are policy-only proxy frames from the same native submission fence.
    pub fn accept(
        &mut self,
        plan: PresentPlan,
    ) -> Result<Vec<DisplayIntent>, PresentBoundaryError> {
        if let Some(last) = self.last_frame
            && plan.native_frame <= last
        {
            self.stats.rejected_frames = self.stats.rejected_frames.saturating_add(1);
            return Err(PresentBoundaryError::StaleFrame(plan.native_frame));
        }
        if plan.displayed_frames == 0 {
            self.stats.invalid_display_counts = self.stats.invalid_display_counts.saturating_add(1);
            return Err(PresentBoundaryError::InvalidDisplayCount(plan.native_frame));
        }
        if let Some(input) = plan.framegen_input
            && (input.frame != plan.native_frame || input.fence != plan.present_fence)
        {
            self.stats.fence_mismatches = self.stats.fence_mismatches.saturating_add(1);
            return Err(PresentBoundaryError::FenceMismatch {
                frame: plan.native_frame,
                expected: plan.present_fence,
                actual: input.fence,
            });
        }

        let mut intents =
            Vec::with_capacity(usize::try_from(plan.displayed_frames).unwrap_or(usize::MAX));
        intents.push(DisplayIntent {
            kind: DisplayKind::Native,
            native_frame: plan.native_frame,
            fence: plan.present_fence,
            display_index: 0,
        });
        for display_index in 1..plan.displayed_frames {
            intents.push(DisplayIntent {
                kind: DisplayKind::FramegenProxy,
                native_frame: plan.native_frame,
                fence: plan.present_fence,
                display_index,
            });
        }

        self.last_frame = Some(plan.native_frame);
        self.stats.native_intents = self.stats.native_intents.saturating_add(1);
        self.stats.proxy_intents = self
            .stats
            .proxy_intents
            .saturating_add(u64::from(plan.displayed_frames.saturating_sub(1)));
        Ok(intents)
    }

    pub fn stats(&self) -> DisplayBoundaryStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present::{FramegenInput, PresentTiming};
    use victory_reborn_core::{FenceSerial, QueueId};

    fn fence(serial: u64) -> Fence {
        Fence::new(QueueId::COPY, FenceSerial::new(serial))
    }

    fn plan(frame: u64, displayed: u32, fg: bool) -> PresentPlan {
        PresentPlan {
            native_frame: FrameId::new(frame),
            present_fence: fence(frame + 1),
            displayed_frames: displayed,
            framegen_input: fg.then_some(FramegenInput {
                frame: FrameId::new(frame),
                fence: fence(frame + 1),
            }),
            cleared_tags: !fg,
            timing: PresentTiming::default(),
        }
    }

    #[test]
    fn proxy_intents_reuse_the_native_fence_and_never_create_submissions() {
        let mut boundary = DisplayBoundary::new();
        let intents = boundary.accept(plan(1, 2, true)).unwrap();
        assert_eq!(intents.len(), 2);
        assert_eq!(intents[0].kind, DisplayKind::Native);
        assert_eq!(intents[1].kind, DisplayKind::FramegenProxy);
        assert_eq!(intents[0].fence, fence(2));
        assert_eq!(intents[1].fence, fence(2));
        assert_eq!(intents[0].display_index, 0);
        assert_eq!(intents[1].display_index, 1);
        let stats = boundary.stats();
        assert_eq!(stats.native_intents, 1);
        assert_eq!(stats.proxy_intents, 1);
        assert_eq!(stats.rejected_frames, 0);
        assert_eq!(stats.fence_mismatches, 0);
    }

    #[test]
    fn native_only_plan_has_no_proxy_intent() {
        let mut boundary = DisplayBoundary::new();
        let intents = boundary.accept(plan(1, 1, false)).unwrap();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].kind, DisplayKind::Native);
        assert_eq!(boundary.stats().proxy_intents, 0);
    }

    #[test]
    fn stale_or_repeated_native_frames_are_rejected() {
        let mut boundary = DisplayBoundary::new();
        boundary.accept(plan(2, 2, true)).unwrap();
        assert_eq!(
            boundary.accept(plan(2, 2, true)),
            Err(PresentBoundaryError::StaleFrame(FrameId::new(2)))
        );
        assert_eq!(
            boundary.accept(plan(1, 2, true)),
            Err(PresentBoundaryError::StaleFrame(FrameId::new(1)))
        );
        assert_eq!(boundary.stats().rejected_frames, 2);
    }

    #[test]
    fn mismatched_fg_fence_is_rejected_before_any_intent_is_published() {
        let mut boundary = DisplayBoundary::new();
        let mut bad = plan(1, 2, true);
        bad.framegen_input = Some(FramegenInput {
            frame: FrameId::new(1),
            fence: fence(99),
        });
        assert_eq!(
            boundary.accept(bad),
            Err(PresentBoundaryError::FenceMismatch {
                frame: FrameId::new(1),
                expected: fence(2),
                actual: fence(99),
            })
        );
        assert_eq!(boundary.stats().fence_mismatches, 1);
        assert_eq!(boundary.stats().native_intents, 0);
    }

    #[test]
    fn zero_display_count_fails_closed() {
        let mut boundary = DisplayBoundary::new();
        assert_eq!(
            boundary.accept(plan(1, 0, false)),
            Err(PresentBoundaryError::InvalidDisplayCount(FrameId::new(1)))
        );
        assert_eq!(boundary.stats().invalid_display_counts, 1);
    }
}
