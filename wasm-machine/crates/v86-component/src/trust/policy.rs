//! Trust policy types and decision outputs — §9 of the design
//! doc.
//!
//! The trust component owns [`TrustPolicy`] and
//! [`TrustDecision`]; the control plane calls the evaluation
//! engine during validate/plan/launch/restore and applies the
//! resulting allow/warn/deny decision (§4.2 ownership lock-in).

use super::types::{
    DigestAlgorithm, MeasuredObjectType, SignatureAlgorithm, TrustOutcome,
};

// ----------------------------------------------------------------
// TrustPolicy
// ----------------------------------------------------------------

/// §19.3.3 — defines what evidence is required and how it is
/// evaluated for a given trust posture.
///
/// A default policy is fully permissive (dev/test mode): no
/// required signatures, any digest algorithm accepted, unsigned
/// snapshots and degraded launches allowed.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct TrustPolicy {
    /// Which object families require at least one valid signature.
    /// Empty means no signatures are required for any family.
    pub required_signatures: Vec<SignatureRequirement>,
    /// Signer identities trusted by this policy.  When non-empty,
    /// only signatures from these signers satisfy the
    /// `required_signatures` checks.  Empty means any signer is
    /// accepted (useful for dev/test).
    pub accepted_signers: Vec<String>,
    /// Digest algorithms accepted for measurement verification.
    /// Defaults to `[Sha256]`.
    pub allowed_digest_algorithms: Vec<DigestAlgorithm>,
    /// Whether the lineage chain from the current measurement
    /// back to the specification must be unbroken for the
    /// evaluation to pass.
    pub require_chain_continuity: bool,
    /// Whether input-log integrity chain is required for replay
    /// claims.  When `true`, a runtime snapshot that claims
    /// `ReplayableWithInputLog` must have a valid input-log root
    /// reference or the evaluation fails.
    pub require_input_log_integrity_for_replay: bool,
    /// Whether unsigned measurements are accepted in dev/test
    /// mode.  When `true`, the policy engine downgrades missing
    /// signatures from Deny to AllowWithWarnings.
    pub allow_unsigned_dev_mode: bool,
    /// Whether degraded-mode launches (missing optional devices,
    /// capability downgrades) are acceptable under this policy.
    pub allow_degraded_trusted_launch: bool,
    /// Whether restore from runtime snapshots is permitted at all.
    /// Some high-assurance deployments may restrict machines to
    /// boot-ready restores only.
    pub allow_runtime_snapshot_restore: bool,
}

impl Default for TrustPolicy {
    fn default() -> Self {
        Self {
            required_signatures: Vec::new(),
            accepted_signers: Vec::new(),
            allowed_digest_algorithms: vec![DigestAlgorithm::Sha256],
            require_chain_continuity: false,
            require_input_log_integrity_for_replay: false,
            allow_unsigned_dev_mode: true,
            allow_degraded_trusted_launch: true,
            allow_runtime_snapshot_restore: true,
        }
    }
}

impl TrustPolicy {
    /// Fully permissive dev/test policy.
    pub fn permissive() -> Self {
        Self::default()
    }

