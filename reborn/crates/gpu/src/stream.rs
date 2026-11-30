//! Bounded predictive streaming policy for synthetic and future device
//! adapters. This module decides *which* resources should be prefetched or
//! considered for deload; it never performs I/O, commits backing, or releases
//! a resource with outstanding work.

use std::collections::{HashMap, HashSet};

use victory_reborn_core::{Bytes, FrameId, ResourceId};
use victory_reborn_memory::ResourceHandle;

use crate::{ResidencyBudget, ResidencyError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamClass {
    Texture,
    Geometry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamAction {
    /// Begin a bounded speculative residency claim before observed use.
    Prefetch { at: FrameId },
    /// A deload may be attempted. The registry claim/finalise sequence is the
    /// authority on references, generation, and fence completion.
    DeloadCandidate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamDecision {
    pub handle: ResourceHandle,
    pub bytes: Bytes,
    pub class: StreamClass,
    pub action: StreamAction,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamError {
    UnknownResource(ResourceId),
    ClaimOverflow(ResourceId),
}

impl core::fmt::Display for StreamError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownResource(id) => write!(f, "unknown streaming resource {id:?}"),
            Self::ClaimOverflow(id) => write!(f, "streaming claim overflow for {id:?}"),
        }
    }
}

impl std::error::Error for StreamError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamPolicy {
    /// Hard upper bound on history entries. Eviction is oldest-observation
    /// first, never unbounded growth.
    pub max_history: usize,
    /// Predict only within this many native frames.
    pub lookahead_frames: u64,
    /// Bytes reserved for speculative claims, independent of mandatory
    /// FG/upscale/render-target/transient reserves.
    pub max_predicted_bytes: Bytes,
    /// A resource idle for at least this many frames may be a deload candidate.
    pub idle_frames: u64,
}

impl StreamPolicy {
    /// Conservative policy for the target hardware. Values are policy choices,
    /// not measurements.
    pub const fn bounded_for_target() -> Self {
        Self {
            max_history: 4096,
            lookahead_frames: 3,
            max_predicted_bytes: 128 * 1024 * 1024,
            idle_frames: 30,
        }
    }

    pub fn validate(&self) -> Result<(), StreamError> {
        if self.max_history == 0 {
            return Err(StreamError::ClaimOverflow(ResourceId::new(0)));
        }
        Ok(())
    }
}

impl Default for StreamPolicy {
    fn default() -> Self {
        Self::bounded_for_target()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreamStats {
    pub history_entries: usize,
    pub active_claims: usize,
    pub predicted_bytes: Bytes,
    pub deload_candidates: usize,
}

#[derive(Clone, Copy, Debug)]
struct History {
    handle: ResourceHandle,
    bytes: Bytes,
    class: StreamClass,
    previous: Option<FrameId>,
    last: FrameId,
    stride: Option<u64>,
    claims: u32,
}

/// Bounded streaming history. Observations carry authoritative resource
/// handles; the planner does not invent identities or backing.
#[derive(Clone, Debug)]
pub struct StreamPlanner {
    policy: StreamPolicy,
    history: HashMap<ResourceId, History>,
}

impl StreamPlanner {
    pub fn new(policy: StreamPolicy) -> Result<Self, StreamError> {
        policy.validate()?;
        Ok(Self {
            policy,
            history: HashMap::with_capacity(policy.max_history.min(4096)),
        })
    }

    pub fn policy(&self) -> StreamPolicy {
        self.policy
    }

    /// Records a real observed or requested use. It does not commit memory.
    pub fn observe(
        &mut self,
        handle: ResourceHandle,
        bytes: Bytes,
        class: StreamClass,
        frame: FrameId,
    ) {
        if let Some(entry) = self.history.get_mut(&handle.id) {
            if entry.handle.generation != handle.generation {
                *entry = History {
                    handle,
                    bytes,
                    class,
                    previous: None,
                    last: frame,
                    stride: None,
                    claims: 0,
                };
                return;
            }
            let previous = entry.last;
            let limit = self.policy.lookahead_frames.max(1);
            let stride = match entry.previous {
                Some(older) => previous.get().saturating_sub(older.get()).max(1).min(limit),
                None => frame.get().saturating_sub(previous.get()).max(1).min(limit),
            };
            entry.previous = Some(previous);
            entry.last = frame;
            entry.stride = Some(stride);
            entry.bytes = bytes;
            entry.class = class;
            entry.handle = handle;
            return;
        }

        if self.history.len() >= self.policy.max_history {
            let oldest = self
                .history
                .iter()
                .min_by_key(|(id, entry)| (entry.last, **id))
                .map(|(id, _)| *id);
            if let Some(id) = oldest {
                self.history.remove(&id);
            }
        }

        self.history.insert(
            handle.id,
            History {
                handle,
                bytes,
                class,
                previous: None,
                last: frame,
                stride: None,
                claims: 0,
            },
        );
    }

    /// Reserves a prediction claim. A claimed resource is never returned as a
    /// deload candidate.
    pub fn claim(&mut self, id: ResourceId) -> Result<(), StreamError> {
        let entry = self
            .history
            .get_mut(&id)
            .ok_or(StreamError::UnknownResource(id))?;
        entry.claims = entry
            .claims
            .checked_add(1)
            .ok_or(StreamError::ClaimOverflow(id))?;
        Ok(())
    }

    pub fn release(&mut self, id: ResourceId) -> Result<(), StreamError> {
        let entry = self
            .history
            .get_mut(&id)
            .ok_or(StreamError::UnknownResource(id))?;
        entry.claims = entry.claims.saturating_sub(1);
        Ok(())
    }

    /// Produces deterministic, bounded decisions. `local_used` must come from
    /// an authoritative source at the device boundary; a benchmark proxy is
    /// labelled as such by the caller.
    pub fn plan(
        &self,
        frame: FrameId,
        budget: ResidencyBudget,
        local_used: Bytes,
    ) -> Result<Vec<StreamDecision>, ResidencyError> {
        let available = budget
            .available_for_streaming(local_used)
            .min(self.policy.max_predicted_bytes);
        if budget.over_budget(local_used) {
            return Ok(self.deload_decisions(frame));
        }

        let mut candidates = Vec::new();
        for entry in self.history.values() {
            let Some(stride) = entry.stride else {
                continue;
            };
            if stride == 0 || stride > self.policy.lookahead_frames {
                continue;
            }
            let predicted = FrameId::new(entry.last.get().saturating_add(stride));
            if predicted < frame
                || predicted.get() > frame.get().saturating_add(self.policy.lookahead_frames)
            {
                continue;
            }
            candidates.push((predicted, entry.handle.id, entry.bytes, *entry));
        }
        candidates.sort_by_key(|(at, id, _, _)| (*at, *id));

        let mut remaining = available;
        let mut predicted_ids = HashSet::new();
        let mut decisions = Vec::new();
        for (at, id, bytes, entry) in candidates {
            if bytes > remaining {
                continue;
            }
            remaining = remaining.saturating_sub(bytes);
            predicted_ids.insert(id);
            decisions.push(StreamDecision {
                handle: entry.handle,
                bytes: entry.bytes,
                class: entry.class,
                action: StreamAction::Prefetch { at },
            });
        }

        let mut deloads = self
            .deload_decisions(frame)
            .into_iter()
            .filter(|decision| !predicted_ids.contains(&decision.handle.id))
            .collect();
        decisions.append(&mut deloads);
        Ok(decisions)
    }

    fn deload_decisions(&self, frame: FrameId) -> Vec<StreamDecision> {
        let mut entries: Vec<&History> = self.history.values().collect();
        entries.sort_by_key(|entry| entry.handle.id);
        entries
            .into_iter()
            .filter(|entry| {
                entry.claims == 0
                    && entry
                        .stride
                        .is_none_or(|stride| entry.last.get().saturating_add(stride) < frame.get())
                    && frame.get().saturating_sub(entry.last.get()) >= self.policy.idle_frames
            })
            .map(|entry| StreamDecision {
                handle: entry.handle,
                bytes: entry.bytes,
                class: entry.class,
                action: StreamAction::DeloadCandidate,
            })
            .collect()
    }

    pub fn stats(&self, frame: FrameId) -> StreamStats {
        let predicted_bytes = self
            .history
            .values()
            .filter(|entry| entry.stride.is_some())
            .fold(0u64, |total, entry| total.saturating_add(entry.bytes));
        let deload_candidates = self
            .history
            .values()
            .filter(|entry| {
                entry.claims == 0
                    && entry
                        .stride
                        .is_none_or(|stride| entry.last.get().saturating_add(stride) < frame.get())
                    && frame.get().saturating_sub(entry.last.get()) >= self.policy.idle_frames
            })
            .count();
        StreamStats {
            history_entries: self.history.len(),
            active_claims: self
                .history
                .values()
                .filter(|entry| entry.claims > 0)
                .count(),
            predicted_bytes,
            deload_candidates,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_core::{Range64, ResourceId, state::ResourceClass};
    use victory_reborn_memory::UnifiedRegistry;

    fn handle(id: u64) -> ResourceHandle {
        let registry = UnifiedRegistry::new(2, victory_reborn_memory::SyntheticBacking::default());
        registry
            .declare_with_id(
                ResourceId::new(id),
                Range64::new(0, 64),
                ResourceClass::Buffer,
            )
            .unwrap()
    }

    fn budget() -> ResidencyBudget {
        ResidencyBudget {
            dxgi_local_budget: 1024 * 1024,
            fg_reserve: 64 * 1024,
            upscale_reserve: 32 * 1024,
            render_target_reserve: 128 * 1024,
            transient_reserve: 64 * 1024,
        }
    }

    fn policy() -> StreamPolicy {
        StreamPolicy {
            max_history: 4,
            lookahead_frames: 3,
            max_predicted_bytes: 512,
            idle_frames: 5,
        }
    }

    #[test]
    fn bounded_history_evicts_oldest_observation() {
        let mut planner = StreamPlanner::new(policy()).unwrap();
        for id in 1..=5 {
            planner.observe(handle(id), 64, StreamClass::Texture, FrameId::new(id));
        }
        let stats = planner.stats(FrameId::new(5));
        assert_eq!(stats.history_entries, 4);
        assert!(planner.claim(ResourceId::new(1)).is_err());
        assert!(planner.claim(ResourceId::new(5)).is_ok());
    }

    #[test]
    fn periodic_observation_produces_bounded_prefetch() {
        let mut planner = StreamPlanner::new(policy()).unwrap();
        let h = handle(10);
        planner.observe(h, 64, StreamClass::Texture, FrameId::new(10));
        planner.observe(h, 64, StreamClass::Texture, FrameId::new(13));
        planner.observe(h, 64, StreamClass::Texture, FrameId::new(16));
        let decisions = planner.plan(FrameId::new(17), budget(), 0).unwrap();
        assert_eq!(decisions.len(), 1);
        assert_eq!(
            decisions[0].action,
            StreamAction::Prefetch {
                at: FrameId::new(19)
            }
        );
        assert_eq!(decisions[0].bytes, 64);
    }

    #[test]
    fn prefetch_respects_speculative_byte_cap() {
        let mut policy = policy();
        policy.max_history = 16;
        let mut planner = StreamPlanner::new(policy).unwrap();
        for id in 1..=9 {
            let h = handle(id);
            planner.observe(h, 64, StreamClass::Geometry, FrameId::new(10));
            planner.observe(h, 64, StreamClass::Geometry, FrameId::new(13));
        }
        let decisions = planner.plan(FrameId::new(14), budget(), 0).unwrap();
        let prefetches = decisions
            .iter()
            .filter(|decision| matches!(decision.action, StreamAction::Prefetch { .. }))
            .count();
        assert_eq!(prefetches, 8);
    }

    #[test]
    fn deload_requires_idle_no_stride_and_no_claim() {
        let mut planner = StreamPlanner::new(policy()).unwrap();
        let idle = handle(20);
        let claimed = handle(21);
        planner.observe(idle, 64, StreamClass::Texture, FrameId::new(10));
        planner.observe(claimed, 64, StreamClass::Texture, FrameId::new(10));
        planner.claim(claimed.id).unwrap();
        let decisions = planner.plan(FrameId::new(20), budget(), 0).unwrap();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].handle.id, idle.id);
        assert_eq!(decisions[0].action, StreamAction::DeloadCandidate);
    }

    #[test]
    fn over_budget_suppresses_prefetch_but_keeps_deload_candidates() {
        let mut planner = StreamPlanner::new(policy()).unwrap();
        let periodic = handle(30);
        let idle = handle(31);
        planner.observe(periodic, 64, StreamClass::Texture, FrameId::new(10));
        planner.observe(periodic, 64, StreamClass::Texture, FrameId::new(13));
        planner.observe(idle, 64, StreamClass::Geometry, FrameId::new(10));
        let local_used = budget().dxgi_local_budget;
        let decisions = planner
            .plan(FrameId::new(20), budget(), local_used)
            .unwrap();
        assert_eq!(decisions.len(), 2);
        assert!(
            decisions
                .iter()
                .all(|d| d.action == StreamAction::DeloadCandidate)
        );
        assert!(decisions.iter().any(|d| d.handle.id == idle.id));
        assert!(decisions.iter().any(|d| d.handle.id == periodic.id));
    }

    #[test]
    fn expired_prediction_can_deload_but_an_active_claim_still_blocks_it() {
        let mut planner = StreamPlanner::new(policy()).unwrap();
        let h = handle(90);
        planner.observe(h, 64, StreamClass::Geometry, FrameId::new(1));
        planner.observe(h, 64, StreamClass::Geometry, FrameId::new(2));
        planner.claim(h.id).unwrap();
        assert!(
            planner
                .plan(FrameId::new(20), budget(), 0)
                .unwrap()
                .is_empty()
        );
        planner.release(h.id).unwrap();
        assert_eq!(
            planner.plan(FrameId::new(20), budget(), 0).unwrap()[0].action,
            StreamAction::DeloadCandidate
        );
    }

    #[test]
    fn a_new_resource_generation_cannot_inherit_a_prediction_or_claim() {
        let mut planner = StreamPlanner::new(policy()).unwrap();
        let old = handle(91);
        planner.observe(old, 64, StreamClass::Geometry, FrameId::new(1));
        planner.observe(old, 64, StreamClass::Geometry, FrameId::new(2));
        planner.claim(old.id).unwrap();
        let current = ResourceHandle {
            generation: old.generation.next(),
            ..old
        };
        planner.observe(current, 64, StreamClass::Geometry, FrameId::new(3));
        assert!(
            planner
                .plan(FrameId::new(3), budget(), 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(planner.stats(FrameId::new(3)).active_claims, 0);
    }
}
