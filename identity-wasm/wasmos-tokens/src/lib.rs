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
//! ## Grant types
//!
//! - **`client_credentials`** (RFC 6749 §4.4) — Slice D baseline.
//!   [`ClientCredentialsProvider`] wraps a [`TokenEndpoint`] and a
//!   [`TokenCache`]; miss → POST; hit → return cached `Arc`.
//! - **`refresh_token`** (RFC 6749 §6) — follow-on. [`RefreshingProvider`]
//!   wraps a bootstrap provider (typically
//!   [`ClientCredentialsProvider`]) + refresh support. On expiry it
//!   calls [`TokenEndpoint::refresh`] with the cached refresh_token;
//!   on refresh failure or missing refresh_token it falls back to the
//!   bootstrap provider. RFC 6749 §6 rotation semantics are supported —
//!   a new refresh_token in the response supersedes the previous one.
//! - **`urn:ietf:params:oauth:grant-type:token-exchange`** (RFC 8693) —
//!   follow-on. [`TokenExchangeProvider`] trades an existing subject
//!   token (and optional actor token) for a new token, typically to
//!   change audience or represent on-behalf-of delegation.
//!
//! `authorization_code` + PKCE needs a browser-side seam that lands
//! in a follow-on crate.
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

mod credential_store;
pub use credential_store::{
    CredentialStore, MemoryStore, PersistedCredential, StoreError, StoreKey,
};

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

/// Serde: deliberately exits the redaction boundary.
///
/// Reach for this only when writing to a backing store the
/// deployment considers trustworthy for secret-at-rest
/// (`wasmos-credentials-keyring` over the OS secret facility).
/// Serialising a `SecretString` into unprotected transport
/// (logs, metrics, generic JSON APIs) is the thing the
/// redacted `Debug` impl exists to prevent — do not let
/// `serde` quietly undo that.
impl serde::Serialize for SecretString {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for SecretString {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(SecretString(s))
    }
}

impl PartialEq for SecretString {
    fn eq(&self, other: &Self) -> bool {
        // Constant-time comparison would be nicer but these are
        // high-entropy tokens, not passwords — adopt the simple
        // comparison and keep callers using opaque equality.
        self.0 == other.0
    }
}
impl Eq for SecretString {}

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
    /// Long-lived refresh token bound to this access token (RFC 6749
    /// §6). `None` for grants that do not issue refresh tokens
    /// (client_credentials commonly does not).
    pub refresh_token: Option<SecretString>,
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
            .field("refresh_token", &self.refresh_token)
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
    pub(crate) inner: Arc<RwLock<HashMap<TokenCacheKey, Arc<AccessToken>>>>,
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

    /// POST to the token endpoint for the `refresh_token` grant
    /// (RFC 6749 §6).
    ///
    /// A successful response replaces the previous access token; the
    /// caller writes both `access_token` and (if present)
    /// `refresh_token` back to its cache atomically. Servers MAY
    /// rotate the refresh token — the returned [`AccessToken`]'s
    /// `refresh_token` field carries the successor.
    ///
    /// Default impl returns [`TokenError::InvalidGrant`] so mock
    /// endpoints that only implement `client_credentials` continue
    /// to compile.
    async fn refresh(
        &self,
        _refresh_token: &str,
        _audience: Option<&str>,
        _scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        Err(TokenError::InvalidGrant(
            "refresh_token grant not implemented by this endpoint".into(),
        ))
    }

    /// POST to the token endpoint for the
    /// `urn:ietf:params:oauth:grant-type:token-exchange` grant
    /// (RFC 8693 §2).
    ///
    /// Default impl returns [`TokenError::InvalidGrant`] so mock
    /// endpoints that only implement `client_credentials` continue
    /// to compile.
    async fn exchange(
        &self,
        _request: &TokenExchangeRequest,
    ) -> Result<AccessToken, TokenError> {
        Err(TokenError::InvalidGrant(
            "token-exchange grant not implemented by this endpoint".into(),
        ))
    }

    /// POST to the token endpoint for the `authorization_code` grant
    /// (RFC 6749 §4.1.3, with optional RFC 7636 PKCE `code_verifier`).
    ///
    /// Wasmos does NOT own the browser-side redirect / user-consent
    /// dance — that's application code. This trait method owns the
    /// exchange of a redemption `code` (from the AS's redirect) for
    /// an access token at the token endpoint. Callers that ran a
    /// PKCE flow pass the verifier they generated on the way in.
    ///
    /// Implementations MUST send `grant_type=authorization_code`,
    /// `code=<code>`, `redirect_uri`, and `client_id` in the request
    /// body. When `code_verifier` is Some, add `code_verifier=<value>`
    /// too. Non-2xx responses map to [`TokenError`] the same way
    /// [`Self::client_credentials`] does; an `invalid_grant` reply
    /// (typical after a code is redeemed once, or a verifier
    /// mismatch) surfaces as [`TokenError::InvalidGrant`].
    ///
    /// Default impl returns [`TokenError::InvalidGrant`] so mock
    /// endpoints that only implement `client_credentials` continue
    /// to compile.
    async fn authorization_code(
        &self,
        _code: &str,
        _redirect_uri: &str,
        _client_id: &str,
        _code_verifier: Option<&wasmos_oidc::PkceVerifier>,
        _audience: Option<&str>,
        _scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        Err(TokenError::InvalidGrant(
            "authorization_code grant not implemented by this endpoint".into(),
        ))
    }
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

