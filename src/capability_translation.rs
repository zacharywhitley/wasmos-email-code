//! ADR-0026 §S3 — [`WasmosCapabilityRouter`], the wasmos-runtime
//! impl of [`wasmcm_cm_host::CapabilityRouter`].
//!
//! Translates WIT `capability{name, scope}` records into ADR-0012
//! cap-strings, consults `CapabilityAuthority::check` for the
//! invoking principal, and produces a
//! [`wasmcm_cm_host::TranslatedCap`] on Permit or a
//! [`wasmcm_cm_host::RouterError`] on Deny/Unknown.
//!
//! # Principal source
//!
//! The router holds an [`std::sync::RwLock<Principal>`] the caller
//! updates at each invocation boundary. Not a thread-local because
//! (a) wasmos already binds identity via [`crate::HostState::
//! bind_invocation_scope`], a per-store field the guest sees, and
//! (b) a router with an ambient principal is easier to test than
//! one that reaches into thread-locals. The scaffold caller (F.4)
//! wires the principal at the start of each `handle_instantiate`
//! that dispatches through the router.
//!
//! Default principal is [`Principal::service(BOOTSTRAP_SERVICE_ID)`]
//! — matches how the authority itself bootstraps its own grants
//! (see [`wasmos_capability_authority::BOOTSTRAP_SERVICE_ID`]).
//!
//! # Scope parsing
//!
//! ADR-0026 §Decision pins WIT `scope` as an ADR-0011
//! `Constraint{key, value}` pair, wire-shape `"key=value"`. The
//! router splits on the FIRST `=` (so `value` may contain further
//! `=` characters — matches ADR-0011's opaque-value stance).
//! `None` scope means the caller is asking for the unconstrained
//! variant.
//!
//! # Name mapping
//!
//! Per ADR-0026 §Decision, the WIT `name` field IS the ADR-0012
//! cap-string verbatim. No alias table. `CapabilityId::new(name)`
//! either accepts it (returns Permit or Deny) or rejects it as
//! [`RouterError::Unknown`] carrying the offending name.

use std::sync::{Arc, RwLock};

use wasmcm_cm_host::{
    CapabilityRouter, RouterError, SharedCapabilityRouter, TranslatedCap,
};
use wasmcm_cm_host::bindings::wasmcm::host::types as crt;
use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, Constraint, Decision, Principal,
    BOOTSTRAP_SERVICE_ID,
};

/// Router impl that maps WIT `capability{name, scope}` → ADR-0012
/// cap-string → `CapabilityAuthority::check` → grant.
///
/// Constructed with an `Arc<CapabilityAuthority>` (the same handle
/// the rest of wasmos-runtime uses). The invoking principal defaults
/// to a boot-service identity and can be updated per-invocation via
/// [`Self::set_principal`] — bootstrap-side callers wrap the router
/// in a scoping guard around each dispatch.
pub struct WasmosCapabilityRouter {
    authority: Arc<CapabilityAuthority>,
    principal: RwLock<Principal>,
}

impl std::fmt::Debug for WasmosCapabilityRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let p = self
            .principal
            .read()
            .map(|p| format!("{:?}", *p))
            .unwrap_or_else(|_| "<poisoned>".to_string());
        f.debug_struct("WasmosCapabilityRouter")
            .field("authority", &"<Arc<CapabilityAuthority>>")
            .field("principal", &p)
            .finish()
    }
}

impl WasmosCapabilityRouter {
    /// Wrap `authority` as a router. Principal defaults to
    /// `Principal::service(BOOTSTRAP_SERVICE_ID)` — the same
    /// identity the authority uses for its own boot-time grants.
    /// Downstream callers should call [`Self::set_principal`] at
    /// the start of each invocation that dispatches through the
    /// router.
    #[must_use]
    pub fn new(authority: Arc<CapabilityAuthority>) -> Self {
        Self {
            authority,
            principal: RwLock::new(Principal::service(BOOTSTRAP_SERVICE_ID)),
        }
    }

    /// Convenience — wrap in `Arc` + trait-object shape for handing
    /// to `wasmcm_cm_host::CoreEngineView::capability_router`.
    #[must_use]
    pub fn shared(authority: Arc<CapabilityAuthority>) -> SharedCapabilityRouter {
        Arc::new(Self::new(authority))
    }

