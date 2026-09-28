//! Full-stack end-to-end discriminator (design §33).
//!
//! Composes every crate in the identity-wasm umbrella into one
//! happy-path scenario:
//!
//!   1. `wasmos-credentials::SoftwareProvider` holds an Ed25519
//!      workload key.
//!   2. `wasmos-workload-identity::WorkloadIdentity` binds a
//!      structured subject URL to the credential.
//!   3. Enter `with_workload_identity` scope; downstream code reads
//!      the workload via the ambient `workload_identity()` accessor.
//!   4. The workload signs a JWT-bearer assertion (RFC 7523).
//!   5. `wasmos-oidc::verify_jwt` validates the assertion against a
//!      JWKS built from the workload's public JWK.
//!   6. A mock `JwtBearerEndpoint::exchange` mints an `AccessToken`.
//!   7. The AccessToken carries an `AuthenticatedPrincipal` derived
//!      from the assertion; enter `with_identity` scope.
//!   8. `wasmos-authorization::AuthorizationRegistry` runs a `check`
//!      for `read` on `fhir/Patient/42`; `AllowAllProvider` returns
//!      `Decision::Allow`.
//!
//! This is the concrete satisfaction of design §33:
//!   component → workload identity → token → authz check → ALLOW.
//! Each step exercises a different crate; the failure of any link
//! breaks the test.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use async_trait::async_trait;
use serde_json::json;

use iam_types::{
    AuthenticatedPrincipal, AuthenticationContext, Principal, PrincipalKind,
};
use wasmos_authorization::{
    Action, AllowAllProvider, AuthorizationContext, AuthorizationRegistry,
    AuthorizationRequest, Decision, ResourceReference,
};
use wasmos_credentials::{
    CredentialProvider, CredentialReference, SoftwareProvider,
};
use wasmos_identity::{identity, with_identity};
use wasmos_oidc::{verify_jwt, Jwks, VerifyOptions};
use wasmos_tokens::{AccessToken, SecretString, TokenError};
use wasmos_workload_identity::{
    with_workload_identity, workload_identity, AssertionEnvelope, JwtBearerEndpoint,
    JwtBearerRequest, WorkloadIdentity, WorkloadSubject,
};

const KID: &str = "workload-key-1";
const SUBJECT_URI: &str = "wasmos://component/cobalt/api";
const TOKEN_ENDPOINT: &str = "https://token.example.test/oauth/token";
const NOW: u64 = 1_700_000_000;
const TEST_SEED: [u8; 32] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];

async fn build_workload() -> Arc<WorkloadIdentity> {
    let sp = SoftwareProvider::new();
    sp.insert_test_key(KID, TEST_SEED).await;
    let handle = sp
        .open(&CredentialReference::new("memory", KID))
        .await
        .expect("open credential");
    let subject = WorkloadSubject::parse(SUBJECT_URI).expect("parse subject");
    Arc::new(WorkloadIdentity::new(subject, Arc::new(handle)))
}

async fn build_jwks(workload: &WorkloadIdentity) -> Jwks {
    let jwk = workload
        .public_jwk(KID.to_owned())
        .await
        .expect("public_jwk");
    let json_value = serde_json::to_value(&jwk).expect("serialize jwk");
    let jwks_value = json!({ "keys": [json_value] });
    serde_json::from_value(jwks_value).expect("parse jwks")
}

struct MockJwtBearerEndpoint {
    jwks: Jwks,
    calls: AtomicU64,
}

impl MockJwtBearerEndpoint {
    fn new(jwks: Jwks) -> Self {
        Self {
            jwks,
            calls: AtomicU64::new(0),
        }
    }

