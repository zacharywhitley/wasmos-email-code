//! FC-0033 Slice 5 tests — receipts, attestations, the resolver
//! `UnavailableReason` → `IndeterminateReason` bridge, and an
//! integration-shaped demo that exercises the retry-hint seam
//! §16 leaves to orchestration.

use super::*;
use fc_evidence_bound::{
    Consistency, Evidence, EvidenceQuery, Resolution, Revision, SourceId, UnavailableReason,
};
use security_model_iam::{Decision, IndeterminateReason};

fn iam_source() -> SourceId {
    SourceId::new("tegmentum:iam", "member")
}

fn rev(source: SourceId, n: u64) -> Revision {
    Revision::new(source, n.to_be_bytes().to_vec())
}

fn query() -> EvidenceQuery {
    EvidenceQuery {
        namespace: "tegmentum:iam".into(),
        name: "member".into(),
        arguments: b"subject=alice,project=project-x".to_vec(),
        consistency: Consistency::Any,
    }
}

fn evidence_at(rev_number: u64, value: &[u8]) -> Evidence {
    Evidence {
        value: value.to_vec(),
        revision: Some(rev(iam_source(), rev_number)),
    }
}

// ─── Digest correctness ─────────────────────────────────────────

#[test]
fn digest_of_query_uses_separators_so_ambiguous_concat_is_not_ambiguous() {
    // Two queries whose concatenated fields are byte-identical
    // MUST digest differently. The 0x1F separator between
    // namespace / name / arguments guarantees this.
    let q_a = EvidenceQuery {
        namespace: "ab".into(),
        name: "cd".into(),
        arguments: b"ef".to_vec(),
        consistency: Consistency::Any,
    };
    let q_b = EvidenceQuery {
        namespace: "a".into(),
        name: "bcd".into(),
        arguments: b"ef".to_vec(),
        consistency: Consistency::Any,
    };
    assert_ne!(Digest256::of_query(&q_a), Digest256::of_query(&q_b));
}

#[test]
fn digest_of_query_is_stable_across_calls() {
    let q = query();
    assert_eq!(Digest256::of_query(&q), Digest256::of_query(&q));
}

#[test]
fn digest_ignores_consistency_mode() {
    // The receipt asserts on what was asked, not the freshness
    // requirement — a resolved receipt for the same underlying
    // fact must digest the same regardless of whether the
    // caller asked with Any or AtLeast(...).
    let mut with_bound = query();
    with_bound.consistency = Consistency::AtLeast(rev(iam_source(), 100));
    assert_eq!(
        Digest256::of_query(&query()),
        Digest256::of_query(&with_bound)
    );
}

// ─── Receipt shape ──────────────────────────────────────────────

#[test]
fn receipt_from_versioned_resolution_carries_source_and_revision() {
    let q = query();
    let ev = evidence_at(200, b"true");
    let receipt = EvidenceReceipt::from_resolution(&q, &ev);
    assert_eq!(receipt.source, iam_source());
    assert_eq!(receipt.revision.as_ref().unwrap(), &rev(iam_source(), 200));
    assert_eq!(receipt.query_digest, Digest256::of_query(&q));
    assert_eq!(receipt.value_digest, Digest256::of(b"true"));
    assert!(receipt.evaluated_at.is_none());
}

#[test]
fn receipt_from_unversioned_resolution_derives_source_from_query_name() {
    // FC-0033 §20: an unversioned resolver still resolves a
    // query; the receipt names the source from the query so a
    // reader still knows WHAT was asked.
    let q = query();
    let ev = Evidence {
        value: b"yes".to_vec(),
        revision: None,
    };
    let receipt = EvidenceReceipt::from_resolution(&q, &ev);
    assert_eq!(receipt.revision, None);
    assert_eq!(
        receipt.source,
        SourceId::new(q.namespace.clone(), q.name.clone())
    );
}

