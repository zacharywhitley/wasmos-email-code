//! FC-0029 §59 authorization-metrics Prometheus reporter.
//!
//! [`render`] turns an [`AuthzMetricsSnapshot`] into a
//! Prometheus text-exposition string:
//!
//! ```text
//! # HELP fortunecookie_authorization_requests_created_total ...
//! # TYPE fortunecookie_authorization_requests_created_total counter
//! fortunecookie_authorization_requests_created_total 42
//! ```
//!
//! A deployment wires this into its HTTP `/metrics` handler:
//!
//! ```rust,ignore
//! let metrics: Arc<AuthzMetrics> = ...;
//! // in the /metrics handler:
//! let body = fc_authz_metrics_prometheus::render(&metrics.snapshot());
//! return http::Response::builder()
//!     .header("Content-Type", "text/plain; version=0.0.4")
//!     .body(body);
//! ```
//!
//! # Scope
//!
//! - **Counters only.** Every field on
//!   [`AuthzMetricsSnapshot`] is a monotonic count, so every
//!   emitted metric is `# TYPE counter`. The
//!   `authorization_wait_duration_seconds` histogram FC-0029
//!   §59 also mentions is not yet available on the snapshot
//!   (needs `created_at`/`terminal_at` stamping on the audit
//!   event first) — this crate will grow to render it once
//!   the substrate exposes it.
//! - **No labels.** The parent
//!   [`fc-authz-metrics`](fc_authz_metrics) crate deliberately
//!   avoids labels (`resolver_kind`, `cookie_id`, `interface`)
//!   because labels are a deployment-side aggregation concern
//!   the reporter owns. When a deployment needs labels it grows
//!   this crate; the substrate stays labels-free so it's still
//!   testable in isolation.
//! - **No external deps.** No `prometheus`, no `metrics`, no
//!   `axum` — one function, one `String`. A caller integrates
//!   this into whatever HTTP shell it already has.
//!
//! # Prometheus text-format compliance
//!
//! Follows the four-part-name convention
//! (`namespace_subsystem_name_unit`) — namespace
//! `fortunecookie`, subsystem `authorization`, monotonic
//! counters end in `_total`. Every metric carries `# HELP` and
//! `# TYPE counter` metadata lines per the text format spec
//! (Prometheus text format 0.0.4 — the same version the
//! Prometheus server has parsed since 2015).

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use core::fmt::Write;

use fc_authz_metrics::AuthzMetricsSnapshot;

/// The metric namespace prefix every counter this crate emits
/// shares. Exposed so downstream aggregators can filter or
/// re-label without hardcoding the literal.
pub const METRIC_NAMESPACE: &str = "fortunecookie_authorization";

/// Render `snapshot` into a Prometheus text-exposition string.
///
/// The output ends with a trailing newline so it can be
/// concatenated with other reporters' output without a
/// second-pass join. See the crate-level docs for a usage
/// sketch inside an HTTP `/metrics` handler.
#[must_use]
pub fn render(snapshot: &AuthzMetricsSnapshot) -> String {
    // The output is O(#counters) small; no need to preallocate
    // beyond a modest guess (each entry ≲ 200 bytes).
    let mut out = String::with_capacity(13 * 200);
    for entry in ENTRIES {
        write_counter(&mut out, entry, entry.value(snapshot));
    }
    write_wait_duration_histogram(&mut out, snapshot);
    out
}

/// A single counter entry — name suffix, help text, extractor.
struct Entry {
    /// Suffix appended to [`METRIC_NAMESPACE`]. Ends without
    /// `_total`; [`write_counter`] appends it.
    suffix: &'static str,
    /// One-line help text shown in the `# HELP` metadata.
    help: &'static str,
    /// Pulls the counter value out of the snapshot.
    extract: fn(&AuthzMetricsSnapshot) -> u64,
}

impl Entry {
    fn value(&self, snapshot: &AuthzMetricsSnapshot) -> u64 {
        (self.extract)(snapshot)
    }
}

