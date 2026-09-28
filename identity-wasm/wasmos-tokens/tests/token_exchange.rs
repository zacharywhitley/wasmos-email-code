//! RFC 8693 `urn:ietf:params:oauth:grant-type:token-exchange` tests.
//!
//! Assembles [`TokenExchangeProvider`] on top of a mock
//! [`TokenEndpoint::exchange`] and proves:
//!
//! 1. A basic exchange (subject audience A → request audience B) yields
//!    a token bound to audience B.
//! 2. Actor-token semantics carry through the request body (on-behalf-of).
//! 3. Cache hits return the same `Arc<AccessToken>` on the second call.
//! 4. `TokenType::Other(URN)` is emitted verbatim so a caller can pass
//!    a vendor / draft URN without waiting for a library bump.

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc, Mutex,
};

use async_trait::async_trait;
use wasmos_tokens::{
    AccessToken, Clock, SecretString, TokenEndpoint, TokenError, TokenExchangeProvider,
    TokenExchangeRequest, TokenProvider, TokenRequest, TokenType,
};

const TEST_ISSUER: &str = "https://mock.example.test";
const SUBJECT_A_JWT: &str = "subject-token-audience-a";
const ACTOR_JWT: &str = "actor-token";

// -----------------------------------------------------------------------------
// Mocks
// -----------------------------------------------------------------------------

struct FixedClock(u64);

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        self.0
    }
}

#[derive(Default)]
struct SeenRequest {
    subject_token: Option<String>,
    subject_token_type_urn: Option<String>,
    actor_token: Option<String>,
    actor_token_type_urn: Option<String>,
    requested_token_type_urn: Option<String>,
    audience: Option<String>,
    scopes: Vec<String>,
    resource: Option<String>,
}

struct MockExchangeEndpoint {
    now: u64,
    lifetime_seconds: u64,
    count: AtomicU32,
    last_request: Mutex<SeenRequest>,
}

impl MockExchangeEndpoint {
    fn new(now: u64) -> Self {
        Self {
            now,
            lifetime_seconds: 3600,
            count: AtomicU32::new(0),
            last_request: Mutex::new(SeenRequest::default()),
        }
    }
}

#[async_trait]
impl TokenEndpoint for MockExchangeEndpoint {
    async fn client_credentials(
        &self,
        _client_id: &str,
        _client_secret: &str,
        _audience: Option<&str>,
        _scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        Err(TokenError::InvalidGrant("not implemented".into()))
    }

    async fn exchange(
        &self,
        request: &TokenExchangeRequest,
    ) -> Result<AccessToken, TokenError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        {
            let mut seen = self.last_request.lock().unwrap();
            seen.subject_token = Some(request.subject_token.as_str().to_owned());
            seen.subject_token_type_urn = Some(request.subject_token_type.as_urn().to_owned());
            seen.actor_token = request.actor_token.as_ref().map(|s| s.as_str().to_owned());
            seen.actor_token_type_urn = request
                .actor_token_type
                .as_ref()
                .map(|t| t.as_urn().to_owned());
            seen.requested_token_type_urn = request
                .requested_token_type
                .as_ref()
                .map(|t| t.as_urn().to_owned());
            seen.audience = request.audience.clone();
            seen.scopes = request.scopes.clone();
            seen.resource = request.resource.clone();
        }
        let subject = request.actor_token.as_ref().map(|_| "delegated".to_owned());
        Ok(AccessToken {
            value: SecretString::new(format!(
                "exchanged-for-{}",
                request.audience.as_deref().unwrap_or("no-audience")
            )),
            expires_at: Some(self.now.saturating_add(self.lifetime_seconds)),
            scopes: request.scopes.clone(),
            audience: request.audience.clone(),
            subject,
            issuer: Some(TEST_ISSUER.to_owned()),
            refresh_token: None,
        })
    }
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn exchange_delivers_new_audience_token() {
    let endpoint = Arc::new(MockExchangeEndpoint::new(1_700_000_000));
    let build = |req: &TokenRequest| TokenExchangeRequest {
        subject_token: SecretString::new(SUBJECT_A_JWT),
        subject_token_type: TokenType::AccessToken,
        actor_token: None,
        actor_token_type: None,
        requested_token_type: Some(TokenType::AccessToken),
        audience: req.audience.clone(),
        scopes: req.scopes.clone(),
        resource: None,
    };
    let clock: Arc<dyn Clock> = Arc::new(FixedClock(1_700_000_000));
    let provider = TokenExchangeProvider::new(TEST_ISSUER, build, endpoint.clone() as Arc<dyn TokenEndpoint>)
        .with_clock(clock);
    let req = TokenRequest {
        audience: Some("audience-b".to_owned()),
        scopes: vec!["read".to_owned()],
        subject: None,
    };
    let token = provider.acquire(&req).await.unwrap();
    assert_eq!(token.audience.as_deref(), Some("audience-b"));
    assert_eq!(endpoint.count.load(Ordering::SeqCst), 1);
    let seen = endpoint.last_request.lock().unwrap();
    assert_eq!(seen.audience.as_deref(), Some("audience-b"));
    assert_eq!(
        seen.subject_token_type_urn.as_deref(),
        Some("urn:ietf:params:oauth:token-type:access_token")
    );
    assert_eq!(
        seen.requested_token_type_urn.as_deref(),
        Some("urn:ietf:params:oauth:token-type:access_token")
    );
}

