#![forbid(unsafe_code)]
//! Fail-closed readiness for resources the runtime must have before drawing.
//!
//! This is deliberately independent of the renderer and the title runtime. An
//! adapter marks only resources whose authoritative upload or pipeline
//! creation has completed; a speculative resource can be present without being
//! required. `is_fully_ready` is false for any required pending/failed item.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ResourceKind {
    Shader,
    Pipeline,
    Texture,
    Geometry,
    Audio,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ResourceKey {
    pub kind: ResourceKind,
    pub id: u64,
}

impl ResourceKey {
    pub const fn new(kind: ResourceKind, id: u64) -> Self {
        Self { kind, id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadinessState {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadinessSnapshot {
    pub required: usize,
    pub ready: usize,
    pub pending: usize,
    pub failed: usize,
    pub missing: Vec<ResourceKey>,
    pub failures: Vec<(ResourceKey, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct ReadinessSet {
    required: BTreeSet<ResourceKey>,
    states: BTreeMap<ResourceKey, ReadinessState>,
    failure_reasons: BTreeMap<ResourceKey, String>,
}

impl ReadinessSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a resource to the required set. A resource already marked ready
    /// stays ready; a failed one stays failed.
    pub fn require(&mut self, key: ResourceKey) {
        self.required.insert(key);
        self.states.entry(key).or_insert(ReadinessState::Pending);
    }

    pub fn require_many(&mut self, keys: impl IntoIterator<Item = ResourceKey>) {
        for key in keys {
            self.require(key);
        }
    }

    /// Marks a verified resource ready. A failed resource cannot be silently
    /// promoted; the caller must reset the readiness entry first.
    pub fn mark_ready(&mut self, key: ResourceKey) -> Result<(), ReadinessError> {
        if self.states.get(&key) == Some(&ReadinessState::Failed) {
            return Err(ReadinessError::FailedResourceCannotBecomeReady(key));
        }
        self.states.insert(key, ReadinessState::Ready);
        self.failure_reasons.remove(&key);
        Ok(())
    }

    /// Marks a required or speculative resource failed with a bounded reason.
    pub fn mark_failed(
        &mut self,
        key: ResourceKey,
        reason: impl Into<String>,
    ) -> Result<(), ReadinessError> {
        let reason = reason.into();
        if reason.len() > 512 {
            return Err(ReadinessError::FailureReasonTooLong);
        }
        self.states.insert(key, ReadinessState::Failed);
        self.failure_reasons.insert(key, reason);
        Ok(())
    }

    /// Removes a ready resource from the required set and forgets its state.
    /// A required pending/failed resource cannot be retired: that would open
    /// the gate without the resource ever having become usable. The caller must
    /// reclaim resources before retiring their readiness entries.
    pub fn retire(&mut self, key: ResourceKey) -> Result<(), ReadinessError> {
        if self.required.contains(&key) && self.state(key) != ReadinessState::Ready {
            return Err(ReadinessError::RequiredResourceNotReady(key));
        }
        self.required.remove(&key);
        self.states.remove(&key);
        self.failure_reasons.remove(&key);
        Ok(())
    }

    /// Clears a prior failure so a retry can become ready. Required membership
    /// is preserved.
    pub fn reset(&mut self, key: ResourceKey) {
        self.states.insert(key, ReadinessState::Pending);
        self.failure_reasons.remove(&key);
    }

    pub fn state(&self, key: ResourceKey) -> ReadinessState {
        self.states
            .get(&key)
            .copied()
            .unwrap_or(ReadinessState::Pending)
    }

    pub fn is_ready(&self, key: ResourceKey) -> bool {
        self.state(key) == ReadinessState::Ready
    }

    pub fn is_fully_ready(&self) -> bool {
        self.required
            .iter()
            .all(|key| self.state(*key) == ReadinessState::Ready)
    }

    pub fn missing(&self) -> Vec<ResourceKey> {
        self.required
            .iter()
            .copied()
            .filter(|key| self.state(*key) != ReadinessState::Ready)
            .collect()
    }

    pub fn failures(&self) -> Vec<(ResourceKey, String)> {
        self.failure_reasons
            .iter()
            .map(|(key, reason)| (*key, reason.clone()))
            .collect()
    }

    pub fn count(&self, kind: ResourceKind) -> usize {
        self.required.iter().filter(|key| key.kind == kind).count()
    }

    pub fn snapshot(&self) -> ReadinessSnapshot {
        let required = self.required.len();
        let ready = self
            .required
            .iter()
            .filter(|key| self.state(**key) == ReadinessState::Ready)
            .count();
        let pending = self
            .required
            .iter()
            .filter(|key| self.state(**key) == ReadinessState::Pending)
            .count();
        let failed = self
            .required
            .iter()
            .filter(|key| self.state(**key) == ReadinessState::Failed)
            .count();
        ReadinessSnapshot {
            required,
            ready,
            pending,
            failed,
            missing: self.missing(),
            failures: self.failures(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReadinessError {
    FailedResourceCannotBecomeReady(ResourceKey),
    RequiredResourceNotReady(ResourceKey),
    FailureReasonTooLong,
}

impl core::fmt::Display for ReadinessError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::FailedResourceCannotBecomeReady(key) => {
                write!(f, "failed resource {key:?} cannot become ready")
            }
            Self::RequiredResourceNotReady(key) => {
                write!(
                    f,
                    "required resource {key:?} is not ready and cannot be retired"
                )
            }
            Self::FailureReasonTooLong => write!(f, "readiness failure reason exceeds 512 bytes"),
        }
    }
}

impl std::error::Error for ReadinessError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: ResourceKind, id: u64) -> ResourceKey {
        ResourceKey::new(kind, id)
    }

    #[test]
    fn required_pending_resource_blocks_the_gate() {
        let mut set = ReadinessSet::new();
        set.require(key(ResourceKind::Texture, 7));
        assert!(!set.is_fully_ready());
        set.mark_ready(key(ResourceKind::Texture, 7)).unwrap();
        assert!(set.is_fully_ready());
    }

    #[test]
    fn speculative_ready_resource_does_not_satisfy_missing_requirement() {
        let mut set = ReadinessSet::new();
        set.require(key(ResourceKind::Geometry, 1));
        set.mark_ready(key(ResourceKind::Texture, 99)).unwrap();
        assert!(!set.is_fully_ready());
        assert_eq!(set.missing(), vec![key(ResourceKind::Geometry, 1)]);
    }

    #[test]
    fn failure_is_visible_and_not_promoted_implicitly() {
        let mut set = ReadinessSet::new();
        let texture = key(ResourceKind::Texture, 3);
        set.require(texture);
        set.mark_failed(texture, "copy verification mismatch")
            .unwrap();
        assert!(!set.is_fully_ready());
        assert_eq!(set.snapshot().failed, 1);
        assert!(set.mark_ready(texture).is_err());
        set.reset(texture);
        set.mark_ready(texture).unwrap();
        assert!(set.is_fully_ready());
    }

    #[test]
    fn retired_resource_must_be_ready_and_then_stops_blocking() {
        let mut set = ReadinessSet::new();
        let texture = key(ResourceKind::Texture, 4);
        set.require(texture);
        assert!(!set.is_fully_ready());
        assert!(set.retire(texture).is_err());
        set.mark_ready(texture).unwrap();
        set.retire(texture).unwrap();
        assert!(set.is_fully_ready());
        assert_eq!(set.count(ResourceKind::Texture), 0);
    }

    #[test]
    fn counts_are_per_kind_and_failure_reason_is_bounded() {
        let mut set = ReadinessSet::new();
        set.require_many([
            key(ResourceKind::Shader, 1),
            key(ResourceKind::Pipeline, 2),
            key(ResourceKind::Audio, 3),
        ]);
        assert_eq!(set.count(ResourceKind::Shader), 1);
        assert_eq!(set.count(ResourceKind::Audio), 1);
        assert!(
            set.mark_failed(key(ResourceKind::Pipeline, 2), "x".repeat(513))
                .is_err()
        );
    }
}
