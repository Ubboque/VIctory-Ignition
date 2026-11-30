//! Bounded standalone measurement reduction. Hardware collection belongs to
//! d3d12; these pure observers never open frames, wait, or promote gate scope.

use victory_reborn_core::{Fence, FrameId, QueueId};

use crate::GateField;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueueTimingSample {
    pub frame: FrameId,
    pub fence: Fence,
    pub begin: u64,
    pub end: u64,
    pub frequency_hz: u64,
}

#[derive(Debug)]
pub struct QueueTimingWindow {
    queue: QueueId,
    previous: Option<QueueTimingSample>,
    pub samples: u64,
    pub gaps: u64,
    pub unavailable: u64,
    pub max_execution_ms: f64,
    pub max_queue_gap_ms: f64,
}

impl QueueTimingWindow {
    pub fn new(queue: QueueId) -> Self {
        Self {
            queue,
            previous: None,
            samples: 0,
            gaps: 0,
            unavailable: 0,
            max_execution_ms: 0.0,
            max_queue_gap_ms: 0.0,
        }
    }

    pub fn observe(&mut self, sample: Option<QueueTimingSample>) -> Result<(), &'static str> {
        let Some(sample) = sample else {
            return self.reject("timestamp-sample-unavailable");
        };
        if sample.fence.queue != self.queue || sample.fence.serial.get() == u64::MAX {
            return self.reject("timestamp-queue-or-fence-mismatch");
        }
        if sample.frequency_hz == 0 || sample.begin == 0 || sample.end < sample.begin {
            return self.reject("invalid-timestamp-range-or-frequency");
        }
        if let Some(previous) = self.previous {
            if previous.frame.get().checked_add(1) != Some(sample.frame.get())
                || sample.fence.serial <= previous.fence.serial
            {
                return self.reject("stale-frame-or-fence");
            }
            if sample.frequency_hz != previous.frequency_hz || sample.begin < previous.end {
                return self.reject("timestamp-clock-discontinuity");
            }
            self.max_queue_gap_ms = self
                .max_queue_gap_ms
                .max((sample.begin - previous.end) as f64 * 1000.0 / sample.frequency_hz as f64);
            self.gaps = self.gaps.saturating_add(1);
        }
        self.max_execution_ms = self
            .max_execution_ms
            .max((sample.end - sample.begin) as f64 * 1000.0 / sample.frequency_hz as f64);
        self.samples = self.samples.saturating_add(1);
        self.previous = Some(sample);
        Ok(())
    }

    fn reject(&mut self, reason: &'static str) -> Result<(), &'static str> {
        self.previous = None;
        self.unavailable = self.unavailable.saturating_add(1);
        Err(reason)
    }

    /// Queue timestamps do not observe work on other queues, scheduling, or
    /// stopped idle clocks. They cannot prove the device-wide idle gate.
    pub fn gpu_idle_gate(&self) -> GateField<u64> {
        GateField::unavailable("graphics-queue-timestamp-gap-is-not-device-wide-idle")
    }

    pub fn report_lines(&self) -> Vec<String> {
        let execution = if self.samples > 0 {
            format!("{:.6}", self.max_execution_ms)
        } else {
            "unavailable".into()
        };
        let gap = if self.gaps > 0 {
            format!("{:.6}", self.max_queue_gap_ms)
        } else {
            "unavailable".into()
        };
        vec![
            format!(
                "gpu_timestamp_samples={} gaps={} unavailable={} class=measured source=validated-queue-timestamp-samples",
                self.samples, self.gaps, self.unavailable
            ),
            format!(
                "gpu_queue_execution_max_ms={execution} class={} source=graphics-timestamp-delta-over-frequency",
                if self.samples > 0 {
                    "derived"
                } else {
                    "unavailable"
                }
            ),
            format!(
                "gpu_queue_gap_max_ms={gap} class={} source=same-queue-inter-submission-timestamp-gap-not-device-idle",
                if self.gaps > 0 {
                    "derived"
                } else {
                    "unavailable"
                }
            ),
        ]
    }
}

/// A display-aligned DXGI observation, not a count of Present API calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplaySample {
    pub present_id: u32,
    pub present_refresh: u32,
    pub sync_refresh: u32,
    pub sync_qpc: i64,
    pub qpc_frequency_hz: i64,
}

/// Stores only a first/last pair and counts. Never bridges missing/disjoint
/// observations, skipped IDs, counter rollover, or a hidden window.
#[derive(Debug, Default)]
pub struct DisplayWindow {
    previous: Option<DisplaySample>,
    first_qpc: i64,
    intervals: u64,
    pub unavailable: u64,
}

