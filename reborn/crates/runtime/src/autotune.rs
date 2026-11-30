//! Synthetic AutoTune policy for the four graphics modes.
//!
//! This models launcher/menu decisions from source-derived rules. It does not
//! read or write game settings, set environment variables, or launch anything.
//! All budgets remain policy bounds, not measured memory or FPS results.

use victory_reborn_core::{
    Bytes,
    config::{Preset, RebuildConfig},
    hw::HardwareProfile,
};

const GIB: Bytes = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsoleProfile {
    SeriesX,
    SeriesS,
}

impl ConsoleProfile {
    pub const fn label(self) -> &'static str {
        match self {
            Self::SeriesX => "series-x",
            Self::SeriesS => "series-s",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpscaleQuality {
    Quality,
    Balanced,
    Performance,
}

impl UpscaleQuality {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FramegenKind {
    Auto,
    Fsr,
}

impl FramegenKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fsr => "fsr",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AutoTunePlan {
    pub preset: Preset,
    pub console: ConsoleProfile,
    pub render_width: u32,
    pub display_width: u32,
    pub upscale: UpscaleQuality,
    pub framegen: FramegenKind,
    pub native_cap_fps: u32,
    pub frame_multiplier: u32,
    pub committed_budget: Bytes,
    pub shared_budget: Bytes,
    pub upload_ring_bytes: Bytes,
}

impl AutoTunePlan {
    pub fn displayed_fps(&self) -> u32 {
        self.native_cap_fps * self.frame_multiplier.max(1)
    }
}

/// Source-derived launcher recommendation. A small host uses the performance
/// mode; otherwise quality is preferred. Framegen availability is supplied by
/// the caller because capability detection is deliberately not modelled here.
pub fn recommend_preset(profile: &HardwareProfile, fg_capable: bool) -> Preset {
    let small = profile.dedicated_vram < 12 * GIB
        || profile.system_ram < 24 * GIB
        || profile.logical_threads <= 12
        || !fg_capable;
    if small {
        Preset::Performance
    } else {
        Preset::Quality
    }
}

/// Builds one of the four menu modes. Every mode keeps a `30` native cap and
/// `2x` frame generation in the launcher policy; this is separate from the
/// internal `RebuildConfig::for_preset` quality cap of `None`.
pub fn plan_for_preset(
    profile: &HardwareProfile,
    preset: Preset,
    fg_capable: bool,
) -> AutoTunePlan {
    let config = RebuildConfig::for_preset(profile, preset);
    let (console, render_width, display_width, upscale) = match preset {
        Preset::Quality => (ConsoleProfile::SeriesX, 1440, 1440, UpscaleQuality::Quality),
        Preset::Balanced => (
            ConsoleProfile::SeriesX,
            1080,
            1440,
            UpscaleQuality::Balanced,
        ),
        Preset::Performance | Preset::DogShit => (
            ConsoleProfile::SeriesS,
            1080,
            1440,
            UpscaleQuality::Performance,
        ),
    };
    let framegen = if fg_capable {
        FramegenKind::Auto
    } else {
        FramegenKind::Fsr
    };
    AutoTunePlan {
        preset,
        console,
        render_width,
        display_width,
        upscale,
        framegen,
        native_cap_fps: 30,
        frame_multiplier: 2,
        committed_budget: config.max_committed_bytes,
        shared_budget: config.max_shared_gpu_bytes,
        upload_ring_bytes: config.upload_ring_bytes,
    }
}

pub fn recommended_plan(profile: &HardwareProfile, fg_capable: bool) -> AutoTunePlan {
    plan_for_preset(profile, recommend_preset(profile, fg_capable), fg_capable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_PRESETS: [Preset; 4] = [
        Preset::Quality,
        Preset::Balanced,
        Preset::Performance,
        Preset::DogShit,
    ];

    #[test]
    fn all_four_modes_keep_native_cap_and_frame_multiplier() {
        let profile = HardwareProfile::primary_target();
        for preset in ALL_PRESETS {
            let plan = plan_for_preset(&profile, preset, true);
            assert_eq!(plan.preset, preset);
            assert_eq!(plan.native_cap_fps, 30);
            assert_eq!(plan.frame_multiplier, 2);
            assert_eq!(plan.displayed_fps(), 60);
            assert_eq!(plan.framegen, FramegenKind::Auto);
        }
    }

    #[test]
    fn mode_mapping_matches_source_derived_plan() {
        let profile = HardwareProfile::primary_target();
        let quality = plan_for_preset(&profile, Preset::Quality, true);
        assert_eq!(quality.console, ConsoleProfile::SeriesX);
        assert_eq!((quality.render_width, quality.display_width), (1440, 1440));
        assert_eq!(quality.upscale, UpscaleQuality::Quality);

        let balanced = plan_for_preset(&profile, Preset::Balanced, true);
        assert_eq!(balanced.console, ConsoleProfile::SeriesX);
        assert_eq!(
            (balanced.render_width, balanced.display_width),
            (1080, 1440)
        );
        assert_eq!(balanced.upscale, UpscaleQuality::Balanced);

        for preset in [Preset::Performance, Preset::DogShit] {
            let plan = plan_for_preset(&profile, preset, true);
            assert_eq!(plan.console, ConsoleProfile::SeriesS);
            assert_eq!((plan.render_width, plan.display_width), (1080, 1440));
            assert_eq!(plan.upscale, UpscaleQuality::Performance);
        }
    }

    #[test]
    fn framegen_capability_switches_to_fsr_without_changing_native_cap() {
        let profile = HardwareProfile::primary_target();
        let plan = plan_for_preset(&profile, Preset::Quality, false);
        assert_eq!(plan.framegen, FramegenKind::Fsr);
        assert_eq!(plan.native_cap_fps, 30);
        assert_eq!(plan.displayed_fps(), 60);
    }

    #[test]
    fn recommendation_for_primary_target_is_performance() {
        let profile = HardwareProfile::primary_target();
        assert_eq!(recommend_preset(&profile, true), Preset::Performance);
        assert_eq!(recommended_plan(&profile, true).preset, Preset::Performance);
    }

    #[test]
    fn recommendation_without_framegen_is_also_performance() {
        let profile = HardwareProfile::primary_target();
        assert_eq!(recommend_preset(&profile, false), Preset::Performance);
        assert_eq!(
            recommended_plan(&profile, false).framegen,
            FramegenKind::Fsr
        );
    }

    #[test]
    fn budgets_stay_within_config_bounds() {
        let profile = HardwareProfile::primary_target();
        for preset in ALL_PRESETS {
            let plan = plan_for_preset(&profile, preset, true);
            let config = RebuildConfig::for_preset(&profile, preset);
            assert_eq!(plan.committed_budget, config.max_committed_bytes);
            assert_eq!(plan.shared_budget, config.max_shared_gpu_bytes);
            assert_eq!(plan.upload_ring_bytes, config.upload_ring_bytes);
        }
    }
}
