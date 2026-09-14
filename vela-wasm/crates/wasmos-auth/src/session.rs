//! Session middleware + Session/CSRF/PKCE primitives.
//!
//! Per D-015 §"Secure defaults" and the Phase-1 commitment locked
//! earlier this session, Vela's default session model is
//! **server-backed cookie sessions** — not holder-carried tokens.
//! Holder-carried FortuneCookie lands in Phase-2.
//!
//! The middleware:
//!
//! 1. Reads the session cookie (`vela.sid`) — HMAC-SHA256-signed with a
//!    runtime-supplied secret to detect tampering.
//! 2. Looks the session id up in a [`SessionStore`]. If a live
//!    [`Session`] is found, the associated
//!    [`crate::types::PrincipalRecord`] is placed on the request
//!    extensions where the [`crate::extractor::Principal`] extractor
//!    reads it.
//! 3. Issues a fresh CSRF token via a second cookie
//!    (`vela.csrf`) — readable so JS can echo it in the
//!    `X-Vela-CSRF` header on unsafe methods (POST/PUT/PATCH/DELETE).
//!    Validation is a helper the handler / a downstream middleware
//!    calls via [`Csrf::validate`].
//!
//! PKCE helpers are exposed as free functions ([`PkceChallenge::random`]
//! + [`PkceChallenge::verify`]); the OIDC provider (PR 5) uses them
//! during the OAuth 2.0 authorization-code flow. This module does not
//! enforce PKCE — providers do.
//!
//! # Divergence from `passkey-server`
//!
//! `passkey-server`'s [`Principal`][pk] carries `session_id`,
//! `expires_at_ms`, `credential_id`, and a `BTreeMap<String,String>`
//! claims bag. Vela's [`crate::types::PrincipalRecord`] carries `id`,
//! `kind`, `issuer`, and an *optional* claim vector keyed by URI
//! (per D-016's identity/authority split). The passkey adapter (PR 4)
//! will need to project passkey-server's shape onto this one; the
//! mapping is straightforward but is explicitly the passkey adapter's
//! job, not this crate's.
//!
//! [pk]: https://github.com/tegmentum/passkey-server

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{HeaderName, HeaderValue, COOKIE, SET_COOKIE};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::{URL_SAFE_NO_PAD, URL_SAFE_NO_PAD as B64URL};
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;
use tracing::debug;

use crate::types::PrincipalRecord;

type HmacSha256 = Hmac<Sha256>;

/// The cookie the middleware reads/writes for the session id.
pub const SESSION_COOKIE_NAME: &str = "vela.sid";
/// The cookie the middleware issues carrying the current CSRF token.
/// Readable by JS on purpose — the double-submit pattern echoes the
/// value back in the `X-Vela-CSRF` header.
pub const CSRF_COOKIE_NAME: &str = "vela.csrf";
/// The header the CSRF validator reads.
pub const CSRF_HEADER_NAME: &str = "x-vela-csrf";

/// Runtime-supplied HMAC secret. Wrap it once at startup — the layer
/// keeps a clone per request.
#[derive(Clone)]
pub struct SigningKey(Arc<[u8]>);

impl SigningKey {
    /// Wrap a byte string. Must be at least 32 bytes (256 bits) —
    /// panics otherwise. Rotating the key invalidates every existing
    /// session cookie (existing sessions read as tampered).
    #[must_use]
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        let bytes = bytes.into();
        assert!(
            bytes.len() >= 32,
            "SigningKey must be at least 32 bytes; got {}",
            bytes.len()
        );
        Self(bytes)
    }

    /// Generate a fresh 32-byte random key. Convenient for tests /
    /// examples; production wires an operator-supplied secret from
    /// KMS / env.
    #[must_use]
    pub fn generate() -> Self {
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        Self::new(Vec::from(key))
    }
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Do NOT dump the secret.
        f.debug_struct("SigningKey").field("len", &self.0.len()).finish()
    }
}

/// Opaque session identifier — random 32 bytes, url-safe base64. Held
/// in the cookie (with an HMAC tag) and used as the key into the
/// [`SessionStore`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SessionId(pub String);

