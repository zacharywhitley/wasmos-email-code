//! §14 Public execution intent — the Cognition-side
//! normalization of "what should the runtime optimize for".
//!
//! This is deliberately separate from [`crate::PerformanceHint`]
//! (which is the plugin-facing enum with a 1:1 mapping to
//! OpenVINO's `PERFORMANCE_HINT` values). Not every intent has
//! a direct OpenVINO knob — `Balanced` and `PowerEfficient`
//! translate into planner + fallback policy rather than a single
//! `ov_core_set_property` call.

use crate::PerformanceHint;

/// Normalized execution intent per spec §14.
///
/// Applications express intent; the planner + engine adapter
/// translate that into engine-specific knobs. No OpenVINO
/// vocabulary leaks upward.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionIntent {
    /// Optimize for lowest single-request latency. Interactive
    /// generation, first-token time.
    Latency,
    /// Optimize for maximum sustained request throughput.
    /// Bulk labelling, dataset processing.
    Throughput,
    /// No strong preference — the backend picks a reasonable
    /// default. Maps to plugin defaults on OpenVINO CPU
    /// (typically LATENCY-oriented).
    Balanced,
    /// Prefer devices / modes that minimize energy. Planner
    /// bias toward NPU; runtime bias toward LATENCY at reduced
    /// stream count. On pure-CPU hosts the plugin knob path is
    /// the same as `Balanced` — the intent is honoured at the
    /// planner + fallback layer instead.
    PowerEfficient,
}

impl ExecutionIntent {
    /// Cognition-side lowercase name — stable across releases,
    /// used in CLI + telemetry.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Latency => "latency",
            Self::Throughput => "throughput",
            Self::Balanced => "balanced",
            Self::PowerEfficient => "power-efficient",
        }
    }

    /// Map an intent to the OpenVINO `PERFORMANCE_HINT` knob
    /// that best expresses it at the plugin layer, if any.
    ///
    /// - `Latency` → `PERFORMANCE_HINT=LATENCY`
    /// - `Throughput` → `PERFORMANCE_HINT=THROUGHPUT`
    /// - `Balanced` → `None` (leave plugin defaults alone)
    /// - `PowerEfficient` → `PERFORMANCE_HINT=LATENCY` on
    ///   OpenVINO plugins (there's no dedicated power knob;
    ///   the energy win is at the device-selection layer).
    pub fn to_openvino_hint(self) -> Option<PerformanceHint> {
        match self {
            Self::Latency => Some(PerformanceHint::Latency),
            Self::Throughput => Some(PerformanceHint::Throughput),
            Self::Balanced => None,
            Self::PowerEfficient => Some(PerformanceHint::Latency),
        }
    }
}

impl Default for ExecutionIntent {
    fn default() -> Self {
        Self::Balanced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_stringifies_stable() {
        assert_eq!(ExecutionIntent::Latency.as_str(), "latency");
        assert_eq!(ExecutionIntent::Throughput.as_str(), "throughput");
        assert_eq!(ExecutionIntent::Balanced.as_str(), "balanced");
        assert_eq!(ExecutionIntent::PowerEfficient.as_str(), "power-efficient");
    }

    #[test]
    fn intent_maps_to_openvino_hint() {
        assert_eq!(
            ExecutionIntent::Latency.to_openvino_hint(),
            Some(PerformanceHint::Latency)
        );
        assert_eq!(
            ExecutionIntent::Throughput.to_openvino_hint(),
            Some(PerformanceHint::Throughput)
        );
        assert!(ExecutionIntent::Balanced.to_openvino_hint().is_none());
        assert_eq!(
            ExecutionIntent::PowerEfficient.to_openvino_hint(),
            Some(PerformanceHint::Latency)
        );
    }

    #[test]
    fn intent_default_is_balanced() {
        assert_eq!(ExecutionIntent::default(), ExecutionIntent::Balanced);
    }
}
