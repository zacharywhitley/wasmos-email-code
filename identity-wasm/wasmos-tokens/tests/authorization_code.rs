//! RFC 6749 §4.1.3 authorization-code exchange tests (with optional
//! RFC 7636 PKCE code_verifier passthrough).
//!
//! Proves:
//! 1. Given a fresh code + verifier, the provider redeems once and
//!    returns an [`AccessToken`] with the endpoint-supplied metadata.
//! 2. The PKCE `code_verifier` reaches the endpoint's wire format
//!    verbatim.
//! 3. Subsequent [`acquire`] calls return the cached `Arc` (endpoint
//!    counter still 1).
//! 4. An `invalid_grant` response propagates — the caller sees
//!    [`TokenError::InvalidGrant`], never a stale cached token
//!    (design §17 + §29 S6).
//! 5. [`AuthorizationCodeExchange`]'s `Debug` impl does not leak the
//!    one-shot code.
//!
//! [`acquire`]: wasmos_tokens::TokenProvider::acquire

use std::sync::{
    atomic::{AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use wasmos_oidc::PkceVerifier;
use wasmos_tokens::{
    AccessToken, AuthorizationCodeExchange, AuthorizationCodeProvider, Clock, SecretString,
    TokenEndpoint, TokenError, TokenProvider, TokenRequest,
};

const TEST_ISSUER: &str = "https://mock.example.test";
const TEST_CLIENT_ID: &str = "cobalt-terminology";
const TEST_REDIRECT: &str = "https://cobalt.example.test/oauth/callback";
const TEST_CODE: &str = "one-shot-code-42";
const TEST_AUDIENCE: &str = "terminology-service";

// -----------------------------------------------------------------------------
// Mocks
// -----------------------------------------------------------------------------

struct MockClock(AtomicU64);

impl MockClock {
    fn new(now: u64) -> Self {
        Self(AtomicU64::new(now))
    }
}

impl Clock for MockClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Endpoint that captures the exchange's wire shape into observable
/// fields so tests can assert on it. Behaviour is scripted via [`Mode`].
#[derive(Debug, Clone, Copy)]
enum Mode {
    Ok,
    InvalidGrant,
}

struct MockAuthorizationCodeEndpoint {
    clock: Arc<MockClock>,
    lifetime_seconds: u64,
    mode: Mutex<Mode>,
    call_count: AtomicU32,
    last_code: Mutex<Option<String>>,
    last_redirect_uri: Mutex<Option<String>>,
    last_client_id: Mutex<Option<String>>,
    last_code_verifier: Mutex<Option<String>>,
    last_audience: Mutex<Option<String>>,
    last_scopes: Mutex<Option<Vec<String>>>,
}

impl MockAuthorizationCodeEndpoint {
    fn new(clock: Arc<MockClock>) -> Self {
        Self {
            clock,
            lifetime_seconds: 300,
            mode: Mutex::new(Mode::Ok),
            call_count: AtomicU32::new(0),
            last_code: Mutex::new(None),
            last_redirect_uri: Mutex::new(None),
            last_client_id: Mutex::new(None),
            last_code_verifier: Mutex::new(None),
            last_audience: Mutex::new(None),
            last_scopes: Mutex::new(None),
        }
    }

    fn set_mode(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn calls(&self) -> u32 {
        self.call_count.load(Ordering::SeqCst)
    }

    fn last_code(&self) -> Option<String> {
        self.last_code.lock().unwrap().clone()
    }
    fn last_redirect_uri(&self) -> Option<String> {
        self.last_redirect_uri.lock().unwrap().clone()
    }
    fn last_client_id(&self) -> Option<String> {
        self.last_client_id.lock().unwrap().clone()
    }
    fn last_code_verifier(&self) -> Option<String> {
        self.last_code_verifier.lock().unwrap().clone()
    }
    fn last_audience(&self) -> Option<String> {
        self.last_audience.lock().unwrap().clone()
    }
    fn last_scopes(&self) -> Option<Vec<String>> {
        self.last_scopes.lock().unwrap().clone()
    }
}

#[async_trait]
impl TokenEndpoint for MockAuthorizationCodeEndpoint {
    // Only implement authorization_code — client_credentials must still
    // be provided because the trait requires it. Route it to a
    // reject-shaped error so we notice if the wrong grant flows here.
    async fn client_credentials(
        &self,
        _client_id: &str,
        _client_secret: &str,
        _audience: Option<&str>,
        _scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        Err(TokenError::InvalidGrant(
            "MockAuthorizationCodeEndpoint does not implement client_credentials".into(),
        ))
    }

    async fn authorization_code(
        &self,
        code: &str,
        redirect_uri: &str,
        client_id: &str,
        code_verifier: Option<&PkceVerifier>,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        *self.last_code.lock().unwrap() = Some(code.to_owned());
        *self.last_redirect_uri.lock().unwrap() = Some(redirect_uri.to_owned());
        *self.last_client_id.lock().unwrap() = Some(client_id.to_owned());
        *self.last_code_verifier.lock().unwrap() =
            code_verifier.map(|v| v.as_str().to_owned());
        *self.last_audience.lock().unwrap() = audience.map(str::to_owned);
        *self.last_scopes.lock().unwrap() = Some(scopes.to_vec());

        match *self.mode.lock().unwrap() {
            Mode::InvalidGrant => Err(TokenError::InvalidGrant("code already redeemed".into())),
            Mode::Ok => {
                let now = self.clock.now();
                Ok(AccessToken {
                    value: SecretString::new("mock-access-token"),
                    expires_at: Some(now + self.lifetime_seconds),
                    scopes: scopes.to_vec(),
                    audience: audience.map(str::to_owned),
                    subject: Some(client_id.to_owned()),
                    issuer: Some(TEST_ISSUER.to_owned()),
                    refresh_token: Some(SecretString::new("mock-refresh-token")),
                })
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn make_exchange(code_verifier: Option<PkceVerifier>) -> AuthorizationCodeExchange {
    AuthorizationCodeExchange {
        code: SecretString::new(TEST_CODE),
        redirect_uri: TEST_REDIRECT.to_owned(),
        client_id: TEST_CLIENT_ID.to_owned(),
        code_verifier,
        audience: Some(TEST_AUDIENCE.to_owned()),
        scopes: vec!["read".to_owned(), "write".to_owned()],
    }
}

fn make_request() -> TokenRequest {
    TokenRequest {
        audience: Some(TEST_AUDIENCE.to_owned()),
        scopes: vec!["read".to_owned(), "write".to_owned()],
        subject: None,
    }
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn authorization_code_exchange_yields_token() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockAuthorizationCodeEndpoint::new(Arc::clone(&clock)));
    // 32-byte fixed verifier — deterministic across runs.
    let verifier = PkceVerifier::from_bytes([0x77u8; 32]);
    let provider = AuthorizationCodeProvider::new(
        TEST_ISSUER,
        make_exchange(Some(verifier)),
        endpoint.clone(),
    )
    .with_clock(clock.clone());

    let token = provider.acquire(&make_request()).await.expect("acquire");
    assert_eq!(token.audience.as_deref(), Some(TEST_AUDIENCE));
    assert_eq!(token.scopes, vec!["read", "write"]);
    assert_eq!(token.subject.as_deref(), Some(TEST_CLIENT_ID));
    assert_eq!(token.issuer.as_deref(), Some(TEST_ISSUER));
    assert_eq!(token.value.as_str(), "mock-access-token");
    assert_eq!(endpoint.calls(), 1);
}

#[tokio::test]
async fn authorization_code_pkce_verifier_flows_through() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockAuthorizationCodeEndpoint::new(Arc::clone(&clock)));
    // A specific-shape verifier so we can round-trip the exact string.
    let verifier = PkceVerifier::from_bytes([0x42u8; 32]);
    let verifier_str = verifier.as_str().to_owned();

    let provider = AuthorizationCodeProvider::new(
        TEST_ISSUER,
        make_exchange(Some(verifier)),
        endpoint.clone(),
    )
    .with_clock(clock.clone());

    let _ = provider.acquire(&make_request()).await.expect("acquire");

    assert_eq!(endpoint.last_code().as_deref(), Some(TEST_CODE));
    assert_eq!(endpoint.last_redirect_uri().as_deref(), Some(TEST_REDIRECT));
    assert_eq!(endpoint.last_client_id().as_deref(), Some(TEST_CLIENT_ID));
    assert_eq!(endpoint.last_code_verifier(), Some(verifier_str));
    assert_eq!(endpoint.last_audience().as_deref(), Some(TEST_AUDIENCE));
    assert_eq!(
        endpoint.last_scopes(),
        Some(vec!["read".to_owned(), "write".to_owned()])
    );
}

#[tokio::test]
async fn authorization_code_cache_hits_second_acquire() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockAuthorizationCodeEndpoint::new(Arc::clone(&clock)));
    let provider = AuthorizationCodeProvider::new(
        TEST_ISSUER,
        make_exchange(Some(PkceVerifier::from_bytes([0x11u8; 32]))),
        endpoint.clone(),
    )
    .with_clock(clock.clone());

    let first = provider.acquire(&make_request()).await.expect("acquire 1");
    let second = provider.acquire(&make_request()).await.expect("acquire 2");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(endpoint.calls(), 1);
}

#[tokio::test]
async fn authorization_code_invalid_grant_propagates_not_stale() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockAuthorizationCodeEndpoint::new(Arc::clone(&clock)));
    endpoint.set_mode(Mode::InvalidGrant);
    let provider = AuthorizationCodeProvider::new(
        TEST_ISSUER,
        make_exchange(Some(PkceVerifier::from_bytes([0x99u8; 32]))),
        endpoint.clone(),
    )
    .with_clock(clock.clone());

    let result = provider.acquire(&make_request()).await;
    assert!(matches!(result, Err(TokenError::InvalidGrant(_))));

    // A follow-up call must not silently produce a cached-but-stale
    // token; the cache never held one. The endpoint counter goes up
    // again because the code was never successfully redeemed.
    let result2 = provider.acquire(&make_request()).await;
    assert!(matches!(result2, Err(TokenError::InvalidGrant(_))));
    assert_eq!(endpoint.calls(), 2);
}

#[tokio::test]
async fn authorization_code_secret_string_never_leaks_via_debug() {
    let exchange = make_exchange(Some(PkceVerifier::from_bytes([0xAAu8; 32])));
    let formatted = format!("{:?}", exchange);
    // The plaintext code must not appear anywhere in the debug output.
    assert!(
        !formatted.contains(TEST_CODE),
        "AuthorizationCodeExchange Debug leaked the one-shot code: {}",
        formatted
    );
    // But it should be recognisably an AuthorizationCodeExchange.
    assert!(formatted.contains("AuthorizationCodeExchange"));
    assert!(formatted.contains("redirect_uri"));
    assert!(formatted.contains(TEST_REDIRECT));
}