    /// ADR-0026 §Rollout F.7 — construct the concrete `Arc<Self>`
    /// shape [`crate::component_manager_boot::RuntimeLaneDispatcher::
    /// with_capability_router`] expects. Kept separate from
    /// [`Self::shared`] because F.7 needs to call [`Self::set_principal`]
    /// before per-cap check, which is not on the
    /// [`SharedCapabilityRouter`] trait-object surface.
    #[must_use]
    pub fn arc(authority: Arc<CapabilityAuthority>) -> Arc<Self> {
        Arc::new(Self::new(authority))
    }

    /// Update the ambient principal the next [`Self::translate`]
    /// call will use. Bootstrap-side callers wire this at the start
    /// of each invocation that flows through the router.
    ///
    /// A poisoned lock (should be impossible under sync use) is
    /// swallowed — the router keeps its stale principal rather
    /// than panicking mid-instantiate.
    pub fn set_principal(&self, principal: Principal) {
        if let Ok(mut guard) = self.principal.write() {
            *guard = principal;
        }
    }

    /// Read the ambient principal. Test helper; production callers
    /// dispatch through [`Self::translate`].
    #[must_use]
    pub fn current_principal(&self) -> Principal {
        self.principal
            .read()
            .map(|p| p.clone())
            .unwrap_or_else(|_| Principal::service(BOOTSTRAP_SERVICE_ID))
    }
}

/// Split a WIT `scope` string on the FIRST `=` to yield an
/// ADR-0011 constraint. `"key=value"` → `Constraint::new("key",
/// json!(value))`. Values without an `=` are treated as key-only
/// with an empty-string value — matches ADR-0011's opaque-value
/// stance where the value's semantic is per-capability.
///
/// Returns `None` if the scope is empty (which the router treats
/// as "no constraints").
fn parse_scope(scope: &str) -> Option<Constraint> {
    if scope.is_empty() {
        return None;
    }
    let (key, value) = match scope.split_once('=') {
        Some((k, v)) => (k, v),
        None => (scope, ""),
    };
    Some(Constraint::new(key, serde_json::Value::String(value.into())))
}

impl CapabilityRouter for WasmosCapabilityRouter {
    fn translate(&self, cap: &crt::Capability) -> Result<TranslatedCap, RouterError> {
        // Parse the WIT name as an ADR-0012 cap-string. A parse
        // failure surfaces as Unknown (per ADR-0026 §Consequences —
        // "malformed name" vs "known-but-denied" are distinguishable
        // failure modes for operators).
        let cap_id = CapabilityId::new(&cap.name).map_err(|e| {
            RouterError::Unknown(format!(
                "{name}: not a valid ADR-0012 cap-string ({err:?})",
                name = cap.name,
                err = e
            ))
        })?;

        // Extract constraints from scope. Empty scope = no
        // constraints = "asking for the unconstrained grant".
        let mut constraints: Vec<Constraint> = Vec::new();
        if let Some(scope) = &cap.scope {
            if let Some(c) = parse_scope(scope) {
                constraints.push(c);
            }
        }

        // Snapshot the principal before the check so a concurrent
        // set_principal doesn't split the read.
        let principal = self.current_principal();

        // Consult the authority. Permit → build the TranslatedCap;
        // Deny → RouterError::Denied carrying the reason.
        match self.authority.check(&principal, &cap_id, &constraints) {
            Decision::Permit { grant_id } => {
                let frame_bytes = encode_grant_frame(
                    &cap.name,
                    cap.scope.as_deref(),
                    grant_id.map(|u| u.to_string()).as_deref().unwrap_or(""),
                    &format_principal(&principal),
                );
                Ok(TranslatedCap {
                    resolved_name: cap.name.clone(),
                    frame_bytes,
                })
            }
            Decision::Deny(reason) => Err(RouterError::Denied(reason)),
        }
    }
}

/// Encode the per-cap payload into
/// [`TranslatedCap::frame_bytes`]. Serialised as JSON via
/// `serde_json::json!` for operator-inspectability + version-safe
/// evolution — the runtime-guest deserialises via serde_json, and
/// adding fields later is backward-compatible (old readers ignore
/// unknown fields; new readers with missing fields fall back to
/// defaults). Fields:
///
/// - `cap_string`: the ADR-0012 cap-string the WIT `name` mapped to
/// - `scope`: the raw WIT `scope` (may be null)
/// - `grant_id`: UUIDv7 of the grant that satisfied the check, or
///   the empty string for a bootstrap-paradox permit
/// - `principal`: `kind:id` shape matching the authority's own
///   `wasmos.capabilities.grant` audit lines
fn encode_grant_frame(
    cap_string: &str,
    scope: Option<&str>,
    grant_id: &str,
    principal: &str,
) -> Vec<u8> {
    let v = serde_json::json!({
        "cap_string": cap_string,
        "scope": scope,
        "grant_id": grant_id,
        "principal": principal,
    });
    serde_json::to_vec(&v).unwrap_or_default()
}