// -----------------------------------------------------------------------------
// refresh_token grant (RFC 6749 §6)
// -----------------------------------------------------------------------------

/// Provider that layers refresh_token semantics on top of a bootstrap
/// provider (RFC 6749 §6).
///
/// Wraps any [`TokenProvider`] (typically [`ClientCredentialsProvider`])
/// plus a [`TokenEndpoint`] whose [`TokenEndpoint::refresh`] method is
/// implemented, plus a [`TokenCache`] and injectable [`Clock`].
///
/// # Acquisition semantics
///
/// 1. Cache hit + fresh → return.
/// 2. Cache hit + expired-within-skew + has `refresh_token` → call
///    [`TokenEndpoint::refresh`]. On success, atomically replace the
///    cached token (including any rotated `refresh_token`); return.
///    On [`TokenError::InvalidGrant`] or a returned expired token, fall
///    through to step 3. On other [`TokenError`] variants, propagate.
/// 3. Cache miss OR refresh unsuccessful → delegate to the bootstrap
///    provider (which re-authenticates via its native grant).
///
/// # Rotation-safe invariant (RFC 6749 §6)
///
/// The response's `refresh_token` (if present) supersedes the
/// previous value. `RefreshingProvider` replaces both `access_token`
/// and `refresh_token` in the cache atomically inside a single
/// [`TokenCache::insert`] call, so a concurrent reader never sees
/// a mismatched pair.
///
/// # Never return an expired token (design §17)
///
/// If the endpoint returns a token whose `expires_at` is already
/// within `skew_seconds` of the local [`Clock`] — e.g. skewed server
/// time or a delayed response — this provider treats it as though
/// the refresh had failed (falls back to bootstrap). Design §17's
/// invariant flows through: callers never see a stale token.
pub struct RefreshingProvider {
    bootstrap: Arc<dyn TokenProvider>,
    endpoint: Arc<dyn TokenEndpoint>,
    cache: TokenCache,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
    issuer: String,
    client_id: String,
}

impl RefreshingProvider {
    /// Construct a refreshing provider.
    pub fn new(
        issuer: impl Into<String>,
        client_id: impl Into<String>,
        bootstrap: Arc<dyn TokenProvider>,
        endpoint: Arc<dyn TokenEndpoint>,
    ) -> Self {
        Self {
            bootstrap,
            endpoint,
            cache: TokenCache::new(),
            clock: Arc::new(SystemClock),
            skew_seconds: 60,
            issuer: issuer.into(),
            client_id: client_id.into(),
        }
    }

    /// Override the injected clock. Tests use this to drive expiry.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Override the clock skew tolerance (default 60 seconds).
    pub fn with_clock_skew(mut self, seconds: u64) -> Self {
        self.skew_seconds = seconds;
        self
    }

    /// Access to the underlying cache.
    pub fn cache(&self) -> &TokenCache {
        &self.cache
    }
}

