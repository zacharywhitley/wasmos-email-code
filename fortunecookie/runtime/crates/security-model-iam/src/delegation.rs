//! FC-0031 Phase 7 (slice) — delegation + attenuation at the
//! security-model layer.
//!
//! The FortuneCookie layer (fc-issuer, fc-broker's constraint
//! system) already enforces detailed FC-0009 / FC-0011 constraint
//! attenuation between parent and child envelopes. This module
//! adds the *model-level* check: "does the child's requested
//! authority grant set narrow — never widen — the parent's, when
//! interpreted through the compiled security model's capability
//! vocabulary?"
//!
//! # Non-goals
//!
//! - No overlap with FC-0011 constraint attenuation.
//!   [`fc_constraints::constraint_narrows`] remains the authority
//!   on typed constraint narrowing at the FC layer; this module's
//!   [`verify_attenuation`] only reasons about capability presence
//!   and resource narrowing.
//! - No token / envelope handling. This module is purely
//!   deterministic set math over [`AuthorityGrant`]s.

use std::collections::BTreeMap;

use security_model_core::{CapabilityId, CompiledModel};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A single capability grant issued to a principal by an authority.
/// The `capability` field identifies the WIT operation via the
/// model's stable [`CapabilityId`]. `resource`, when set, narrows
/// the grant to a specific resource instance — `None` means
/// "unbounded on the capability's resource dimension" (matches the
/// FC-0031 §11 `resource_parameter = None` case).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AuthorityGrant {
    /// The capability id (from the compiled model).
    pub capability: CapabilityId,
    /// Optional resource narrowing — a stable string opaque at this
    /// layer. `None` = unbounded.
    pub resource: Option<String>,
}

impl AuthorityGrant {
    /// Convenience — build an unbounded grant.
    pub fn new(capability: CapabilityId) -> Self {
        Self {
            capability,
            resource: None,
        }
    }

    /// Convenience — build a grant scoped to `resource`.
    pub fn resource_scoped(capability: CapabilityId, resource: impl Into<String>) -> Self {
        Self {
            capability,
            resource: Some(resource.into()),
        }
    }
}

/// An ordered set of grants. Kept as a `Vec` (not a `HashSet`) so
/// callers can preserve provenance ordering; equality / attenuation
/// are shape-only checks that don't depend on order.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthoritySet {
    /// The grants in this set.
    pub grants: Vec<AuthorityGrant>,
}

impl AuthoritySet {
    /// Empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set carrying `grants`.
    pub fn from_grants(grants: impl IntoIterator<Item = AuthorityGrant>) -> Self {
        Self {
            grants: grants.into_iter().collect(),
        }
    }

    /// True iff the set has no grants.
    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    /// Group grants by capability id, collecting each cap's resource
    /// scopes. `None` in the resulting `Vec<Option<String>>` means
    /// "at least one unbounded grant existed for this capability."
    fn index(&self) -> BTreeMap<CapabilityId, Vec<Option<String>>> {
        let mut map: BTreeMap<CapabilityId, Vec<Option<String>>> = BTreeMap::new();
        for g in &self.grants {
            map.entry(g.capability).or_default().push(g.resource.clone());
        }
        map
    }
}

/// Provenance summary produced by a successful attenuation check.
/// Names every child grant with the parent grant that authorised
/// it — useful for audit and for downstream layers building
/// delegation-chain diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttenuationSummary {
    /// One record per child grant.
    pub bindings: Vec<GrantBinding>,
}

/// A single "child grant → parent grant" attribution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantBinding {
    /// The child grant (as supplied).
    pub child: AuthorityGrant,
    /// The parent grant that authorised it. Equal to `child` when
    /// the parent grant had the same resource scope; otherwise the
    /// parent's unbounded (`resource: None`) grant when the child
    /// added a scope narrowing.
    pub parent: AuthorityGrant,
}