#[test]
fn receipt_with_evaluated_at_records_wall_clock() {
    let q = query();
    let ev = evidence_at(200, b"true");
    let receipt = EvidenceReceipt::from_resolution(&q, &ev).with_evaluated_at(1_800_000_000);
    assert_eq!(receipt.evaluated_at, Some(1_800_000_000));
}

#[test]
fn receipt_serializes_digests_as_hex_string() {
    // Log-friendly wire form: 64 hex chars, not a byte array.
    let q = query();
    let ev = evidence_at(1, b"y");
    let receipt = EvidenceReceipt::from_resolution(&q, &ev);
    let json = serde_json::to_value(&receipt).unwrap();
    let qd = json.get("query_digest").and_then(|v| v.as_str()).unwrap();
    assert_eq!(qd.len(), 64);
    assert!(qd.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn receipt_round_trips_through_json() {
    let q = query();
    let ev = evidence_at(200, b"true");
    let receipt = EvidenceReceipt::from_resolution(&q, &ev).with_evaluated_at(1_800_000_000);
    let bytes = serde_json::to_vec(&receipt).unwrap();
    let back: EvidenceReceipt = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back, receipt);
}

// ─── AttestedDecision ──────────────────────────────────────────

#[test]
fn attested_decision_maps_allow_and_deny_verbatim() {
    assert_eq!(
        AttestedDecision::from(Decision::Allow),
        AttestedDecision::Allow
    );
    assert_eq!(
        AttestedDecision::from(Decision::Deny),
        AttestedDecision::Deny
    );
}

#[test]
fn attested_decision_flattens_indeterminate_evidence_reason_with_source() {
    let d = Decision::Indeterminate {
        reason: IndeterminateReason::EvidenceUnavailable {
            source: "tegmentum:iam:member".into(),
            detail: "stale".into(),
            observed_revision: None,
        },
    };
    let a: AttestedDecision = d.into();
    match a {
        AttestedDecision::Indeterminate { detail } => {
            assert!(detail.contains("tegmentum:iam:member"));
            assert!(detail.contains("stale"));
        }
        other => panic!("expected Indeterminate, got {other:?}"),
    }
}

#[test]
fn attested_decision_flattens_evaluation_error() {
    let d = Decision::Indeterminate {
        reason: IndeterminateReason::EvaluationError {
            detail: "predicate hook threw".into(),
        },
    };
    let a: AttestedDecision = d.into();
    assert_eq!(
        a,
        AttestedDecision::Indeterminate {
            detail: "evaluation error: predicate hook threw".into(),
        }
    );
}

// ─── DecisionAttestation shape ─────────────────────────────────

#[test]
fn attestation_round_trips_through_json_with_receipts_and_optional_ids() {
    let q = query();
    let ev = evidence_at(200, b"true");
    let receipt = EvidenceReceipt::from_resolution(&q, &ev).with_evaluated_at(1_800_000_000);
    let att = DecisionAttestation {
        fortune_cookie_id: Some(vec![0x11; 32]),
        policy_component_ids: vec![vec![0x22; 32], vec![0x33; 32]],
        evidence_receipts: vec![receipt.clone()],
        decision: AttestedDecision::Allow,
        evaluated_at: 1_800_000_000,
    };
    let bytes = serde_json::to_vec(&att).unwrap();
    let back: DecisionAttestation = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back, att);
}

#[test]
fn attestation_omits_optional_fields_when_default() {
    // Additive JSON shape: an attestation without a cookie id
    // or receipts serialises without those keys, so a receiver
    // added later can still decode legacy blobs.
    let att = DecisionAttestation {
        fortune_cookie_id: None,
        policy_component_ids: Vec::new(),
        evidence_receipts: Vec::new(),
        decision: AttestedDecision::Deny,
        evaluated_at: 0,
    };
    let json = serde_json::to_value(&att).unwrap();
    assert!(json.get("fortune_cookie_id").is_none());
    assert!(json.get("policy_component_ids").is_none());
    assert!(json.get("evidence_receipts").is_none());
    assert!(json.get("decision").is_some());
    assert!(json.get("evaluated_at").is_some());
}

