//! Adapter from the `~/git/secure-log/` native Rust API to the
//! [`wasmos_audit::SecureLogBackend`] trait Phase 2b's
//! [`wasmos_audit::SecureLogSink`] composes over.
//!
//! # Composition
//!
//! `wasmos_audit::SecureLogSink` — CBOR canonicalization + envelope
//! shape (ADR-0016 §Load-bearing invariants).
//!         │
//!         ▼  wasmos_audit::SecureLogBackend::append(request)
//! [`SecureLogAdapter`] — this crate. Mutex around `NativeSecureLog`;
//!   translates `AppendRequest` → `SecureLog::append(...)`.
//!         │
//!         ▼  secure_log::SecureLog::append(...)
//! [`secure_log::NativeSecureLog`] — chain-hash + seqno + boot/session
//!   IDs, hands off to a `SecureLogStore`.
//!         │
//!         ▼  secure_log::store::SecureLogStore::secure_log_insert(row)
//! [`secure_log_sqlite::SqliteSecureLogStore`] — rusqlite backend.
//!
//! # Concurrency
//!
//! `SecureLog` is `Send` but `!Sync` (SQLite `Connection` isn't
//! `Sync`), so the adapter wraps `Box<dyn SecureLog>` in a
//! [`std::sync::Mutex`] to satisfy [`SecureLogBackend`]'s
//! `Send + Sync` bound. Contention is fine — audit emission is
//! low-volume relative to the SQLite append cost.
//!
//! # Errors
//!
//! Any [`secure_log::SecureLogError`] surfaces as
//! [`wasmos_audit::BackendError`] with the underlying `Display`
//! message; the [`wasmos_audit::SecureLogSink`] then panics per
//! ADR-0016's fail-closed contract. No error swallowing.

use std::path::Path;
use std::sync::Mutex;

use secure_log::encoder::{CanonicalEncoder, CborEncoder};
use secure_log::model::{CheckpointFields, EntryFields};
use secure_log::{NativeSecureLog, SecureLog, Severity as SlSeverity};
use secure_log_sqlite::SqliteSecureLogStore;

use wasmos_audit::{
    AppendRequest, BackendError, SecureLogBackend, Severity as WaSeverity, PAYLOAD_ENCODING_TAG,
};

/// Wasmos-audit CBOR encoder: byte-identical entry / checkpoint
/// encoding to [`CborEncoder`], but reports its `name()` as
/// ADR-0016's `wasmos-audit-cbor-v1` tag so
/// [`NativeSecureLog::append`] stamps that value into every sealed
/// row's `payload_encoding` field. Verifiers dispatch decoding on
/// the stamped tag; without this override they'd land on the
/// generic `"cbor"` tag and miss the wasmos-audit envelope shape.
///
/// A bump to `wasmos-audit-cbor-v2` (ADR-0016 §Load-bearing
/// invariants #6) lands as a sibling encoder with the new name;
/// existing rows remain decodable under the v1 tag they were
/// sealed with.
struct WasmosAuditEncoder(CborEncoder);

impl CanonicalEncoder for WasmosAuditEncoder {
    fn encode_entry(&self, fields: &EntryFields) -> Vec<u8> {
        self.0.encode_entry(fields)
    }
    fn encode_checkpoint(&self, fields: &CheckpointFields) -> Vec<u8> {
        self.0.encode_checkpoint(fields)
    }
    fn name(&self) -> &'static str {
        PAYLOAD_ENCODING_TAG
    }
}

/// [`SecureLogBackend`] implementation composing
/// [`secure_log::NativeSecureLog`] over
/// [`secure_log_sqlite::SqliteSecureLogStore`] + [`CborEncoder`].
pub struct SecureLogAdapter {
    inner: Mutex<Box<dyn SecureLog>>,
}

impl std::fmt::Debug for SecureLogAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecureLogAdapter")
            .field("inner", &"<Mutex<Box<dyn secure_log::SecureLog>>>")
            .finish()
    }
}

impl SecureLogAdapter {
    /// Open a file-backed adapter at `path`. Auto-creates the
    /// parent directory (per [`SqliteSecureLogStore::open`]) and
    /// runs the migration set. Repeated opens against the same
    /// file are idempotent.
    ///
    /// # Errors
    ///
    /// Any [`anyhow::Error`] from [`SqliteSecureLogStore::open`] —
    /// path invalid, sqlite driver failure, migration failure.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let store = SqliteSecureLogStore::open(path.as_ref())?;
        let log = NativeSecureLog::new(Box::new(store), Box::new(WasmosAuditEncoder(CborEncoder)));
        Ok(Self {
            inner: Mutex::new(Box::new(log)),
        })
    }

    /// Open an in-memory adapter — for tests only. Records
    /// disappear when the adapter drops.
    #[must_use]
    pub fn open_in_memory() -> Self {
        let store =
            SqliteSecureLogStore::open_in_memory().expect("in-memory sqlite open cannot fail");
        let log = NativeSecureLog::new(Box::new(store), Box::new(WasmosAuditEncoder(CborEncoder)));
        Self {
            inner: Mutex::new(Box::new(log)),
        }
    }
}

