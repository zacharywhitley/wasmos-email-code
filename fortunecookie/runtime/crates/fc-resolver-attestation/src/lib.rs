//! FC-0029 §68 [`AttestationResolver`] — a resolver whose
//! completion is driven by an attestation-verifier callback.
//!
//! Policy declares a requirement of kind `"attestation"`; the
//! resolver hands the requirement off to an
//! [`AttestationVerifier`] the deployment configured; when the
//! verifier completes (a TPM PCR check, a TEE remote-attestation
//! round-trip, a nested-attestation manifest verification), the
//! verifier drives
//! [`fc_authz_manager::AuthorizationRequestManager::submit_fact`]
//! with the verified value.
//!
//! Shape mirrors [`fc_resolver_credential::CredentialResolver`]:
//! Pending-then-Signal, verifier hook, noop default, fail-closed
//! by construction (§25 Invariant 7 — an unverified attestation
//! MUST NOT be treated as valid).
//!
//! Distinct from the credential resolver because §68 pins the
//! two as separate resolver kinds — an operator can allow-list
//! one but not the other.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;

use fc_authz_request::{RequestId, Requirement};
use fc_resolver::{ResolutionStatus, Resolver, RetryPolicy};

/// The default kind slug the crate uses when constructed via
/// [`AttestationResolver::new`].
pub const DEFAULT_KIND: &str = "attestation";

/// A hook the deployment supplies to verify an attestation. The
/// resolver invokes `begin_verify` when it sees a requirement of
/// its kind; the hook runs the verification asynchronously and
/// drives the eventual `submit_fact` call itself.
///
/// The trait is `Send + Sync` because the resolver may be
/// registered under multiple manager instances across threads.
pub trait AttestationVerifier: Send + Sync {
    /// Start verifying an attestation-carrying requirement. The
    /// hook returns immediately; the verification completes
    /// out-of-band and eventually drives `submit_fact`.
    fn begin_verify(&self, request_id: &RequestId, requirement: &Requirement);
}

/// A verifier that does nothing. Safe default when no real
/// verifier is wired: the requirement stays `Pending` forever,
/// which is the correct fail-closed behaviour under §25
/// Invariant 7.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopAttestationVerifier;

impl AttestationVerifier for NoopAttestationVerifier {
    fn begin_verify(&self, _request_id: &RequestId, _requirement: &Requirement) {
        // Intentionally empty — see crate module docs.
    }
}

/// FC-0029 §68 attestation resolver.
#[derive(Clone)]
pub struct AttestationResolver {
    kind: String,
    verifier: Arc<dyn AttestationVerifier>,
}

impl std::fmt::Debug for AttestationResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttestationResolver")
            .field("kind", &self.kind)
            .field("verifier", &"<dyn AttestationVerifier>")
            .finish()
    }
}

impl AttestationResolver {
    /// Construct a resolver registered under [`DEFAULT_KIND`]
    /// with [`NoopAttestationVerifier`].
    pub fn new() -> Self {
        Self::with_kind_and_verifier(DEFAULT_KIND, Arc::new(NoopAttestationVerifier))
    }

    /// Construct a resolver registered under `kind` with
    /// [`NoopAttestationVerifier`].
    pub fn with_kind(kind: impl Into<String>) -> Self {
        Self::with_kind_and_verifier(kind, Arc::new(NoopAttestationVerifier))
    }

    /// Construct a resolver registered under `kind` with a
    /// caller-supplied verifier.
    pub fn with_kind_and_verifier(
        kind: impl Into<String>,
        verifier: Arc<dyn AttestationVerifier>,
    ) -> Self {
        Self {
            kind: kind.into(),
            verifier,
        }
    }
}

impl Default for AttestationResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver for AttestationResolver {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Signal
    }

    fn resolve(
        &self,
        request_id: &RequestId,
        requirement: &Requirement,
    ) -> ResolutionStatus {
        self.verifier.begin_verify(request_id, requirement);
        ResolutionStatus::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::{RequirementId, SatisfiedValue};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn att_requirement() -> Requirement {
        Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "attestation".into(),
            attribute: "att.tpm.pcr-0".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    struct RecordingVerifier {
        seen: Mutex<Vec<(String, String)>>,
        calls: AtomicUsize,
    }
    impl RecordingVerifier {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                seen: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            })
        }
    }
    impl AttestationVerifier for RecordingVerifier {
        fn begin_verify(&self, request_id: &RequestId, requirement: &Requirement) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen
                .lock()
                .unwrap()
                .push((request_id.as_str().to_string(), requirement.id.as_str().to_string()));
        }
    }

    #[test]
    fn default_kind_is_attestation() {
        assert_eq!(AttestationResolver::new().kind(), DEFAULT_KIND);
        assert_eq!(AttestationResolver::default().kind(), DEFAULT_KIND);
    }

    #[test]
    fn with_kind_overrides_slug() {
        assert_eq!(
            AttestationResolver::with_kind("attestation.tpm").kind(),
            "attestation.tpm"
        );
    }

    #[test]
    fn resolve_is_pending_and_calls_verifier_hook_once() {
        let verifier = RecordingVerifier::new();
        let r = AttestationResolver::with_kind_and_verifier(
            "attestation.tpm",
            verifier.clone(),
        );
        assert_eq!(
            r.resolve(&RequestId::new("FC-7"), &att_requirement()),
            ResolutionStatus::Pending
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        let seen = verifier.seen.lock().unwrap().clone();
        assert_eq!(seen, vec![("FC-7".to_string(), "R1".to_string())]);
    }

    #[test]
    fn noop_verifier_never_completes_by_design() {
        let r = AttestationResolver::new();
        assert_eq!(
            r.resolve(&RequestId::new("FC-1"), &att_requirement()),
            ResolutionStatus::Pending
        );
    }

    #[test]
    fn retry_policy_is_signal() {
        assert_eq!(
            AttestationResolver::new().retry_policy(),
            RetryPolicy::Signal
        );
    }

    #[test]
    fn verifier_hook_sees_full_requirement_details() {
        struct SnapshotVerifier {
            captured: Mutex<Option<Requirement>>,
        }
        impl AttestationVerifier for SnapshotVerifier {
            fn begin_verify(&self, _req_id: &RequestId, req: &Requirement) {
                *self.captured.lock().unwrap() = Some(req.clone());
            }
        }
        let verifier = Arc::new(SnapshotVerifier {
            captured: Mutex::new(None),
        });
        let r = AttestationResolver::with_kind_and_verifier(
            "attestation",
            verifier.clone(),
        );
        let mut req = att_requirement();
        req.details = Some("PCR 0 must match".into());
        req.target_principal = Some("device:tpm-42".into());
        req.satisfied = Some(SatisfiedValue::Boolean(false));
        r.resolve(&RequestId::new("FC-1"), &req);
        let captured = verifier.captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.details.as_deref(), Some("PCR 0 must match"));
        assert_eq!(captured.target_principal.as_deref(), Some("device:tpm-42"));
        assert_eq!(captured.satisfied, Some(SatisfiedValue::Boolean(false)));
    }
}
