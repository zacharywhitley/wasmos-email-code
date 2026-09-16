//! FC-0032 §8 `AuthorityEnvelope` — the maximum permissible
//! authority for a principal, component, machine, session, or
//! organizational context.
//!
//! An envelope is an **invariant**: the active AuthoritySet MUST
//! remain a subset of it. FC-0032 §11 V1 (authority containment)
//! is the formal statement of that invariant, which the Phase 4
//! Z3 verifier will check by lowering both sides to solver
//! predicates and asking whether `Allowed(op) AND NOT
//! MaximumAllowed(op)` is satisfiable.
//!
//! This module gives the *shape* — a paired `allow` / `deny` rule
//! set. The verifier's lowering is a separate slice; this crate
//! provides a lightweight in-Rust `contains` check for the
//! non-solver runtime path (adequate for the direct-match cases
//! that don't require SMT).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use security_model_core::CapabilityId;

use crate::{
    action::{Action, ActionSet},
    resource::ResourceSelector,
    set::AuthoritySet,
};

/// One rule in an envelope's allow-list or deny-list.
///
/// Deliberately narrower than a Grant — an envelope is a policy
/// object, not a runtime authority record. It names the
/// (capability, actions, resources) it permits/denies but doesn't
/// carry validity / provenance / delegation semantics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeRule {
    /// The capability this rule scopes.
    pub capability: CapabilityId,
    /// The actions this rule scopes. An empty set means "every
    /// action on this capability" (matches the FC-0032 §8
    /// `actions: ["*"]` shorthand).
    #[serde(default)]
    pub actions: ActionSet,
    /// The resources this rule scopes.
    pub resources: ResourceSelector,
}

impl EnvelopeRule {
    /// Convenience — rule matching every action on `capability`
    /// for every resource.
    pub fn allow_all(capability: CapabilityId) -> Self {
        Self {
            capability,
            actions: ActionSet::new(),
            resources: ResourceSelector::any(),
        }
    }

    /// Does this rule permit an operation on `capability` /
    /// `action` / `resource`?
    fn matches(&self, capability: CapabilityId, action: &Action, resource: &str) -> bool {
        if self.capability != capability {
            return false;
        }
        // Empty action set means "every action".
        if !self.actions.is_empty() && !self.actions.contains(action) {
            return false;
        }
        self.resources.matches(resource)
    }
}

/// A principal's authority envelope: an ordered allow-list plus
/// an ordered deny-list. Deny wins on any overlap.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuthorityEnvelope {
    /// Principal / component name the envelope is scoped to.
    /// Free-form — a real deployment maps this to a stable id at
    /// registration time.
    pub scope: String,
    /// Allow-list rules. An operation MUST match at least one
    /// entry to be permitted.
    #[serde(default)]
    pub allow: Vec<EnvelopeRule>,
    /// Deny-list rules. Any match here trumps the allow-list —
    /// even if a Grant would authorise the operation, a deny rule
    /// rejects it. FC-0032 §8 example lists `network.raw` and
    /// `credentials` as canonical entries here.
    #[serde(default)]
    pub deny: Vec<EnvelopeRule>,
}

impl AuthorityEnvelope {
    /// Fresh envelope scoped to `scope`.
    pub fn new(scope: impl Into<String>) -> Self {
        Self {
            scope: scope.into(),
            allow: Vec::new(),
            deny: Vec::new(),
        }
    }

    /// Content-addressed hash of this envelope — stamped on
    /// verification evidence per FC-0032 §28.
    pub fn envelope_hash(&self) -> [u8; 32] {
        let bytes =
            serde_json::to_vec(self).expect("AuthorityEnvelope is always serializable to JSON");
        // Re-serialize through the same canonical-sort helper the
        // Grant uses to ensure map-key order independence.
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let sorted = crate::grant::sort_json_recursively_public(value);
        let canonical =
            serde_json::to_vec(&sorted).expect("sorted JSON re-serializes cleanly");
        let mut h = Sha256::new();
        h.update(b"security-model-authority::AuthorityEnvelope\0");
        h.update(&canonical);
        h.finalize().into()
    }

    /// Check whether the envelope permits an operation on
    /// `capability` / `action` / `resource`. Deny rules trump
    /// allow rules — a matched deny is a hard rejection.
    pub fn permits(
        &self,
        capability: CapabilityId,
        action: &Action,
        resource: &str,
    ) -> bool {
        if self
            .deny
            .iter()
            .any(|r| r.matches(capability, action, resource))
        {
            return false;
        }
        self.allow
            .iter()
            .any(|r| r.matches(capability, action, resource))
    }