/// FC-0031 §Phase 7 — check that a child's grant set narrows a
/// parent's. Returns a provenance summary on success.
///
/// Rules:
///
/// - Every child grant's capability MUST appear in `model`
///   (guards against a delegator emitting a capability id that
///   isn't in the model's vocabulary at all).
/// - For every child grant, either
///     (a) `parent` has an unbounded grant (`resource: None`) for
///         the same capability — the child MAY specialise, OR
///     (b) `parent` has a scoped grant equal to the child's.
/// - A child grant whose `resource` widens the parent's
///   (`parent` scoped to X, `child` scoped to Y ≠ X, no unbounded
///   parent grant) is a widening and is rejected.
/// - Extra parent grants that no child grant references are fine —
///   attenuation is "child ⊆ parent," not equality.
///
/// # Errors
///
/// - [`AttenuationError::UnknownCapability`] — child grant names a
///   capability id not in `model`.
/// - [`AttenuationError::CapabilityNotInParent`] — child grant's
///   capability has no matching grant in the parent set.
/// - [`AttenuationError::ResourceWidens`] — child scoped to a
///   resource the parent never scoped to (and had no unbounded
///   grant for).
pub fn verify_attenuation(
    model: &CompiledModel,
    parent: &AuthoritySet,
    child: &AuthoritySet,
) -> Result<AttenuationSummary, AttenuationError> {
    // (0) Grounding check — every child capability id MUST be in
    // the model. Bad ids are always a hard error before any
    // set-arithmetic runs.
    let known: std::collections::BTreeSet<CapabilityId> =
        model.capability_ids.values().copied().collect();
    for g in &child.grants {
        if !known.contains(&g.capability) {
            return Err(AttenuationError::UnknownCapability(g.capability));
        }
    }

    let parent_index = parent.index();
    let mut bindings: Vec<GrantBinding> = Vec::with_capacity(child.grants.len());
    for g in &child.grants {
        let scopes = match parent_index.get(&g.capability) {
            Some(s) if !s.is_empty() => s,
            _ => return Err(AttenuationError::CapabilityNotInParent(g.capability)),
        };

        // Unbounded parent grant covers any child scope.
        let has_unbounded = scopes.iter().any(|s| s.is_none());
        if has_unbounded {
            bindings.push(GrantBinding {
                child: g.clone(),
                parent: AuthorityGrant::new(g.capability),
            });
            continue;
        }

        // No unbounded parent — the child MUST name a resource that
        // one of the parent's scoped grants also names. In particular
        // an unbounded child grant (None) against only-scoped parent
        // grants is a widening.
        let matched: Option<&Option<String>> =
            scopes.iter().find(|parent_scope| *parent_scope == &g.resource);
        match matched {
            Some(_) => bindings.push(GrantBinding {
                child: g.clone(),
                parent: g.clone(),
            }),
            None => {
                return Err(AttenuationError::ResourceWidens {
                    capability: g.capability,
                    child_resource: g.resource.clone(),
                    parent_scopes: scopes.iter().map(|s| s.clone()).collect(),
                });
            }
        }
    }
    Ok(AttenuationSummary { bindings })
}