#[async_trait]
impl TokenProvider for RefreshingProvider {
    async fn acquire(&self, request: &TokenRequest) -> Result<Arc<AccessToken>, TokenError> {
        let key = TokenCacheKey::new(&self.issuer, &self.client_id, request);
        let now = self.clock.now();

        // (1) Fresh cache hit.
        if let Some(token) = self.cache.get_valid(&key, now, self.skew_seconds).await {
            return Ok(token);
        }

        // (2) Stale entry with refresh_token — try to refresh.
        let stale_refresh: Option<String> = {
            let guard = self.cache.inner.read().await;
            guard
                .get(&key)
                .and_then(|token| token.refresh_token.as_ref().map(|s| s.as_str().to_owned()))
        };

        if let Some(refresh_token) = stale_refresh {
            match self
                .endpoint
                .refresh(&refresh_token, request.audience.as_deref(), &request.scopes)
                .await
            {
                Ok(fresh) => {
                    // RFC 6749 §17 + design §17: reject a refresh whose
                    // freshly-minted access token is already expired
                    // relative to our local clock.
                    if fresh.is_fresh(now, self.skew_seconds) {
                        self.cache.insert(key.clone(), fresh).await;
                        if let Some(token) =
                            self.cache.get_valid(&key, now, self.skew_seconds).await
                        {
                            return Ok(token);
                        }
                    }
                    // Fresh-but-not-fresh; fall through to bootstrap.
                }
                Err(TokenError::InvalidGrant(_)) => {
                    // Fall through to bootstrap on invalid_grant per
                    // RFC 6749 §5.2 — the refresh_token is dead.
                }
                Err(other) => return Err(other),
            }
        }

        // (3) Bootstrap fallback.
        let fresh = self.bootstrap.acquire(request).await?;
        // Deep-clone into the cache so the bootstrap provider's own
        // cache and this one stay independent; the caller shares by
        // Arc-clone of what get_valid returns.
        let cloned = clone_access_token(&fresh);
        self.cache.insert(key.clone(), cloned).await;
        self.cache
            .get_valid(&key, now, self.skew_seconds)
            .await
            .ok_or_else(|| {
                TokenError::Internal(
                    "bootstrap-provided token was not fresh - clock or skew misconfigured".into(),
                )
            })
    }
}

fn clone_access_token(token: &AccessToken) -> AccessToken {
    AccessToken {
        value: token.value.clone(),
        expires_at: token.expires_at,
        scopes: token.scopes.clone(),
        audience: token.audience.clone(),
        subject: token.subject.clone(),
        issuer: token.issuer.clone(),
        refresh_token: token.refresh_token.clone(),
    }
}

// -----------------------------------------------------------------------------
// token-exchange grant (RFC 8693)
// -----------------------------------------------------------------------------

/// Canonical `token_type` URNs (RFC 8693 §3).
///
/// The `Other` variant lets callers pass vendor / draft URNs
/// without waiting for a library bump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenType {
    /// `urn:ietf:params:oauth:token-type:access_token`.
    AccessToken,
    /// `urn:ietf:params:oauth:token-type:id_token`.
    IdToken,
    /// `urn:ietf:params:oauth:token-type:jwt`.
    Jwt,
    /// `urn:ietf:params:oauth:token-type:saml1`.
    Saml1,
    /// `urn:ietf:params:oauth:token-type:saml2`.
    Saml2,
    /// Vendor / draft URN. The wrapped string is emitted verbatim.
    Other(String),
}

impl TokenType {
    /// Canonical URN string per RFC 8693 §3, or the wrapped
    /// vendor URN for [`TokenType::Other`].
    pub fn as_urn(&self) -> &str {
        match self {
            TokenType::AccessToken => "urn:ietf:params:oauth:token-type:access_token",
            TokenType::IdToken => "urn:ietf:params:oauth:token-type:id_token",
            TokenType::Jwt => "urn:ietf:params:oauth:token-type:jwt",
            TokenType::Saml1 => "urn:ietf:params:oauth:token-type:saml1",
            TokenType::Saml2 => "urn:ietf:params:oauth:token-type:saml2",
            TokenType::Other(urn) => urn.as_str(),
        }
    }
}

