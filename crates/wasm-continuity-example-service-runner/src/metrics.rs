//! In-process metrics for the envelope receiver, rendered in the
//! Prometheus text exposition format on demand.
//!
//! The runner is single-threaded on the handoff path (one `serve_one`
//! iteration at a time), but the admin server reading metrics runs on
//! its own thread — hence the `Arc<Mutex<Inner>>` for the shared state.
//! Contention is trivial: writes happen once per handoff, reads happen
//! once per scrape interval.
//!
//! Metrics exposed:
//!
//! * `wasm_continuity_envelopes_persisted_total{workload_id="..."}` —
//!   counter, incremented after a successful `EnvelopeSink::write`.
//! * `wasm_continuity_envelope_bytes` — histogram of serialized envelope
//!   sizes in bytes (buckets sized for the observed 500 B–4 MiB range).
//! * `wasm_continuity_handoffs_rejected_total{reason="..."}` — counter,
//!   with labels `integrity_mismatch` (server-side integrity check
//!   failed before the handler ran) and `other` (handler-returned
//!   `Rejected`, transport wire error, or handler panic).
//! * `process_uptime_seconds` — gauge, seconds since process start.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Buckets for envelope size histogram — powers-of-two-ish covering the
/// observed 500 B (trivial workload) through the 16 MiB transport cap.
const ENVELOPE_BYTES_BUCKETS: &[u64] = &[
    256, 512, 1024, 2048, 4096, 16_384, 65_536, 262_144, 1_048_576, 4_194_304, 16_777_216,
];

/// Which rejection bucket a failed handoff falls into. Kept as an enum
/// so labels stay closed-set — Prometheus best practice.
#[derive(Clone, Copy, Debug)]
pub enum RejectReason {
    IntegrityMismatch,
    Other,
}

impl RejectReason {
    fn label(self) -> &'static str {
        match self {
            Self::IntegrityMismatch => "integrity_mismatch",
            Self::Other => "other",
        }
    }
}

#[derive(Default)]
struct Histogram {
    /// One count per bucket, aligned with `ENVELOPE_BYTES_BUCKETS`.
    /// Cumulative form is computed at render time so `observe` is O(1).
    bucket_counts: [u64; ENVELOPE_BYTES_BUCKETS.len()],
    /// Observations above the largest bucket boundary. Included in the
    /// `+Inf` bucket at render time.
    above_top: u64,
    sum: u128,
    count: u64,
}

impl Histogram {
    fn observe(&mut self, value: u64) {
        let mut placed = false;
        for (i, &boundary) in ENVELOPE_BYTES_BUCKETS.iter().enumerate() {
            if value <= boundary {
                self.bucket_counts[i] = self.bucket_counts[i].saturating_add(1);
                placed = true;
                break;
            }
        }
        if !placed {
            self.above_top = self.above_top.saturating_add(1);
        }
        self.sum = self.sum.saturating_add(u128::from(value));
        self.count = self.count.saturating_add(1);
    }
}

struct Inner {
    /// Per-workload persist counter. `BTreeMap` so exposition is
    /// stable-ordered — nicer for humans reading `/metrics`.
    envelopes_persisted: BTreeMap<String, u64>,
    envelope_bytes: Histogram,
    rejected_integrity: u64,
    rejected_other: u64,
}

impl Inner {
    fn new() -> Self {
        Self {
            envelopes_persisted: BTreeMap::new(),
            envelope_bytes: Histogram::default(),
            rejected_integrity: 0,
            rejected_other: 0,
        }
    }
}

#[derive(Clone)]
pub struct Metrics {
    inner: Arc<Mutex<Inner>>,
    started: Instant,
}

