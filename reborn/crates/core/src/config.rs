//! Bounded configuration model. The rebuild deliberately does not expose one
//! environment flag per internal decision; policy is expressed through presets
//! and explicit budgets.

use crate::{Bytes, hw::HardwareProfile};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Preset {
    Quality,
    Balanced,
    Performance,
    DogShit,
}

impl Preset {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::DogShit => "dog-shit",
        }
    }
}

/// All memory values are budgets, not promises of measured consumption.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebuildConfig {
    pub preset: Preset,
    pub native_cap_fps: Option<u32>,
    pub frame_gen_multiplier: u32,
    pub max_committed_bytes: Bytes,
    pub max_shared_gpu_bytes: Bytes,
    pub heap_block_bytes: Bytes,
    pub upload_ring_bytes: Bytes,
    pub shader_workers: usize,
    pub stream_workers: usize,
    pub reclaim_workers: usize,
}

impl RebuildConfig {
    pub fn recommended(profile: &HardwareProfile) -> Self {
        Self::for_preset(profile, Preset::Performance)
    }

    pub fn for_preset(profile: &HardwareProfile, preset: Preset) -> Self {
        let gib = 1024u64 * 1024 * 1024;
        let ram = if profile.system_ram > 0 {
            profile.system_ram
        } else {
            16 * gib
        };
        let vram = if profile.dedicated_vram > 0 {
            profile.dedicated_vram
        } else {
            12 * gib
        };
        let workers = profile.worker_budget(preset);
        let shader_workers = workers.saturating_sub(2).max(1);
        let stream_workers = workers.saturating_sub(3).max(1);
        let reclaim_workers = 1;
        let committed = ram.min(10 * gib);
        let shared = (ram / 8).min(2 * gib);
        let (heap_block, upload_ring, native_cap) = match preset {
            Preset::Quality => (64 << 20, 256 << 20, None),
            Preset::Balanced => (64 << 20, 192 << 20, Some(30)),
            Preset::Performance => (64 << 20, 128 << 20, Some(30)),
            Preset::DogShit => (32 << 20, 96 << 20, Some(30)),
        };
        Self {
            preset,
            native_cap_fps: native_cap,
            frame_gen_multiplier: 2,
            max_committed_bytes: committed,
            max_shared_gpu_bytes: shared,
            heap_block_bytes: heap_block.min(vram.max(heap_block)),
            upload_ring_bytes: upload_ring,
            shader_workers,
            stream_workers,
            reclaim_workers,
        }
    }

    /// Displayed FPS is derived from native FPS and FG; it never changes the
    /// recorded native frame identity.
    pub fn displayed_fps(&self) -> Option<u32> {
        self.native_cap_fps
            .map(|n| n.saturating_mul(self.frame_gen_multiplier.max(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommended_target_matches_project_10gb_budgets() {
        let config = RebuildConfig::recommended(&HardwareProfile::primary_target());
        assert!(config.max_committed_bytes <= 10 * 1024 * 1024 * 1024);
        assert!(config.max_shared_gpu_bytes <= 2 * 1024 * 1024 * 1024);
        assert_eq!(config.native_cap_fps, Some(30));
        assert_eq!(config.displayed_fps(), Some(60));
    }

    #[test]
    fn frame_generation_does_not_change_native_cap() {
        let mut config = RebuildConfig::recommended(&HardwareProfile::primary_target());
        config.frame_gen_multiplier = 4;
        assert_eq!(config.native_cap_fps, Some(30));
        assert_eq!(config.displayed_fps(), Some(120));
    }
}
