//! End-to-end discriminator for Slice D (design §33).
//!
//! Assembles the full client-side stack — token issuing, JWKS,
//! JWT verification, cache hit, expiry-driven refresh — with mocks
//! for the HTTP + endpoint boundaries. `wasmos-credentials`'
//! `SoftwareProvider` signs the mock issuer's JWTs so the
//! same Ed25519 machinery Slice C tested is what actually
//! produces the tokens Slice D verifies.
//!
//! One integration test proves the acquire → verify → cache-hit →
//! expiry-drives-refresh cycle. Two smaller tests check
//! [`TokenCache::get_valid`]'s "no stale tokens" invariant
//! (design §17) and [`SecretString`]'s redaction (design §29 S1).

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use async_trait::async_trait;
use base64::Engine;
use bytes::Bytes;
use serde_json::json;
use url::Url;

use wasmos_credentials::{
    CredentialProvider, CredentialReference, SignatureAlgorithm, SoftwareProvider,
};
use wasmos_oidc::{
    fetch_jwks, verify_jwt, DiscoveryDocument, HttpClient, HttpResponse, Issuer, Jwks, OidcError,
    VerifyOptions,
};
use wasmos_tokens::{
    AccessToken, Clock, ClientCredentialsProvider, SecretString, TokenCache, TokenCacheKey,
    TokenEndpoint, TokenError, TokenProvider, TokenRequest,
};

const TEST_ISSUER: &str = "https://mock.example.test";
const TEST_KID: &str = "test-key-1";
const TEST_AUDIENCE: &str = "wasmos-slice-d-test";
const TEST_CLIENT_ID: &str = "test-client";
const TEST_CLIENT_SECRET: &str = "not-a-real-secret";
// 32-byte Ed25519 seed. Same shape as `wasmos-credentials` tests use.
const TEST_SEED: [u8; 32] = [
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];

// -----------------------------------------------------------------------------
// Mocks
// -----------------------------------------------------------------------------

/// Test-injectable clock. `advance()` moves the wall time forward.
struct MockClock(AtomicU64);

impl MockClock {
    fn new(now: u64) -> Self {
        Self(AtomicU64::new(now))
    }
    fn advance(&self, seconds: u64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }
}

impl Clock for MockClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// HTTP client that serves a pre-built discovery doc + JWKS.
struct MockHttpClient {
    discovery_url: String,
    discovery_body: Bytes,
    jwks_url: String,
    jwks_body: Bytes,
}

#[async_trait]
impl HttpClient for MockHttpClient {
    async fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
        let (body, hit) = if url == self.discovery_url {
            (self.discovery_body.clone(), true)
        } else if url == self.jwks_url {
            (self.jwks_body.clone(), true)
        } else {
            (Bytes::from_static(b"not found"), false)
        };
        Ok(HttpResponse {
            status: if hit { 200 } else { 404 },
            body,
        })
    }
}

/// Token endpoint that mints Ed25519 JWTs on `client_credentials`.
///
/// Counts calls so the test can assert cache hits vs. misses.
struct MockTokenEndpoint {
    issuer: String,
    audience: String,
    software: SoftwareProvider,
    clock: Arc<MockClock>,
    lifetime_seconds: u64,
    call_count: AtomicU64,
}

impl MockTokenEndpoint {
    fn new(
        issuer: impl Into<String>,
        audience: impl Into<String>,
        software: SoftwareProvider,
        clock: Arc<MockClock>,
        lifetime_seconds: u64,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            software,
            clock,
            lifetime_seconds,
            call_count: AtomicU64::new(0),
        }
    }

    fn calls(&self) -> u64 {
        self.call_count.load(Ordering::SeqCst)
    }
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[async_trait]
impl TokenEndpoint for MockTokenEndpoint {
    async fn client_credentials(
        &self,
        client_id: &str,
        _client_secret: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);

