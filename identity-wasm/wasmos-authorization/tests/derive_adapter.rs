//! Slice E.a acceptance tests — DeriveAdapter bridges the WIT-shape
//! `derive(principal) → capabilities` boundary onto the Rust §18
//! `check(request) → decision` trait.

use async_trait::async_trait;

use wasmos_authorization::{
    Action, AuthorizationError, AuthorizationProvider, AuthorizationRequest, Capability,
    CapabilityDeriver, Decision, DeriveAdapter, DerivedCapabilities, Principal, ResourceReference,
};

/// Build a minimal `Principal` for tests. Matches `basic.rs`'s helper.
fn test_principal() -> Principal {
    Principal {
        id: "test-subject".into(),
        kind: iam_types::PrincipalKind::Service,
        display_name: None,
        attributes: vec![],
    }
}

/// In-file deriver that always returns a fixed capability bundle.
struct StaticDeriver {
    caps: DerivedCapabilities,
}

#[async_trait]
impl CapabilityDeriver for StaticDeriver {
    async fn derive(
        &self,
        _subject: &Principal,
        _scope_hint: Option<&str>,
    ) -> Result<DerivedCapabilities, AuthorizationError> {
        Ok(self.caps.clone())
    }
}

fn request(kind: &str, action: &str) -> AuthorizationRequest {
    AuthorizationRequest::new(
        test_principal(),
        Action::new(action),
        ResourceReference::new(kind, "id-42"),
    )
}

fn one_cap(resource: &str, rights: &[&str], expires_at: Option<u64>) -> DerivedCapabilities {
    DerivedCapabilities {
        capabilities: vec![Capability {
            resource: resource.into(),
            rights: rights.iter().map(|r| (*r).into()).collect(),
            expires_at,
            constraints: vec![],
        }],
        provenance_id: None,
    }
}

#[tokio::test]
async fn derive_returns_capabilities_allow_matches_action_on_resource() {
    let deriver = StaticDeriver {
        caps: one_cap("fhir/Patient", &["read"], None),
    };
    let adapter = DeriveAdapter::new(deriver);
    let d = adapter
        .check(&request("fhir/Patient", "read"))
        .await
        .unwrap();
    assert_eq!(d.decision, Decision::Allow);
}

#[tokio::test]
async fn derive_no_matching_capability_returns_deny() {
    let deriver = StaticDeriver {
        caps: one_cap("fhir/Patient", &["read"], None),
    };
    let adapter = DeriveAdapter::new(deriver);
    // Same resource, different action → no capability matches, Deny.
    let d = adapter
        .check(&request("fhir/Patient", "write"))
        .await
        .unwrap();
    assert_eq!(d.decision, Decision::Deny);
    // Different resource, matching action → still no match, Deny.
    let d = adapter
        .check(&request("vela/project", "read"))
        .await
        .unwrap();
    assert_eq!(d.decision, Decision::Deny);
}

#[tokio::test]
async fn derive_expired_capability_ignored() {
    let deriver = StaticDeriver {
        caps: one_cap("fhir/Patient", &["read"], Some(0)),
    };
    // Pin now to something well past the epoch so the capability
    // is definitively expired (expires_at=0 ≤ now=1_700_000_000).
    let adapter = DeriveAdapter::with_now(deriver, || 1_700_000_000u64);
    let d = adapter
        .check(&request("fhir/Patient", "read"))
        .await
        .unwrap();
    assert_eq!(d.decision, Decision::Deny);
}

/// Deriver whose `derive` call fails.
struct FailingDeriver;

#[async_trait]
impl CapabilityDeriver for FailingDeriver {
    async fn derive(
        &self,
        _subject: &Principal,
        _scope_hint: Option<&str>,
    ) -> Result<DerivedCapabilities, AuthorizationError> {
        Err(AuthorizationError::ProviderUnavailable(
            "deriver offline".into(),
        ))
    }
}

/// Design §29 S6 invariant, extended: a capability-shaped provider
/// that fails to derive MUST surface `Err`, never `Ok(Allow)`.
#[tokio::test]
async fn derive_provider_error_propagates_not_allow() {
    let adapter = DeriveAdapter::new(FailingDeriver);
    let result = adapter.check(&request("fhir/Patient", "read")).await;
    assert!(
        result.is_err(),
        "provider Err MUST NOT become Ok(Allow) (S6)"
    );
    match result {
        Err(AuthorizationError::ProviderUnavailable(msg)) => {
            assert!(msg.contains("deriver offline"));
        }
        Err(other) => panic!("wrong error variant: {other}"),
        Ok(decision) => panic!(
            "provider failure collapsed to Ok({decision:?}) — violates S6"
        ),
    }
}
