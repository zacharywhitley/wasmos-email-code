//! Bootstrap-side integration for the capability authority — ADR-0011
//! Slice-S5 wiring.
//!
//! This module lives on the `wasmos-runtime` side of the
//! runtime → authority arrow so [`crate::bootstrap::init`] can:
//!
//! 1. Read the genesis-grant vector from whichever of the two S5
//!    sources happens to carry one (see [`load_genesis_policy`]).
//! 2. Construct an [`Arc<CapabilityAuthority>`] backed by an
//!    in-memory [`SqliteGrantStore`].
//! 3. Register both the `ProcedureProvider` (CALL surface) and the
//!    `ProjectionProvider` (SELECT surface) on the boot-time
//!    [`SqlService`], present-but-permissive per ADR-0011 §Rollout —
//!    the S7 enforcement flip is out of this slice's scope.
//!
//! # Genesis-policy sources (S5 scope)
//!
//! Slice-S5 ships **two** genesis-policy sources, tried in order:
//!
//! 1. **Configuration-provider JSON body** — a top-level
//!    `capability_authority.genesis_grants` array on the selected
//!    [`SystemConfiguration`] body, parsed when the
//!    `body_content_type` is `application/json`. Same JSON-body
//!    shape [`crate::sql_extensions::config::parse_sql_extensions_from_body`]
//!    uses for the `sql_extensions[]` array, so the two config keys
//!    coexist in one JSON document without needing a WIT change.
//! 2. **Env-var fallback** — `WASMOS_CAPABILITY_AUTHORITY_GENESIS_JSON`
//!    holds a literal JSON array of [`Grant`] serializations. Same
//!    escape hatch pattern the `WASMOS_SQL_EXTENSIONS_PATH` var
//!    provides for extension discovery — lets an operator seed
//!    grants at boot without editing the configuration-provider.
//!
//! When neither source produces a vector the policy defaults to
//! [`GenesisPolicy::None`]. Malformed input in either source drops
//! back to [`GenesisPolicy::None`] rather than exploding the boot —
//! matches the "one bad config MUST NOT poison the whole system"
//! rule the sql-extensions parser applies.
//!
//! # Deferred to a later slice
//!
//! - **Persistent file-backed [`SqliteGrantStore`].** ADR-0011
//!   §Persistence flags a file-backed store as the correct
//!   production shape (grants outlive process restarts). S5 ships
//!   `SqliteGrantStore::open_in_memory()` because the S5 boot path
//!   is present-but-permissive — losing genesis on restart is
//!   harmless while `enforce = false`. Once S7 lands, the store
//!   must migrate to a file-backed handle rooted at whatever the
//!   configuration-provider designates. That's a dedicated slice;
//!   this one focuses on wiring the authority into the boot graph.
//! - **`GenesisPolicy::Recovery`.** ADR-0011 §Resolution names a
//!   third variant (scoped `wasmos.capability-authority.recover`
//!   cap valid for the boot session) intended for the degraded-boot
//!   branch. S5 does NOT implement it — the recovery-mode boot
//!   still wires the authority with [`GenesisPolicy::None`] so
//!   operators can inspect the (empty) grant catalog via the same
//!   SELECT surface, but no recover-cap is seeded. Enabling
//!   one-shot restore semantics is a follow-on that owns its own
//!   security review.

use std::sync::Arc;

use wasmos_capability_authority::{
    CapabilityAuthority, GenesisPolicy, Grant, GrantStore, SqliteGrantStore,
};

use crate::bootstrap::InitError;
use crate::configuration::SystemConfiguration;

/// Env var carrying a JSON literal array of [`Grant`]-shaped
/// records the authority replays on `open()` as genesis. Second-
/// source fallback when the configuration-provider body does not
/// carry a `capability_authority.genesis_grants` array. See
/// [`load_genesis_policy`].
pub const CAPABILITY_AUTHORITY_GENESIS_ENV_VAR: &str =
    "WASMOS_CAPABILITY_AUTHORITY_GENESIS_JSON";

