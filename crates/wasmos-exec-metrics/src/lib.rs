//! ADR-0035 honest-limits plan F3 + MXC follow-up track F (full):
//! Prometheus exposition for the brief §29 named stage metrics AND
//! the §14 native-execution metric families.
//!
//! Zero external deps beyond `tokio` — the prometheus text format
//! is small enough to inline a formatter, and the `/metrics`
//! endpoint uses a bare `tokio::net::TcpListener` with a hand-rolled
//! HTTP/1.1 responder (the scrape protocol is request-line + headers
//! + body, well within trivial-handler scope). This keeps metrics
//! callable from any wasmos crate without pulling the hyper stack.
//!
//! # Two metric surfaces
//!
//! 1. **§29 broker-stage counters** (`record_stage`): shape
//!    `wasmos_exec_stage_total{stage,provider}` + the paired
//!    `_duration_ms_sum`. The broker + capability + CLI opt in by
//!    holding an `Arc<Metrics>` and calling `record_stage` on
//!    terminal events.
//!
//! 2. **§14 native-execution families** (`record_native_job`,
//!    `record_native_duration`, `record_output_bytes`,
//!    `record_policy_rejection`, `record_resource_limit_event`,
//!    `record_worker_quarantine`): shape
//!    `native_execution_<family>{provider,backend,workload_class,outcome}`
//!    etc., mirroring the names in
//!    `wasmos-exec-provider-mxc::metrics::MetricName`. These label
//!    with `provider`, `backend`, `workload_class`, and `outcome` per
//!    the design brief §14.
//!
//! # Usage
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_exec_metrics::{Metrics, NativeLabels, NativeStage};
//!
//! let metrics = Arc::new(Metrics::new());
//!
//! // §29 broker-stage boundary:
//! metrics.record_stage("broker_acquire", "mxc-bubblewrap", 42);
//!
//! // §14 native-execution terminal event:
//! let labels = NativeLabels {
//!     provider: "mxc-bubblewrap".into(),
//!     backend: "bubblewrap".into(),
//!     workload_class: "cargo-build".into(),
//! };
//! metrics.record_native_job(&labels, "succeeded");
//! metrics.record_native_duration(NativeStage::Run, &labels, 1234);
//!
//! // Scrape endpoint (feature = "http"):
//! #[cfg(feature = "http")]
//! let _handle = tokio::spawn(wasmos_exec_metrics::serve_metrics(
//!     metrics.clone(),
//!     "127.0.0.1:9100".parse().unwrap(),
//! ));
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;

#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "http")]
pub use http::serve_metrics;

/// The §29 stage set the brief names. Record functions reject
/// anything else.
pub const STAGE_NAMES: &[&str] = &[
    "command_resolution",
    "broker_acquire",
    "worker_start",
    "workspace_prepare",
    "execution",
    "workspace_commit",
    "worker_release",
    "total",
];

/// Prometheus-shape counters + sums per (stage, provider) and the
/// native-execution §14 families.
pub struct Metrics {
    inner: RwLock<Inner>,
}