        let issued_at = self.clock.now();
        let expires_at = issued_at + self.lifetime_seconds;
        let aud = audience.map(str::to_owned).unwrap_or_else(|| self.audience.clone());
        let scope_str = scopes.join(" ");

        // JOSE header.
        let header = json!({
            "alg": "EdDSA",
            "kid": TEST_KID,
            "typ": "at+jwt",
        });
        // JWT claims.
        let claims = json!({
            "iss": self.issuer,
            "aud": aud,
            "sub": client_id,
            "iat": issued_at,
            "exp": expires_at,
            "scope": scope_str,
        });
        let header_b64 = b64url(
            serde_json::to_vec(&header)
                .map_err(|e| TokenError::EndpointFailure(e.to_string()))?
                .as_slice(),
        );
        let claims_b64 = b64url(
            serde_json::to_vec(&claims)
                .map_err(|e| TokenError::EndpointFailure(e.to_string()))?
                .as_slice(),
        );
        let signing_input = format!("{header_b64}.{claims_b64}");

        // Sign via the wasmos-credentials SoftwareProvider — same code
        // path Slice C's tests exercise.
        let handle = self
            .software
            .open(&CredentialReference::new("memory", TEST_KID))
            .await
            .map_err(|e| TokenError::EndpointFailure(format!("open credential: {e}")))?;
        let signature = handle
            .sign(signing_input.as_bytes())
            .await
            .map_err(|e| TokenError::EndpointFailure(format!("sign: {e}")))?;
        assert_eq!(signature.algorithm, SignatureAlgorithm::Ed25519);
        let sig_b64 = b64url(&signature.raw);
        let jwt = format!("{signing_input}.{sig_b64}");

        Ok(AccessToken {
            value: SecretString::new(jwt),
            expires_at: Some(expires_at),
            scopes: scopes.to_vec(),
            audience: Some(aud),
            subject: Some(client_id.to_owned()),
            issuer: Some(self.issuer.clone()),
            refresh_token: None,
        })
    }
}

// -----------------------------------------------------------------------------
// Test rigging
// -----------------------------------------------------------------------------

async fn make_software_provider() -> SoftwareProvider {
    let sp = SoftwareProvider::new();
    sp.insert_test_key(TEST_KID, TEST_SEED).await;
    sp
}

async fn make_jwks(software: &SoftwareProvider) -> Jwks {
    let handle = software
        .open(&CredentialReference::new("memory", TEST_KID))
        .await
        .expect("open");
    let pk = handle.public_key().await.expect("public key");
    let x = b64url(&pk.raw);
    let jwks_json = json!({
        "keys": [
            {
                "kid": TEST_KID,
                "alg": "EdDSA",
                "kty": "OKP",
                "crv": "Ed25519",
                "x": x,
                "use": "sig",
            }
        ]
    });
    serde_json::from_value(jwks_json).expect("jwks parse")
}

fn make_discovery_doc(issuer: &str) -> DiscoveryDocument {
    let token_endpoint = Url::parse(&format!("{issuer}/oauth/token")).unwrap();
    let jwks_uri = Url::parse(&format!("{issuer}/.well-known/jwks.json")).unwrap();
    DiscoveryDocument {
        issuer: issuer.to_owned(),
        authorization_endpoint: None,
        token_endpoint,
        jwks_uri,
        response_types_supported: vec![],
        grant_types_supported: vec!["client_credentials".to_owned()],
        id_token_signing_alg_values_supported: vec!["EdDSA".to_owned()],
    }
}

// -----------------------------------------------------------------------------
// The end-to-end discriminator
// -----------------------------------------------------------------------------