impl Metrics {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::new())),
            started: Instant::now(),
        }
    }

    /// Record a successful envelope persist. `bytes` is the sealed
    /// serialized size that landed on disk.
    pub fn record_persisted(&self, workload_id: &str, bytes: u64) {
        let mut guard = self.inner.lock().expect("metrics mutex poisoned");
        let entry = guard
            .envelopes_persisted
            .entry(workload_id.to_owned())
            .or_insert(0);
        *entry = entry.saturating_add(1);
        guard.envelope_bytes.observe(bytes);
    }

    /// Record a rejected handoff — either server-side integrity failure
    /// or a handler-returned/wire-level rejection.
    pub fn record_rejected(&self, reason: RejectReason) {
        let mut guard = self.inner.lock().expect("metrics mutex poisoned");
        match reason {
            RejectReason::IntegrityMismatch => {
                guard.rejected_integrity = guard.rejected_integrity.saturating_add(1);
            }
            RejectReason::Other => {
                guard.rejected_other = guard.rejected_other.saturating_add(1);
            }
        }
    }

    /// Render the current metrics as a Prometheus 0.0.4 text-format
    /// document, ready to be shipped as the `/metrics` response body.
    #[must_use]
    pub fn render(&self) -> String {
        let guard = self.inner.lock().expect("metrics mutex poisoned");
        let mut out = String::with_capacity(1024);

        // --- envelopes persisted --------------------------------------
        out.push_str(
            "# HELP wasm_continuity_envelopes_persisted_total Envelopes successfully persisted, by workload id.\n",
        );
        out.push_str("# TYPE wasm_continuity_envelopes_persisted_total counter\n");
        if guard.envelopes_persisted.is_empty() {
            // Prometheus disallows a metric with zero series when help/type
            // lines are emitted for typical scrapers, but exposing a
            // placeholder with an empty label is not permitted either.
            // The lines above are enough; scrapers accept zero-series
            // metric families.
        } else {
            for (id, count) in &guard.envelopes_persisted {
                let _ = writeln!(
                    out,
                    "wasm_continuity_envelopes_persisted_total{{workload_id=\"{}\"}} {count}",
                    escape_label_value(id)
                );
            }
        }

        // --- envelope bytes histogram ---------------------------------
        out.push_str(
            "# HELP wasm_continuity_envelope_bytes Distribution of sealed envelope sizes in bytes.\n",
        );
        out.push_str("# TYPE wasm_continuity_envelope_bytes histogram\n");
        let mut cumulative: u64 = 0;
        for (i, &boundary) in ENVELOPE_BYTES_BUCKETS.iter().enumerate() {
            cumulative = cumulative.saturating_add(guard.envelope_bytes.bucket_counts[i]);
            let _ = writeln!(
                out,
                "wasm_continuity_envelope_bytes_bucket{{le=\"{boundary}\"}} {cumulative}"
            );
        }
        let total = cumulative.saturating_add(guard.envelope_bytes.above_top);
        let _ = writeln!(
            out,
            "wasm_continuity_envelope_bytes_bucket{{le=\"+Inf\"}} {total}"
        );
        let _ = writeln!(
            out,
            "wasm_continuity_envelope_bytes_sum {}",
            guard.envelope_bytes.sum
        );
        let _ = writeln!(
            out,
            "wasm_continuity_envelope_bytes_count {}",
            guard.envelope_bytes.count
        );

        // --- rejections -----------------------------------------------
        out.push_str(
            "# HELP wasm_continuity_handoffs_rejected_total Handoffs rejected, by reason.\n",
        );
        out.push_str("# TYPE wasm_continuity_handoffs_rejected_total counter\n");
        let _ = writeln!(
            out,
            "wasm_continuity_handoffs_rejected_total{{reason=\"{}\"}} {}",
            RejectReason::IntegrityMismatch.label(),
            guard.rejected_integrity
        );
        let _ = writeln!(
            out,
            "wasm_continuity_handoffs_rejected_total{{reason=\"{}\"}} {}",
            RejectReason::Other.label(),
            guard.rejected_other
        );

        // --- uptime ---------------------------------------------------
        // Drop the guard before computing anything else — the uptime read
        // doesn't touch it and holding it while formatting is pointless.
        drop(guard);
        let uptime = self.started.elapsed().as_secs_f64();
        out.push_str(
            "# HELP process_uptime_seconds Seconds since the service-runner process started.\n",
        );
        out.push_str("# TYPE process_uptime_seconds gauge\n");
        let _ = writeln!(out, "process_uptime_seconds {uptime}");

        out
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Escape a Prometheus label value per the 0.0.4 text-format spec:
/// backslash, double-quote, and newline are backslash-escaped.
fn escape_label_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_contains_all_families() {
        let m = Metrics::new();
        m.record_persisted("wl-1", 512);
        m.record_persisted("wl-1", 700);
        m.record_persisted("wl-2", 400);
        m.record_rejected(RejectReason::IntegrityMismatch);
        m.record_rejected(RejectReason::Other);
        m.record_rejected(RejectReason::Other);

        let out = m.render();
        assert!(out.contains("# TYPE wasm_continuity_envelopes_persisted_total counter"));
        assert!(out.contains(r#"wasm_continuity_envelopes_persisted_total{workload_id="wl-1"} 2"#));
        assert!(out.contains(r#"wasm_continuity_envelopes_persisted_total{workload_id="wl-2"} 1"#));
        assert!(out.contains("# TYPE wasm_continuity_envelope_bytes histogram"));
        assert!(out.contains(r#"wasm_continuity_envelope_bytes_bucket{le="+Inf"} 3"#));
        assert!(out.contains("wasm_continuity_envelope_bytes_sum 1612"));
        assert!(out.contains("wasm_continuity_envelope_bytes_count 3"));
        assert!(out
            .contains(r#"wasm_continuity_handoffs_rejected_total{reason="integrity_mismatch"} 1"#));
        assert!(out.contains(r#"wasm_continuity_handoffs_rejected_total{reason="other"} 2"#));
        assert!(out.contains("# TYPE process_uptime_seconds gauge"));
    }

    #[test]
    fn histogram_places_values_in_lowest_matching_bucket() {
        let mut h = Histogram::default();
        h.observe(200); // <= 256
        h.observe(256); // <= 256
        h.observe(300); // <= 512
        h.observe(20_000_000); // above top
        assert_eq!(h.bucket_counts[0], 2);
        assert_eq!(h.bucket_counts[1], 1);
        assert_eq!(h.above_top, 1);
        assert_eq!(h.count, 4);
        assert_eq!(h.sum, 200 + 256 + 300 + 20_000_000);
    }

    #[test]
    fn label_value_escapes_backslash_quote_newline() {
        assert_eq!(escape_label_value(r#"a\b"c\n"#), r#"a\\b\"c\\n"#);
        assert_eq!(escape_label_value("plain"), "plain");
        assert_eq!(escape_label_value("with\nnewline"), r"with\nnewline");
    }

    #[test]
    fn empty_metrics_still_render_all_type_lines() {
        let m = Metrics::new();
        let out = m.render();
        // Even before any activity the families should be discoverable.
        assert!(out.contains("# TYPE wasm_continuity_envelopes_persisted_total counter"));
        assert!(out.contains("# TYPE wasm_continuity_envelope_bytes histogram"));
        assert!(out.contains("# TYPE wasm_continuity_handoffs_rejected_total counter"));
        assert!(out.contains("# TYPE process_uptime_seconds gauge"));
        assert!(out.contains("wasm_continuity_envelope_bytes_count 0"));
        assert!(out
            .contains(r#"wasm_continuity_handoffs_rejected_total{reason="integrity_mismatch"} 0"#));
    }
}
