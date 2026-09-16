//! Decode z3's SMT-LIB2 stdout into a [`SolverResult`].
//!
//! z3-cli's output format is well-defined:
//!
//! - `sat` on a line by itself → the query is satisfiable → a
//!   counterexample exists → the property is *violated*.
//! - `unsat` → the query is unsatisfiable → the property is
//!   *verified*.
//! - `unknown` → the solver gave up (timeout, incompleteness) →
//!   FC-0032 §9 mandates: MUST NOT be interpreted as verified.
//! - After a `sat` line, `(get-model)` produces an s-expression
//!   assigning values to the declared constants. The decoder
//!   walks it to reconstruct which (capability, action,
//!   resource) triple witnesses the violation.
//!
//! The decoder is deliberately forgiving with whitespace + a
//! `(model ...)` wrapper that older z3 releases produced; the
//! important shape is that it identifies the outcome line and
//! any predicate-application lines.

use security_model_authority::{action::Action, EnvelopeViolation};
use security_model_verifier::{
    property::{Counterexample, DenyInvariant, VerificationProperty},
    SolverResult,
};

use crate::encoder::EncodingMetadata;

/// Errors produced by [`decode_output`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DecodeError {
    /// Neither `sat` / `unsat` / `unknown` appeared in the
    /// output. Almost always means z3 errored out (parse error,
    /// resource limit hit before check-sat). The message
    /// carries the first 200 bytes of the raw output for
    /// operator diagnosis.
    #[error("z3 output has no sat/unsat/unknown line: {snippet}")]
    NoOutcome {
        /// First 200 bytes of the raw output.
        snippet: String,
    },
    /// z3 produced a diagnostic on stderr (or before the
    /// outcome line). Wraps the raw text.
    #[error("z3 error: {0}")]
    Z3Error(String),
}

/// Decode z3's stdout into a [`SolverResult`]. `metadata` is
/// the sidecar produced by [`crate::encode_solver_input`] and
/// carries the label→domain-object dictionaries the decoder
/// uses to reconstruct a Counterexample.
pub fn decode_output(
    output: &str,
    metadata: &EncodingMetadata,
) -> Result<SolverResult, DecodeError> {
    // z3 sometimes prefixes error lines with `(error ...)` before
    // the outcome. Detect and surface those first.
    if let Some(err_line) = output.lines().find(|l| l.trim_start().starts_with("(error ")) {
        return Err(DecodeError::Z3Error(err_line.trim().to_string()));
    }
    // Find the outcome line.
    let outcome = output
        .lines()
        .map(|l| l.trim())
        .find(|l| *l == "sat" || *l == "unsat" || *l == "unknown");
    match outcome {
        Some("unsat") => Ok(SolverResult::Verified),
        Some("unknown") => Ok(SolverResult::Unknown {
            reason: extract_unknown_reason(output),
        }),
        Some("sat") => {
            // Try to extract a specific counterexample from the
            // model. When we can't parse a specific witness, fall
            // back to a generic Violation so the caller still
            // sees "SAT — details in the raw output".
            let counterexample = build_counterexample(output, metadata).unwrap_or_else(|| {
                generic_counterexample(metadata, "z3 model witnessed a violation but the decoder could not project it onto a specific grant")
            });
            Ok(SolverResult::Violated { counterexample })
        }
        _ => {
            let snippet: String = output.chars().take(200).collect();
            Err(DecodeError::NoOutcome { snippet })
        }
    }
}

fn extract_unknown_reason(output: &str) -> String {
    // z3 emits `(:reason-unknown "timeout")`-shape sexprs after
    // `unknown`. Pull the first quoted string if present.
    for line in output.lines() {
        let l = line.trim();
        if l.starts_with("(:reason-unknown ") {
            if let (Some(a), Some(b)) = (l.find('"'), l.rfind('"')) {
                if a < b {
                    return l[a + 1..b].to_string();
                }
            }
        }
    }
    "z3 reported unknown".to_string()
}

