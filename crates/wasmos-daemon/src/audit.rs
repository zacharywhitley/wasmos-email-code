//! G4 — daemon-side audit emission per ADR-0016.
//!
//! The runtime bootstrap already vends per-consumer scoped audit
//! sinks (Chronos, capability-authority, `SqlService::execute_call`);
//! this module is the daemon's own producer identity. Every HTTP
//! request the daemon serves lands one [`AuditEvent`] via
//! [`RequestAuditor::record_request`], sealed to the same SecureLog
//! sqlite backend the runtime's sinks use (so audit trails from the
//! HTTP boundary and the internal capability / component / sql
//! layers land in one file for post-hoc correlation).
//!
//! # Wiring
//!
//! Two entry points:
//!
//! - [`RequestAuditor::open_at`] — production path. Opens
//!   [`SecureLogAdapter`] over the operator-designated sqlite file,
//!   composes a [`SecureLogSink`] with the daemon's
//!   [`DAEMON_COMPONENT_ID`] producer identity + the
//!   `{tenant}:audit:wasmos.daemon` stream, and returns the auditor.
//!   The [`crate::server::serve`] boot sequence also mirrors the
//!   operator-supplied path into
//!   [`AUDIT_STORAGE_PATH_ENV_VAR`] so `wasmos_runtime::bootstrap::init`
//!   picks up the same file for its own scoped sinks (see the module
//!   doc §Config wiring — a shared file is the whole point of a
//!   `secure-log` chain).
//!
//! - [`RequestAuditor::from_sink`] — test / composition path. Wraps
//!   any pre-built [`Arc<dyn AuditSink>`] (typically a
//!   [`wasmos_audit::SecureLogSink`] over
//!   [`wasmos_audit::InMemoryBackend`] in tests) so the integration
//!   suite can assert on the captured events without touching
//!   sqlite.
//!
//! # Record shape
//!
//! Every [`RequestAuditRecord`] the caller assembles becomes one
//! [`AuditEvent`] carrying:
//!
//! - `kind = "wasmos.daemon.http.request"` — the ADR-0016 dotted
//!   namespace operators filter on.
//! - `action = "{method} {procedure-or-path}"` — human-readable verb.
//! - `outcome` — derived from `result_kind` via
//!   [`outcome_for_result_kind`] (`"ok"` → Success, anything else →
//!   Failure/Denied).
//! - `subject = principal_wire` — the resolved caller identity
//!   G3's [`crate::auth::authenticate`] planted on the request.
//! - `resource = procedure` — the `<schema>.<procedure>` fully-
//!   qualified name (or `"http.<method>.<path>"` on a non-procedure
//!   request such as `GET /`).
//! - Structured fields (see [`AuditEvent::with_field`]):
//!   `grant-id`, `args-hash` (hex-SHA-256 of the request body — never
//!   the args themselves), `result-kind`, `duration-ns`, `method`,
//!   `path`, `status`.
//!
//! # Tamper-evident chain
//!
//! The daemon does NOT reimplement per-session hash chaining as the
//! historical `wasmos-daemon/src/audit.rs` did. Chain hashing lives
//! one layer down: [`wasmos_audit::SecureLogSink`] composes
//! `secure_log::NativeSecureLog::append`, which stamps
//! `prev_entry_hash` / `entry_hash` into every row. A single stream
//! (`{tenant}:audit:wasmos.daemon`) carries the daemon's whole log;
//! tampering with any earlier row breaks the chain for every later
//! row, and `SecureLog::verify_chain` walks the chain for
//! verification. This is exactly the tamper-evident invariant
//! ADR-0016 §Load-bearing invariants pins to the substrate — the
//! daemon just emits records and trusts the layer that owns the
//! chain.
//!
//! # Fail-closed
//!
//! [`SecureLogSink::record`] panics on backend failure per ADR-0016
//! §Load-bearing invariants #4. The request handler therefore does
//! NOT wrap [`RequestAuditor::record_request`] in `catch_unwind` —
//! a failed audit is a failed request, and axum surfaces the panic
//! as a 500.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use wasmos_audit::{AuditEvent, AuditId, AuditSink, Outcome, SecureLogSink};
use wasmos_audit_boot::{stream_id, AUDIT_STORAGE_PATH_ENV_VAR, DEFAULT_AUDIT_TENANT};
use wasmos_audit_secure_log::SecureLogAdapter;

