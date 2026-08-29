//! Bootstrap-side integration for the audit sink — ADR-0016 Phase 3
//! (runtime tenant/stream binding).
//!
//! This module lives on the `wasmos-runtime` side of the
//! runtime → wasmos-audit arrow so [`crate::bootstrap::init`] can:
//!
//! 1. Read the operator-declared audit-storage path + tenant out of
//!    the selected [`SystemConfiguration`] body (with env-var
//!    fallbacks matching the sibling `chronos_boot` /
//!    `capability_authority_boot` modules).
//! 2. Construct the process-wide `Arc<dyn AuditSink>` — today
//!    always a [`NullAuditSink`] because the CBOR + secure-log
//!    provider (`SecureLogSink`, Phase 2b) hasn't landed. When it
//!    does the branch under [`build_audit_wiring`] flips to
//!    constructing that concrete sink instead — this module is the
//!    only site that has to change.
//! 3. Vend a scoped [`Arc<dyn AuditSink>`] per consumer via
//!    [`scoped_sink`], each carrying the consumer's component-id
//!    baked into the [`ScopedAuditSink::producer`] field so a
//!    downstream `record(...)` call stamps the runtime-attested
//!    identity onto every event.
//!
//! # Config surface
//!
//! Under the selected configuration-provider's JSON body:
//!
//! ```json
//! {
//!   "audit": {
//!     "storage_path": "/var/lib/wasmos/audit.sqlite3",
//!     "tenant": "default"
//!   }
//! }
//! ```
//!
//! Both keys are optional. `audit.storage_path` absent →
//! [`NullAuditSink`] with a "no configured backend" warning. Present
//! → still [`NullAuditSink`] today (Phase 2b `SecureLogSink` not yet
//! wired) with a distinct "provider pending" warning. `audit.tenant`
//! absent → [`DEFAULT_AUDIT_TENANT`] (`"default"`).
//!
//! Env-var overrides (mirror the `chronos_boot` /
//! `capability_authority_boot` pattern):
//!
//! - [`AUDIT_STORAGE_PATH_ENV_VAR`] (`WASMOS_AUDIT_STORAGE_PATH`) —
//!   picks up when the config body doesn't carry
//!   `audit.storage_path`.
//! - [`AUDIT_TENANT_ENV_VAR`] (`WASMOS_AUDIT_TENANT`) — picks up
//!   when the config body doesn't carry `audit.tenant`.
//!
//! Config-body wins over env vars when both are present, matching
//! the "declared policy" precedence
//! [`crate::capability_authority_boot::load_enforce_flag`] uses.
//!
//! # Tenant / stream mapping policy
//!
//! One [`AuditSink`] per consumer per tenant, keyed by:
//!
//! ```text
//! stream-id = "{tenant}:audit:{component-id}"
//! ```
//!
//! e.g. `default:audit:wasmos.chronos`,
//! `default:audit:wasmos.capabilities`,
//! `default:audit:wasmos.sql-service`. See [`stream_id`] for the
//! formatter. Component-id is the well-known dotted-namespace
//! identifier ADR-0016 §Runtime-attested context reserves for the
//! `producer` field (also stamped onto each record via
//! [`ScopedAuditSink`]).
//!
//! # Consumers
//!
//! One [`AuditSink`] per component identity is vended via
//! [`scoped_sink`] — each carries the component-id as its `producer`
//! and (with a real backend) an ADR-0016 `{tenant}:audit:{component-id}`
//! stream:
//!
//! | Component id                          | Emitter                            |
//! |---------------------------------------|------------------------------------|
//! | [`CHRONOS_COMPONENT_ID`]              | `wasmos-chronos` — job lifecycle   |
//! | [`CAPABILITY_AUTHORITY_COMPONENT_ID`] | `wasmos-capability-authority` — grant/revoke/sweep lifecycle |
//! | [`COMPONENT_MANAGER_COMPONENT_ID`]    | `wasmos-component-manager` — load/unload lifecycle |
//! | [`SQL_SERVICE_COMPONENT_ID`]          | `SqlService::execute_call` — central-check denials |
//!
//! Rationale:
//!
//! - Per-component streams make operator queries trivial ("show me
//!   every Chronos event this hour" = one stream scan).
//! - Interleaving different subsystems' audit trails on one stream
//!   makes ordering ambiguous when two subsystems commit
//!   concurrently — auditors would have to reconstruct causality
//!   from timestamps that carry no cross-stream happens-before
//!   guarantee.
//! - Stream cardinality stays bounded by (registered components)
//!   × (tenants); each stream's growth is bounded by that
//!   subsystem's event rate rather than the aggregate across every
//!   subsystem. Retention policies + compaction target one stream
//!   at a time.
//!
//! **Rejected alternative** — one shared stream per tenant. Would
//! collapse the cardinality bound to just tenants, but pays for it
//! with interleaved events across every subsystem in one log,
//! which prevents independent retention (Chronos audit might need
//! 90-day retention; cap-authority audit 7-year regulatory) and
//! makes single-subsystem replay expensive (scan the whole stream,
//! filter by producer).
//!
//! Reconciliation with Phase 2b's `SecureLogSink`: today the
//! `producer` is stamped as an [`Field`] on the [`AuditEvent`]
//! before delegation (see [`ScopedAuditSink`]). Once
//! `SecureLogSink` lands it can either honor that Field (idempotent
//! double-stamp) or read the producer identity from its own
//! construction context and derive `stream-id` at seal time via
//! [`stream_id`]. The wrapper stays in front regardless — the
//! trait shape doesn't require it, but keeping the identity on the
//! event lets in-process consumers observe the same value the
//! `secure-log:log/log.append` call records.
//!
//! # Deferred
//!
//! - **`SecureLogSink`** (Phase 2b) — the CBOR-canonicalizing
//!   provider that lands `wasmos-audit-cbor-v1`-tagged
//!   `secure-log:log/log.append` calls. Runs on a parallel branch;
//!   when it merges the [`build_audit_wiring`] branch that logs
//!   "provider pending" flips to constructing `SecureLogSink` from
//!   the path we already parsed.
//! - **Per-tenant multiplexing.** Today [`load_audit_tenant`]
//!   returns a single tenant string for the whole system. Multi-
//!   tenant deployments will need a per-caller tenant resolution
//!   (probably driven by the same principal a CALL runs under),
//!   plus a stream-id memoizing cache. Out of Phase 3's scope.
//! - **Chronos + capability-authority consumption.** Phases 4 + 5
//!   own the `Arc<dyn AuditSink>` consumption inside those crates.
//!   Phase 3 only exposes the handles via
//!   [`crate::bootstrap::System::chronos_audit_sink`] +
//!   [`crate::bootstrap::System::authority_audit_sink`].
//!
//! [`Field`]: wasmos_audit::Field
//! [`AuditEvent`]: wasmos_audit::AuditEvent

