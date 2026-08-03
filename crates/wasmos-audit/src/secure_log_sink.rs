//! [`SecureLogSink`] — the real [`AuditSink`](crate::AuditSink)
//! implementation per ADR-0016.
//!
//! Composes:
//!
//! 1. Canonical CBOR encoding of the audit envelope
//!    ([`crate::canonical::encode_payload`]) — the "wasmos-owned"
//!    layer that closes ADR-0016's payload envelope shape at v1.
//! 2. A [`SecureLogBackend`] append call — the "secure-log-owned"
//!    layer that computes chain-hash / seqno / entry-hash.
//!
//! # Backend abstraction
//!
//! [`SecureLogBackend`] is a *subset* of `secure-log:log/log` —
//! only the `append` shape, plus the fields the caller of `append`
//! is expected to supply. This lets the sink be:
//!
//! - Unit-tested against [`InMemoryBackend`] without pulling the
//!   full `secure-log` crate tree.
//! - Wired to the real native `secure_log::SecureLog` trait in a
//!   downstream adapter crate (see the deferred-work note in
//!   [`crate`]'s docs). The adapter belongs in the runtime-side
//!   composition crate, not here — this crate stays lean so
//!   consumers that only want the trait pull a minimal dep tree.
//!
//! # Fail-closed contract
//!
//! Per [`AuditSink::record`](crate::AuditSink::record) and
//! ADR-0016 §Load-bearing invariants #4, any backend error MUST
//! halt the calling flow. [`SecureLogSink::record`] panics with a
//! diagnostic including the event `kind`. Silent fallback (return
//! a fabricated audit-id on error) would defeat the entire
//! evidentiary posture: a component whose backend is down would
//! continue as if the event were recorded.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    canonical::{encode_payload, PAYLOAD_ENCODING_TAG},
    context::AuditContext,
    AuditEvent, AuditId, AuditSink, Outcome,
};

/// RFC 5424 severity, mirroring the `secure-log:log/encoder.severity`
/// enum and [`secure_log::Severity`] (from the upstream native
/// crate). Duplicated here rather than depending on `secure-log` so
/// consumers that only want the trait surface stay on a minimal dep
/// tree; an adapter crate maps between the two.
///
/// Lower ordinal = more urgent, per POSIX syslog convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    /// 0 — system is unusable.
    Emergency,
    /// 1 — action must be taken immediately.
    Alert,
    /// 2 — critical conditions.
    Critical,
    /// 3 — error conditions.
    Error,
    /// 4 — warning conditions.
    Warning,
    /// 5 — normal but significant condition.
    Notice,
    /// 6 — informational.
    Info,
    /// 7 — debug-level messages.
    Debug,
}

/// Arguments to a single [`SecureLogBackend::append`] call.
///
/// Mirrors the `secure-log:log/log.append` WIT shape. The fields
/// here are exactly what the runtime provider composes; the guest
/// contributes only `payload` (via the canonical encoding of its
/// [`AuditEvent`]).
#[derive(Debug, Clone)]
pub struct AppendRequest {
    /// The canonical CBOR bytes of the audit envelope. Hashed into
    /// the entry chain by the secure-log core.
    pub payload: Vec<u8>,
    /// Payload-encoding tag; always [`PAYLOAD_ENCODING_TAG`] at v1.
    /// Verifiers dispatch decoding on this string.
    pub payload_encoding: String,
    /// `event.kind` copied through, per the WIT `event-type`
    /// derivation rule.
    pub event_type: String,
    /// Stream identifier — runtime-injected at sink construction.
    pub stream_id: String,
    /// Component identity + version — runtime-injected at sink
    /// construction.
    pub producer: String,
    /// Severity, derived from `event.outcome` per the ADR-0016
    /// default mapping (see [`SecureLogSink::severity_for`]).
    pub severity: Severity,
}

/// Minimal error type returned by a [`SecureLogBackend`] on failure.
/// Backend implementations format their own diagnostic into
/// [`BackendError::message`]; the sink includes it verbatim in its
/// fail-closed panic message.
#[derive(Debug, thiserror::Error)]
#[error("secure-log backend error: {message}")]
pub struct BackendError {
    /// Human-readable diagnostic.
    pub message: String,
}

