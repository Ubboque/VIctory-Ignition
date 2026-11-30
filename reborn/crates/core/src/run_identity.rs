//! Classified run-identity contract.
//!
//! A run identity states the context needed to interpret a result: commit,
//! working-tree state, executable hash, settings, hardware, driver, workload,
//! and gate configuration. Every field carries an explicit classification.
//! Missing context is `Unavailable`, never a fabricated value and never a pass.

/// How a number or string became known. These labels are obligations, not
/// decoration: a value may not be promoted to a stronger class by defaulting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumberClass {
    Measured,
    Derived,
    Estimated,
    Inferred,
    Unavailable,
}

impl NumberClass {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Derived => "derived",
            Self::Estimated => "estimated",
            Self::Inferred => "inferred",
            Self::Unavailable => "unavailable",
        }
    }
}

/// One identity field with its evidence class and source location.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LabeledValue {
    pub class: NumberClass,
    pub value: Option<String>,
    pub source: &'static str,
}

impl LabeledValue {
    pub fn measured(value: &str, source: &'static str) -> Self {
        Self {
            class: NumberClass::Measured,
            value: Some(value.to_string()),
            source,
        }
    }

    pub fn derived(value: &str, source: &'static str) -> Self {
        Self {
            class: NumberClass::Derived,
            value: Some(value.to_string()),
            source,
        }
    }

    pub fn estimated(value: &str, source: &'static str) -> Self {
        Self {
            class: NumberClass::Estimated,
            value: Some(value.to_string()),
            source,
        }
    }

    pub fn inferred(value: &str, source: &'static str) -> Self {
        Self {
            class: NumberClass::Inferred,
            value: Some(value.to_string()),
            source,
        }
    }

    /// Explicit absence. This is a present field that says "not known"; it is
    /// not a placeholder value and it never satisfies a measurement gate.
    pub fn unavailable(source: &'static str) -> Self {
        Self {
            class: NumberClass::Unavailable,
            value: None,
            source,
        }
    }

    pub fn is_unavailable(&self) -> bool {
        self.class == NumberClass::Unavailable || self.value.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClassCounts {
    pub measured: usize,
    pub derived: usize,
    pub estimated: usize,
    pub inferred: usize,
    pub unavailable: usize,
}

impl ClassCounts {
    pub fn total(&self) -> usize {
        self.measured + self.derived + self.estimated + self.inferred + self.unavailable
    }
}

/// The eight context fields required before a result can be interpreted.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RunIdentity {
    pub commit: Option<LabeledValue>,
    pub working_tree: Option<LabeledValue>,
    pub executable_hash: Option<LabeledValue>,
    pub settings: Option<LabeledValue>,
    pub hardware: Option<LabeledValue>,
    pub driver: Option<LabeledValue>,
    pub workload: Option<LabeledValue>,
    pub gate_config: Option<LabeledValue>,
}

impl RunIdentity {
    pub fn missing_fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        macro_rules! check {
            ($name:literal, $field:ident) => {
                if self.$field.is_none() {
                    out.push($name);
                }
            };
        }
        check!("commit", commit);
        check!("working_tree", working_tree);
        check!("executable_hash", executable_hash);
        check!("settings", settings);
        check!("hardware", hardware);
        check!("driver", driver);
        check!("workload", workload);
        check!("gate_config", gate_config);
        out
    }