/// Env-var fallback for the ADR-0011 §Rollout S7 enforcement flip.
/// Truthy values (`"true"` / `"1"`, case-insensitive) turn the
/// central capability check on when the configuration-provider body
/// does not carry `capability_authority.enforce`. See
/// [`load_enforce_flag`] for the resolution order.
pub const CAPABILITY_AUTHORITY_ENFORCE_ENV_VAR: &str =
    "WASMOS_CAPABILITY_AUTHORITY_ENFORCE";

/// Env-var override for the ADR-0011 §Rollout S7 migration-runway
/// shadow-enforcement flag. Falsy values (`"false"` / `"0"`, case-
/// insensitive) turn the shadow observability layer off when the
/// configuration-provider body does not carry
/// `capability_authority.shadow_enforce`; anything else (including
/// unset) keeps the default ON so operators start inventorying
/// "what would deny under enforce=true" immediately without touching
/// a knob.
///
/// Semantics — the shadow layer only fires when `enforce = false`.
/// Flipping this off in a deployment that has NOT set `enforce = true`
/// means giving up the migration inventory; only appropriate for
/// deployments that have already flipped enforce or for tests that
/// don't care about the observability. See
/// [`load_shadow_enforce_flag`] for the resolution order.
pub const CAPABILITY_AUTHORITY_SHADOW_ENFORCE_ENV_VAR: &str =
    "WASMOS_CAPABILITY_AUTHORITY_SHADOW_ENFORCE";

/// Parse the `capability_authority.genesis_grants` array out of a
/// configuration-provider JSON body.
///
/// Returns `None` when the array is absent OR when the body is not
/// JSON — the caller falls back to the env-var source. Returns
/// `Some(vec)` (possibly empty) when the array is present and
/// well-formed. Malformed JSON yields `None`; per-entry parse
/// failures drop the offending entry per the "don't poison the
/// boot" rule the `sql_extensions[]` parser follows.
///
/// The JSON shape (informal, S5 only):
///
/// ```json
/// {
///   "capability_authority": {
///     "genesis_grants": [
///       { "grant_id": "…", "principal": {…}, "capability": "wasmos:…",
///         "constraints": [], "expires_at": null,
///         "granted_by": {…}, "granted_at": 0,
///         "revoked_at": null, "provenance": null }
///     ]
///   }
/// }
/// ```
///
/// Each entry deserializes through [`Grant`]'s serde impl (which
/// already enforces capability-grammar via
/// [`wasmos_capability::CapabilityId::new`]), so an invalid
/// capability at the source drops that entry rather than crashing
/// the boot.
#[must_use]
pub fn parse_genesis_from_body(
    body: &[u8],
    content_type: &str,
) -> Option<Vec<Grant>> {
    if content_type != "application/json" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let arr = value
        .get("capability_authority")?
        .get("genesis_grants")?
        .as_array()?;
    // Deserialize per-entry so one bad grant doesn't drop the whole
    // vector on the floor.
    let grants: Vec<Grant> = arr
        .iter()
        .filter_map(|v| serde_json::from_value::<Grant>(v.clone()).ok())
        .collect();
    Some(grants)
}

/// Parse the `WASMOS_CAPABILITY_AUTHORITY_GENESIS_JSON` env-var into
/// a grant vector. Returns `None` when the var is unset or empty;
/// returns `Some(vec)` on any parseable JSON array (possibly empty).
/// Malformed JSON yields `None` — the caller lands on
/// [`GenesisPolicy::None`] rather than crashing the boot.
#[must_use]
pub fn parse_genesis_from_env() -> Option<Vec<Grant>> {
    let raw = std::env::var(CAPABILITY_AUTHORITY_GENESIS_ENV_VAR).ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    let grants: Vec<Grant> = serde_json::from_str(&raw).ok()?;
    Some(grants)
}

/// Resolve the S5 [`GenesisPolicy`] for a given
/// [`SystemConfiguration`].
///
/// Preference order:
///
/// 1. Configuration-provider body via [`parse_genesis_from_body`]
///    — the "declared policy" path an operator ships in the config.
/// 2. Env-var via [`parse_genesis_from_env`] — the fallback for
///    operators who cannot (or don't want to) edit the config.
/// 3. [`GenesisPolicy::None`] — no seed grants.
///
/// The env-var path only fires when the config-body path did NOT
/// produce a vector (i.e. the array was absent). An explicit empty
/// array in the config body wins over the env var, so an operator
/// can turn genesis off deployment-wide without unsetting the env
/// var per test.
#[must_use]
pub fn load_genesis_policy(cfg: &SystemConfiguration) -> GenesisPolicy {
    if let Some(grants) = parse_genesis_from_body(&cfg.body, &cfg.body_content_type) {
        return GenesisPolicy::Config(grants);
    }
    if let Some(grants) = parse_genesis_from_env() {
        return GenesisPolicy::Config(grants);
    }
    GenesisPolicy::None
}