impl BackendError {
    /// Convenience constructor.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The subset of `secure-log:log/log` the sink actually calls.
///
/// Kept small on purpose. An adapter over the full
/// `secure_log::SecureLog` trait lives in a downstream crate; this
/// crate ships only the abstract shape + an in-memory fake for
/// tests.
///
/// # Thread-safety
///
/// `Send + Sync` so the sink can be shared behind
/// `Arc<dyn AuditSink>`. Backends whose underlying handle is
/// `!Sync` (`SQLite` is the typical culprit) MUST wrap in an
/// internal `Mutex` — the sink does NOT add its own lock, because
/// double-locking a `Sync` backend is wasteful.
pub trait SecureLogBackend: Send + Sync + std::fmt::Debug {
    /// Append one entry. On success returns the `entry-hash`
    /// (SHA-256, 32 bytes) that becomes the [`AuditId`].
    ///
    /// # Errors
    ///
    /// Returns [`BackendError`] on any failure — store unavailable,
    /// signer unavailable, chain corruption detected. The sink
    /// converts this to a panic per the fail-closed contract.
    fn append(&self, req: AppendRequest) -> Result<Vec<u8>, BackendError>;
}

/// Transparent forwarding impl so callers can share one backend
/// across many `SecureLogSink` instances by handing out
/// `Arc<dyn SecureLogBackend>` clones instead of moving a concrete
/// backend into each sink. Load-bearing for the runtime's per-
/// consumer sink shape (`stream = {tenant}:audit:{component-id}`
/// varies per consumer, backend does not).
impl<T: SecureLogBackend + ?Sized> SecureLogBackend for std::sync::Arc<T> {
    fn append(&self, req: AppendRequest) -> Result<Vec<u8>, BackendError> {
        (**self).append(req)
    }
}

/// The real [`AuditSink`](crate::AuditSink) implementation per
/// ADR-0016. Composes canonical CBOR + a [`SecureLogBackend`].
///
/// # Construction
///
/// `tenant` / `stream` / `producer` are injected at construction
/// time — they are runtime-owned (tenant policy binding, component
/// identity from the loader) and do not change per event. The
/// runtime bootstrap constructs one sink per tenant × stream and
/// hands out `Arc<dyn AuditSink>` handles from there.
///
/// Per-event context (`invocation-id`, `capability-id`) is read
/// from the ambient [`AuditContext`] on the calling thread — see
/// that module's docs for the tradeoff. Callers who need
/// explicit-context threading (e.g. multi-threaded tokio runtimes
/// that migrate tasks between the scope and the record call) use
/// [`SecureLogSink::record_with_context`] directly.
#[derive(Debug)]
pub struct SecureLogSink<L: SecureLogBackend> {
    backend: L,
    // `tenant` is currently unused in the append payload but is
    // captured for two reasons: (1) so bootstrap wiring can
    // construct a sink from a tenant handle without a second
    // out-of-band data path, (2) so future v0.2 envelope additions
    // (e.g. a `tenant` field) don't reshape the constructor.
    // Suppress dead-code so `-D warnings` builds don't fail while
    // the field waits for its consumer.
    #[allow(dead_code)]
    tenant: String,
    stream: String,
    producer: String,
    /// Set the first time [`record`](Self::record) is called with
    /// an empty ambient [`AuditContext`]; suppresses repeat warnings.
    warned_missing_context: AtomicBool,
}

impl<L: SecureLogBackend> SecureLogSink<L> {
    /// Construct a new sink.
    ///
    /// - `tenant` — logical tenant identifier this sink writes for.
    ///   Currently retained for construction-time symmetry; the v1
    ///   envelope does not carry a `tenant` field (ADR-0016
    ///   §Load-bearing invariants #5 lists tenant as a runtime
    ///   concern derived from the component binding, not a
    ///   payload field).
    /// - `stream` — `secure-log:log/log` stream id; every
    ///   [`AppendRequest`] this sink produces uses this value.
    /// - `producer` — component id + version string. Stamped into
    ///   the `producer` field of every append; the guest cannot
    ///   forge this.
    /// - `backend` — the [`SecureLogBackend`] impl to write
    ///   through. `Send + Sync` so the sink is itself `Send + Sync`.
    pub fn new(
        backend: L,
        tenant: impl Into<String>,
        stream: impl Into<String>,
        producer: impl Into<String>,
    ) -> Self {
        Self {
            backend,
            tenant: tenant.into(),
            stream: stream.into(),
            producer: producer.into(),
            warned_missing_context: AtomicBool::new(false),
        }
    }