/// Errors surfaced by [`verify_attenuation`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AttenuationError {
    /// Child grant names a capability id not in the compiled model.
    #[error("child grant capability {0:?} is not in the compiled model")]
    UnknownCapability(CapabilityId),
    /// Parent set has no grant for the child's capability.
    #[error("child grant capability {0:?} is not present in the parent authority set")]
    CapabilityNotInParent(CapabilityId),
    /// Child scopes to a resource the parent never scoped to
    /// (and had no unbounded grant for) — widening.
    #[error(
        "child grant capability {capability:?} narrows to {child_resource:?}, \
         but parent only scopes to {parent_scopes:?}"
    )]
    ResourceWidens {
        /// The capability id involved.
        capability: CapabilityId,
        /// The child's resource scope (or `None` for unbounded).
        child_resource: Option<String>,
        /// The parent's scoped-only set (never contains `None` when
        /// this variant fires — an unbounded parent covers any
        /// child scope).
        parent_scopes: Vec<Option<String>>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, CapabilityDef, ModelSource, PrincipalType, SecurityModel,
    };

    fn build_model_with(ops: &[&str]) -> CompiledModel {
        let capabilities = ops
            .iter()
            .map(|op| CapabilityDef {
                operation: (*op).into(),
                resource_parameter: None,
            })
            .collect();
        let src = ModelSource {
            model: SecurityModel {
                namespace: "test:ns".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType {
                    name: "user".into(),
                }],
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: Vec::new(),
                capabilities,
            },
        };
        compile(&src).expect("compile")
    }

    fn cap(model: &CompiledModel, key: &str) -> CapabilityId {
        *model
            .capability_id(key)
            .unwrap_or_else(|| panic!("capability {key} missing from fixture model"))
    }

    #[test]
    fn unbounded_parent_allows_any_child_scope() {
        // Parent grants `read` unbounded; child asks for `read`
        // narrowed to a specific resource. Attenuates.
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let parent = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
        let child = AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/etc")]);
        let sum = verify_attenuation(&model, &parent, &child).expect("narrower is ok");
        assert_eq!(sum.bindings.len(), 1);
        assert_eq!(sum.bindings[0].parent.resource, None);
        assert_eq!(sum.bindings[0].child.resource.as_deref(), Some("/etc"));
    }

    #[test]
    fn parent_and_child_matching_scope_binds_to_itself() {
        // Parent grants `read` scoped to /etc; child grants same
        // exact scope. Attenuates.
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let parent =
            AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/etc")]);
        let child = AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/etc")]);
        let sum = verify_attenuation(&model, &parent, &child).expect("equal is ok");
        assert_eq!(
            sum.bindings[0].parent.resource.as_deref(),
            Some("/etc")
        );
    }

    #[test]
    fn parent_scoped_only_rejects_child_widening_to_unbounded() {
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let parent =
            AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/etc")]);
        // Child asks for unbounded — MUST be rejected as widening.
        let child = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
        let err = verify_attenuation(&model, &parent, &child).unwrap_err();
        assert!(matches!(err, AttenuationError::ResourceWidens { .. }));
    }

    #[test]
    fn parent_scoped_only_rejects_child_different_scope() {
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let parent =
            AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/etc")]);
        let child =
            AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/var")]);
        let err = verify_attenuation(&model, &parent, &child).unwrap_err();
        match err {
            AttenuationError::ResourceWidens {
                child_resource,
                parent_scopes,
                ..
            } => {
                assert_eq!(child_resource.as_deref(), Some("/var"));
                assert_eq!(parent_scopes, vec![Some("/etc".to_string())]);
            }
            other => panic!("expected ResourceWidens, got {other:?}"),
        }
    }

    #[test]
    fn missing_capability_in_parent_rejects() {
        let model = build_model_with(&["wasi:fs/read@1.0.0", "wasi:fs/write@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let write = cap(&model, "wasi:fs/write@1.0.0");
        let parent = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
        let child = AuthoritySet::from_grants([AuthorityGrant::new(write)]);
        assert_eq!(
            verify_attenuation(&model, &parent, &child).unwrap_err(),
            AttenuationError::CapabilityNotInParent(write)
        );
    }

    #[test]
    fn child_capability_not_in_model_rejects() {
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        // Contrive a CapabilityId that CAN'T be in the model — the
        // id space is a truncated SHA-256, so [0xff; 16] is
        // astronomically unlikely to collide with a real id.
        let bogus = security_model_core::CapabilityId([0xff; security_model_core::ENTITY_ID_LEN]);
        let parent = AuthoritySet::from_grants([AuthorityGrant::new(bogus)]);
        let child = AuthoritySet::from_grants([AuthorityGrant::new(bogus)]);
        assert_eq!(
            verify_attenuation(&model, &parent, &child).unwrap_err(),
            AttenuationError::UnknownCapability(bogus)
        );
    }

    #[test]
    fn extra_parent_grants_are_fine() {
        // Parent has {read, write}; child only asks for {read}.
        let model = build_model_with(&["wasi:fs/read@1.0.0", "wasi:fs/write@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let write = cap(&model, "wasi:fs/write@1.0.0");
        let parent = AuthoritySet::from_grants([
            AuthorityGrant::new(read),
            AuthorityGrant::new(write),
        ]);
        let child = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
        let sum = verify_attenuation(&model, &parent, &child).expect("subset is ok");
        assert_eq!(sum.bindings.len(), 1);
    }

    #[test]
    fn empty_child_always_attenuates() {
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let parent = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
        let sum = verify_attenuation(&model, &parent, &AuthoritySet::new())
            .expect("empty child is trivially attenuated");
        assert!(sum.bindings.is_empty());
    }

    #[test]
    fn parent_has_both_scoped_and_unbounded_prefers_unbounded_binding() {
        // Parent grants BOTH an unbounded read AND a /etc-scoped
        // read. Child asks for /var. Unbounded parent grant should
        // cover the child request — the resulting binding names
        // the unbounded parent grant, not any of the scoped ones.
        let model = build_model_with(&["wasi:fs/read@1.0.0"]);
        let read = cap(&model, "wasi:fs/read@1.0.0");
        let parent = AuthoritySet::from_grants([
            AuthorityGrant::new(read),
            AuthorityGrant::resource_scoped(read, "/etc"),
        ]);
        let child = AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "/var")]);
        let sum = verify_attenuation(&model, &parent, &child).expect("unbounded covers");
        assert_eq!(sum.bindings[0].parent.resource, None);
    }
}
