//! Native audit-emission surface for WasmOS — ADR-0016.
//!
//! This crate ships the [`AuditSink`] trait and its event types.
//! In-process consumers (Chronos, capability-authority, …) emit
//! audit events against `Arc<dyn AuditSink>` handles their bootstrap
//! wiring hands them; wasm-guest consumers eventually reach the
//! same shape via the `wasmos:audit@0.1.0/audit.append` WIT surface
//! (see `wit/deps/wasmos-audit/audit.wit`).
//!
//! # Scope
//!
//! - [`AuditSink`] — the trait every consumer emits against.
//! - [`AuditEvent`] / [`Outcome`] / [`Field`] / [`AuditId`] — the
//!   Rust mirror of the WIT `wasmos:audit/types` shapes. Field
//!   conventions and outcome semantics are pinned by ADR-0016;
//!   consult the ADR before adding a field or overloading an
//!   outcome (both are v0.2 changes).
//! - [`NullAuditSink`] — a no-op sink for tests and for the
//!   permissive-mode boot path before a real sink is installed.
//!
//! # Provider composition
//!
//! - [`SecureLogSink`] is the ADR-0016 provider: it canonicalizes
//!   the envelope to CBOR ([`canonical::encode_payload`]) and
//!   composes a [`secure_log_sink::SecureLogBackend::append`] call
//!   with the derived tag / stream / severity fields. Runtime-
//!   injected `invocation-id` / `capability-id` are read from an
//!   ambient [`context::AuditContext`] (thread-local; see that
//!   module for the tradeoff and the multi-threaded-tokio gap
//!   Phase 3 closes).
//! - The concrete secure-log adapter (native `SQLite` backend →
//!   `SecureLogBackend`) lives in a downstream composition crate,
//!   not here — this crate stays lean so trait-only consumers
//!   don't pull the full secure-log dep tree. [`InMemoryBackend`]
//!   ships here for tests only.
//!
//! # Not in this crate (yet)
//!
//! - The wasm-component `provider` world declared in
//!   `wit/deps/wasmos-audit/audit.wit`. `SecureLogSink` covers the
//!   native in-process path (Chronos, capability-authority); a
//!   `wit-bindgen`-generated component that satisfies the wasm
//!   surface is a follow-up. Consumers on the native path use
//!   [`SecureLogSink`] directly today.
//! - The runtime tenant/stream binding — how a bootstrap picks
//!   which `AuditSink` a consumer gets. Owned by `wasmos-runtime`.
//! - Consumer integrations. Chronos and capability-authority ship
//!   their own `Arc<dyn AuditSink>` fields separately.
//!
//! # Fail-closed posture
//!
//! Per ADR-0016, a real [`AuditSink::record`] implementation MUST
//! either seal the event to the underlying secure-log or fail the
//! calling flow. This crate's trait signature returns [`AuditId`]
//! unconditionally — implementations that cannot commit MUST panic,
//! trap, or otherwise halt propagation up the call stack.
//! [`NullAuditSink`] fabricates an all-zero [`AuditId`] and is
//! **not** a substitute for a real backend in production.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]

pub mod canonical;
pub mod context;
pub mod secure_log_sink;

pub use canonical::{encode_payload, ENVELOPE_SCHEMA_VERSION, PAYLOAD_ENCODING_TAG};
pub use context::AuditContext;
pub use secure_log_sink::{
    AppendRequest, BackendError, InMemoryBackend, SecureLogBackend, SecureLogSink, Severity,
};

use serde::{Deserialize, Serialize};

/// Content-addressed identifier of a sealed audit record.
///
/// Mirrors the WIT `wasmos:audit/types.audit-id = list<u8>`. This
/// is the SHA-256 `entry-hash` the underlying `secure-log:log/log`
/// returns when the record is appended; consumers propagate the id
/// for downstream correlation but cannot resolve it back to a
/// record (reads live in the privileged control plane).
pub type AuditId = Vec<u8>;

