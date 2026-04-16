//! Trust policy evaluation engine — Phase 2 of the Trust /
//! Integrity / Attestation Component.
//!
//! Evaluates a [`TrustPolicy`] against supplied evidence and
//! returns a [`TrustDecision`].  The control plane calls this
//! during validate, plan, launch, and restore (§4.2 ownership).
//!
//! Validation order per §19.5:
//!   1. measurement object integrity
//!   2. parent-chain continuity
//!   3. required signatures
//!   4. signer/trust-root acceptance
//!   5. input-log integrity for replay claims
//!   6. emit TrustDecision

use super::measurement::MeasurementRecord;
use super::policy::{TrustDecision, TrustPolicy};
use super::signing::SignedEnvelope;
use super::types::{MeasuredObjectType, TrustOutcome};

// ----------------------------------------------------------------
// EvidenceSet
// ----------------------------------------------------------------

/// The evidence bundle passed to the policy evaluation engine.
/// Callers collect measurements, envelopes, and flags from the
/// relevant layers and hand them in as a unit.
#[derive(Debug, Default)]
pub struct EvidenceSet {
    /// Measurement records to validate.  Should be ordered from
    /// chain root to tip for chain continuity checking.
    pub measurements: Vec<MeasurementRecord>,
    /// Signed envelopes covering one or more of the measurements.
    /// The engine checks that required signatures are present and
    /// that signer identities are in the accepted set.
    pub envelopes: Vec<SignedEnvelope>,
    /// Whether the subject claims replayability (triggers
    /// input-log integrity checks under strict policy).
    pub claims_replay: bool,
    /// Whether an input-log integrity chain was verified before
    /// this evaluation.
    pub input_log_chain_verified: bool,
    /// Whether the launch is degraded (missing optional devices,
    /// capability downgrades).
    pub degraded: bool,
    /// Whether the subject is a runtime snapshot restore (as
    /// opposed to boot-ready or manifest restore).
    pub is_runtime_snapshot_restore: bool,
}

impl EvidenceSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_measurement(mut self, m: MeasurementRecord) -> Self {
        self.measurements.push(m);
        self
    }

    pub fn with_envelope(mut self, e: SignedEnvelope) -> Self {
        self.envelopes.push(e);
        self
    }
}

// ----------------------------------------------------------------
// evaluate
// ----------------------------------------------------------------

/// Evaluate a [`TrustPolicy`] against an [`EvidenceSet`].
///
/// Returns a [`TrustDecision`] with structured reasons.  The
/// engine never panics — all checks produce reasons/warnings
/// that accumulate into the final outcome.
pub fn evaluate(policy: &TrustPolicy, evidence: &EvidenceSet) -> TrustDecision {
    let mut decision = TrustDecision::allow();

    // Step 1: measurement integrity — every record must have a
    // non-empty digest in an allowed algorithm.
    for m in &evidence.measurements {
        if m.digest.is_empty() {
            decision = force_deny(
                decision,
                format!(
                    "measurement for {} '{}' has empty digest",
                    m.object_type, m.object_id,
                ),
            );
        }
        if !policy
            .allowed_digest_algorithms
            .contains(&m.digest_algorithm)
        {
            decision = force_deny(
                decision,
                format!(
                    "digest algorithm '{}' not allowed by policy",
                    m.digest_algorithm,
                ),
            );
        }
    }

    // Step 2: parent-chain continuity.
    if policy.require_chain_continuity {
        decision = check_chain_continuity(&evidence.measurements, decision);
    }

    // Step 3 + 4: required signatures + accepted signers.
    for req in &policy.required_signatures {
        let covered = evidence.envelopes.iter().any(|env| {
            let has_matching_sig = env.signatures.iter().any(|s| {
                s.algorithm == req.algorithm
                    && (policy.accepted_signers.is_empty()
                        || policy.accepted_signers.contains(&s.signer_id))
            });
            has_matching_sig
                && has_measurement_for_type(
                    &evidence.measurements,
                    &env.measurement_refs,
                    req.object_type,
                )
        });
        if !covered {
            if policy.allow_unsigned_dev_mode {
                decision = decision.with_warning(format!(
                    "missing required {} signature for {} (dev mode: allowed)",
                    req.algorithm, req.object_type,
                ));
            } else {
                decision = force_deny(
                    decision,
                    format!(
                        "missing required {} signature for {}",
                        req.algorithm, req.object_type,
                    ),
                );
            }
        }
    }

    // Step 5: input-log integrity for replay claims.
    if policy.require_input_log_integrity_for_replay
        && evidence.claims_replay
        && !evidence.input_log_chain_verified
    {
        decision = force_deny(
            decision,
            "replay claimed but input-log integrity chain not verified".into(),
        );
    }

    // Extra: degraded launch check.
    if evidence.degraded && !policy.allow_degraded_trusted_launch {
        decision = force_deny(
            decision,
            "degraded launch not allowed under strict policy".into(),
        );
    }

    // Extra: runtime snapshot restore check.
    if evidence.is_runtime_snapshot_restore
        && !policy.allow_runtime_snapshot_restore
    {
        decision = force_deny(
            decision,
            "runtime snapshot restore not allowed by policy".into(),
        );
    }

    // Populate evidence refs from the measurements we evaluated.
    for m in &evidence.measurements {
        decision = decision.with_evidence(&m.digest);
    }

    decision
}

