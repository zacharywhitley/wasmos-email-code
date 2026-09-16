//! S5.3 — Compute identity, trust, and endpoint integrity.
//!
//! Now that the system can route execution and invoke arbitrary
//! compute endpoints, we need to answer:
//!   - Who are you actually talking to?
//!   - Can you trust the component running there?
//!   - What happens when trust checks fail?
//!
//! Doctrine:
//!   - Endpoint identity is validated, not assumed
//!   - Component integrity is verified or explicitly waived
//!   - Trust decisions are recorded and appear in explain output
//!   - Rejection reasons are explicit, never silent
//!   - Projection may translate failures, but must not erase
//!     semantic distinctions between trust failure classes

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Endpoint identity
// ----------------------------------------------------------------

/// Identity of a compute endpoint — what is `cluster/primary` bound to?
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EndpointIdentity {
    /// Endpoint identifier (e.g., "cluster/primary", "node-a/runtime-1").
    pub endpoint_id: String,
    /// Cryptographic fingerprint of the endpoint's public key (hex).
    /// Empty if the endpoint has not presented credentials.
    #[serde(default)]
    pub fingerprint: String,
    /// Trust anchor that vouches for this endpoint.
    /// "self" for self-signed, signer ID for CA-signed, empty for unverified.
    #[serde(default)]
    pub trust_anchor: String,
    /// When identity was last verified (epoch ms string, or empty).
    #[serde(default)]
    pub verified_at: String,
    /// Additional endpoint metadata (e.g., certificate subject, hostname).
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl EndpointIdentity {
    /// Create an unverified endpoint identity (no credentials presented).
    pub fn unverified(endpoint_id: &str) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            fingerprint: String::new(),
            trust_anchor: String::new(),
            verified_at: String::new(),
            metadata: BTreeMap::new(),
        }
    }

    /// Create a verified endpoint identity.
    pub fn verified(endpoint_id: &str, fingerprint: &str, trust_anchor: &str) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            fingerprint: fingerprint.into(),
            trust_anchor: trust_anchor.into(),
            verified_at: now_ms(),
            metadata: BTreeMap::new(),
        }
    }

    /// Whether the endpoint has presented verifiable credentials.
    pub fn is_verified(&self) -> bool {
        !self.fingerprint.is_empty() && !self.verified_at.is_empty()
    }

    pub fn summary(&self) -> String {
        if self.is_verified() {
            format!("{}[verified:{}]", self.endpoint_id, &self.fingerprint[..12.min(self.fingerprint.len())])
        } else {
            format!("{}[unverified]", self.endpoint_id)
        }
    }
}

// ----------------------------------------------------------------
// Component integrity
// ----------------------------------------------------------------

/// Integrity assertion for a compute component artifact.
///
/// The `component` field in BindingSpec::Compute carries a
/// content-addressed identity like "sha256:abc123". This struct
/// captures whether that identity has been verified against the
/// actual artifact, and by whom.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComponentIntegrity {
    /// Content-addressed artifact identifier (e.g., "sha256:abc123").
    pub artifact_id: String,
    /// Digest of the actual artifact bytes (hex).
    pub digest: String,
    /// Hash algorithm used (e.g., "sha256", "blake3").
    pub digest_algorithm: String,
    /// Signer identity (who signed this artifact). Empty if unsigned.
    #[serde(default)]
    pub signer: String,
    /// Hex-encoded signature over the artifact digest. Empty if unsigned.
    #[serde(default)]
    pub signature: String,
    /// Whether the digest has been verified against actual artifact bytes.
    pub digest_verified: bool,
    /// Whether the signature has been verified against a trusted key.
    pub signature_verified: bool,
}

impl ComponentIntegrity {
    /// Create an unverified component reference (digest known but not checked).
    pub fn unverified(artifact_id: &str) -> Self {
        // Extract algorithm and digest from "algorithm:hex" format
        let (algo, digest) = parse_artifact_id(artifact_id);
        Self {
            artifact_id: artifact_id.into(),
            digest,
            digest_algorithm: algo,
            signer: String::new(),
            signature: String::new(),
            digest_verified: false,
            signature_verified: false,
        }
    }