    fn count(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl JwtBearerEndpoint for MockJwtBearerEndpoint {
    async fn exchange(
        &self,
        assertion_jwt: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        self.calls.fetch_add(1, Ordering::SeqCst);

        // Re-verify inside exchange: prove the endpoint checks the
        // caller's identity, not just its shape.
        let opts = VerifyOptions {
            expected_issuer: SUBJECT_URI.to_string(),
            expected_audiences: vec![TOKEN_ENDPOINT.to_string()],
            clock_skew_seconds: 60,
        };
        let verified = verify_jwt(assertion_jwt, &self.jwks, &opts, NOW)
            .map_err(|e| TokenError::InvalidGrant(format!("assertion verify: {e:?}")))?;

        let sub = verified
            .claims
            .get("sub")
            .and_then(|v| v.as_str())
            .map(String::from);

        Ok(AccessToken {
            value: SecretString::new(format!(
                "mock-access-token-for-{}",
                sub.clone().unwrap_or_default()
            )),
            expires_at: Some(NOW + 3600),
            scopes: scopes.to_vec(),
            audience: audience.map(String::from),
            subject: sub,
            issuer: Some(TOKEN_ENDPOINT.to_string()),
            refresh_token: None,
        })
    }
}

/// Derive an AuthenticatedPrincipal from the AccessToken's subject +
/// scopes. In production this comes from token introspection or JWT
/// verify; here we short-circuit since the mock endpoint already
/// verified the caller.
fn build_authenticated_principal(token: &AccessToken) -> AuthenticatedPrincipal {
    let subject = token
        .subject
        .clone()
        .expect("mock endpoint returns subject");
    AuthenticatedPrincipal {
        principal: Principal {
            id: subject,
            kind: PrincipalKind::Workload,
            display_name: Some("cobalt-api".into()),
            attributes: vec![],
        },
        authn: AuthenticationContext {
            provider: "wasmos-workload-identity".into(),
            methods: vec!["jwt-bearer".into()],
            assurance_level: None,
            authenticated_at: NOW,
        },
        claims: vec![],
        authorities: vec![],
        evidence: vec![],
    }
}

#[tokio::test]
async fn full_stack_workload_to_authz_allow() {
    // ---- Stage 1: workload identity binds credential -----------------------
    let workload = build_workload().await;
    let jwks = build_jwks(&workload).await;
    let mock_endpoint = MockJwtBearerEndpoint::new(jwks);

    // ---- Stage 2: scope the workload; downstream reads via ambient accessor
    let (endpoint_calls, subject_for_authz) =
        with_workload_identity(Some(workload.clone()), async {
            // Prove workload_identity() sees the scoped value.
            let ambient = workload_identity().expect("ambient workload present");
            assert_eq!(ambient.subject().as_uri(), SUBJECT_URI);

            let envelope = AssertionEnvelope {
                kid: KID.to_owned(),
                now: NOW,
                lifetime_seconds: 300,
                jti: "test-jti".to_owned(),
            };
            let request = JwtBearerRequest {
                token_endpoint: TOKEN_ENDPOINT.to_string(),
                audience: Some("fhir-service".to_string()),
                scopes: vec!["read".to_string()],
            };

            // ---- Stage 3: sign, verify (inside exchange), get AccessToken.
            let token = ambient
                .token(&request, &mock_endpoint, &envelope)
                .await
                .expect("acquire token");

            let subject_for_authz = build_authenticated_principal(&token).principal;
            let calls = mock_endpoint.count();

            (calls, subject_for_authz)
        })
        .await;

    // Mock endpoint saw exactly one call.
    assert_eq!(endpoint_calls, 1);

    // ---- Stage 4: enter identity scope with a synthesized AuthenticatedPrincipal
    let authenticated = AuthenticatedPrincipal {
        principal: subject_for_authz.clone(),
        authn: AuthenticationContext {
            provider: "wasmos-workload-identity".into(),
            methods: vec!["jwt-bearer".into()],
            assurance_level: None,
            authenticated_at: NOW,
        },
        claims: vec![],
        authorities: vec![],
        evidence: vec![],
    };

    let decision = with_identity(Some(authenticated.clone()), async {
        // Prove ambient identity() sees the scoped value.
        let observed = identity().expect("ambient identity present");
        assert_eq!(observed.principal.id, authenticated.principal.id);

        // ---- Stage 5: run an authorization check.
        let registry = AuthorizationRegistry::new(vec![Box::new(AllowAllProvider::default())]);
        let request = AuthorizationRequest {
            subject: subject_for_authz.clone(),
            action: Action("read".to_string()),
            resource: ResourceReference {
                kind: "fhir/Patient".to_string(),
                id: "42".to_string(),
            },
            context: AuthorizationContext::default(),
        };
        registry
            .check(&request)
            .await
            .expect("authorization check")
    })
    .await;

    assert_eq!(decision.decision, Decision::Allow);

    // ---- Stage 6: outside both scopes, ambient accessors clear ------------
    assert!(workload_identity().is_none());
    assert!(identity().is_none());
}
