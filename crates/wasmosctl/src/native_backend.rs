//! Native backend for `wasmosctl audit` — direct in-process access to
//! secure-log's Rust API, bypassing the composed `.wasm` provider
//! component.
//!
//! # Why this exists
//!
//! `AuditClient` (see [`crate`]) is the CLI's canonical entry point: it
//! loads a `wasmos-secure-log-admin.wasm` component via wasmtime and
//! drives its `wasmos:secure-log@0.1.0/control` exports. Correct shape
//! for the long-term picture — the provider component is the layer that
//! enforces tenant scoping and capability grants (see ADR-0020
//! §Load-bearing invariants #5). But the composed provider `.wasm` does
//! not yet exist in this workspace, and until it does every
//! `wasmosctl audit ...` invocation exits with
//! [`AuditError::ProviderMissing`](crate::AuditError::ProviderMissing).
//!
//! [`NativeBackend`] gives operators a working `wasmosctl audit ...`
//! today. It wraps `NativeSecureLog` over `SqliteSecureLogStore` and
//! exposes the same subcommand-facing surface as `AuditClient`, so the
//! CLI dispatch layer can branch on backend without reshaping the
//! call-sites.
//!
//! # Trust posture — native mode does NOT enforce capability grants
//!
//! The wasm-backend path exists specifically to route every operation
//! through the provider component's grant scoping. The native backend
//! bypasses that. An operator running
//! `wasmosctl audit --store-config /var/lib/wasmos/audit.sqlite3 read ...`
//! reads sealed rows *directly* from the SQLite file — no tenant
//! filtering, no capability check.
//!
//! That is the correct posture for an operator-run rescue tool
//! (documented in `docs/design/wasmos-audit-ops.md` §6c). It is NOT
//! the right posture for anything downstream — capability enforcement
//! is what the composed-provider path is for.
//!
//! # LogError → ControlError bridge
//!
//! [`lift_secure_log_error`] materializes the mapping ADR-0020
//! §Vendored substrate documents:
//!
//! - `EntryNotFound`, `SegmentNotFound`, `StreamNotFound`,
//!   `EmptySegment` → [`ControlError::NotFound`]
//! - `ChainBroken`, `InclusionMismatch` →
//!   [`ControlError::IntegrityViolation`] (never swallow — ADR-0016
//!   §Load-bearing invariants #4)
//! - `Invalid` → [`ControlError::Invalid`]
//! - `Storage`, `Encoding`, `NotImplemented`, `SegmentAlreadyClosed`
//!   → [`ControlError::Backend`]
//!
//! 11 arms → 4 arms. `ControlError::NotAuthorized` is never produced
//! here — see the trust-posture section above.

use std::path::Path;
use std::sync::Mutex;

use secure_log::encoder::CborEncoder;
use secure_log::{
    EntryFields as NativeEntryFields, InclusionProof as NativeInclusionProof, NativeSecureLog,
    ProofStep as NativeProofStep, SecureLog, SecureLogError, SegmentInfo as NativeSegmentInfo,
    Severity as NativeSeverity,
};
use secure_log_sqlite::SqliteSecureLogStore;

// `EntryFields` / `InclusionProof` / `SegmentInfo` / `Severity` are
// `use`'d into the `control` interface's namespace by control.wit, so
// bindgen re-exports them under `control::*`. `ProofStep` is only
// referenced transitively via `InclusionProof.path` and stays under
// its home interface (`secure-log:log/log`), so it must be pulled
// from the imported-side of the bindings tree.
use crate::bindings::secure_log::log::log::ProofStep;
use crate::secure_log_exports::control::{
    EntryFields, InclusionProof, SegmentInfo, Severity,
};
use crate::secure_log_exports::types::{StreamId, StreamPolicy, Tier};
use crate::{AuditError, ControlError};