    /// Seal one event with an explicitly-supplied
    /// [`AuditContext`] — bypasses the ambient thread-local read.
    /// Use this from multi-threaded tokio runtimes that migrate
    /// tasks across worker threads (where a thread-local `scope`
    /// wrapping an `.await` can silently lose context).
    ///
    /// # Panics
    ///
    /// Panics on any [`SecureLogBackend::append`] failure, per the
    /// [`AuditSink::record`] fail-closed contract (ADR-0016
    /// §Load-bearing invariants #4).
    pub fn record_with_context(&self, event: &AuditEvent, ctx: &AuditContext) -> AuditId {
        let payload = encode_payload(
            event,
            &ctx.invocation_id,
            ctx.capability_id.as_deref(),
        );
        let req = AppendRequest {
            payload,
            payload_encoding: PAYLOAD_ENCODING_TAG.to_string(),
            event_type: event.kind.clone(),
            stream_id: self.stream.clone(),
            producer: self.producer.clone(),
            severity: Self::severity_for(event.outcome),
        };
        match self.backend.append(req) {
            Ok(entry_hash) => entry_hash,
            Err(err) => {
                // Fail-closed: silent fallback (return a fabricated
                // audit-id) would defeat the entire evidentiary
                // posture, so we panic. The trait contract permits
                // this and the ADR mandates it.
                panic!(
                    "wasmos-audit: SecureLogSink backend refused to append event \
                     (kind={:?}, action={:?}): {}. Fail-closed per ADR-0016 \
                     §Load-bearing invariants #4 — a failed audit is a failed \
                     invocation.",
                    event.kind, event.action, err
                );
            }
        }
    }

    /// Default severity mapping from [`Outcome`] to secure-log
    /// [`Severity`]. Documented in `wit/deps/wasmos-audit/audit.wit`
    /// (§Runtime-injected fields) — kept in sync there.
    ///
    /// - `Success` → `Info`
    /// - `Failure` → `Error`
    /// - `Denied`  → `Warning`
    ///
    /// A future v0.2 may make this per-tenant configurable.
    #[must_use]
    pub const fn severity_for(outcome: Outcome) -> Severity {
        match outcome {
            Outcome::Success => Severity::Info,
            Outcome::Failure => Severity::Error,
            Outcome::Denied => Severity::Warning,
        }
    }
}

impl<L: SecureLogBackend> AuditSink for SecureLogSink<L> {
    fn record(&self, event: AuditEvent) -> AuditId {
        let ctx = AuditContext::current();
        if ctx.invocation_id.is_empty()
            && !self
                .warned_missing_context
                .swap(true, Ordering::Relaxed)
        {
            log::warn!(
                "wasmos-audit: SecureLogSink recorded an event ({}) with no ambient \
                 AuditContext — invocation-id will be empty. This is a v0.1 gap; \
                 wrap the call in AuditContext::scope(...) or use \
                 SecureLogSink::record_with_context. See ADR-0016.",
                event.kind,
            );
        }
        self.record_with_context(&event, &ctx)
    }
}

// ---------------------------------------------------------------------
// In-memory backend for tests.
// ---------------------------------------------------------------------

/// A [`SecureLogBackend`] that records every append into an
/// in-memory `Vec` and returns a deterministic 32-byte pseudo-hash.
/// For tests only.
#[derive(Debug, Default)]
pub struct InMemoryBackend {
    entries: std::sync::Mutex<Vec<AppendRequest>>,
    /// If `true`, [`append`](SecureLogBackend::append) returns
    /// [`BackendError`] on every call. Toggled by tests exercising
    /// the fail-closed path.
    fail: std::sync::atomic::AtomicBool,
}

impl InMemoryBackend {
    /// Fresh backend with no recorded entries.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return a clone of every appended request in insertion order.
    ///
    /// # Panics
    ///
    /// Panics if the internal mutex has been poisoned by a previous
    /// panic under lock. Tests should treat that as a real failure
    /// rather than papering over it — it means an earlier assertion
    /// tore down a thread mid-write.
    #[must_use]
    pub fn entries(&self) -> Vec<AppendRequest> {
        self.entries.lock().expect("entries mutex poisoned").clone()
    }

    /// Toggle the failure flag. When set, subsequent
    /// [`append`](SecureLogBackend::append) calls return
    /// [`BackendError`].
    pub fn set_failing(&self, fail: bool) {
        self.fail.store(fail, Ordering::Relaxed);
    }
}

impl SecureLogBackend for InMemoryBackend {
    fn append(&self, req: AppendRequest) -> Result<Vec<u8>, BackendError> {
        if self.fail.load(Ordering::Relaxed) {
            return Err(BackendError::new("simulated backend failure"));
        }
        let seqno = {
            let mut guard = self.entries.lock().expect("entries mutex poisoned");
            let seqno = guard.len() as u64;
            guard.push(req);
            seqno
        };
        // Deterministic 32-byte pseudo-hash keyed on the seqno so
        // tests can spot-check "different appends get different
        // ids". Not a real hash; the real backend returns
        // SHA-256(entry-fields) via the secure-log chain.
        let mut id = vec![0u8; 32];
        id[..8].copy_from_slice(&seqno.to_be_bytes());
        Ok(id)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuditEvent, Outcome};
    use std::sync::Arc;

