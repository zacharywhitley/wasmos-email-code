//! RFC 6749 §6 refresh_token flow tests.
//!
//! Assembles [`RefreshingProvider`] on top of a bootstrap
//! [`TokenProvider`] and an endpoint that supports both
//! `client_credentials` and `refresh_token` grants. Proves:
//!
//! 1. On cache miss the bootstrap provider mints the initial token.
//! 2. After expiry (advanced clock) the refresh path is used, NOT
//!    the bootstrap path.
//! 3. Refresh-token rotation lands atomically in the cache.
//! 4. `invalid_grant` on refresh falls back to bootstrap.
//! 5. Non-`invalid_grant` refresh errors propagate — the caller sees
//!    the error, not a stale token (design §17 + §29 S6).

use std::sync::{
    atomic::{AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use wasmos_tokens::{
    AccessToken, Clock, ClientCredentialsProvider, RefreshingProvider, SecretString, TokenEndpoint,
    TokenError, TokenProvider, TokenRequest,
};

const TEST_ISSUER: &str = "https://mock.example.test";
const TEST_CLIENT_ID: &str = "test-client";
const TEST_CLIENT_SECRET: &str = "not-a-real-secret";
const TEST_AUDIENCE: &str = "wasmos-refresh-test";

// -----------------------------------------------------------------------------
// Mocks
// -----------------------------------------------------------------------------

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

/// Token endpoint that supports `client_credentials` + `refresh_token`.
/// Refresh behaviour is scripted via mode:
/// - `Mode::Ok` — mints a fresh access token with the rotated
///   refresh_token from `rotated_refresh_queue`.
/// - `Mode::InvalidGrant` — returns `TokenError::InvalidGrant` to
///   simulate a dead refresh_token; provider must fall back.
/// - `Mode::Endpoint` — returns `TokenError::EndpointFailure`;
///   provider must propagate (never fall back to bootstrap on
///   arbitrary transport failure, and must never yield a stale token).
#[derive(Debug, Clone, Copy)]
enum Mode {
    Ok,
    InvalidGrant,
    Endpoint,
}

struct MockRefreshEndpoint {
    clock: Arc<MockClock>,
    lifetime_seconds: u64,
    client_credentials_count: AtomicU32,
    refresh_count: AtomicU32,
    mode: Mutex<Mode>,
    rotated_refresh_queue: Mutex<Vec<String>>,
    last_seen_refresh_token: Mutex<Option<String>>,
    initial_refresh_token: Mutex<Option<String>>,
}

impl MockRefreshEndpoint {
    fn new(clock: Arc<MockClock>) -> Self {
        Self {
            clock,
            lifetime_seconds: 300,
            client_credentials_count: AtomicU32::new(0),
            refresh_count: AtomicU32::new(0),
            mode: Mutex::new(Mode::Ok),
            rotated_refresh_queue: Mutex::new(vec![]),
            last_seen_refresh_token: Mutex::new(None),
            initial_refresh_token: Mutex::new(Some("initial-refresh".to_owned())),
        }
    }

    fn set_mode(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn queue_rotated_refresh(&self, values: &[&str]) {
        *self.rotated_refresh_queue.lock().unwrap() =
            values.iter().rev().map(|s| (*s).to_owned()).collect();
    }
}

#[async_trait]
impl TokenEndpoint for MockRefreshEndpoint {
    async fn client_credentials(
        &self,
        _client_id: &str,
        _client_secret: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        self.client_credentials_count.fetch_add(1, Ordering::SeqCst);
        let now = self.clock.now();
        let refresh = self.initial_refresh_token.lock().unwrap().clone();
        Ok(AccessToken {
            value: SecretString::new(format!("bootstrap-token-{}", now)),
            expires_at: Some(now.saturating_add(self.lifetime_seconds)),
            scopes: scopes.to_vec(),
            audience: audience.map(str::to_owned),
            subject: Some("bootstrap-subject".to_owned()),
            issuer: Some(TEST_ISSUER.to_owned()),
            refresh_token: refresh.map(SecretString::new),
        })
    }

    async fn refresh(
        &self,
        refresh_token: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        self.refresh_count.fetch_add(1, Ordering::SeqCst);
        *self.last_seen_refresh_token.lock().unwrap() = Some(refresh_token.to_owned());
        let mode = *self.mode.lock().unwrap();
        match mode {
            Mode::Ok => {
                let now = self.clock.now();
                let rotated = self.rotated_refresh_queue.lock().unwrap().pop();
                Ok(AccessToken {
                    value: SecretString::new(format!("refreshed-token-{}", now)),
                    expires_at: Some(now.saturating_add(self.lifetime_seconds)),
                    scopes: scopes.to_vec(),
                    audience: audience.map(str::to_owned),
                    subject: Some("bootstrap-subject".to_owned()),
                    issuer: Some(TEST_ISSUER.to_owned()),
                    refresh_token: rotated.map(SecretString::new),
                })
            }
            Mode::InvalidGrant => Err(TokenError::InvalidGrant(
                "refresh_token expired or revoked".into(),
            )),
            Mode::Endpoint => Err(TokenError::EndpointFailure(
                "simulated network failure".into(),
            )),
        }
    }
}

fn make_request() -> TokenRequest {
    TokenRequest {
        audience: Some(TEST_AUDIENCE.to_owned()),
        scopes: vec!["read".to_owned()],
        subject: None,
    }
}

fn build_provider(
    clock: Arc<MockClock>,
    endpoint: Arc<MockRefreshEndpoint>,
) -> Arc<RefreshingProvider> {
    let clock_bootstrap: Arc<dyn Clock> = clock.clone();
    let bootstrap: Arc<dyn TokenProvider> = Arc::new(
        ClientCredentialsProvider::new(
            TEST_ISSUER,
            TEST_CLIENT_ID,
            SecretString::new(TEST_CLIENT_SECRET),
            endpoint.clone() as Arc<dyn TokenEndpoint>,
        )
        .with_clock(clock_bootstrap),
    );
    let clock_refresh: Arc<dyn Clock> = clock;
    Arc::new(
        RefreshingProvider::new(
            TEST_ISSUER,
            TEST_CLIENT_ID,
            bootstrap,
            endpoint as Arc<dyn TokenEndpoint>,
        )
        .with_clock(clock_refresh),
    )
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn refresh_flow_uses_refresh_before_client_credentials() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockRefreshEndpoint::new(clock.clone()));
    let provider = build_provider(clock.clone(), endpoint.clone());
    let req = make_request();

    // (1) Bootstrap: client_credentials mints initial token.
    let first = provider.acquire(&req).await.unwrap();
    assert!(first.value.as_str().starts_with("bootstrap-token"));
    assert_eq!(endpoint.client_credentials_count.load(Ordering::SeqCst), 1);
    assert_eq!(endpoint.refresh_count.load(Ordering::SeqCst), 0);

    // (2) Advance past expires_at + skew (300 + 60). refresh, not bootstrap.
    clock.advance(400);
    let second = provider.acquire(&req).await.unwrap();
    assert!(second.value.as_str().starts_with("refreshed-token"));
    assert_eq!(
        endpoint.client_credentials_count.load(Ordering::SeqCst),
        1,
        "bootstrap must not be called on refresh path"
    );
    assert_eq!(endpoint.refresh_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        endpoint.last_seen_refresh_token.lock().unwrap().clone(),
        Some("initial-refresh".to_owned())
    );
}

#[tokio::test]
async fn refresh_rotates_refresh_token() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockRefreshEndpoint::new(clock.clone()));
    // Server rotates the refresh_token on each refresh (RFC 6749 §6).
    endpoint.queue_rotated_refresh(&["rotated-1", "rotated-2"]);
    let provider = build_provider(clock.clone(), endpoint.clone());
    let req = make_request();

    // Bootstrap — cache carries `initial-refresh`.
    let _ = provider.acquire(&req).await.unwrap();

    // First refresh — endpoint sees `initial-refresh`; server rotates
    // to `rotated-1`. Cache now carries `rotated-1`.
    clock.advance(400);
    let _ = provider.acquire(&req).await.unwrap();
    assert_eq!(
        endpoint.last_seen_refresh_token.lock().unwrap().clone(),
        Some("initial-refresh".to_owned())
    );

    // Second refresh — endpoint MUST see `rotated-1`, i.e. the cache
    // atomically swapped to the rotated value. Server rotates again
    // to `rotated-2`.
    clock.advance(400);
    let _ = provider.acquire(&req).await.unwrap();
    assert_eq!(
        endpoint.last_seen_refresh_token.lock().unwrap().clone(),
        Some("rotated-1".to_owned()),
        "cache must have atomically rotated from initial-refresh to rotated-1"
    );

    // Third refresh — endpoint MUST see `rotated-2`. Queue is now
    // empty; server returns None for the next refresh_token so the
    // cache clears it.
    clock.advance(400);
    let _ = provider.acquire(&req).await.unwrap();
    assert_eq!(
        endpoint.last_seen_refresh_token.lock().unwrap().clone(),
        Some("rotated-2".to_owned()),
        "cache must have atomically rotated from rotated-1 to rotated-2"
    );
}

