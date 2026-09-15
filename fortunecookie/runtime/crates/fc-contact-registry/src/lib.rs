//! FC-0030 contact registry: identity → endpoint indirection.
//!
//! Normative references:
//!
//! * FC-0030 §2.2 — identity is not location. Policy references
//!   [`PrincipalReference::Principal`] or [`PrincipalReference::Role`],
//!   and the registry maps that to concrete transport addresses.
//! * FC-0030 §4.3 — the WIT surface this crate mirrors in Rust.
//! * FC-0030 §6.1 — endpoints are a rank-ordered list; the strategy
//!   in `fc-delivery-strategy` decides how to iterate.
//! * FC-0030 §6.3 — role expansion. `resolve_eligible(Role(...))`
//!   returns the concrete principal set the strategy then queries
//!   endpoints for.
//! * FC-0030 §8.4 — registry writes are themselves an authorization
//!   decision. The trait here does not expose a `register` method
//!   because MVP has no principal-write authority story; the
//!   in-memory reference impl exposes builder methods for tests.
//!
//! # Why the trait is sync
//!
//! The FC-0030 WIT surface (`list-endpoints`, `resolve-eligible`) is
//! `async` because the WIT-boundary crate targets WASI 0.3. The
//! Rust-side trait keeps things sync because the MVP registry is
//! in-memory; Phase 4's Continuity-backed impl will wrap this trait
//! in an async facade rather than pushing async into the vocabulary
//! crate.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod file;

pub use file::{FILE_FORMAT_VERSION, FileContactRegistry, PersistenceError};

/// FC-0030 §4.3 — a single endpoint capable of receiving challenge
/// deliveries.
///
/// `transport` is an opaque scheme identifier ("wasmos", "webpush",
/// "email", "slack", ...); `address` is the transport's own
/// addressing (a WasmOS session id, a WebPush subscription, an
/// SMTP mailbox). FortuneCookie never parses `address`, so the
/// bytes shape stays flexible per-transport.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactEndpointRef {
    /// Stable transport identifier the registry sorts on.
    pub transport: String,
    /// Transport-specific address bytes. Opaque.
    pub address: Vec<u8>,
    /// Optional caller-facing label ("MBP", "Phone", "primary").
    /// UI hint only; not used for routing.
    #[serde(default)]
    pub label: Option<String>,
}

/// FC-0030 §2.2 — policy references identities, not transports.
///
/// A [`PrincipalReference`] is either a concrete principal (a named
/// user or service account) or a role that expands to a set of
/// principals via [`ContactRegistry::resolve_eligible`]. Roles let
/// a policy say "require response from any release-manager" without
/// pinning the release-manager set at policy-authoring time.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "kebab-case")]
pub enum PrincipalReference {
    /// A named principal (`principal:zach`).
    Principal(String),
    /// A role that expands to zero-or-more principals (`role:release-manager`).
    Role(String),
}

impl PrincipalReference {
    /// Parse the canonical `principal:<id>` / `role:<id>` wire form.
    ///
    /// FC-0030's WIT surface will one day take a structured record;
    /// the string form here matches the free-form
    /// [`fc_authz_request::Requirement::target_principal`] field so
    /// callers can round-trip without a bespoke encoder.
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, id) = s.split_once(':')?;
        match kind {
            "principal" => Some(PrincipalReference::Principal(id.to_owned())),
            "role" => Some(PrincipalReference::Role(id.to_owned())),
            _ => None,
        }
    }

    /// Render as the canonical `principal:<id>` / `role:<id>` string.
    pub fn to_wire(&self) -> String {
        match self {
            PrincipalReference::Principal(id) => format!("principal:{id}"),
            PrincipalReference::Role(id) => format!("role:{id}"),
        }
    }
}

impl std::fmt::Display for PrincipalReference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_wire())
    }
}

/// Errors the registry surfaces.
#[derive(Clone, Debug, Error, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "kebab-case")]
pub enum RegistryError {
    /// No entry exists for the queried principal or role.
    #[error("no such principal or role: {0}")]
    NotFound(String),
    /// The registry backend failed to resolve (network, storage).
    /// MVP's in-memory impl never emits this; Continuity-backed
    /// impls will.
    #[error("resolution failed: {0}")]
    ResolutionFailed(String),
}

/// FC-0030 §4.3 — trait every registry backend implements.
///
/// The trait is intentionally small: enumerate endpoints for a
/// concrete principal, and expand a role reference to a principal
/// set. Everything else is layered on top by `fc-delivery-strategy`.
pub trait ContactRegistry: Send + Sync {
    /// List a principal's endpoints in preference order. The
    /// strategy in `fc-delivery-strategy` decides how to iterate
    /// (primary-only vs broadcast-all vs quorum).
    fn list_endpoints(&self, principal: &str) -> Result<Vec<ContactEndpointRef>, RegistryError>;

    /// Expand a role or resolve a principal reference to the
    /// concrete principal set eligible to satisfy a challenge.
    ///
    /// For [`PrincipalReference::Principal`], returns a one-element
    /// vec (or [`RegistryError::NotFound`] if the principal is
    /// unknown). For [`PrincipalReference::Role`], returns the role's
    /// members (may be empty).
    fn resolve_eligible(
        &self,
        reference: &PrincipalReference,
    ) -> Result<Vec<String>, RegistryError>;
}