/// Direct-Rust backend for `wasmosctl audit` operations. Wraps a
/// `NativeSecureLog<SqliteSecureLogStore>` behind a `Mutex` so the
/// backend is `Send + Sync` and the CLI's async dispatch can call
/// into it from any tokio worker.
pub struct NativeBackend {
    // `Mutex<Box<dyn SecureLog>>` (not the concrete type) so the
    // backend is trivially swappable to a mock in unit tests without
    // reshaping the field. `SecureLog: Send` is the trait bound; the
    // `Mutex` supplies the `Sync` half.
    inner: Mutex<Box<dyn SecureLog>>,
}

impl NativeBackend {
    /// Open a store at `store_config` and construct the backend.
    ///
    /// `store_config` mirrors what the wasm-backend passes to
    /// `control.open(config)`. For the SQLite backend it's the
    /// filesystem path to the sqlite file, or the literal
    /// `":memory:"` for an in-memory store (primarily used by tests).
    pub fn open(store_config: &str) -> Result<Self, AuditError> {
        let store = if store_config == ":memory:" {
            SqliteSecureLogStore::open_in_memory()
        } else {
            SqliteSecureLogStore::open(Path::new(store_config))
        }
        .map_err(|e| AuditError::Backend(format!("open store {store_config:?}: {e}")))?;
        let log = NativeSecureLog::new(Box::new(store), Box::new(CborEncoder));
        Ok(Self {
            inner: Mutex::new(Box::new(log)),
        })
    }

    /// Construct a backend from a pre-built `SecureLog` implementation.
    /// Escape hatch for tests that need to install a mock, or for
    /// downstream callers that want to wire their own store /
    /// encoder / signer configuration up front.
    pub fn from_secure_log(log: Box<dyn SecureLog>) -> Self {
        Self {
            inner: Mutex::new(log),
        }
    }