/// Component-id ADR-0016 §Runtime-attested context reserves for the
/// daemon's HTTP surface. Distinct from the runtime-side identifiers
/// in [`wasmos_runtime::audit_boot`] because the daemon is a separate
/// producer of evidentiary events (the entrypoint the operator hits;
/// runtime consumers observe downstream effects).
pub const DAEMON_COMPONENT_ID: &str = "wasmos.daemon";

/// Fully-qualified `AuditEvent::kind` the daemon stamps on every
/// request record. Operators filter on this to isolate HTTP-boundary
/// events from the internal consumer streams.
pub const REQUEST_EVENT_KIND: &str = "wasmos.daemon.http.request";

/// Re-export the runtime's env-var name so callers wiring the daemon
/// (main, tests) don't have to import `wasmos_runtime` just to name
/// the env var they set.
pub const AUDIT_PATH_ENV_VAR: &str = AUDIT_STORAGE_PATH_ENV_VAR;

/// Everything the request handler assembles per invocation before
/// handing it to [`RequestAuditor::record_request`]. The daemon owns
/// the assembly discipline (compute `args_hash` from the body,
/// stamp `duration_ns` from a `std::time::Instant`, resolve
/// `principal` + `grant_id` from the G3 [`crate::auth::ResolvedToken`]);
/// this struct is the wire between that assembly and the audit
/// substrate.
///
/// Fields are `Cow`-agnostic strings so the caller doesn't have to
/// allocate for the constants they carry (e.g. `"http.GET./"` on
/// the health endpoint). The struct is `#[non_exhaustive]` so v0.2
/// fields (correlation-id, downstream `AuditId` chaining) land
/// without breaking callers.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestAuditRecord {
    /// Wall-clock nanoseconds when the request entered the handler.
    /// The audit substrate stamps its own storage-side timestamp too;
    /// this field lets a caller correlate against their own request
    /// log without a clock-skew hop.
    pub timestamp_ns: u64,
    /// Resolved caller identity — `kind:id` wire form the G3
    /// [`crate::auth::ResolvedToken::principal_wire`] produced.
    /// `"anonymous"` for pre-auth requests (only the health endpoint
    /// today).
    pub principal: String,
    /// Grant-id the bearer token named. `None` on requests the
    /// daemon accepts without a token (health, malformed bearer that
    /// short-circuits before token resolution). Rendered as its
    /// UUIDv7 wire form when present.
    pub grant_id: Option<String>,
    /// `<schema>.<procedure>` on a procedure call; the module doc's
    /// fallback shape (`http.<method>.<path>`) otherwise.
    pub procedure: String,
    /// Hex-encoded SHA-256 of the request body bytes — see
    /// [`hash_args_body`]. Empty string when there is no body (GET).
    pub args_hash: String,
    /// One of `"ok"` / `"error"` / a stable error-code kebab-case
    /// string (`"unauthenticated"`, `"forbidden"`, `"not-found"`,
    /// `"invalid-argument"`, `"conflict"`, `"internal"`, `"bad-request"`).
    /// Distinct from the HTTP `status` (which the operator can
    /// filter on separately) so an auditor can bucket by policy
    /// outcome without pattern-matching status codes.
    pub result_kind: String,
    /// Nanoseconds the request spent inside the handler. Sampled by
    /// the handler via `Instant::elapsed`.
    pub duration_ns: u64,
    /// HTTP method (`"GET"`, `"POST"`, …). Uppercase per RFC 9110.
    pub method: String,
    /// Request path. Query string not included; the daemon's
    /// procedure surface does not consume query strings, and a
    /// future one would land its parameters in the body.
    pub path: String,
    /// HTTP status code the handler returned. Kept as `u16` so a
    /// column filter (`WHERE status = 401`) matches the wire form.
    pub status: u16,
}

/// Auditor handle held by [`crate::server::AppState`]. Wraps the
/// [`Arc<dyn AuditSink>`] the daemon composes at boot; hands every
/// [`RequestAuditRecord`] to that sink via [`AuditEvent::record`].
///
/// # Thread-safety
///
/// `Clone` (cheap Arc clone) so multiple axum handler tasks share
/// the underlying sink without contention. The sink itself is
/// `Send + Sync` per the [`AuditSink`] trait contract.
#[derive(Clone, Debug)]
pub struct RequestAuditor {
    sink: Arc<dyn AuditSink>,
    /// The stream id records land on. Not read by [`record_request`]
    /// (the [`SecureLogSink`] captured this at construction) but
    /// kept for [`Self::stream_id`] introspection in tests + the
    /// boot-log event.
    stream: String,
    /// Storage path this auditor targets, if it opened a file-backed
    /// backend. `None` for the in-memory / test-supplied path.
    /// Exposed via [`Self::storage_path`] for the boot event.
    storage_path: Option<PathBuf>,
}

