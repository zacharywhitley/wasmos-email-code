//! FC-0032 Phase 8 — delegation-containment verification.
//!
//! Composes the V2 solver check with the FC-0032 §25
//! `DelegationPolicy` predicates (depth / actions subset /
//! resources subset / maximum duration). The composed check
//! answers: *"may `parent` legitimately delegate the shape
//! `child` proposes?"*
//!
//! # Non-goals
//!
//! - No overlap with `security_model_iam::verify_attenuation`
//!   (which enforces attenuation at the WIT boundary from an
//!   already-decided authority set).
//! - No cross-chain semantics — a caller walks the delegation
//!   chain and calls `verify_delegation` at each hop; the
//!   verifier makes no assumptions about ancestry beyond the
//!   parent set it is handed.

use security_model_authority::{
    AuthorityDelta, AuthoritySet, DelegationPolicy, Grant,
};

use crate::{
    compiler::compile_solver_input,
    property::VerificationProperty,
    reference::ReferenceSolver,
    solver::{ResourceLimits, Solver, SolverResult},
};

/// Result of a delegation verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegationVerification {
    /// The delegation is contained — every child grant is
    /// authorised by the parent under the delegation policy.
    Verified,
    /// The delegation was rejected. `reason` is
    /// operator-readable; the shape mirrors what
    /// `Counterexample::WidensDelegation` carries so a caller
    /// can persist both forms.
    Rejected {
        /// Grant id (hex) that triggered the rejection.
        grant_id: String,
        /// Reason.
        reason: String,
    },
    /// The V2 solver check produced Unknown — a caller with a
    /// real solver should escalate.
    Unknown {
        /// Solver reason.
        reason: String,
    },
}

impl DelegationVerification {
    /// True iff verified.
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified)
    }
}

/// Errors surfaced by [`verify_delegation`].
#[derive(Debug, thiserror::Error)]
pub enum DelegationError {
    /// Solver misconfiguration or ill-formed input.
    #[error("solver: {0}")]
    Solver(String),
}

/// Verify that a `parent` may legitimately delegate the shape
/// `child` proposes under the given `policy`.
///
/// Checks:
///
/// 1. **Policy allows delegation at all** — `policy.allowed`
///    MUST be true.
/// 2. **V2 authority containment** — every grant in
///    `child` MUST already be present in `parent`
///    (by GrantId). Uses the reference solver.
/// 3. **Depth cap** — the caller supplies the current chain
///    depth; MUST be `<= policy.depth` when the cap is set.
/// 4. **Duration cap** — a child grant with a finite
///    `validity.expires` MUST NOT specify a duration exceeding
///    `policy.maximum_duration_seconds` past the `now`
///    provided.
/// 5. **Actions/resources subset** — deferred to a follow-on
///    slice; today the V2 check is "grants must be identical
///    by content-address", which subsumes any narrower subset
///    check (since two content-addressed grants share an id iff
///    every field including actions/resources matches).
pub fn verify_delegation(
    parent: &AuthoritySet,
    child: &AuthoritySet,
    policy: &DelegationPolicy,
    current_depth: u32,
    now: i64,
) -> Result<DelegationVerification, DelegationError> {
    // (1) Policy gate.
    if !policy.allowed {
        return Ok(DelegationVerification::Rejected {
            grant_id: "-".into(),
            reason: "delegation policy forbids re-delegation".into(),
        });
    }
    // (2) Depth cap.
    if let Some(max_depth) = policy.depth {
        if current_depth > max_depth {
            return Ok(DelegationVerification::Rejected {
                grant_id: "-".into(),
                reason: format!(
                    "delegation depth {current_depth} exceeds policy max {max_depth}"
                ),
            });
        }
    }
    // (3) Duration cap.
    if let Some(max_dur) = policy.maximum_duration_seconds {
        for g in child.iter() {
            if let Some(expires) = g.validity.expires {
                let requested = expires.saturating_sub(now);
                if requested > 0 && (requested as u64) > max_dur {
                    return Ok(DelegationVerification::Rejected {
                        grant_id: g.id.to_string(),
                        reason: format!(
                            "child grant duration {}s exceeds policy max {}s",
                            requested, max_dur,
                        ),
                    });
                }
            }
        }
    }
    // (4) V2 authority containment via the reference solver.
    let delta = AuthorityDelta::between(parent, child);
    let input = compile_solver_input(
        parent.clone(),
        // Envelope is not used for V2; empty is fine.
        security_model_authority::AuthorityEnvelope::new("_delegation"),
        Some(delta),
        Vec::new(),
        None,
    )
    .map_err(|e| DelegationError::Solver(e.to_string()))?;
    let solver = ReferenceSolver::new();
    let out = solver
        .check(
            &input,
            &VerificationProperty::DelegationContainment,
            &ResourceLimits::default(),
        )
        .map_err(|e| DelegationError::Solver(e.to_string()))?;
    Ok(match out {
        SolverResult::Verified => DelegationVerification::Verified,
        SolverResult::Violated { counterexample } => match counterexample {
            crate::property::Counterexample::WidensDelegation { grant_id, summary } => {
                DelegationVerification::Rejected {
                    grant_id,
                    reason: summary,
                }
            }
            other => DelegationVerification::Rejected {
                grant_id: "-".into(),
                reason: format!("unexpected counterexample kind: {other:?}"),
            },
        },
        SolverResult::Unknown { reason } => DelegationVerification::Unknown { reason },
    })
}

