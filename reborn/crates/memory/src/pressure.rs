use victory_reborn_core::{Bytes, state::Pressure};

/// Pressure controller with asymmetric enter/exit thresholds. Hysteresis keeps
/// a workload sitting at a boundary from oscillating every frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PressureController {
    pub level: Pressure,
    pub enter_watch: f64,
    pub enter_constrained: f64,
    pub enter_critical: f64,
    pub exit_watch: f64,
    pub exit_constrained: f64,
    pub exit_critical: f64,
}

impl Default for PressureController {
    fn default() -> Self {
        Self {
            level: Pressure::Normal,
            enter_watch: 0.75,
            enter_constrained: 0.86,
            enter_critical: 0.94,
            exit_watch: 0.68,
            exit_constrained: 0.78,
            exit_critical: 0.88,
        }
    }
}

impl PressureController {
    pub fn update(&mut self, used: Bytes, limit: Bytes) -> Pressure {
        if limit == 0 {
            self.level = Pressure::Critical;
            return self.level;
        }
        let ratio = used as f64 / limit as f64;
        let rising = if ratio >= self.enter_critical {
            Pressure::Critical
        } else if ratio >= self.enter_constrained {
            Pressure::Constrained
        } else if ratio >= self.enter_watch {
            Pressure::Watch
        } else {
            Pressure::Normal
        };
        if rising > self.level {
            self.level = rising;
            return self.level;
        }
        let falling = match self.level {
            Pressure::Critical if ratio < self.exit_critical => Pressure::Constrained,
            Pressure::Constrained if ratio < self.exit_constrained => Pressure::Watch,
            Pressure::Watch if ratio < self.exit_watch => Pressure::Normal,
            other => other,
        };
        if falling < self.level {
            self.level = falling;
        }
        self.level
    }

    /// Frames a cold resource must remain unused before it is a candidate.
    pub fn idle_frames(self) -> u64 {
        match self.level {
            Pressure::Normal => 120,
            Pressure::Watch => 60,
            Pressure::Constrained => 20,
            Pressure::Critical => 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hysteresis_prevents_boundary_oscillation() {
        let mut controller = PressureController::default();
        let limit = 1000;
        assert_eq!(controller.update(860, limit), Pressure::Constrained);
        assert_eq!(controller.update(840, limit), Pressure::Constrained);
        assert_eq!(controller.update(770, limit), Pressure::Watch);
        assert_eq!(controller.update(670, limit), Pressure::Normal);
    }

    #[test]
    fn zero_limit_is_critical() {
        let mut controller = PressureController::default();
        assert_eq!(controller.update(0, 0), Pressure::Critical);
    }
}
