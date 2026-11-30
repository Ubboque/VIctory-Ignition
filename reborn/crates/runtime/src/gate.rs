use victory_reborn_core::Bytes;
use victory_reborn_core::run_identity::NumberClass;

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

/// One gate field with its evidence class and source. `Measured` and `Derived`
/// values may be supplied to the evaluator; `Estimated`, `Inferred`, and
/// `Unavailable` values fail closed. A derived value must be derived from
/// labeled measurements, never from a policy threshold.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateField<T> {
    pub class: NumberClass,
    pub value: Option<T>,
    pub source: &'static str,
}

impl<T> GateField<T> {
    pub fn measured(value: T, source: &'static str) -> Self {
        Self {
            class: NumberClass::Measured,
            value: Some(value),
            source,
        }
    }

    pub fn derived(value: T, source: &'static str) -> Self {
        Self {
            class: NumberClass::Derived,
            value: Some(value),
            source,
        }
    }

    pub fn unavailable(source: &'static str) -> Self {
        Self {
            class: NumberClass::Unavailable,
            value: None,
            source,
        }
    }

    pub fn is_usable(&self) -> bool {
        self.value.is_some() && matches!(self.class, NumberClass::Measured | NumberClass::Derived)
    }
}

/// A labeled gate sample. Every field must be usable before this observation
/// can become a `GateSample`; missing context is reported, never filled in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateObservation {
    pub committed: GateField<Bytes>,
    pub shared_gpu: GateField<Bytes>,
    pub cpu_prepare_ms: GateField<u64>,
    pub gpu_idle_ms: GateField<u64>,
    pub native_fps: GateField<u32>,
    pub displayed_fps: GateField<u32>,
    pub p99_ms: GateField<u64>,
    pub p999_ms: GateField<u64>,
    pub copy_back_ms: GateField<u64>,
    pub refresh_ms: GateField<u64>,
    pub freezes: GateField<u64>,
    pub corruption: GateField<bool>,
    pub unbounded_growth: GateField<bool>,
}

impl GateObservation {
    /// All fields explicitly unavailable. This is the fail-closed starting
    /// state; it is not a zero-valued or passing sample.
    pub fn all_unavailable(source: &'static str) -> Self {
        Self {
            committed: GateField::unavailable(source),
            shared_gpu: GateField::unavailable(source),
            cpu_prepare_ms: GateField::unavailable(source),
            gpu_idle_ms: GateField::unavailable(source),
            native_fps: GateField::unavailable(source),
            displayed_fps: GateField::unavailable(source),
            p99_ms: GateField::unavailable(source),
            p999_ms: GateField::unavailable(source),
            copy_back_ms: GateField::unavailable(source),
            refresh_ms: GateField::unavailable(source),
            freezes: GateField::unavailable(source),
            corruption: GateField::unavailable(source),
            unbounded_growth: GateField::unavailable(source),
        }
    }

    /// Builds a fully labeled observation from a complete sample. Each field
    /// remains labeled; class promotion is not implicit.
    pub fn from_sample(sample: GateSample, source: &'static str) -> Self {
        Self {
            committed: GateField::measured(sample.committed, source),
            shared_gpu: GateField::measured(sample.shared_gpu, source),
            cpu_prepare_ms: GateField::measured(sample.cpu_prepare_ms, source),
            gpu_idle_ms: GateField::measured(sample.gpu_idle_ms, source),
            native_fps: GateField::measured(sample.native_fps, source),
            displayed_fps: GateField::measured(sample.displayed_fps, source),
            p99_ms: GateField::measured(sample.p99_ms, source),
            p999_ms: GateField::measured(sample.p999_ms, source),
            copy_back_ms: GateField::measured(sample.copy_back_ms, source),
            refresh_ms: GateField::measured(sample.refresh_ms, source),
            freezes: GateField::measured(sample.freezes, source),
            corruption: GateField::measured(sample.corruption, source),
            unbounded_growth: GateField::measured(sample.unbounded_growth, source),
        }
    }

    pub fn missing_fields(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        macro_rules! check {
            ($name:literal, $field:ident) => {
                if !self.$field.is_usable() {
                    missing.push($name);
                }
            };
        }
        check!("committed", committed);
        check!("shared_gpu", shared_gpu);
        check!("cpu_prepare_ms", cpu_prepare_ms);
        check!("gpu_idle_ms", gpu_idle_ms);
        check!("native_fps", native_fps);
        check!("displayed_fps", displayed_fps);
        check!("p99_ms", p99_ms);
        check!("p999_ms", p999_ms);
        check!("copy_back_ms", copy_back_ms);
        check!("refresh_ms", refresh_ms);
        check!("freezes", freezes);
        check!("corruption", corruption);
        check!("unbounded_growth", unbounded_growth);
        missing
    }