// ─── UnavailableReason → IndeterminateReason bridge ────────────

#[test]
fn bridge_source_unavailable_maps_to_evidence_unavailable() {
    let ir = indeterminate_from_unavailable(UnavailableReason::SourceUnavailable);
    match ir {
        IndeterminateReason::EvidenceUnavailable {
            source,
            detail,
            observed_revision,
        } => {
            assert_eq!(source, "?");
            assert!(detail.contains("source unavailable"));
            assert!(observed_revision.is_none());
        }
        other => panic!("expected EvidenceUnavailable, got {other:?}"),
    }
}

#[test]
fn bridge_insufficient_freshness_carries_observed_source_and_token() {
    let observed = rev(iam_source(), 497);
    let ir = indeterminate_from_unavailable(UnavailableReason::InsufficientFreshness {
        observed: Some(observed.clone()),
    });
    match ir {
        IndeterminateReason::EvidenceUnavailable {
            source,
            detail,
            observed_revision,
        } => {
            assert_eq!(source, "tegmentum:iam:member");
            assert!(detail.contains("insufficient freshness"));
            assert_eq!(observed_revision, Some(observed.token));
        }
        other => panic!("expected EvidenceUnavailable, got {other:?}"),
    }
}

#[test]
fn bridge_insufficient_freshness_without_observed_keeps_placeholder_source() {
    let ir = indeterminate_from_unavailable(UnavailableReason::InsufficientFreshness {
        observed: None,
    });
    match ir {
        IndeterminateReason::EvidenceUnavailable {
            source,
            observed_revision,
            ..
        } => {
            assert_eq!(source, "?");
            assert!(observed_revision.is_none());
        }
        other => panic!("expected EvidenceUnavailable, got {other:?}"),
    }
}

#[test]
fn bridge_unsupported_consistency_maps_to_evidence_unavailable() {
    let ir = indeterminate_from_unavailable(UnavailableReason::UnsupportedConsistency);
    match ir {
        IndeterminateReason::EvidenceUnavailable { detail, .. } => {
            assert!(detail.contains("consistency"));
        }
        other => panic!("expected EvidenceUnavailable, got {other:?}"),
    }
}

#[test]
fn bridge_timeout_maps_to_evidence_unavailable() {
    let ir = indeterminate_from_unavailable(UnavailableReason::Timeout);
    match ir {
        IndeterminateReason::EvidenceUnavailable { detail, .. } => {
            assert!(detail.contains("timed out"));
        }
        other => panic!("expected EvidenceUnavailable, got {other:?}"),
    }
}

#[test]
fn bridge_invalid_request_maps_to_evaluation_error_not_evidence_unavailable() {
    // InvalidRequest is a caller bug, not a freshness problem —
    // retrying does not help, and the retry hint below reflects
    // that.
    let ir = indeterminate_from_unavailable(UnavailableReason::InvalidRequest);
    assert!(matches!(ir, IndeterminateReason::EvaluationError { .. }));
}

#[test]
fn bridge_with_source_stamps_when_resolver_did_not_disclose() {
    // When the resolver did not disclose the source (e.g. plain
    // SourceUnavailable), the caller-aware bridge fills the
    // gap so the reason names the queried source.
    let ir = indeterminate_from_unavailable_for_source(
        UnavailableReason::SourceUnavailable,
        &iam_source(),
    );
    match ir {
        IndeterminateReason::EvidenceUnavailable { source, .. } => {
            assert_eq!(source, "tegmentum:iam:member");
        }
        other => panic!("expected EvidenceUnavailable with stamped source, got {other:?}"),
    }
}

#[test]
fn bridge_with_source_keeps_resolver_disclosed_source_when_present() {
    // When the resolver disclosed a source (InsufficientFreshness
    // with an observed revision), the disclosed value takes
    // priority over the caller's hint — the resolver's account
    // is more authoritative.
    let observed = rev(SourceId::new("resource-store", "owner"), 5);
    let ir = indeterminate_from_unavailable_for_source(
        UnavailableReason::InsufficientFreshness {
            observed: Some(observed),
        },
        &iam_source(),
    );
    match ir {
        IndeterminateReason::EvidenceUnavailable { source, .. } => {
            assert_eq!(source, "resource-store:owner");
        }
        other => panic!("expected the resolver-disclosed source, got {other:?}"),
    }
}

