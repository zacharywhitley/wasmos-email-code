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

use crate::encoder::{EncodingMetadata, EncodingMode};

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
    // Find the outcome line first — z3 emits an
    // `(error "model is not available")` diagnostic when
    // `(get-model)` is called after `unsat`, which is a benign
    // shape we must NOT treat as fatal. Only errors that appear
    // BEFORE any outcome line are real parse / resource errors.
    let outcome_position = output
        .lines()
        .enumerate()
        .find(|(_, l)| {
            let t = l.trim();
            t == "sat" || t == "unsat" || t == "unknown"
        })
        .map(|(i, _)| i);
    // Real error: an `(error ...)` line that appears before the
    // outcome (or before any outcome exists at all).
    for (i, line) in output.lines().enumerate() {
        if line.trim_start().starts_with("(error ") {
            match outcome_position {
                Some(pos) if i > pos => continue, // post-outcome diag
                _ => return Err(DecodeError::Z3Error(line.trim().to_string())),
            }
        }
    }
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
    // The encoder emits its predicates as `define-fun`s over
    // closed-world truth tables (see encoder.rs); z3's model
    // output therefore doesn't carry a per-triple assignment
    // that would name a specific witness. Instead we project
    // the witness directly from the metadata's truth-tables:
    // any (c, a, r) satisfying the property's violation
    // predicate is a valid witness, and the encoder guaranteed
    // one exists when z3 returned sat.
    //
    // Phase 4d exception: in `StringTheory` mode the resource
    // is a symbolic `String` and z3 produces the concrete
    // witness through `(get-value (r))`. The decoder parses
    // that output and pins the witness onto the counterexample.
    match metadata.property {
        VerificationProperty::AuthorityContainment => {
            if metadata.mode == EncodingMode::StringTheory {
                return build_string_theory_v1_counterexample(output, metadata);
            }
            // Find any active triple that's either NOT in allow
            // or IS in deny — that's the violation.
            let (ci, ai, ri) = metadata
                .active_triples
                .iter()
                .copied()
                .find(|t| {
                    !metadata.allow_triples.contains(t) || metadata.deny_triples.contains(t)
                })?;
            let cap = *metadata.capabilities.get(&ci)?;
            let action = metadata.actions.get(&ai)?.clone();
            let resource = metadata.resources.get(&ri)?.clone();
            let grant_id_hex = grant_matching(metadata, cap);
            Some(Counterexample::Envelope {
                violation: EnvelopeViolation {
                    capability: cap,
                    action: Action::from(action.as_str()),
                    resource,
                    grant_id_hex,
                },
            })
        }
        VerificationProperty::DelegationContainment => {
            // Find any added pair not present in held — the widening.
            let (ci, ai) = metadata
                .added_pairs
                .iter()
                .copied()
                .find(|p| !metadata.held_pairs.contains(p))?;
            let _cap = metadata.capabilities.get(&ci)?;
            let action = metadata.actions.get(&ai)?.clone();
            Some(Counterexample::WidensDelegation {
                grant_id: "-".into(),
                summary: format!(
                    "delegation adds action `{action}` the delegator does not hold"
                ),
            })
        }
        VerificationProperty::ApprovalContainment => {
            // The reference solver decides V3 exactly; the
            // composite never escalates to z3 for it, so no
            // decoder path exists. Return None — a caller that
            // somehow got here with a V3 problem should treat
            // that as an encoder/config bug (see
            // `EncodeError::ApprovalContainmentNotEncoded`).
            None
        }
        VerificationProperty::DenyInvariants => {
            if metadata.mode == EncodingMode::StringTheory {
                return build_string_theory_v4_counterexample(output, metadata);
            }
            // Find any (c, a, r) that is both active AND named
            // by some deny-invariant.
            let (ci, ai, ri) = metadata
                .active_triples
                .iter()
                .copied()
                .find(|t| metadata.invariant_triples.contains(t))?;
            let cap = *metadata.capabilities.get(&ci)?;
            let action = metadata.actions.get(&ai)?.clone();
            let resource = metadata.resources.get(&ri)?.clone();
            let grant_id = grant_matching(metadata, cap);
            Some(Counterexample::DenyInvariantReached {
                invariant: DenyInvariant {
                    label: "z3-witness".into(),
                    capability: cap,
                    action: Some(action),
                    resource: Some(resource),
                },
                grant_id,
            })
        }
    }
}

