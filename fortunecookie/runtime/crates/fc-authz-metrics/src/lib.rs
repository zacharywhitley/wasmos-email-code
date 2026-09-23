//! FC-0029 §59 authorization-metrics substrate.
//!
//! [`AuthzMetrics`] is an [`AuditSink`] implementation that
//! counts every FC-0029 lifecycle event class into an atomic
//! counter. A deployment wires it in via
//! [`AuthorizationRequestManager::with_audit_sink`] alongside any
//! other audit sinks it already uses; the sink chain is the
//! natural cross-cut for both durable audit and lightweight
//! metrics without a bespoke event-tap on the manager.
//!
//! # What this crate provides
//!
//! - [`AuthzMetrics`] — atomic counters per event class.
//! - [`AuthzMetricsSnapshot`] — a plain-old-data snapshot the
//!   caller passes to a reporter (Prometheus, OpenTelemetry,
//!   statsd, a debug page, …).
//! - `AuthzMetrics::snapshot()` — cheap read-side operation.
//!
//! # What this crate deliberately does NOT do
//!
//! - No Prometheus / OpenTelemetry / statsd / structured-log
//!   dependency. A bridge crate (`fc-authz-metrics-prometheus`,
//!   `fc-authz-metrics-otel`, …) formats a snapshot into the
//!   downstream wire form when a real deployment adds one.
//!   That keeps this crate dependency-free and testable in
//!   isolation.
//! - No labels beyond the counter dimension. Adding labels
//!   (`resolver_kind`, `cookie_id`, `interface`) is a
//!   deployment-side aggregation concern the reporter crate
//!   owns.
//! - No histograms. The FC-0029 impl plan §59 mentions
//!   `authorization_wait_duration_seconds`; that lives in a
//!   follow-on once the manager stamps `created_at` /
//!   `terminal_at` on the audit event.
//!
//! # Which events increment which counter
//!
//! | [`fc_audit::EventKind`]            | counter                       |
//! |------------------------------------|-------------------------------|
//! | `RequestCreated`                   | `requests_created`            |
//! | `EvaluationStarted`                | `evaluations_started`         |
//! | `ReevaluationStarted`              | `reevaluations_started`       |
//! | `RequirementSatisfied`             | `requirements_satisfied`      |
//! | `RequirementAdded`                 | `requirements_added`          |
//! | `CapabilityIssued`                 | `capabilities_issued`         |
//! | `DecisionAllowed`                  | `requests_allowed`            |
//! | `DecisionDenied`                   | `requests_denied`             |
//! | `RequestExpired`                   | `requests_expired`            |
//! | `RequestCancelled`                 | `requests_cancelled`          |
//! | `ChallengeCreated`                 | `challenges_created`          |
//! | `ResponseReceived`                 | `responses_received`          |
//! | (other FC-0010 broker events)      | ignored                       |
//!
//! The "other broker events" — `Materialised`, `Denied`,
//! `Rejected`, `Revoked`, `Expired`, `AuthorizerConflict`,
//! `RevocationStale` — are FC-0010 concerns, not FC-0029, and
//! belong to the broker-side metrics surface. Silently
//! ignoring them here keeps this crate scoped to
//! authorization-request lifecycle.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};

use fc_audit::{AuditEvent, AuditSink, EventKind, InterfaceId};

/// Atomic counters for every FC-0029 §58 lifecycle event.
///
/// Cheap to construct, cheap to share behind `Arc`.
/// `Send + Sync` by construction.
#[derive(Debug, Default)]
pub struct AuthzMetrics {
    requests_created: AtomicU64,
    evaluations_started: AtomicU64,
    reevaluations_started: AtomicU64,
    requirements_satisfied: AtomicU64,
    requirements_added: AtomicU64,
    capabilities_issued: AtomicU64,
    requests_allowed: AtomicU64,
    requests_denied: AtomicU64,
    requests_expired: AtomicU64,
    requests_cancelled: AtomicU64,
    challenges_created: AtomicU64,
    responses_received: AtomicU64,
    /// Count of events observed by the sink whose kind does
    /// not participate in FC-0029 lifecycle (e.g. broker-side
    /// `Materialised`, `Denied`, `Revoked`, …). Useful for a
    /// deployment to spot a misconfigured sink chain — a
    /// non-zero `ignored` count means the metrics sink is
    /// receiving events it did not sign up for.
    ignored: AtomicU64,
}

