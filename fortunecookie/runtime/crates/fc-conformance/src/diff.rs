//! Comparison + human-readable diff engine.
//!
//! Given the [`crate::ExpectedOutcome`] parsed from a fixture and the
//! [`crate::ConformanceOutcome`] the runtime returned, [`compare`]
//! walks both sides field-by-field and appends one diff line per
//! divergence to a `Vec<String>`. An empty vector means the fixture
//! passed.
//!
//! The formatting deliberately favours *field paths* over prose:
//! every diff line starts with a dotted path (e.g.
//! `verification.decision`, `grants[0].operations`) so a caller can
//! grep the report for the field that broke.

use crate::expected::{
    ExpectedAttribute, ExpectedConstraint, ExpectedDelegation, ExpectedExplanation, ExpectedGrant,
    ExpectedOutcome, ExpectedSignature,
};
use crate::observed::{
    AttributeObservation, AttributeValueObservation, ConformanceOutcome, ConstraintObservation,
    ConstraintValueObservation, DelegationObservation, ExplanationObservation, GrantObservation,
    OutcomeKind, SignatureObservation,
};

/// Compare `observed` against `expected` and return one diff line per
/// divergence. An empty vector means the fixture passed.
pub(crate) fn compare(expected: &ExpectedOutcome, observed: &ConformanceOutcome) -> Vec<String> {
    let mut diffs = Vec::new();
    diff_outcome(expected, observed, &mut diffs);
    diff_signatures(expected, observed, &mut diffs);
    diff_grants(&expected.grants, &observed.grants, &mut diffs);
    diff_produced_attributes(
        &expected.produced_attributes,
        &observed.produced_attributes,
        &mut diffs,
    );
    diff_explanations(&expected.explanations, &observed.explanations, &mut diffs);
    diff_delegations(&expected.delegations, &observed.delegations, &mut diffs);
    diffs
}

// ---------------------------------------------------------------------------
// Outcome branch
// ---------------------------------------------------------------------------