/// Phase 4d V4: extract the concrete `r` witness from z3's
/// `(get-value (r))` output and stamp it as the DenyInvariant
/// counterexample's resource. Symmetric to
/// [`build_string_theory_v1_counterexample`] — the encoder
/// declared a single symbolic `r`, z3 picked a concrete value,
/// and the decoder pins that value onto the resulting
/// [`Counterexample::DenyInvariantReached`].
fn build_string_theory_v4_counterexample(
    output: &str,
    metadata: &EncodingMetadata,
) -> Option<Counterexample> {
    let resource = extract_r_value(output).unwrap_or_else(|| "<unparsed>".into());
    let (_ci, cap) = metadata.capabilities.iter().next()?;
    let (_ai, action) = metadata.actions.iter().next()?;
    let grant_id = grant_matching(metadata, *cap);
    Some(Counterexample::DenyInvariantReached {
        invariant: DenyInvariant {
            label: "z3-witness".into(),
            capability: *cap,
            action: Some(action.clone()),
            resource: Some(resource),
        },
        grant_id,
    })
}

/// Phase 4d: extract the concrete `r` witness from z3's
/// `(get-value (r))` output and stamp it as the Counterexample's
/// resource. When the parse fails (unexpected model shape),
/// falls back to the first known grant's capability with an
/// unknown resource string.
fn build_string_theory_v1_counterexample(
    output: &str,
    metadata: &EncodingMetadata,
) -> Option<Counterexample> {
    let resource = extract_r_value(output).unwrap_or_else(|| "<unparsed>".into());
    // We don't know which specific (cap, action) pair z3 chose;
    // pick the first cap in the metadata as the "witness"
    // capability. Auditors can widen this later by asking z3
    // for get-value on additional variables — future work.
    let (_ci, cap) = metadata.capabilities.iter().next()?;
    let (_ai, action) = metadata.actions.iter().next()?;
    let grant_id_hex = grant_matching(metadata, *cap);
    Some(Counterexample::Envelope {
        violation: EnvelopeViolation {
            capability: *cap,
            action: Action::from(action.as_str()),
            resource,
            grant_id_hex,
        },
    })
}

/// Parse z3's `(get-value (r))` output. Typical shape is
/// `((r "some-resource-id"))`; older releases may split across
/// lines. Returns the string value inside the quotes, or `None`
/// when the shape doesn't match.
fn extract_r_value(output: &str) -> Option<String> {
    // Look for an `((r ...))`-shaped line or expression.
    // Collapse whitespace and grep for the pattern.
    let flat = output.replace('\n', " ");
    let needle = "((r ";
    let start = flat.find(needle)?;
    let after = &flat[start + needle.len()..];
    // The value starts with `"` and ends at the matching `"`.
    // SMT-LIB2 escapes `"` as `""` inside strings; account for
    // that when scanning.
    let bytes = after.as_bytes();
    if bytes.first().copied() != Some(b'"') {
        return None;
    }
    let mut i = 1;
    let mut out = String::new();
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'"' {
            if bytes.get(i + 1).copied() == Some(b'"') {
                out.push('"');
                i += 2;
                continue;
            }
            return Some(out);
        }
        out.push(c as char);
        i += 1;
    }
    None
}

