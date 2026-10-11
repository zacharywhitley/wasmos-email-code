//! §56 Benchmark suite — measurement types + rollup helpers.
//!
//! A benchmark driver populates a [`BenchResults`] snapshot for
//! each engine/device pair; the crate emits render helpers that
//! produce a comparable table. Nothing here actually spawns a
//! runtime — that's the job of a driver binary (`crates/bench-*`)
//! which consumes this shape.
//!
//! # Metrics
//!
//! Every metric §56 lists is present as an optional field.
//! Omitted metrics render as `-` in the table so partial-coverage
//! runs still produce useful output.

use std::time::Duration;

/// Every measurement §56 lists for one engine/device pair.
///
/// Fields are `Option<T>` so a driver that can't measure a
/// particular metric leaves it `None`, and the render helper
/// prints `-`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BenchResults {
    /// Engine label — `"OpenVINO/CPU"`, `"ORT/CPU"`.
    pub label: String,
    /// Runtime binary size in bytes (the artifact you'd ship).
    pub runtime_binary_bytes: Option<u64>,
    /// Model load time (parse + validate).
    pub model_load: Option<Duration>,
    /// Compile time (kernel lowering).
    pub compile_time: Option<Duration>,
    /// First-request latency (includes any lazy JIT).
    pub cold_start: Option<Duration>,
    /// Steady-state single-request latency.
    pub warm_inference: Option<Duration>,
    /// Latency distribution.
    pub p50: Option<Duration>,
    pub p95: Option<Duration>,
    pub p99: Option<Duration>,
    /// Requests per second at the configured concurrency.
    pub throughput_rps: Option<f64>,
    /// Peak resident memory.
    pub peak_memory_bytes: Option<u64>,
    /// Steady-state resident memory.
    pub steady_memory_bytes: Option<u64>,
    /// Input tensor conversion cost per request.
    pub input_conversion_cost: Option<Duration>,
    /// Output tensor conversion cost per request.
    pub output_conversion_cost: Option<Duration>,
    /// Cache hit rate — 0.0..=1.0. `None` when no cache
    /// present in the measurement.
    pub cache_hit_rate: Option<f64>,
}

impl BenchResults {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..Default::default()
        }
    }

    /// Chainable setter for the warm-inference metric — most
    /// callers only measure this.
    pub fn with_warm(mut self, d: Duration) -> Self {
        self.warm_inference = Some(d);
        self
    }

    pub fn with_p50(mut self, d: Duration) -> Self {
        self.p50 = Some(d);
        self
    }

    pub fn with_p95(mut self, d: Duration) -> Self {
        self.p95 = Some(d);
        self
    }
}

/// Render a set of results as a comparable table. Columns are
/// fixed-width; missing values render as `-`.
pub fn render_bench_table(results: &[BenchResults]) -> String {
    let mut out = String::new();
    // Header
    out.push_str(&format!(
        "{:<22} {:>10} {:>10} {:>10} {:>10} {:>10}\n",
        "ENGINE", "LOAD_MS", "COMP_MS", "COLD_MS", "WARM_MS", "P95_MS"
    ));
    for r in results {
        out.push_str(&format!(
            "{:<22} {:>10} {:>10} {:>10} {:>10} {:>10}\n",
            r.label,
            ms_or_dash(r.model_load),
            ms_or_dash(r.compile_time),
            ms_or_dash(r.cold_start),
            ms_or_dash(r.warm_inference),
            ms_or_dash(r.p95),
        ));
    }
    out
}

fn ms_or_dash(d: Option<Duration>) -> String {
    match d {
        Some(d) => format!("{:.1}", d.as_secs_f64() * 1000.0),
        None => "-".to_string(),
    }
}

/// Compute a simple win/loss summary between an OpenVINO row
/// and every other row. `metric` picks which field to compare
/// (usually `|r| r.warm_inference`). Rows with `None` for the
/// metric are skipped.
///
/// Returns a summary line "OpenVINO/CPU beats N of M rows on
/// warm_inference".
pub fn win_loss_summary<F>(
    label: &str,
    metric: &str,
    results: &[BenchResults],
    pick: F,
) -> Option<String>
where
    F: Fn(&BenchResults) -> Option<Duration>,
{
    let subject = results.iter().find(|r| r.label == label)?;
    let subject_v = pick(subject)?;
    let mut wins = 0;
    let mut total = 0;
    for r in results {
        if r.label == label {
            continue;
        }
        if let Some(v) = pick(r) {
            total += 1;
            if subject_v < v {
                wins += 1;
            }
        }
    }
    if total == 0 {
        return None;
    }
    Some(format!(
        "{label} beats {wins} of {total} rows on {metric}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_results_render_only_header() {
        let out = render_bench_table(&[]);
        assert!(out.contains("ENGINE"));
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn table_row_shows_warm_inference() {
        let r = BenchResults::new("OpenVINO/CPU")
            .with_warm(Duration::from_millis(3))
            .with_p50(Duration::from_millis(3))
            .with_p95(Duration::from_millis(5));
        let out = render_bench_table(&[r]);
        assert!(out.contains("OpenVINO/CPU"));
        assert!(out.contains("3.0"));
        assert!(out.contains("5.0"));
    }

    #[test]
    fn missing_metrics_render_dash() {
        let r = BenchResults::new("Sparse");
        let out = render_bench_table(&[r]);
        assert!(out.contains("Sparse"));
        assert!(out.contains(" - "));
    }

    #[test]
    fn win_loss_counts_faster_rows() {
        let a = BenchResults::new("OpenVINO/CPU").with_warm(Duration::from_millis(3));
        let b = BenchResults::new("ORT/CPU").with_warm(Duration::from_millis(12));
        let c = BenchResults::new("TVM/CPU").with_warm(Duration::from_millis(7));
        let summary = win_loss_summary(
            "OpenVINO/CPU",
            "warm_inference",
            &[a, b, c],
            |r| r.warm_inference,
        )
        .unwrap();
        assert_eq!(summary, "OpenVINO/CPU beats 2 of 2 rows on warm_inference");
    }

    #[test]
    fn win_loss_returns_none_when_no_comparable() {
        let a = BenchResults::new("OpenVINO/CPU").with_warm(Duration::from_millis(3));
        let b = BenchResults::new("ORT/CPU"); // no warm value
        let summary = win_loss_summary(
            "OpenVINO/CPU",
            "warm_inference",
            &[a, b],
            |r| r.warm_inference,
        );
        assert!(summary.is_none());
    }

    #[test]
    fn win_loss_returns_none_for_missing_subject() {
        let r = BenchResults::new("ORT/CPU");
        let summary = win_loss_summary(
            "OpenVINO/CPU",
            "warm_inference",
            &[r],
            |r| r.warm_inference,
        );
        assert!(summary.is_none());
    }
}