impl SessionId {
    /// Generate a fresh random session id.
    #[must_use]
    pub fn random() -> Self {
        let mut buf = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut buf);
        Self(URL_SAFE_NO_PAD.encode(buf))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The server-side session record. Deliberately minimal — anything
/// richer is a provider concern (per the task brief's scope
/// discipline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub principal: PrincipalRecord,
    /// Absolute expiry as unix-epoch milliseconds.
    pub expires_at_ms: u64,
    /// Opaque handle for revocation lookup — a session store that
    /// coordinates with an upstream authority service records this so
    /// `logout` on another device can invalidate this session. Distinct
    /// from `SessionId` so the store can rotate the id without churning
    /// the revocation channel.
    pub revocation_id: Arc<str>,
}

impl Session {
    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

/// Errors surfaced by the session cookie codec.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session cookie is malformed")]
    Malformed,
    #[error("session cookie signature did not verify")]
    BadSignature,
    #[error("session cookie is base64-invalid: {0}")]
    Encoding(String),
}

/// The wire encoding for the session cookie: `"<sid>.<b64(hmac)>"`.
///
/// Payload is the session id string; the tag is HMAC-SHA256 of the
/// session id under the [`SigningKey`]. Kept as a small newtype so the
/// codec is centralised and testable.
pub struct SessionCookie;

impl SessionCookie {
    /// Sign `sid` under `key`, producing the cookie value.
    #[must_use]
    pub fn sign(sid: &SessionId, key: &SigningKey) -> String {
        let tag = hmac(&key.0, sid.0.as_bytes());
        format!("{}.{}", sid.0, B64URL.encode(tag))
    }

    /// Verify + parse a cookie value back into a [`SessionId`].
    pub fn verify(value: &str, key: &SigningKey) -> Result<SessionId, SessionError> {
        let (sid, tag_b64) = value.rsplit_once('.').ok_or(SessionError::Malformed)?;
        let expected = hmac(&key.0, sid.as_bytes());
        let actual = B64URL
            .decode(tag_b64)
            .map_err(|e| SessionError::Encoding(e.to_string()))?;
        if !ct_eq(&expected, &actual) {
            return Err(SessionError::BadSignature);
        }
        Ok(SessionId(sid.to_owned()))
    }
}

/// Constant-time byte comparison. Per D-015 §"Secure defaults"
/// constant-time credential comparisons.
#[must_use]
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn hmac(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any key length");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

/// Pluggable session storage. Every provider adapter (`@vela/identity-*`)
/// picks its backend — an in-memory `HashMap` for local dev, Redis for
/// a stateful production deployment, a shared KV store when
/// multi-region.
#[async_trait::async_trait]
pub trait SessionStore: Send + Sync {
    /// Persist a new session, returning the id that should be sent to
    /// the client.
    async fn insert(&self, session: Session) -> Result<SessionId, SessionError>;

    /// Look up an id. Returns `None` if the session is missing,
    /// expired, or revoked. Expiry is checked here so stale entries
    /// don't leak.
    async fn get(&self, sid: &SessionId, now_ms: u64) -> Option<Session>;

    /// Revoke a session by id. Idempotent — an unknown id is a no-op.
    async fn revoke(&self, sid: &SessionId);
}

/// Default in-memory backend. Convenient for tests + `vela dev`; a
/// production deployment ships its own backing store.
#[derive(Debug, Default)]
pub struct MemorySessionStore {
    inner: RwLock<HashMap<SessionId, Session>>,
}

#[async_trait::async_trait]
impl SessionStore for MemorySessionStore {
    async fn insert(&self, session: Session) -> Result<SessionId, SessionError> {
        let sid = SessionId::random();
        self.inner.write().await.insert(sid.clone(), session);
        Ok(sid)
    }

    async fn get(&self, sid: &SessionId, now_ms: u64) -> Option<Session> {
        let guard = self.inner.read().await;
        let s = guard.get(sid)?.clone();
        if s.is_expired(now_ms) {
            return None;
        }
        Some(s)
    }

    async fn revoke(&self, sid: &SessionId) {
        self.inner.write().await.remove(sid);
    }
}

// ---------------------------------------------------------------------
// CSRF
// ---------------------------------------------------------------------

/// Errors from CSRF token validation.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CsrfError {
    #[error("CSRF header missing")]
    Missing,
    #[error("CSRF token did not match cookie")]
    Mismatch,
}

/// Double-submit-cookie CSRF helper. Static — the middleware issues
/// tokens; handlers call [`Csrf::validate`] on unsafe methods.
pub struct Csrf;