    fn with_log<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&dyn SecureLog) -> R,
    {
        let guard = self
            .inner
            .lock()
            .expect("wasmosctl NativeBackend secure-log mutex poisoned");
        f(guard.as_ref())
    }

    // -- Stream administration ----------------------------------------

    /// Register (or update) a stream's metadata. Mirrors
    /// `AuditClient::create_stream`.
    pub fn create_stream(&self, policy: &StreamPolicy) -> Result<(), AuditError> {
        let stream_id = compose_stream_id(&policy.stream);
        let tier = wit_tier_as_str(policy.tier);
        let description = policy.description.as_deref();
        self.with_log(|log| log.create_stream(&stream_id, tier, description))
            .map_err(lift_to_audit_error)
    }

    /// Enumerate streams under `tenant`, or all streams when
    /// `tenant.is_none()`. Mirrors `AuditClient::list_streams`.
    ///
    /// The native backend stores streams under their composed
    /// `{tenant}:{name}` id; splitting the tenant prefix off is best-
    /// effort. Streams that don't carry a `":"` are surfaced with an
    /// empty tenant so the operator still sees them (they were
    /// created by something other than the wasmos-audit provider).
    pub fn list_streams(&self, tenant: Option<&str>) -> Result<Vec<StreamId>, AuditError> {
        let rows = self
            .with_log(|log| log.list_streams())
            .map_err(lift_to_audit_error)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let (t, n) = split_stream_id(&r.name);
            if let Some(want) = tenant {
                if t != want {
                    continue;
                }
            }
            out.push(StreamId {
                tenant: t,
                name: n,
            });
        }
        Ok(out)
    }

    /// Soft-delete a stream. Mirrors `AuditClient::deprecate_stream`.
    pub fn deprecate_stream(&self, id: &StreamId) -> Result<(), AuditError> {
        let stream_id = compose_stream_id(id);
        self.with_log(|log| log.deprecate_stream(&stream_id))
            .map_err(lift_to_audit_error)
    }

    // -- Evidentiary read ---------------------------------------------

    /// Read one entry by seqno. Mirrors `AuditClient::read_entry`.
    pub fn read_entry(&self, seqno: u64) -> Result<EntryFields, AuditError> {
        self.with_log(|log| log.read(seqno))
            .map(entry_to_wit)
            .map_err(lift_to_audit_error)
    }

    /// Read a contiguous slice of entries from one stream. Mirrors
    /// `AuditClient::read_range`.
    pub fn read_range(
        &self,
        id: &StreamId,
        from_seqno: u64,
        to_seqno: u64,
    ) -> Result<Vec<EntryFields>, AuditError> {
        // The native `SecureLog` trait doesn't expose a range API —
        // the sqlite store does, but not via the trait. Walk one
        // entry at a time and short-circuit on `NotFound` so a range
        // that runs past the stream head just terminates instead of
        // erroring.
        //
        // `read_entry` is globally-scoped on seqno; we filter to
        // entries whose row is in this stream so a caller who hands
        // in a range spanning multiple streams gets only their
        // stream's entries back — matches the WIT contract's
        // stream-scoped `read-range`.
        let stream_id = compose_stream_id(id);
        if from_seqno > to_seqno {
            return Err(AuditError::Invalid(format!(
                "read_range: from ({from_seqno}) > to ({to_seqno})"
            )));
        }
        let mut out = Vec::new();
        for seqno in from_seqno..=to_seqno {
            match self.with_log(|log| log.read(seqno)) {
                Ok(e) if e.stream_id == stream_id => out.push(entry_to_wit(e)),
                Ok(_) => {}
                Err(SecureLogError::EntryNotFound(_)) => break,
                Err(e) => return Err(lift_to_audit_error(e)),
            }
        }
        Ok(out)
    }

    /// Highest seqno in a stream, or `None` if empty. Mirrors
    /// `AuditClient::stream_head`.
    pub fn stream_head(&self, id: &StreamId) -> Result<Option<u64>, AuditError> {
        let stream_id = compose_stream_id(id);
        self.with_log(|log| log.head(&stream_id))
            .map_err(lift_to_audit_error)
    }

    // -- Segments -----------------------------------------------------

    /// Force closure of the currently-open segment. Mirrors
    /// `AuditClient::close_segment`.
    pub fn close_segment(&self, id: &StreamId) -> Result<SegmentInfo, AuditError> {
        let stream_id = compose_stream_id(id);
        self.with_log(|log| log.close_segment(&stream_id))
            .map(segment_to_wit)
            .map_err(lift_to_audit_error)
    }

    /// List every sealed segment for a stream, oldest first. Mirrors
    /// `AuditClient::list_segments`.
    pub fn list_segments(&self, id: &StreamId) -> Result<Vec<SegmentInfo>, AuditError> {
        let stream_id = compose_stream_id(id);
        self.with_log(|log| log.list_segments(&stream_id))
            .map(|v| v.into_iter().map(segment_to_wit).collect())
            .map_err(lift_to_audit_error)
    }

    /// Read one sealed segment by id. Mirrors
    /// `AuditClient::read_segment`.
    pub fn read_segment(&self, segment_id: u64) -> Result<SegmentInfo, AuditError> {
        self.with_log(|log| log.read_segment(segment_id))
            .map(segment_to_wit)
            .map_err(lift_to_audit_error)
    }

    // -- Integrity verification ---------------------------------------

    /// Walk the per-entry hash chain and verify every link. Mirrors
    /// `AuditClient::verify_chain`.
    pub fn verify_chain(
        &self,
        id: &StreamId,
        from_seqno: u64,
        to_seqno: u64,
    ) -> Result<(), AuditError> {
        let stream_id = compose_stream_id(id);
        self.with_log(|log| log.verify_chain(&stream_id, from_seqno, to_seqno))
            .map_err(lift_to_audit_error)
    }

    /// Build a Merkle inclusion proof for one seqno. Mirrors
    /// `AuditClient::build_inclusion_proof`.
    pub fn build_inclusion_proof(&self, seqno: u64) -> Result<InclusionProof, AuditError> {
        self.with_log(|log| log.inclusion_proof(seqno))
            .map(proof_to_wit)
            .map_err(lift_to_audit_error)
    }

    /// Verify one segment's stored signature. Mirrors
    /// `AuditClient::verify_segment_signature`.
    ///
    /// Not implemented in the native backend — the operation requires
    /// a [`CheckpointSigner`] identity resolver, which is out of
    /// scope for the CLI's rescue-tool posture. Returns
    /// `AuditError::Backend` with an explanatory message pointing at
    /// the composed-provider path.
    ///
    /// [`CheckpointSigner`]: secure_log::CheckpointSigner
    pub fn verify_segment_signature(&self, _segment_id: u64) -> Result<Vec<u8>, AuditError> {
        Err(AuditError::Backend(
            "verify-segment-signature requires a CheckpointSigner, which is only \
             wired in the composed wasm provider path (use --provider <path.wasm>)"
                .into(),
        ))
    }

    /// Verify a stream's whole signed-checkpoint chain. Mirrors
    /// `AuditClient::verify_checkpoint_chain`.
    ///
    /// Not implemented in the native backend — same rationale as
    /// [`verify_segment_signature`](Self::verify_segment_signature).
    pub fn verify_checkpoint_chain(&self, _id: &StreamId) -> Result<u32, AuditError> {
        Err(AuditError::Backend(
            "verify-checkpoint-chain requires a CheckpointSigner, which is only \
             wired in the composed wasm provider path (use --provider <path.wasm>)"
                .into(),
        ))
    }
}