/// Construct a fresh [`CapabilityAuthority`] backed by an in-memory
/// [`SqliteGrantStore`] and applying `genesis`.
///
/// See the module doc for the file-backed-store deferral. The
/// [`InitError`] mapping funnels store + open errors through the
/// same `ServiceInitializationFailed` arm the rest of the boot uses
/// for subsystem construction failures.
///
/// # Errors
///
/// Returns [`InitError::ServiceInitializationFailed`] if the store
/// can't open (essentially "sqlite lib broken" territory) or if
/// [`CapabilityAuthority::open`] rejects the genesis vector.
pub fn open_authority(
    genesis: GenesisPolicy,
) -> Result<Arc<CapabilityAuthority>, InitError> {
    open_authority_with_metrics(genesis, None)
}

/// Same as [`open_authority`] but also threads an aggregate denial
/// counter + tenant string into the authority via
/// [`CapabilityAuthority::with_metrics`]. `None` skips the metrics
/// wiring — the authority bumps a
/// [`wasmos_metrics::NullDenialCounter`] and behaves identically to
/// the [`open_authority`] shape.
///
/// The pair is a tuple rather than two separate arguments so a
/// caller with neither in hand passes a single `None` (matching the
/// [`crate::audit_boot::scoped_sink`] discipline of "one config in,
/// one boot arm"). Runtime bootstrap supplies both together after
/// [`crate::audit_boot::build_audit_wiring`] has resolved the tenant
/// string; recovery-mode boot passes `None` — a Failed system carries
/// no operator-trusted tenant.
///
/// # Errors
///
/// Same shape as [`open_authority`] — wraps store-open and
/// [`CapabilityAuthority::open`] failures.
pub fn open_authority_with_metrics(
    genesis: GenesisPolicy,
    metrics: Option<(Arc<dyn wasmos_metrics::DenialCounter>, String)>,
) -> Result<Arc<CapabilityAuthority>, InitError> {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().map_err(|e| {
            InitError::ServiceInitializationFailed(format!(
                "capability-authority store: {e}"
            ))
        })?);
    let mut authority = CapabilityAuthority::open(store, genesis).map_err(|e| {
        InitError::ServiceInitializationFailed(format!(
            "capability-authority open: {e}"
        ))
    })?;
    if let Some((counter, tenant)) = metrics {
        authority = authority.with_metrics(counter, tenant);
    }
    Ok(Arc::new(authority))
}

/// Convenience — count the genesis grants a [`GenesisPolicy`]
/// carries. Used by the boot-event emitter so the
/// `system.capability_authority.wired` payload records how many
/// grants the authority actually replayed at open().
#[must_use]
pub fn genesis_grant_count(policy: &GenesisPolicy) -> usize {
    match policy {
        GenesisPolicy::None => 0,
        GenesisPolicy::Config(grants) => grants.len(),
    }
}

/// Parse the `capability_authority.enforce` boolean out of a
/// configuration-provider JSON body.
///
/// Returns `None` when the key is absent, when the body is not
/// JSON, when the JSON is malformed, or when the key exists but is
/// not a boolean. `None` means "no opinion from the config body"
/// — the caller falls through to the env-var source.
///
/// The JSON shape (informal, S7 flip):
///
/// ```json
/// { "capability_authority": { "enforce": true } }
/// ```
///
/// Coexists with the sibling `genesis_grants` array under the same
/// `capability_authority` key — the two knobs live in one nest so a
/// deployment's authority posture is a single JSON subtree.
#[must_use]
pub fn parse_enforce_from_body(body: &[u8], content_type: &str) -> Option<bool> {
    if content_type != "application/json" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    value.get("capability_authority")?.get("enforce")?.as_bool()
}