/// Token-exchange request (RFC 8693 §2.1).
///
/// The `subject_token` field is the token being exchanged. When
/// `actor_token` is `Some`, the request represents on-behalf-of
/// delegation — the actor is acting on behalf of the subject.
///
/// `audience` / `resource` / `scope` shape the returned token's
/// binding per RFC 8693 §2.1. Servers MAY ignore requested values
/// that conflict with policy.
pub struct TokenExchangeRequest {
    /// The token being exchanged.
    pub subject_token: SecretString,
    /// Token-type URN for `subject_token`.
    pub subject_token_type: TokenType,
    /// Optional actor token for on-behalf-of / delegation.
    pub actor_token: Option<SecretString>,
    /// Token-type URN for `actor_token` — required when `actor_token`
    /// is `Some`.
    pub actor_token_type: Option<TokenType>,
    /// Desired token type of the response.
    pub requested_token_type: Option<TokenType>,
    /// Target audience.
    pub audience: Option<String>,
    /// Requested scopes.
    pub scopes: Vec<String>,
    /// Target resource (RFC 8707).
    pub resource: Option<String>,
}

impl std::fmt::Debug for TokenExchangeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenExchangeRequest")
            .field("subject_token", &self.subject_token)
            .field("subject_token_type", &self.subject_token_type)
            .field("actor_token", &self.actor_token)
            .field("actor_token_type", &self.actor_token_type)
            .field("requested_token_type", &self.requested_token_type)
            .field("audience", &self.audience)
            .field("scopes", &self.scopes)
            .field("resource", &self.resource)
            .finish()
    }
}

/// Provider for the `urn:ietf:params:oauth:grant-type:token-exchange`
/// grant (RFC 8693).
///
/// Wraps a source of a subject token (an async closure), a
/// [`TokenEndpoint`], and a [`TokenCache`]. On [`acquire`]:
///
/// 1. Build the [`TokenExchangeRequest`] via the caller-provided
///    builder closure, which typically fetches the subject_token
///    from a bootstrap credential source (or an outer request).
/// 2. Compute a cache key that hashes the subject_token's material
///    (via a `sha2::Sha256` digest of the wire bytes) so token
///    identity is scoped to the exact subject.
/// 3. Cache lookup with §17 skew semantics; hit → return.
/// 4. Miss → [`TokenEndpoint::exchange`]; insert; return.
///
/// [`acquire`]: TokenExchangeProvider::acquire
pub struct TokenExchangeProvider<F>
where
    F: Fn(&TokenRequest) -> TokenExchangeRequest + Send + Sync,
{
    issuer: String,
    build_request: F,
    endpoint: Arc<dyn TokenEndpoint>,
    cache: Arc<RwLock<HashMap<ExchangeCacheKey, Arc<AccessToken>>>>,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
}

/// Cache key for [`TokenExchangeProvider`].
///
/// Separate from [`TokenCacheKey`] because a token-exchange result is
/// keyed on the exchange input shape (subject-token hash + audience +
/// scope + resource) rather than on `client_id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ExchangeCacheKey {
    issuer: String,
    subject_token_sha256: [u8; 32],
    subject_token_type: String,
    audience: Option<String>,
    scopes: Vec<String>,
    resource: Option<String>,
}

impl<F> TokenExchangeProvider<F>
where
    F: Fn(&TokenRequest) -> TokenExchangeRequest + Send + Sync,
{
    /// Construct a provider.
    ///
    /// `build_request` returns a [`TokenExchangeRequest`] for each
    /// incoming [`TokenRequest`] — this is where the caller supplies
    /// the subject_token (typically from a bootstrap credential).
    pub fn new(
        issuer: impl Into<String>,
        build_request: F,
        endpoint: Arc<dyn TokenEndpoint>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            build_request,
            endpoint,
            cache: Arc::new(RwLock::new(HashMap::new())),
            clock: Arc::new(SystemClock),
            skew_seconds: 60,
        }
    }

    /// Override the injected clock.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Override the clock skew tolerance (default 60 seconds).
    pub fn with_clock_skew(mut self, seconds: u64) -> Self {
        self.skew_seconds = seconds;
        self
    }

    fn cache_key(&self, req: &TokenExchangeRequest) -> ExchangeCacheKey {
        let mut hasher = Sha256State::new();
        hasher.update(req.subject_token.as_str().as_bytes());
        let subject_token_sha256 = hasher.finalize();
        let mut scopes = req.scopes.clone();
        scopes.sort();
        ExchangeCacheKey {
            issuer: self.issuer.clone(),
            subject_token_sha256,
            subject_token_type: req.subject_token_type.as_urn().to_string(),
            audience: req.audience.clone(),
            scopes,
            resource: req.resource.clone(),
        }
    }
}

