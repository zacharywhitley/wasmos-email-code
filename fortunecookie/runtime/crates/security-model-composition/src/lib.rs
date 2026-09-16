//! FC-0032 Phase 10 — derived authority / capability composition.
//!
//! Individual capabilities can be safe while their composition
//! is unsafe (FC-0032 §12). A caller declares
//! [`CapabilityImplication`]s that name the input capabilities
//! whose joint possession implies a derived capability;
//! [`derive_authority`] extends a base [`AuthoritySet`] with
//! the derived grants.
//!
//! The derived grants land with a
//! [`security_model_authority::ProvenanceOrigin::External`]
//! step naming the implication that produced them, so audit
//! output distinguishes explicit vs derived authority (FC-0032
//! §13 last paragraph).
//!
//! # Scope
//!
//! The composition engine is deliberately declarative + narrow:
//! each implication names input capability ids + an output.
//! Reasoning is bounded — a single pass is enough for the
//! FC-0032 §13 examples (credentials + network → derived
//! service), and reaching for transitive closures is deferred
//! until a real workload demands it.
//!
//! # Non-goals
//!
//! - No modelling of arbitrary program behaviour. FC-0032
//!   §10-Phase-10 explicitly forbids whole-program reasoning
//!   here.
//! - No inference of implications from WIT alone — implications
//!   are authored, not discovered. The library ships a small
//!   set of security-sensitive standard implications
//!   ([`standard::credentials_plus_network`], etc.) that
//!   callers can layer on top of their own.

#![deny(missing_docs)]

use serde::{Deserialize, Serialize};

use security_model_authority::{
    action::ActionSet,
    grant::{Grant, GrantBuilder, PrincipalSelector},
    provenance::{Provenance, ProvenanceOrigin, ProvenanceStep},
    resource::ResourceSelector,
    validity::ValidityInterval,
    AuthoritySet, DelegationPolicy,
};
use security_model_core::CapabilityId;

pub mod standard;

pub use standard::{credentials_plus_network, filesystem_secret_plus_network};

/// One declaration that a joint set of input capabilities
/// implies a derived output capability.
///
/// Semantics: an [`AuthoritySet`] "satisfies" the inputs iff
/// every entry in `inputs` has at least one Grant in the set
/// whose capability matches. When satisfied, a Grant matching
/// `output` is *derived* — added to the set with a
/// distinct-provenance step naming this implication.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityImplication {
    /// Human-readable name; surfaces in the derived grant's
    /// provenance so audits can name the rule.
    pub label: String,
    /// Every input capability that must be present.
    pub inputs: Vec<CapabilityId>,
    /// The derived capability the composition produces.
    pub output: CapabilityId,
    /// Actions to grant on `output`.
    pub output_actions: Vec<String>,
    /// Resource selector for the derived grant.
    #[serde(default = "ResourceSelector::any")]
    pub output_resources: ResourceSelector,
}

impl CapabilityImplication {
    /// True iff every input capability in this rule has a
    /// grant present in `set`.
    pub fn satisfied_by(&self, set: &AuthoritySet) -> bool {
        self.inputs.iter().all(|input_cap| {
            set.iter().any(|g| g.capability == *input_cap)
        })
    }

    /// Materialise the derived grant. Uses a stable
    /// [`ProvenanceOrigin::External`] step so audit consumers
    /// see the derivation label.
    pub fn derive_grant(&self, at: i64) -> Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component {
                name: "derived".into(),
            })
            .capability(self.output)
            .actions(ActionSet::from_iter_impl(self.output_actions.iter().cloned()))
            .resources(self.output_resources.clone())
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance {
                steps: vec![ProvenanceStep {
                    origin: ProvenanceOrigin::External {
                        description: format!("derived: {}", self.label),
                    },
                    at,
                    label: Some(self.label.clone()),
                }],
            })
            .build()
            .expect("derive_grant produces a valid Grant")
    }
}

/// Result of a derivation pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivationResult {
    /// The AuthoritySet extended with the derived grants.
    pub extended: AuthoritySet,
    /// The implications that fired, in the order they were
    /// consulted.
    pub applied: Vec<String>,
}

/// Errors surfaced by [`derive_authority`]. Reserved for future
/// slices; today no failure paths fire.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DerivationError {
    /// Placeholder.
    #[error("derivation: {0}")]
    Other(String),
}

