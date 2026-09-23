//! FC-0032 §5 counterexample explanation.
//!
//! `Counterexample` is machine-shaped — perfect for storage +
//! programmatic handling but not what you want to show a human.
//! This module renders a Counterexample into a
//! [`CounterexampleExplanation`] carrying both a structured
//! breakdown AND a human-readable multi-line diagnostic.
//!
//! Per FC-0032 §27: an LLM MAY turn the structured form into
//! natural language; it MUST NOT determine the underlying
//! explanation. The [`CounterexampleExplanation`] IS the
//! underlying explanation.

use serde::{Deserialize, Serialize};

use crate::property::{Counterexample, VerificationProperty};

/// A structured explanation of a solver counterexample.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterexampleExplanation {
    /// The property the solver rejected.
    pub property: VerificationProperty,
    /// One-word category — the counterexample kind, kebab-case.
    pub category: String,
    /// Concise summary suitable for a headline.
    pub summary: String,
    /// Ordered list of contributing facts. Each line reads on
    /// its own; a caller can render as bullets, table rows, or
    /// grep-friendly key=value.
    pub details: Vec<String>,
    /// A recommended follow-up action (renderable as a
    /// call-to-action in operator UIs). Optional — the reference
    /// solver only recommends for a subset of counterexamples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<String>,
}

impl CounterexampleExplanation {
    /// Render the explanation as a multi-line human-readable
    /// diagnostic. FC-0032 §9's example output is the target
    /// shape.
    pub fn to_human(&self) -> String {
        let mut out = String::new();
        out.push_str("Verification failure\n\n");
        out.push_str(&format!("Property : {:?}\n", self.property));
        out.push_str(&format!("Category : {}\n", self.category));
        out.push_str(&format!("Summary  : {}\n", self.summary));
        if !self.details.is_empty() {
            out.push_str("\nDetails:\n");
            for d in &self.details {
                out.push_str(&format!("  - {d}\n"));
            }
        }
        if let Some(rec) = &self.recommendation {
            out.push_str(&format!("\nRecommendation: {rec}\n"));
        }
        out
    }
}