    pub fn unavailable_fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        macro_rules! check {
            ($name:literal, $field:ident) => {
                if self
                    .$field
                    .as_ref()
                    .is_some_and(LabeledValue::is_unavailable)
                {
                    out.push($name);
                }
            };
        }
        check!("commit", commit);
        check!("working_tree", working_tree);
        check!("executable_hash", executable_hash);
        check!("settings", settings);
        check!("hardware", hardware);
        check!("driver", driver);
        check!("workload", workload);
        check!("gate_config", gate_config);
        out
    }

    /// True only when all eight fields are present and none is unavailable.
    /// An `Inferred` field still counts as identified, but it is labelled as
    /// inferred and is never promoted to measured.
    pub fn is_fully_identified(&self) -> bool {
        self.missing_fields().is_empty() && self.unavailable_fields().is_empty()
    }

    pub fn class_counts(&self) -> ClassCounts {
        let mut counts = ClassCounts::default();
        let fields = [
            &self.commit,
            &self.working_tree,
            &self.executable_hash,
            &self.settings,
            &self.hardware,
            &self.driver,
            &self.workload,
            &self.gate_config,
        ];
        for field in fields.into_iter().flatten() {
            match field.class {
                NumberClass::Measured => counts.measured += 1,
                NumberClass::Derived => counts.derived += 1,
                NumberClass::Estimated => counts.estimated += 1,
                NumberClass::Inferred => counts.inferred += 1,
                NumberClass::Unavailable => counts.unavailable += 1,
            }
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_identity_reports_eight_missing_fields() {
        let identity = RunIdentity::default();
        assert_eq!(identity.missing_fields().len(), 8);
        assert_eq!(identity.unavailable_fields().len(), 0);
        assert!(!identity.is_fully_identified());
        assert_eq!(identity.class_counts(), ClassCounts::default());
    }

    #[test]
    fn explicit_unavailable_is_not_a_value_or_a_pass() {
        let mut identity = RunIdentity::default();
        let fields = [
            &mut identity.commit,
            &mut identity.working_tree,
            &mut identity.executable_hash,
            &mut identity.settings,
            &mut identity.hardware,
            &mut identity.driver,
            &mut identity.workload,
            &mut identity.gate_config,
        ];
        for field in fields {
            *field = Some(LabeledValue::unavailable("test: no external context"));
        }
        assert!(identity.missing_fields().is_empty());
        assert_eq!(identity.unavailable_fields().len(), 8);
        assert!(!identity.is_fully_identified());
        let counts = identity.class_counts();
        assert_eq!(counts.unavailable, 8);
        assert_eq!(counts.total(), 8);
        assert_eq!(counts.measured, 0);
    }

    #[test]
    fn all_supplied_fields_become_identified_without_class_promotion() {
        let identity = RunIdentity {
            commit: Some(LabeledValue::inferred("test-commit", "test fixture")),
            working_tree: Some(LabeledValue::inferred("clean", "test fixture")),
            executable_hash: Some(LabeledValue::inferred("test-hash", "test fixture")),
            settings: Some(LabeledValue::inferred("test-settings", "test fixture")),
            hardware: Some(LabeledValue::inferred("test-hardware", "test fixture")),
            driver: Some(LabeledValue::inferred("test-driver", "test fixture")),
            workload: Some(LabeledValue::inferred("test-workload", "test fixture")),
            gate_config: Some(LabeledValue::inferred("test-gate", "test fixture")),
        };
        assert!(identity.is_fully_identified());
        let counts = identity.class_counts();
        assert_eq!(counts.inferred, 8);
        assert_eq!(counts.measured, 0);
    }

    #[test]
    fn a_single_unavailable_field_blocks_full_identification() {
        let identity = RunIdentity {
            commit: Some(LabeledValue::measured("abc", "test fixture")),
            working_tree: Some(LabeledValue::derived("clean", "test fixture")),
            executable_hash: Some(LabeledValue::estimated("hash", "test fixture")),
            settings: Some(LabeledValue::inferred("settings", "test fixture")),
            hardware: Some(LabeledValue::inferred("hardware", "test fixture")),
            driver: Some(LabeledValue::inferred("driver", "test fixture")),
            workload: Some(LabeledValue::inferred("workload", "test fixture")),
            gate_config: Some(LabeledValue::unavailable("test: no gate config")),
        };
        assert!(identity.missing_fields().is_empty());
        assert_eq!(identity.unavailable_fields(), &["gate_config"]);
        assert!(!identity.is_fully_identified());
        let counts = identity.class_counts();
        assert_eq!(counts.measured, 1);
        assert_eq!(counts.derived, 1);
        assert_eq!(counts.estimated, 1);
        assert_eq!(counts.inferred, 4);
        assert_eq!(counts.unavailable, 1);
    }
}