impl Csrf {
    /// Mint a fresh 32-byte random token (url-safe base64).
    #[must_use]
    pub fn mint() -> String {
        let mut buf = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut buf);
        URL_SAFE_NO_PAD.encode(buf)
    }

    /// Validate that the header-carried CSRF token matches the
    /// cookie-carried one. Constant-time comparison. Both MUST be
    /// present.
    pub fn validate(header: Option<&str>, cookie: Option<&str>) -> Result<(), CsrfError> {
        let h = header.ok_or(CsrfError::Missing)?;
        let c = cookie.ok_or(CsrfError::Missing)?;
        if ct_eq(h.as_bytes(), c.as_bytes()) {
            Ok(())
        } else {
            Err(CsrfError::Mismatch)
        }
    }
}

// ---------------------------------------------------------------------
// PKCE
// ---------------------------------------------------------------------

/// The two PKCE code-challenge methods RFC 7636 permits. Vela ships
/// only `S256` — `plain` is refused per OAuth 2.1's tightening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkceMethod {
    /// SHA-256 of the verifier, url-safe-base64 without padding. The
    /// only method Vela supports.
    S256,
}

/// A PKCE code-verifier + its derived challenge.
///
/// Providers that drive OAuth 2.0 authorization-code flows use this to
/// bind an authorization request to the eventual token exchange. The
/// verifier is stored server-side (typically on the session); the
/// challenge goes on the wire.
#[derive(Debug, Clone)]
pub struct PkceChallenge {
    pub verifier: String,
    pub challenge: String,
    pub method: PkceMethod,
}

impl PkceChallenge {
    /// Generate a fresh verifier/challenge pair. The verifier is 32
    /// bytes of entropy encoded as url-safe base64 — 43 characters,
    /// comfortably above RFC 7636's minimum of 43 and below the max
    /// of 128.
    #[must_use]
    pub fn random() -> Self {
        let mut buf = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut buf);
        let verifier = URL_SAFE_NO_PAD.encode(buf);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
            method: PkceMethod::S256,
        }
    }

    /// Verify a `verifier` (submitted at token-exchange time) against
    /// a stored `challenge`. Constant-time on the raw challenge bytes.
    #[must_use]
    pub fn verify(verifier: &str, challenge: &str) -> bool {
        let derived = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        ct_eq(derived.as_bytes(), challenge.as_bytes())
    }
}

// ---------------------------------------------------------------------
// Middleware
// ---------------------------------------------------------------------

/// Bundle of everything the session middleware needs. Cheap to clone
/// (`SigningKey` is `Arc`-wrapped; `SessionStore` is behind `Arc`).
#[derive(Clone)]
pub struct SessionLayer {
    pub key: SigningKey,
    pub store: Arc<dyn SessionStore>,
    /// TTL applied when a provider adapter mints a fresh session via
    /// [`SessionLayer::mint_session`]. Stored on the `Session`; the
    /// store returns `None` after the wall clock passes it.
    pub session_ttl_secs: u64,
    /// Cookie's `Path` attribute. Defaults to `"/"`.
    pub cookie_path: Arc<str>,
    /// Cookie's `Domain` attribute. `None` = don't set (browser
    /// scopes to the exact host, which is the safest default).
    pub cookie_domain: Option<Arc<str>>,
    /// Whether to emit `Secure` on the cookie. Defaults to `true`; a
    /// caller running plaintext HTTP in local dev may flip this off.
    /// **Production MUST leave this on** per D-015 §"Secure defaults".
    pub cookie_secure: bool,
}

impl SessionLayer {
    /// Build a layer with the safe defaults: `path=/`, no explicit
    /// domain, `Secure`, 1-day TTL, in-memory store.
    #[must_use]
    pub fn new(key: SigningKey) -> Self {
        Self {
            key,
            store: Arc::new(MemorySessionStore::default()),
            session_ttl_secs: 86_400,
            cookie_path: Arc::from("/"),
            cookie_domain: None,
            cookie_secure: true,
        }
    }

    #[must_use]
    pub fn with_store(mut self, store: Arc<dyn SessionStore>) -> Self {
        self.store = store;
        self
    }

    #[must_use]
    pub fn with_ttl_secs(mut self, secs: u64) -> Self {
        self.session_ttl_secs = secs;
        self
    }

    /// Turn off the `Secure` attribute on the cookie. Only for local
    /// http:// development; PRODUCTION MUST NOT call this.
    #[must_use]
    pub fn insecure_for_local_dev(mut self) -> Self {
        self.cookie_secure = false;
        self
    }