/// Turn a machine [`Counterexample`] into a structured
/// explanation. The property is a caller input rather than a
/// field on Counterexample because the same counterexample
/// shape can appear under multiple properties (e.g.
/// `DenyInvariantReached` under V4 or under a composite policy
/// property).
pub fn explain(
    property: &VerificationProperty,
    counterexample: &Counterexample,
) -> CounterexampleExplanation {
    match counterexample {
        Counterexample::Envelope { violation } => CounterexampleExplanation {
            property: property.clone(),
            category: "envelope-violation".into(),
            summary: format!(
                "grant `{}` escapes the authority envelope on `{}`",
                violation.grant_id_hex, violation.resource,
            ),
            details: vec![
                format!("capability = {:?}", violation.capability),
                format!("action     = {}", violation.action),
                format!("resource   = {}", violation.resource),
                format!("grant-id   = {}", violation.grant_id_hex),
            ],
            recommendation: Some(
                "either narrow the offending grant's actions/resources, or extend the envelope's allow-list to cover the observed shape."
                    .into(),
            ),
        },
        Counterexample::WidensDelegation { grant_id, summary } => CounterexampleExplanation {
            property: property.clone(),
            category: "delegation-widens".into(),
            summary: format!("delegation adds grant `{grant_id}` the delegator does not hold"),
            details: vec![
                format!("grant-id = {grant_id}"),
                format!("shape    = {summary}"),
            ],
            recommendation: Some(
                "confirm the delegator's active authority contains the added grant before re-attempting the delegation."
                    .into(),
            ),
        },
        Counterexample::DenyInvariantReached { invariant, grant_id } => CounterexampleExplanation {
            property: property.clone(),
            category: "deny-invariant-reached".into(),
            summary: format!(
                "grant `{grant_id}` reaches deny invariant `{}`",
                invariant.label,
            ),
            details: {
                let mut d = vec![
                    format!("invariant  = {}", invariant.label),
                    format!("capability = {:?}", invariant.capability),
                    format!("grant-id   = {grant_id}"),
                ];
                if let Some(a) = &invariant.action {
                    d.push(format!("action     = {a}"));
                }
                if let Some(r) = &invariant.resource {
                    d.push(format!("resource   = {r}"));
                }
                d
            },
            recommendation: Some(
                "remove the offending grant or narrow its actions/resources so the invariant is not reachable."
                    .into(),
            ),
        },
        Counterexample::ApprovalContainmentBroken {
            direction,
            grant_id,
            summary,
        } => {
            use crate::property::ApprovalContainmentDirection;
            let (category, headline, recommendation) = match direction {
                ApprovalContainmentDirection::ExcessGrant => (
                    "approval-excess-grant",
                    format!(
                        "grant `{grant_id}` present in post-approval authority but not covered by pre-approval + approved-delta"
                    ),
                    "audit the approval flow: something added a grant that was not in the reviewer-signed delta. Either roll back the grant or reissue the approval with the grant included in `approved_delta.added`."
                        .to_string(),
                ),
                ApprovalContainmentDirection::MissingGrant => (
                    "approval-missing-grant",
                    format!(
                        "grant `{grant_id}` was in pre-approval authority, was not approved for removal, yet is absent from post-approval authority"
                    ),
                    "audit the approval flow: something dropped a grant without the reviewer's authorization. Either restore the grant or reissue the approval with the grant included in `approved_delta.removed`."
                        .to_string(),
                ),
            };
            CounterexampleExplanation {
                property: property.clone(),
                category: category.into(),
                summary: headline,
                details: vec![
                    format!("grant-id  = {grant_id}"),
                    format!("direction = {direction:?}"),
                    format!("shape     = {summary}"),
                ],
                recommendation: Some(recommendation),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_authority::{action::Action, EnvelopeViolation};
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    #[test]
    fn explain_envelope_carries_every_field() {
        let cx = Counterexample::Envelope {
            violation: EnvelopeViolation {
                capability: cap(0x11),
                action: Action::from("merge"),
                resource: "github://x/y".into(),
                grant_id_hex: "abcdef".into(),
            },
        };
        let e = explain(&VerificationProperty::AuthorityContainment, &cx);
        assert_eq!(e.category, "envelope-violation");
        assert!(e.summary.contains("abcdef"));
        assert!(e.details.iter().any(|d| d.contains("merge")));
        assert!(e.recommendation.is_some());
    }

    #[test]
    fn explain_widens_delegation_names_grant() {
        let cx = Counterexample::WidensDelegation {
            grant_id: "abc".into(),
            summary: "unexpected".into(),
        };
        let e = explain(&VerificationProperty::DelegationContainment, &cx);
        assert_eq!(e.category, "delegation-widens");
        assert!(e.summary.contains("abc"));
    }

    #[test]
    fn explain_deny_invariant_carries_labels() {
        let cx = Counterexample::DenyInvariantReached {
            invariant: crate::property::DenyInvariant {
                label: "no-network-raw".into(),
                capability: cap(0x11),
                action: Some("connect".into()),
                resource: None,
            },
            grant_id: "abc".into(),
        };
        let e = explain(&VerificationProperty::DenyInvariants, &cx);
        assert_eq!(e.category, "deny-invariant-reached");
        assert!(e.summary.contains("no-network-raw"));
        assert!(e.details.iter().any(|d| d.contains("connect")));
    }

    #[test]
    fn to_human_produces_multiline_diagnostic() {
        let cx = Counterexample::WidensDelegation {
            grant_id: "abc".into(),
            summary: "shape".into(),
        };
        let e = explain(&VerificationProperty::DelegationContainment, &cx);
        let s = e.to_human();
        assert!(s.contains("Verification failure"));
        assert!(s.contains("Category : delegation-widens"));
        assert!(s.contains("Recommendation:"));
    }
}