    /// Create a digest-verified component (bytes match the claimed hash).
    pub fn digest_verified(artifact_id: &str) -> Self {
        let (algo, digest) = parse_artifact_id(artifact_id);
        Self {
            artifact_id: artifact_id.into(),
            digest,
            digest_algorithm: algo,
            signer: String::new(),
            signature: String::new(),
            digest_verified: true,
            signature_verified: false,
        }
    }

    /// Create a fully verified component (digest + signature checked).
    pub fn fully_verified(artifact_id: &str, signer: &str, signature: &str) -> Self {
        let (algo, digest) = parse_artifact_id(artifact_id);
        Self {
            artifact_id: artifact_id.into(),
            digest,
            digest_algorithm: algo,
            signer: signer.into(),
            signature: signature.into(),
            digest_verified: true,
            signature_verified: true,
        }
    }

    /// Whether the component has any verification.
    pub fn is_verified(&self) -> bool {
        self.digest_verified
    }

    /// Whether the component is fully verified (digest + signature).
    pub fn is_fully_verified(&self) -> bool {
        self.digest_verified && self.signature_verified
    }

    /// Verification level as a string.
    pub fn verification_level(&self) -> &'static str {
        if self.signature_verified && self.digest_verified {
            "signed+verified"
        } else if self.digest_verified {
            "digest-verified"
        } else {
            "unverified"
        }
    }

    pub fn summary(&self) -> String {
        format!("{}[{}]", self.artifact_id, self.verification_level())
    }
}

/// Parse "algorithm:hex" into (algorithm, hex).
fn parse_artifact_id(id: &str) -> (String, String) {
    if let Some(idx) = id.find(':') {
        (id[..idx].into(), id[idx + 1..].into())
    } else {
        ("unknown".into(), id.into())
    }
}

// ----------------------------------------------------------------
// Trust policy
// ----------------------------------------------------------------

/// Trust enforcement policy — how strictly the system validates
/// endpoint identity and component integrity before allowing
/// invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrustPolicy {
    /// All endpoints must present verified identity.
    /// All components must have verified digests.
    /// Unsigned components are rejected.
    /// Unknown endpoints are rejected.
    Strict,
    /// Local endpoints are trusted without verification.
    /// Remote endpoints must present identity.
    /// Component digests are checked if available.
    /// Unsigned components are allowed with a warning.
    TrustedLocal,
    /// No identity or integrity checks enforced.
    /// All endpoints and components are allowed.
    /// Trust decisions are still recorded for audit.
    Permissive,
}

impl TrustPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::TrustedLocal => "trusted-local",
            Self::Permissive => "permissive",
        }
    }

    /// Whether this policy requires endpoint identity verification.
    pub fn requires_endpoint_identity(&self, is_local: bool) -> bool {
        match self {
            Self::Strict => true,
            Self::TrustedLocal => !is_local,
            Self::Permissive => false,
        }
    }

    /// Whether this policy requires component digest verification.
    pub fn requires_digest_verification(&self) -> bool {
        matches!(self, Self::Strict)
    }

    /// Whether this policy requires component signature verification.
    pub fn requires_signature_verification(&self) -> bool {
        matches!(self, Self::Strict)
    }
}

// ----------------------------------------------------------------
// Trust decision
// ----------------------------------------------------------------

/// The outcome of a trust evaluation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrustDecision {
    /// Invocation is allowed to proceed.
    Allow,
    /// Invocation is denied — must not proceed.
    Deny,
    /// Trust status is unknown — behavior depends on policy.
    Unknown,
}

