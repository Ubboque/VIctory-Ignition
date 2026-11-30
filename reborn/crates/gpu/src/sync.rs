use victory_reborn_core::{FenceSerial, FrameId, ResourceId, id::Generation};

/// Ordered sequence for a dependency wait. The important property is that
/// `Wait` appears only after `ReleaseLocks`, and that publication is accepted
/// only after `Validate` sees the expected generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncStep {
    Claim {
        resource: ResourceId,
        needed: FenceSerial,
    },
    ReleaseLocks,
    Wait {
        resource: ResourceId,
        needed: FenceSerial,
    },
    Reacquire,
    Validate {
        resource: ResourceId,
        expected: Generation,
    },
    RetryInstruction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncPlan {
    pub frame: FrameId,
    pub steps: Vec<SyncStep>,
}

impl SyncPlan {
    pub fn for_wait(
        frame: FrameId,
        resource: ResourceId,
        expected: Generation,
        needed: FenceSerial,
    ) -> Self {
        Self {
            frame,
            steps: vec![
                SyncStep::Claim { resource, needed },
                SyncStep::ReleaseLocks,
                SyncStep::Wait { resource, needed },
                SyncStep::Reacquire,
                SyncStep::Validate { resource, expected },
                SyncStep::RetryInstruction,
            ],
        }
    }

    /// Structural check used by tests and by debug assertions in callers.
    pub fn has_safe_lock_order(&self) -> bool {
        let mut saw_release = false;
        for step in &self.steps {
            match step {
                SyncStep::ReleaseLocks => saw_release = true,
                SyncStep::Wait { .. } if !saw_release => return false,
                _ => {}
            }
        }
        self.steps.last() == Some(&SyncStep::RetryInstruction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_plan_releases_locks_before_waiting() {
        let plan = SyncPlan::for_wait(
            FrameId::new(1),
            ResourceId::new(2),
            Generation::FIRST,
            FenceSerial::new(9),
        );
        assert!(plan.has_safe_lock_order());
        assert_eq!(
            plan.steps[0],
            SyncStep::Claim {
                resource: ResourceId::new(2),
                needed: FenceSerial::new(9)
            }
        );
        assert_eq!(
            plan.steps[2],
            SyncStep::Wait {
                resource: ResourceId::new(2),
                needed: FenceSerial::new(9)
            }
        );
    }

    #[test]
    fn invalid_order_rejected() {
        let plan = SyncPlan {
            frame: FrameId::new(1),
            steps: vec![
                SyncStep::Wait {
                    resource: ResourceId::new(2),
                    needed: FenceSerial::new(9),
                },
                SyncStep::ReleaseLocks,
                SyncStep::RetryInstruction,
            ],
        };
        assert!(!plan.has_safe_lock_order());
    }
}
