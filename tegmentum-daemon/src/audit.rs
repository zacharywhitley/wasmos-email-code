//! Tamper-evident audit log for security-relevant daemon events.
//!
//! Backed by `secure-log` — hash-chained entries persisted in
//! `$XDG_STATE_HOME/tegmentum/audit.db` (SQLite). Only high-value
//! events go through this path: authenticate success / failure,
//! `TokenRevoke`, `SessionClose`, and `PermissionDenied`. Every other
//! RPC still lands in the ambient `tracing` layer, which is cheap and
//! non-tamper-evident by design — an attacker isn't going to try to
//! erase 40k `invoke` records, they'd try to erase "I logged in with
//! a revoked token and closed alice's session."
//!
//! ## Concurrency
//!
//! `NativeSecureLog` is only `Send`, not `Sync` (rusqlite connections
//! are `!Sync`). We wrap it in an `Arc<std::sync::Mutex<...>>`. Audit
//! logging is thus a daemon-wide serialization point — acceptable
//! because the volume is low (a few appends per client connection).
//!
//! ## Signing
//!
//! Segment signing is intentionally deferred. The hash chain is
//! tamper-evident on its own; checkpoint signing matters when an
//! external auditor needs to verify a snapshot they don't trust the
//! daemon to have produced. When we wire that in, an ed25519 keyfile
//! at `$XDG_STATE_HOME/tegmentum/audit-sign.ed25519` (0600, generated
//! on first run) will feed a `CheckpointSigner` impl.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use secure_log::{CborEncoder, NativeSecureLog, SecureLog};
use secure_log_sqlite::SqliteSecureLogStore;

/// Stream name every audit event lands under. A single stream keeps
/// the hash chain unbroken across all event types; consumers filter
/// by `event_type` on read.
pub const AUDIT_STREAM: &str = "tegmentum-daemon-audit";

/// Producer tag written into every entry so a multi-tenant collector
/// can attribute events.
pub const AUDIT_PRODUCER: &str = "tegmentum-daemon";

/// Errors from opening or writing to the audit log.
#[derive(Debug)]
pub enum AuditError {
    /// Underlying secure-log or SQLite failure.
    Backend(String),
    /// JSON-encoding the payload failed. Only happens for shapes we
    /// construct here, so this is a programming error, not user input.
    Encode(String),
}

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuditError::Backend(m) => write!(f, "audit backend: {m}"),
            AuditError::Encode(m) => write!(f, "audit encode: {m}"),
        }
    }
}

impl std::error::Error for AuditError {}

/// A discrete audit event. Enumeration (not free-form strings) so the
/// call sites can't drift on event-type spelling — the encoder handles
/// naming.
#[derive(Debug, Clone)]
pub enum AuditEvent {
    /// A client presented a valid token and materialized (or attached
    /// to) a session.
    AuthSuccess {
        /// Session name from the token's `session` claim.
        session: String,
        /// jti of the token that authenticated (hex, 32 chars).
        jti_hex: String,
    },
    /// A client's `Authenticate` frame was rejected. Reason is the
    /// `TokenError` display string — no secret material leaks because
    /// `TokenError`'s Display never echoes the token.
    AuthFail {
        /// Textual reason from `token::verify`.
        reason: String,
    },
    /// An admin invoked `TokenRevoke`.
    TokenRevoke {
        /// Session of the admin issuing the revocation.
        by_session: String,
        /// jti of the token being revoked (hex).
        revoked_jti_hex: String,
    },
    /// An admin invoked `SessionClose` on some session (possibly
    /// their own).
    SessionClose {
        /// Session of the admin issuing the close.
        by_session: String,
        /// Session name being closed.
        closed: String,
    },
    /// A method returned `PermissionDenied`. Both the missing-scope
    /// case and any future policy denials land here. Useful for
    /// spotting probing.
    PermissionDenied {
        /// Session name on whose connection the denial occurred.
        session: String,
        /// Method tag name (e.g. "RuntimeNew", "TokenRevoke").
        method: String,
        /// The scope the method required.
        required: String,
    },
}

impl AuditEvent {
    /// Stable event-type string persisted alongside the payload.
    /// Consumers filter on this; do not renumber existing values.
    pub fn event_type(&self) -> &'static str {
        match self {
            AuditEvent::AuthSuccess { .. } => "auth.success",
            AuditEvent::AuthFail { .. } => "auth.fail",
            AuditEvent::TokenRevoke { .. } => "token.revoke",
            AuditEvent::SessionClose { .. } => "session.close",
            AuditEvent::PermissionDenied { .. } => "permission.denied",
        }
    }

    /// Severity string. Follows secure-log's convention of free-form
    /// strings; production-level filtering can happen at read time.
    pub fn severity(&self) -> &'static str {
        match self {
            AuditEvent::AuthSuccess { .. } => "info",
            AuditEvent::AuthFail { .. } => "warning",
            AuditEvent::TokenRevoke { .. } => "warning",
            AuditEvent::SessionClose { .. } => "warning",
            AuditEvent::PermissionDenied { .. } => "warning",
        }
    }

    /// JSON-encoded payload. Callers can inspect the DB with any JSON
    /// tool — the whole point of a security log is that a human can
    /// read it without extra machinery.
    fn payload(&self) -> Result<Vec<u8>, AuditError> {
        let value: serde_json::Value = match self {
            AuditEvent::AuthSuccess { session, jti_hex } => {
                serde_json::json!({ "session": session, "jti": jti_hex })
            }
            AuditEvent::AuthFail { reason } => {
                serde_json::json!({ "reason": reason })
            }
            AuditEvent::TokenRevoke { by_session, revoked_jti_hex } => {
                serde_json::json!({ "by_session": by_session, "revoked_jti": revoked_jti_hex })
            }
            AuditEvent::SessionClose { by_session, closed } => {
                serde_json::json!({ "by_session": by_session, "closed": closed })
            }
            AuditEvent::PermissionDenied { session, method, required } => {
                serde_json::json!({
                    "session": session,
                    "method": method,
                    "required": required,
                })
            }
        };
        serde_json::to_vec(&value).map_err(|e| AuditError::Encode(e.to_string()))
    }
}