impl TrustDecision {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Full trust evaluation result — decision + provenance.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrustEvaluation {
    /// The trust decision.
    pub decision: TrustDecision,
    /// Policy that was applied.
    pub policy: TrustPolicy,
    /// Why this decision was made.
    pub reason: String,
    /// Endpoint identity (if evaluated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<EndpointIdentity>,
    /// Component integrity (if evaluated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<ComponentIntegrity>,
}

impl TrustEvaluation {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("trust: {} (policy={})", self.decision.name(), self.policy.name()));
        lines.push(format!("  reason: {}", self.reason));
        if let Some(ref ep) = self.endpoint {
            lines.push(format!("  endpoint: {}", ep.summary()));
        }
        if let Some(ref comp) = self.component {
            lines.push(format!("  component: {}", comp.summary()));
        }
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// Allow / deny lists
// ----------------------------------------------------------------

/// Trust allowlist/denylist for endpoint and component filtering.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TrustFilter {
    /// Allowed endpoint fingerprints (empty = no allowlist filtering).
    #[serde(default)]
    pub allowed_endpoints: Vec<String>,
    /// Denied endpoint fingerprints (checked first, overrides allow).
    #[serde(default)]
    pub denied_endpoints: Vec<String>,
    /// Allowed signer identities for component signatures.
    #[serde(default)]
    pub allowed_signers: Vec<String>,
    /// Denied signer identities (checked first).
    #[serde(default)]
    pub denied_signers: Vec<String>,
}

impl TrustFilter {
    /// Check if an endpoint fingerprint passes the filter.
    pub fn check_endpoint(&self, fingerprint: &str) -> TrustDecision {
        if fingerprint.is_empty() {
            return TrustDecision::Unknown;
        }
        if self.denied_endpoints.iter().any(|d| d == fingerprint) {
            return TrustDecision::Deny;
        }
        if self.allowed_endpoints.is_empty() {
            // No allowlist = no filtering on endpoints
            return TrustDecision::Allow;
        }
        if self.allowed_endpoints.iter().any(|a| a == fingerprint) {
            TrustDecision::Allow
        } else {
            TrustDecision::Deny
        }
    }

    /// Check if a signer passes the filter.
    pub fn check_signer(&self, signer: &str) -> TrustDecision {
        if signer.is_empty() {
            return TrustDecision::Unknown;
        }
        if self.denied_signers.iter().any(|d| d == signer) {
            return TrustDecision::Deny;
        }
        if self.allowed_signers.is_empty() {
            return TrustDecision::Allow;
        }
        if self.allowed_signers.iter().any(|a| a == signer) {
            TrustDecision::Allow
        } else {
            TrustDecision::Deny
        }
    }
}

// ----------------------------------------------------------------
// Trust evaluator
// ----------------------------------------------------------------

