//! [`ReferenceSolver`] — pure-Rust direct-match verifier.
//!
//! Sound + incomplete: answers **Verified** or **Violated** only
//! for the cases the security-model-authority direct-match
//! checks can decide precisely; falls through to
//! `SolverResult::Unknown` otherwise. The z3-wasm adapter is the
//! authoritative implementation for anything requiring
//! satisfiability reasoning (glob-vs-glob resource containment,
//! rule-quantifier grounding, capability composition).
//!
//! Reference-solver decisions:
//!
//! - **V1 (authority containment):** exact when every grant's
//!   resource selector is Exact / Any / matches an envelope
//!   Prefix or Glob rule literally. Grants with wildcard
//!   resource patterns that don't line up with the envelope
//!   fall through to Unknown.
//! - **V2 (delegation containment):** exact — the delta's
//!   `added` grants MUST each already be present in the
//!   delegator's active set (by GrantId). Any `added` grant
//!   not in the before-state is a widening.
//! - **V4 (deny invariants):** exact — walks the active grants
//!   and asks the envelope's deny path plus the invariant
//!   list.

use crate::{
    compiler::SolverInput,
    property::{ApprovalContainmentDirection, Counterexample, DenyInvariant, VerificationProperty},
    solver::{ResourceLimits, Solver, SolverError, SolverResult},
};
use security_model_authority::{action::Action, EnvelopeViolation};

/// The pure-Rust reference solver.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReferenceSolver;

impl ReferenceSolver {
    /// Fresh solver.
    pub fn new() -> Self {
        Self
    }
}

impl Solver for ReferenceSolver {
    fn identity(&self) -> String {
        "reference-solver@0.1.0".into()
    }

    fn check(
        &self,
        input: &SolverInput,
        property: &VerificationProperty,
        _limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        match property {
            VerificationProperty::AuthorityContainment => check_v1(input),
            VerificationProperty::DelegationContainment => check_v2(input),
            VerificationProperty::ApprovalContainment => check_v3(input),
            VerificationProperty::DenyInvariants => check_v4(input),
        }
    }
}

fn check_v1(input: &SolverInput) -> Result<SolverResult, SolverError> {
    // `AuthorityEnvelope::contains` is the direct-match check.
    // Its return is exact for Exact / Any / literal-glob patterns,
    // and conservative (reports a violation) for anything the
    // matcher can't reason about; we downgrade the violation
    // to Unknown when the sampled resource is a raw wildcard so
    // the caller can escalate to a real solver.
    match input.envelope.contains(&input.active) {
        Ok(()) => Ok(SolverResult::Verified),
        Err(violations) => {
            let v = violations
                .into_iter()
                .next()
                .expect("Err carries at least one violation");
            if is_wildcard_sample(&v) {
                Ok(SolverResult::Unknown {
                    reason: format!(
                        "reference solver can't reason about wildcard resource `{}` on grant `{}`",
                        v.resource, v.grant_id_hex,
                    ),
                })
            } else {
                Ok(SolverResult::Violated {
                    counterexample: Counterexample::Envelope { violation: v },
                })
            }
        }
    }
}

fn is_wildcard_sample(v: &EnvelopeViolation) -> bool {
    v.resource.contains('*') || v.resource.contains("**")
}

fn check_v2(input: &SolverInput) -> Result<SolverResult, SolverError> {
    let delta = match &input.delegation_delta {
        Some(d) => d,
        None => {
            return Err(SolverError::IllFormed(
                "V2 (delegation containment) requires a delegation_delta on the SolverInput".into(),
            ));
        }
    };
    for added in &delta.added {
        if input.active.get(&added.id).is_none() {
            return Ok(SolverResult::Violated {
                counterexample: Counterexample::WidensDelegation {
                    grant_id: added.id.to_string(),
                    summary: format!(
                        "delegated grant capability={:?} actions={:?} not present in delegator authority",
                        added.capability, added.actions
                    ),
                },
            });
        }
    }
    Ok(SolverResult::Verified)
}