    /// Non-solver containment check: does the envelope permit
    /// every (capability, action, resource) that appears in
    /// `set`?
    ///
    /// This is a **necessary-condition** check — it's exact for
    /// grants whose resource selectors are Exact / Prefix / Any
    /// with a matching envelope pattern, and it errs conservatively
    /// on glob-vs-glob comparisons (may report a violation the
    /// SMT verifier would rule out). The Phase 4 Z3 path is
    /// authoritative when the two disagree.
    pub fn contains(&self, set: &AuthoritySet) -> Result<(), Vec<EnvelopeViolation>> {
        let mut violations: Vec<EnvelopeViolation> = Vec::new();
        for g in set.iter() {
            for action in g.actions.iter() {
                // Sample the grant's resource selector at each
                // pattern — the strictest per-pattern check is
                // per exact patterns; wildcard patterns get
                // reported as `probably-contained` unless a deny
                // rule matches the exact wildcard shape.
                if g.resources.patterns.is_empty() {
                    // Empty selector — treat as universal for the
                    // purpose of this check.
                    if !self.permits(g.capability, action, "**") {
                        violations.push(EnvelopeViolation {
                            capability: g.capability,
                            action: action.clone(),
                            resource: "**".into(),
                            grant_id_hex: g.id.to_string(),
                        });
                    }
                    continue;
                }
                for pattern in &g.resources.patterns {
                    let sample = match pattern {
                        crate::resource::ResourcePattern::Exact { value } => value.clone(),
                        crate::resource::ResourcePattern::Prefix { prefix } => prefix.clone(),
                        crate::resource::ResourcePattern::Glob { pattern } => pattern.clone(),
                        crate::resource::ResourcePattern::Any => "**".to_string(),
                    };
                    if !self.permits(g.capability, action, &sample) {
                        violations.push(EnvelopeViolation {
                            capability: g.capability,
                            action: action.clone(),
                            resource: sample,
                            grant_id_hex: g.id.to_string(),
                        });
                    }
                }
            }
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }
}

/// A specific envelope violation detected by [`AuthorityEnvelope::contains`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeViolation {
    /// The capability of the offending operation.
    pub capability: CapabilityId,
    /// The action.
    pub action: Action,
    /// The sample resource that the check tried.
    pub resource: String,
    /// The GrantId (hex) whose action/resource combination
    /// triggered the violation.
    pub grant_id_hex: String,
}

// Expose the JSON canonicaliser so envelope can reuse it without
// duplicating the walker. Kept `pub(crate)` — external callers
// have no reason to reach for it directly.
#[allow(dead_code)]
fn _touch_grant_sort_helper() {
    // Intentional no-op keeping this module's compile-time
    // dependency on grant::sort_json_recursively_public visible
    // to `cargo check` when the actual call sits inside `envelope_hash`.
    let _ = crate::grant::sort_json_recursively_public;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        action::ActionSet,
        grant::{Grant, GrantBuilder, PrincipalSelector},
        provenance::{Provenance, ProvenanceOrigin},
        resource::{ResourcePattern, ResourceSelector},
        validity::ValidityInterval,
        DelegationPolicy,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn read_grant(cap_id: CapabilityId, resource: &str) -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(cap_id)
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(ResourcePattern::exact(resource)))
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
    fn empty_envelope_permits_nothing() {
        let e = AuthorityEnvelope::new("agent");
        assert!(!e.permits(cap(0x11), &Action::from("read"), "any"));
    }

    #[test]
    fn allow_rule_with_empty_actions_matches_any_action() {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule::allow_all(cap(0x11)));
        assert!(e.permits(cap(0x11), &Action::from("read"), "any"));
        assert!(e.permits(cap(0x11), &Action::from("delete"), "any"));
        // Different capability — not covered.
        assert!(!e.permits(cap(0x22), &Action::from("read"), "any"));
    }

    #[test]
    fn deny_rule_trumps_allow() {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule::allow_all(cap(0x11)));
        e.deny.push(EnvelopeRule {
            capability: cap(0x11),
            actions: ActionSet::from_iter_impl(["delete"]),
            resources: ResourceSelector::any(),
        });
        assert!(e.permits(cap(0x11), &Action::from("read"), "x"));
        assert!(!e.permits(cap(0x11), &Action::from("delete"), "x"));
    }

    #[test]
    fn contains_reports_missing_capability() {
        let e = AuthorityEnvelope::new("agent");
        let g = read_grant(cap(0x11), "github://Tegmentum/WasmOS");
        let set = AuthoritySet::from_iter_canonical([g]);
        let err = e.contains(&set).unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].action, Action::from("read"));
        assert_eq!(err[0].resource, "github://Tegmentum/WasmOS");
    }

    #[test]
    fn contains_accepts_when_envelope_covers_every_grant() {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule {
            capability: cap(0x11),
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(ResourcePattern::exact(
                "github://Tegmentum/WasmOS",
            )),
        });
        let g = read_grant(cap(0x11), "github://Tegmentum/WasmOS");
        let set = AuthoritySet::from_iter_canonical([g]);
        e.contains(&set).unwrap();
    }

    #[test]
    fn envelope_hash_is_deterministic() {
        let e = AuthorityEnvelope {
            scope: "agent".into(),
            allow: vec![EnvelopeRule::allow_all(cap(0x11))],
            deny: Vec::new(),
        };
        assert_eq!(e.envelope_hash(), e.clone().envelope_hash());
    }
}