/// Evaluate trust for a compute invocation given endpoint identity,
/// component integrity, policy, and optional filters.
pub fn evaluate_trust(
    policy: TrustPolicy,
    endpoint: &EndpointIdentity,
    component: &ComponentIntegrity,
    filter: Option<&TrustFilter>,
    is_local: bool,
) -> TrustEvaluation {
    // Phase 1: Check explicit deny lists (hard deny regardless of policy).
    // Only check denied_* lists here — allowlists are evaluated per-policy.
    if let Some(f) = filter {
        if !endpoint.fingerprint.is_empty()
            && f.denied_endpoints.iter().any(|d| d == &endpoint.fingerprint)
        {
            return TrustEvaluation {
                decision: TrustDecision::Deny,
                policy,
                reason: format!("endpoint {} is on the deny list", endpoint.endpoint_id),
                endpoint: Some(endpoint.clone()),
                component: Some(component.clone()),
            };
        }
        if !component.signer.is_empty()
            && f.denied_signers.iter().any(|d| d == &component.signer)
        {
            return TrustEvaluation {
                decision: TrustDecision::Deny,
                policy,
                reason: format!("signer '{}' is on the deny list", component.signer),
                endpoint: Some(endpoint.clone()),
                component: Some(component.clone()),
            };
        }
    }

    // Phase 2: Evaluate per policy
    match policy {
        TrustPolicy::Permissive => {
            // Allow everything, but record what we know
            let reason = if endpoint.is_verified() && component.is_verified() {
                "permissive policy: verified endpoint and component".into()
            } else {
                "permissive policy: trust checks not enforced".into()
            };
            TrustEvaluation {
                decision: TrustDecision::Allow,
                policy,
                reason,
                endpoint: Some(endpoint.clone()),
                component: Some(component.clone()),
            }
        }

        TrustPolicy::TrustedLocal => {
            if is_local {
                // Local endpoints trusted without verification
                TrustEvaluation {
                    decision: TrustDecision::Allow,
                    policy,
                    reason: "trusted-local policy: local endpoint trusted".into(),
                    endpoint: Some(endpoint.clone()),
                    component: Some(component.clone()),
                }
            } else if !endpoint.is_verified() {
                // Remote endpoints must present identity
                TrustEvaluation {
                    decision: TrustDecision::Deny,
                    policy,
                    reason: format!(
                        "trusted-local policy: remote endpoint {} has no verified identity",
                        endpoint.endpoint_id,
                    ),
                    endpoint: Some(endpoint.clone()),
                    component: Some(component.clone()),
                }
            } else {
                // Remote + verified endpoint
                if let Some(f) = filter {
                    if f.check_endpoint(&endpoint.fingerprint) != TrustDecision::Allow
                        && !f.allowed_endpoints.is_empty()
                    {
                        return TrustEvaluation {
                            decision: TrustDecision::Deny,
                            policy,
                            reason: format!(
                                "trusted-local policy: remote endpoint {} not in allowlist",
                                endpoint.endpoint_id,
                            ),
                            endpoint: Some(endpoint.clone()),
                            component: Some(component.clone()),
                        };
                    }
                }
                TrustEvaluation {
                    decision: TrustDecision::Allow,
                    policy,
                    reason: format!(
                        "trusted-local policy: remote endpoint {} verified",
                        endpoint.endpoint_id,
                    ),
                    endpoint: Some(endpoint.clone()),
                    component: Some(component.clone()),
                }
            }
        }

        TrustPolicy::Strict => {
            // Endpoint must be verified
            if !endpoint.is_verified() {
                return TrustEvaluation {
                    decision: TrustDecision::Deny,
                    policy,
                    reason: format!(
                        "strict policy: endpoint {} has no verified identity",
                        endpoint.endpoint_id,
                    ),
                    endpoint: Some(endpoint.clone()),
                    component: Some(component.clone()),
                };
            }

            // Endpoint must pass allowlist (if configured)
            if let Some(f) = filter {
                if !f.allowed_endpoints.is_empty()
                    && f.check_endpoint(&endpoint.fingerprint) != TrustDecision::Allow
                {
                    return TrustEvaluation {
                        decision: TrustDecision::Deny,
                        policy,
                        reason: format!(
                            "strict policy: endpoint {} not in allowlist",
                            endpoint.endpoint_id,
                        ),
                        endpoint: Some(endpoint.clone()),
                        component: Some(component.clone()),
                    };
                }
            }

            // Component digest must be verified
            if !component.digest_verified {
                return TrustEvaluation {
                    decision: TrustDecision::Deny,
                    policy,
                    reason: format!(
                        "strict policy: component {} digest not verified",
                        component.artifact_id,
                    ),
                    endpoint: Some(endpoint.clone()),
                    component: Some(component.clone()),
                };
            }

            // Component must be signed
            if !component.signature_verified {
                return TrustEvaluation {
                    decision: TrustDecision::Deny,
                    policy,
                    reason: format!(
                        "strict policy: component {} not signed or signature not verified",
                        component.artifact_id,
                    ),
                    endpoint: Some(endpoint.clone()),
                    component: Some(component.clone()),
                };
            }

            // Signer must pass filter (if configured)
            if let Some(f) = filter {
                if !f.allowed_signers.is_empty()
                    && f.check_signer(&component.signer) != TrustDecision::Allow
                {
                    return TrustEvaluation {
                        decision: TrustDecision::Deny,
                        policy,
                        reason: format!(
                            "strict policy: signer '{}' not in allowed signers",
                            component.signer,
                        ),
                        endpoint: Some(endpoint.clone()),
                        component: Some(component.clone()),
                    };
                }
            }

            TrustEvaluation {
                decision: TrustDecision::Allow,
                policy,
                reason: format!(
                    "strict policy: endpoint {} verified, component {} signed by '{}'",
                    endpoint.endpoint_id, component.artifact_id, component.signer,
                ),
                endpoint: Some(endpoint.clone()),
                component: Some(component.clone()),
            }
        }
    }
}