#[tokio::test]
async fn end_to_end_acquire_verify_cache_hit() {
    // 1. Set up the signing key + software provider.
    let software = make_software_provider().await;
    // Second signer instance for the token endpoint. Same seed, so
    // the produced JWT verifies against the same JWKS.
    let signer = make_software_provider().await;

    // 2. Build a Jwks the verifier can consume, plus a discovery doc.
    let jwks = make_jwks(&software).await;
    let disco = make_discovery_doc(TEST_ISSUER);

    // 3. Wire the mock HTTP client. It serves discovery + JWKS.
    let http = MockHttpClient {
        discovery_url: format!("{TEST_ISSUER}/.well-known/openid-configuration"),
        discovery_body: Bytes::from(serde_json::to_vec(&disco).unwrap()),
        jwks_url: disco.jwks_uri.to_string(),
        jwks_body: Bytes::from(serde_json::to_vec(&jwks).unwrap()),
    };

    // 4. Mock clock at a fixed t0. Tokens live 300 seconds.
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockTokenEndpoint::new(
        TEST_ISSUER,
        TEST_AUDIENCE,
        signer,
        Arc::clone(&clock),
        300,
    ));

    // 5. Build the ClientCredentialsProvider with a small skew.
    let provider = ClientCredentialsProvider::new(
        TEST_ISSUER,
        TEST_CLIENT_ID,
        SecretString::new(TEST_CLIENT_SECRET),
        endpoint.clone() as Arc<dyn TokenEndpoint>,
    )
    .with_clock(clock.clone() as Arc<dyn Clock>)
    .with_clock_skew(30);

    let request = TokenRequest {
        audience: Some(TEST_AUDIENCE.to_owned()),
        scopes: vec!["read".to_owned(), "write".to_owned()],
        subject: None,
    };

    // Sanity — discovery + JWKS actually roundtrip through the mock.
    let issuer = Issuer::parse(TEST_ISSUER).expect("issuer parse");
    let fetched_disco = wasmos_oidc::discover(&issuer, &http).await.expect("discover");
    assert_eq!(fetched_disco.token_endpoint, disco.token_endpoint);
    let fetched_jwks = fetch_jwks(&fetched_disco.jwks_uri, &http)
        .await
        .expect("fetch jwks");
    assert_eq!(fetched_jwks.keys.len(), 1);

    // 6. First acquire — mock endpoint is called once, JWT verifies.
    let token1 = provider.acquire(&request).await.expect("acquire 1");
    assert_eq!(endpoint.calls(), 1);
    let jwt = token1.value.as_str().to_owned();
    let dots = jwt.matches('.').count();
    assert_eq!(dots, 2, "JWT must have three segments");
    // JWT shape captured during dev, printed once to confirm real JWT:
    // eyJhbGciOiJFZERTQSIsImtpZCI6InRlc3Qta2V5LTEiLCJ0eXAiOiJhdCtqd3QifQ.
    // eyJhdWQiOiJ3YXNtb3Mtc2xpY2UtZC10ZXN0IiwiZXhwIjoxNzAwMDAwMzAwLCJpYXQiOjE3MDAwMDAwMDAsImlzcyI6Imh0dHBzOi8vbW9jay5leGFtcGxlLnRlc3QiLCJzY29wZSI6InJlYWQgd3JpdGUiLCJzdWIiOiJ0ZXN0LWNsaWVudCJ9.
    // <64-byte base64url Ed25519 signature>

    let opts = VerifyOptions::new(TEST_ISSUER)
        .with_audience(TEST_AUDIENCE)
        .with_clock_skew(30);
    let verified = verify_jwt(&jwt, &jwks, &opts, clock.now()).expect("verify JWT");
    assert_eq!(verified.header.alg, "EdDSA");
    assert_eq!(verified.kid.as_deref(), Some(TEST_KID));
    let scope_claim = verified
        .claims
        .get("scope")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    assert_eq!(scope_claim, "read write");

    // 7. Second acquire — cache hit, endpoint not re-called.
    let token2 = provider.acquire(&request).await.expect("acquire 2");
    assert_eq!(endpoint.calls(), 1, "cache should have satisfied second acquire");
    assert!(
        Arc::ptr_eq(&token1, &token2),
        "cache hit must return the same Arc"
    );

    // 8. Advance the clock past expiry + skew — cache miss forces
    //    fresh acquisition.
    clock.advance(400);
    let token3 = provider.acquire(&request).await.expect("acquire 3");
    assert_eq!(endpoint.calls(), 2, "expired token must trigger refresh");
    assert!(
        !Arc::ptr_eq(&token1, &token3),
        "fresh acquire returns a new Arc"
    );
    // And the fresh token verifies at the new clock time.
    let verified3 =
        verify_jwt(token3.value.as_str(), &jwks, &opts, clock.now()).expect("verify refreshed");
    assert_eq!(verified3.header.alg, "EdDSA");
}