// Silence dead-code lint on unused import that would otherwise
// require a config flag.
#[allow(dead_code)]
fn _touch_grant(_g: Grant) {}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_authority::{
        action::ActionSet, grant::GrantBuilder, provenance::Provenance,
        resource::ResourceSelector, validity::ValidityInterval, DelegationPolicy,
        PrincipalSelector, ProvenanceOrigin,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn grant(seed: u8) -> security_model_authority::Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::any())
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m".into(),
                },
                0,
            ))
            .build()
            .unwrap()
    }

    #[test]
    fn forbidden_policy_rejects() {
        let g = grant(0x11);
        let parent = AuthoritySet::from_iter_canonical([g.clone()]);
        let child = AuthoritySet::from_iter_canonical([g]);
        let out = verify_delegation(&parent, &child, &DelegationPolicy::forbidden(), 1, 0)
            .unwrap();
        assert!(matches!(out, DelegationVerification::Rejected { .. }));
    }

    #[test]
    fn identical_child_verifies_when_allowed() {
        let g = grant(0x11);
        let parent = AuthoritySet::from_iter_canonical([g.clone()]);
        let child = AuthoritySet::from_iter_canonical([g]);
        let out = verify_delegation(&parent, &child, &DelegationPolicy::unrestricted(), 1, 0)
            .unwrap();
        assert!(out.is_verified());
    }

    #[test]
    fn child_with_grant_parent_does_not_hold_rejects() {
        let held = grant(0x11);
        let extra = grant(0x22);
        let parent = AuthoritySet::from_iter_canonical([held.clone()]);
        let child = AuthoritySet::from_iter_canonical([held, extra.clone()]);
        let out = verify_delegation(&parent, &child, &DelegationPolicy::unrestricted(), 1, 0)
            .unwrap();
        match out {
            DelegationVerification::Rejected { grant_id, .. } => {
                assert_eq!(grant_id, extra.id.to_string());
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    #[test]
    fn depth_cap_rejects_when_exceeded() {
        let g = grant(0x11);
        let parent = AuthoritySet::from_iter_canonical([g.clone()]);
        let child = AuthoritySet::from_iter_canonical([g]);
        let out = verify_delegation(
            &parent,
            &child,
            &DelegationPolicy::allowed_with_depth(1),
            5,
            0,
        )
        .unwrap();
        assert!(matches!(out, DelegationVerification::Rejected { .. }));
    }

    #[test]
    fn duration_cap_rejects_when_child_exceeds() {
        // Child grant expires 2 hours from now; policy caps
        // at 1 hour.
        let g_short = GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(0x11))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::any())
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval {
                not_before: None,
                expires: Some(2 * 3600),
            })
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m".into(),
                },
                0,
            ))
            .build()
            .unwrap();
        let parent = AuthoritySet::from_iter_canonical([g_short.clone()]);
        let child = AuthoritySet::from_iter_canonical([g_short]);
        let policy = DelegationPolicy {
            allowed: true,
            depth: None,
            actions: None,
            resources: None,
            maximum_duration_seconds: Some(3600),
        };
        let out = verify_delegation(&parent, &child, &policy, 1, 0).unwrap();
        assert!(matches!(out, DelegationVerification::Rejected { .. }));
    }
}
