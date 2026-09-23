//! FC-0029 §68 [`CredentialResolver`] — a resolver whose
//! completion is driven by a credential-verifier callback.
//!
//! Policy declares a requirement of kind `"credential"`; the
//! resolver hands the requirement off to a
//! [`CredentialVerifier`] the deployment configured; when the
//! verifier completes (asynchronously — an OIDC discovery
//! round-trip, an mTLS handshake, a SPIFFE-SVID validation), the
//! verifier drives
//! [`fc_authz_manager::AuthorizationRequestManager::submit_fact`]
//! with the verified value.
//!
//! # Why the resolver returns Pending
//!
//! The [`Resolver::resolve`] surface is synchronous; a
//! credential verifier that touches a network endpoint (an
//! OIDC issuer's JWKS endpoint, a CT-log verifier, a remote
//! attestation service) cannot honour the sync contract.
//! [`CredentialResolver`] therefore parks the requirement in
//! `Pending` and dispatches the verify job to the configured
//! [`CredentialVerifier::begin_verify`] hook, which returns
//! asynchronously and drives the submit-fact call itself.
//!
//! FC-0029 §26 idempotent-response-submission makes double-fire
//! safe when the verifier's completion path is at-least-once.
//!
//! # Configurable kind
//!
//! Default kind slug is `"credential"`; a deployment that
//! distinguishes OIDC / SPIFFE / mTLS resolvers registers them
//! under distinct slugs via [`CredentialResolver::with_kind`].
//!
//! # No-op default verifier
//!
//! The crate ships a [`NoopCredentialVerifier`] that logs
//! nothing and never completes — safe as a default when no
//! deployment-side verifier is wired yet. In that case the
//! requirement sits in `Pending` forever, which is the
//! correct fail-closed behaviour under §25 Invariant 7 (an
//! unverified credential MUST NOT be treated as valid).

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;

use fc_authz_request::{RequestId, Requirement};
use fc_resolver::{ResolutionStatus, Resolver, RetryPolicy};

/// The default kind slug the crate uses when constructed via
/// [`CredentialResolver::new`].
pub const DEFAULT_KIND: &str = "credential";

/// A hook the deployment supplies to verify credentials. The
/// resolver invokes `begin_verify` when it sees a requirement of
/// its kind; the hook runs the verification asynchronously and
/// drives the eventual `submit_fact` call itself.
///
/// The trait is `Send + Sync` because the resolver may be
/// registered under multiple manager instances across threads.
pub trait CredentialVerifier: Send + Sync {
    /// Start verifying a credential-carrying requirement. The
    /// hook returns immediately; the verification completes
    /// out-of-band and eventually drives `submit_fact`.
    fn begin_verify(&self, request_id: &RequestId, requirement: &Requirement);
}

/// A verifier that does nothing. Safe default when no real
/// verifier is wired: the requirement stays `Pending` forever,
/// which is the correct fail-closed behaviour under §25
/// Invariant 7.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopCredentialVerifier;

impl CredentialVerifier for NoopCredentialVerifier {
    fn begin_verify(&self, _request_id: &RequestId, _requirement: &Requirement) {
        // Intentionally empty — see crate module docs.
    }
}

/// FC-0029 §68 credential resolver. See the crate module docs.
#[derive(Clone)]
pub struct CredentialResolver {
    kind: String,
    verifier: Arc<dyn CredentialVerifier>,
}

impl std::fmt::Debug for CredentialResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialResolver")
            .field("kind", &self.kind)
            .field("verifier", &"<dyn CredentialVerifier>")
            .finish()
    }
}

impl CredentialResolver {
    /// Construct a resolver registered under [`DEFAULT_KIND`]
    /// with [`NoopCredentialVerifier`]. Useful for tests and
    /// as a placeholder before the deployment wires in its
    /// real verifier.
    pub fn new() -> Self {
        Self::with_kind_and_verifier(DEFAULT_KIND, Arc::new(NoopCredentialVerifier))
    }

    /// Construct a resolver registered under `kind` with
    /// [`NoopCredentialVerifier`].
    pub fn with_kind(kind: impl Into<String>) -> Self {
        Self::with_kind_and_verifier(kind, Arc::new(NoopCredentialVerifier))
    }