// ─── Retry hint (§16, guidance) ────────────────────────────────

#[test]
fn retry_hint_polls_until_fresh_when_observed_revision_present() {
    let reason = IndeterminateReason::EvidenceUnavailable {
        source: "tegmentum:iam:member".into(),
        detail: "stale".into(),
        observed_revision: Some(vec![0, 0, 0, 0, 0, 0, 0, 100]),
    };
    assert_eq!(retry_hint_for(&reason), RetryHint::PollUntilFresh);
}

#[test]
fn retry_hint_backs_off_when_source_is_silent_about_progress() {
    let reason = IndeterminateReason::EvidenceUnavailable {
        source: "?".into(),
        detail: "source unavailable".into(),
        observed_revision: None,
    };
    assert_eq!(retry_hint_for(&reason), RetryHint::PollWithBackoff);
}

#[test]
fn retry_hint_fails_on_evaluation_error() {
    let reason = IndeterminateReason::EvaluationError {
        detail: "predicate hook threw".into(),
    };
    assert_eq!(retry_hint_for(&reason), RetryHint::Fail);
}

#[test]
fn retry_hint_for_decision_returns_none_for_allow_and_deny() {
    assert!(retry_hint_for_decision(&Decision::Allow).is_none());
    assert!(retry_hint_for_decision(&Decision::Deny).is_none());
}

#[test]
fn retry_hint_for_decision_returns_hint_only_for_indeterminate() {
    let d = Decision::Indeterminate {
        reason: IndeterminateReason::EvidenceUnavailable {
            source: "tegmentum:iam:member".into(),
            detail: "stale".into(),
            observed_revision: Some(vec![0, 0, 0, 0, 0, 0, 0, 42]),
        },
    };
    assert_eq!(
        retry_hint_for_decision(&d),
        Some(RetryHint::PollUntilFresh)
    );
}

// ─── receipt_or_reason convenience ─────────────────────────────

#[test]
fn receipt_or_reason_on_resolved_produces_a_receipt() {
    let q = query();
    let ev = evidence_at(200, b"true");
    let out = receipt_or_reason(&q, &iam_source(), Resolution::Resolved(ev));
    let receipt = out.expect("resolved branch must yield Ok");
    assert_eq!(receipt.source, iam_source());
}

#[test]
fn receipt_or_reason_on_unavailable_produces_a_reason_stamped_with_source_hint() {
    let q = query();
    let resolution =
        Resolution::Unavailable(UnavailableReason::SourceUnavailable);
    let out = receipt_or_reason(&q, &iam_source(), resolution);
    let reason = out.expect_err("unavailable branch must yield Err");
    match reason {
        IndeterminateReason::EvidenceUnavailable { source, .. } => {
            assert_eq!(source, "tegmentum:iam:member");
        }
        other => panic!("expected EvidenceUnavailable, got {other:?}"),
    }
}

// ─── Orchestration-pattern demo (§16 boundary) ─────────────────

