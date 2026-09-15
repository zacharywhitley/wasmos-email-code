//! [`SecureLogSink`] — adapter that plugs any
//! [`secure_log::SecureLog`] implementation into `fc-audit`'s
//! [`fc_audit::AuditSink`] trait.
//!
//! Every emitted [`fc_audit::AuditEvent`] becomes one entry in a
//! secure-log stream: the event's canonical CBOR bytes ride in the
//! entry `payload`, the hash chain and Merkle segments give
//! tamper-evidence, and closing a segment plus signing its checkpoint
//! (see secure-log's own docs) produces the non-repudiation
//! guarantees that plain file sinks cannot.
//!
//! This crate does not itself perform checkpoint signing — that is
//! secure-log's Phase 3 machinery, driven from the caller. What this
//! crate does is:
//!
//! 1. Encode every event as canonical CBOR (via
//!    [`fc_audit::encode_event`] with [`fc_audit::SinkFormat::Cbor`]).
//! 2. Derive a stable string mapping from
//!    [`fc_audit::EventKind`] to secure-log's `event_type` and
//!    `severity` fields.
//! 3. Append the entry via [`secure_log::SecureLog::append`].
//! 4. Track drop counts and last-error strings so operators can see
//!    failures without emit() propagating them.
//!
//! ## Normative reference
//!
//! FC-0010 §Audit describes the audit event surface. FC-0012
//! [observability] documents the runtime-config side of picking a
//! sink. This adapter is the seam between them and a
//! secure-log-backed durable trail.

#![deny(missing_docs)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fc_audit::{encode_event, AuditEvent, AuditSink, EventKind, SinkFormat};
use secure_log::{SecureLog, Severity};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors surfaced during sink construction. Errors on the emit path
/// are recorded on the sink's [`AuditSink::last_error`] state, not
/// returned — the trait contract mandates infallible emission.
#[derive(Debug, Error)]
pub enum SecureLogSinkError {
    /// The configured stream_id was empty. secure-log requires a
    /// non-empty stream identifier per append.
    #[error("stream_id must not be empty")]
    EmptyStreamId,

    /// The configured producer identifier was empty.
    #[error("producer must not be empty")]
    EmptyProducer,
}

// ---------------------------------------------------------------------------
// SecureLogSink
// ---------------------------------------------------------------------------

/// AuditSink backed by any [`secure_log::SecureLog`] implementation.
///
/// The sink owns a shared handle to the log — multiple sinks may be
/// constructed against the same log to segregate different audit
/// streams within one runtime.
pub struct SecureLogSink {
    log: Arc<Mutex<Box<dyn SecureLog>>>,
    stream_id: String,
    producer: String,
    dropped: AtomicU64,
    last_error: Mutex<Option<String>>,
}

impl std::fmt::Debug for SecureLogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecureLogSink")
            .field("stream_id", &self.stream_id)
            .field("producer", &self.producer)
            .field("dropped", &self.dropped.load(Ordering::Relaxed))
            .finish()
    }
}

impl SecureLogSink {
    /// Wrap the given [`SecureLog`] as an [`AuditSink`].
    ///
    /// The `stream_id` segregates FortuneCookie audit streams within
    /// the log (typically one per audience or per issuer). `producer`
    /// identifies this runtime instance — a short stable string such
    /// as the runtime's build id or hostname.
    ///
    /// # Errors
    ///
    /// Returns [`SecureLogSinkError::EmptyStreamId`] or
    /// [`SecureLogSinkError::EmptyProducer`] if either identifier is
    /// empty; secure-log requires non-empty values.
    pub fn new(
        log: Box<dyn SecureLog>,
        stream_id: impl Into<String>,
        producer: impl Into<String>,
    ) -> Result<Self, SecureLogSinkError> {
        Self::from_shared(Arc::new(Mutex::new(log)), stream_id, producer)
    }

    /// Wrap an already-shared log handle. Use this to build multiple
    /// sinks (one per audience) against a single log.
    pub fn from_shared(
        log: Arc<Mutex<Box<dyn SecureLog>>>,
        stream_id: impl Into<String>,
        producer: impl Into<String>,
    ) -> Result<Self, SecureLogSinkError> {
        let stream_id = stream_id.into();
        let producer = producer.into();
        if stream_id.is_empty() {
            return Err(SecureLogSinkError::EmptyStreamId);
        }
        if producer.is_empty() {
            return Err(SecureLogSinkError::EmptyProducer);
        }
        Ok(Self {
            log,
            stream_id,
            producer,
            dropped: AtomicU64::new(0),
            last_error: Mutex::new(None),
        })
    }

    /// The stream this sink writes to.
    pub fn stream_id(&self) -> &str {
        &self.stream_id
    }

    /// The producer identifier this sink stamps on every entry.
    pub fn producer(&self) -> &str {
        &self.producer
    }

    /// Access the shared log handle. Useful for callers that want to
    /// close segments or sign checkpoints on the same log this sink
    /// writes to.
    pub fn log(&self) -> Arc<Mutex<Box<dyn SecureLog>>> {
        Arc::clone(&self.log)
    }

    fn record_error(&self, err: impl std::fmt::Display) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = Some(err.to_string());
        }
    }
}

impl AuditSink for SecureLogSink {
    fn emit(&self, event: &AuditEvent) {
        let payload = match encode_event(event, SinkFormat::Cbor) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.record_error(err);
                return;
            }
        };

        let event_type = event_kind_wire(&event.kind);
        let severity = severity_for_kind(&event.kind);

        let guard = match self.log.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        if let Err(err) = guard.append(
            &self.stream_id,
            event_type,
            severity,
            &self.producer,
            &payload,
        ) {
            self.record_error(err);
        }
    }

    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    fn reset_diagnostics(&self) {
        self.dropped.store(0, Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = None;
        }
    }
}

