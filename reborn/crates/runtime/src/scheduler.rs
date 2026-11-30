use victory_reborn_core::config::RebuildConfig;

/// Bounded worker budget. Actual pools consume these numbers; no subsystem may
/// create an unbounded thread or queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkerBudget {
    pub shader: usize,
    pub stream: usize,
    pub reclaim: usize,
}

impl WorkerBudget {
    pub fn from_config(config: &RebuildConfig) -> Self {
        Self {
            shader: config.shader_workers.max(1),
            stream: config.stream_workers.max(1),
            reclaim: config.reclaim_workers.max(1),
        }
    }

    pub fn total(&self) -> usize {
        self.shader
            .saturating_add(self.stream)
            .saturating_add(self.reclaim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_core::{config::Preset, hw::HardwareProfile};

    #[test]
    fn budget_is_bounded_for_every_preset() {
        let profile = HardwareProfile::primary_target();
        for preset in [
            Preset::Quality,
            Preset::Balanced,
            Preset::Performance,
            Preset::DogShit,
        ] {
            let config = RebuildConfig::for_preset(&profile, preset);
            let budget = WorkerBudget::from_config(&config);
            assert!(budget.shader >= 1 && budget.stream >= 1 && budget.reclaim >= 1);
            assert!(budget.total() <= 16);
        }
    }
}