/// The audit log handle held by the daemon. `Arc`-friendly clone; the
/// inner mutex is `std::sync::Mutex` (not tokio) because appends are
/// short and don't await.
#[derive(Clone)]
pub struct AuditLog {
    inner: Arc<Mutex<NativeSecureLog>>,
}

impl AuditLog {
    /// Open (or create) the audit database at `path`. The parent
    /// directory is created if missing.
    pub fn open(path: &Path) -> Result<AuditLog, AuditError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AuditError::Backend(format!("mkdir {}: {e}", parent.display())))?;
        }
        let store = SqliteSecureLogStore::open(path)
            .map_err(|e| AuditError::Backend(format!("open sqlite {}: {e}", path.display())))?;
        let encoder = CborEncoder::new();
        let log = NativeSecureLog::new(Box::new(store), Box::new(encoder));
        Ok(AuditLog {
            inner: Arc::new(Mutex::new(log)),
        })
    }

    /// Open an in-memory audit log. Used by tests that don't care
    /// about persistence — hash chaining still works.
    pub fn open_in_memory() -> Result<AuditLog, AuditError> {
        let store = SqliteSecureLogStore::open_in_memory()
            .map_err(|e| AuditError::Backend(format!("open in-memory sqlite: {e}")))?;
        let encoder = CborEncoder::new();
        let log = NativeSecureLog::new(Box::new(store), Box::new(encoder));
        Ok(AuditLog {
            inner: Arc::new(Mutex::new(log)),
        })
    }

    /// Append `event` to the audit stream. Errors are best-effort —
    /// callers log through `record` in dispatch paths where returning
    /// a failure to the client because audit logging fell over would
    /// be worse than the audit gap.
    pub fn record(&self, event: AuditEvent) -> Result<(), AuditError> {
        let payload = event.payload()?;
        let event_type = event.event_type();
        let severity = event.severity();
        let guard = self.inner.lock().expect("audit log mutex poisoned");
        guard
            .append(AUDIT_STREAM, event_type, severity, AUDIT_PRODUCER, &payload)
            .map(|_| ())
            .map_err(|e| AuditError::Backend(e.to_string()))
    }

    /// Number of entries in the audit stream. For tests + admin
    /// tooling that wants to sanity-check volume.
    pub fn count(&self) -> Result<u64, AuditError> {
        let guard = self.inner.lock().expect("audit log mutex poisoned");
        guard
            .head(AUDIT_STREAM)
            .map(|h| h.unwrap_or(0))
            .map_err(|e| AuditError::Backend(e.to_string()))
    }

    /// Verify the hash chain over the whole audit stream. Empty
    /// stream returns `Ok(())`. Tampered stream returns `Err`.
    pub fn verify(&self) -> Result<(), AuditError> {
        let guard = self.inner.lock().expect("audit log mutex poisoned");
        let head = guard
            .head(AUDIT_STREAM)
            .map_err(|e| AuditError::Backend(e.to_string()))?;
        let Some(head) = head else { return Ok(()) };
        guard
            .verify_chain(AUDIT_STREAM, 1, head)
            .map_err(|e| AuditError::Backend(e.to_string()))
    }
}

/// Default on-disk path for the audit DB.
pub fn default_audit_path() -> PathBuf {
    crate::paths::state_home().join("tegmentum").join("audit.db")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_produce_a_verifiable_chain() {
        let log = AuditLog::open_in_memory().unwrap();
        assert_eq!(log.count().unwrap(), 0);
        log.record(AuditEvent::AuthSuccess {
            session: "alice".into(),
            jti_hex: "aa".repeat(16),
        })
        .unwrap();
        log.record(AuditEvent::PermissionDenied {
            session: "alice".into(),
            method: "TokenRevoke".into(),
            required: "admin".into(),
        })
        .unwrap();
        log.record(AuditEvent::AuthFail {
            reason: "expired".into(),
        })
        .unwrap();
        assert_eq!(log.count().unwrap(), 3);
        log.verify().unwrap();
    }

    #[test]
    fn event_type_strings_are_stable() {
        // If any of these change, existing DBs get harder to query.
        // Renames are semver-major — flag them here explicitly.
        assert_eq!(
            AuditEvent::AuthSuccess { session: "s".into(), jti_hex: "".into() }.event_type(),
            "auth.success"
        );
        assert_eq!(
            AuditEvent::AuthFail { reason: "r".into() }.event_type(),
            "auth.fail"
        );
        assert_eq!(
            AuditEvent::TokenRevoke {
                by_session: "s".into(),
                revoked_jti_hex: "".into(),
            }
            .event_type(),
            "token.revoke"
        );
        assert_eq!(
            AuditEvent::SessionClose {
                by_session: "s".into(),
                closed: "".into(),
            }
            .event_type(),
            "session.close"
        );
        assert_eq!(
            AuditEvent::PermissionDenied {
                session: "s".into(),
                method: "m".into(),
                required: "".into(),
            }
            .event_type(),
            "permission.denied"
        );
    }

    #[test]
    fn payload_is_readable_json() {
        let e = AuditEvent::AuthSuccess {
            session: "alice".into(),
            jti_hex: "cafe".into(),
        };
        let bytes = e.payload().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["session"], "alice");
        assert_eq!(v["jti"], "cafe");
    }
}