// ----------------------------------------------------------------
// Internals
// ----------------------------------------------------------------

fn force_deny(mut decision: TrustDecision, reason: String) -> TrustDecision {
    decision.outcome = TrustOutcome::Deny;
    decision.reasons.push(reason);
    decision
}

/// Check that consecutive measurements form a valid parent chain.
fn check_chain_continuity(
    measurements: &[MeasurementRecord],
    mut decision: TrustDecision,
) -> TrustDecision {
    if measurements.is_empty() {
        return decision.with_warning(
            "chain continuity required but no measurements provided",
        );
    }
    // First measurement should be the chain root.
    if !measurements[0].is_chain_root() {
        decision = force_deny(
            decision,
            format!(
                "chain root expected for {} '{}' but has parent ref",
                measurements[0].object_type, measurements[0].object_id,
            ),
        );
    }
    // Each subsequent measurement's parent_digest_ref must match
    // the prior measurement's digest.
    for i in 1..measurements.len() {
        let expected_parent = &measurements[i - 1].digest;
        match &measurements[i].parent_digest_ref {
            Some(parent) if parent == expected_parent => {}
            Some(parent) => {
                decision = force_deny(
                    decision,
                    format!(
                        "chain break at {} '{}': parent {} does not match prior {}",
                        measurements[i].object_type,
                        measurements[i].object_id,
                        parent,
                        expected_parent,
                    ),
                );
            }
            None => {
                decision = force_deny(
                    decision,
                    format!(
                        "chain break at {} '{}': missing parent ref (expected {})",
                        measurements[i].object_type,
                        measurements[i].object_id,
                        expected_parent,
                    ),
                );
            }
        }
    }
    decision
}