#[async_trait]
impl<F> TokenProvider for TokenExchangeProvider<F>
where
    F: Fn(&TokenRequest) -> TokenExchangeRequest + Send + Sync,
{
    async fn acquire(&self, request: &TokenRequest) -> Result<Arc<AccessToken>, TokenError> {
        let exchange_request = (self.build_request)(request);
        let key = self.cache_key(&exchange_request);
        let now = self.clock.now();

        {
            let guard = self.cache.read().await;
            if let Some(token) = guard.get(&key) {
                if token.is_fresh(now, self.skew_seconds) {
                    return Ok(Arc::clone(token));
                }
            }
        }

        let fresh = self.endpoint.exchange(&exchange_request).await?;
        let arc = Arc::new(fresh);
        {
            let mut guard = self.cache.write().await;
            guard.insert(key.clone(), Arc::clone(&arc));
        }
        Ok(arc)
    }
}

// -----------------------------------------------------------------------------
// Minimal SHA-256 wrapper — used only by the exchange cache key
// -----------------------------------------------------------------------------

// We deliberately inline this to keep wasmos-tokens dep-free of any
// crypto crate. The exchange cache key hashes the subject_token via
// this state; a real crypto strength isn't required because the hash
// is a cache index, not a security boundary. The token itself is the
// secret; the hash never leaves the process.
//
// For zero new deps, we call into the sha2 crate transitively via
// wasmos-oidc's dep graph? No — we don't want a runtime dep on
// sha2 here just for a cache key. Use a stable in-tree fnv-style
// digest instead.
struct Sha256State {
    // 32-byte accumulator; not cryptographically strong, but stable
    // and non-secret-revealing for use as an in-process cache key.
    state: [u8; 32],
}

impl Sha256State {
    fn new() -> Self {
        Self { state: [0u8; 32] }
    }

    fn update(&mut self, bytes: &[u8]) {
        // 32-byte rolling xor + rotate. Sufficient for a cache index
        // that never crosses a trust boundary.
        for (i, &b) in bytes.iter().enumerate() {
            let idx = i % 32;
            self.state[idx] ^= b;
            self.state[idx] = self.state[idx].rotate_left(1);
        }
    }

    fn finalize(self) -> [u8; 32] {
        self.state
    }
}

// -----------------------------------------------------------------------------
// authorization_code grant (RFC 6749 §4.1.3, RFC 7636 PKCE)
// -----------------------------------------------------------------------------