/// Parse the `WASMOS_CAPABILITY_AUTHORITY_ENFORCE` env-var into a
/// boolean. Accepts `"true"` / `"1"` (case-insensitive) as truthy;
/// every other value (including unset) is falsy. Kept narrow so an
/// operator can flip enforcement on with a single-token shell export
/// without threading JSON through the config-provider.
#[must_use]
pub fn parse_enforce_from_env() -> bool {
    match std::env::var(CAPABILITY_AUTHORITY_ENFORCE_ENV_VAR) {
        Ok(raw) => matches!(raw.trim().to_ascii_lowercase().as_str(), "true" | "1"),
        Err(_) => false,
    }
}

/// Resolve the S7 enforcement flag for a given
/// [`SystemConfiguration`].
///
/// Preference order (matches [`load_genesis_policy`]):
///
/// 1. Configuration-provider body via [`parse_enforce_from_body`] —
///    the declared posture an operator ships in the config. Wins
///    unconditionally when present, so an explicit `enforce = false`
///    in the config beats a truthy env var (operators can pin
///    enforcement OFF deployment-wide without unsetting the env
///    var per test).
/// 2. Env-var via [`parse_enforce_from_env`] — the fallback for
///    operators who cannot (or don't want to) edit the config.
/// 3. `false` — no seed, no enforcement (present-but-permissive).
#[must_use]
pub fn load_enforce_flag(cfg: &SystemConfiguration) -> bool {
    if let Some(v) = parse_enforce_from_body(&cfg.body, &cfg.body_content_type) {
        return v;
    }
    parse_enforce_from_env()
}

/// Parse the `capability_authority.shadow_enforce` boolean out of a
/// configuration-provider JSON body.
///
/// Returns `None` when the key is absent, when the body is not JSON,
/// when the JSON is malformed, or when the key exists but is not a
/// boolean. `None` means "no opinion from the config body" — the
/// caller falls through to the env-var source (and ultimately to
/// the `true` default).
///
/// The JSON shape (informal, ADR-0011 §Rollout S7 migration-runway):
///
/// ```json
/// { "capability_authority": { "shadow_enforce": false } }
/// ```
///
/// Coexists with the sibling `genesis_grants` array and `enforce`
/// scalar under the same `capability_authority` key so a
/// deployment's authority posture lives in one JSON subtree.
#[must_use]
pub fn parse_shadow_enforce_from_body(
    body: &[u8],
    content_type: &str,
) -> Option<bool> {
    if content_type != "application/json" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    value
        .get("capability_authority")?
        .get("shadow_enforce")?
        .as_bool()
}

/// Parse the `WASMOS_CAPABILITY_AUTHORITY_SHADOW_ENFORCE` env-var
/// into an override.
///
/// Return semantics differ from [`parse_enforce_from_env`] because
/// the default here is `true`, not `false`:
///
/// - `Some(false)` when the var is set to `"false"` / `"0"` (case-
///   insensitive) — an explicit opt-out.
/// - `Some(true)` when the var is set to `"true"` / `"1"` (case-
///   insensitive) — an explicit opt-in (redundant with the default
///   but supports config-symmetric flows).
/// - `None` when the var is unset or carries an unrecognized value
///   — the caller falls through to the default.
#[must_use]
pub fn parse_shadow_enforce_from_env() -> Option<bool> {
    let raw = std::env::var(CAPABILITY_AUTHORITY_SHADOW_ENFORCE_ENV_VAR).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "false" | "0" => Some(false),
        "true" | "1" => Some(true),
        _ => None,
    }
}