fn diff_outcome(
    expected: &ExpectedOutcome,
    observed: &ConformanceOutcome,
    diffs: &mut Vec<String>,
) {
    match (&expected.verification, &expected.error, &observed.outcome) {
        (
            Some(exp),
            None,
            OutcomeKind::Verification {
                decision,
                trusted_signature_count,
                verified_signature_count,
            },
        ) => {
            diff_str("verification.decision", &exp.decision, decision, diffs);
            diff_usize(
                "verification.trusted_signature_count",
                exp.trusted_signature_count,
                *trusted_signature_count,
                diffs,
            );
            diff_usize(
                "verification.verified_signature_count",
                exp.verified_signature_count,
                *verified_signature_count,
                diffs,
            );
        }
        (None, Some(exp), OutcomeKind::Error { kind, reason }) => {
            diff_str("error.kind", &exp.kind, kind, diffs);
            // Reason is compared as substring — runtimes may add
            // implementation-specific tail detail.
            if !reason.contains(&exp.reason) {
                diffs.push(format!(
                    "error.reason: expected substring {:?}, observed {:?}",
                    exp.reason, reason
                ));
            }
        }
        (Some(_), None, OutcomeKind::Error { kind, reason }) => {
            diffs.push(format!(
                "outcome: expected [verification] block, observed error kind={kind:?} reason={reason:?}"
            ));
        }
        (None, Some(_), OutcomeKind::Verification { decision, .. }) => {
            diffs.push(format!(
                "outcome: expected [error] block, observed verification decision={decision:?}"
            ));
        }
        // Both branches present or absent — the loader catches this
        // ambiguity and returns a `ConformanceError` before we ever
        // reach `compare`, so these arms are structurally unreachable
        // on well-loaded fixtures.
        (Some(_), Some(_), _) => {
            diffs.push(
                "outcome: expected TOML declared both [verification] and [error] (loader bug)"
                    .into(),
            );
        }
        (None, None, _) => {
            diffs.push(
                "outcome: expected TOML declared neither [verification] nor [error] (loader bug)"
                    .into(),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

fn diff_signatures(
    expected: &ExpectedOutcome,
    observed: &ConformanceOutcome,
    diffs: &mut Vec<String>,
) {
    let expected_sigs: &[ExpectedSignature] = match &expected.verification {
        Some(v) => &v.signatures,
        // Error-branch fixtures don't carry a signature table — we
        // still tolerate the runtime observing some signatures before
        // rejecting, but we don't diff them.
        None => return,
    };
    if expected_sigs.len() != observed.signatures.len() {
        diffs.push(format!(
            "verification.signatures.len: expected {}, observed {}",
            expected_sigs.len(),
            observed.signatures.len()
        ));
    }
    for (i, (exp, obs)) in expected_sigs
        .iter()
        .zip(observed.signatures.iter())
        .enumerate()
    {
        diff_signature(i, exp, obs, diffs);
    }
}

fn diff_signature(
    idx: usize,
    expected: &ExpectedSignature,
    observed: &SignatureObservation,
    diffs: &mut Vec<String>,
) {
    let base = format!("verification.signatures[{idx}]");
    diff_str(
        &format!("{base}.algorithm"),
        &expected.algorithm,
        &observed.algorithm,
        diffs,
    );
    diff_str(
        &format!("{base}.principal_type"),
        &expected.principal_type,
        &observed.principal_type,
        diffs,
    );
    diff_str(
        &format!("{base}.principal_value"),
        &expected.principal_value,
        &observed.principal_value,
        diffs,
    );
    diff_bool(
        &format!("{base}.verified"),
        expected.verified,
        observed.verified,
        diffs,
    );
    diff_bool(
        &format!("{base}.trusted"),
        expected.trusted,
        observed.trusted,
        diffs,
    );
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

fn diff_grants(expected: &[ExpectedGrant], observed: &[GrantObservation], diffs: &mut Vec<String>) {
    if expected.len() != observed.len() {
        diffs.push(format!(
            "grants.len: expected {}, observed {}",
            expected.len(),
            observed.len()
        ));
    }
    for (i, (exp, obs)) in expected.iter().zip(observed.iter()).enumerate() {
        let base = format!("grants[{i}]");
        diff_str(
            &format!("{base}.interface"),
            &exp.interface,
            &obs.interface,
            diffs,
        );
        diff_vec_str(
            &format!("{base}.operations"),
            &exp.operations,
            &obs.operations,
            diffs,
        );
        diff_opt_str(
            &format!("{base}.resource"),
            exp.resource.as_deref(),
            obs.resource.as_deref(),
            diffs,
        );
        diff_constraints(
            &format!("{base}.constraints"),
            &exp.constraints,
            &obs.constraints,
            diffs,
        );
    }
}

fn diff_constraints(
    base: &str,
    expected: &[ExpectedConstraint],
    observed: &[ConstraintObservation],
    diffs: &mut Vec<String>,
) {
    if expected.len() != observed.len() {
        diffs.push(format!(
            "{base}.len: expected {}, observed {}",
            expected.len(),
            observed.len()
        ));
    }
    for (i, (exp, obs)) in expected.iter().zip(observed.iter()).enumerate() {
        let key_base = format!("{base}[{i}]");
        diff_str(&format!("{key_base}.key"), &exp.key, &obs.key, diffs);
        diff_str(
            &format!("{key_base}.kind"),
            &exp.kind,
            obs.kind_str(),
            diffs,
        );
        diff_constraint_value(
            &format!("{key_base}.value"),
            &exp.kind,
            &exp.value,
            &obs.value,
            diffs,
        );
    }
}

fn diff_constraint_value(
    base: &str,
    kind: &str,
    expected: &toml::Value,
    observed: &ConstraintValueObservation,
    diffs: &mut Vec<String>,
) {
    let matched = match (kind, observed, expected) {
        ("string-value", ConstraintValueObservation::StringValue(v), toml::Value::String(e)) => {
            v == e
        }
        ("bytes-value", ConstraintValueObservation::BytesValue(v), toml::Value::String(e)) => {
            hex::encode(v) == e.to_ascii_lowercase()
        }
        ("integer-value", ConstraintValueObservation::IntegerValue(v), toml::Value::Integer(e)) => {
            v == e
        }
        ("boolean-value", ConstraintValueObservation::BooleanValue(v), toml::Value::Boolean(e)) => {
            v == e
        }
        (
            "list-string-value",
            ConstraintValueObservation::ListStringValue(v),
            toml::Value::Array(e),
        ) => {
            if v.len() != e.len() {
                false
            } else {
                v.iter()
                    .zip(e.iter())
                    .all(|(vs, es)| matches!(es, toml::Value::String(s) if s == vs))
            }
        }
        _ => false,
    };
    if !matched {
        diffs.push(format!(
            "{base}: expected kind={kind:?} value={expected}, observed {observed:?}"
        ));
    }
}

// ---------------------------------------------------------------------------
// Produced attributes
// ---------------------------------------------------------------------------

fn diff_produced_attributes(
    expected: &[ExpectedAttribute],
    observed: &[AttributeObservation],
    diffs: &mut Vec<String>,
) {
    if expected.len() != observed.len() {
        diffs.push(format!(
            "produced_attributes.len: expected {}, observed {}",
            expected.len(),
            observed.len()
        ));
    }
    for (i, (exp, obs)) in expected.iter().zip(observed.iter()).enumerate() {
        let base = format!("produced_attributes[{i}]");
        diff_str(&format!("{base}.key"), &exp.key, &obs.key, diffs);
        diff_str(&format!("{base}.kind"), &exp.kind, obs.kind_str(), diffs);
        diff_attribute_value(
            &format!("{base}.value"),
            &exp.kind,
            &exp.value,
            &obs.value,
            diffs,
        );
    }
}

fn diff_attribute_value(
    base: &str,
    kind: &str,
    expected: &toml::Value,
    observed: &AttributeValueObservation,
    diffs: &mut Vec<String>,
) {
    let matched = match (kind, observed, expected) {
        ("string", AttributeValueObservation::String(v), toml::Value::String(e)) => v == e,
        ("integer", AttributeValueObservation::Integer(v), toml::Value::Integer(e)) => v == e,
        ("boolean", AttributeValueObservation::Boolean(v), toml::Value::Boolean(e)) => v == e,
        ("bytes-hex", AttributeValueObservation::Bytes(v), toml::Value::String(e)) => {
            hex::encode(v) == e.to_ascii_lowercase()
        }
        ("list-string", AttributeValueObservation::ListString(v), toml::Value::Array(e)) => {
            if v.len() != e.len() {
                false
            } else {
                v.iter()
                    .zip(e.iter())
                    .all(|(vs, es)| matches!(es, toml::Value::String(s) if s == vs))
            }
        }
        _ => false,
    };
    if !matched {
        diffs.push(format!(
            "{base}: expected kind={kind:?} value={expected}, observed {observed:?}"
        ));
    }
}

// ---------------------------------------------------------------------------
// Explanations
// ---------------------------------------------------------------------------

fn diff_explanations(
    expected: &[ExpectedExplanation],
    observed: &[ExplanationObservation],
    diffs: &mut Vec<String>,
) {
    if expected.len() != observed.len() {
        diffs.push(format!(
            "explanations.len: expected {}, observed {}",
            expected.len(),
            observed.len()
        ));
    }
    for (i, (exp, obs)) in expected.iter().zip(observed.iter()).enumerate() {
        let base = format!("explanations[{i}]");
        diff_str(
            &format!("{base}.summary"),
            &exp.summary,
            &obs.summary,
            diffs,
        );
        diff_str(
            &format!("{base}.severity"),
            &exp.severity,
            &obs.severity,
            diffs,
        );
    }
}

// ---------------------------------------------------------------------------
// Delegations
// ---------------------------------------------------------------------------

fn diff_delegations(
    expected: &[ExpectedDelegation],
    observed: &[DelegationObservation],
    diffs: &mut Vec<String>,
) {
    if expected.len() != observed.len() {
        diffs.push(format!(
            "delegations.len: expected {}, observed {}",
            expected.len(),
            observed.len()
        ));
    }
    for (i, (exp, obs)) in expected.iter().zip(observed.iter()).enumerate() {
        let base = format!("delegations[{i}]");
        diff_vec_str(
            &format!("{base}.permitted_signers"),
            &exp.permitted_signers,
            &obs.permitted_signers,
            diffs,
        );
    }
}

// ---------------------------------------------------------------------------
// Scalar helpers
// ---------------------------------------------------------------------------

fn diff_str(field: &str, expected: &str, observed: &str, diffs: &mut Vec<String>) {
    if expected != observed {
        diffs.push(format!(
            "{field}: expected {:?}, observed {:?}",
            expected, observed
        ));
    }
}

fn diff_opt_str(
    field: &str,
    expected: Option<&str>,
    observed: Option<&str>,
    diffs: &mut Vec<String>,
) {
    if expected != observed {
        diffs.push(format!(
            "{field}: expected {:?}, observed {:?}",
            expected, observed
        ));
    }
}

fn diff_usize(field: &str, expected: usize, observed: usize, diffs: &mut Vec<String>) {
    if expected != observed {
        diffs.push(format!(
            "{field}: expected {}, observed {}",
            expected, observed
        ));
    }
}

fn diff_bool(field: &str, expected: bool, observed: bool, diffs: &mut Vec<String>) {
    if expected != observed {
        diffs.push(format!(
            "{field}: expected {}, observed {}",
            expected, observed
        ));
    }
}

fn diff_vec_str(field: &str, expected: &[String], observed: &[String], diffs: &mut Vec<String>) {
    if expected != observed {
        diffs.push(format!(
            "{field}: expected {:?}, observed {:?}",
            expected, observed
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expected::{ExpectedError, ExpectedVerification};
    use crate::observed::{ConformanceOutcome, OutcomeKind};

    fn empty_verification(decision: &str) -> ExpectedOutcome {
        ExpectedOutcome {
            verification: Some(ExpectedVerification {
                decision: decision.to_string(),
                trusted_signature_count: 1,
                verified_signature_count: 1,
                signatures: vec![],
                threshold: None,
            }),
            error: None,
            grants: vec![],
            produced_attributes: vec![],

            manifest_attributes: vec![],
            explanations: vec![],
            delegations: vec![],
            parity: None,
        }
    }

    fn empty_observed(decision: &str) -> ConformanceOutcome {
        ConformanceOutcome {
            outcome: OutcomeKind::Verification {
                decision: decision.to_string(),
                trusted_signature_count: 1,
                verified_signature_count: 1,
            },
            signatures: vec![],
            grants: vec![],
            produced_attributes: vec![],

            explanations: vec![],
            delegations: vec![],
        }
    }

    #[test]
    fn allow_matches_allow() {
        let diffs = compare(&empty_verification("Allow"), &empty_observed("Allow"));
        assert!(diffs.is_empty(), "diffs = {diffs:?}");
    }

    #[test]
    fn allow_vs_deny_diffs_decision() {
        let diffs = compare(&empty_verification("Allow"), &empty_observed("Deny"));
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].contains("verification.decision"), "{diffs:?}");
    }

    #[test]
    fn error_vs_verification_flags_branch_mismatch() {
        let expected = ExpectedOutcome {
            verification: None,
            error: Some(ExpectedError {
                kind: "NoTrustedSignature".into(),
                reason: "not trusted".into(),
            }),
            grants: vec![],
            produced_attributes: vec![],

            manifest_attributes: vec![],
            explanations: vec![],
            delegations: vec![],
            parity: None,
        };
        let diffs = compare(&expected, &empty_observed("Allow"));
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].starts_with("outcome:"), "{diffs:?}");
    }

    #[test]
    fn error_reason_is_substring() {
        let expected = ExpectedOutcome {
            verification: None,
            error: Some(ExpectedError {
                kind: "NoTrustedSignature".into(),
                reason: "not trusted".into(),
            }),
            grants: vec![],
            produced_attributes: vec![],

            manifest_attributes: vec![],
            explanations: vec![],
            delegations: vec![],
            parity: None,
        };
        let observed = ConformanceOutcome {
            outcome: OutcomeKind::Error {
                kind: "NoTrustedSignature".into(),
                reason: "signer principal not trusted by the trust store".into(),
            },
            signatures: vec![],
            grants: vec![],
            produced_attributes: vec![],

            explanations: vec![],
            delegations: vec![],
        };
        let diffs = compare(&expected, &observed);
        assert!(diffs.is_empty(), "{diffs:?}");
    }
}