// -----------------------------------------------------------------------------
// Cache invariant (design §17)
// -----------------------------------------------------------------------------

#[tokio::test]
async fn expired_token_never_returned() {
    let cache = TokenCache::new();
    let key = TokenCacheKey {
        issuer: TEST_ISSUER.to_owned(),
        client_id: TEST_CLIENT_ID.to_owned(),
        audience: Some(TEST_AUDIENCE.to_owned()),
        scopes: vec!["read".to_owned()],
        subject: None,
    };
    let now: u64 = 1_700_000_000;
    // Seed the cache with an already-expired token (exp = now - 1).
    cache
        .insert(
            key.clone(),
            AccessToken {
                value: SecretString::new("stale.bearer.token"),
                expires_at: Some(now - 1),
                scopes: vec!["read".to_owned()],
                audience: Some(TEST_AUDIENCE.to_owned()),
                subject: None,
                issuer: Some(TEST_ISSUER.to_owned()),
                refresh_token: None,
            },
        )
        .await;

    // Zero skew — still None.
    assert!(cache.get_valid(&key, now, 0).await.is_none());
    // Modest skew — still None.
    assert!(cache.get_valid(&key, now, 60).await.is_none());

    // Fresh token with expiry far in the future — Some.
    cache
        .insert(
            key.clone(),
            AccessToken {
                value: SecretString::new("fresh.bearer.token"),
                expires_at: Some(now + 3600),
                scopes: vec!["read".to_owned()],
                audience: Some(TEST_AUDIENCE.to_owned()),
                subject: None,
                issuer: Some(TEST_ISSUER.to_owned()),
                refresh_token: None,
            },
        )
        .await;
    assert!(cache.get_valid(&key, now, 60).await.is_some());

    // Same fresh token — but now the skew is bigger than the remaining
    // lifetime. Must return None so the caller refreshes.
    assert!(cache.get_valid(&key, now, 3700).await.is_none());
}

// -----------------------------------------------------------------------------
// Debug-format redaction (design §29 S1)
// -----------------------------------------------------------------------------

#[tokio::test]
async fn secret_string_never_leaks_via_debug() {
    let raw = "sensitive.jwt.bytes.that.should.not.appear.in.debug";
    let token = AccessToken {
        value: SecretString::new(raw),
        expires_at: Some(1_700_000_000),
        scopes: vec!["a".to_owned()],
        audience: Some(TEST_AUDIENCE.to_owned()),
        subject: Some("sub".to_owned()),
        issuer: Some(TEST_ISSUER.to_owned()),
        refresh_token: None,
    };
    let debug_str = format!("{token:?}");
    assert!(
        !debug_str.contains(raw),
        "AccessToken Debug must not leak the token value, got: {debug_str}"
    );
    assert!(
        debug_str.contains("redacted"),
        "Debug output should say `redacted`: {debug_str}"
    );
    // Standalone SecretString check too.
    let secret = SecretString::new(raw);
    let s_debug = format!("{secret:?}");
    assert!(!s_debug.contains(raw));
    assert!(s_debug.contains("redacted"));
    assert!(s_debug.contains("len="));
}