#[tokio::test]
async fn exchange_supports_actor_token_on_behalf_of() {
    let endpoint = Arc::new(MockExchangeEndpoint::new(1_700_000_000));
    let build = |req: &TokenRequest| TokenExchangeRequest {
        subject_token: SecretString::new(SUBJECT_A_JWT),
        subject_token_type: TokenType::AccessToken,
        actor_token: Some(SecretString::new(ACTOR_JWT)),
        actor_token_type: Some(TokenType::Jwt),
        requested_token_type: None,
        audience: req.audience.clone(),
        scopes: req.scopes.clone(),
        resource: None,
    };
    let clock: Arc<dyn Clock> = Arc::new(FixedClock(1_700_000_000));
    let provider = TokenExchangeProvider::new(TEST_ISSUER, build, endpoint.clone() as Arc<dyn TokenEndpoint>)
        .with_clock(clock);
    let req = TokenRequest {
        audience: Some("delegated-audience".to_owned()),
        scopes: vec!["impersonate".to_owned()],
        subject: None,
    };
    let token = provider.acquire(&req).await.unwrap();
    assert_eq!(token.subject.as_deref(), Some("delegated"));
    let seen = endpoint.last_request.lock().unwrap();
    assert_eq!(seen.actor_token.as_deref(), Some(ACTOR_JWT));
    assert_eq!(
        seen.actor_token_type_urn.as_deref(),
        Some("urn:ietf:params:oauth:token-type:jwt")
    );
}

#[tokio::test]
async fn exchange_cache_hits_second_call() {
    let endpoint = Arc::new(MockExchangeEndpoint::new(1_700_000_000));
    let build = |req: &TokenRequest| TokenExchangeRequest {
        subject_token: SecretString::new(SUBJECT_A_JWT),
        subject_token_type: TokenType::AccessToken,
        actor_token: None,
        actor_token_type: None,
        requested_token_type: None,
        audience: req.audience.clone(),
        scopes: req.scopes.clone(),
        resource: None,
    };
    let clock: Arc<dyn Clock> = Arc::new(FixedClock(1_700_000_000));
    let provider = TokenExchangeProvider::new(TEST_ISSUER, build, endpoint.clone() as Arc<dyn TokenEndpoint>)
        .with_clock(clock);
    let req = TokenRequest {
        audience: Some("audience-b".to_owned()),
        scopes: vec!["read".to_owned()],
        subject: None,
    };
    let first = provider.acquire(&req).await.unwrap();
    let second = provider.acquire(&req).await.unwrap();
    assert_eq!(endpoint.count.load(Ordering::SeqCst), 1, "second acquire must be a cache hit");
    assert!(Arc::ptr_eq(&first, &second));
}

#[tokio::test]
async fn unsupported_token_type_uses_other_urn() {
    let endpoint = Arc::new(MockExchangeEndpoint::new(1_700_000_000));
    let vendor_urn = "urn:example:custom";
    let build = |req: &TokenRequest| TokenExchangeRequest {
        subject_token: SecretString::new(SUBJECT_A_JWT),
        subject_token_type: TokenType::Other(vendor_urn.to_owned()),
        actor_token: None,
        actor_token_type: None,
        requested_token_type: Some(TokenType::Other(vendor_urn.to_owned())),
        audience: req.audience.clone(),
        scopes: req.scopes.clone(),
        resource: None,
    };
    let clock: Arc<dyn Clock> = Arc::new(FixedClock(1_700_000_000));
    let provider = TokenExchangeProvider::new(TEST_ISSUER, build, endpoint.clone() as Arc<dyn TokenEndpoint>)
        .with_clock(clock);
    let req = TokenRequest {
        audience: Some("audience-b".to_owned()),
        scopes: vec!["read".to_owned()],
        subject: None,
    };
    let _ = provider.acquire(&req).await.unwrap();
    let seen = endpoint.last_request.lock().unwrap();
    assert_eq!(seen.subject_token_type_urn.as_deref(), Some(vendor_urn));
    assert_eq!(seen.requested_token_type_urn.as_deref(), Some(vendor_urn));
}