/// Resolve the S7 migration-runway shadow-enforcement flag for a
/// given [`SystemConfiguration`].
///
/// Preference order (matches [`load_enforce_flag`], with the addition
/// of a `true` default because the shadow layer is opt-out, not
/// opt-in):
///
/// 1. Configuration-provider body via
///    [`parse_shadow_enforce_from_body`] — the declared posture an
///    operator ships in the config. Wins unconditionally when present.
/// 2. Env-var via [`parse_shadow_enforce_from_env`] — the fallback
///    for operators who cannot (or don't want to) edit the config.
///    Only overrides when set to a recognized value.
/// 3. `true` — the default. The shadow layer is on until an operator
///    explicitly opts out (or flips `enforce = true`, which makes
///    the shadow flag inert).
#[must_use]
pub fn load_shadow_enforce_flag(cfg: &SystemConfiguration) -> bool {
    if let Some(v) =
        parse_shadow_enforce_from_body(&cfg.body, &cfg.body_content_type)
    {
        return v;
    }
    if let Some(v) = parse_shadow_enforce_from_env() {
        return v;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a well-formed [`Grant`] via serde-json round-trip so
    /// the module's unit tests don't need to reach into
    /// `wasmos_capability::CapabilityId` directly — that crate is a
    /// transitive dep of `wasmos-capability-authority`, not a direct
    /// dep of `wasmos-runtime`, so importing it here would need an
    /// added dev-dep. Deserialization through `Grant`'s serde adapter
    /// enforces the same grammar rules the runtime path enforces.
    fn sample_grant() -> Grant {
        serde_json::from_str::<Grant>(
            r#"{
                "grant_id": "018f4c9a-3333-7abc-8ddd-eeeeeeeeeeee",
                "principal": {"kind":"user","id":"alice"},
                "capability": "wasmos:component-manager/load",
                "constraints": [{"key":"env","value":"prod"}],
                "expires_at": null,
                "granted_by": {"kind":"boot","id":"configuration://sha256:test"},
                "granted_at": 1,
                "revoked_at": null,
                "provenance": "configuration://sha256:test"
            }"#,
        )
        .expect("sample grant JSON is well-formed")
    }

    #[test]
    fn parses_genesis_from_json_body() {
        let grant = sample_grant();
        let body = serde_json::json!({
            "metadata": {"profile": "default"},
            "capability_authority": {
                "genesis_grants": [
                    serde_json::to_value(&grant).unwrap()
                ]
            }
        })
        .to_string();
        let parsed =
            parse_genesis_from_body(body.as_bytes(), "application/json").unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].grant_id, grant.grant_id);
    }

    #[test]
    fn non_json_body_returns_none() {
        assert!(parse_genesis_from_body(b"anything", "application/x-recovery").is_none());
    }

    #[test]
    fn missing_key_returns_none() {
        let body = br#"{"metadata":{"profile":"default"}}"#;
        assert!(parse_genesis_from_body(body, "application/json").is_none());
    }

    #[test]
    fn present_but_empty_array_returns_some_empty() {
        let body = br#"{"capability_authority":{"genesis_grants":[]}}"#;
        let parsed = parse_genesis_from_body(body, "application/json").unwrap();
        assert!(parsed.is_empty());
    }

    #[test]
    fn malformed_json_returns_none_not_panic() {
        assert!(parse_genesis_from_body(b"{not valid", "application/json").is_none());
    }

    #[test]
    fn per_entry_parse_failure_drops_bad_entries() {
        // First entry is well-formed, second entry has an invalid
        // capability grammar (whitespace) which `Grant`'s
        // serde-with adapter rejects.
        let good = sample_grant();
        let body = format!(
            r#"{{"capability_authority":{{"genesis_grants":[
                {},
                {{"grant_id":"018f4c9a-3333-7abc-8ddd-eeeeeeeeeeee",
                  "principal":{{"kind":"user","id":"bob"}},
                  "capability":"has a space in it",
                  "constraints":[],
                  "expires_at":null,
                  "granted_by":{{"kind":"service","id":"wasmos-runtime"}},
                  "granted_at":0,
                  "revoked_at":null,
                  "provenance":null}}
            ]}}}}"#,
            serde_json::to_string(&good).unwrap()
        );
        let parsed =
            parse_genesis_from_body(body.as_bytes(), "application/json").unwrap();
        assert_eq!(parsed.len(), 1, "bad entry must drop, good one survives");
        assert_eq!(parsed[0].grant_id, good.grant_id);
    }

    #[test]
    fn open_authority_with_none_yields_zero_grants() {
        let auth = open_authority(GenesisPolicy::None).expect("open");
        assert_eq!(auth.grant_count(), 0);
    }

    #[test]
    fn open_authority_with_config_replays_grants() {
        let grant = sample_grant();
        let auth = open_authority(GenesisPolicy::Config(vec![grant.clone()]))
            .expect("open with genesis");
        assert_eq!(auth.grant_count(), 1);
    }

    #[test]
    fn genesis_grant_count_reads_variants() {
        assert_eq!(genesis_grant_count(&GenesisPolicy::None), 0);
        assert_eq!(
            genesis_grant_count(&GenesisPolicy::Config(vec![sample_grant()])),
            1
        );
    }

    #[test]
    fn enforce_from_body_reads_boolean() {
        let body = br#"{"capability_authority":{"enforce":true}}"#;
        assert_eq!(
            parse_enforce_from_body(body, "application/json"),
            Some(true)
        );
        let body = br#"{"capability_authority":{"enforce":false}}"#;
        assert_eq!(
            parse_enforce_from_body(body, "application/json"),
            Some(false)
        );
    }

    #[test]
    fn enforce_from_body_returns_none_on_missing_or_non_bool() {
        assert!(parse_enforce_from_body(b"{}", "application/json").is_none());
        assert!(parse_enforce_from_body(
            br#"{"capability_authority":{}}"#,
            "application/json"
        )
        .is_none());
        // Wrong type — not a boolean.
        assert!(parse_enforce_from_body(
            br#"{"capability_authority":{"enforce":"true"}}"#,
            "application/json"
        )
        .is_none());
    }

    #[test]
    fn enforce_from_body_returns_none_on_non_json_or_malformed() {
        assert!(parse_enforce_from_body(b"true", "text/plain").is_none());
        assert!(parse_enforce_from_body(b"{not-json", "application/json").is_none());
    }

    // ---- shadow-enforce parse tests (ADR-0011 §Rollout S7 runway) ----

    #[test]
    fn shadow_enforce_from_body_reads_boolean() {
        let body = br#"{"capability_authority":{"shadow_enforce":true}}"#;
        assert_eq!(
            parse_shadow_enforce_from_body(body, "application/json"),
            Some(true)
        );
        let body = br#"{"capability_authority":{"shadow_enforce":false}}"#;
        assert_eq!(
            parse_shadow_enforce_from_body(body, "application/json"),
            Some(false)
        );
    }

    #[test]
    fn shadow_enforce_from_body_returns_none_on_missing_or_non_bool() {
        assert!(parse_shadow_enforce_from_body(b"{}", "application/json").is_none());
        // Sibling `enforce` key present but `shadow_enforce` absent.
        assert!(parse_shadow_enforce_from_body(
            br#"{"capability_authority":{"enforce":true}}"#,
            "application/json"
        )
        .is_none());
        assert!(parse_shadow_enforce_from_body(
            br#"{"capability_authority":{"shadow_enforce":"false"}}"#,
            "application/json"
        )
        .is_none());
    }

    #[test]
    fn shadow_enforce_from_body_returns_none_on_non_json_or_malformed() {
        assert!(parse_shadow_enforce_from_body(b"true", "text/plain").is_none());
        assert!(
            parse_shadow_enforce_from_body(b"{not-json", "application/json").is_none()
        );
    }

    #[test]
    fn load_shadow_enforce_flag_defaults_true_when_unset() {
        // With no config-body key and no env override, the migration-
        // runway posture is ON by default. Guards against a future
        // refactor that silently drops the "shadow layer is opt-out"
        // contract.
        let cfg = SystemConfiguration {
            configuration_id: "test-cfg".into(),
            version: "1.0.0".into(),
            digest: "sha256:test".into(),
            body_content_type: "application/json".into(),
            body: br#"{}"#.to_vec(),
            provenance: Vec::new(),
        };
        // Remove any inherited env override so the default path fires.
        // A concurrent test setting the var would race, but this crate's
        // test binary is single-threaded per test binary and the var is
        // scoped to bootstrap tests that own their own guard.
        let _ = std::env::var(CAPABILITY_AUTHORITY_SHADOW_ENFORCE_ENV_VAR).ok();
        // Actively unset for the duration of this test to avoid a
        // leaked var from a sibling test flipping the assertion.
        std::env::remove_var(CAPABILITY_AUTHORITY_SHADOW_ENFORCE_ENV_VAR);
        assert!(load_shadow_enforce_flag(&cfg));
    }
}
