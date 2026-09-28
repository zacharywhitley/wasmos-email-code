//! WasmOS access-token substrate (design §14, §15, §17).
//!
//! This crate handles the *acquisition* + *caching* side of tokens.
//! [`AccessToken`] carries the token value plus the metadata callers
//! actually need to reason about (expiry, scopes, audience, subject,
//! issuer). [`TokenCache`] is the design §17 "central caching" seam.
//! [`ClientCredentialsProvider`] wires an abstract [`TokenEndpoint`]
//! to the cache so the same `.acquire()` call hits the network on a
//! miss and returns a cached [`Arc<AccessToken>`] on a hit.
//!
//! ## Design invariants
//!
//! - **§14 token model.** [`AccessToken::value`] is wrapped in
//!   [`SecretString`]; its `Debug` impl redacts the bytes so a
//!   stray `dbg!(token)` cannot leak them.
//! - **§17 cache invariant.** [`TokenCache::get_valid`] returns
//!   `None` for any token whose `expires_at` is within
//!   `now + skew_seconds`. This is the guarantee "never return an
//!   expired token because refresh failed" — the cache never lies
//!   about validity; the caller is responsible for the refresh
//!   round-trip, and if refresh fails, the caller sees the error,
//!   not a stale token.
//! - **`Deny != Error`** (design §27). [`TokenError`] variants are
//!   all *failures* — a successful acquisition returning a valid
//!   token is `Ok(Arc<AccessToken>)`.
//!
//! ## Scope firewall (Slice D)
//!
//! Only the `client_credentials` OAuth 2 flow is implemented.
//! `authorization_code` + PKCE needs a browser-side seam that lands
//! in a follow-on crate; `refresh_token` needs its own storage
//! semantics; `urn:ietf:params:oauth:grant-type:token-exchange`
//! needs a policy shape that hasn't materialized in a real consumer
//! yet.
//!
//! HTTP is abstracted behind [`TokenEndpoint`] — a real reqwest-backed
//! impl lives in a follow-on crate (or a feature). Tests use an
//! in-file mock.

#![deny(missing_docs)]

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;
use tokio::sync::RwLock;
use zeroize::Zeroize;

/// A token value wrapper that never leaks through `Debug`.
///
/// The wrapper's `Debug` prints `SecretString(<redacted len=N>)`.
/// The plaintext is available via [`SecretString::as_str`]; documenting
/// the exit point makes leaks reviewable. Access is deliberately
/// verbose so a leak is a design decision, not an accident.
///
/// On drop the wrapped `String`'s bytes are zeroized (`zeroize::Zeroize`).
pub struct SecretString(String);

impl SecretString {
    /// Wrap a token value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Extract the plaintext token. Callers own not leaking this —
    /// prefer [`AccessToken`]-carrying APIs.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Byte length of the wrapped value. Cheap and non-secret-revealing.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the wrapped value is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretString(<redacted len={}>)", self.0.len())
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl Clone for SecretString {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// A minted access token as returned by the token endpoint (design
/// §14 model).
///
/// `value` is the wire token — opaque bytes-as-string; callers must
/// not parse structure out of it. `expires_at` is unix seconds; a
/// value of `None` means "no expiry advertised" (rare but legal for
/// some grant types).
pub struct AccessToken {
    /// The token value — bearer / JWT / opaque, up to the issuer.
    pub value: SecretString,
    /// Unix-seconds expiry, if the issuer advertised one.
    pub expires_at: Option<u64>,
    /// Scopes granted to this token.
    pub scopes: Vec<String>,
    /// Audience (`aud`) the token was minted for.
    pub audience: Option<String>,
    /// Subject (`sub`) the token was minted for.
    pub subject: Option<String>,
    /// Issuer (`iss`) that minted this token.
    pub issuer: Option<String>,
}

impl std::fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessToken")
            .field("value", &self.value)
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .field("audience", &self.audience)
            .field("subject", &self.subject)
            .field("issuer", &self.issuer)
            .finish()
    }
}

impl AccessToken {
    /// Whether the token is still valid at `now` with `skew` slack.
    ///
    /// Same predicate as [`TokenCache::get_valid`] uses internally —
    /// exposed so a caller who already has an [`AccessToken`] in
    /// hand can check freshness without going through the cache.
    pub fn is_fresh(&self, now: u64, skew_seconds: u64) -> bool {
        match self.expires_at {
            None => true,
            Some(exp) => exp > now.saturating_add(skew_seconds),
        }
    }
}

/// A token acquisition request (design §15).
///
/// Protocol-neutral shape — the client credentials flow uses
/// `audience` + `scopes`, an authorization-code flow will
/// additionally involve a redirect URL and a code, and a workload
/// identity flow may need attested evidence. Slice D uses only the
/// fields defined here.
#[derive(Debug, Clone)]
pub struct TokenRequest {
    /// Audience / resource the caller intends to hit. Optional —
    /// providers that only mint scoped tokens ignore this.
    pub audience: Option<String>,
    /// OAuth 2 scopes.
    pub scopes: Vec<String>,
    /// The principal the caller is acting for (JWT `sub`). `None`
    /// for pure workload tokens.
    pub subject: Option<String>,
}