fn grant_matching(metadata: &EncodingMetadata, capability: security_model_core::CapabilityId) -> String {
    // Prefer a grant whose capability matches; fall back to the
    // first known grant, then "-".
    for (id, grant) in &metadata.grants_by_id {
        if grant.capability == capability {
            return id.clone();
        }
    }
    metadata
        .grants_by_id
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| "-".into())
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
        // The V1 violation case: active but not allowed. That's
        // the exact truth-table shape the SAT decoder projects.
        m.active_triples.insert((0, 0, 0));
        // allow_triples deliberately empty → not-allowed → violation.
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
    fn sat_produces_envelope_counterexample_from_metadata() {
        // Real z3 output shape for a closed-world sat model.
        // Decoder derives the witness from metadata, not the
        // raw model text — so any sat output works.
        let out = decode_output("sat\n(model ...)\n", &v1_meta()).unwrap();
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
    fn sat_falls_back_to_generic_when_metadata_has_no_witness() {
        // active_triples empty + allow_triples empty means no
        // (c,a,r) triple qualifies as a violation — the encoder
        // wouldn't have asked z3 in that shape, but if the
        // caller hands the decoder such metadata, we fall through
        // to the generic reason.
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property(VerificationProperty::AuthorityContainment);
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "read".into());
        m.resources.insert(0, "github://x/y".into());
        let out = decode_output("sat\n", &m).unwrap();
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
    fn error_line_before_outcome_bubbles_up() {
        let err = decode_output(
            "(error \"line 3 column 5: unexpected token\")\nunsat\n",
            &v1_meta(),
        )
        .unwrap_err();
        assert!(matches!(err, DecodeError::Z3Error(_)));
    }

    #[test]
    fn error_line_after_unsat_is_benign() {
        // z3 emits (error "model is not available") after unsat
        // when the encoder unconditionally calls (get-model).
        // The decoder must NOT surface that as a fatal error.
        let out = decode_output(
            "unsat\n(error \"line 16 column 10: model is not available\")\n",
            &v1_meta(),
        )
        .unwrap();
        assert_eq!(out, SolverResult::Verified);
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
    fn v2_decode_projects_added_minus_held_from_metadata() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property(VerificationProperty::DelegationContainment);
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "write".into());
        m.added_pairs.insert((0, 0));
        // held_pairs empty → the added pair is a widening.
        let out = decode_output("sat\n", &m).unwrap();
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
        m.active_triples.insert((0, 0, 0));
        m.invariant_triples.insert((0, 0, 0));
        let out = decode_output("sat\n", &m).unwrap();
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

    // ─── Phase 4d — string-theory decoding ─────────────────────

    #[test]
    fn extract_r_value_reads_single_line_get_value() {
        let out = "sat\n((r \"github://x/y\"))\n";
        assert_eq!(
            extract_r_value(out),
            Some("github://x/y".to_string())
        );
    }

    #[test]
    fn extract_r_value_handles_escaped_double_quote_inside_string() {
        // SMT-LIB2 escapes `"` as `""`. The decoder must unescape.
        let out = "sat\n((r \"a\"\"b\"))\n";
        assert_eq!(extract_r_value(out), Some("a\"b".into()));
    }

    #[test]
    fn extract_r_value_returns_none_on_missing_get_value() {
        assert!(extract_r_value("sat\n").is_none());
    }

    #[test]
    fn string_theory_v1_sat_produces_envelope_witness_with_z3_value() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property_and_mode(
            VerificationProperty::AuthorityContainment,
            EncodingMode::StringTheory,
        );
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "read".into());
        m.grants_by_id.insert("abc".into(), fake_grant());
        // Feed in a realistic z3 sat + get-value trace. The decoder
        // must lift the concrete witness onto the counterexample.
        let out = "sat\n((r \"github://x/z\"))\n";
        let decoded = decode_output(out, &m).unwrap();
        match decoded {
            SolverResult::Violated {
                counterexample: Counterexample::Envelope { violation },
            } => {
                assert_eq!(violation.resource, "github://x/z");
                assert_eq!(violation.grant_id_hex, "abc");
                assert_eq!(violation.action.as_str(), "read");
            }
            other => panic!("expected Envelope violation, got {other:?}"),
        }
    }

    #[test]
    fn string_theory_v1_unsat_still_maps_to_verified() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property_and_mode(
            VerificationProperty::AuthorityContainment,
            EncodingMode::StringTheory,
        );
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "read".into());
        let decoded = decode_output("unsat\n", &m).unwrap();
        assert_eq!(decoded, SolverResult::Verified);
    }

    // ─── Phase 4d V4 (DenyInvariants) string-theory decoding ────

    #[test]
    fn string_theory_v4_sat_produces_deny_invariant_witness_with_z3_value() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property_and_mode(
            VerificationProperty::DenyInvariants,
            EncodingMode::StringTheory,
        );
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "connect".into());
        m.grants_by_id.insert("abc".into(), fake_grant());

        // z3 picked "outbound://danger" as the witness `r`.
        let out = "sat\n((r \"outbound://danger\"))\n";
        let decoded = decode_output(out, &m).unwrap();
        match decoded {
            SolverResult::Violated {
                counterexample: Counterexample::DenyInvariantReached { invariant, grant_id },
            } => {
                assert_eq!(invariant.resource.as_deref(), Some("outbound://danger"));
                assert_eq!(invariant.action.as_deref(), Some("connect"));
                assert_eq!(grant_id, "abc");
            }
            other => panic!("expected DenyInvariantReached, got {other:?}"),
        }
    }

    #[test]
    fn string_theory_v4_sat_without_r_value_falls_back_to_unparsed_resource() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property_and_mode(
            VerificationProperty::DenyInvariants,
            EncodingMode::StringTheory,
        );
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "connect".into());
        m.grants_by_id.insert("abc".into(), fake_grant());
        // sat but no get-value line — the decoder should still
        // produce a DenyInvariantReached (with the unparsed
        // marker) rather than falling all the way through to the
        // generic-WidensDelegation catch-all.
        let decoded = decode_output("sat\n", &m).unwrap();
        match decoded {
            SolverResult::Violated {
                counterexample: Counterexample::DenyInvariantReached { invariant, .. },
            } => {
                assert_eq!(invariant.resource.as_deref(), Some("<unparsed>"));
            }
            other => panic!("expected DenyInvariantReached, got {other:?}"),
        }
    }

    #[test]
    fn string_theory_v4_unsat_still_maps_to_verified() {
        use security_model_core::{CapabilityId, ENTITY_ID_LEN};
        let mut m = EncodingMetadata::for_property_and_mode(
            VerificationProperty::DenyInvariants,
            EncodingMode::StringTheory,
        );
        m.capabilities.insert(0, CapabilityId([0x11; ENTITY_ID_LEN]));
        m.actions.insert(0, "connect".into());
        let decoded = decode_output("unsat\n", &m).unwrap();
        assert_eq!(decoded, SolverResult::Verified);
    }
}