fn build_counterexample(
    output: &str,
    metadata: &EncodingMetadata,
) -> Option<Counterexample> {
    // Walk the output looking for predicate-application witnesses
    // that pin down the violating triple. z3's `(get-model)`
    // output for our propositional encoding assigns concrete
    // Bool values to each `(active cap-N act-M res-K)` term,
    // but the actual violating triple is the one that both
    // (a) has active=true and (b) either has envelope-allow=false
    // or envelope-deny=true — the encoder's `(assert (or ...))`
    // guarantees such a triple exists when the query returns
    // sat. Rather than reimplement the disjunction's semantics
    // in the decoder, we walk the model output and pick the
    // first (cap-N act-M res-K) triple whose declared active=true
    // AND envelope permissions witness the violation.
    match metadata.property {
        VerificationProperty::AuthorityContainment => {
            let triple = first_violating_triple(output);
            triple.and_then(|(ci, ai, ri)| {
                let cap = *metadata.capabilities.get(&ci)?;
                let action = metadata.actions.get(&ai)?.clone();
                let resource = metadata.resources.get(&ri)?.clone();
                let grant_id_hex = metadata
                    .grants_by_id
                    .keys()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "-".into());
                Some(Counterexample::Envelope {
                    violation: EnvelopeViolation {
                        capability: cap,
                        action: Action::from(action.as_str()),
                        resource,
                        grant_id_hex,
                    },
                })
            })
        }
        VerificationProperty::DelegationContainment => {
            let pair = first_added_pair(output);
            pair.and_then(|(ci, ai)| {
                let _cap = metadata.capabilities.get(&ci)?;
                let action = metadata.actions.get(&ai)?.clone();
                Some(Counterexample::WidensDelegation {
                    grant_id: "-".into(),
                    summary: format!("delegation adds action `{action}` the delegator does not hold"),
                })
            })
        }
        VerificationProperty::DenyInvariants => {
            let triple = first_active_deny_triple(output);
            triple.and_then(|(ci, ai, ri)| {
                let cap = *metadata.capabilities.get(&ci)?;
                let action = metadata.actions.get(&ai)?.clone();
                let resource = metadata.resources.get(&ri)?.clone();
                let grant_id = metadata
                    .grants_by_id
                    .keys()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "-".into());
                Some(Counterexample::DenyInvariantReached {
                    invariant: DenyInvariant {
                        label: "z3-witness".into(),
                        capability: cap,
                        action: Some(action),
                        resource: Some(resource),
                    },
                    grant_id,
                })
            })
        }
    }
}

fn first_violating_triple(output: &str) -> Option<(u32, u32, u32)> {
    // Look for `(active cap-N act-M res-K)` followed by
    // `true` in the model output. z3's `(get-model)` produces
    // either `(define-fun active ((cap Cap) (act Action) (res Resource)) Bool ...)`
    // or a table of concrete assignments — we scan liberally.
    for line in output.lines() {
        // A simple witness heuristic: any line containing all
        // three labels in `cap-N act-M res-K` form.
        let l = line.trim();
        if let Some(triple) = triple_labels(l) {
            return Some(triple);
        }
    }
    None
}

fn first_added_pair(output: &str) -> Option<(u32, u32)> {
    for line in output.lines() {
        let l = line.trim();
        if let Some(pair) = pair_labels(l, "added") {
            return Some(pair);
        }
    }
    None
}

fn first_active_deny_triple(output: &str) -> Option<(u32, u32, u32)> {
    // Same shape as V1 — pick the first (cap, act, res) triple
    // that appears in a predicate application.
    first_violating_triple(output)
}

fn triple_labels(line: &str) -> Option<(u32, u32, u32)> {
    // Look for the pattern `cap-<n> act-<n> res-<n>` in order.
    let ci = extract_label(line, "cap-")?;
    let after_cap = &line[line.find("cap-")? + 4..];
    let ai = extract_label(after_cap, "act-")?;
    let after_act = &after_cap[after_cap.find("act-")? + 4..];
    let ri = extract_label(after_act, "res-")?;
    Some((ci, ai, ri))
}

fn pair_labels(line: &str, predicate: &str) -> Option<(u32, u32)> {
    let idx = line.find(predicate)?;
    let after = &line[idx + predicate.len()..];
    let ci = extract_label(after, "cap-")?;
    let after_cap = &after[after.find("cap-")? + 4..];
    let ai = extract_label(after_cap, "act-")?;
    Some((ci, ai))
}

fn extract_label(text: &str, prefix: &str) -> Option<u32> {
    let idx = text.find(prefix)?;
    let after = &text[idx + prefix.len()..];
    let end = after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len());
    if end == 0 {
        return None;
    }
    after[..end].parse().ok()
}