/// Cache key for [`TokenCache`].
///
/// Includes every dimension that changes token identity: issuer,
/// client, audience, scope set, and subject. Scope set is stored
/// pre-sorted so `["a", "b"]` and `["b", "a"]` hit the same slot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TokenCacheKey {
    /// The issuer that will mint / already minted the token.
    pub issuer: String,
    /// The OAuth client identity — for `client_credentials` this is
    /// `client_id`, for other flows it may include additional shape.
    pub client_id: String,
    /// Requested audience.
    pub audience: Option<String>,
    /// Requested scopes, pre-sorted for stable hashing.
    pub scopes: Vec<String>,
    /// Requested subject.
    pub subject: Option<String>,
}

impl TokenCacheKey {
    /// Build a cache key. Scopes are sorted internally so the caller
    /// does not have to.
    pub fn new(
        issuer: impl Into<String>,
        client_id: impl Into<String>,
        request: &TokenRequest,
    ) -> Self {
        let mut scopes = request.scopes.clone();
        scopes.sort();
        Self {
            issuer: issuer.into(),
            client_id: client_id.into(),
            audience: request.audience.clone(),
            scopes,
            subject: request.subject.clone(),
        }
    }
}

/// In-memory token cache (design §17).
///
/// The cache holds `Arc<AccessToken>`; callers clone the `Arc` when
/// they need to keep a reference. This lets a producer thread hand
/// a freshly-acquired token to any number of consumers without
/// re-locking.
///
/// **Invariant:** [`TokenCache::get_valid`] returns `None` for
/// tokens within `now + skew_seconds` of expiry. It does NOT
/// evict — an expired token stays in the map until it is either
/// overwritten by a fresh acquire or explicitly
/// [`invalidated`](TokenCache::invalidate). Callers reading through
/// `get_valid` never see stale material regardless.
#[derive(Default, Clone)]
pub struct TokenCache {
    inner: Arc<RwLock<HashMap<TokenCacheKey, Arc<AccessToken>>>>,
}

impl TokenCache {
    /// Construct an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up a fresh token.
    ///
    /// Returns `Some(...)` only if the token has no expiry or
    /// `expires_at > now + skew_seconds`. This is the "never return
    /// an expired token because refresh failed" invariant surfaced
    /// as an API guarantee (design §17).
    pub async fn get_valid(
        &self,
        key: &TokenCacheKey,
        now: u64,
        skew_seconds: u64,
    ) -> Option<Arc<AccessToken>> {
        let guard = self.inner.read().await;
        let token = guard.get(key)?;
        if token.is_fresh(now, skew_seconds) {
            Some(Arc::clone(token))
        } else {
            None
        }
    }

    /// Store `token` under `key`, overwriting any existing entry.
    pub async fn insert(&self, key: TokenCacheKey, token: AccessToken) {
        let mut guard = self.inner.write().await;
        guard.insert(key, Arc::new(token));
    }

    /// Remove `key` from the cache. No-op if the key was absent.
    pub async fn invalidate(&self, key: &TokenCacheKey) {
        let mut guard = self.inner.write().await;
        guard.remove(key);
    }

    /// Number of entries currently cached.
    pub async fn len(&self) -> usize {
        self.inner.read().await.len()
    }

    /// Whether the cache is empty.
    pub async fn is_empty(&self) -> bool {
        self.inner.read().await.is_empty()
    }
}

