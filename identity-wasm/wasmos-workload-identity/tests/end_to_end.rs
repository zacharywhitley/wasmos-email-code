//! Slice F end-to-end discriminator (design §32 Slice F, §33).
//!
//! Assembles the workload-identity flow: a `SoftwareProvider`
//! Ed25519 credential → `WorkloadIdentity` → `sign_assertion` → JWKS
//! publish → `wasmos_oidc::verify_jwt` round-trip → mock
//! `JwtBearerEndpoint::exchange` returning an `AccessToken`. The
//! endpoint re-verifies the caller's assertion inside `exchange` so
//! the test proves the round-trip is real, not a shape check.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use async_trait::async_trait;
use serde_json::json;

use wasmos_credentials::{
    CredentialProvider, CredentialReference, SoftwareProvider,
};
use wasmos_oidc::{verify_jwt, Jwks, OidcError, VerifyOptions};
use wasmos_tokens::{AccessToken, SecretString, TokenError};
use wasmos_workload_identity::{
    AssertionClaims, AssertionEnvelope, JwtBearerEndpoint, JwtBearerRequest, WorkloadIdentity,
    WorkloadIdentityError, WorkloadSubject,
};

const KID: &str = "workload-key-1";
const SUBJECT_URI: &str = "wasmos://component/cobalt/terminology";
const TOKEN_ENDPOINT: &str = "https://token.example.test/oauth/token";
const NOW: u64 = 1_700_000_000;
const LIFETIME: u64 = 300;
const TEST_SEED: [u8; 32] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];

// -----------------------------------------------------------------------------
// Test rigging
// -----------------------------------------------------------------------------

async fn make_workload() -> WorkloadIdentity {
    let sp = SoftwareProvider::new();
    sp.insert_test_key(KID, TEST_SEED).await;
    let handle = sp
        .open(&CredentialReference::new("memory", KID))
        .await
        .expect("open credential");
    let subject = WorkloadSubject::parse(SUBJECT_URI).expect("parse subject");
    WorkloadIdentity::new(subject, Arc::new(handle))
}

async fn make_jwks(workload: &WorkloadIdentity) -> Jwks {
    let jwk = workload
        .public_jwk(KID.to_owned())
        .await
        .expect("public_jwk");
    // JWKs need `use = sig` for wasmos-oidc to be happy in some
    // paths; the crate does not enforce it today but real providers
    // set it, so include it here.
    let value = json!({
        "keys": [
            {
                "kid": jwk.kid,
                "kty": jwk.kty,
                "alg": jwk.alg,
                "crv": jwk.crv,
                "x": jwk.x,
                "use": "sig",
            }
        ]
    });
    serde_json::from_value(value).expect("parse Jwks")
}

fn envelope(now: u64, jti: &str) -> AssertionEnvelope {
    AssertionEnvelope {
        kid: KID.to_owned(),
        now,
        lifetime_seconds: LIFETIME,
        jti: jti.to_owned(),
    }
}

fn verify_opts() -> VerifyOptions {
    VerifyOptions::new(SUBJECT_URI).with_audience(TOKEN_ENDPOINT)
}

/// Mock endpoint that re-verifies the incoming assertion and mints
/// an opaque `AccessToken` on success.
struct MockJwtBearerEndpoint {
    jwks: Jwks,
    now: u64,
    call_count: AtomicU64,
    lifetime_seconds: u64,
}