impl SecureLogBackend for SecureLogAdapter {
    fn append(&self, req: AppendRequest) -> Result<Vec<u8>, BackendError> {
        let severity = map_severity(req.severity);
        let guard = self
            .inner
            .lock()
            .map_err(|_| BackendError::new("secure-log adapter mutex poisoned"))?;
        // `SecureLog::append` internally uses `req.payload_encoding`
        // via the encoder abstraction — the ADR-0016 tag
        // `wasmos-audit-cbor-v1` is stamped into the row by
        // `NativeSecureLog::append` when it composes the stored
        // record.
        //
        // Note: `NativeSecureLog::append` takes the payload bytes
        // directly and derives its own `payload_encoding` from the
        // encoder identity. If the `NativeSecureLog` encoder identity
        // does not match `req.payload_encoding` verifiers will
        // dispatch decoding on the encoder-stamped tag, not the
        // request tag. Since Phase 2b's `SecureLogSink` builds the
        // payload with the `wasmos-audit-cbor-v1` envelope and we
        // pass `CborEncoder` here, the two stay aligned in practice
        // — but the invariant lives at the call site, not in this
        // adapter.
        let _unused_encoding = &req.payload_encoding;
        let result = guard
            .append(
                &req.stream_id,
                &req.event_type,
                severity,
                &req.producer,
                &req.payload,
            )
            .map_err(|e| BackendError::new(format!("secure-log append: {e}")))?;
        // `EntryDigest` is `[u8; 32]` in secure-log; hand back as
        // `Vec<u8>` to satisfy the `AuditId = Vec<u8>` trait
        // contract.
        Ok(result.entry_hash.to_vec())
    }
}

/// 1:1 remap of the two POSIX-syslog `Severity` enums. Both crates
/// share the eight ordinals; the mapping is total.
fn map_severity(s: WaSeverity) -> SlSeverity {
    match s {
        WaSeverity::Emergency => SlSeverity::Emergency,
        WaSeverity::Alert => SlSeverity::Alert,
        WaSeverity::Critical => SlSeverity::Critical,
        WaSeverity::Error => SlSeverity::Error,
        WaSeverity::Warning => SlSeverity::Warning,
        WaSeverity::Notice => SlSeverity::Notice,
        WaSeverity::Info => SlSeverity::Info,
        WaSeverity::Debug => SlSeverity::Debug,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_adapter_appends_and_returns_32_byte_id() {
        let adapter = SecureLogAdapter::open_in_memory();
        let req = AppendRequest {
            payload: b"\xa1abc\x01".to_vec(),
            payload_encoding: wasmos_audit::PAYLOAD_ENCODING_TAG.to_string(),
            event_type: "test.kind".to_string(),
            stream_id: "default:audit:test".to_string(),
            producer: "test-producer".to_string(),
            severity: WaSeverity::Info,
        };
        let id = adapter.append(req).expect("append should succeed");
        assert_eq!(id.len(), 32, "entry_hash is SHA-256 (32 bytes)");
    }

    #[test]
    fn appends_from_two_streams_are_independent() {
        let adapter = SecureLogAdapter::open_in_memory();
        let req_a = AppendRequest {
            payload: vec![1, 2, 3],
            payload_encoding: wasmos_audit::PAYLOAD_ENCODING_TAG.to_string(),
            event_type: "stream.a".to_string(),
            stream_id: "default:audit:a".to_string(),
            producer: "a".to_string(),
            severity: WaSeverity::Info,
        };
        let req_b = AppendRequest {
            payload: vec![1, 2, 3],
            payload_encoding: wasmos_audit::PAYLOAD_ENCODING_TAG.to_string(),
            event_type: "stream.b".to_string(),
            stream_id: "default:audit:b".to_string(),
            producer: "b".to_string(),
            severity: WaSeverity::Info,
        };
        let id_a = adapter.append(req_a).expect("append a");
        let id_b = adapter.append(req_b).expect("append b");
        // Different stream + event_type + producer → different
        // chain, so entry hashes must differ even for identical
        // payload bytes.
        assert_ne!(id_a, id_b);
    }

    #[test]
    fn severity_mapping_is_total_and_one_to_one() {
        for s in [
            WaSeverity::Emergency,
            WaSeverity::Alert,
            WaSeverity::Critical,
            WaSeverity::Error,
            WaSeverity::Warning,
            WaSeverity::Notice,
            WaSeverity::Info,
            WaSeverity::Debug,
        ] {
            let mapped = map_severity(s);
            // Round-trip via the ordinal shape: both enums have the
            // same discriminants (0..=7), so a total mapping is the
            // only correct answer.
            assert_eq!(
                format!("{s:?}").to_lowercase(),
                format!("{mapped:?}").to_lowercase()
            );
        }
    }
}
