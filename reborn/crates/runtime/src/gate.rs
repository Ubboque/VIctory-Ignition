use victory_reborn_core::Bytes;

/// Project 10GB final acceptance thresholds. These are gates, not measured
/// results. Nothing here infers or fabricates a value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateThresholds {
    pub max_committed: Bytes,
    pub max_shared_gpu: Bytes,
    pub max_cpu_prepare_ms: u64,
    pub max_gpu_idle_ms: u64,
    pub min_native_fps: u32,
    pub min_displayed_fps: u32,
    pub max_p99_ms: u64,
    pub max_p999_ms: u64,
    pub max_copy_back_ms: u64,
    pub max_refresh_ms: u64,
}

impl GateThresholds {
    pub const FINAL: Self = Self {
        max_committed: 10 * 1024 * 1024 * 1024,
        max_shared_gpu: 2 * 1024 * 1024 * 1024,
        max_cpu_prepare_ms: 25,
        max_gpu_idle_ms: 5,
        min_native_fps: 30,
        min_displayed_fps: 60,
        max_p99_ms: 40,
        max_p999_ms: 50,
        max_copy_back_ms: 5,
        max_refresh_ms: 5,
    };

    pub const MILESTONE: Self = Self {
        max_committed: 12 * 1024 * 1024 * 1024,
        max_shared_gpu: 3 * 1024 * 1024 * 1024,
        max_cpu_prepare_ms: 50,
        max_gpu_idle_ms: 15,
        min_native_fps: 15,
        min_displayed_fps: 30,
        max_p99_ms: 100,
        max_p999_ms: 150,
        max_copy_back_ms: 20,
        max_refresh_ms: 20,
    };
}

/// One measured sample. All fields must come from an instrumented run; no
/// default values are invented by the evaluator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateSample {
    pub committed: Bytes,
    pub shared_gpu: Bytes,
    pub cpu_prepare_ms: u64,
    pub gpu_idle_ms: u64,
    pub native_fps: u32,
    pub displayed_fps: u32,
    pub p99_ms: u64,
    pub p999_ms: u64,
    pub copy_back_ms: u64,
    pub refresh_ms: u64,
    pub freezes: u64,
    pub corruption: bool,
    pub unbounded_growth: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateFailure {
    pub field: &'static str,
    pub measured: u64,
    pub limit: u64,
}

pub fn evaluate(thresholds: GateThresholds, sample: GateSample) -> Vec<GateFailure> {
    let mut failures = Vec::new();
    macro_rules! max_gate {
        ($field:ident, $limit:expr) => {
            if sample.$field > $limit {
                failures.push(GateFailure {
                    field: stringify!($field),
                    measured: sample.$field,
                    limit: $limit,
                });
            }
        };
    }
    macro_rules! min_gate {
        ($field:ident, $limit:expr) => {
            if sample.$field < $limit {
                failures.push(GateFailure {
                    field: stringify!($field),
                    measured: sample.$field as u64,
                    limit: $limit as u64,
                });
            }
        };
    }
    max_gate!(committed, thresholds.max_committed);
    max_gate!(shared_gpu, thresholds.max_shared_gpu);
    max_gate!(cpu_prepare_ms, thresholds.max_cpu_prepare_ms);
    max_gate!(gpu_idle_ms, thresholds.max_gpu_idle_ms);
    min_gate!(native_fps, thresholds.min_native_fps);
    min_gate!(displayed_fps, thresholds.min_displayed_fps);
    max_gate!(p99_ms, thresholds.max_p99_ms);
    max_gate!(p999_ms, thresholds.max_p999_ms);
    max_gate!(copy_back_ms, thresholds.max_copy_back_ms);
    max_gate!(refresh_ms, thresholds.max_refresh_ms);
    if sample.freezes != 0 {
        failures.push(GateFailure {
            field: "freezes",
            measured: sample.freezes,
            limit: 0,
        });
    }
    if sample.corruption {
        failures.push(GateFailure {
            field: "corruption",
            measured: 1,
            limit: 0,
        });
    }
    if sample.unbounded_growth {
        failures.push(GateFailure {
            field: "unbounded_growth",
            measured: 1,
            limit: 0,
        });
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passing_sample() -> GateSample {
        GateSample {
            committed: 9 * 1024 * 1024 * 1024,
            shared_gpu: 1024 * 1024 * 1024,
            cpu_prepare_ms: 24,
            gpu_idle_ms: 4,
            native_fps: 30,
            displayed_fps: 60,
            p99_ms: 39,
            p999_ms: 49,
            copy_back_ms: 4,
            refresh_ms: 4,
            freezes: 0,
            corruption: false,
            unbounded_growth: false,
        }
    }

    #[test]
    fn final_gate_accepts_only_measured_compliance() {
        assert!(evaluate(GateThresholds::FINAL, passing_sample()).is_empty());
    }

    #[test]
    fn final_gate_reports_each_violation_without_fixing_it() {
        let mut sample = passing_sample();
        sample.committed = 11 * 1024 * 1024 * 1024;
        sample.p99_ms = 95;
        sample.freezes = 1;
        let failures = evaluate(GateThresholds::FINAL, sample);
        assert_eq!(failures.len(), 3);
        assert!(failures.iter().any(|f| f.field == "committed"));
        assert!(failures.iter().any(|f| f.field == "p99_ms"));
        assert!(failures.iter().any(|f| f.field == "freezes"));
    }
}