const ENTRIES: &[Entry] = &[
    Entry {
        suffix: "requests_created",
        help: "Authorization requests created (fc_audit::EventKind::RequestCreated).",
        extract: |s| s.requests_created,
    },
    Entry {
        suffix: "evaluations_started",
        help: "Authorization evaluations started (fc_audit::EventKind::EvaluationStarted).",
        extract: |s| s.evaluations_started,
    },
    Entry {
        suffix: "reevaluations_started",
        help: "Authorization reevaluations started \
               (fc_audit::EventKind::ReevaluationStarted).",
        extract: |s| s.reevaluations_started,
    },
    Entry {
        suffix: "requirements_satisfied",
        help: "Requirements satisfied by resolver responses \
               (fc_audit::EventKind::RequirementSatisfied).",
        extract: |s| s.requirements_satisfied,
    },
    Entry {
        suffix: "requirements_added",
        help: "Requirements added during evaluation \
               (fc_audit::EventKind::RequirementAdded).",
        extract: |s| s.requirements_added,
    },
    Entry {
        suffix: "capabilities_issued",
        help: "Capabilities issued as terminal outcomes \
               (fc_audit::EventKind::CapabilityIssued).",
        extract: |s| s.capabilities_issued,
    },
    Entry {
        suffix: "requests_allowed",
        help: "Authorization requests reaching the Allowed terminal state \
               (fc_audit::EventKind::DecisionAllowed).",
        extract: |s| s.requests_allowed,
    },
    Entry {
        suffix: "requests_denied",
        help: "Authorization requests reaching the Denied terminal state \
               (fc_audit::EventKind::DecisionDenied).",
        extract: |s| s.requests_denied,
    },
    Entry {
        suffix: "requests_expired",
        help: "Authorization requests reaching the Expired terminal state \
               (fc_audit::EventKind::RequestExpired).",
        extract: |s| s.requests_expired,
    },
    Entry {
        suffix: "requests_cancelled",
        help: "Authorization requests reaching the Cancelled terminal state \
               (fc_audit::EventKind::RequestCancelled).",
        extract: |s| s.requests_cancelled,
    },
    Entry {
        suffix: "challenges_created",
        help: "Human-response challenges emitted \
               (fc_audit::EventKind::ChallengeCreated).",
        extract: |s| s.challenges_created,
    },
    Entry {
        suffix: "responses_received",
        help: "Human-response responses accepted \
               (fc_audit::EventKind::ResponseReceived).",
        extract: |s| s.responses_received,
    },
    Entry {
        suffix: "events_ignored",
        help: "Non-FC-0029-lifecycle events silently dropped by AuthzMetrics. \
               A non-zero value indicates events out-of-scope for this sink.",
        extract: |s| s.ignored,
    },
];

fn write_counter(out: &mut String, entry: &Entry, value: u64) {
    // `# HELP`. Help text is one line; no escaping needed for
    // the strings this crate ships.
    let _ = writeln!(
        out,
        "# HELP {ns}_{suffix}_total {help}",
        ns = METRIC_NAMESPACE,
        suffix = entry.suffix,
        help = entry.help,
    );
    let _ = writeln!(
        out,
        "# TYPE {ns}_{suffix}_total counter",
        ns = METRIC_NAMESPACE,
        suffix = entry.suffix,
    );
    let _ = writeln!(
        out,
        "{ns}_{suffix}_total {value}",
        ns = METRIC_NAMESPACE,
        suffix = entry.suffix,
        value = value,
    );
}

