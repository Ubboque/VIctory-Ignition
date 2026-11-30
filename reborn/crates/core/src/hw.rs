//! Hardware profile container. Detection is deliberately separated from the
//! data model so tests and benchmarks can use an explicit profile.

use crate::{Bytes, config::Preset};

/// Capability snapshot used by AutoTune and bounded worker pools.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HardwareProfile {
    pub physical_cores: usize,
    pub logical_threads: usize,
    pub simd: String,
    pub system_ram: Bytes,
    pub gpu_name: String,
    pub gpu_architecture: String,
    pub dedicated_vram: Bytes,
    pub rebar: bool,
    pub shader_model: String,
    pub wave_size: u32,
}

impl HardwareProfile {
    /// Conservative profile from information available without OS-specific
    /// APIs. Unknown fields remain zero/empty; callers must not infer success.
    pub fn conservative() -> Self {
        let logical = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Self {
            physical_cores: logical.max(1) / 2,
            logical_threads: logical,
            simd: String::new(),
            system_ram: 0,
            gpu_name: String::new(),
            gpu_architecture: String::new(),
            dedicated_vram: 0,
            rebar: false,
            shader_model: String::new(),
            wave_size: 0,
        }
    }

    /// The declared primary development target. This is a target description,
    /// not a claim that the current machine has been detected as it.
    pub fn primary_target() -> Self {
        Self {
            physical_cores: 6,
            logical_threads: 12,
            simd: "AVX2".to_owned(),
            system_ram: 16 * 1024 * 1024 * 1024,
            gpu_name: "NVIDIA GeForce RTX 3060".to_owned(),
            gpu_architecture: "Ampere".to_owned(),
            dedicated_vram: 12 * 1024 * 1024 * 1024,
            rebar: false,
            shader_model: "6.8".to_owned(),
            wave_size: 32,
        }
    }

    pub fn worker_budget(&self, preset: Preset) -> usize {
        let physical = self.physical_cores.max(1);
        let logical = self.logical_threads.max(physical);
        let base = match preset {
            Preset::Quality => logical.min(physical + physical / 2),
            Preset::Balanced => physical,
            Preset::Performance => physical.max(2),
            Preset::DogShit => physical.max(2),
        };
        base.max(1).min(logical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_budget_is_bounded_by_detected_threads() {
        let profile = HardwareProfile::primary_target();
        for preset in [
            Preset::Quality,
            Preset::Balanced,
            Preset::Performance,
            Preset::DogShit,
        ] {
            let workers = profile.worker_budget(preset);
            assert!(workers >= 1);
            assert!(workers <= profile.logical_threads);
        }
    }
}
