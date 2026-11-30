use victory_reborn_core::Bytes;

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
}