/// FC-0030 §6.1 — in-memory reference implementation.
///
/// BTreeMap-backed (both endpoint lists and role rosters) so
/// iteration order is stable per FC-0030's determinism preference —
/// tests + audit sinks that snapshot registry state must see the
/// same bytes twice. Real production backends (WasmOS identity
/// store, external directory) implement [`ContactRegistry`] against
/// their own storage.
///
/// Endpoints are stored in insertion order per principal (`Vec`,
/// not `BTreeSet`) because FC-0030 §6.1 declares them "rank-ordered".
/// Callers preserve rank by registering primary endpoints first.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryContactRegistry {
    /// principal → ordered endpoint list.
    endpoints: BTreeMap<String, Vec<ContactEndpointRef>>,
    /// role → sorted principal set. Sorted so `resolve_eligible`
    /// returns deterministic output; a role that lists the same
    /// principal twice deduplicates on the second `register_role_member`.
    roles: BTreeMap<String, Vec<String>>,
}

impl MemoryContactRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an endpoint to `principal`'s ranked list. First
    /// registration is primary; subsequent ones are fallbacks. See
    /// FC-0030 §6.1 on rank semantics.
    pub fn register_endpoint(
        &mut self,
        principal: impl Into<String>,
        endpoint: ContactEndpointRef,
    ) {
        self.endpoints
            .entry(principal.into())
            .or_default()
            .push(endpoint);
    }

    /// Add `principal` to `role`'s eligibility set. Idempotent — a
    /// second call with the same principal is a no-op.
    pub fn register_role_member(
        &mut self,
        role: impl Into<String>,
        principal: impl Into<String>,
    ) {
        let principal = principal.into();
        let members = self.roles.entry(role.into()).or_default();
        if !members.iter().any(|p| *p == principal) {
            members.push(principal);
            members.sort();
        }
    }
}

impl ContactRegistry for MemoryContactRegistry {
    fn list_endpoints(&self, principal: &str) -> Result<Vec<ContactEndpointRef>, RegistryError> {
        match self.endpoints.get(principal) {
            Some(list) => Ok(list.clone()),
            None => Err(RegistryError::NotFound(format!("principal:{principal}"))),
        }
    }

    fn resolve_eligible(
        &self,
        reference: &PrincipalReference,
    ) -> Result<Vec<String>, RegistryError> {
        match reference {
            PrincipalReference::Principal(id) => {
                // Presence check: if the principal has no endpoints
                // registered, treat as NotFound. Deliberate — an
                // eligible-responder that no delivery strategy can
                // ever reach is a configuration bug, and surfacing
                // it here catches it before dispatch.
                if self.endpoints.contains_key(id) {
                    Ok(vec![id.clone()])
                } else {
                    Err(RegistryError::NotFound(format!("principal:{id}")))
                }
            }
            PrincipalReference::Role(role) => match self.roles.get(role) {
                Some(members) => Ok(members.clone()),
                None => Err(RegistryError::NotFound(format!("role:{role}"))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(transport: &str) -> ContactEndpointRef {
        ContactEndpointRef {
            transport: transport.into(),
            address: b"opaque".to_vec(),
            label: None,
        }
    }

    #[test]
    fn principal_reference_wire_round_trip() {
        for r in [
            PrincipalReference::Principal("zach".into()),
            PrincipalReference::Role("release-manager".into()),
        ] {
            let s = r.to_wire();
            assert_eq!(PrincipalReference::parse(&s), Some(r.clone()));
        }
        assert_eq!(PrincipalReference::parse("bogus:x"), None);
        assert_eq!(PrincipalReference::parse("noseparator"), None);
    }

    #[test]
    fn register_and_list_endpoints_preserves_rank() {
        let mut reg = MemoryContactRegistry::new();
        reg.register_endpoint("zach", endpoint("wasmos"));
        reg.register_endpoint("zach", endpoint("webpush"));
        reg.register_endpoint("zach", endpoint("email"));
        let list = reg.list_endpoints("zach").expect("has endpoints");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].transport, "wasmos");
        assert_eq!(list[1].transport, "webpush");
        assert_eq!(list[2].transport, "email");
    }

    #[test]
    fn list_endpoints_missing_principal_returns_not_found() {
        let reg = MemoryContactRegistry::new();
        match reg.list_endpoints("nobody") {
            Err(RegistryError::NotFound(s)) => assert!(s.contains("nobody")),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn resolve_eligible_principal_requires_endpoints() {
        let mut reg = MemoryContactRegistry::new();
        // No endpoints registered → NotFound.
        let err = reg
            .resolve_eligible(&PrincipalReference::Principal("zach".into()))
            .unwrap_err();
        assert!(matches!(err, RegistryError::NotFound(_)));
        reg.register_endpoint("zach", endpoint("cli"));
        let list = reg
            .resolve_eligible(&PrincipalReference::Principal("zach".into()))
            .expect("resolves");
        assert_eq!(list, vec!["zach".to_string()]);
    }

    #[test]
    fn resolve_eligible_role_expands_and_sorts() {
        let mut reg = MemoryContactRegistry::new();
        reg.register_role_member("release-manager", "bob");
        reg.register_role_member("release-manager", "alice");
        // Duplicate registration is a no-op.
        reg.register_role_member("release-manager", "alice");
        let list = reg
            .resolve_eligible(&PrincipalReference::Role("release-manager".into()))
            .expect("resolves");
        assert_eq!(list, vec!["alice".to_string(), "bob".to_string()]);
    }

    #[test]
    fn registry_round_trips_through_json() {
        // Restart-scenario shape: a Continuity-backed impl will
        // persist the same fields. Prove the in-memory shape is
        // serde-clean now.
        let mut reg = MemoryContactRegistry::new();
        reg.register_endpoint("zach", endpoint("wasmos"));
        reg.register_role_member("release-manager", "zach");
        let bytes = serde_json::to_vec(&reg).unwrap();
        let back: MemoryContactRegistry = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            back.list_endpoints("zach").unwrap(),
            reg.list_endpoints("zach").unwrap()
        );
    }
}
