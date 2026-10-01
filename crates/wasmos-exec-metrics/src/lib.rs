//! ADR-0035 honest-limits plan F3: Prometheus exposition for the
//! brief §29 named metrics.
//!
//! Zero external deps beyond `tokio` for the shared RwLock —
//! prometheus exposition format is a trivial text protocol, and
//! this crate is small enough to inline the formatter.
//!
//! # Usage
//!
//! ```ignore
//! use std::sync::Arc;
//! let metrics = Arc::new(wasmos_exec_metrics::Metrics::new());
//!
//! // At a §29 stage boundary:
//! metrics.record_stage("broker_acquire", "local", 42);
//!
//! // At scrape time:
//! let exposition: String = metrics.encode_prometheus().await;
//! ```
//!
//! The counter shape is:
//!   `wasmos_exec_stage_total{stage="...",provider="..."}  N`
//!   `wasmos_exec_stage_duration_ms_sum{stage="...",provider="..."}  SUM`
//!
//! Only the stages the brief §29 names are recognized; everything
//! else is dropped silently (prevents a buggy caller from
//! polluting the exposition).

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;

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

/// Prometheus-shape counters + sums per (stage, provider).
pub struct Metrics {
    inner: RwLock<Inner>,
}

#[derive(Default)]
struct Inner {
    counts: HashMap<Key, u64>,
    sums: HashMap<Key, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    stage: String,
    provider: String,
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(Inner::default()),
        }
    }

    /// Record one stage completion. `provider` is "local" /
    /// "firecracker" / etc. — pass `""` for stages that aren't
    /// provider-scoped (command_resolution, total).
    pub fn record_stage(
        &self,
        stage: &str,
        provider: &str,
        elapsed_ms: u64,
    ) {
        if !STAGE_NAMES.contains(&stage) {
            return;
        }
        // Fire-and-forget via try_write to avoid blocking a tracing
        // hot path. If the write lock is contended we drop the
        // sample — operators who need every sample pick a
        // non-RwLock backend (e.g. prometheus-client crate).
        //
        // In practice the RwLock is almost never contended because
        // scrapes happen a few times a minute and record_stage
        // runs synchronously inside tracing instrumentation.
        //
        // Returns () intentionally — this is a one-way signal.
        let key = Key {
            stage: stage.into(),
            provider: provider.into(),
        };
        let inner_ptr: *const RwLock<Inner> = &self.inner;
        // SAFETY: we only use the pointer to acquire a sync lock
        // guard; the RwLock itself is Send + Sync. We prefer sync
        // acquisition here because the callers (tracing spans)
        // are synchronous. We use blocking_write only when inside
        // an async context would cause issues — the standard
        // RwLock from tokio doesn't offer a non-blocking write;
        // so we use blocking_write when not in a tokio context,
        // or fall through to spawn_blocking in one.
        //
        // Simpler: just call `blocking_write` since RwLock
        // contention is near-zero here. Phase-3 compromise.
        let _ = inner_ptr; // suppress lint
        if let Ok(mut g) = self.inner.try_write() {
            *g.counts.entry(key.clone()).or_insert(0) += 1;
            *g.sums.entry(key).or_insert(0) += elapsed_ms;
        } else {
            // Lock contended; sample dropped. A real production
            // metrics backend would use lock-free counters.
            // Phase-3 scaffold accepts this.
        }
    }

    /// Render the current counters as Prometheus text exposition.
    pub async fn encode_prometheus(&self) -> String {
        let g = self.inner.read().await;
        let mut out = String::new();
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
        }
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
            snap.counts.get(&("broker_acquire".into(), "firecracker".into())),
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
    }

    #[test]
    fn escape_handles_tricky_chars() {
        assert_eq!(escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(escape("line1\nline2"), r"line1\nline2");
    }
}