    /// Mint a fresh session for `principal`, persist it in the
    /// [`SessionStore`], and return the (id, `Set-Cookie` value) the
    /// caller sends back to the client. Provider adapters call this
    /// from their `/login/finish` route once the identity flow
    /// completes.
    pub async fn mint_session(
        &self,
        principal: PrincipalRecord,
        revocation_id: impl Into<Arc<str>>,
    ) -> Result<(SessionId, HeaderValue), SessionError> {
        let now = now_ms();
        let session = Session {
            principal,
            expires_at_ms: now + self.session_ttl_secs * 1000,
            revocation_id: revocation_id.into(),
        };
        let sid = self.store.insert(session).await?;
        let cookie = format!(
            "{}={}; Path={}; HttpOnly; SameSite=Strict{}{}; Max-Age={}",
            SESSION_COOKIE_NAME,
            SessionCookie::sign(&sid, &self.key),
            self.cookie_path,
            if self.cookie_secure { "; Secure" } else { "" },
            match &self.cookie_domain {
                Some(d) => format!("; Domain={d}"),
                None => String::new(),
            },
            self.session_ttl_secs,
        );
        let hv = HeaderValue::from_str(&cookie)
            .map_err(|e| SessionError::Encoding(e.to_string()))?;
        Ok((sid, hv))
    }

    /// Format the `Set-Cookie` header for a CSRF token.
    #[must_use]
    pub fn csrf_cookie_header(&self, token: &str) -> HeaderValue {
        // NOT HttpOnly — the double-submit pattern requires JS reads it
        // so it can echo into the request header.
        let cookie = format!(
            "{}={}; Path={}; SameSite=Strict{}{}",
            CSRF_COOKIE_NAME,
            token,
            self.cookie_path,
            if self.cookie_secure { "; Secure" } else { "" },
            match &self.cookie_domain {
                Some(d) => format!("; Domain={d}"),
                None => String::new(),
            },
        );
        HeaderValue::from_str(&cookie).expect("cookie chars are ASCII")
    }
}

/// The axum middleware fn. Reads the session cookie, resolves it to a
/// [`Session`] via the [`SessionStore`], and (on hit) installs
/// [`PrincipalRecord`] on the request extensions so downstream handlers
/// can extract it via [`crate::extractor::Principal`]. Also issues a
/// fresh CSRF cookie if the request doesn't carry one.
///
/// Wire it via
/// ```ignore
/// use axum::middleware;
/// let layer = SessionLayer::new(SigningKey::generate());
/// let router = Router::new()
///     .route("/protected", get(protected))
///     .layer(middleware::from_fn_with_state(layer.clone(), session_mw));
/// ```
pub async fn session_mw(
    axum::extract::State(layer): axum::extract::State<SessionLayer>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let cookies = parse_cookies(req.headers().get(COOKIE));

    // Look up the session (if any) and install the principal on
    // extensions.
    if let Some(raw) = cookies.get(SESSION_COOKIE_NAME) {
        match SessionCookie::verify(raw, &layer.key) {
            Ok(sid) => {
                if let Some(session) = layer.store.get(&sid, now_ms()).await {
                    req.extensions_mut().insert(session.principal.clone());
                    req.extensions_mut().insert(sid);
                    req.extensions_mut().insert(session);
                }
            }
            Err(e) => debug!(error = %e, "session cookie failed verification; ignoring"),
        }
    }

    // Issue a CSRF token if the request doesn't already have one.
    let existing_csrf = cookies.get(CSRF_COOKIE_NAME).map(std::string::ToString::to_string);
    let issued_csrf = if existing_csrf.is_none() {
        Some(Csrf::mint())
    } else {
        None
    };
    if let Some(t) = &issued_csrf {
        // Stash the token on extensions so a handler that wants to
        // read it without re-parsing the cookie can.
        req.extensions_mut().insert(IssuedCsrfToken(t.clone()));
    }

    let mut resp = next.run(req).await;
    if let Some(t) = issued_csrf {
        resp.headers_mut()
            .append(SET_COOKIE, layer.csrf_cookie_header(&t));
    }
    resp
}

/// Marker for a CSRF token the middleware minted on this request
/// (rather than one carried by the client). Handlers that render an
/// HTML form read this to embed the token.
#[derive(Debug, Clone)]
pub struct IssuedCsrfToken(pub String);