    /// Construct a resolver registered under `kind` with a
    /// caller-supplied verifier.
    pub fn with_kind_and_verifier(
        kind: impl Into<String>,
        verifier: Arc<dyn CredentialVerifier>,
    ) -> Self {
        Self {
            kind: kind.into(),
            verifier,
        }
    }
}

impl Default for CredentialResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver for CredentialResolver {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn retry_policy(&self) -> RetryPolicy {
        // The verifier's completion path is the retry — same as
        // ExternalResolver's shape.
        RetryPolicy::Signal
    }

    fn resolve(
        &self,
        request_id: &RequestId,
        requirement: &Requirement,
    ) -> ResolutionStatus {
        // Dispatch the verify job. The verifier drives the
        // eventual `submit_fact`; we only report Pending.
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

    fn cred_requirement() -> Requirement {
        Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "credential".into(),
            attribute: "cred.oidc.email-verified".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    /// Test verifier that records every `(request_id,
    /// requirement_id)` it was asked to verify.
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
    impl CredentialVerifier for RecordingVerifier {
        fn begin_verify(&self, request_id: &RequestId, requirement: &Requirement) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen
                .lock()
                .unwrap()
                .push((request_id.as_str().to_string(), requirement.id.as_str().to_string()));
        }
    }

    #[test]
    fn default_kind_is_credential() {
        assert_eq!(CredentialResolver::new().kind(), DEFAULT_KIND);
        assert_eq!(CredentialResolver::default().kind(), DEFAULT_KIND);
    }

    #[test]
    fn with_kind_overrides_slug() {
        assert_eq!(
            CredentialResolver::with_kind("credential.oidc").kind(),
            "credential.oidc"
        );
    }

    #[test]
    fn resolve_is_pending_and_calls_verifier_hook_once() {
        let verifier = RecordingVerifier::new();
        let r = CredentialResolver::with_kind_and_verifier(
            "credential.oidc",
            verifier.clone(),
        );
        let req = cred_requirement();
        assert_eq!(
            r.resolve(&RequestId::new("FC-42"), &req),
            ResolutionStatus::Pending
        );
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        let seen = verifier.seen.lock().unwrap().clone();
        assert_eq!(seen, vec![("FC-42".to_string(), "R1".to_string())]);
    }

    #[test]
    fn noop_verifier_never_completes_by_design() {
        // §25 Invariant 7 fail-closed shape: with the noop
        // verifier, resolve() still returns Pending — the
        // requirement will sit in Waiting forever until an
        // out-of-band actor overrides.
        let r = CredentialResolver::new();
        assert_eq!(
            r.resolve(&RequestId::new("FC-1"), &cred_requirement()),
            ResolutionStatus::Pending
        );
    }

    #[test]
    fn retry_policy_is_signal() {
        assert_eq!(
            CredentialResolver::new().retry_policy(),
            RetryPolicy::Signal
        );
    }

    #[test]
    fn verifier_hook_sees_full_requirement_details() {
        // Whatever the requirement carries — details,
        // target_principal, already-attached satisfied — the
        // verifier hook receives it verbatim. Downstream
        // verifiers extract what they need.
        struct SnapshotVerifier {
            captured: Mutex<Option<Requirement>>,
        }
        impl CredentialVerifier for SnapshotVerifier {
            fn begin_verify(&self, _req_id: &RequestId, req: &Requirement) {
                *self.captured.lock().unwrap() = Some(req.clone());
            }
        }
        let verifier = Arc::new(SnapshotVerifier {
            captured: Mutex::new(None),
        });
        let r = CredentialResolver::with_kind_and_verifier(
            "credential",
            verifier.clone(),
        );
        let mut req = cred_requirement();
        req.details = Some("verify at IdP".into());
        req.target_principal = Some("user:alice".into());
        req.satisfied = Some(SatisfiedValue::Boolean(false));
        r.resolve(&RequestId::new("FC-1"), &req);
        let captured = verifier.captured.lock().unwrap().clone().unwrap();
        assert_eq!(captured.details.as_deref(), Some("verify at IdP"));
        assert_eq!(captured.target_principal.as_deref(), Some("user:alice"));
        assert_eq!(captured.satisfied, Some(SatisfiedValue::Boolean(false)));
    }
}
