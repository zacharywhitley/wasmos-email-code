//! Metric names + labels per design brief §14.
//!
//! The MVP ships names + a thin counter type so provider code can
//! emit observations through `tracing` events; a real metrics
//! exporter (prometheus / otel) binds to these events in a follow-on
//! `wasmos-exec-metrics` consumer.
//!
//! Why names in code rather than magic strings scattered across the
//! provider: `MetricName::NATIVE_EXECUTION_JOBS_TOTAL` has a single
//! defined-here constant, so a renamer rename propagates through
//! `cargo check`. Avoids silent-divergence between the metric name
//! and the dashboard query.

/// Metric families this crate emits. These names are stable; the
/// label sets are per the design brief §14 ("Label by provider,
/// backend, workload class, and outcome. Avoid high-cardinality
/// job IDs in metric labels; use them in structured logs and
/// traces.").
pub struct MetricName;

impl MetricName {
    pub const NATIVE_EXECUTION_JOBS_TOTAL: &'static str = "native_execution_jobs_total";
    pub const NATIVE_EXECUTION_ACTIVE_JOBS: &'static str = "native_execution_active_jobs";
    pub const NATIVE_EXECUTION_QUEUE_DURATION_SECONDS: &'static str =
        "native_execution_queue_duration_seconds";
    pub const NATIVE_EXECUTION_LAUNCH_DURATION_SECONDS: &'static str =
        "native_execution_launch_duration_seconds";
    pub const NATIVE_EXECUTION_RUN_DURATION_SECONDS: &'static str =
        "native_execution_run_duration_seconds";
    pub const NATIVE_EXECUTION_CLEANUP_DURATION_SECONDS: &'static str =
        "native_execution_cleanup_duration_seconds";
    pub const NATIVE_EXECUTION_POLICY_REJECTIONS_TOTAL: &'static str =
        "native_execution_policy_rejections_total";
    pub const NATIVE_EXECUTION_WORKER_QUARANTINES_TOTAL: &'static str =
        "native_execution_worker_quarantines_total";
    pub const NATIVE_EXECUTION_OUTPUT_BYTES_TOTAL: &'static str =
        "native_execution_output_bytes_total";
    pub const NATIVE_EXECUTION_RESOURCE_LIMIT_EVENTS_TOTAL: &'static str =
        "native_execution_resource_limit_events_total";
}

/// Allowed values for the `outcome` label. Avoids free-form strings
/// so a dashboard aggregator can enumerate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    InfrastructureError,
    PolicyRejected,
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Succeeded => "succeeded",
            Outcome::Failed => "failed",
            Outcome::Cancelled => "cancelled",
            Outcome::TimedOut => "timed_out",
            Outcome::InfrastructureError => "infrastructure_error",
            Outcome::PolicyRejected => "policy_rejected",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_names_are_well_formed_prometheus() {
        // Prom metric names must be [a-zA-Z_:][a-zA-Z0-9_:]*
        for name in [
            MetricName::NATIVE_EXECUTION_JOBS_TOTAL,
            MetricName::NATIVE_EXECUTION_ACTIVE_JOBS,
            MetricName::NATIVE_EXECUTION_QUEUE_DURATION_SECONDS,
            MetricName::NATIVE_EXECUTION_LAUNCH_DURATION_SECONDS,
            MetricName::NATIVE_EXECUTION_RUN_DURATION_SECONDS,
            MetricName::NATIVE_EXECUTION_CLEANUP_DURATION_SECONDS,
            MetricName::NATIVE_EXECUTION_POLICY_REJECTIONS_TOTAL,
            MetricName::NATIVE_EXECUTION_WORKER_QUARANTINES_TOTAL,
            MetricName::NATIVE_EXECUTION_OUTPUT_BYTES_TOTAL,
            MetricName::NATIVE_EXECUTION_RESOURCE_LIMIT_EVENTS_TOTAL,
        ] {
            assert!(!name.is_empty(), "empty name");
            let first = name.chars().next().unwrap();
            assert!(
                first.is_ascii_alphabetic() || first == '_',
                "{name}: first char must be [a-zA-Z_]"
            );
            for c in name.chars() {
                assert!(
                    c.is_ascii_alphanumeric() || c == '_',
                    "{name}: contains invalid char {c:?}"
                );
            }
        }
    }

    #[test]
    fn outcome_labels_cover_all_variants() {
        for o in [
            Outcome::Succeeded,
            Outcome::Failed,
            Outcome::Cancelled,
            Outcome::TimedOut,
            Outcome::InfrastructureError,
            Outcome::PolicyRejected,
        ] {
            assert!(!o.label().is_empty());
            // Lowercase + snake_case.
            assert!(o.label().chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }
}