/// FC-0029 §59 `authorization_wait_duration_seconds` histogram —
/// render cumulative bucket lines, sum, and count. The
/// [`fc_authz_metrics::AuthzMetrics::observe_wait_duration_ms`]
/// method is what populates the observations; deployments that
/// have not wired it observe every bucket at 0 (still valid
/// Prometheus).
fn write_wait_duration_histogram(out: &mut String, snapshot: &AuthzMetricsSnapshot) {
    use fc_authz_metrics::WAIT_DURATION_BUCKET_SECONDS;

    let metric = format!("{METRIC_NAMESPACE}_wait_duration_seconds");
    let _ = writeln!(
        out,
        "# HELP {metric} Elapsed seconds between RequestCreated and \
         the request's terminal event. Buckets follow FC-0029 §59; \
         populate via AuthzMetrics::observe_wait_duration_ms."
    );
    let _ = writeln!(out, "# TYPE {metric} histogram");
    // Cumulative bucket lines. Prometheus convention: bucket
    // values are strictly non-decreasing; the +Inf bucket equals
    // the total observation count.
    for (i, &bound) in WAIT_DURATION_BUCKET_SECONDS.iter().enumerate() {
        let _ = writeln!(
            out,
            "{metric}_bucket{{le=\"{bound}\"}} {value}",
            value = snapshot.wait_duration_buckets[i],
        );
    }
    let _ = writeln!(
        out,
        "{metric}_bucket{{le=\"+Inf\"}} {count}",
        count = snapshot.wait_duration_count,
    );
    // Sum — Prometheus expects seconds; the snapshot carries
    // milliseconds. Render with three decimal places so
    // millisecond precision survives the conversion.
    let sum_seconds = snapshot.wait_duration_sum_ms as f64 / 1000.0;
    let _ = writeln!(out, "{metric}_sum {sum_seconds:.3}");
    let _ = writeln!(out, "{metric}_count {}", snapshot.wait_duration_count);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nonzero_snapshot() -> AuthzMetricsSnapshot {
        AuthzMetricsSnapshot {
            requests_created: 42,
            evaluations_started: 40,
            reevaluations_started: 3,
            requirements_satisfied: 65,
            requirements_added: 10,
            capabilities_issued: 30,
            requests_allowed: 30,
            requests_denied: 8,
            requests_expired: 1,
            requests_cancelled: 1,
            challenges_created: 15,
            responses_received: 15,
            ignored: 0,
            ..AuthzMetricsSnapshot::default()
        }
    }

    #[test]
    fn render_emits_every_counter_exactly_once() {
        let out = render(&nonzero_snapshot());
        for suffix in ENTRIES.iter().map(|e| e.suffix) {
            let metric = format!("{METRIC_NAMESPACE}_{suffix}_total");
            // # HELP + # TYPE + one value line — three occurrences.
            let count = out.match_indices(metric.as_str()).count();
            assert_eq!(
                count, 3,
                "metric {metric} must appear exactly 3 times (HELP + TYPE + value), \
                 found {count} times"
            );
        }
    }

    #[test]
    fn render_carries_the_counter_values() {
        let out = render(&nonzero_snapshot());
        assert!(
            out.contains("fortunecookie_authorization_requests_created_total 42"),
            "value line must carry the u64 verbatim: {out}"
        );
        assert!(
            out.contains("fortunecookie_authorization_requests_allowed_total 30"),
            "value line must carry the u64 verbatim: {out}"
        );
        assert!(
            out.contains("fortunecookie_authorization_events_ignored_total 0"),
            "even zero counters render (Prometheus best practice): {out}"
        );
    }

    #[test]
    fn render_ends_with_newline() {
        let out = render(&AuthzMetricsSnapshot::default());
        assert!(
            out.ends_with('\n'),
            "output must end with newline so concatenation with other reporters \
             stays well-formed"
        );
    }

    #[test]
    fn every_metric_carries_help_and_type_metadata() {
        let out = render(&AuthzMetricsSnapshot::default());
        for entry in ENTRIES {
            let type_line = format!(
                "# TYPE {ns}_{suffix}_total counter",
                ns = METRIC_NAMESPACE,
                suffix = entry.suffix,
            );
            assert!(
                out.contains(&type_line),
                "TYPE line missing for {:?}: {out}",
                entry.suffix
            );
            let help_prefix = format!(
                "# HELP {ns}_{suffix}_total ",
                ns = METRIC_NAMESPACE,
                suffix = entry.suffix,
            );
            assert!(
                out.contains(&help_prefix),
                "HELP line missing for {:?}: {out}",
                entry.suffix
            );
        }
    }

    #[test]
    fn default_snapshot_renders_all_zeros() {
        let out = render(&AuthzMetricsSnapshot::default());
        // Every counter should end with " 0" on its value line.
        for entry in ENTRIES {
            let expected = format!(
                "{ns}_{suffix}_total 0",
                ns = METRIC_NAMESPACE,
                suffix = entry.suffix,
            );
            assert!(
                out.contains(&expected),
                "zero value line missing for {:?}: {out}",
                entry.suffix
            );
        }
    }

    #[test]
    fn metric_names_follow_prometheus_naming_convention() {
        // "namespace_subsystem_name_unit" — namespace
        // `fortunecookie`, subsystem `authorization`, name is
        // per-counter, unit `total` (Prometheus convention for
        // monotonic counters).
        for entry in ENTRIES {
            assert!(
                !entry.suffix.contains("__"),
                "double underscore in {:?} — likely a naming mistake",
                entry.suffix
            );
            assert!(
                entry
                    .suffix
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_'),
                "metric suffix {:?} must be [a-z_]+",
                entry.suffix
            );
        }
    }

    // ── Wait-duration histogram ──────────────────────────────

    fn histogram_snapshot() -> AuthzMetricsSnapshot {
        // Buckets = [0.1, 1.0, 10.0, 60.0, 300.0, 1_800.0, 7_200.0, 86_400.0]
        // Model 3 observations at 50ms / 500ms / 30_000ms, matching the
        // fc-authz-metrics test:
        //   50ms → 8 buckets
        //   500ms → 7 buckets (skip 0.1)
        //   30_000ms → 5 buckets (skip 0.1, 1.0, 10.0)
        // Cumulative bucket counts: 1, 2, 2, 3, 3, 3, 3, 3.
        AuthzMetricsSnapshot {
            wait_duration_buckets: [1, 2, 2, 3, 3, 3, 3, 3],
            wait_duration_sum_ms: 30_550,
            wait_duration_count: 3,
            ..AuthzMetricsSnapshot::default()
        }
    }

    #[test]
    fn histogram_emits_help_and_type_lines() {
        let out = render(&histogram_snapshot());
        assert!(
            out.contains("# HELP fortunecookie_authorization_wait_duration_seconds "),
            "HELP line for the histogram missing: {out}"
        );
        assert!(
            out.contains("# TYPE fortunecookie_authorization_wait_duration_seconds histogram"),
            "TYPE line for the histogram missing: {out}"
        );
    }

    #[test]
    fn histogram_emits_bucket_lines_including_plus_inf() {
        let out = render(&histogram_snapshot());
        assert!(out
            .contains("fortunecookie_authorization_wait_duration_seconds_bucket{le=\"0.1\"} 1"));
        assert!(out
            .contains("fortunecookie_authorization_wait_duration_seconds_bucket{le=\"1\"} 2"));
        assert!(out.contains(
            "fortunecookie_authorization_wait_duration_seconds_bucket{le=\"86400\"} 3"
        ));
        assert!(out.contains(
            "fortunecookie_authorization_wait_duration_seconds_bucket{le=\"+Inf\"} 3"
        ));
    }

    #[test]
    fn histogram_sum_converts_ms_to_seconds() {
        let out = render(&histogram_snapshot());
        // 30_550ms → 30.550s.
        assert!(
            out.contains("fortunecookie_authorization_wait_duration_seconds_sum 30.550"),
            "sum line missing or wrong: {out}"
        );
        assert!(out.contains("fortunecookie_authorization_wait_duration_seconds_count 3"));
    }

    #[test]
    fn empty_histogram_still_renders_valid_prometheus() {
        let out = render(&AuthzMetricsSnapshot::default());
        // Every bucket + sum + count line must be present with 0.
        assert!(out.contains(
            "fortunecookie_authorization_wait_duration_seconds_bucket{le=\"0.1\"} 0"
        ));
        assert!(out.contains(
            "fortunecookie_authorization_wait_duration_seconds_bucket{le=\"+Inf\"} 0"
        ));
        assert!(out.contains("fortunecookie_authorization_wait_duration_seconds_sum 0.000"));
        assert!(out.contains("fortunecookie_authorization_wait_duration_seconds_count 0"));
    }
}