// ---------------------------------------------------------------------
// LogError → ControlError bridge (the ADR-0020 §Vendored substrate
// mapping this module materializes)
// ---------------------------------------------------------------------

/// Convert a [`SecureLogError`] to a [`ControlError`] per the ADR-0020
/// §Vendored substrate mapping (11 arms → 4 arms).
///
/// `ControlError::NotAuthorized` is never produced here — capability
/// enforcement happens above the substrate; a native invocation
/// bypasses tenant scoping entirely.
pub fn lift_secure_log_error(e: SecureLogError) -> ControlError {
    match e {
        // -- not-found bucket
        SecureLogError::EntryNotFound(seqno) => {
            ControlError::NotFound(format!("entry not found: seqno={seqno}"))
        }
        SecureLogError::SegmentNotFound(id) => {
            ControlError::NotFound(format!("segment not found: {id}"))
        }
        SecureLogError::StreamNotFound(name) => {
            ControlError::NotFound(format!("stream not found: {name}"))
        }
        SecureLogError::EmptySegment(stream) => {
            ControlError::NotFound(format!("no entries since last segment close for '{stream}'"))
        }
        // -- integrity-violation bucket — MUST NOT be swallowed
        SecureLogError::ChainBroken { seqno, reason } => {
            ControlError::IntegrityViolation(format!("chain broken at seqno {seqno}: {reason}"))
        }
        SecureLogError::InclusionMismatch { seqno, segment_id } => ControlError::IntegrityViolation(
            format!("inclusion proof mismatch for seqno={seqno} in segment {segment_id}"),
        ),
        // -- invalid bucket
        SecureLogError::Invalid(msg) => ControlError::Invalid(msg),
        // -- backend bucket
        SecureLogError::Storage(msg) => ControlError::Backend(format!("storage: {msg}")),
        SecureLogError::Encoding(msg) => ControlError::Backend(format!("encoding: {msg}")),
        SecureLogError::NotImplemented => {
            ControlError::Backend("operation not implemented until a later phase".into())
        }
        SecureLogError::SegmentAlreadyClosed(id) => {
            ControlError::Backend(format!("segment {id} already closed"))
        }
    }
}

/// Convenience: lift a `SecureLogError` all the way to [`AuditError`]
/// in one step, for `.map_err(lift_to_audit_error)` on backend calls.
fn lift_to_audit_error(e: SecureLogError) -> AuditError {
    AuditError::from(lift_secure_log_error(e))
}