use std::sync::Arc;

use wasmos_audit::{AuditSink, NullAuditSink, ScopedAuditSink, SecureLogBackend, SecureLogSink};

use wasmos_audit_secure_log::SecureLogAdapter;

/// Env var carrying the audit-substrate storage path when the
/// configuration-provider body does not carry `audit.storage_path`.
/// Mirrors the [`chronos_boot`](crate::chronos_boot) precedent for
/// the same escape hatch.
pub const AUDIT_STORAGE_PATH_ENV_VAR: &str = "WASMOS_AUDIT_STORAGE_PATH";

/// Env var carrying the audit tenant when the configuration-
/// provider body does not carry `audit.tenant`.
pub const AUDIT_TENANT_ENV_VAR: &str = "WASMOS_AUDIT_TENANT";

/// Fallback tenant when neither the config body nor the env var
/// name one. Single-tenant deployments never need to think about
/// this string; multi-tenant deployments will grow their own
/// per-caller resolution (see module doc §Deferred).
pub const DEFAULT_AUDIT_TENANT: &str = "default";

/// Component-id ADR-0016 §Runtime-attested context reserves for
/// Chronos audit records. Matches the `wasmos.chronos.*` schema
/// prefix Chronos already uses for its procedure + projection
/// surfaces so operator queries against the audit stream reuse the
/// same identifier vocabulary.
pub const CHRONOS_COMPONENT_ID: &str = "wasmos.chronos";