/// Whether the recorded action completed, was attempted-and-failed,
/// or was rejected by policy. Kept intentionally small — the
/// distinction between "the system tried and something broke" and
/// "policy said no" is exactly what auditors filter on.
///
/// Mirrors the WIT `wasmos:audit/types.outcome` variant. Serializes
/// as its lowercase kebab-case name (`"success"` / `"failure"` /
/// `"denied"`) matching the CBOR encoding contract in ADR-0016.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Action completed as intended.
    Success,
    /// Action was attempted but did not complete (system error,
    /// precondition failed, external dependency broken, ...).
    Failure,
    /// Action was rejected by authorization / policy before or
    /// during execution. Distinct from [`Outcome::Failure`].
    Denied,
}

/// Application-specific structured context attached to an event.
///
/// Value is a `String` in v0.1 — encode complex values as JSON on
/// the emit side if needed. A typed value variant may arrive in
/// v0.2 once a real consumer needs it (mirrors the same v0.1
/// decision in [`wasmos:audit/types.field`] and in
/// `wasmos:log/logger`).
///
/// [`wasmos:audit/types.field`]: ../../../wit/deps/wasmos-audit/audit.wit
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    /// Field key. Convention: lowercase kebab-case, stable across
    /// emitters.
    pub key: String,
    /// Field value. String in v0.1.
    pub value: String,
}

impl Field {
    /// Convenience constructor.
    #[must_use]
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// A guest-supplied audit event.
///
/// Mirrors the WIT `wasmos:audit/types.event` record. Field
/// conventions (from ADR-0016, not enforced by the type):
///
/// - `kind` — dotted namespace identifying the event category, e.g.
///   `"wasmos.chronos.job.create"`, `"wasmos.capabilities.grant"`.
///   Consumers filter on this; keep it stable across emitter
///   versions.
/// - `action` — imperative verb phrase describing what was
///   attempted. Human-readable, not a filter key.
/// - `subject` — application-level principal (user id, service
///   account). Distinct from the runtime-injected `producer`
///   (component id + version) which the runtime stamps at seal
///   time and the guest cannot forge.
/// - `resource` — what the action was performed on. Application-
///   defined identifier (URI, key path, table name, …).
/// - `fields` — additional structured context; see [`Field`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Dotted namespace identifying the event category.
    pub kind: String,
    /// Imperative verb phrase describing the attempted action.
    pub action: String,
    /// Whether the action completed, failed, or was denied.
    pub outcome: Outcome,
    /// Application-level principal, if meaningful.
    pub subject: Option<String>,
    /// What the action was performed on, if meaningful.
    pub resource: Option<String>,
    /// Structured context.
    pub fields: Vec<Field>,
}

impl AuditEvent {
    /// Convenience constructor with defaults for the optional
    /// fields. Consumers can chain `.with_subject(...)`,
    /// `.with_resource(...)`, `.with_field(...)` to populate.
    #[must_use]
    pub fn new(
        kind: impl Into<String>,
        action: impl Into<String>,
        outcome: Outcome,
    ) -> Self {
        Self {
            kind: kind.into(),
            action: action.into(),
            outcome,
            subject: None,
            resource: None,
            fields: Vec::new(),
        }
    }

    /// Set the application-level subject.
    #[must_use]
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Set the resource identifier.
    #[must_use]
    pub fn with_resource(mut self, resource: impl Into<String>) -> Self {
        self.resource = Some(resource.into());
        self
    }

    /// Append one structured field.
    #[must_use]
    pub fn with_field(
        mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.fields.push(Field::new(key, value));
        self
    }
}