    fn sample_sink() -> SecureLogSink<InMemoryBackend> {
        SecureLogSink::new(
            InMemoryBackend::new(),
            "tenant-1",
            "stream-1",
            "component:test@1.0.0",
        )
    }

    #[test]
    fn severity_mapping_matches_adr() {
        assert!(matches!(
            SecureLogSink::<InMemoryBackend>::severity_for(Outcome::Success),
            Severity::Info
        ));
        assert!(matches!(
            SecureLogSink::<InMemoryBackend>::severity_for(Outcome::Failure),
            Severity::Error
        ));
        assert!(matches!(
            SecureLogSink::<InMemoryBackend>::severity_for(Outcome::Denied),
            Severity::Warning
        ));
    }

    #[test]
    fn record_composes_the_expected_append_tuple() {
        let sink = sample_sink();
        let event = AuditEvent::new("wasmos.test.event", "act", Outcome::Success)
            .with_subject("user:bob");
        let id = AuditContext::scope(
            AuditContext::new("inv-abc").with_capability_id("cap-xyz"),
            || sink.record(event.clone()),
        );
        assert_eq!(id.len(), 32);
        let entries = sink.backend.entries();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.event_type, "wasmos.test.event");
        assert_eq!(e.stream_id, "stream-1");
        assert_eq!(e.producer, "component:test@1.0.0");
        assert_eq!(e.payload_encoding, PAYLOAD_ENCODING_TAG);
        assert!(matches!(e.severity, Severity::Info));
        // Payload must include both runtime-injected fields.
        assert!(
            e.payload.windows(13).any(|w| w == b"invocation-id"),
            "invocation-id absent from payload"
        );
        assert!(
            e.payload.windows(13).any(|w| w == b"capability-id"),
            "capability-id absent from payload (was Some in ctx)"
        );
        assert!(
            e.payload.windows(7).any(|w| w == b"inv-abc"),
            "invocation-id VALUE absent from payload"
        );
    }

    #[test]
    fn record_omits_capability_id_when_ctx_has_none() {
        let sink = sample_sink();
        let event = AuditEvent::new("k", "a", Outcome::Success);
        AuditContext::scope(AuditContext::new("inv-1"), || {
            sink.record(event);
        });
        let entries = sink.backend.entries();
        let payload = &entries[0].payload;
        assert!(
            !payload.windows(13).any(|w| w == b"capability-id"),
            "capability-id must not appear in payload when ctx has None"
        );
    }

    #[test]
    #[should_panic(expected = "Fail-closed per ADR-0016")]
    fn record_panics_on_backend_failure() {
        let sink = sample_sink();
        sink.backend.set_failing(true);
        sink.record(AuditEvent::new("k", "a", Outcome::Success));
    }

    #[test]
    fn record_panic_captures_event_kind_in_message() {
        let sink = sample_sink();
        sink.backend.set_failing(true);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink.record(AuditEvent::new(
                "wasmos.chronos.job.create",
                "create-job",
                Outcome::Success,
            ))
        }));
        let payload = result.expect_err("record must panic on backend failure");
        let msg = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&'static str>().copied())
            .unwrap_or_default();
        assert!(
            msg.contains("wasmos.chronos.job.create"),
            "panic message must include event kind for operator triage; got: {msg}"
        );
    }

    #[test]
    fn sink_is_send_sync_behind_dyn_audit_sink() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<SecureLogSink<InMemoryBackend>>();
        assert_send_sync::<dyn AuditSink>();
        // And confirm the concrete sink coerces:
        let _: Arc<dyn AuditSink> = Arc::new(sample_sink());
    }

    #[test]
    fn record_without_context_uses_empty_invocation_id_and_still_appends() {
        // Documents the v0.1 gap: no ambient context → empty
        // invocation-id in payload, one warning, but the sink still
        // seals the record (rather than dropping it).
        let sink = sample_sink();
        // Ensure no ambient scope is active in this thread.
        assert_eq!(AuditContext::current(), AuditContext::default());
        let id = sink.record(AuditEvent::new("k", "a", Outcome::Success));
        assert_eq!(id.len(), 32);
        let entries = sink.backend.entries();
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].payload.windows(13).any(|w| w == b"invocation-id"),
            "invocation-id key must always be present (empty string value is OK v0.1)"
        );
    }
}