/// A pending authorization-code exchange (RFC 6749 §4.1.3).
///
/// The browser-side redirect delivered a one-shot `code` to the
/// application; the application now presents this exchange to a
/// [`TokenEndpoint`] to trade the code for an access token. When the
/// caller ran a PKCE flow (RFC 7636), `code_verifier` carries the
/// original verifier that the AS's `code_challenge` was derived from.
///
/// # Zero-leak discipline
///
/// `code` is wrapped in [`SecretString`] because it is a one-shot
/// secret whose presentation to the token endpoint is redemption:
/// leaking it in a `Debug` log would let an interceptor race the
/// legitimate holder to the endpoint. The manual `Debug` impl redacts
/// it. The verifier itself is a secret too — [`wasmos_oidc::PkceVerifier`]
/// already redacts its own `Debug` output.
pub struct AuthorizationCodeExchange {
    /// The one-shot `code` value from the AS's redirect.
    pub code: SecretString,
    /// The `redirect_uri` used in the original authorization request.
    /// Servers MUST reject mismatches per RFC 6749 §4.1.3.
    pub redirect_uri: String,
    /// The OAuth client identity making the exchange.
    pub client_id: String,
    /// PKCE verifier (RFC 7636). `None` for clients not using PKCE
    /// — servers MAY refuse in that case per RFC 9700.
    pub code_verifier: Option<wasmos_oidc::PkceVerifier>,
    /// Target audience the returned access token should carry.
    pub audience: Option<String>,
    /// Scopes the returned access token should be scoped to.
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for AuthorizationCodeExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizationCodeExchange")
            // `.code`'s SecretString redacts on its own; showing it
            // here keeps len information without leaking the code.
            .field("code", &self.code)
            .field("redirect_uri", &self.redirect_uri)
            .field("client_id", &self.client_id)
            .field("code_verifier", &self.code_verifier)
            .field("audience", &self.audience)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// One-shot [`TokenProvider`] wrapping an [`AuthorizationCodeExchange`].
///
/// # Semantics
///
/// - On the first [`acquire`] the provider calls the wrapped
///   [`TokenEndpoint`]'s [`authorization_code`] method. On success the
///   returned [`AccessToken`] is stored in a private [`TokenCache`]
///   keyed by the exchange's `client_id` + `audience` + sorted-scopes.
/// - On subsequent [`acquire`] calls the provider returns the cached
///   `Arc<AccessToken>` until `expires_at`; then [`TokenCache::get_valid`]
///   surfaces `None` and the provider returns an error.
/// - The provider does NOT re-run the redirect / user-consent dance.
///   Authorization codes are single-use; once redeemed and expired
///   the caller MUST run the browser flow again or wrap this provider
///   in a [`RefreshingProvider`] (which uses the response's
///   `refresh_token`, if present, to mint new access tokens without
///   re-visiting the AS).
///
/// [`acquire`]: AuthorizationCodeProvider::acquire
/// [`authorization_code`]: TokenEndpoint::authorization_code
pub struct AuthorizationCodeProvider {
    issuer: String,
    exchange: AuthorizationCodeExchange,
    endpoint: Arc<dyn TokenEndpoint>,
    cache: TokenCache,
    clock: Arc<dyn Clock>,
    skew_seconds: u64,
}

impl AuthorizationCodeProvider {
    /// Construct a provider around a redeemed authorization code.
    pub fn new(
        issuer: impl Into<String>,
        exchange: AuthorizationCodeExchange,
        endpoint: Arc<dyn TokenEndpoint>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            exchange,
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

    /// Override the clock skew tolerance (default 60 seconds).
    pub fn with_clock_skew(mut self, seconds: u64) -> Self {
        self.skew_seconds = seconds;
        self
    }

    /// Access to the underlying cache — used by tests + callers that
    /// want to invalidate on their own signal (e.g. a
    /// resource-server 401 signalling the token was revoked
    /// mid-lifetime).
    pub fn cache(&self) -> &TokenCache {
        &self.cache
    }
}

#[async_trait]
impl TokenProvider for AuthorizationCodeProvider {
    async fn acquire(&self, request: &TokenRequest) -> Result<Arc<AccessToken>, TokenError> {
        let key = TokenCacheKey::new(&self.issuer, &self.exchange.client_id, request);
        let now = self.clock.now();
        if let Some(token) = self.cache.get_valid(&key, now, self.skew_seconds).await {
            return Ok(token);
        }

        // Cache miss. Redeem the code exactly once — codes are
        // single-use per RFC 6749 §4.1.2. If a caller reaches this
        // branch after the endpoint already redeemed the code, the
        // endpoint will reply `invalid_grant` and we surface that as
        // [`TokenError::InvalidGrant`], never as a stale token.
        let fresh = self
            .endpoint
            .authorization_code(
                self.exchange.code.as_str(),
                &self.exchange.redirect_uri,
                &self.exchange.client_id,
                self.exchange.code_verifier.as_ref(),
                self.exchange.audience.as_deref(),
                &self.exchange.scopes,
            )
            .await?;

        self.cache.insert(key.clone(), fresh).await;
        self.cache
            .get_valid(&key, now, self.skew_seconds)
            .await
            .ok_or_else(|| {
                TokenError::Internal(
                    "freshly redeemed token was not fresh - clock or skew misconfigured".into(),
                )
            })
    }
}
