//! Slice E acceptance tests for wasmos-authorization.

use async_trait::async_trait;
use wasmos_authorization::{
    Action, AllowAllProvider, AuthorizationDecision, AuthorizationError, AuthorizationProvider,
    AuthorizationRegistry, AuthorizationRequest, Decision, DenyAllProvider, Principal,
    ResourceReference,
};

/// Build a minimal `Principal` for tests. iam-types dropped the Default
/// derive because `PrincipalKind` has no obvious default variant; tests
/// pick `Service` explicitly.
fn test_principal() -> Principal {
    Principal {
        id: "test-subject".into(),
        kind: iam_types::PrincipalKind::Service,
        display_name: None,
        attributes: vec![],
    }
}

fn sample_request(kind: &str) -> AuthorizationRequest {
    AuthorizationRequest::new(
        test_principal(),
        Action::new("read"),
        ResourceReference::new(kind, "id-42"),
    )
}

#[tokio::test]
async fn test_allow_all_returns_allow() {
    let p = AllowAllProvider;
    let d = p.check(&sample_request("fhir/Patient")).await.unwrap();
    assert_eq!(d.decision, Decision::Allow);
    assert!(d.reason.is_none());
}

#[tokio::test]
async fn test_deny_all_returns_deny() {
    let p = DenyAllProvider;
    let d = p.check(&sample_request("fhir/Patient")).await.unwrap();
    assert_eq!(d.decision, Decision::Deny);
    assert!(d.reason.is_none());
}

/// Scoped provider that only claims `fhir/*` resources.
struct FhirDenyProvider;

#[async_trait]
impl AuthorizationProvider for FhirDenyProvider {
    fn matches(&self, req: &AuthorizationRequest) -> bool {
        req.resource.kind.starts_with("fhir/")
    }

    async fn check(
        &self,
        _req: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        Ok(AuthorizationDecision::deny())
    }
}

#[tokio::test]
async fn test_registry_dispatches_to_first_match() {
    let registry = AuthorizationRegistry::new(vec![
        Box::new(FhirDenyProvider),
        Box::new(AllowAllProvider),
    ]);

    // fhir kind -> matched by FhirDenyProvider -> Deny
    let d_fhir = registry.check(&sample_request("fhir/Patient")).await.unwrap();
    assert_eq!(d_fhir.decision, Decision::Deny);

    // vela kind -> FhirDenyProvider skips -> AllowAll fallback -> Allow
    let d_vela = registry.check(&sample_request("vela/project")).await.unwrap();
    assert_eq!(d_vela.decision, Decision::Allow);
}

/// Provider whose `check` always fails.
struct FailingProvider;

#[async_trait]
impl AuthorizationProvider for FailingProvider {
    async fn check(
        &self,
        _req: &AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        Err(AuthorizationError::ProviderUnavailable(
            "remote iam offline".into(),
        ))
    }
}

/// Design §29 invariant S6: authorization provider failure MUST NOT
/// collapse to Allow. The failure surfaces as `Err(...)`, never as
/// `Ok(AuthorizationDecision { decision: Allow, .. })`.
#[tokio::test]
async fn test_provider_error_does_not_become_allow() {
    let p = FailingProvider;
    let result = p.check(&sample_request("fhir/Patient")).await;
    assert!(result.is_err(), "provider Err MUST NOT become Ok(Allow)");
    match result {
        Err(AuthorizationError::ProviderUnavailable(msg)) => {
            assert!(msg.contains("remote iam offline"));
        }
        Err(other) => panic!("wrong error variant: {other}"),
        Ok(decision) => panic!(
            "provider failure collapsed to Ok({decision:?}) — violates S6"
        ),
    }

    // Registry-level guarantee: putting the failing provider FIRST
    // and an AllowAll fallback SECOND still surfaces the error rather
    // than falling through to Allow. First-match dispatch is
    // deliberate — Allow-fallback in the face of provider errors is
    // exactly what S6 forbids.
    let registry = AuthorizationRegistry::new(vec![
        Box::new(FailingProvider),
        Box::new(AllowAllProvider),
    ]);
    let result = registry.check(&sample_request("fhir/Patient")).await;
    assert!(
        result.is_err(),
        "registry MUST propagate provider Err, not fall through to Allow"
    );
}

/// No-match dispatch never becomes Allow either — it lands in
/// Indeterminate, which callers must still not treat as Allow.
#[tokio::test]
async fn test_registry_no_match_is_indeterminate_not_allow() {
    let registry: AuthorizationRegistry =
        AuthorizationRegistry::new(vec![Box::new(FhirDenyProvider)]);
    let d = registry.check(&sample_request("vela/project")).await.unwrap();
    assert_eq!(d.decision, Decision::Indeterminate);
    assert!(d.reason.is_some());
}