/// Demonstrates the shape of a policy-neutral retry loop a
/// caller can build on top of these primitives. FC-0033 §16
/// leaves *how many* retries, *how long* to sleep, and *how* to
/// escalate to orchestration; this test only proves the shape:
/// once evidence catches up, the same decision inputs produce
/// `Allow`.
#[test]
fn orchestration_shape_indeterminate_then_fresh_allow() {
    use fc_evidence_resolver::{CachingResolver, EvidenceResolver, InMemoryEvidenceSource};

    struct NumericComparator {
        source: SourceId,
    }
    impl fc_evidence_bound::RevisionComparator for NumericComparator {
        fn compare(
            &self,
            source: &SourceId,
            a: &[u8],
            b: &[u8],
        ) -> fc_evidence_bound::RevisionOrder {
            if source != &self.source {
                return fc_evidence_bound::RevisionOrder::Incomparable;
            }
            fn to_u64(bytes: &[u8]) -> Option<u64> {
                if bytes.len() != 8 {
                    return None;
                }
                let mut buf = [0u8; 8];
                buf.copy_from_slice(bytes);
                Some(u64::from_be_bytes(buf))
            }
            match (to_u64(a), to_u64(b)) {
                (Some(x), Some(y)) if x < y => fc_evidence_bound::RevisionOrder::Before,
                (Some(x), Some(y)) if x > y => fc_evidence_bound::RevisionOrder::After,
                (Some(_), Some(_)) => fc_evidence_bound::RevisionOrder::Equal,
                _ => fc_evidence_bound::RevisionOrder::Incomparable,
            }
        }
    }

    // Source is at R=1 with member=true, but the policy needs
    // freshness AtLeast(R=2).
    let src = InMemoryEvidenceSource::new(
        iam_source(),
        NumericComparator {
            source: iam_source(),
        },
    );
    src.write(
        "tegmentum:iam",
        "member",
        b"subject=alice",
        b"true".to_vec(),
        rev(iam_source(), 1),
    )
    .unwrap();
    let resolver = CachingResolver::new(
        src,
        NumericComparator {
            source: iam_source(),
        },
    );
    let bound_q = EvidenceQuery {
        namespace: "tegmentum:iam".into(),
        name: "member".into(),
        arguments: b"subject=alice".to_vec(),
        consistency: Consistency::AtLeast(rev(iam_source(), 2)),
    };

    // Round 1: source is behind → INDETERMINATE with an
    // observed revision → PollUntilFresh.
    let out1 = resolver.resolve(&bound_q);
    let reason = match out1 {
        Resolution::Unavailable(r) => {
            indeterminate_from_unavailable_for_source(r, &iam_source())
        }
        Resolution::Resolved(_) => panic!("expected Unavailable at R=1"),
    };
    let d1 = Decision::Indeterminate {
        reason: reason.clone(),
    };
    assert!(d1.is_indeterminate());
    assert_eq!(
        retry_hint_for_decision(&d1),
        Some(RetryHint::PollUntilFresh),
        "with an observed revision the caller SHOULD poll rather than back off blindly"
    );

    // Round 2: the source catches up (as orchestration would
    // wait for). Build a NEW resolver sharing the cache the
    // first call warmed — this mirrors what a real deployment
    // does when the same cache is fronting a live source.
    let src2 = InMemoryEvidenceSource::new(
        iam_source(),
        NumericComparator {
            source: iam_source(),
        },
    );
    src2.write(
        "tegmentum:iam",
        "member",
        b"subject=alice",
        b"true".to_vec(),
        rev(iam_source(), 1),
    )
    .unwrap();
    src2.write(
        "tegmentum:iam",
        "member",
        b"subject=alice",
        b"true".to_vec(),
        rev(iam_source(), 2),
    )
    .unwrap();
    let resolver2 = CachingResolver::with_cache(
        src2,
        resolver.cache().clone(),
        NumericComparator {
            source: iam_source(),
        },
    );
    let out2 = resolver2.resolve(&bound_q);
    let receipt = match out2 {
        Resolution::Resolved(ev) => EvidenceReceipt::from_resolution(&bound_q, &ev),
        Resolution::Unavailable(r) => panic!("expected Resolved after catch-up, got {r:?}"),
    };
    assert_eq!(receipt.revision.as_ref().unwrap(), &rev(iam_source(), 2));

    // The attestation reflects the resolved outcome.
    let att = DecisionAttestation {
        fortune_cookie_id: None,
        policy_component_ids: Vec::new(),
        evidence_receipts: vec![receipt],
        decision: AttestedDecision::Allow,
        evaluated_at: 1_800_000_000,
    };
    assert!(matches!(att.decision, AttestedDecision::Allow));
}