#[derive(Default)]
struct Inner {
    // §29 broker-stage families (unchanged).
    counts: HashMap<StageKey, u64>,
    sums: HashMap<StageKey, u64>,
    // §14 native-execution families.
    native_jobs_total: HashMap<NativeJobKey, u64>,
    native_queue_ms_sum: HashMap<NativeDurationKey, u64>,
    native_launch_ms_sum: HashMap<NativeDurationKey, u64>,
    native_run_ms_sum: HashMap<NativeDurationKey, u64>,
    native_cleanup_ms_sum: HashMap<NativeDurationKey, u64>,
    native_output_bytes_total: HashMap<NativeOutputKey, u64>,
    native_policy_rejections_total: HashMap<PolicyRejectionKey, u64>,
    native_worker_quarantines_total: HashMap<String, u64>,
    native_resource_limit_events_total: HashMap<ResourceLimitKey, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct StageKey {
    stage: String,
    provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NativeJobKey {
    provider: String,
    backend: String,
    workload_class: String,
    outcome: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NativeDurationKey {
    provider: String,
    backend: String,
    workload_class: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NativeOutputKey {
    provider: String,
    backend: String,
    workload_class: String,
    stream: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PolicyRejectionKey {
    provider: String,
    backend: String,
    reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ResourceLimitKey {
    provider: String,
    backend: String,
    resource: String,
}

/// Label tuple for the §14 native-execution families. `provider` is
/// the ExecutionProvider's `name()`; `backend` is the containment
/// backend (`bubblewrap`, `lxc`, …); `workload_class` is a stable
/// classifier like `cargo-build`.
#[derive(Debug, Clone, Default)]
pub struct NativeLabels {
    pub provider: String,
    pub backend: String,
    pub workload_class: String,
}

/// Which duration sub-family a `record_native_duration` call targets.
/// Mirrors the §14 split between queue/launch/run/cleanup histograms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeStage {
    Queue,
    Launch,
    Run,
    Cleanup,
}

impl NativeStage {
    fn metric_name(&self) -> &'static str {
        match self {
            NativeStage::Queue => "native_execution_queue_duration_ms_sum",
            NativeStage::Launch => "native_execution_launch_duration_ms_sum",
            NativeStage::Run => "native_execution_run_duration_ms_sum",
            NativeStage::Cleanup => "native_execution_cleanup_duration_ms_sum",
        }
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(Inner::default()),
        }
    }

    /// Record one §29 stage completion. `provider` is "local" /
    /// "firecracker" / etc. — pass `""` for stages that aren't
    /// provider-scoped (command_resolution, total).
    pub fn record_stage(&self, stage: &str, provider: &str, elapsed_ms: u64) {
        if !STAGE_NAMES.contains(&stage) {
            return;
        }
        let key = StageKey {
            stage: stage.into(),
            provider: provider.into(),
        };
        if let Ok(mut g) = self.inner.try_write() {
            *g.counts.entry(key.clone()).or_insert(0) += 1;
            *g.sums.entry(key).or_insert(0) += elapsed_ms;
        }
    }

    /// Record one terminal native-execution job (§14
    /// `native_execution_jobs_total`). `outcome` must match the
    /// label set defined in
    /// `wasmos-exec-provider-mxc::metrics::Outcome::label()`.
    pub fn record_native_job(&self, labels: &NativeLabels, outcome: &str) {
        let key = NativeJobKey {
            provider: labels.provider.clone(),
            backend: labels.backend.clone(),
            workload_class: labels.workload_class.clone(),
            outcome: outcome.into(),
        };
        if let Ok(mut g) = self.inner.try_write() {
            *g.native_jobs_total.entry(key).or_insert(0) += 1;
        }
    }

    /// Record a §14 duration-family sum.
    pub fn record_native_duration(
        &self,
        stage: NativeStage,
        labels: &NativeLabels,
        elapsed_ms: u64,
    ) {
        let key = NativeDurationKey {
            provider: labels.provider.clone(),
            backend: labels.backend.clone(),
            workload_class: labels.workload_class.clone(),
        };
        if let Ok(mut g) = self.inner.try_write() {
            let bucket = match stage {
                NativeStage::Queue => &mut g.native_queue_ms_sum,
                NativeStage::Launch => &mut g.native_launch_ms_sum,
                NativeStage::Run => &mut g.native_run_ms_sum,
                NativeStage::Cleanup => &mut g.native_cleanup_ms_sum,
            };
            *bucket.entry(key).or_insert(0) += elapsed_ms;
        }
    }

    /// Record §14 `native_execution_output_bytes_total`. `stream`
    /// is `"stdout"` or `"stderr"`.
    pub fn record_output_bytes(&self, labels: &NativeLabels, stream: &str, n: u64) {
        let key = NativeOutputKey {
            provider: labels.provider.clone(),
            backend: labels.backend.clone(),
            workload_class: labels.workload_class.clone(),
            stream: stream.into(),
        };
        if let Ok(mut g) = self.inner.try_write() {
            *g.native_output_bytes_total.entry(key).or_insert(0) += n;
        }
    }

    /// Record §14 `native_execution_policy_rejections_total`. Used
    /// by `can_satisfy`-rejected jobs (so no backend is picked yet,
    /// hence `backend` may be `"none"`).
    pub fn record_policy_rejection(
        &self,
        provider: &str,
        backend: &str,
        reason: &str,
    ) {
        let key = PolicyRejectionKey {
            provider: provider.into(),
            backend: backend.into(),
            reason: reason.into(),
        };
        if let Ok(mut g) = self.inner.try_write() {
            *g.native_policy_rejections_total.entry(key).or_insert(0) += 1;
        }
    }

    /// Record §14 `native_execution_resource_limit_events_total`.
    /// `resource` is `"memory"` / `"pids"` / `"cpu"` per the cgroup
    /// surface a hit was observed against.
    pub fn record_resource_limit_event(
        &self,
        labels: &NativeLabels,
        resource: &str,
    ) {
        let key = ResourceLimitKey {
            provider: labels.provider.clone(),
            backend: labels.backend.clone(),
            resource: resource.into(),
        };
        if let Ok(mut g) = self.inner.try_write() {
            *g.native_resource_limit_events_total.entry(key).or_insert(0) += 1;
        }
    }

    /// Record §14 `native_execution_worker_quarantines_total`. Only
    /// provider-labelled; the brief §9 states quarantines target
    /// whole workers.
    pub fn record_worker_quarantine(&self, provider: &str) {
        if let Ok(mut g) = self.inner.try_write() {
            *g.native_worker_quarantines_total
                .entry(provider.into())
                .or_insert(0) += 1;
        }
    }

    /// Render the current counters as Prometheus text exposition.
    pub async fn encode_prometheus(&self) -> String {
        let g = self.inner.read().await;
        let mut out = String::new();

        // --- §29 broker-stage families ---
        out.push_str("# HELP wasmos_exec_stage_total Count of completed exec stages\n");
        out.push_str("# TYPE wasmos_exec_stage_total counter\n");
        for (k, n) in &g.counts {
            out.push_str(&format!(
                "wasmos_exec_stage_total{{stage=\"{}\",provider=\"{}\"}} {}\n",
                escape(&k.stage),
                escape(&k.provider),
                n
            ));
        }
        out.push_str("# HELP wasmos_exec_stage_duration_ms_sum Sum of elapsed_ms per stage\n");
        out.push_str("# TYPE wasmos_exec_stage_duration_ms_sum counter\n");
        for (k, s) in &g.sums {
            out.push_str(&format!(
                "wasmos_exec_stage_duration_ms_sum{{stage=\"{}\",provider=\"{}\"}} {}\n",
                escape(&k.stage),
                escape(&k.provider),
                s
            ));
        }

        // --- §14 native-execution families ---
        out.push_str("# HELP native_execution_jobs_total Count of terminal native-execution jobs by outcome\n");
        out.push_str("# TYPE native_execution_jobs_total counter\n");
        for (k, n) in &g.native_jobs_total {
            out.push_str(&format!(
                "native_execution_jobs_total{{provider=\"{}\",backend=\"{}\",workload_class=\"{}\",outcome=\"{}\"}} {}\n",
                escape(&k.provider),
                escape(&k.backend),
                escape(&k.workload_class),
                escape(&k.outcome),
                n
            ));
        }
        emit_duration(&mut out, NativeStage::Queue, &g.native_queue_ms_sum);
        emit_duration(&mut out, NativeStage::Launch, &g.native_launch_ms_sum);
        emit_duration(&mut out, NativeStage::Run, &g.native_run_ms_sum);
        emit_duration(&mut out, NativeStage::Cleanup, &g.native_cleanup_ms_sum);

        out.push_str("# HELP native_execution_output_bytes_total Bytes written to stdout/stderr by native jobs\n");
        out.push_str("# TYPE native_execution_output_bytes_total counter\n");
        for (k, n) in &g.native_output_bytes_total {
            out.push_str(&format!(
                "native_execution_output_bytes_total{{provider=\"{}\",backend=\"{}\",workload_class=\"{}\",stream=\"{}\"}} {}\n",
                escape(&k.provider),
                escape(&k.backend),
                escape(&k.workload_class),
                escape(&k.stream),
                n
            ));
        }

        out.push_str("# HELP native_execution_policy_rejections_total can_satisfy / policy-level rejections\n");
        out.push_str("# TYPE native_execution_policy_rejections_total counter\n");
        for (k, n) in &g.native_policy_rejections_total {
            out.push_str(&format!(
                "native_execution_policy_rejections_total{{provider=\"{}\",backend=\"{}\",reason=\"{}\"}} {}\n",
                escape(&k.provider),
                escape(&k.backend),
                escape(&k.reason),
                n
            ));
        }

        out.push_str("# HELP native_execution_resource_limit_events_total cgroup-level limit hits by resource\n");
        out.push_str("# TYPE native_execution_resource_limit_events_total counter\n");
        for (k, n) in &g.native_resource_limit_events_total {
            out.push_str(&format!(
                "native_execution_resource_limit_events_total{{provider=\"{}\",backend=\"{}\",resource=\"{}\"}} {}\n",
                escape(&k.provider),
                escape(&k.backend),
                escape(&k.resource),
                n
            ));
        }

        out.push_str("# HELP native_execution_worker_quarantines_total Workers quarantined (brief §9 cleanup failures)\n");
        out.push_str("# TYPE native_execution_worker_quarantines_total counter\n");
        for (provider, n) in &g.native_worker_quarantines_total {
            out.push_str(&format!(
                "native_execution_worker_quarantines_total{{provider=\"{}\"}} {}\n",
                escape(provider),
                n
            ));
        }

        out
    }

    /// Snapshot for programmatic callers (tests, admin APIs).
    pub async fn snapshot(&self) -> MetricsSnapshot {
        let g = self.inner.read().await;
        MetricsSnapshot {
            counts: g
                .counts
                .iter()
                .map(|(k, v)| ((k.stage.clone(), k.provider.clone()), *v))
                .collect(),
            sums: g
                .sums
                .iter()
                .map(|(k, v)| ((k.stage.clone(), k.provider.clone()), *v))
                .collect(),
            native_jobs: g
                .native_jobs_total
                .iter()
                .map(|(k, v)| {
                    (
                        NativeJobLabels {
                            provider: k.provider.clone(),
                            backend: k.backend.clone(),
                            workload_class: k.workload_class.clone(),
                            outcome: k.outcome.clone(),
                        },
                        *v,
                    )
                })
                .collect(),
        }
    }
}

fn emit_duration(
    out: &mut String,
    stage: NativeStage,
    map: &HashMap<NativeDurationKey, u64>,
) {
    let name = stage.metric_name();
    out.push_str(&format!("# HELP {name} Sum of elapsed_ms in this native-exec stage\n"));
    out.push_str(&format!("# TYPE {name} counter\n"));
    for (k, s) in map {
        out.push_str(&format!(
            "{name}{{provider=\"{}\",backend=\"{}\",workload_class=\"{}\"}} {}\n",
            escape(&k.provider),
            escape(&k.backend),
            escape(&k.workload_class),
            s,
        ));
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Point-in-time view, for tests + admin APIs.
#[derive(Debug, Clone, Default)]
pub struct MetricsSnapshot {
    pub counts: HashMap<(String, String), u64>,
    pub sums: HashMap<(String, String), u64>,
    pub native_jobs: HashMap<NativeJobLabels, u64>,
}

/// Owned label tuple for `MetricsSnapshot::native_jobs` keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeJobLabels {
    pub provider: String,
    pub backend: String,
    pub workload_class: String,
    pub outcome: String,
}

/// Convenience alias for callers that pass the Metrics around.
pub type MetricsHandle = Arc<Metrics>;

/// Escape prometheus label values (`\\`, `\n`, `"`).
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn records_recognized_stages() {
        let m = Metrics::new();
        m.record_stage("broker_acquire", "local", 10);
        m.record_stage("broker_acquire", "local", 20);
        m.record_stage("broker_acquire", "firecracker", 50);
        let snap = m.snapshot().await;
        assert_eq!(
            snap.counts.get(&("broker_acquire".into(), "local".into())),
            Some(&2),
        );
        assert_eq!(
            snap.sums.get(&("broker_acquire".into(), "local".into())),
            Some(&30),
        );
        assert_eq!(
            snap.counts
                .get(&("broker_acquire".into(), "firecracker".into())),
            Some(&1),
        );
    }

    #[tokio::test]
    async fn rejects_unknown_stages() {
        let m = Metrics::new();
        m.record_stage("not-a-stage", "local", 10);
        let snap = m.snapshot().await;
        assert!(snap.counts.is_empty());
    }

    #[tokio::test]
    async fn exposition_contains_counter_lines() {
        let m = Metrics::new();
        m.record_stage("broker_acquire", "local", 10);
        let text = m.encode_prometheus().await;
        assert!(text.contains("# TYPE wasmos_exec_stage_total counter"));
        assert!(text.contains(
            r#"wasmos_exec_stage_total{stage="broker_acquire",provider="local"} 1"#
        ));
        assert!(text.contains(
            r#"wasmos_exec_stage_duration_ms_sum{stage="broker_acquire",provider="local"} 10"#
        ));
    }

    #[tokio::test]
    async fn empty_registry_renders_cleanly() {
        let m = Metrics::new();
        let text = m.encode_prometheus().await;
        assert!(text.contains("# HELP wasmos_exec_stage_total"));
        assert!(text.contains("# TYPE wasmos_exec_stage_total counter"));
        // §14 family HELP lines land even when empty — scrapers rely
        // on the metadata to list metrics.
        assert!(text.contains("# HELP native_execution_jobs_total"));
        assert!(text.contains("# HELP native_execution_worker_quarantines_total"));
    }

    #[test]
    fn escape_handles_tricky_chars() {
        assert_eq!(escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(escape("line1\nline2"), r"line1\nline2");
    }

    // ---- F-full tests ----

    fn mxc_labels() -> NativeLabels {
        NativeLabels {
            provider: "mxc-bubblewrap".into(),
            backend: "bubblewrap".into(),
            workload_class: "cargo-build".into(),
        }
    }

    #[tokio::test]
    async fn native_job_counter_increments_per_outcome() {
        let m = Metrics::new();
        let labels = mxc_labels();
        // Mirror wasmos-exec-provider-mxc::metrics::Outcome::label()
        // values exactly — if a label drifts, this test fails.
        for outcome in [
            "succeeded",
            "failed",
            "cancelled",
            "timed_out",
            "infrastructure_error",
            "policy_rejected",
        ] {
            m.record_native_job(&labels, outcome);
        }
        let snap = m.snapshot().await;
        for outcome in [
            "succeeded",
            "failed",
            "cancelled",
            "timed_out",
            "infrastructure_error",
            "policy_rejected",
        ] {
            let key = NativeJobLabels {
                provider: "mxc-bubblewrap".into(),
                backend: "bubblewrap".into(),
                workload_class: "cargo-build".into(),
                outcome: outcome.into(),
            };
            assert_eq!(
                snap.native_jobs.get(&key),
                Some(&1),
                "missing or wrong count for outcome {outcome}",
            );
        }
    }

    #[tokio::test]
    async fn native_duration_sums_by_stage() {
        let m = Metrics::new();
        let labels = mxc_labels();
        m.record_native_duration(NativeStage::Queue, &labels, 10);
        m.record_native_duration(NativeStage::Launch, &labels, 20);
        m.record_native_duration(NativeStage::Run, &labels, 300);
        m.record_native_duration(NativeStage::Cleanup, &labels, 5);
        m.record_native_duration(NativeStage::Run, &labels, 400);
        let text = m.encode_prometheus().await;
        assert!(text.contains(
            r#"native_execution_queue_duration_ms_sum{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build"} 10"#
        ));
        assert!(text.contains(
            r#"native_execution_launch_duration_ms_sum{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build"} 20"#
        ));
        assert!(text.contains(
            r#"native_execution_run_duration_ms_sum{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build"} 700"#
        ));
        assert!(text.contains(
            r#"native_execution_cleanup_duration_ms_sum{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build"} 5"#
        ));
    }

    #[tokio::test]
    async fn output_bytes_split_by_stream() {
        let m = Metrics::new();
        let labels = mxc_labels();
        m.record_output_bytes(&labels, "stdout", 1024);
        m.record_output_bytes(&labels, "stderr", 512);
        m.record_output_bytes(&labels, "stdout", 2048);
        let text = m.encode_prometheus().await;
        assert!(text.contains(
            r#"native_execution_output_bytes_total{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build",stream="stdout"} 3072"#
        ));
        assert!(text.contains(
            r#"native_execution_output_bytes_total{provider="mxc-bubblewrap",backend="bubblewrap",workload_class="cargo-build",stream="stderr"} 512"#
        ));
    }

    #[tokio::test]
    async fn policy_rejection_and_quarantine_counters() {
        let m = Metrics::new();
        m.record_policy_rejection("mxc-bubblewrap", "none", "wasm_runtime_not_supported");
        m.record_policy_rejection("mxc-bubblewrap", "none", "wasm_runtime_not_supported");
        m.record_policy_rejection("mxc-bubblewrap", "none", "network_policy_denied");
        m.record_worker_quarantine("mxc-bubblewrap");
        let text = m.encode_prometheus().await;
        assert!(text.contains(
            r#"native_execution_policy_rejections_total{provider="mxc-bubblewrap",backend="none",reason="wasm_runtime_not_supported"} 2"#
        ));
        assert!(text.contains(
            r#"native_execution_policy_rejections_total{provider="mxc-bubblewrap",backend="none",reason="network_policy_denied"} 1"#
        ));
        assert!(text.contains(
            r#"native_execution_worker_quarantines_total{provider="mxc-bubblewrap"} 1"#
        ));
    }

    #[tokio::test]
    async fn resource_limit_events_split_by_resource() {
        let m = Metrics::new();
        let labels = mxc_labels();
        m.record_resource_limit_event(&labels, "memory");
        m.record_resource_limit_event(&labels, "memory");
        m.record_resource_limit_event(&labels, "pids");
        let text = m.encode_prometheus().await;
        assert!(text.contains(
            r#"native_execution_resource_limit_events_total{provider="mxc-bubblewrap",backend="bubblewrap",resource="memory"} 2"#
        ));
        assert!(text.contains(
            r#"native_execution_resource_limit_events_total{provider="mxc-bubblewrap",backend="bubblewrap",resource="pids"} 1"#
        ));
    }
}
