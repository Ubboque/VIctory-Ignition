use std::collections::HashMap;

use victory_reborn_core::{Bytes, ResourceId};

/// Explicit local/shared VRAM budget. Reserves are held before speculative
/// streaming so FG, upscaling, and render targets cannot be starved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResidencyBudget {
    pub dxgi_local_budget: Bytes,
    pub fg_reserve: Bytes,
    pub upscale_reserve: Bytes,
    pub render_target_reserve: Bytes,
    pub transient_reserve: Bytes,
}

impl ResidencyBudget {
    pub fn mandatory_reserve(&self) -> Bytes {
        self.fg_reserve
            .saturating_add(self.upscale_reserve)
            .saturating_add(self.render_target_reserve)
            .saturating_add(self.transient_reserve)
    }

    pub fn available_for_streaming(&self, local_used: Bytes) -> Bytes {
        self.dxgi_local_budget
            .saturating_sub(local_used)
            .saturating_sub(self.mandatory_reserve())
    }

    pub fn over_budget(&self, local_used: Bytes) -> bool {
        local_used.saturating_add(self.mandatory_reserve()) > self.dxgi_local_budget
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResidencyError {
    AlreadyResident(ResourceId),
    UnknownResource(ResourceId),
    OutOfBudget {
        id: ResourceId,
        need: Bytes,
        local_used: Bytes,
        available: Bytes,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ResidencyStats {
    pub resident_resources: usize,
    pub resident_bytes: Bytes,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    bytes: Bytes,
}

/// Explicit residency ledger for synthetic and future D3D12 adapters.
///
/// This does not query DXGI and does not claim that committed CPU bytes are
/// VRAM. Callers supply `local_used` from an authoritative hardware query.
#[derive(Clone, Debug, Default)]
pub struct ResidencyTracker {
    entries: HashMap<ResourceId, Entry>,
}

impl ResidencyTracker {
    pub fn make_resident(
        &mut self,
        id: ResourceId,
        bytes: Bytes,
        budget: ResidencyBudget,
        local_used: Bytes,
    ) -> Result<(), ResidencyError> {
        if self.entries.contains_key(&id) {
            return Err(ResidencyError::AlreadyResident(id));
        }
        let available = budget.available_for_streaming(local_used);
        if bytes > available {
            return Err(ResidencyError::OutOfBudget {
                id,
                need: bytes,
                local_used,
                available,
            });
        }
        self.entries.insert(id, Entry { bytes });
        Ok(())
    }

    pub fn release(&mut self, id: ResourceId) -> Result<Bytes, ResidencyError> {
        let entry = self
            .entries
            .remove(&id)
            .ok_or(ResidencyError::UnknownResource(id))?;
        Ok(entry.bytes)
    }

    pub fn stats(&self) -> ResidencyStats {
        ResidencyStats {
            resident_resources: self.entries.len(),
            resident_bytes: self
                .entries
                .values()
                .fold(0, |total, entry| total.saturating_add(entry.bytes)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_budget_preserves_mandatory_reserves() {
        let budget = ResidencyBudget {
            dxgi_local_budget: 1000,
            fg_reserve: 100,
            upscale_reserve: 50,
            render_target_reserve: 200,
            transient_reserve: 50,
        };
        assert_eq!(budget.mandatory_reserve(), 400);
        assert_eq!(budget.available_for_streaming(500), 100);
        assert!(budget.over_budget(700));
    }

    #[test]
    fn residency_rejects_duplicate_and_over_budget_claims() {
        let budget = ResidencyBudget {
            dxgi_local_budget: 1000,
            fg_reserve: 100,
            upscale_reserve: 50,
            render_target_reserve: 200,
            transient_reserve: 50,
        };
        let mut tracker = ResidencyTracker::default();
        let id = ResourceId::new(1);
        tracker.make_resident(id, 100, budget, 500).unwrap();
        assert_eq!(
            tracker.make_resident(id, 100, budget, 500),
            Err(ResidencyError::AlreadyResident(id))
        );
        assert!(matches!(
            tracker.make_resident(ResourceId::new(2), 101, budget, 500),
            Err(ResidencyError::OutOfBudget { .. })
        ));
        let stats = tracker.stats();
        assert_eq!(stats.resident_resources, 1);
        assert_eq!(stats.resident_bytes, 100);
        assert_eq!(tracker.release(id).unwrap(), 100);
        assert_eq!(tracker.stats(), ResidencyStats::default());
    }
}