/// The trait in-process consumers emit against.
///
/// # Fail-closed contract
///
/// ADR-0016 pins evidentiary logging to a fail-closed posture: a
/// failed audit is a failed invocation. This trait's signature
/// returns [`AuditId`] unconditionally — implementations that
/// cannot commit MUST panic, trap, or otherwise halt propagation
/// up the call stack. Returning a fabricated id on backend failure
/// is a contract violation.
///
/// The one exception is [`NullAuditSink`], which is documented as a
/// no-op for tests and for the pre-provisioning boot path.
///
/// # Thread safety
///
/// `Send + Sync` so `Arc<dyn AuditSink>` handles can be shared
/// across the async firing driver, planner, and dispatcher without
/// per-call synchronization. Implementations typically wrap an
/// interior `Mutex` around the secure-log client.
pub trait AuditSink: Send + Sync + std::fmt::Debug {
    /// Seal one event to the audit substrate and return its
    /// content-addressed [`AuditId`].
    ///
    /// # Panics
    ///
    /// Implementations MAY panic if the backend cannot commit
    /// (store down, signer unavailable, chain corruption detected).
    /// Per ADR-0016 §Load-bearing invariants this is the load-
    /// bearing posture, not a defect.
    fn record(&self, event: AuditEvent) -> AuditId;
}

/// No-op [`AuditSink`] that fabricates an all-zero [`AuditId`] and
/// discards the event. Suitable for tests and for the permissive
/// boot path *before* the runtime installs a real sink.
///
/// Emits a `log::warn!` on first use per instance so a production
/// deployment that accidentally left this wired sees the drift in
/// its operator logs.
#[derive(Debug, Default)]
pub struct NullAuditSink {
    warned: std::sync::atomic::AtomicBool,
}

impl NullAuditSink {
    /// Create a fresh no-op sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl AuditSink for NullAuditSink {
    fn record(&self, event: AuditEvent) -> AuditId {
        if !self
            .warned
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            log::warn!(
                "wasmos-audit: NullAuditSink discarded an event ({}). \
                 This is only safe in tests or before the runtime installs \
                 a real audit backend; see ADR-0016.",
                event.kind,
            );
        }
        // 32 zero bytes — same width as the SHA-256 entry-hash a
        // real backend returns, so consumers propagating the id
        // downstream don't width-check surprise on null-sink
        // deployments.
        vec![0u8; 32]
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_builder_populates_optionals() {
        let e = AuditEvent::new("wasmos.chronos.job.create", "create-job", Outcome::Success)
            .with_subject("user:alice")
            .with_resource("job:acme/nightly-report")
            .with_field("job-id", "0193...")
            .with_field("namespace", "acme");
        assert_eq!(e.kind, "wasmos.chronos.job.create");
        assert_eq!(e.subject.as_deref(), Some("user:alice"));
        assert_eq!(e.resource.as_deref(), Some("job:acme/nightly-report"));
        assert_eq!(e.fields.len(), 2);
        assert_eq!(e.fields[0].key, "job-id");
    }

    #[test]
    fn outcome_serializes_kebab_case() {
        assert_eq!(serde_json::to_string(&Outcome::Success).unwrap(), r#""success""#);
        assert_eq!(serde_json::to_string(&Outcome::Failure).unwrap(), r#""failure""#);
        assert_eq!(serde_json::to_string(&Outcome::Denied).unwrap(), r#""denied""#);
    }

    #[test]
    fn null_sink_returns_zero_id_and_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<NullAuditSink>();
        assert_send_sync::<std::sync::Arc<dyn AuditSink>>();
        let sink = NullAuditSink::new();
        let id = sink.record(AuditEvent::new("test.kind", "test", Outcome::Success));
        assert_eq!(id, vec![0u8; 32]);
    }

    #[test]
    fn null_sink_records_twice_without_panicking() {
        let sink = NullAuditSink::new();
        // First call warns; second is silent. Both return the same
        // shape.
        let id1 = sink.record(AuditEvent::new("a", "a", Outcome::Success));
        let id2 = sink.record(AuditEvent::new("b", "b", Outcome::Failure));
        assert_eq!(id1, id2);
    }
}