impl RequestAuditor {
    /// Compose an auditor over an already-built [`Arc<dyn AuditSink>`].
    /// The integration suite uses this with a
    /// [`SecureLogSink`](wasmos_audit::SecureLogSink) over
    /// [`InMemoryBackend`](wasmos_audit::InMemoryBackend) so tests
    /// can assert on captured entries without touching sqlite.
    #[must_use]
    pub fn from_sink(sink: Arc<dyn AuditSink>, stream: impl Into<String>) -> Self {
        Self {
            sink,
            stream: stream.into(),
            storage_path: None,
        }
    }

    /// Production path. Opens a [`SecureLogAdapter`] over `path` and
    /// wraps it in a [`SecureLogSink`] scoped to
    /// `{tenant}:audit:{DAEMON_COMPONENT_ID}` with
    /// `producer = DAEMON_COMPONENT_ID`.
    ///
    /// Parent directory auto-creation is handled by
    /// [`SecureLogAdapter::open`] (which delegates to
    /// `SqliteSecureLogStore::open`). Idempotent — calling twice on
    /// the same path attaches to the same underlying rows.
    ///
    /// `tenant` matches whatever the runtime bootstrap resolved for
    /// its own scoped sinks (typically
    /// [`DEFAULT_AUDIT_TENANT`] = `"default"`) — passing anything
    /// else here would land the daemon's stream in a tenant the
    /// runtime consumers don't share, defeating the "one file for
    /// post-hoc correlation" point.
    ///
    /// # Errors
    ///
    /// Any [`anyhow::Error`] from [`SecureLogAdapter::open`] — path
    /// invalid, sqlite driver failure, migration failure.
    pub fn open_at(path: &Path, tenant: &str) -> anyhow::Result<Self> {
        let adapter = SecureLogAdapter::open(path)
            .map_err(|e| anyhow::anyhow!("open SecureLog at {}: {e}", path.display()))?;
        let stream = stream_id(tenant, DAEMON_COMPONENT_ID);
        let sink = SecureLogSink::new(
            Arc::new(adapter) as Arc<dyn wasmos_audit::SecureLogBackend>,
            tenant.to_string(),
            stream.clone(),
            DAEMON_COMPONENT_ID.to_string(),
        );
        Ok(Self {
            sink: Arc::new(sink),
            stream,
            storage_path: Some(path.to_path_buf()),
        })
    }

    /// Stream identifier this auditor's sink writes to. Used by the
    /// boot-log event so operators can grep the audit sqlite for
    /// exactly this daemon's records.
    #[must_use]
    pub fn stream_id(&self) -> &str {
        &self.stream
    }

    /// Storage path (file-backed sinks only). `None` for the in-
    /// memory / test-supplied composition path.
    #[must_use]
    pub fn storage_path(&self) -> Option<&Path> {
        self.storage_path.as_deref()
    }

    /// Underlying sink handle. Exposed for the handful of test
    /// paths that need a pre-scoped sink for their own follow-on
    /// recording (e.g. asserting a downstream consumer sees the
    /// same handle).
    #[must_use]
    pub fn sink(&self) -> &Arc<dyn AuditSink> {
        &self.sink
    }

    /// Seal one request record to the audit substrate. Returns the
    /// content-addressed [`AuditId`] the underlying secure-log
    /// entry-hash carries, or (for the null-composition test path)
    /// the all-zero id [`NullAuditSink`] fabricates.
    ///
    /// # Panics
    ///
    /// Panics if the underlying backend refuses the append, per
    /// ADR-0016 §Load-bearing invariants #4 fail-closed contract.
    /// This is deliberate — a failed audit is a failed request.
    pub fn record_request(&self, record: &RequestAuditRecord) -> AuditId {
        let outcome = outcome_for_result_kind(&record.result_kind);
        let action = format!(
            "{method} {resource}",
            method = record.method,
            resource = record.procedure
        );
        let mut event = AuditEvent::new(REQUEST_EVENT_KIND, action, outcome)
            .with_subject(record.principal.clone())
            .with_resource(record.procedure.clone())
            .with_field("result-kind", record.result_kind.clone())
            .with_field("duration-ns", record.duration_ns.to_string())
            .with_field("timestamp-ns", record.timestamp_ns.to_string())
            .with_field("method", record.method.clone())
            .with_field("path", record.path.clone())
            .with_field("status", record.status.to_string())
            .with_field("args-hash", record.args_hash.clone());
        if let Some(id) = &record.grant_id {
            event = event.with_field("grant-id", id.clone());
        }
        self.sink.record(event)
    }
}