// ---------------------------------------------------------------------
// StreamId ↔ raw stream-id string
//
// The composed wasm provider component owns the concrete rewriting
// scheme (ADR-0020 says "typically `<tenant-id>:<stream-name>`, but
// the exact scheme is a runtime concern"). For the native backend the
// CLI IS the runtime — nobody else is going to apply a scheme. Use
// the documented `{tenant}:{name}` shape, matching the direct-SQL
// example in `docs/design/wasmos-audit-ops.md` §6b
// (`stream_id = 'acme-prod:audit:wasmos.chronos'`).
// ---------------------------------------------------------------------

fn compose_stream_id(id: &StreamId) -> String {
    if id.tenant.is_empty() {
        id.name.clone()
    } else {
        format!("{}:{}", id.tenant, id.name)
    }
}

fn split_stream_id(composed: &str) -> (String, String) {
    match composed.split_once(':') {
        Some((tenant, name)) => (tenant.to_string(), name.to_string()),
        None => (String::new(), composed.to_string()),
    }
}

// ---------------------------------------------------------------------
// Native `secure_log` types → bindgen (WIT) types.
//
// The `secure_log` crate's `EntryFields` / `SegmentInfo` /
// `InclusionProof` are field-for-field equivalent to the WIT
// projections (both are direct mirrors of the same log.wit records);
// the conversions here are transparent copies plus the `Severity`
// enum + `[u8; 32]` → `Vec<u8>` widening.
// ---------------------------------------------------------------------

fn severity_native_to_wit(s: NativeSeverity) -> Severity {
    match s {
        NativeSeverity::Emergency => Severity::Emergency,
        NativeSeverity::Alert => Severity::Alert,
        NativeSeverity::Critical => Severity::Critical,
        NativeSeverity::Error => Severity::Error,
        NativeSeverity::Warning => Severity::Warning,
        NativeSeverity::Notice => Severity::Notice,
        NativeSeverity::Info => Severity::Info,
        NativeSeverity::Debug => Severity::Debug,
    }
}

fn entry_to_wit(e: NativeEntryFields) -> EntryFields {
    EntryFields {
        version: e.version,
        stream_id: e.stream_id,
        session_id: e.session_id,
        boot_id: e.boot_id,
        seqno: e.seqno,
        timestamp_rfc3339: e.timestamp_rfc3339,
        event_type: e.event_type,
        severity: severity_native_to_wit(e.severity),
        producer: e.producer,
        payload_encoding: e.payload_encoding,
        payload: e.payload,
        prev_entry_hash: e.prev_entry_hash,
    }
}

fn segment_to_wit(s: NativeSegmentInfo) -> SegmentInfo {
    // `secure_log`'s `SegmentInfo.signature` is `Vec<u8>` that's
    // empty for unsigned segments; the WIT surface uses
    // `option<list<u8>>` so operators can visually distinguish "no
    // signature yet" from "zero-length signature". Project the empty
    // case to `None` to match.
    let signature = if s.signature.is_empty() {
        None
    } else {
        Some(s.signature)
    };
    SegmentInfo {
        segment_id: s.segment_id,
        stream_id: s.stream_id,
        seq_start: s.seq_start,
        seq_end: s.seq_end,
        merkle_root: s.merkle_root.to_vec(),
        last_entry_hash: s.last_entry_hash.to_vec(),
        prev_checkpoint_hash: s.prev_checkpoint_hash.to_vec(),
        closed_at_rfc3339: s.closed_at_rfc3339,
        signature,
        signer_identity: s.signer_identity,
    }
}

fn proof_to_wit(p: NativeInclusionProof) -> InclusionProof {
    InclusionProof {
        seqno: p.seqno,
        entry_hash: p.entry_hash.to_vec(),
        segment_id: p.segment_id,
        merkle_root: p.merkle_root.to_vec(),
        path: p.path.into_iter().map(step_to_wit).collect(),
    }
}

fn step_to_wit(s: NativeProofStep) -> ProofStep {
    ProofStep {
        sibling_hash: s.sibling_hash.to_vec(),
        right: s.right,
    }
}

