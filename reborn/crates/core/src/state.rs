//! Demand-driven resource state axes.
//!
//! These axes are independent on purpose. "Hot" is recency of meaningful
//! access, not authority over contents. A cold resource can still be the only
//! authoritative copy. `Lifetime` is a set of predicates: a resource can be
//! both referenced and in-flight, and those predicates are not exclusive
//! states.

/// Who owns the newest authoritative contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Authority {
    /// The CPU copy is newest; upload dirty ranges before GPU use.
    Cpu,
    /// The GPU copy is newest; materialise CPU backing only on real CPU access.
    Gpu,
    /// Both copies are known identical for the tracked ranges.
    Coherent,
}

impl Authority {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Coherent => "coherent",
        }
    }
}

/// Physical backing lifecycle. `Committing` is a claim, not committed bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackingState {
    Unbacked,
    Committing,
    Backed,
    Retiring,
}

/// Recency of meaningful access. `Hot` never implies authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Temperature {
    Cold,
    Warm,
    Hot,
}

impl Temperature {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Warm => "warm",
            Self::Hot => "hot",
        }
    }
}

/// Lifetime predicates. These are intentionally not an enum: a resource may
/// be referenced by descriptors and still be in flight on a GPU queue.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Lifetime {
    pub referenced: bool,
    pub in_flight: bool,
    pub reclaimable: bool,
}

impl Lifetime {
    pub const NONE: Self = Self {
        referenced: false,
        in_flight: false,
        reclaimable: false,
    };

    pub const fn referenced() -> Self {
        Self {
            referenced: true,
            ..Self::NONE
        }
    }

    pub const fn in_flight() -> Self {
        Self {
            in_flight: true,
            ..Self::NONE
        }
    }

    pub const fn reclaimable() -> Self {
        Self {
            reclaimable: true,
            ..Self::NONE
        }
    }

    pub fn with_referenced(mut self) -> Self {
        self.referenced = true;
        self.reclaimable = false;
        self
    }

    pub fn with_in_flight(mut self) -> Self {
        self.in_flight = true;
        self.reclaimable = false;
        self
    }

    pub fn without_in_flight(mut self) -> Self {
        self.in_flight = false;
        self
    }

    pub fn set_reclaimable(&mut self, value: bool) {
        self.reclaimable = value;
    }

    pub fn is_clear(self) -> bool {
        !self.referenced && !self.in_flight && !self.reclaimable
    }

    pub fn label(self) -> &'static str {
        match (self.referenced, self.in_flight, self.reclaimable) {
            (true, true, _) => "referenced+in-flight",
            (true, false, _) => "referenced",
            (false, true, _) => "in-flight",
            (false, false, true) => "reclaimable",
            (false, false, false) => "idle",
        }
    }
}

/// Resource class used for size-class pools and residency policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ResourceClass {
    Buffer,
    Geometry,
    Texture,
    RenderTarget,
    Staging,
    Shader,
}

/// Adaptive controller pressure level with hysteresis.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum Pressure {
    Normal,
    Watch,
    Constrained,
    Critical,
}

impl Pressure {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Watch => "watch",
            Self::Constrained => "constrained",
            Self::Critical => "critical",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_is_not_authority() {
        assert_ne!(Authority::Gpu.label(), Temperature::Hot.label());
        let authority = Authority::Gpu;
        let temperature = Temperature::Hot;
        assert_eq!(authority, Authority::Gpu);
        assert_eq!(temperature, Temperature::Hot);
    }

    #[test]
    fn referenced_and_in_flight_can_overlap() {
        let lifetime = Lifetime::referenced().with_in_flight();
        assert!(lifetime.referenced);
        assert!(lifetime.in_flight);
        assert!(!lifetime.reclaimable);
        assert_eq!(lifetime.label(), "referenced+in-flight");
    }

    #[test]
    fn pressure_is_ordered() {
        assert!(Pressure::Normal < Pressure::Watch);
        assert!(Pressure::Watch < Pressure::Constrained);
        assert!(Pressure::Constrained < Pressure::Critical);
    }
}