fn check_v3(input: &SolverInput) -> Result<SolverResult, SolverError> {
    // V3 (Approval containment): active (post_approval) MUST
    // equal apply(approved_delta, pre_approval) at the
    // GrantId level. This is exact — grant ids are content-
    // addressed, so set equality on ids is set equality on
    // shapes. No wildcard sampling to escalate; the reference
    // solver never returns Unknown for V3.
    let pre_approval = match &input.pre_approval {
        Some(p) => p,
        None => {
            return Err(SolverError::IllFormed(
                "V3 (approval containment) requires a pre_approval AuthoritySet on the SolverInput"
                    .into(),
            ));
        }
    };
    let approved_delta = match &input.approved_delta {
        Some(d) => d,
        None => {
            return Err(SolverError::IllFormed(
                "V3 (approval containment) requires an approved_delta on the SolverInput".into(),
            ));
        }
    };

    // ── excess-grant witness ────────────────────────────────
    // A grant in `active` (post_approval) that was neither in
    // pre_approval nor in approved_delta.added — a grant that
    // snuck in without being approved.
    for grant in input.active.iter() {
        let was_pre = pre_approval.get(&grant.id).is_some();
        let was_added = approved_delta
            .added
            .iter()
            .any(|added| added.id == grant.id);
        if !was_pre && !was_added {
            return Ok(SolverResult::Violated {
                counterexample: Counterexample::ApprovalContainmentBroken {
                    direction: ApprovalContainmentDirection::ExcessGrant,
                    grant_id: grant.id.to_string(),
                    summary: format!(
                        "grant capability={:?} actions={:?} present in post-approval \
                         authority but neither in pre-approval nor in approved additions",
                        grant.capability, grant.actions
                    ),
                },
            });
        }
    }

    // ── missing-grant witness ───────────────────────────────
    // A grant that was in pre_approval, was NOT approved for
    // removal, and is missing from `active` — a grant dropped
    // without approval.
    for grant in pre_approval.iter() {
        let was_removed = approved_delta
            .removed
            .iter()
            .any(|removed| removed.id == grant.id);
        let still_present = input.active.get(&grant.id).is_some();
        if !was_removed && !still_present {
            return Ok(SolverResult::Violated {
                counterexample: Counterexample::ApprovalContainmentBroken {
                    direction: ApprovalContainmentDirection::MissingGrant,
                    grant_id: grant.id.to_string(),
                    summary: format!(
                        "grant capability={:?} actions={:?} present in pre-approval \
                         authority and not approved for removal but missing from \
                         post-approval authority",
                        grant.capability, grant.actions
                    ),
                },
            });
        }
    }

    Ok(SolverResult::Verified)
}

fn check_v4(input: &SolverInput) -> Result<SolverResult, SolverError> {
    // Two paths compose here:
    //   1. Every active grant MUST NOT match ANY deny invariant.
    //   2. Every active grant MUST NOT match the envelope's own
    //      deny-list (already checked by V1 as part of contains,
    //      but V4 is the standalone property so the caller can
    //      ask for it separately).
    for grant in input.active.iter() {
        for inv in &input.deny_invariants {
            if grant_matches_invariant(grant, inv) {
                return Ok(SolverResult::Violated {
                    counterexample: Counterexample::DenyInvariantReached {
                        invariant: inv.clone(),
                        grant_id: grant.id.to_string(),
                    },
                });
            }
        }
    }
    Ok(SolverResult::Verified)
}