/// Map a `result_kind` string ("ok" / error-code string) to the
/// ADR-0016 [`Outcome`] the record should carry.
///
/// - `"ok"` → [`Outcome::Success`].
/// - `"unauthenticated"` / `"forbidden"` / `"invalid-token"` →
///   [`Outcome::Denied`] (policy rejected the request).
/// - Anything else → [`Outcome::Failure`] (system-level error,
///   provider-side rejection).
#[must_use]
pub fn outcome_for_result_kind(kind: &str) -> Outcome {
    match kind {
        "ok" => Outcome::Success,
        "unauthenticated" | "forbidden" | "invalid-token" => Outcome::Denied,
        _ => Outcome::Failure,
    }
}

/// SHA-256 of the request body, hex-encoded lower-case. Zero-length
/// input produces the well-known empty-string hash prefix; a caller
/// can `if hash == "e3b0c44298..." { … }` to spot the no-body case
/// without a separate branch.
///
/// The hash — not the args themselves — is what lands on the audit
/// substrate. ADR-0016 §Payload hygiene: sensitive values (tokens,
/// PII in call args) must NEVER be committed to the tamper-evident
/// chain; the hash lets an operator prove after the fact that they
/// have the exact bytes a request carried without the substrate
/// holding those bytes.
#[must_use]
pub fn hash_args_body(body: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body);
    hex::encode(hasher.finalize())
}

/// Default audit-storage path per the G4 spec:
/// `$XDG_STATE_HOME/wasmos-daemon/audit.db` (XDG state-home
/// convention), falling back to `$HOME/.local/state/wasmos-daemon/
/// audit.db`, and finally `./audit.db` when both env vars are unset
/// (headless CI without a HOME).
#[must_use]
pub fn default_audit_path() -> PathBuf {
    let state_home = if let Ok(dir) = std::env::var("XDG_STATE_HOME") {
        PathBuf::from(dir)
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".local").join("state")
    } else {
        PathBuf::from(".")
    };
    state_home.join("wasmos-daemon").join("audit.db")
}

