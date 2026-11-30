//! Explicit telemetry sinks. No global atomics and no hidden locks: callers
//! pass the sink through subsystem boundaries with the stable frame ID.

use std::collections::HashMap;

use crate::id::{FrameId, ResourceId};

pub trait TelemetrySink {
    fn counter(&mut self, key: &'static str, delta: u64);
    fn gauge(&mut self, key: &'static str, value: u64);
    fn event(&mut self, frame: FrameId, key: &'static str, resource: Option<ResourceId>);
}

#[derive(Default)]
pub struct NullTelemetry;

impl TelemetrySink for NullTelemetry {
    fn counter(&mut self, _key: &'static str, _delta: u64) {}
    fn gauge(&mut self, _key: &'static str, _value: u64) {}
    fn event(&mut self, _frame: FrameId, _key: &'static str, _resource: Option<ResourceId>) {}
}

#[derive(Default, Debug)]
pub struct CounterTelemetry {
    counters: HashMap<&'static str, u64>,
    gauges: HashMap<&'static str, u64>,
    events: Vec<(u64, &'static str, Option<u64>)>,
}

impl CounterTelemetry {
    pub fn counter_value(&self, key: &'static str) -> u64 {
        self.counters.get(key).copied().unwrap_or(0)
    }

    pub fn gauge_value(&self, key: &'static str) -> u64 {
        self.gauges.get(key).copied().unwrap_or(0)
    }

    pub fn event_count(&self, key: &'static str) -> usize {
        self.events.iter().filter(|(_, k, _)| *k == key).count()
    }
}

impl TelemetrySink for CounterTelemetry {
    fn counter(&mut self, key: &'static str, delta: u64) {
        let slot = self.counters.entry(key).or_insert(0);
        *slot = slot.saturating_add(delta);
    }

    fn gauge(&mut self, key: &'static str, value: u64) {
        self.gauges.insert(key, value);
    }

    fn event(&mut self, frame: FrameId, key: &'static str, resource: Option<ResourceId>) {
        self.events
            .push((frame.get(), key, resource.map(ResourceId::get)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_saturate_and_events_keep_frame_identity() {
        let mut telemetry = CounterTelemetry::default();
        telemetry.counter("bytes", u64::MAX);
        telemetry.counter("bytes", 1);
        assert_eq!(telemetry.counter_value("bytes"), u64::MAX);
        telemetry.event(FrameId::new(42), "reclaim", Some(ResourceId::new(7)));
        assert_eq!(telemetry.event_count("reclaim"), 1);
    }
}