fn wit_tier_as_str(t: Tier) -> &'static str {
    // Matches `secure-log-sqlite`'s `secure_log_streams.tier` values +
    // `secure_log::crypto::ConfidentialityTier::from_str`.
    match t {
        Tier::Public => "public",
        Tier::Protected => "protected",
        Tier::HighlyRestricted => "highly-restricted",
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use secure_log::AppendResult;

    // ---- lift_secure_log_error — every arm, per ADR-0020 §Vendored
    // substrate. ------------------------------------------------------

    #[test]
    fn lift_entry_not_found_is_not_found() {
        let e = lift_secure_log_error(SecureLogError::EntryNotFound(42));
        assert!(matches!(e, ControlError::NotFound(ref m) if m.contains("42")));
    }

    #[test]
    fn lift_segment_not_found_is_not_found() {
        let e = lift_secure_log_error(SecureLogError::SegmentNotFound(7));
        assert!(matches!(e, ControlError::NotFound(ref m) if m.contains('7')));
    }

    #[test]
    fn lift_stream_not_found_is_not_found() {
        let e = lift_secure_log_error(SecureLogError::StreamNotFound("acme:x".into()));
        assert!(matches!(e, ControlError::NotFound(ref m) if m.contains("acme:x")));
    }

    #[test]
    fn lift_empty_segment_is_not_found() {
        let e = lift_secure_log_error(SecureLogError::EmptySegment("acme:x".into()));
        assert!(matches!(e, ControlError::NotFound(ref m) if m.contains("acme:x")));
    }

    #[test]
    fn lift_chain_broken_is_integrity_violation() {
        let e = lift_secure_log_error(SecureLogError::ChainBroken {
            seqno: 12,
            reason: "prev_entry_hash mismatch".into(),
        });
        assert!(matches!(e, ControlError::IntegrityViolation(ref m)
            if m.contains("12") && m.contains("prev_entry_hash mismatch")));
    }

    #[test]
    fn lift_inclusion_mismatch_is_integrity_violation() {
        let e = lift_secure_log_error(SecureLogError::InclusionMismatch {
            seqno: 3,
            segment_id: 9,
        });
        assert!(matches!(e, ControlError::IntegrityViolation(ref m)
            if m.contains("seqno=3") && m.contains("segment 9")));
    }

    #[test]
    fn lift_invalid_is_invalid() {
        let e = lift_secure_log_error(SecureLogError::Invalid("bad range".into()));
        assert!(matches!(e, ControlError::Invalid(ref m) if m == "bad range"));
    }

    #[test]
    fn lift_storage_is_backend() {
        let e = lift_secure_log_error(SecureLogError::Storage("disk full".into()));
        assert!(matches!(e, ControlError::Backend(ref m) if m.contains("disk full")));
    }

    #[test]
    fn lift_encoding_is_backend() {
        let e = lift_secure_log_error(SecureLogError::Encoding("cbor bytes".into()));
        assert!(matches!(e, ControlError::Backend(ref m) if m.contains("cbor bytes")));
    }

    #[test]
    fn lift_not_implemented_is_backend() {
        let e = lift_secure_log_error(SecureLogError::NotImplemented);
        assert!(matches!(e, ControlError::Backend(_)));
    }

    #[test]
    fn lift_segment_already_closed_is_backend() {
        let e = lift_secure_log_error(SecureLogError::SegmentAlreadyClosed(5));
        assert!(matches!(e, ControlError::Backend(ref m) if m.contains('5')));
    }

    // ---- Integration: open in-memory, seal a couple of entries, drive
    // the backend, assert on results. --------------------------------

    /// Build a `NativeBackend` whose underlying log has two entries
    /// sealed under `tenant:audit:test`. Returns the backend + the
    /// two seqnos + the stream id.
    fn sealed_backend() -> (NativeBackend, (u64, u64), StreamId) {
        // Seed by constructing a NativeSecureLog, appending, then
        // handing the log to NativeBackend.
        let store = SqliteSecureLogStore::open_in_memory().expect("open in-memory store");
        let log = NativeSecureLog::new(Box::new(store), Box::new(CborEncoder));

        let raw_stream = "tenant:audit:test";
        let AppendResult { seqno: s1, .. } = log
            .append_with_encoding(
                raw_stream,
                "kind-a",
                NativeSeverity::Info,
                "producer-a",
                b"payload-1",
                "cbor",
            )
            .expect("append 1");
        let AppendResult { seqno: s2, .. } = log
            .append_with_encoding(
                raw_stream,
                "kind-b",
                NativeSeverity::Warning,
                "producer-b",
                b"payload-2",
                "cbor",
            )
            .expect("append 2");

        let backend = NativeBackend::from_secure_log(Box::new(log));
        (
            backend,
            (s1, s2),
            StreamId {
                tenant: "tenant".into(),
                name: "audit:test".into(),
            },
        )
    }

    #[test]
    fn stream_head_after_two_appends() {
        let (backend, (_s1, s2), id) = sealed_backend();
        let head = backend.stream_head(&id).unwrap();
        assert_eq!(head, Some(s2));
    }

    #[test]
    fn read_entry_round_trip() {
        let (backend, (s1, _s2), _id) = sealed_backend();
        let entry = backend.read_entry(s1).unwrap();
        assert_eq!(entry.seqno, s1);
        assert_eq!(entry.stream_id, "tenant:audit:test");
        assert_eq!(entry.event_type, "kind-a");
        assert_eq!(entry.producer, "producer-a");
        assert!(matches!(entry.severity, Severity::Info));
        assert_eq!(entry.payload, b"payload-1");
    }

    #[test]
    fn verify_chain_over_sealed_range_succeeds() {
        let (backend, (s1, s2), id) = sealed_backend();
        backend.verify_chain(&id, s1, s2).expect("chain verifies");
    }

    #[test]
    fn read_range_returns_stream_scoped_entries() {
        let (backend, (s1, s2), id) = sealed_backend();
        let entries = backend.read_range(&id, s1, s2).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].seqno, s1);
        assert_eq!(entries[1].seqno, s2);
    }

    #[test]
    fn read_entry_missing_seqno_is_not_found() {
        let (backend, _, _) = sealed_backend();
        // A seqno well past head → EntryNotFound → NotFound.
        let err = backend.read_entry(9999).unwrap_err();
        assert!(matches!(err, AuditError::NotFound(_)), "got {err:?}");
    }

    #[test]
    fn compose_and_split_stream_id_round_trips() {
        let id = StreamId {
            tenant: "acme-prod".into(),
            name: "audit:wasmos.chronos".into(),
        };
        let composed = compose_stream_id(&id);
        assert_eq!(composed, "acme-prod:audit:wasmos.chronos");
        let (t, n) = split_stream_id(&composed);
        assert_eq!(t, "acme-prod");
        // split_once only strips the first ":" — the rest of the name
        // stays as-is, so a name containing ":" round-trips.
        assert_eq!(n, "audit:wasmos.chronos");
    }

    #[test]
    fn verify_segment_signature_reports_composed_provider_path() {
        let (backend, _, _) = sealed_backend();
        let err = backend.verify_segment_signature(1).unwrap_err();
        match err {
            AuditError::Backend(m) => {
                assert!(m.contains("--provider"), "got: {m}");
                assert!(m.contains("CheckpointSigner"), "got: {m}");
            }
            other => panic!("expected Backend, got {other:?}"),
        }
    }

    #[test]
    fn open_in_memory_construction_smoke() {
        // The `":memory:"` shortcut path used by tests must not touch
        // the filesystem — regression guard for anyone tempted to
        // treat `open()` as "always call std::fs::create_dir_all".
        let _ = NativeBackend::open(":memory:").expect("in-memory open");
    }
}