// ---------------------------------------------------------------------------
// EventKind → wire mapping
// ---------------------------------------------------------------------------

/// The stable string representation of an [`EventKind`] used on the
/// secure-log entry's `event_type` field. Matches fc-audit's
/// kebab-case serde representation so a downstream analysis pipeline
/// can join CBOR-decoded payloads to raw entry rows unambiguously.
///
/// This function is `pub` so callers writing their own queries can
/// rely on the same mapping.
pub fn event_kind_wire(kind: &EventKind) -> &'static str {
    match kind {
        EventKind::Materialised => "materialised",
        EventKind::Denied => "denied",
        EventKind::Rejected => "rejected",
        EventKind::Revoked => "revoked",
        EventKind::Expired => "expired",
        EventKind::AuthorizerConflict => "authorizer-conflict",
        EventKind::RevocationStale => "revocation-stale",
        // FC-0029 §58 request-lifecycle events.
        EventKind::RequestCreated => "request-created",
        EventKind::RequirementSatisfied => "requirement-satisfied",
        EventKind::DecisionAllowed => "decision-allowed",
        EventKind::DecisionDenied => "decision-denied",
        EventKind::EvaluationStarted => "evaluation-started",
        EventKind::ReevaluationStarted => "reevaluation-started",
        EventKind::CapabilityIssued => "capability-issued",
        EventKind::RequestExpired => "request-expired",
        EventKind::RequestCancelled => "request-cancelled",
        EventKind::RequirementAdded => "requirement-added",
        EventKind::ChallengeCreated => "challenge-created",
        EventKind::ResponseReceived => "response-received",
    }
}

/// The severity label secure-log stamps on each entry. Denials and
/// rejections carry `warning`; runtime-configuration failures
/// (`authorizer-conflict`, `revocation-stale`) carry `error`; the
/// rest carry `info`.
///
/// FC-0029 §58 authz-request events map onto the same three
/// severities: `decision-denied` is a warning (parallels
/// capability-level `denied`); the remaining three are informational
/// state transitions.
///
/// This mapping keeps log filters aligned with operational
/// expectations (a warning on every deny is chatty; a warning on
/// every allow is not useful).
pub fn severity_for_kind(kind: &EventKind) -> Severity {
    match kind {
        EventKind::Materialised
        | EventKind::RequestCreated
        | EventKind::RequirementSatisfied
        | EventKind::DecisionAllowed
        | EventKind::EvaluationStarted
        | EventKind::ReevaluationStarted
        | EventKind::CapabilityIssued
        | EventKind::RequirementAdded
        | EventKind::ChallengeCreated
        | EventKind::ResponseReceived => Severity::Info,
        EventKind::Denied
        | EventKind::Rejected
        | EventKind::Revoked
        | EventKind::Expired
        | EventKind::DecisionDenied
        | EventKind::RequestExpired
        | EventKind::RequestCancelled => Severity::Warning,
        EventKind::AuthorizerConflict | EventKind::RevocationStale => Severity::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_kind_wire_covers_every_variant() {
        for k in [
            EventKind::Materialised,
            EventKind::Denied,
            EventKind::Rejected,
            EventKind::Revoked,
            EventKind::Expired,
            EventKind::AuthorizerConflict,
            EventKind::RevocationStale,
            EventKind::RequestCreated,
            EventKind::RequirementSatisfied,
            EventKind::DecisionAllowed,
            EventKind::DecisionDenied,
            EventKind::EvaluationStarted,
            EventKind::ReevaluationStarted,
            EventKind::CapabilityIssued,
            EventKind::RequestExpired,
            EventKind::RequestCancelled,
            EventKind::RequirementAdded,
            EventKind::ChallengeCreated,
            EventKind::ResponseReceived,
        ] {
            let s = event_kind_wire(&k);
            assert!(!s.is_empty());
            assert!(s.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
        }
    }

    #[test]
    fn severity_mapping_puts_config_errors_at_error() {
        assert_eq!(severity_for_kind(&EventKind::Materialised), Severity::Info);
        assert_eq!(severity_for_kind(&EventKind::Denied), Severity::Warning);
        assert_eq!(severity_for_kind(&EventKind::Rejected), Severity::Warning);
        assert_eq!(severity_for_kind(&EventKind::Revoked), Severity::Warning);
        assert_eq!(severity_for_kind(&EventKind::Expired), Severity::Warning);
        assert_eq!(
            severity_for_kind(&EventKind::AuthorizerConflict),
            Severity::Error
        );
        assert_eq!(
            severity_for_kind(&EventKind::RevocationStale),
            Severity::Error
        );
        // FC-0029 §58 lifecycle events: three infos + one warning.
        assert_eq!(
            severity_for_kind(&EventKind::RequestCreated),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::RequirementSatisfied),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::DecisionAllowed),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::DecisionDenied),
            Severity::Warning
        );
        // FC-0029 §58 additional lifecycle events: three infos + two warnings.
        assert_eq!(
            severity_for_kind(&EventKind::EvaluationStarted),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::ReevaluationStarted),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::CapabilityIssued),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::RequestExpired),
            Severity::Warning
        );
        assert_eq!(
            severity_for_kind(&EventKind::RequestCancelled),
            Severity::Warning
        );
        assert_eq!(
            severity_for_kind(&EventKind::RequirementAdded),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::ChallengeCreated),
            Severity::Info
        );
        assert_eq!(
            severity_for_kind(&EventKind::ResponseReceived),
            Severity::Info
        );
    }
}
