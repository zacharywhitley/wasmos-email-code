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
//! `default:audit:wasmos.capabilities`. See [`stream_id`] for the
//! formatter. Component-id is the well-known dotted-namespace
//! identifier ADR-0016 §Runtime-attested context reserves for the
//! `producer` field (also stamped onto each record via
//! [`ScopedAuditSink`]).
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

use wasmos_audit::{AuditSink, NullAuditSink, ScopedAuditSink};

use crate::configuration::SystemConfiguration;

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

/// Resolve the audit storage path for a given [`SystemConfiguration`].
///
/// Preference order (matches [`crate::capability_authority_boot::load_enforce_flag`]):
///
/// 1. Configuration-provider body via [`parse_storage_path_from_body`].
/// 2. Env var via [`parse_storage_path_from_env`].
/// 3. `None` — no configured backend; bootstrap falls back to
///    [`NullAuditSink`].
#[must_use]
pub fn load_audit_storage_path(cfg: &SystemConfiguration) -> Option<String> {
    parse_storage_path_from_body(&cfg.body, &cfg.body_content_type)
        .or_else(parse_storage_path_from_env)
}

/// Resolve the audit tenant string for a given
/// [`SystemConfiguration`]. Always returns a non-empty string —
/// [`DEFAULT_AUDIT_TENANT`] when neither source names one.
#[must_use]
pub fn load_audit_tenant(cfg: &SystemConfiguration) -> String {
    parse_tenant_from_body(&cfg.body, &cfg.body_content_type)
        .or_else(parse_tenant_from_env)
        .unwrap_or_else(|| DEFAULT_AUDIT_TENANT.to_string())
}

/// Why bootstrap ended up with a [`NullAuditSink`] on this boot.
/// Distinct arms so the boot event's payload records the drift an
/// operator sees in the log ("provider pending" is a temporary
/// state until Phase 2b lands; "no config" is an operator-owned
/// permissive-boot posture).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditSinkSource {
    /// `audit.storage_path` was absent — permissive boot on
    /// operator's choice. NullAuditSink wired with a warning.
    NullNoConfig,
    /// `audit.storage_path` was present but Phase 2b's
    /// `SecureLogSink` isn't wired yet. NullAuditSink is a stand-in
    /// until the provider lands; the warning names the deferral.
    NullSecureLogPending,
}

impl AuditSinkSource {
    /// Short label suitable for a boot-event payload.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::NullNoConfig => "null-no-config",
            Self::NullSecureLogPending => "null-secure-log-pending",
        }
    }
}

/// Aggregate returned by [`build_audit_wiring`] — the base sink
/// (shared across every consumer's scope), the tenant + storage
/// path decisions the runtime resolved, and the source label the
/// boot event reads.
pub struct AuditWiring {
    /// Base sink handed to every [`ScopedAuditSink`] the runtime
    /// vends via [`scoped_sink`]. Shared across consumers — the
    /// per-consumer producer stamping happens in the scope wrapper
    /// so the underlying sink stays a single [`Arc`] the whole
    /// system observes.
    pub base_sink: Arc<dyn AuditSink>,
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
/// Today always wires [`NullAuditSink`] with an operator-visible
/// warning; the branch under `Some(_)` is the Phase-2b landing
/// point for `SecureLogSink` construction.
///
/// # Panics
///
/// Never — construction of [`NullAuditSink`] is infallible.
#[must_use]
pub fn build_audit_wiring(cfg: &SystemConfiguration) -> AuditWiring {
    let tenant = load_audit_tenant(cfg);
    let storage_path = load_audit_storage_path(cfg);
    let (sink, source): (Arc<dyn AuditSink>, AuditSinkSource) = match &storage_path {
        Some(path) => {
            log::warn!(
                "audit: [audit].storage_path = {path} present, but the \
                 SecureLogSink provider is not yet available — using \
                 NullAuditSink. Records will be discarded until the \
                 Phase 2b SecureLogSink lands. (ADR-0016)"
            );
            (
                Arc::new(NullAuditSink::new()),
                AuditSinkSource::NullSecureLogPending,
            )
        }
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
                AuditSinkSource::NullNoConfig,
            )
        }
    };
    AuditWiring {
        base_sink: sink,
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
    Arc::new(ScopedAuditSink::new(
        Arc::clone(&wiring.base_sink),
        component_id.to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_audit::{AuditEvent, Outcome};

    fn cfg_with_body(body: &str, content_type: &str) -> SystemConfiguration {
        SystemConfiguration {
            configuration_id: "test".into(),
            version: "1.0.0".into(),
            digest: "sha256:test".into(),
            body_content_type: content_type.into(),
            body: body.as_bytes().to_vec(),
            provenance: Vec::new(),
        }
    }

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
        let cfg = cfg_with_body(r#"{"metadata":{"profile":"default"}}"#, "application/json");
        assert!(load_audit_storage_path(&cfg).is_none());
    }

    #[test]
    fn storage_path_present_is_some() {
        let cfg = cfg_with_body(
            r#"{"audit":{"storage_path":"/tmp/audit.sqlite"}}"#,
            "application/json",
        );
        assert_eq!(
            load_audit_storage_path(&cfg).as_deref(),
            Some("/tmp/audit.sqlite")
        );
    }

    #[test]
    fn storage_path_non_json_body_is_none() {
        let cfg = cfg_with_body("anything", "application/x-recovery");
        assert!(load_audit_storage_path(&cfg).is_none());
    }

    #[test]
    fn storage_path_empty_string_collapses_to_none() {
        let cfg = cfg_with_body(
            r#"{"audit":{"storage_path":"   "}}"#,
            "application/json",
        );
        assert!(load_audit_storage_path(&cfg).is_none());
    }

    #[test]
    fn tenant_absent_defaults() {
        let cfg = cfg_with_body(r#"{"metadata":{}}"#, "application/json");
        assert_eq!(load_audit_tenant(&cfg), DEFAULT_AUDIT_TENANT);
    }

    #[test]
    fn tenant_present_wins() {
        let cfg = cfg_with_body(
            r#"{"audit":{"tenant":"acme-prod"}}"#,
            "application/json",
        );
        assert_eq!(load_audit_tenant(&cfg), "acme-prod");
    }

    #[test]
    fn build_audit_wiring_without_storage_path_wires_null_no_config() {
        let cfg = cfg_with_body(r#"{"metadata":{"profile":"default"}}"#, "application/json");
        let wiring = build_audit_wiring(&cfg);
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
    fn build_audit_wiring_with_storage_path_wires_null_secure_log_pending() {
        let cfg = cfg_with_body(
            r#"{"audit":{"storage_path":"/var/lib/wasmos/audit.sqlite3","tenant":"acme"}}"#,
            "application/json",
        );
        let wiring = build_audit_wiring(&cfg);
        assert_eq!(wiring.source, AuditSinkSource::NullSecureLogPending);
        assert_eq!(
            wiring.storage_path.as_deref(),
            Some("/var/lib/wasmos/audit.sqlite3")
        );
        assert_eq!(wiring.tenant, "acme");
    }

    #[test]
    fn scoped_sink_captures_component_id_as_producer() {
        let cfg = cfg_with_body(r#"{"metadata":{}}"#, "application/json");
        let wiring = build_audit_wiring(&cfg);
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
        assert_eq!(
            AuditSinkSource::NullSecureLogPending.label(),
            "null-secure-log-pending"
        );
    }
}