impl MockJwtBearerEndpoint {
    fn count(&self) -> u64 {
        self.call_count.load(Ordering::SeqCst)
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
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let verified = verify_jwt(assertion_jwt, &self.jwks, &verify_opts(), self.now)
            .map_err(|e| TokenError::EndpointFailure(format!("verify assertion: {e}")))?;
        let sub = verified
            .claims
            .get("sub")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TokenError::EndpointFailure("missing sub".into()))?
            .to_owned();
        let expires_at = self.now.saturating_add(self.lifetime_seconds);
        Ok(AccessToken {
            value: SecretString::new(format!("opaque-token-for-{sub}")),
            expires_at: Some(expires_at),
            scopes: scopes.to_vec(),
            audience: audience.map(str::to_owned),
            subject: Some(sub),
            issuer: Some("wasmos-slice-f-mock-issuer".to_owned()),
            refresh_token: None,
        })
    }
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn end_to_end_workload_assertion_yields_token() {
    let workload = make_workload().await;
    let jwks = make_jwks(&workload).await;

    // Sign a plain assertion directly and verify it round-trips via
    // wasmos-oidc — proves the JWK the workload publishes matches the
    // signature it produced.
    let claims = AssertionClaims {
        iss: workload.subject().as_uri(),
        sub: workload.subject().as_uri(),
        aud: TOKEN_ENDPOINT.to_owned(),
        iat: NOW,
        exp: NOW + LIFETIME,
        jti: "test-jti".to_owned(),
        extra: Default::default(),
    };
    let assertion_jwt = workload
        .sign_assertion(&claims, KID)
        .await
        .expect("sign_assertion");
    assert_eq!(
        assertion_jwt.matches('.').count(),
        2,
        "compact JWT must have three segments"
    );
    // Print once at test time so the parent report can capture a
    // sample of the actual bytes.
    eprintln!("Slice F assertion JWT: {assertion_jwt}");
    let verified =
        verify_jwt(&assertion_jwt, &jwks, &verify_opts(), NOW).expect("assertion verifies");
    assert_eq!(
        verified.claims["sub"].as_str().unwrap(),
        workload.subject().as_uri()
    );

    // Now the full token exchange.
    let endpoint = MockJwtBearerEndpoint {
        jwks,
        now: NOW,
        call_count: AtomicU64::new(0),
        lifetime_seconds: 3600,
    };
    let request = JwtBearerRequest {
        token_endpoint: TOKEN_ENDPOINT.to_owned(),
        audience: Some("terminology-service".to_owned()),
        scopes: vec!["read".to_owned()],
    };
    let token = workload
        .token(&request, &endpoint, &envelope(NOW, "exchange-jti-1"))
        .await
        .expect("token exchange");

    assert_eq!(endpoint.count(), 1);
    assert_eq!(token.subject.as_deref(), Some(SUBJECT_URI));
    assert_eq!(token.scopes, vec!["read".to_owned()]);
    assert_eq!(token.audience.as_deref(), Some("terminology-service"));
}

#[tokio::test]
async fn subject_uri_rejects_malformed_input() {
    for bad in [
        "wasmos://component/",
        "wasmos://component/tenant/",
        "http://component/x/y",
        "wasmos://component/UPPER/name",
        "wasmos://component/x/y/z",
        "wasmos://component/x/-",
        "wasmos://component/x/y?scope=admin",
    ] {
        let err = WorkloadSubject::parse(bad).expect_err(&format!("must reject `{bad}`"));
        assert!(
            matches!(err, WorkloadIdentityError::InvalidSubject(_)),
            "expected InvalidSubject for `{bad}`, got {err:?}"
        );
    }
}

#[tokio::test]
async fn assertion_expiry_enforced() {
    let workload = make_workload().await;
    let jwks = make_jwks(&workload).await;
    let claims = AssertionClaims {
        iss: workload.subject().as_uri(),
        sub: workload.subject().as_uri(),
        aud: TOKEN_ENDPOINT.to_owned(),
        // Deliberately in the past — `now` will not fall within
        // `exp + skew`.
        iat: NOW - 400,
        exp: NOW - 1,
        jti: "expired-jti".to_owned(),
        extra: Default::default(),
    };
    let jwt = workload
        .sign_assertion(&claims, KID)
        .await
        .expect("sign_assertion");
    // Verify with skew=0 so the 1-second gap tips over.
    let opts = verify_opts().with_clock_skew(0);
    let err = verify_jwt(&jwt, &jwks, &opts, NOW).expect_err("expired must not verify");
    assert!(
        matches!(err, OidcError::Expired),
        "expected OidcError::Expired, got {err:?}"
    );
}
