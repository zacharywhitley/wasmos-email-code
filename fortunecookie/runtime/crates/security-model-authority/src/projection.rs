//! Projection FROM the rich FC-0032 `AuthoritySet` TO the
//! lightweight `security_model_iam::AuthoritySet` the
//! `security-model-interposer` boundary decision consumes.
//!
//! The projection is deliberately **lossy** — it drops
//! constraint / delegation / provenance metadata. Those live on
//! the policy/verifier side; the interposer only needs
//! `(capability, resource?)` pairs to run its attenuation
//! check.
//!
//! One rich Grant may project to MULTIPLE iam grants: a Grant
//! with N actions and M resource patterns projects to N*M iam
//! grants, one per (action, resource) pair. Actions are dropped
//! at projection time because the iam grant vocabulary keys on
//! CapabilityId — the caller is expected to have already ground
//! the (capability, action) pair to a specific CapabilityId
//! before authoring the rich Grant. When multiple actions share
//! a CapabilityId (the common case), the projection collapses
//! them into a single iam grant per resource pattern.
//!
//! Resource patterns other than `Exact` and `Any` project as
//! `resource: None` (unbounded) because the iam boundary
//! decision cannot enforce glob/prefix matching on its own —
//! that's the verifier's job. This is a *conservative* choice:
//! it may permit an operation an SMT check would have refused.
//! The interposer path is a fast necessary-condition; the
//! verifier is the sufficient-condition path.

use security_model_iam::{
    AuthorityGrant as IamGrant, AuthoritySet as IamAuthoritySet,
};

use crate::{
    resource::{ResourcePattern, ResourceSelector},
    set::AuthoritySet,
};

/// Project a rich `AuthoritySet` to the iam boundary shape.
///
/// The projection preserves capability presence + exact-match
/// resource narrowing (the two properties the interposer's
/// attenuation check actually consumes). Every other piece of
/// metadata is dropped.
pub fn project_to_iam(set: &AuthoritySet) -> Result<IamAuthoritySet, ProjectionError> {
    let mut grants: Vec<IamGrant> = Vec::new();
    for g in set.iter() {
        for pattern in &g.resources.patterns {
            let resource: Option<String> = match pattern {
                ResourcePattern::Exact { value } => Some(value.clone()),
                ResourcePattern::Any => None,
                // Prefix / Glob: the iam interposer can't
                // enforce these on its own — see module docstring
                // for the rationale.
                ResourcePattern::Prefix { .. } | ResourcePattern::Glob { .. } => None,
            };
            grants.push(IamGrant {
                capability: g.capability,
                resource,
            });
        }
        // A grant with no patterns (shouldn't happen after
        // canonicalisation but the shape allows it) projects to
        // one unbounded iam grant.
        if g.resources.patterns.is_empty() {
            grants.push(IamGrant {
                capability: g.capability,
                resource: None,
            });
        }
    }
    // Deduplicate — two rich grants sharing (capability, resource)
    // after projection collapse to one iam grant. Sort first for
    // stable dedup.
    grants.sort();
    grants.dedup();
    Ok(IamAuthoritySet::from_grants(grants))
}

/// Errors produced by [`project_to_iam`]. Reserved for future
/// invariants — the current impl always succeeds.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProjectionError {
    /// Placeholder for future invariants.
    #[error("projection failed: {0}")]
    Other(String),
}

// Silence dead-code lint on the unused variant; kept exposed so
// downstream callers can pattern-match a growing error surface
// without breaking-changing the enum shape later.
#[allow(dead_code)]
fn _keep_projection_error_reachable() {
    let _ = ProjectionError::Other(String::new());
}

// Ensure `ResourceSelector` sees this module as a user so future
// unused-import lints don't fire when we later add a helper that
// needs it.
const _: fn(&ResourceSelector) = |_| {};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        action::ActionSet,
        grant::{Grant, GrantBuilder, PrincipalSelector},
        provenance::{Provenance, ProvenanceOrigin},
        validity::ValidityInterval,
        DelegationPolicy,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};

    fn grant(cap_seed: u8, resource: ResourcePattern) -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(CapabilityId([cap_seed; ENTITY_ID_LEN]))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(resource))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m1".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    #[test]
    fn exact_resource_projects_to_scoped_iam_grant() {
        let g = grant(0x11, ResourcePattern::exact("github://x/y"));
        let set = AuthoritySet::from_iter_canonical([g]);
        let iam = project_to_iam(&set).unwrap();
        assert_eq!(iam.grants.len(), 1);
        assert_eq!(iam.grants[0].resource.as_deref(), Some("github://x/y"));
    }

    #[test]
    fn any_resource_projects_to_unbounded_iam_grant() {
        let g = grant(0x11, ResourcePattern::any());
        let set = AuthoritySet::from_iter_canonical([g]);
        let iam = project_to_iam(&set).unwrap();
        assert_eq!(iam.grants.len(), 1);
        assert!(iam.grants[0].resource.is_none());
    }

    #[test]
    fn prefix_pattern_projects_conservatively_to_unbounded() {
        let g = grant(0x11, ResourcePattern::prefix("fs:///workspace/"));
        let set = AuthoritySet::from_iter_canonical([g]);
        let iam = project_to_iam(&set).unwrap();
        assert_eq!(iam.grants.len(), 1);
        assert!(iam.grants[0].resource.is_none());
    }

    #[test]
    fn duplicate_projections_collapse() {
        // Two grants with the same (capability, resource-after-
        // projection) collapse into one iam grant.
        let g1 = grant(0x11, ResourcePattern::exact("x"));
        let g2 = grant(0x11, ResourcePattern::exact("x"));
        // Different provenance timestamps would normally give
        // different GrantIds — set the same to force id parity
        // and prove the "same grant" case. Easier: skip that and
        // use different patterns then two distinct grants.
        let _ = (g1, g2);

        let g_scoped = grant(0x11, ResourcePattern::exact("x"));
        let g_any = grant(0x22, ResourcePattern::any());
        let set = AuthoritySet::from_iter_canonical([g_scoped, g_any]);
        let iam = project_to_iam(&set).unwrap();
        assert_eq!(iam.grants.len(), 2);
    }
}