/// Bare-bones `Cookie` header parser. Sufficient for a single-header
/// `Cookie: a=b; c=d` request; not for the entire RFC 6265 spec — a
/// downstream deployment that needs cookie attributes on read wires a
/// dedicated parser.
fn parse_cookies(header: Option<&HeaderValue>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(h) = header.and_then(|v| v.to_str().ok()) else {
        return out;
    };
    for pair in h.split(';') {
        let pair = pair.trim();
        if let Some((k, v)) = pair.split_once('=') {
            out.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    out
}

/// Wall-clock milliseconds since the unix epoch. Convenience so
/// callers don't wire `SystemTime` boilerplate.
#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Rejection type shared by CSRF failures — a 403 with a plain body.
#[allow(dead_code)]
pub(crate) struct CsrfRejection(pub CsrfError);

impl IntoResponse for CsrfRejection {
    fn into_response(self) -> Response {
        (
            StatusCode::FORBIDDEN,
            [(HeaderName::from_static("content-type"), "text/plain")],
            format!("csrf: {}", self.0),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{PrincipalKind, PrincipalRecord};

    fn sample_principal() -> PrincipalRecord {
        PrincipalRecord::new("alice", PrincipalKind::HumanUser, "vela:local")
    }

    #[test]
    fn signing_key_generate_is_random() {
        let a = SigningKey::generate();
        let b = SigningKey::generate();
        assert_ne!(a.0, b.0);
    }

    #[test]
    fn session_cookie_round_trip() {
        let key = SigningKey::generate();
        let sid = SessionId::random();
        let cookie = SessionCookie::sign(&sid, &key);
        let back = SessionCookie::verify(&cookie, &key).unwrap();
        assert_eq!(sid, back);
    }

    #[test]
    fn session_cookie_rejects_tampered() {
        let key = SigningKey::generate();
        let sid = SessionId::random();
        let mut cookie = SessionCookie::sign(&sid, &key);
        // Flip a byte in the payload.
        let byte0 = cookie.as_bytes()[0];
        let swapped = if byte0 == b'a' { b'b' } else { b'a' };
        // SAFETY: single-byte ASCII swap keeps utf-8 invariants.
        unsafe { cookie.as_bytes_mut()[0] = swapped };
        assert!(matches!(
            SessionCookie::verify(&cookie, &key),
            Err(SessionError::BadSignature)
        ));
    }

    #[test]
    fn session_cookie_rejects_wrong_key() {
        let k1 = SigningKey::generate();
        let k2 = SigningKey::generate();
        let sid = SessionId::random();
        let cookie = SessionCookie::sign(&sid, &k1);
        assert!(matches!(
            SessionCookie::verify(&cookie, &k2),
            Err(SessionError::BadSignature)
        ));
    }

    #[tokio::test]
    async fn memory_store_expiry_is_honored() {
        let store = MemorySessionStore::default();
        let s = Session {
            principal: sample_principal(),
            expires_at_ms: 1000,
            revocation_id: Arc::from("rev-1"),
        };
        let sid = store.insert(s).await.unwrap();
        assert!(store.get(&sid, 999).await.is_some());
        assert!(store.get(&sid, 1000).await.is_none());
        assert!(store.get(&sid, 1001).await.is_none());
    }

    #[test]
    fn csrf_double_submit_matches() {
        let t = Csrf::mint();
        assert!(Csrf::validate(Some(&t), Some(&t)).is_ok());
    }

    #[test]
    fn csrf_missing_is_error() {
        assert_eq!(
            Csrf::validate(None, Some("x")),
            Err(CsrfError::Missing)
        );
        assert_eq!(
            Csrf::validate(Some("x"), None),
            Err(CsrfError::Missing)
        );
    }

    #[test]
    fn csrf_mismatch_is_error() {
        assert_eq!(
            Csrf::validate(Some("a"), Some("b")),
            Err(CsrfError::Mismatch)
        );
    }

    #[test]
    fn pkce_round_trip() {
        let c = PkceChallenge::random();
        assert!(PkceChallenge::verify(&c.verifier, &c.challenge));
    }

    #[test]
    fn pkce_wrong_verifier_fails() {
        let c = PkceChallenge::random();
        let other = PkceChallenge::random();
        assert!(!PkceChallenge::verify(&other.verifier, &c.challenge));
    }
}