impl AuthzMetrics {
    /// Construct an empty metrics counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the current counter values as a plain value snapshot.
    /// The read is atomic per counter but not globally atomic —
    /// a snapshot taken during traffic may reflect
    /// last-write-wins across counters. That is the correct
    /// trade-off for a hot-path counter; downstream reporters
    /// tolerate slight inconsistency in exchange for lock-free
    /// increment.
    pub fn snapshot(&self) -> AuthzMetricsSnapshot {
        AuthzMetricsSnapshot {
            requests_created: self.requests_created.load(Ordering::Relaxed),
            evaluations_started: self.evaluations_started.load(Ordering::Relaxed),
            reevaluations_started: self.reevaluations_started.load(Ordering::Relaxed),
            requirements_satisfied: self.requirements_satisfied.load(Ordering::Relaxed),
            requirements_added: self.requirements_added.load(Ordering::Relaxed),
            capabilities_issued: self.capabilities_issued.load(Ordering::Relaxed),
            requests_allowed: self.requests_allowed.load(Ordering::Relaxed),
            requests_denied: self.requests_denied.load(Ordering::Relaxed),
            requests_expired: self.requests_expired.load(Ordering::Relaxed),
            requests_cancelled: self.requests_cancelled.load(Ordering::Relaxed),
            challenges_created: self.challenges_created.load(Ordering::Relaxed),
            responses_received: self.responses_received.load(Ordering::Relaxed),
            ignored: self.ignored.load(Ordering::Relaxed),
        }
    }
}