    pub fn report_lines(&self) -> Vec<String> {
        let mut lines = Vec::with_capacity(13);
        macro_rules! line {
            ($name:literal, $field:ident) => {
                lines.push(format!(
                    "gate_observation_{}={} class={} source={}",
                    $name,
                    self.$field
                        .value
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "unavailable".to_string()),
                    self.$field.class.label(),
                    self.$field.source
                ));
            };
        }
        line!("committed", committed);
        line!("shared_gpu", shared_gpu);
        line!("cpu_prepare_ms", cpu_prepare_ms);
        line!("gpu_idle_ms", gpu_idle_ms);
        line!("native_fps", native_fps);
        line!("displayed_fps", displayed_fps);
        line!("p99_ms", p99_ms);
        line!("p999_ms", p999_ms);
        line!("copy_back_ms", copy_back_ms);
        line!("refresh_ms", refresh_ms);
        line!("freezes", freezes);
        line!("corruption", corruption);
        line!("unbounded_growth", unbounded_growth);
        lines
    }

    fn sample(&self) -> Option<GateSample> {
        if !self.missing_fields().is_empty() {
            return None;
        }
        Some(GateSample {
            committed: self.committed.value?,
            shared_gpu: self.shared_gpu.value?,
            cpu_prepare_ms: self.cpu_prepare_ms.value?,
            gpu_idle_ms: self.gpu_idle_ms.value?,
            native_fps: self.native_fps.value?,
            displayed_fps: self.displayed_fps.value?,
            p99_ms: self.p99_ms.value?,
            p999_ms: self.p999_ms.value?,
            copy_back_ms: self.copy_back_ms.value?,
            refresh_ms: self.refresh_ms.value?,
            freezes: self.freezes.value?,
            corruption: self.corruption.value?,
            unbounded_growth: self.unbounded_growth.value?,
        })
    }
}

/// Outcome of a labeled gate observation. An incomplete observation has no
/// sample and never becomes a pass, even if every supplied field is within
/// its threshold.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateObservationResult {
    pub complete: bool,
    pub missing_fields: Vec<&'static str>,
    pub failures: Vec<GateFailure>,
    pub sample: Option<GateSample>,
}

impl GateObservationResult {
    pub fn report_lines(&self) -> Vec<String> {
        vec![
            format!("gate_observation_complete={} class=contract", self.complete),
            format!(
                "gate_observation_missing_fields={} class=measured source=labeled-field-check",
                self.missing_fields.join(",")
            ),
            format!(
                "gate_observation_failures={} class={} source=pure-gate-evaluator",
                self.failures.len(),
                if self.complete {
                    "measured"
                } else {
                    "contract"
                }
            ),
            format!(
                "gate_observation_sample_provided={} class=contract",
                self.sample.is_some()
            ),
            "gate_observation_gameplay_claim=false class=contract".to_string(),
        ]
    }
}

pub fn evaluate_observation(
    thresholds: GateThresholds,
    observation: GateObservation,
) -> GateObservationResult {
    let missing_fields = observation.missing_fields();
    if !missing_fields.is_empty() {
        return GateObservationResult {
            complete: false,
            missing_fields,
            failures: Vec::new(),
            sample: None,
        };
    }
    let sample = observation
        .sample()
        .expect("complete observation must contain a sample");
    let failures = evaluate(thresholds, sample);
    GateObservationResult {
        complete: true,
        missing_fields: Vec::new(),
        failures,
        sample: Some(sample),
    }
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

    #[test]
    fn incomplete_observation_is_not_a_gate_sample_or_a_pass() {
        let result = evaluate_observation(
            GateThresholds::FINAL,
            GateObservation::all_unavailable("test: no measurements"),
        );
        assert!(!result.complete);
        assert_eq!(result.missing_fields.len(), 13);
        assert!(result.failures.is_empty());
        assert!(result.sample.is_none());
        assert!(
            result
                .report_lines()
                .iter()
                .any(|line| line.contains("gate_observation_sample_provided=false class=contract"))
        );
    }

    #[test]
    fn labeled_complete_observation_evaluates_only_labeled_values() {
        let result = evaluate_observation(
            GateThresholds::FINAL,
            GateObservation::from_sample(passing_sample(), "test: complete sample"),
        );
        assert!(result.complete);
        assert!(result.missing_fields.is_empty());
        assert!(result.failures.is_empty());
        assert_eq!(result.sample, Some(passing_sample()));

        let mut observation =
            GateObservation::from_sample(passing_sample(), "test: estimated field");
        observation.gpu_idle_ms = GateField {
            class: NumberClass::Estimated,
            value: Some(4),
            source: "test: guessed idle",
        };
        let rejected = evaluate_observation(GateThresholds::FINAL, observation);
        assert!(!rejected.complete);
        assert_eq!(rejected.missing_fields, vec!["gpu_idle_ms"]);
        assert!(rejected.sample.is_none());
    }
}