/// Run a single-pass derivation. For every implication in
/// `implications` whose inputs are satisfied by `base`, the
/// derived grant is added to the extended AuthoritySet. The
/// result names every rule that fired.
///
/// Single-pass: an implication whose inputs include an output
/// of another implication does NOT chain in the same call;
/// callers who want transitive closure invoke `derive_authority`
/// in a fixpoint loop. This limitation is deliberate — the
/// FC-0032 §13 examples are always one hop.
pub fn derive_authority(
    base: &AuthoritySet,
    implications: &[CapabilityImplication],
    at: i64,
) -> Result<DerivationResult, DerivationError> {
    let mut extended = base.clone();
    let mut applied: Vec<String> = Vec::new();
    for impl_ in implications {
        if impl_.satisfied_by(base) {
            extended.insert(impl_.derive_grant(at));
            applied.push(impl_.label.clone());
        }
    }
    Ok(DerivationResult { extended, applied })
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_authority::{
        provenance::Provenance, resource::ResourceSelector, ProvenanceOrigin,
    };
    use security_model_core::ENTITY_ID_LEN;

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn grant(seed: u8) -> Grant {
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

    fn impl_rule(inputs: &[u8], output: u8, label: &str) -> CapabilityImplication {
        CapabilityImplication {
            label: label.into(),
            inputs: inputs.iter().map(|s| cap(*s)).collect(),
            output: cap(output),
            output_actions: vec!["invoke".into()],
            output_resources: ResourceSelector::any(),
        }
    }

    #[test]
    fn satisfied_by_true_when_all_inputs_held() {
        let set = AuthoritySet::from_iter_canonical([grant(0x11), grant(0x22)]);
        let r = impl_rule(&[0x11, 0x22], 0x33, "creds+net");
        assert!(r.satisfied_by(&set));
    }

    #[test]
    fn satisfied_by_false_when_any_input_missing() {
        let set = AuthoritySet::from_iter_canonical([grant(0x11)]);
        let r = impl_rule(&[0x11, 0x22], 0x33, "creds+net");
        assert!(!r.satisfied_by(&set));
    }

    #[test]
    fn derive_grant_stamps_external_provenance() {
        let r = impl_rule(&[0x11, 0x22], 0x33, "creds+net");
        let g = r.derive_grant(1_800_000_000);
        // Provenance root's origin is External with the rule label.
        match &g.provenance.steps[0].origin {
            ProvenanceOrigin::External { description } => {
                assert!(description.contains("creds+net"));
            }
            other => panic!("expected External, got {other:?}"),
        }
    }

    #[test]
    fn derive_authority_extends_set_with_matched_implication() {
        let set = AuthoritySet::from_iter_canonical([grant(0x11), grant(0x22)]);
        let r = impl_rule(&[0x11, 0x22], 0x33, "creds+net");
        let out = derive_authority(&set, std::slice::from_ref(&r), 0).unwrap();
        assert_eq!(out.applied, vec!["creds+net".to_string()]);
        // Set grew by exactly one.
        assert_eq!(out.extended.len(), set.len() + 1);
    }

    #[test]
    fn derive_authority_skips_unsatisfied_implications() {
        let set = AuthoritySet::from_iter_canonical([grant(0x11)]);
        let r = impl_rule(&[0x11, 0x22], 0x33, "unmatched");
        let out = derive_authority(&set, std::slice::from_ref(&r), 0).unwrap();
        assert!(out.applied.is_empty());
        assert_eq!(out.extended.len(), set.len());
    }

    #[test]
    fn derive_authority_is_single_pass_no_chaining() {
        // A: has 0x11 + 0x22. Implication1: {0x11, 0x22} → 0x33.
        // Implication2: {0x33} → 0x44. Single pass produces
        // 0x33 but NOT 0x44 (the second rule sees only `base`,
        // not the extended set).
        let base = AuthoritySet::from_iter_canonical([grant(0x11), grant(0x22)]);
        let r1 = impl_rule(&[0x11, 0x22], 0x33, "step1");
        let r2 = impl_rule(&[0x33], 0x44, "step2");
        let out = derive_authority(&base, &[r1, r2], 0).unwrap();
        assert_eq!(out.applied, vec!["step1".to_string()]);
        // 0x33 is present, 0x44 is not.
        assert!(out.extended.iter().any(|g| g.capability == cap(0x33)));
        assert!(!out.extended.iter().any(|g| g.capability == cap(0x44)));
    }
}