impl AuditSink for AuthzMetrics {
    fn emit(&self, event: &AuditEvent) {
        let counter = match event.kind {
            EventKind::RequestCreated => &self.requests_created,
            EventKind::EvaluationStarted => &self.evaluations_started,
            EventKind::ReevaluationStarted => &self.reevaluations_started,
            EventKind::RequirementSatisfied => &self.requirements_satisfied,
            EventKind::RequirementAdded => &self.requirements_added,
            EventKind::CapabilityIssued => &self.capabilities_issued,
            EventKind::DecisionAllowed => &self.requests_allowed,
            EventKind::DecisionDenied => &self.requests_denied,
            EventKind::RequestExpired => &self.requests_expired,
            EventKind::RequestCancelled => &self.requests_cancelled,
            EventKind::ChallengeCreated => &self.challenges_created,
            EventKind::ResponseReceived => &self.responses_received,
            // FC-0010 broker events + anything else: ignored,
            // tracked separately so a mis-wired sink chain is
            // observable.
            _ => &self.ignored,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// Value-snapshot of an [`AuthzMetrics`] read at one point in
/// time. Passed to a reporter (Prometheus text encoder, OTel
/// exporter, statsd client, …) that formats it into the
/// deployment's wire form.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthzMetricsSnapshot {
    /// Number of `RequestCreated` events observed.
    pub requests_created: u64,
    /// Number of `EvaluationStarted` events observed.
    pub evaluations_started: u64,
    /// Number of `ReevaluationStarted` events observed.
    pub reevaluations_started: u64,
    /// Number of `RequirementSatisfied` events observed.
    pub requirements_satisfied: u64,
    /// Number of `RequirementAdded` events observed.
    pub requirements_added: u64,
    /// Number of `CapabilityIssued` events observed.
    pub capabilities_issued: u64,
    /// Number of `DecisionAllowed` events observed.
    pub requests_allowed: u64,
    /// Number of `DecisionDenied` events observed.
    pub requests_denied: u64,
    /// Number of `RequestExpired` events observed.
    pub requests_expired: u64,
    /// Number of `RequestCancelled` events observed.
    pub requests_cancelled: u64,
    /// Number of `ChallengeCreated` events observed.
    pub challenges_created: u64,
    /// Number of `ResponseReceived` events observed.
    pub responses_received: u64,
    /// Number of non-FC-0029-lifecycle events silently
    /// dropped. Non-zero means the sink is receiving events
    /// out-of-scope.
    pub ignored: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_audit::AuditEvent;

    fn event(kind: EventKind) -> AuditEvent {
        AuditEvent {
            kind,
            at: 100,
            cookie_id: [0u8; 32],
            instance: String::new(),
            interface: InterfaceId::new("test", "counter", "sink", "0.1.0"),
            grant: None,
            details: String::new(),
        }
    }

    #[test]
    fn fresh_counters_are_zero() {
        let m = AuthzMetrics::new();
        let s = m.snapshot();
        assert_eq!(s, AuthzMetricsSnapshot::default());
    }

    #[test]
    fn each_fc0029_event_bumps_its_own_counter() {
        let m = AuthzMetrics::new();
        m.emit(&event(EventKind::RequestCreated));
        m.emit(&event(EventKind::EvaluationStarted));
        m.emit(&event(EventKind::ReevaluationStarted));
        m.emit(&event(EventKind::RequirementSatisfied));
        m.emit(&event(EventKind::RequirementAdded));
        m.emit(&event(EventKind::CapabilityIssued));
        m.emit(&event(EventKind::DecisionAllowed));
        m.emit(&event(EventKind::DecisionDenied));
        m.emit(&event(EventKind::RequestExpired));
        m.emit(&event(EventKind::RequestCancelled));
        m.emit(&event(EventKind::ChallengeCreated));
        m.emit(&event(EventKind::ResponseReceived));
        let s = m.snapshot();
        assert_eq!(s.requests_created, 1);
        assert_eq!(s.evaluations_started, 1);
        assert_eq!(s.reevaluations_started, 1);
        assert_eq!(s.requirements_satisfied, 1);
        assert_eq!(s.requirements_added, 1);
        assert_eq!(s.capabilities_issued, 1);
        assert_eq!(s.requests_allowed, 1);
        assert_eq!(s.requests_denied, 1);
        assert_eq!(s.requests_expired, 1);
        assert_eq!(s.requests_cancelled, 1);
        assert_eq!(s.challenges_created, 1);
        assert_eq!(s.responses_received, 1);
        assert_eq!(s.ignored, 0);
    }

    #[test]
    fn broker_side_events_land_in_ignored() {
        // The FC-0010 broker-side events aren't FC-0029
        // lifecycle — they belong to the broker's own metrics
        // surface. This sink counts them as ignored so a
        // deployment can spot a mis-wired chain.
        let m = AuthzMetrics::new();
        m.emit(&event(EventKind::Materialised));
        m.emit(&event(EventKind::Denied));
        m.emit(&event(EventKind::Rejected));
        m.emit(&event(EventKind::Revoked));
        m.emit(&event(EventKind::Expired));
        m.emit(&event(EventKind::AuthorizerConflict));
        m.emit(&event(EventKind::RevocationStale));
        let s = m.snapshot();
        assert_eq!(s.ignored, 7);
        // No FC-0029 counter moved.
        assert_eq!(s.requests_created, 0);
        assert_eq!(s.requests_allowed, 0);
    }

    #[test]
    fn repeated_emits_accumulate_atomically() {
        // Bump the same counter many times from a single
        // thread — the atomic counter must accumulate cleanly.
        let m = AuthzMetrics::new();
        for _ in 0..1000 {
            m.emit(&event(EventKind::RequestCreated));
        }
        assert_eq!(m.snapshot().requests_created, 1000);
    }

    #[test]
    fn concurrent_emits_do_not_lose_counts() {
        // Two threads each bump 1000 → total 2000. Uses only
        // std threads so the crate stays dep-free.
        use std::sync::Arc;
        use std::thread;
        let m = Arc::new(AuthzMetrics::new());
        let mut handles = Vec::new();
        for _ in 0..2 {
            let m = m.clone();
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    m.emit(&event(EventKind::DecisionAllowed));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(m.snapshot().requests_allowed, 2000);
    }

    #[test]
    fn snapshot_is_a_pure_read_and_does_not_reset() {
        let m = AuthzMetrics::new();
        m.emit(&event(EventKind::RequestCreated));
        let a = m.snapshot();
        let b = m.snapshot();
        assert_eq!(a, b);
        assert_eq!(a.requests_created, 1);
    }

    #[test]
    fn auth_sink_defaults_are_reasonable_for_a_counter_sink() {
        // A counter sink doesn't need to override the audit-
        // sink diagnostics defaults — verify none of them
        // reports drops or errors.
        let m = AuthzMetrics::new();
        assert_eq!(m.dropped(), 0);
        assert!(m.last_error().is_none());
    }
}