    /// Strict policy: require chain continuity, input-log
    /// integrity for replay, disallow unsigned and degraded
    /// launches.
    pub fn strict() -> Self {
        Self {
            required_signatures: Vec::new(),
            accepted_signers: Vec::new(),
            allowed_digest_algorithms: vec![DigestAlgorithm::Sha256],
            require_chain_continuity: true,
            require_input_log_integrity_for_replay: true,
            allow_unsigned_dev_mode: false,
            allow_degraded_trusted_launch: false,
            allow_runtime_snapshot_restore: true,
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// SignatureRequirement
// ----------------------------------------------------------------

/// Which object families require a valid signature under a
/// given [`TrustPolicy`].
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SignatureRequirement {
    pub object_type: MeasuredObjectType,
    pub algorithm: SignatureAlgorithm,
}

// ----------------------------------------------------------------
// TrustDecision
// ----------------------------------------------------------------

/// §19.3.4 — the machine-readable output of a trust policy
/// evaluation.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct TrustDecision {
    pub outcome: TrustOutcome,
    /// Structured reasons explaining the outcome.
    pub reasons: Vec<String>,
    /// Non-fatal observations that don't change the outcome but
    /// should be surfaced in diagnostics.
    pub warnings: Vec<String>,
    /// Digest refs of the evidence objects that were evaluated.
    pub evidence_refs: Vec<String>,
}

impl TrustDecision {
    pub fn allow() -> Self {
        Self {
            outcome: TrustOutcome::Allow,
            reasons: Vec::new(),
            warnings: Vec::new(),
            evidence_refs: Vec::new(),
        }
    }

    pub fn deny(reason: impl Into<String>) -> Self {
        Self {
            outcome: TrustOutcome::Deny,
            reasons: vec![reason.into()],
            warnings: Vec::new(),
            evidence_refs: Vec::new(),
        }
    }

    pub fn with_warning(mut self, w: impl Into<String>) -> Self {
        self.warnings.push(w.into());
        if self.outcome == TrustOutcome::Allow {
            self.outcome = TrustOutcome::AllowWithWarnings;
        }
        self
    }

    pub fn with_reason(mut self, r: impl Into<String>) -> Self {
        self.reasons.push(r.into());
        self
    }

    pub fn with_evidence(mut self, digest_ref: impl Into<String>) -> Self {
        self.evidence_refs.push(digest_ref.into());
        self
    }

    pub fn is_allowed(&self) -> bool {
        self.outcome.is_allowed()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_permissive() {
        let p = TrustPolicy::default();
        assert!(p.allow_unsigned_dev_mode);
        assert!(p.allow_degraded_trusted_launch);
        assert!(p.allow_runtime_snapshot_restore);
        assert!(!p.require_chain_continuity);
        assert!(!p.require_input_log_integrity_for_replay);
        assert!(p.required_signatures.is_empty());
    }

    #[test]
    fn strict_policy_locks_down() {
        let p = TrustPolicy::strict();
        assert!(!p.allow_unsigned_dev_mode);
        assert!(!p.allow_degraded_trusted_launch);
        assert!(p.require_chain_continuity);
        assert!(p.require_input_log_integrity_for_replay);
    }

    #[test]
    fn trust_decision_allow_is_allowed() {
        let d = TrustDecision::allow();
        assert!(d.is_allowed());
        assert_eq!(d.outcome, TrustOutcome::Allow);
    }

    #[test]
    fn trust_decision_deny_is_not_allowed() {
        let d = TrustDecision::deny("missing signature");
        assert!(!d.is_allowed());
        assert_eq!(d.reasons.len(), 1);
        assert!(d.reasons[0].contains("missing signature"));
    }

    #[test]
    fn trust_decision_warning_upgrades_outcome() {
        let d = TrustDecision::allow().with_warning("unsigned manifest");
        assert_eq!(d.outcome, TrustOutcome::AllowWithWarnings);
        assert!(d.is_allowed());
    }

    #[test]
    fn trust_decision_deny_stays_deny_on_warning() {
        let d = TrustDecision::deny("bad chain")
            .with_warning("also unsigned");
        assert_eq!(d.outcome, TrustOutcome::Deny);
        assert!(!d.is_allowed());
    }

    #[test]
    fn trust_policy_json_roundtrip() {
        let p = TrustPolicy::strict();
        let json = p.to_json().unwrap();
        let parsed = TrustPolicy::from_json(&json).unwrap();
        assert_eq!(parsed, p);
    }

    #[test]
    fn trust_decision_json_roundtrip() {
        let d = TrustDecision::allow()
            .with_warning("unsigned")
            .with_evidence("sha256:aaa");
        let json = d.to_json().unwrap();
        let parsed = TrustDecision::from_json(&json).unwrap();
        assert_eq!(parsed, d);
    }

    #[test]
    fn signature_requirement_serde() {
        let req = SignatureRequirement {
            object_type: MeasuredObjectType::Manifest,
            algorithm: SignatureAlgorithm::Ed25519,
        };
        let json = serde_json::to_string(&req).unwrap();
        let parsed: SignatureRequirement = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, req);
    }
}