/// Check whether any measurement in `measurements` whose digest
/// appears in `envelope_refs` has the given `object_type`.
fn has_measurement_for_type(
    measurements: &[MeasurementRecord],
    envelope_refs: &[String],
    object_type: MeasuredObjectType,
) -> bool {
    measurements.iter().any(|m| {
        m.object_type == object_type && envelope_refs.contains(&m.digest)
    })
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::canonicalize::measure_json;
    use crate::trust::policy::SignatureRequirement;
    use crate::trust::signing::SignatureEntry;
    use crate::trust::types::SignatureAlgorithm;

    fn spec_measurement() -> MeasurementRecord {
        measure_json(
            MeasuredObjectType::Specification,
            "m0",
            &serde_json::json!({"machine_id": "m0"}),
            None,
        )
        .unwrap()
    }

    fn manifest_measurement(parent: &str) -> MeasurementRecord {
        measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &serde_json::json!({"machine_id": "m0", "v": 1}),
            Some(parent),
        )
        .unwrap()
    }

    // ---- permissive policy ----

    #[test]
    fn permissive_policy_allows_empty_evidence() {
        let policy = TrustPolicy::permissive();
        let evidence = EvidenceSet::new();
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
        assert_eq!(decision.outcome, TrustOutcome::Allow);
    }

    #[test]
    fn permissive_policy_allows_unsigned_measurements() {
        let policy = TrustPolicy::permissive();
        let spec = spec_measurement();
        let evidence = EvidenceSet::new().with_measurement(spec);
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
    }

    // ---- digest algorithm check ----

    #[test]
    fn disallowed_algorithm_denies() {
        let policy = TrustPolicy {
            allowed_digest_algorithms: vec![],
            ..TrustPolicy::permissive()
        };
        let spec = spec_measurement();
        let evidence = EvidenceSet::new().with_measurement(spec);
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
        assert!(decision.reasons.iter().any(|r| r.contains("not allowed")));
    }

    // ---- chain continuity ----

    #[test]
    fn chain_continuity_passes_valid_chain() {
        let policy = TrustPolicy {
            require_chain_continuity: true,
            ..TrustPolicy::permissive()
        };
        let spec = spec_measurement();
        let manifest = manifest_measurement(&spec.digest);
        let evidence = EvidenceSet::new()
            .with_measurement(spec)
            .with_measurement(manifest);
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
    }

    #[test]
    fn chain_continuity_denies_broken_chain() {
        let policy = TrustPolicy {
            require_chain_continuity: true,
            ..TrustPolicy::permissive()
        };
        let spec = spec_measurement();
        let manifest = manifest_measurement("sha256:wrong-parent");
        let evidence = EvidenceSet::new()
            .with_measurement(spec)
            .with_measurement(manifest);
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
        assert!(decision.reasons.iter().any(|r| r.contains("chain break")));
    }

    #[test]
    fn chain_continuity_denies_missing_root() {
        let policy = TrustPolicy {
            require_chain_continuity: true,
            ..TrustPolicy::permissive()
        };
        let manifest = manifest_measurement("sha256:orphan");
        let evidence = EvidenceSet::new().with_measurement(manifest);
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
        assert!(decision.reasons.iter().any(|r| r.contains("chain root")));
    }

    // ---- required signatures ----

    #[test]
    fn required_signature_missing_denies_in_strict() {
        let policy = TrustPolicy {
            required_signatures: vec![SignatureRequirement {
                object_type: MeasuredObjectType::Manifest,
                algorithm: SignatureAlgorithm::Ed25519,
            }],
            allow_unsigned_dev_mode: false,
            ..TrustPolicy::permissive()
        };
        let spec = spec_measurement();
        let manifest = manifest_measurement(&spec.digest);
        let evidence = EvidenceSet::new()
            .with_measurement(spec)
            .with_measurement(manifest);
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
        assert!(decision.reasons.iter().any(|r| r.contains("missing required")));
    }

    #[test]
    fn required_signature_missing_warns_in_dev() {
        let policy = TrustPolicy {
            required_signatures: vec![SignatureRequirement {
                object_type: MeasuredObjectType::Manifest,
                algorithm: SignatureAlgorithm::Ed25519,
            }],
            allow_unsigned_dev_mode: true,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet::new()
            .with_measurement(spec_measurement())
            .with_measurement(manifest_measurement("sha256:x"));
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
        assert_eq!(decision.outcome, TrustOutcome::AllowWithWarnings);
    }

    #[test]
    fn required_signature_present_allows() {
        let spec = spec_measurement();
        let manifest = manifest_measurement(&spec.digest);
        let env = SignedEnvelope::new(
            "manifest-envelope",
            vec![manifest.digest.clone()],
            "sha256:content",
        )
        .with_signature(SignatureEntry {
            signer_id: "operator".into(),
            algorithm: SignatureAlgorithm::Ed25519,
            signature: "deadbeef".into(),
        });
        let policy = TrustPolicy {
            required_signatures: vec![SignatureRequirement {
                object_type: MeasuredObjectType::Manifest,
                algorithm: SignatureAlgorithm::Ed25519,
            }],
            allow_unsigned_dev_mode: false,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet::new()
            .with_measurement(spec)
            .with_measurement(manifest)
            .with_envelope(env);
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
    }

    #[test]
    fn signature_from_untrusted_signer_denies() {
        let spec = spec_measurement();
        let manifest = manifest_measurement(&spec.digest);
        let env = SignedEnvelope::new(
            "manifest-envelope",
            vec![manifest.digest.clone()],
            "sha256:content",
        )
        .with_signature(SignatureEntry {
            signer_id: "untrusted-operator".into(),
            algorithm: SignatureAlgorithm::Ed25519,
            signature: "deadbeef".into(),
        });
        let policy = TrustPolicy {
            required_signatures: vec![SignatureRequirement {
                object_type: MeasuredObjectType::Manifest,
                algorithm: SignatureAlgorithm::Ed25519,
            }],
            accepted_signers: vec!["trusted-operator".into()],
            allow_unsigned_dev_mode: false,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet::new()
            .with_measurement(spec)
            .with_measurement(manifest)
            .with_envelope(env);
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
    }

    // ---- input-log integrity ----

    #[test]
    fn replay_without_log_integrity_denies_strict() {
        let policy = TrustPolicy {
            require_input_log_integrity_for_replay: true,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet {
            claims_replay: true,
            input_log_chain_verified: false,
            ..EvidenceSet::new()
        };
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
        assert!(decision.reasons.iter().any(|r| r.contains("input-log")));
    }

    #[test]
    fn replay_with_verified_log_allows() {
        let policy = TrustPolicy {
            require_input_log_integrity_for_replay: true,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet {
            claims_replay: true,
            input_log_chain_verified: true,
            ..EvidenceSet::new()
        };
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
    }

    // ---- degraded launch ----

    #[test]
    fn degraded_launch_denies_strict() {
        let policy = TrustPolicy {
            allow_degraded_trusted_launch: false,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet {
            degraded: true,
            ..EvidenceSet::new()
        };
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
    }

    #[test]
    fn degraded_launch_allows_permissive() {
        let policy = TrustPolicy::permissive();
        let evidence = EvidenceSet {
            degraded: true,
            ..EvidenceSet::new()
        };
        let decision = evaluate(&policy, &evidence);
        assert!(decision.is_allowed());
    }

    // ---- runtime snapshot restore ----

    #[test]
    fn runtime_snapshot_restore_denied_by_policy() {
        let policy = TrustPolicy {
            allow_runtime_snapshot_restore: false,
            ..TrustPolicy::permissive()
        };
        let evidence = EvidenceSet {
            is_runtime_snapshot_restore: true,
            ..EvidenceSet::new()
        };
        let decision = evaluate(&policy, &evidence);
        assert!(!decision.is_allowed());
    }

    // ---- evidence refs populated ----

    #[test]
    fn evidence_refs_populated_from_measurements() {
        let spec = spec_measurement();
        let digest = spec.digest.clone();
        let evidence = EvidenceSet::new().with_measurement(spec);
        let decision = evaluate(&TrustPolicy::permissive(), &evidence);
        assert!(decision.evidence_refs.contains(&digest));
    }
}