/// Format a Principal in the wire form `kind:id` — same shape the
/// authority's own `wasmos.capabilities.grant` CALL emits.
fn format_principal(p: &Principal) -> String {
    use wasmos_capability_authority::PrincipalKind;
    let kind = match p.kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    };
    format!("{kind}:{id}", id = p.id)
}

/// ADR-0026 §Rollout F.7 — parse a `kind:id` wire-form string into
/// a [`Principal`]. Reverse of [`format_principal`]; matches the
/// shape [`wasmos_sql_types::procedures::InvocationContext::
/// principal`] carries.
///
/// Returns `None` when the input lacks the `:` separator or the
/// `kind` prefix is not one of the known
/// [`wasmos_capability_authority::PrincipalKind`] labels — callers
/// should fall back to the default boot-service principal in that
/// case, matching the fail-open shape ADR-0018 §Fallback picks for
/// unknown scope values.
#[must_use]
pub fn parse_principal_str(s: &str) -> Option<Principal> {
    use wasmos_capability_authority::PrincipalKind;
    let (kind, id) = s.split_once(':')?;
    let kind = match kind {
        "boot" => PrincipalKind::Boot,
        "component" => PrincipalKind::Component,
        "session" => PrincipalKind::Session,
        "service" => PrincipalKind::Service,
        "user" => PrincipalKind::User,
        _ => return None,
    };
    Some(Principal::new(kind, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability_authority::{
        GenesisPolicy, Grant, GrantStore, SqliteGrantStore,
    };

    fn open_empty_authority() -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> = Arc::new(
            SqliteGrantStore::open_in_memory()
                .expect("in-memory grant store opens infallibly"),
        );
        Arc::new(
            CapabilityAuthority::open(store, GenesisPolicy::None)
                .expect("authority opens on empty policy"),
        )
    }

    fn open_authority_with_grants(grants: Vec<Grant>) -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> = Arc::new(
            SqliteGrantStore::open_in_memory()
                .expect("in-memory grant store opens infallibly"),
        );
        Arc::new(
            CapabilityAuthority::open(store, GenesisPolicy::Config(grants))
                .expect("authority opens on genesis policy"),
        )
    }

    fn a_cap(name: &str) -> crt::Capability {
        crt::Capability {
            name: name.to_string(),
            scope: None,
        }
    }

    #[test]
    fn translate_unknown_name_returns_unknown() {
        // Malformed name — not an ADR-0012 cap-string. Router
        // surfaces Unknown carrying the offending name.
        let router = WasmosCapabilityRouter::new(open_empty_authority());
        let err = router
            .translate(&a_cap("not a valid cap-string"))
            .expect_err("must reject");
        match err {
            RouterError::Unknown(msg) => {
                assert!(
                    msg.contains("not a valid cap-string"),
                    "error must carry the offending name; got: {msg}"
                );
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn translate_with_no_grant_returns_denied() {
        // Well-formed cap-string but the authority has no matching
        // grant for the default principal → Denied.
        let router = WasmosCapabilityRouter::new(open_empty_authority());
        let err = router
            .translate(&a_cap("wasmos:host/timers/now"))
            .expect_err("must deny");
        match err {
            RouterError::Denied(reason) => {
                assert!(!reason.is_empty(), "deny reason must not be empty");
            }
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    #[test]
    fn translate_with_matching_grant_returns_translated_cap() {
        // Seed a grant for the default (boot-service) principal via
        // GenesisPolicy — the only supported bootstrap-time seeding
        // path (the raw store is pub(crate)).
        let principal = Principal::service(BOOTSTRAP_SERVICE_ID);
        let cap_id = CapabilityId::new("wasmos:host/timers/now").expect("valid cap");
        let seed = Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: principal.clone(),
            capability: cap_id.clone(),
            constraints: Vec::new(),
            expires_at: None,
            granted_by: Principal::boot("configuration://test"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let seed_id = seed.grant_id;
        let authority = open_authority_with_grants(vec![seed]);
        let router = WasmosCapabilityRouter::new(Arc::clone(&authority));

        let translated = router
            .translate(&a_cap("wasmos:host/timers/now"))
            .expect("must permit");
        assert_eq!(translated.resolved_name, "wasmos:host/timers/now");
        let json: serde_json::Value =
            serde_json::from_slice(&translated.frame_bytes)
                .expect("frame parses as JSON");
        assert_eq!(json["cap_string"], "wasmos:host/timers/now");
        assert_eq!(json["grant_id"], seed_id.to_string());
        assert_eq!(json["principal"], "service:wasmos-runtime");
    }

    #[test]
    fn parse_scope_splits_on_first_equals() {
        let c = parse_scope("key=value").expect("some");
        assert_eq!(c.key, "key");
        assert_eq!(
            c.value,
            serde_json::Value::String("value".into())
        );

        // Value containing further `=` — split on FIRST only.
        let c = parse_scope("target=chronos.dispatch.job=42").expect("some");
        assert_eq!(c.key, "target");
        assert_eq!(
            c.value,
            serde_json::Value::String("chronos.dispatch.job=42".into())
        );

        // No `=` at all — treated as key-only, empty value.
        let c = parse_scope("bare-key").expect("some");
        assert_eq!(c.key, "bare-key");
        assert_eq!(c.value, serde_json::Value::String("".into()));

        // Empty scope → None.
        assert!(parse_scope("").is_none());
    }

    #[test]
    fn set_principal_updates_ambient_identity() {
        let router = WasmosCapabilityRouter::new(open_empty_authority());
        let before = router.current_principal();
        assert_eq!(before, Principal::service(BOOTSTRAP_SERVICE_ID));
        router.set_principal(Principal::component("test-comp"));
        let after = router.current_principal();
        assert_eq!(after, Principal::component("test-comp"));
    }

    #[test]
    fn format_principal_matches_wire_form() {
        assert_eq!(
            format_principal(&Principal::service("boot-fixture")),
            "service:boot-fixture"
        );
        assert_eq!(
            format_principal(&Principal::component("cid-42")),
            "component:cid-42"
        );
        assert_eq!(
            format_principal(&Principal::user("alice")),
            "user:alice"
        );
    }

    // ---- ADR-0026 §Rollout F.7 — parse_principal_str + set_principal ----

    #[test]
    fn parse_principal_str_round_trips_all_kinds() {
        for kind in [
            Principal::boot("configuration://x"),
            Principal::service("wasmos-runtime"),
            Principal::component("cid-abc"),
            Principal::session("sess-1"),
            Principal::user("alice"),
        ] {
            let wire = format_principal(&kind);
            let parsed = parse_principal_str(&wire).expect("round-trip");
            assert_eq!(parsed, kind, "round-trip failed for {kind:?}");
        }
    }

    #[test]
    fn parse_principal_str_rejects_missing_separator() {
        assert!(parse_principal_str("no-colon-here").is_none());
    }

    #[test]
    fn parse_principal_str_rejects_unknown_kind() {
        assert!(parse_principal_str("robot:r2d2").is_none());
    }

    #[test]
    fn parse_principal_str_ids_with_further_colons_survive() {
        // Some ID shapes carry `:` themselves (e.g. component IDs
        // like `tenant:app`). split_once('|') on the FIRST colon
        // means the parser preserves the rest of the id verbatim.
        let p = parse_principal_str("component:tenant:app").expect("parse");
        assert_eq!(p.id, "tenant:app");
    }

    #[test]
    fn set_principal_flips_who_is_checked() {
        // F.7 core semantic: switching the principal changes which
        // grant matches. Seed a grant for principal A; router with
        // principal A permits; router with principal B denies.
        let a = Principal::service("alice-svc");
        let b = Principal::service("bob-svc");
        let cap_id = CapabilityId::new("wasmos:host/timers/now").expect("valid");
        let seed = wasmos_capability_authority::Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: a.clone(),
            capability: cap_id.clone(),
            constraints: Vec::new(),
            expires_at: None,
            granted_by: Principal::boot("configuration://test"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let store: Arc<dyn wasmos_capability_authority::GrantStore> =
            Arc::new(
                wasmos_capability_authority::SqliteGrantStore::open_in_memory()
                    .expect("store"),
            );
        let authority = Arc::new(
            CapabilityAuthority::open(
                store,
                wasmos_capability_authority::GenesisPolicy::Config(vec![seed]),
            )
            .expect("authority"),
        );
        let router = WasmosCapabilityRouter::new(authority);

        // Router as principal A — Permit.
        router.set_principal(a.clone());
        let cap = crt::Capability {
            name: "wasmos:host/timers/now".to_string(),
            scope: None,
        };
        router.translate(&cap).expect("A must be permitted");

        // Switch to principal B — Deny.
        router.set_principal(b.clone());
        let err = router
            .translate(&cap)
            .expect_err("B must be denied — different principal");
        assert!(matches!(err, RouterError::Denied(_)));
    }
}