/// Component-id ADR-0016 §Runtime-attested context reserves for
/// capability-authority audit records. Matches the
/// `wasmos.capabilities.*` schema prefix the authority uses (see
/// `wasmos_capability_authority::authority::SCHEMA`).
pub const CAPABILITY_AUTHORITY_COMPONENT_ID: &str = "wasmos.capabilities";

/// Component-id ADR-0016 §Runtime-attested context reserves for
/// component-manager audit records — `load` / `unload` lifecycle
/// mutations. Matches the `wasmos.components.*` schema + event
/// prefix the manager uses (see
/// `wasmos_component_manager::provider::SCHEMA` +
/// `wasmos.components.component.{load,remove}`).
pub const COMPONENT_MANAGER_COMPONENT_ID: &str = "wasmos.components";

/// Component-id ADR-0016 §Runtime-attested context reserves for
/// `SqlService`'s central capability-check denials. Distinct from
/// [`CAPABILITY_AUTHORITY_COMPONENT_ID`]: the authority produces
/// grant/revoke/sweep records against the grant lifecycle, whereas
/// this producer identity is stamped on the denial event emitted at
/// the CALL dispatch surface (`SqlService::execute_call`) — the one
/// evidentiary event no provider can emit because it precedes any
/// provider dispatch. Value matches the `wasmos.sql-service.*` event
/// `kind` prefix so operator queries reuse the same identifier
/// vocabulary.
pub const SQL_SERVICE_COMPONENT_ID: &str = "wasmos.sql-service";

/// Format the ADR-0016 Phase-3 stream identifier for
/// `(tenant, component-id)`. `"{tenant}:audit:{component-id}"`.
///
/// See the module doc for the mapping policy rationale + the
/// rejected shared-stream alternative.
#[must_use]
pub fn stream_id(tenant: &str, component_id: &str) -> String {
    format!("{tenant}:audit:{component_id}")
}