/// Resolve the effective audit-storage path from (env var, CLI arg,
/// XDG default) in that precedence order. Env-var wins so an
/// operator can pin `WASMOS_AUDIT_STORAGE_PATH=/var/lib/…` in a unit
/// file without touching argv; the CLI flag is the runbook default;
/// the XDG fallback covers a bare invocation from a shell.
#[must_use]
pub fn resolve_audit_path(cli: Option<PathBuf>) -> PathBuf {
    if let Ok(env) = std::env::var(AUDIT_PATH_ENV_VAR) {
        let trimmed = env.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(p) = cli {
        return p;
    }
    default_audit_path()
}

/// Publish the resolved audit path via
/// [`AUDIT_PATH_ENV_VAR`](AUDIT_STORAGE_PATH_ENV_VAR) so
/// [`wasmos_runtime::bootstrap::init`]'s call into
/// [`wasmos_runtime::audit_boot::build_audit_wiring`] picks up the
/// same file the daemon will open. Quiets the runtime's
/// `no [audit].storage_path configured` WARN on boot; the other
/// three NullAuditSink WARNs (capability-authority, component-manager,
/// SqlService) fire from constructors that don't currently accept a
/// sink parameter — see the crate docstring §G4 §Known follow-ups.
///
/// Uses `set_var` (unsafe on stable Rust >= 1.80) because the daemon
/// only calls this on the single-threaded startup path before
/// `bootstrap::init` awaits.
pub fn publish_audit_path_env(path: &Path) {
    // SAFETY: called from the single-threaded boot sequence before
    // tokio spawns any worker threads and before bootstrap::init
    // spawns any tasks — no concurrent readers of the environment.
    unsafe {
        std::env::set_var(AUDIT_PATH_ENV_VAR, path);
    }
}

/// Convenience — the well-known tenant string the runtime bootstrap
/// resolves via [`wasmos_runtime::audit_boot::load_audit_tenant`]
/// when neither the config body nor the [`WASMOS_AUDIT_TENANT`] env
/// var name one. Kept here as a re-export so daemon callers stay on
/// one import path.
///
/// [`WASMOS_AUDIT_TENANT`]: wasmos_runtime::audit_boot::AUDIT_TENANT_ENV_VAR
pub const DEFAULT_TENANT: &str = DEFAULT_AUDIT_TENANT;

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_audit::{InMemoryBackend, SecureLogBackend};

    fn sample_record() -> RequestAuditRecord {
        RequestAuditRecord {
            timestamp_ns: 1_700_000_000_000_000_000,
            principal: "user:alice".into(),
            grant_id: Some("01912345-6789-7abc-def0-1234567890ab".into()),
            procedure: "wasmos.components.list".into(),
            args_hash: hash_args_body(b"{\"args\":[]}"),
            result_kind: "ok".into(),
            duration_ns: 1_234_567,
            method: "POST".into(),
            path: "/procedures/wasmos.components.list".into(),
            status: 200,
        }
    }

    #[test]
    fn hash_args_body_zero_length_matches_empty_sha256() {
        // Well-known SHA-256 of the empty byte string; used to
        // catch a case where the hasher is being fed a placeholder
        // rather than the actual (empty) body.
        assert_eq!(
            hash_args_body(&[]),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        );
    }

    #[test]
    fn hash_args_body_is_stable() {
        // Repeatable — same input, same output, no salt.
        let a = hash_args_body(b"{\"args\":[1,2,3]}");
        let b = hash_args_body(b"{\"args\":[1,2,3]}");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64); // hex-encoded SHA-256
    }

    #[test]
    fn outcome_for_result_kind_matches_taxonomy() {
        assert_eq!(outcome_for_result_kind("ok"), Outcome::Success);
        assert_eq!(outcome_for_result_kind("unauthenticated"), Outcome::Denied);
        assert_eq!(outcome_for_result_kind("forbidden"), Outcome::Denied);
        assert_eq!(outcome_for_result_kind("invalid-token"), Outcome::Denied);
        assert_eq!(outcome_for_result_kind("internal"), Outcome::Failure);
        assert_eq!(outcome_for_result_kind("not-found"), Outcome::Failure);
        assert_eq!(outcome_for_result_kind("conflict"), Outcome::Failure);
    }

    #[test]
    fn default_audit_path_ends_with_wasmos_daemon_audit_db() {
        // Regardless of $XDG_STATE_HOME / $HOME / cwd, the returned
        // path must terminate with `wasmos-daemon/audit.db` — the
        // resolve helper composes that suffix onto the state-home
        // root deterministically.
        let path = default_audit_path();
        assert!(
            path.ends_with("wasmos-daemon/audit.db"),
            "unexpected default path: {}",
            path.display(),
        );
    }

    // NOTE — precedence between (env var, CLI arg, default) is
    // asserted end-to-end in `tests/audit.rs`; a unit test would
    // have to race with the concurrent test harness on the shared
    // process env, and env-manipulation tests don't compose safely
    // with cargo's default parallel test runner.

    #[test]
    fn from_sink_records_event_carrying_expected_fields() {
        // In-memory backend captures every append so we can assert
        // on the exact shape the sink composes.
        let backend = Arc::new(InMemoryBackend::new());
        let sink = SecureLogSink::new(
            Arc::clone(&backend) as Arc<dyn SecureLogBackend>,
            "default".to_string(),
            stream_id("default", DAEMON_COMPONENT_ID),
            DAEMON_COMPONENT_ID.to_string(),
        );
        let auditor =
            RequestAuditor::from_sink(Arc::new(sink), stream_id("default", DAEMON_COMPONENT_ID));
        let record = sample_record();
        let id = auditor.record_request(&record);
        assert_eq!(id.len(), 32);
        let entries = backend.entries();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.event_type, REQUEST_EVENT_KIND);
        assert_eq!(entry.stream_id, "default:audit:wasmos.daemon");
        assert_eq!(entry.producer, DAEMON_COMPONENT_ID);
        // Payload is CBOR; grep for a few known field values / keys
        // rather than decoding the envelope inline here.
        assert!(
            entry.payload.windows(9).any(|w| w == b"args-hash"),
            "args-hash key must be stamped into the CBOR payload",
        );
        assert!(
            entry
                .payload
                .windows(record.args_hash.len())
                .any(|w| w == record.args_hash.as_bytes()),
            "args-hash VALUE must appear verbatim in the CBOR payload",
        );
        assert!(
            entry.payload.windows(10).any(|w| w == b"user:alice"),
            "subject principal must appear in the CBOR payload",
        );
    }

    #[test]
    fn stream_id_matches_adr0016_shape() {
        assert_eq!(
            stream_id(DEFAULT_TENANT, DAEMON_COMPONENT_ID),
            "default:audit:wasmos.daemon",
        );
    }
}