/// Abstract token endpoint — the OAuth 2 POST target.
///
/// Callers hand this trait to [`ClientCredentialsProvider`]. Slice D
/// provides no built-in implementation; the reqwest-backed impl lives
/// in a follow-on crate (or a `reqwest` feature flag on `wasmos-oidc`).
/// Tests use an in-file mock — see
/// `identity-wasm/wasmos-tokens/tests/end_to_end.rs`.
#[async_trait]
pub trait TokenEndpoint: Send + Sync {
    /// POST to the token endpoint for the `client_credentials` grant.
    ///
    /// Implementations MUST return [`TokenError::Unauthorized`] on
    /// 401 responses and [`TokenError::InvalidGrant`] on 400 with an
    /// `invalid_grant` code. Everything else surfaces as
    /// [`TokenError::EndpointFailure`].
    async fn client_credentials(
        &self,
        client_id: &str,
        client_secret: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError>;
}

/// Injectable clock for [`ClientCredentialsProvider`].
///
/// Tests pass a `MockClock` that advances on demand; production
/// callers pass [`SystemClock`] which reads `SystemTime::now()`.
/// This mirrors the sync-verifier design in `wasmos-oidc::verify_jwt`
/// where `now: u64` is a parameter — determinism first.
pub trait Clock: Send + Sync {
    /// Current unix-seconds wall time.
    fn now(&self) -> u64;
}

/// A [`Clock`] backed by the system clock. `now()` reads
/// `SystemTime::UNIX_EPOCH`; a system clock that returns pre-1970
/// times returns `0`.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

/// Provider for the OAuth 2 `client_credentials` grant (RFC 6749 §4.4).
///
/// Wires a [`TokenEndpoint`] to a [`TokenCache`] and an injectable
/// [`Clock`]. On [`acquire`](Self::acquire):
///
/// 1. Build a [`TokenCacheKey`] from the request.
/// 2. Check the cache via [`TokenCache::get_valid`] at `clock.now()`
///    with `skew_seconds` slack. Hit → return the cached `Arc`.
/// 3. Miss → call `endpoint.client_credentials(...)`, insert the
///    result into the cache, return the fresh `Arc`.
///
/// Failure never yields a stale token (design §17 invariant): if
/// the endpoint call fails, the caller sees [`TokenError`], not a
/// cached-but-expired value.
pub struct ClientCredentialsProvider {
    issuer: String,
    client_id: String,
    client_secret: SecretString,
    endpoint: Arc<dyn TokenEndpoint>,
    cache: TokenCache,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
}

impl ClientCredentialsProvider {
    /// Construct a provider.
    pub fn new(
        issuer: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: SecretString,
        endpoint: Arc<dyn TokenEndpoint>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            client_id: client_id.into(),
            client_secret,
            endpoint,
            cache: TokenCache::new(),
            clock: Arc::new(SystemClock),
            skew_seconds: 60,
        }
    }

    /// Override the injected clock. Tests use this to drive expiry.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Override the clock skew tolerance (default 60 seconds,
    /// matching `wasmos-oidc::VerifyOptions`).
    pub fn with_clock_skew(mut self, seconds: u64) -> Self {
        self.skew_seconds = seconds;
        self
    }

    /// Access to the underlying cache — used by tests and by callers
    /// that want to invalidate on their own signal.
    pub fn cache(&self) -> &TokenCache {
        &self.cache
    }
}

#[async_trait]
impl TokenProvider for ClientCredentialsProvider {
    async fn acquire(&self, request: &TokenRequest) -> Result<Arc<AccessToken>, TokenError> {
        let key = TokenCacheKey::new(&self.issuer, &self.client_id, request);
        let now = self.clock.now();
        if let Some(token) = self.cache.get_valid(&key, now, self.skew_seconds).await {
            return Ok(token);
        }
        let fresh = self
            .endpoint
            .client_credentials(
                &self.client_id,
                self.client_secret.as_str(),
                request.audience.as_deref(),
                &request.scopes,
            )
            .await?;
        self.cache.insert(key.clone(), fresh).await;
        // Retrieve the freshly-inserted Arc so the caller and cache
        // share pointer identity — that identity is what
        // `Arc::ptr_eq` on subsequent hits keys on.
        self.cache
            .get_valid(&key, now, self.skew_seconds)
            .await
            .ok_or_else(|| {
                TokenError::Internal(
                    "freshly inserted token was not fresh - clock or skew misconfigured".into(),
                )
            })
    }
}

/// Trait every token acquisition path implements.
///
/// Different flows (client_credentials today; authorization_code,
/// refresh_token, token-exchange, workload-identity in later slices)
/// each ship as their own implementation of this trait so callers
/// program against one shape (design §15).
#[async_trait]
pub trait TokenProvider: Send + Sync {
    /// Acquire a token for `request`. The returned `Arc` allows
    /// zero-copy sharing among consumers.
    async fn acquire(&self, request: &TokenRequest) -> Result<Arc<AccessToken>, TokenError>;
}

/// Failure modes from token acquisition (design §27 taxonomy).
///
/// `Deny != Error` — a valid deny decision from a resource server
/// is not modelled here; that lives at the authorization layer
/// (Slice E, `wasmos:authorization`).
#[derive(Debug, Error)]
pub enum TokenError {
    /// The endpoint returned something other than an OAuth-shaped
    /// error — network failure, malformed response, unexpected 5xx.
    #[error("token endpoint failure: {0}")]
    EndpointFailure(String),

    /// The endpoint replied 401. Callers may want to prompt the user
    /// / re-derive workload evidence / rotate the client secret.
    #[error("unauthorized")]
    Unauthorized,

    /// The endpoint replied with an OAuth `invalid_grant` (RFC 6749
    /// §5.2). The wrapped string is the response's `error_description`
    /// if any.
    #[error("invalid grant: {0}")]
    InvalidGrant(String),

    /// Unexpected internal condition (misconfigured skew, clock
    /// skew rolling backwards, etc.).
    #[error("internal error: {0}")]
    Internal(String),
}