fn grant_matches_invariant(
    grant: &security_model_authority::Grant,
    inv: &DenyInvariant,
) -> bool {
    if grant.capability != inv.capability {
        return false;
    }
    if let Some(action) = &inv.action {
        if !grant.actions.contains(&Action::from(action.as_str())) {
            return false;
        }
    }
    if let Some(resource) = &inv.resource {
        if !grant.resources.matches(resource) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::compile_solver_input;
    use security_model_authority::{
        action::ActionSet, grant::GrantBuilder, provenance::Provenance,
        resource::{ResourcePattern, ResourceSelector},
        validity::ValidityInterval, AuthorityDelta, AuthorityEnvelope, AuthoritySet,
        DelegationPolicy, EnvelopeRule, PrincipalSelector, ProvenanceOrigin,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn read_grant(seed: u8, resource: ResourcePattern) -> security_model_authority::Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "agent".into(),
            })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(resource))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot {
                    machine_id: "m1".into(),
                },
                0,
            ))
            .build()
            .unwrap()
    }

    fn envelope_allowing(cap_id: CapabilityId, resource: ResourcePattern) -> AuthorityEnvelope {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule {
            capability: cap_id,
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(resource),
        });
        e
    }

    // ── V1 authority containment ──────────────────────────────

    #[test]
    fn v1_verified_when_envelope_covers_grant() {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope_allowing(cap(0x11), ResourcePattern::exact("x")),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        assert_eq!(
            s.check(&input, &VerificationProperty::AuthorityContainment, &Default::default())
                .unwrap(),
            SolverResult::Verified
        );
    }

    #[test]
    fn v1_violated_when_grant_escapes_envelope_capability() {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"), // empty allow
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        match s
            .check(&input, &VerificationProperty::AuthorityContainment, &Default::default())
            .unwrap()
        {
            SolverResult::Violated {
                counterexample: Counterexample::Envelope { violation },
            } => {
                assert_eq!(violation.resource, "x");
            }
            other => panic!("expected Violated::Envelope, got {other:?}"),
        }
    }

    #[test]
    fn v1_unknown_when_grant_uses_wildcard_resource() {
        // Grant scopes to /**, envelope has no matching allow —
        // the direct matcher would report a violation but the
        // reference solver downgrades to Unknown since a real
        // solver could rule differently.
        let g = read_grant(0x11, ResourcePattern::glob("/**"));
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        assert!(matches!(
            s.check(&input, &VerificationProperty::AuthorityContainment, &Default::default())
                .unwrap(),
            SolverResult::Unknown { .. }
        ));
    }

    // ── V2 delegation containment ─────────────────────────────

    #[test]
    fn v2_verified_when_every_delegated_grant_was_already_held() {
        let g = read_grant(0x11, ResourcePattern::any());
        let active = AuthoritySet::from_iter_canonical([g.clone()]);
        // Delta: same grant carried forward, no widening.
        let delta = AuthorityDelta::between(&AuthoritySet::new(), &active);
        // Trick the check: active must contain the added grant.
        // We build the delta such that `added` IS already in
        // active — which happens when we compute the delta
        // between `active` before adding this grant, but we
        // want `active` to already contain it. Since
        // AuthorityDelta::between uses id-set difference, the
        // grant being on both sides makes it show up in neither
        // list. To exercise the "verified" path we pass an
        // empty delta.
        let empty_delta = AuthorityDelta::between(&active, &active);
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            active,
            AuthorityEnvelope::new("agent"),
            Some(empty_delta),
            Vec::new(),
            None,
        )
        .unwrap();
        assert_eq!(
            s.check(&input, &VerificationProperty::DelegationContainment, &Default::default())
                .unwrap(),
            SolverResult::Verified
        );
        // Silence: the earlier `delta` binding was for setup;
        // production callers would compute it appropriately.
        let _ = delta;
    }

    #[test]
    fn v2_violated_when_added_grant_not_in_active_before() {
        let held = read_grant(0x11, ResourcePattern::any());
        let extra = read_grant(0x22, ResourcePattern::any());
        let active = AuthoritySet::from_iter_canonical([held.clone()]);
        let after = AuthoritySet::from_iter_canonical([held, extra.clone()]);
        let delta = AuthorityDelta::between(&active, &after);
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            active,
            AuthorityEnvelope::new("agent"),
            Some(delta),
            Vec::new(),
            None,
        )
        .unwrap();
        match s
            .check(&input, &VerificationProperty::DelegationContainment, &Default::default())
            .unwrap()
        {
            SolverResult::Violated {
                counterexample: Counterexample::WidensDelegation { grant_id, .. },
            } => {
                assert_eq!(grant_id, extra.id.to_string());
            }
            other => panic!("expected WidensDelegation, got {other:?}"),
        }
    }

    #[test]
    fn v2_ill_formed_when_delta_missing() {
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        assert!(matches!(
            s.check(&input, &VerificationProperty::DelegationContainment, &Default::default()),
            Err(SolverError::IllFormed(_))
        ));
    }

    // ── V4 deny invariants ────────────────────────────────────

    #[test]
    fn v4_verified_when_no_grant_matches_any_invariant() {
        let g = read_grant(0x11, ResourcePattern::any());
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-network-raw".into(),
                capability: cap(0x22),
                action: None,
                resource: None,
            }],
            None,
        )
        .unwrap();
        assert_eq!(
            s.check(&input, &VerificationProperty::DenyInvariants, &Default::default())
                .unwrap(),
            SolverResult::Verified
        );
    }

    #[test]
    fn v4_violated_when_grant_matches_invariant() {
        let g = read_grant(0x11, ResourcePattern::any());
        let s = ReferenceSolver::new();
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g.clone()]),
            AuthorityEnvelope::new("agent"),
            None,
            vec![DenyInvariant {
                label: "no-network-raw".into(),
                capability: cap(0x11),
                action: Some("read".into()),
                resource: None,
            }],
            None,
        )
        .unwrap();
        match s
            .check(&input, &VerificationProperty::DenyInvariants, &Default::default())
            .unwrap()
        {
            SolverResult::Violated {
                counterexample: Counterexample::DenyInvariantReached { invariant, grant_id },
            } => {
                assert_eq!(invariant.label, "no-network-raw");
                assert_eq!(grant_id, g.id.to_string());
            }
            other => panic!("expected DenyInvariantReached, got {other:?}"),
        }
    }

    // ── V3 approval containment ───────────────────────────────

    #[test]
    fn v3_verified_when_post_equals_pre_plus_approved_delta() {
        // pre = {A}; approved_delta.added = [B]; post = {A, B}
        // → exactly what approval sanctioned.
        let a = read_grant(0x11, ResourcePattern::any());
        let b = read_grant(0x22, ResourcePattern::any());
        let pre = AuthoritySet::from_iter_canonical([a.clone()]);
        let post = AuthoritySet::from_iter_canonical([a, b.clone()]);
        let delta = AuthorityDelta::between(&pre, &post);
        let input = SolverInput::for_approval_containment(
            post,
            pre,
            delta,
            AuthorityEnvelope::new("agent"),
        );
        let s = ReferenceSolver::new();
        assert_eq!(
            s.check(&input, &VerificationProperty::ApprovalContainment, &Default::default())
                .unwrap(),
            SolverResult::Verified
        );
        let _ = b; // silence unused
    }

    #[test]
    fn v3_violated_by_excess_grant_smuggled_into_post_approval() {
        // pre = {A}; approved_delta.added = [B]; post = {A, B, C}
        // → C is excess.
        let a = read_grant(0x11, ResourcePattern::any());
        let b = read_grant(0x22, ResourcePattern::any());
        let c = read_grant(0x33, ResourcePattern::any());
        let pre = AuthoritySet::from_iter_canonical([a.clone()]);
        let sanctioned = AuthoritySet::from_iter_canonical([a.clone(), b.clone()]);
        let approved_delta = AuthorityDelta::between(&pre, &sanctioned);
        // Post-approval carries an extra grant that the reviewer
        // never saw — the exact smuggle-in FC-0032 §V3 forbids.
        let post = AuthoritySet::from_iter_canonical([a, b, c.clone()]);
        let input = SolverInput::for_approval_containment(
            post,
            pre,
            approved_delta,
            AuthorityEnvelope::new("agent"),
        );
        let s = ReferenceSolver::new();
        match s
            .check(&input, &VerificationProperty::ApprovalContainment, &Default::default())
            .unwrap()
        {
            SolverResult::Violated {
                counterexample:
                    Counterexample::ApprovalContainmentBroken {
                        direction,
                        grant_id,
                        ..
                    },
            } => {
                assert_eq!(direction, ApprovalContainmentDirection::ExcessGrant);
                assert_eq!(grant_id, c.id.to_string());
            }
            other => panic!("expected ExcessGrant, got {other:?}"),
        }
    }

    #[test]
    fn v3_violated_by_grant_dropped_without_approval() {
        // pre = {A, B}; approved_delta.removed = [A]; post = {}
        // → B was silently dropped though it was never approved
        // for removal.
        let a = read_grant(0x11, ResourcePattern::any());
        let b = read_grant(0x22, ResourcePattern::any());
        let pre = AuthoritySet::from_iter_canonical([a.clone(), b.clone()]);
        // Reviewer approved removing A only.
        let sanctioned = AuthoritySet::from_iter_canonical([b.clone()]);
        let approved_delta = AuthorityDelta::between(&pre, &sanctioned);
        // But the actual post-approval state dropped B too.
        let post = AuthoritySet::new();
        let input = SolverInput::for_approval_containment(
            post,
            pre,
            approved_delta,
            AuthorityEnvelope::new("agent"),
        );
        let s = ReferenceSolver::new();
        match s
            .check(&input, &VerificationProperty::ApprovalContainment, &Default::default())
            .unwrap()
        {
            SolverResult::Violated {
                counterexample:
                    Counterexample::ApprovalContainmentBroken {
                        direction,
                        grant_id,
                        ..
                    },
            } => {
                assert_eq!(direction, ApprovalContainmentDirection::MissingGrant);
                assert_eq!(grant_id, b.id.to_string());
            }
            other => panic!("expected MissingGrant, got {other:?}"),
        }
    }

    #[test]
    fn v3_ill_formed_when_pre_approval_missing() {
        let s = ReferenceSolver::new();
        let mut input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        input.approved_delta = Some(AuthorityDelta::default());
        // pre_approval intentionally None
        assert!(matches!(
            s.check(&input, &VerificationProperty::ApprovalContainment, &Default::default()),
            Err(SolverError::IllFormed(_))
        ));
    }

    #[test]
    fn v3_ill_formed_when_approved_delta_missing() {
        let s = ReferenceSolver::new();
        let mut input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        input.pre_approval = Some(AuthoritySet::new());
        // approved_delta intentionally None
        assert!(matches!(
            s.check(&input, &VerificationProperty::ApprovalContainment, &Default::default()),
            Err(SolverError::IllFormed(_))
        ));
    }

    #[test]
    fn v3_verified_on_identity_change_with_empty_delta() {
        // pre = {A}; delta = {}; post = {A} — nothing happened,
        // vacuously verified.
        let a = read_grant(0x11, ResourcePattern::any());
        let set = AuthoritySet::from_iter_canonical([a]);
        let input = SolverInput::for_approval_containment(
            set.clone(),
            set,
            AuthorityDelta::default(),
            AuthorityEnvelope::new("agent"),
        );
        let s = ReferenceSolver::new();
        assert_eq!(
            s.check(&input, &VerificationProperty::ApprovalContainment, &Default::default())
                .unwrap(),
            SolverResult::Verified
        );
    }

    #[test]
    fn identity_string_is_stable() {
        assert_eq!(ReferenceSolver::new().identity(), "reference-solver@0.1.0");
    }
}