#[tokio::test]
async fn refresh_failure_falls_back_to_bootstrap() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockRefreshEndpoint::new(clock.clone()));
    let provider = build_provider(clock.clone(), endpoint.clone());
    let req = make_request();

    // Bootstrap.
    let _ = provider.acquire(&req).await.unwrap();
    assert_eq!(endpoint.client_credentials_count.load(Ordering::SeqCst), 1);

    // Advance + force refresh to return invalid_grant.
    endpoint.set_mode(Mode::InvalidGrant);
    clock.advance(400);
    let after = provider.acquire(&req).await.unwrap();

    // Bootstrap was hit again — client_credentials_count = 2.
    assert_eq!(
        endpoint.client_credentials_count.load(Ordering::SeqCst),
        2,
        "invalid_grant on refresh must trigger bootstrap fallback"
    );
    assert_eq!(endpoint.refresh_count.load(Ordering::SeqCst), 1);
    assert!(after.value.as_str().starts_with("bootstrap-token"));
}

#[tokio::test]
async fn refresh_provider_error_propagates() {
    let clock = Arc::new(MockClock::new(1_700_000_000));
    let endpoint = Arc::new(MockRefreshEndpoint::new(clock.clone()));
    let provider = build_provider(clock.clone(), endpoint.clone());
    let req = make_request();

    // Bootstrap.
    let _ = provider.acquire(&req).await.unwrap();

    // Non-invalid_grant refresh error must propagate — never fall back
    // silently on generic transport failure, and never return a stale
    // token. Design §29 S6.
    endpoint.set_mode(Mode::Endpoint);
    clock.advance(400);
    let res = provider.acquire(&req).await;
    assert!(
        matches!(res, Err(TokenError::EndpointFailure(_))),
        "expected EndpointFailure to propagate, got {res:?}"
    );
    // Bootstrap must NOT be silently re-called on a transport failure.
    assert_eq!(
        endpoint.client_credentials_count.load(Ordering::SeqCst),
        1,
        "bootstrap must not run on a non-invalid_grant refresh failure"
    );
}