/// Extract the `audit.storage_path` string out of a configuration-
/// provider JSON body when present.
///
/// Returns `None` when the body is not `application/json`, is not
/// parseable JSON, the key is absent, the value is not a string,
/// or the value is empty/whitespace-only (empty strings collapse
/// to `None` so an operator can blank the key without the caller
/// having to double-check — same convention
/// [`crate::chronos_boot::load_chronos_storage_path`] follows).
#[must_use]
pub fn parse_storage_path_from_body(body: &[u8], content_type: &str) -> Option<String> {
    if content_type != "application/json" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let raw = value.get("audit")?.get("storage_path")?.as_str()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Extract the `audit.tenant` string out of a configuration-
/// provider JSON body when present. Empty/whitespace collapses to
/// `None`.
#[must_use]
pub fn parse_tenant_from_body(body: &[u8], content_type: &str) -> Option<String> {
    if content_type != "application/json" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let raw = value.get("audit")?.get("tenant")?.as_str()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read the [`AUDIT_STORAGE_PATH_ENV_VAR`] env var; empty /
/// whitespace-only values collapse to `None`.
#[must_use]
pub fn parse_storage_path_from_env() -> Option<String> {
    let raw = std::env::var(AUDIT_STORAGE_PATH_ENV_VAR).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read the [`AUDIT_TENANT_ENV_VAR`] env var; empty / whitespace-
/// only values collapse to `None`.
#[must_use]
pub fn parse_tenant_from_env() -> Option<String> {
    let raw = std::env::var(AUDIT_TENANT_ENV_VAR).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Resolve the audit storage path from a configuration body +
/// content-type pair. Same body-then-env preference order the
/// SystemConfiguration-taking wrapper in `wasmos-runtime` follows,
/// but with no wasmos-runtime coupling.
///
/// Preference order:
///
/// 1. Configuration-provider body via [`parse_storage_path_from_body`].
/// 2. Env var via [`parse_storage_path_from_env`].
/// 3. `None` — no configured backend; caller bootstrap falls back to
///    [`NullAuditSink`].
#[must_use]
pub fn resolve_audit_storage_path(body: &[u8], content_type: &str) -> Option<String> {
    parse_storage_path_from_body(body, content_type).or_else(parse_storage_path_from_env)
}

/// Resolve the audit tenant string from a configuration body +
/// content-type pair. Always returns a non-empty string —
/// [`DEFAULT_AUDIT_TENANT`] when neither source names one.
#[must_use]
pub fn resolve_audit_tenant(body: &[u8], content_type: &str) -> String {
    parse_tenant_from_body(body, content_type)
        .or_else(parse_tenant_from_env)
        .unwrap_or_else(|| DEFAULT_AUDIT_TENANT.to_string())
}

/// Why bootstrap ended up with a specific audit-sink shape on this
/// boot. Distinct arms so the boot event's payload records the
/// drift an operator sees in the log; each is a distinct
/// operational state that ops runbooks branch on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditSinkSource {
    /// `audit.storage_path` was absent — permissive boot on
    /// operator's choice. `NullAuditSink` wired with a warning.
    NullNoConfig,
    /// `audit.storage_path` was present and the SQLite-backed
    /// `SecureLogSink` opened successfully. Real evidentiary
    /// events flow. Per-consumer sinks handed out by
    /// [`scoped_sink`] are `SecureLogSink` instances bound to
    /// `{tenant}:audit:{component-id}`.
    SecureLogSqlite,
    /// `audit.storage_path` was present but opening the
    /// SQLite-backed [`SecureLogAdapter`](crate::audit_secure_log::SecureLogAdapter)
    /// failed (bad path, sqlite driver failure, migration failure).
    /// `NullAuditSink` wired with an operator-visible warning
    /// naming the underlying error; a follow-up commit is expected
    /// to reconfigure and reboot.
    NullSecureLogInitFailed(String),
}

impl AuditSinkSource {
    /// Short label suitable for a boot-event payload.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::NullNoConfig => "null-no-config",
            Self::SecureLogSqlite => "secure-log-sqlite",
            Self::NullSecureLogInitFailed(_) => "null-secure-log-init-failed",
        }
    }
}

/// Aggregate returned by [`build_audit_wiring`] — the base sink
/// (shared across every consumer's scope), the tenant + storage
/// path decisions the runtime resolved, and the source label the
/// boot event reads.
pub struct AuditWiring {
    /// Base sink handed out when the runtime has no
    /// per-consumer-stream backend. On [`AuditSinkSource::NullNoConfig`]
    /// and [`AuditSinkSource::NullSecureLogInitFailed`] this is a
    /// live [`NullAuditSink`] and [`scoped_sink`] returns a
    /// [`ScopedAuditSink`] over it (the pre-adapter shape). On
    /// [`AuditSinkSource::SecureLogSqlite`] this is a
    /// [`NullAuditSink`] placeholder — real consumers get a live
    /// [`SecureLogSink`] via [`scoped_sink`], which uses
    /// [`AuditWiring::backend`] instead.
    pub base_sink: Arc<dyn AuditSink>,
    /// When present, [`scoped_sink`] constructs a per-consumer
    /// [`SecureLogSink`] bound to `{tenant}:audit:{component_id}`
    /// over this shared backend. Absent when audit is running in
    /// permissive null-sink mode (either by config or because the
    /// backend failed to open).
    pub backend: Option<Arc<dyn SecureLogBackend>>,
    /// Resolved tenant string (never empty — falls back to
    /// [`DEFAULT_AUDIT_TENANT`]).
    pub tenant: String,
    /// Configured storage path, or `None` when the operator has
    /// not designated a backend.
    pub storage_path: Option<String>,
    /// Why we ended up with this sink shape. Feeds the boot
    /// event's payload.
    pub source: AuditSinkSource,
}

/// Construct the process-wide [`AuditWiring`] from the selected
/// configuration.
///
/// - No `[audit].storage_path`: wires [`NullAuditSink`] with a
///   warning. Permissive boot; audit records are discarded.
/// - `[audit].storage_path` present + [`SecureLogAdapter::open`]
///   succeeds: wires the shared adapter into `backend`; per-
///   consumer sinks handed out by [`scoped_sink`] are real
///   [`SecureLogSink`] instances bound to
///   `{tenant}:audit:{component-id}`.
/// - `[audit].storage_path` present + open fails: falls back to
///   [`NullAuditSink`] with an operator-visible warning naming
///   the underlying error; the boot event carries
///   [`AuditSinkSource::NullSecureLogInitFailed`] so ops can
///   detect the drift without grepping logs.
///
/// # Panics
///
/// Never — every error branch degrades to a [`NullAuditSink`]. A
/// production deployment that requires audit sealing MUST monitor
/// the [`AuditSinkSource`] variant emitted in the boot event and
/// refuse to serve on `Null*` after a warm-up grace period.
///
/// Takes primitive-typed inputs (tenant string + optional storage
/// path) rather than a `&SystemConfiguration` so this crate stays
/// wasmtime-free. Wasmos-runtime's audit_boot shim wraps this fn
/// with a `SystemConfiguration`-taking `build_audit_wiring(cfg)`
/// convenience helper that extracts + forwards.
#[must_use]
pub fn build_audit_wiring_from_parts(
    tenant: String,
    storage_path: Option<String>,
) -> AuditWiring {
    let (base_sink, backend, source): (
        Arc<dyn AuditSink>,
        Option<Arc<dyn SecureLogBackend>>,
        AuditSinkSource,
    ) = match &storage_path {
        Some(path) => match SecureLogAdapter::open(path) {
            Ok(adapter) => {
                log::info!(
                    "audit: opened SecureLog SQLite backend at {path}. \
                     Per-consumer streams: {tenant}:audit:<component-id>. \
                     (ADR-0016)",
                    tenant = tenant,
                );
                (
                    // Base sink is unused on this branch — scoped_sink
                    // constructs per-consumer SecureLogSink instances
                    // over `backend`. NullAuditSink is a safe
                    // placeholder for any caller that reads base_sink
                    // directly (they get a WARN + a discarded record,
                    // matching the pre-adapter shape).
                    Arc::new(NullAuditSink::new()),
                    Some(Arc::new(adapter) as Arc<dyn SecureLogBackend>),
                    AuditSinkSource::SecureLogSqlite,
                )
            }
            Err(e) => {
                let msg = e.to_string();
                log::warn!(
                    "audit: [audit].storage_path = {path} configured but \
                     SecureLogAdapter open failed: {msg}. Falling back to \
                     NullAuditSink. Audit records will be discarded until \
                     the operator resolves the storage-path issue and \
                     reboots. (ADR-0016)"
                );
                (
                    Arc::new(NullAuditSink::new()),
                    None,
                    AuditSinkSource::NullSecureLogInitFailed(msg),
                )
            }
        },
        None => {
            log::warn!(
                "audit: no [audit].storage_path configured, using \
                 NullAuditSink. Audit records will be discarded. Set \
                 audit.storage_path in the configuration provider or \
                 export {AUDIT_STORAGE_PATH_ENV_VAR} to designate a \
                 backend. (ADR-0016)"
            );
            (
                Arc::new(NullAuditSink::new()),
                None,
                AuditSinkSource::NullNoConfig,
            )
        }
    };
    AuditWiring {
        base_sink,
        backend,
        tenant,
        storage_path,
        source,
    }
}

/// Vend a per-consumer [`Arc<dyn AuditSink>`] scoped to
/// `component_id`. The returned sink stamps `producer =
/// component_id` on every event before delegating to the shared
/// base sink from `wiring` (see [`ScopedAuditSink`]).
///
/// The full ADR-0016 stream identifier is
/// `{wiring.tenant}:audit:{component_id}` — computed via
/// [`stream_id`] when a caller needs it (e.g. Phase 2b's
/// `SecureLogSink` deriving the `secure-log:log` stream name).
#[must_use]
pub fn scoped_sink(wiring: &AuditWiring, component_id: &str) -> Arc<dyn AuditSink> {
    match &wiring.backend {
        // Real SecureLog backend configured — hand out a live
        // per-consumer SecureLogSink bound to the ADR-0016
        // {tenant}:audit:{component-id} stream. The producer field
        // is the same component-id, so ScopedAuditSink is
        // unnecessary here (SecureLogSink stamps producer itself
        // from its constructor argument). The blanket
        // `impl SecureLogBackend for Arc<T>` in wasmos-audit lets
        // multiple sinks share a single backend handle without
        // moving the concrete backend into each sink.
        Some(backend) => Arc::new(SecureLogSink::new(
            Arc::clone(backend),
            wiring.tenant.clone(),
            stream_id(&wiring.tenant, component_id),
            component_id.to_string(),
        )),
        // No backend — wrap the shared NullAuditSink in a
        // ScopedAuditSink for producer-field consistency with the
        // real-backend branch. Records are discarded either way,
        // but the wrapper keeps the emitted `producer` shape
        // stable across boot modes for any downstream that
        // reflects on it.
        None => Arc::new(ScopedAuditSink::new(
            Arc::clone(&wiring.base_sink),
            component_id.to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_audit::{AuditEvent, Outcome};

    // Phase 5.1b extraction: tests now use the primitive-taking
    // API directly (body: &[u8], content_type: &str,
    // storage_path: Option<String>). The SystemConfiguration-
    // taking wrapper in wasmos-runtime's audit_boot shim gets
    // covered by that crate's own tests + tests/audit_e2e_seal_and_read.

    fn body(s: &str) -> Vec<u8> { s.as_bytes().to_vec() }

    #[test]
    fn stream_id_formats_as_expected() {
        assert_eq!(
            stream_id("default", CHRONOS_COMPONENT_ID),
            "default:audit:wasmos.chronos"
        );
        assert_eq!(
            stream_id("acme-prod", CAPABILITY_AUTHORITY_COMPONENT_ID),
            "acme-prod:audit:wasmos.capabilities"
        );
    }

    #[test]
    fn storage_path_absent_is_none() {
        assert!(
            resolve_audit_storage_path(
                &body(r#"{"metadata":{"profile":"default"}}"#),
                "application/json",
            )
            .is_none()
        );
    }

    #[test]
    fn storage_path_present_is_some() {
        assert_eq!(
            resolve_audit_storage_path(
                &body(r#"{"audit":{"storage_path":"/tmp/audit.sqlite"}}"#),
                "application/json",
            )
            .as_deref(),
            Some("/tmp/audit.sqlite")
        );
    }

    #[test]
    fn storage_path_non_json_body_is_none() {
        assert!(resolve_audit_storage_path(&body("anything"), "application/x-recovery").is_none());
    }

    #[test]
    fn storage_path_empty_string_collapses_to_none() {
        assert!(
            resolve_audit_storage_path(
                &body(r#"{"audit":{"storage_path":"   "}}"#),
                "application/json",
            )
            .is_none()
        );
    }

    #[test]
    fn tenant_absent_defaults() {
        assert_eq!(
            resolve_audit_tenant(&body(r#"{"metadata":{}}"#), "application/json"),
            DEFAULT_AUDIT_TENANT
        );
    }

    #[test]
    fn tenant_present_wins() {
        assert_eq!(
            resolve_audit_tenant(
                &body(r#"{"audit":{"tenant":"acme-prod"}}"#),
                "application/json",
            ),
            "acme-prod"
        );
    }

    #[test]
    fn build_audit_wiring_without_storage_path_wires_null_no_config() {
        let wiring = build_audit_wiring_from_parts(DEFAULT_AUDIT_TENANT.to_string(), None);
        assert_eq!(wiring.source, AuditSinkSource::NullNoConfig);
        assert!(wiring.storage_path.is_none());
        assert_eq!(wiring.tenant, DEFAULT_AUDIT_TENANT);
        // Sanity: base sink is a live NullAuditSink — record returns
        // the 32-zero-byte id shape.
        let id = wiring
            .base_sink
            .record(AuditEvent::new("k", "a", Outcome::Success));
        assert_eq!(id, vec![0u8; 32]);
    }

    #[test]
    fn build_audit_wiring_with_storage_path_wires_secure_log_sqlite() {
        // Use tempdir + the fresh path so we exercise the real
        // SecureLogAdapter::open path (creates parent, runs
        // migrations) rather than colliding with a stale file.
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("audit.sqlite3");
        let wiring = build_audit_wiring_from_parts(
            "acme".to_string(),
            Some(path.display().to_string()),
        );
        assert_eq!(wiring.source, AuditSinkSource::SecureLogSqlite);
        assert!(wiring.backend.is_some(), "backend must be present");
        assert_eq!(wiring.storage_path.as_deref(), Some(path.to_str().unwrap()));
        assert_eq!(wiring.tenant, "acme");
    }

    #[test]
    fn build_audit_wiring_with_bad_storage_path_falls_back_to_null_init_failed() {
        // Path with a nonexistent, unwritable parent chain the
        // sqlite driver cannot create. The adapter reports the
        // underlying error and audit degrades to NullAuditSink so
        // boot still succeeds — operators watch the source label
        // on the boot event.
        let wiring = build_audit_wiring_from_parts(
            DEFAULT_AUDIT_TENANT.to_string(),
            Some("/nonexistent-root-only-dir/wasmos-audit-should-fail/audit.sqlite3".to_string()),
        );
        assert!(matches!(
            wiring.source,
            AuditSinkSource::NullSecureLogInitFailed(_)
        ));
        assert!(wiring.backend.is_none());
        // The label the boot event carries is the stable variant
        // string, not the underlying error text.
        assert_eq!(wiring.source.label(), "null-secure-log-init-failed");
    }

    #[test]
    fn scoped_sink_with_backend_records_through_to_secure_log() {
        // End-to-end: build the wiring against a real in-memory
        // SqliteSecureLogStore (via a tempdir file — the adapter's
        // open uses on-disk sqlite by way of SqliteSecureLogStore::open),
        // then call record and assert we got a 32-byte content-
        // addressed id back (all-zero is only produced by
        // NullAuditSink).
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("audit.sqlite3");
        let wiring = build_audit_wiring_from_parts(
            DEFAULT_AUDIT_TENANT.to_string(),
            Some(path.display().to_string()),
        );
        let sink = scoped_sink(&wiring, CHRONOS_COMPONENT_ID);
        let id = sink.record(
            AuditEvent::new("wasmos.chronos.job.create", "create-job", Outcome::Success)
                .with_field("job-id", "test"),
        );
        assert_eq!(id.len(), 32, "SHA-256 entry_hash length");
        assert_ne!(id, vec![0u8; 32], "must not be NullAuditSink zeros");
    }

    #[test]
    fn scoped_sink_captures_component_id_as_producer() {
        let wiring = build_audit_wiring_from_parts(DEFAULT_AUDIT_TENANT.to_string(), None);
        // We can only observe the stamping indirectly (base sink is
        // NullAuditSink which discards). The ScopedAuditSink's own
        // unit tests in wasmos-audit cover the field-append shape;
        // here we just verify that the arm returns a live sink that
        // accepts a record() call without panicking.
        let chronos_sink = scoped_sink(&wiring, CHRONOS_COMPONENT_ID);
        let authority_sink = scoped_sink(&wiring, CAPABILITY_AUTHORITY_COMPONENT_ID);
        let _ = chronos_sink.record(AuditEvent::new("k", "a", Outcome::Success));
        let _ = authority_sink.record(AuditEvent::new("k", "a", Outcome::Success));
    }

    #[test]
    fn audit_sink_source_label_is_stable() {
        assert_eq!(AuditSinkSource::NullNoConfig.label(), "null-no-config");
        assert_eq!(AuditSinkSource::SecureLogSqlite.label(), "secure-log-sqlite");
        assert_eq!(
            AuditSinkSource::NullSecureLogInitFailed("any".into()).label(),
            "null-secure-log-init-failed"
        );
    }
}