impl DisplayWindow {
    pub fn observe(
        &mut self,
        sample: Option<DisplaySample>,
        visible: bool,
    ) -> Result<(), &'static str> {
        if !visible {
            return self.reject("hidden-window-is-not-display-evidence");
        }
        let Some(sample) = sample else {
            return self.reject("display-statistics-missing-or-disjoint");
        };
        if sample.present_id == 0
            || sample.sync_qpc <= 0
            || sample.qpc_frequency_hz <= 0
            || sample.present_refresh != sample.sync_refresh
        {
            return self.reject("display-statistics-not-aligned-to-observed-vblank");
        }
        if let Some(previous) = self.previous {
            if previous.present_id.checked_add(1) != Some(sample.present_id)
                || sample.present_refresh <= previous.present_refresh
                || sample.sync_qpc <= previous.sync_qpc
                || sample.qpc_frequency_hz != previous.qpc_frequency_hz
            {
                return self.reject("skipped-repeated-or-discontinuous-display-sample");
            }
            self.intervals = self.intervals.saturating_add(1);
        } else {
            self.first_qpc = sample.sync_qpc;
        }
        self.previous = Some(sample);
        Ok(())
    }

    fn reject(&mut self, reason: &'static str) -> Result<(), &'static str> {
        self.previous = None;
        self.first_qpc = 0;
        self.intervals = 0;
        self.unavailable = self.unavailable.saturating_add(1);
        Err(reason)
    }

    pub fn standalone_fps(&self) -> Option<f64> {
        let last = self.previous?;
        if self.intervals == 0 {
            return None;
        }
        Some(
            self.intervals as f64 * last.qpc_frequency_hz as f64
                / (last.sync_qpc - self.first_qpc) as f64,
        )
    }

    /// Standalone counters cannot satisfy the existing game/FG proxy contract.
    pub fn displayed_fps_gate(&self) -> GateField<u32> {
        GateField::unavailable("standalone-display-observation-is-not-game-or-fg-proxy")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_reborn_core::FenceSerial;

    fn gpu(frame: u64, begin: u64) -> QueueTimingSample {
        QueueTimingSample {
            frame: FrameId::new(frame),
            fence: Fence::new(QueueId::GRAPHICS, FenceSerial::new(frame)),
            begin,
            end: begin + 100,
            frequency_hz: 1000,
        }
    }

    #[test]
    fn queue_execution_and_gap_do_not_promote_device_idle() {
        let mut window = QueueTimingWindow::new(QueueId::GRAPHICS);
        window.observe(Some(gpu(1, 100))).unwrap();
        window.observe(Some(gpu(2, 300))).unwrap();
        assert_eq!(window.max_execution_ms, 100.0);
        assert_eq!(window.max_queue_gap_ms, 100.0);
        assert_eq!(window.gaps, 1);
        assert!(!window.gpu_idle_gate().is_usable());
    }

    #[test]
    fn missing_and_wrong_queue_samples_break_timing_continuity() {
        let mut window = QueueTimingWindow::new(QueueId::GRAPHICS);
        window.observe(Some(gpu(1, 100))).unwrap();
        assert!(window.observe(None).is_err());
        window.observe(Some(gpu(2, 300))).unwrap();
        assert_eq!(window.gaps, 0);
        let mut other = gpu(3, 500);
        other.fence.queue = QueueId::COPY;
        assert!(window.observe(Some(other)).is_err());
        window.observe(Some(gpu(4, 700))).unwrap();
        assert_eq!(window.gaps, 0);
    }

    #[test]
    fn stale_clocks_and_invalid_ranges_fail_closed() {
        let ordinary = gpu(2, 400);
        for bad in [
            gpu(1, 100),
            gpu(3, 400),
            gpu(2, 50),
            QueueTimingSample {
                frequency_hz: 0,
                ..ordinary
            },
            QueueTimingSample {
                frequency_hz: 2000,
                ..ordinary
            },
            QueueTimingSample { end: 1, ..ordinary },
            QueueTimingSample {
                fence: Fence::new(QueueId::GRAPHICS, FenceSerial::new(u64::MAX)),
                ..ordinary
            },
        ] {
            let mut window = QueueTimingWindow::new(QueueId::GRAPHICS);
            window.observe(Some(gpu(1, 100))).unwrap();
            assert!(window.observe(Some(bad)).is_err());
            assert_eq!(window.gaps, 0);
        }
    }

    fn display(id: u32) -> DisplaySample {
        DisplaySample {
            present_id: id,
            present_refresh: id,
            sync_refresh: id,
            sync_qpc: i64::from(id) * 10,
            qpc_frequency_hz: 1000,
        }
    }

    #[test]
    fn consecutive_display_observations_have_a_scoped_rate_only() {
        let mut window = DisplayWindow::default();
        window.observe(Some(display(1)), true).unwrap();
        assert_eq!(window.standalone_fps(), None);
        window.observe(Some(display(2)), true).unwrap();
        assert_eq!(window.standalone_fps(), Some(100.0));
        assert!(!window.displayed_fps_gate().is_usable());
    }

    #[test]
    fn hidden_missing_and_skipped_display_samples_cannot_make_fps() {
        let mut window = DisplayWindow::default();
        assert!(window.observe(Some(display(1)), false).is_err());
        window.observe(Some(display(1)), true).unwrap();
        assert!(window.observe(Some(display(3)), true).is_err());
        assert_eq!(window.standalone_fps(), None);
        window.observe(Some(display(4)), true).unwrap();
        assert!(window.observe(None, true).is_err());
        assert_eq!(window.standalone_fps(), None);
    }

    #[test]
    fn repeated_unaligned_and_rollover_display_samples_are_rejected() {
        for mut bad in [display(1), display(2), display(0)] {
            let mut window = DisplayWindow::default();
            window.observe(Some(display(1)), true).unwrap();
            if bad.present_id == 2 {
                bad.sync_refresh += 1;
            }
            assert!(window.observe(Some(bad), true).is_err());
            assert_eq!(window.standalone_fps(), None);
        }
    }
}