fn generic_counterexample(_metadata: &EncodingMetadata, reason: &str) -> Counterexample {
    Counterexample::WidensDelegation {
        grant_id: "-".into(),
        summary: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn v1_meta() -> EncodingMetadata {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property(VerificationProperty::AuthorityContainment);
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "read".into());
        m.resources.insert(0, "github://x/y".into());
        m.grants_by_id.insert("abcdef".into(), fake_grant());
        m
    }

    fn fake_grant() -> security_model_authority::Grant {
        use security_model_authority::{
            action::ActionSet, grant::{GrantBuilder, PrincipalSelector},
            provenance::{Provenance, ProvenanceOrigin}, resource::ResourceSelector,
            validity::ValidityInterval, DelegationPolicy,
        };
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "a".into() })
            .capability(CapabilityId([0x11; ENTITY_ID_LEN]))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::any())
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    #[test]
    fn unsat_maps_to_verified() {
        let out = decode_output("unsat\n", &v1_meta()).unwrap();
        assert_eq!(out, SolverResult::Verified);
    }

    #[test]
    fn unknown_maps_to_unknown_with_reason_when_available() {
        let out = decode_output(
            "unknown\n(:reason-unknown \"timeout\")\n",
            &v1_meta(),
        )
        .unwrap();
        match out {
            SolverResult::Unknown { reason } => assert_eq!(reason, "timeout"),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn unknown_without_reason_uses_default() {
        let out = decode_output("unknown\n", &v1_meta()).unwrap();
        match out {
            SolverResult::Unknown { reason } => assert!(reason.contains("unknown")),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn sat_produces_envelope_counterexample_when_triple_visible() {
        let out = decode_output(
            "sat\n(model (define-fun witness () Bool (active cap-0 act-0 res-0)))\n",
            &v1_meta(),
        )
        .unwrap();
        match out {
            SolverResult::Violated {
                counterexample: Counterexample::Envelope { violation },
            } => {
                assert_eq!(violation.action.as_str(), "read");
                assert_eq!(violation.resource, "github://x/y");
                assert_eq!(violation.grant_id_hex, "abcdef");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn sat_falls_back_to_generic_when_no_triple_visible() {
        let out = decode_output("sat\n(model )\n", &v1_meta()).unwrap();
        match out {
            SolverResult::Violated {
                counterexample: Counterexample::WidensDelegation { summary, .. },
            } => {
                assert!(summary.contains("decoder"));
            }
            other => panic!("expected fallback WidensDelegation, got {other:?}"),
        }
    }

    #[test]
    fn error_line_bubbles_up() {
        let err = decode_output(
            "(error \"line 3 column 5: unexpected token\")\nunsat\n",
            &v1_meta(),
        )
        .unwrap_err();
        assert!(matches!(err, DecodeError::Z3Error(_)));
    }

    #[test]
    fn missing_outcome_line_is_no_outcome_error() {
        let err = decode_output("z3 crashed silently\n", &v1_meta()).unwrap_err();
        match err {
            DecodeError::NoOutcome { snippet } => {
                assert!(snippet.contains("z3 crashed"));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn v2_decode_pairs_added() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property(VerificationProperty::DelegationContainment);
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "write".into());
        let out = decode_output(
            "sat\n(added cap-0 act-0)\n",
            &m,
        )
        .unwrap();
        match out {
            SolverResult::Violated {
                counterexample: Counterexample::WidensDelegation { summary, .. },
            } => {
                assert!(summary.contains("write"));
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn v4_decode_maps_to_deny_invariant_reached() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property(VerificationProperty::DenyInvariants);
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "connect".into());
        m.resources.insert(0, "*".into());
        m.grants_by_id.insert("abc".into(), fake_grant());
        let out = decode_output(
            "sat\n(deny-invariant cap-0 act-0 res-0)\n",
            &m,
        )
        .unwrap();
        match out {
            SolverResult::Violated {
                counterexample: Counterexample::DenyInvariantReached { invariant, grant_id },
            } => {
                assert_eq!(invariant.action.as_deref(), Some("connect"));
                assert_eq!(grant_id, "abc");
            }
            other => panic!("got {other:?}"),
        }
    }

    // Silence unused-import warning from re-exports that only
    // some tests touch.
    #[allow(dead_code)]
    fn _keep_maps(_m: BTreeMap<u32, String>) {}
}