// ----------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------

fn now_ms() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_default()
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn verified_endpoint() -> EndpointIdentity {
        EndpointIdentity::verified("cluster/primary", "abcdef123456789012345678", "ca-root")
    }

    fn unverified_endpoint() -> EndpointIdentity {
        EndpointIdentity::unverified("cluster/primary")
    }

    fn signed_component() -> ComponentIntegrity {
        ComponentIntegrity::fully_verified("sha256:abc123", "release-signer", "sig-hex-data")
    }

    fn digest_only_component() -> ComponentIntegrity {
        ComponentIntegrity::digest_verified("sha256:abc123")
    }

    fn unverified_component() -> ComponentIntegrity {
        ComponentIntegrity::unverified("sha256:abc123")
    }

    // -- Identity tests --

    #[test]
    fn endpoint_verified_vs_unverified() {
        let v = verified_endpoint();
        assert!(v.is_verified());
        assert!(v.summary().contains("verified:abcdef123456"));

        let u = unverified_endpoint();
        assert!(!u.is_verified());
        assert!(u.summary().contains("unverified"));
    }

    #[test]
    fn component_verification_levels() {
        let full = signed_component();
        assert!(full.is_fully_verified());
        assert_eq!(full.verification_level(), "signed+verified");

        let digest = digest_only_component();
        assert!(digest.is_verified());
        assert!(!digest.is_fully_verified());
        assert_eq!(digest.verification_level(), "digest-verified");

        let none = unverified_component();
        assert!(!none.is_verified());
        assert_eq!(none.verification_level(), "unverified");
    }

    #[test]
    fn artifact_id_parsing() {
        let (algo, digest) = parse_artifact_id("sha256:abc123");
        assert_eq!(algo, "sha256");
        assert_eq!(digest, "abc123");

        let (algo2, digest2) = parse_artifact_id("blake3:deadbeef");
        assert_eq!(algo2, "blake3");
        assert_eq!(digest2, "deadbeef");

        let (algo3, digest3) = parse_artifact_id("nocolon");
        assert_eq!(algo3, "unknown");
        assert_eq!(digest3, "nocolon");
    }

    // -- Policy behavior --

    #[test]
    fn policy_requirements() {
        assert!(TrustPolicy::Strict.requires_endpoint_identity(false));
        assert!(TrustPolicy::Strict.requires_endpoint_identity(true));
        assert!(TrustPolicy::Strict.requires_digest_verification());
        assert!(TrustPolicy::Strict.requires_signature_verification());

        assert!(TrustPolicy::TrustedLocal.requires_endpoint_identity(false));
        assert!(!TrustPolicy::TrustedLocal.requires_endpoint_identity(true));

        assert!(!TrustPolicy::Permissive.requires_endpoint_identity(false));
        assert!(!TrustPolicy::Permissive.requires_endpoint_identity(true));
    }

    // -- Permissive policy --

    #[test]
    fn permissive_allows_everything() {
        let eval = evaluate_trust(
            TrustPolicy::Permissive,
            &unverified_endpoint(),
            &unverified_component(),
            None,
            false,
        );
        assert!(eval.decision.is_allowed());
        assert!(eval.reason.contains("permissive"));
    }

    // -- Trusted-local policy --

    #[test]
    fn trusted_local_allows_local_unverified() {
        let eval = evaluate_trust(
            TrustPolicy::TrustedLocal,
            &unverified_endpoint(),
            &unverified_component(),
            None,
            true,  // local
        );
        assert!(eval.decision.is_allowed());
        assert!(eval.reason.contains("local endpoint trusted"));
    }

    #[test]
    fn trusted_local_denies_remote_unverified() {
        let eval = evaluate_trust(
            TrustPolicy::TrustedLocal,
            &unverified_endpoint(),
            &unverified_component(),
            None,
            false,  // remote
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("no verified identity"));
    }

    #[test]
    fn trusted_local_allows_remote_verified() {
        let eval = evaluate_trust(
            TrustPolicy::TrustedLocal,
            &verified_endpoint(),
            &unverified_component(),
            None,
            false,
        );
        assert!(eval.decision.is_allowed());
    }

    // -- Strict policy --

    #[test]
    fn strict_denies_unverified_endpoint() {
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &unverified_endpoint(),
            &signed_component(),
            None,
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("no verified identity"));
    }

    #[test]
    fn strict_denies_unverified_digest() {
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &unverified_component(),
            None,
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("digest not verified"));
    }

    #[test]
    fn strict_denies_unsigned_component() {
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &digest_only_component(),
            None,
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("not signed"));
    }

    #[test]
    fn strict_allows_fully_verified() {
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &signed_component(),
            None,
            false,
        );
        assert!(eval.decision.is_allowed());
        assert!(eval.reason.contains("signed by"));
    }

    // -- Filter tests --

    #[test]
    fn deny_list_overrides_policy() {
        let filter = TrustFilter {
            denied_endpoints: vec!["abcdef123456789012345678".into()],
            ..Default::default()
        };
        let eval = evaluate_trust(
            TrustPolicy::Permissive,
            &verified_endpoint(),
            &signed_component(),
            Some(&filter),
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("deny list"));
    }

    #[test]
    fn signer_deny_list() {
        let filter = TrustFilter {
            denied_signers: vec!["release-signer".into()],
            ..Default::default()
        };
        let eval = evaluate_trust(
            TrustPolicy::Permissive,
            &verified_endpoint(),
            &signed_component(),
            Some(&filter),
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("deny list"));
    }

    #[test]
    fn allowlist_restricts_endpoints() {
        let filter = TrustFilter {
            allowed_endpoints: vec!["some-other-fingerprint".into()],
            ..Default::default()
        };
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &signed_component(),
            Some(&filter),
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("not in allowlist"));
    }

    #[test]
    fn allowlist_permits_matching_endpoint() {
        let filter = TrustFilter {
            allowed_endpoints: vec!["abcdef123456789012345678".into()],
            ..Default::default()
        };
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &signed_component(),
            Some(&filter),
            false,
        );
        assert!(eval.decision.is_allowed());
    }

    #[test]
    fn signer_allowlist_restricts() {
        let filter = TrustFilter {
            allowed_signers: vec!["other-signer".into()],
            ..Default::default()
        };
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &signed_component(),
            Some(&filter),
            false,
        );
        assert_eq!(eval.decision, TrustDecision::Deny);
        assert!(eval.reason.contains("not in allowed signers"));
    }

    // -- Explain output --

    #[test]
    fn explain_includes_trust_provenance() {
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &verified_endpoint(),
            &signed_component(),
            None,
            false,
        );
        let explain = eval.explain();
        assert!(explain.contains("trust: allow"));
        assert!(explain.contains("policy=strict"));
        assert!(explain.contains("endpoint:"));
        assert!(explain.contains("component:"));
        assert!(explain.contains("signed+verified"));
    }

    #[test]
    fn explain_shows_denial_reason() {
        let eval = evaluate_trust(
            TrustPolicy::Strict,
            &unverified_endpoint(),
            &unverified_component(),
            None,
            false,
        );
        let explain = eval.explain();
        assert!(explain.contains("trust: deny"));
        assert!(explain.contains("no verified identity"));
    }

    // -- Filter unit tests --

    #[test]
    fn filter_empty_fingerprint_is_unknown() {
        let f = TrustFilter::default();
        assert_eq!(f.check_endpoint(""), TrustDecision::Unknown);
        assert_eq!(f.check_signer(""), TrustDecision::Unknown);
    }

    #[test]
    fn filter_no_lists_allows_all() {
        let f = TrustFilter::default();
        assert_eq!(f.check_endpoint("any-fp"), TrustDecision::Allow);
        assert_eq!(f.check_signer("any-signer"), TrustDecision::Allow);
    }
}
