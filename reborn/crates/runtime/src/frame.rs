use std::collections::VecDeque;

use victory_reborn_core::FrameId;

/// Long-frame counters in the exact order required by the pacing gate:
/// 50ms, 100ms, 250ms, 500ms, 1000ms.
pub const THRESHOLDS_MS: [u64; 5] = [50, 100, 250, 500, 1000];

/// Bounded frame-time history. Percentiles are computed from native presented
/// frames only; displayed frames from FG never enter this history.
#[derive(Clone, Debug)]
pub struct FrameStats {
    samples: VecDeque<f64>,
    capacity: usize,
    counts: [u64; 5],
    max: f64,
    last_frame: Option<FrameId>,
}

impl FrameStats {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
            counts: [0; 5],
            max: 0.0,
            last_frame: None,
        }
    }

    pub fn record(&mut self, frame: FrameId, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
        self.last_frame = Some(frame);
        self.max = self.max.max(ms);
        for (slot, threshold) in self.counts.iter_mut().zip(THRESHOLDS_MS) {
            if ms >= threshold as f64 {
                *slot = slot.saturating_add(1);
            }
        }
    }

    pub fn count_at_least(&self, threshold_index: usize) -> u64 {
        self.counts.get(threshold_index).copied().unwrap_or(0)
    }

    pub fn max(&self) -> f64 {
        self.max
    }

    pub fn last_frame(&self) -> Option<FrameId> {
        self.last_frame
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn percentile(&self, fraction: f64) -> f64 {
        if !(0.0..=1.0).contains(&fraction) || self.samples.is_empty() {
            return 0.0;
        }
        let mut sorted: Vec<f64> = self.samples.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let position = fraction * (sorted.len() - 1) as f64;
        let lower = position.floor() as usize;
        let upper = position.ceil() as usize;
        if lower == upper {
            return sorted[lower];
        }
        let weight = position - lower as f64;
        sorted[lower] * (1.0 - weight) + sorted[upper] * weight
    }

    pub fn p50(&self) -> f64 {
        self.percentile(0.50)
    }
    pub fn p95(&self) -> f64 {
        self.percentile(0.95)
    }
    pub fn p99(&self) -> f64 {
        self.percentile(0.99)
    }
    pub fn p99_9(&self) -> f64 {
        self.percentile(0.999)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_native_frames_only() {
        let mut stats = FrameStats::new(1024);
        for i in 1..=100 {
            stats.record(FrameId::new(i), i as f64);
        }
        assert_eq!(stats.last_frame(), Some(FrameId::new(100)));
        assert!((stats.p50() - 50.5).abs() < 0.01);
        assert!(stats.p99() > 98.0);
        assert_eq!(stats.max(), 100.0);
    }

    #[test]
    fn long_frame_counts_are_exact() {
        let mut stats = FrameStats::new(16);
        for ms in [10.0, 49.0, 50.0, 99.0, 100.0, 250.0, 500.0, 1000.0] {
            stats.record(FrameId::new(1), ms);
        }
        assert_eq!(stats.count_at_least(0), 6);
        assert_eq!(stats.count_at_least(1), 4);
        assert_eq!(stats.count_at_least(4), 1);
    }

    #[test]
    fn history_is_bounded() {
        let mut stats = FrameStats::new(4);
        for i in 0..100 {
            stats.record(FrameId::new(i), i as f64);
        }
        assert_eq!(stats.p50(), 97.5);
    }
}
