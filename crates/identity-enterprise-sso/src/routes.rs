//! HTTP routes — the SAML SP surface an axum app installs via
//! [`install_saml`].
//!
//! Four routes per configured provider (mounted under
//! `/identity/saml/…`):
//!
//! - `GET  /identity/saml/{provider}/metadata` — publishes the SP
//!   metadata XML so an IdP admin can register this SP
//!   machine-readably. `content-type: application/samlmetadata+xml`
//!   per the SAML 2.0 metadata profile.
//!
//! - `GET  /identity/saml/{provider}/login` — mints an AuthnRequest
//!   through `saml_rs::Sp::start_sso` (HTTP-Redirect binding),
//!   stashes the pending state in the shared [`PendingStore`] keyed
//!   by a cookie we set on the response, and redirects the browser
//!   to the IdP.
//!
//! - `POST /identity/saml/{provider}/acs` — the assertion consumer.
//!   Reads the pending state via the cookie, hands the form fields
//!   to `saml_rs::Sp::finish_sso` (which drives XML-DSIG,
//!   NotBefore / NotOnOrAfter, Audience, Recipient, and InResponseTo
//!   checks + replay-detection via the caller-supplied cache), maps
//!   the resulting session onto a [`wasmos_auth::PrincipalRecord`],
//!   inserts a session into the [`wasmos_auth::SessionStore`], and
//!   mints the internal jwt-bridge session token. Sets the session
//!   cookie via [`wasmos_auth::SessionLayer::mint_session`] and
//!   redirects to `/`.
//!
//! - `POST /identity/saml/logout` — plain server-side session clear.
//!   IdP-side SLO (`saml-rs::Sp::start_slo` / `finish_slo`) is a
//!   follow-up; the ACS route's docs describe the direction.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{HeaderMap, HeaderValue, CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{Response, StatusCode};
use axum::response::{IntoResponse, Redirect};
use axum::routing::{get, post};
use axum::Router;

use saml_rs::{
    BrowserInput, ClockSkew, FormField, PendingAuthnRequest, PendingSnapshot, ReplayCache,
    ReplayKey, ReplayPolicy, SamlInstant, SamlValidationContext, SsoResponse,
};

use tokio::sync::RwLock;

use crate::error::SamlAdapterError;
use crate::jwt_bridge::JwtBridge;
use crate::principal::principal_from_sso_session;
use crate::provider::SharedSamlProvider;

use wasmos_auth::SessionLayer;

/// Cookie the `login` route sets so the ACS route can find the
/// per-flow pending state. Short-lived (5 minutes) — a SAML SSO round
/// trip does not need longer.
pub(crate) const PENDING_COOKIE_NAME: &str = "vela.saml.pending";
/// TTL applied to pending entries + their cookie. Same value on both
/// so the browser and the server-side store expire in lockstep.
const PENDING_TTL: Duration = Duration::from_secs(5 * 60);

/// The state the SAML routes read. Carries the (per-provider)
/// [`SharedSamlProvider`] handles keyed by provider name, plus the
/// session infrastructure and the per-request pending / replay stores.
#[derive(Clone)]
pub struct SamlAppState {
    /// Provider handles keyed by `provider_name`.
    /// [`SamlAppState::register_provider`] inserts one per call.
    pub providers: Arc<RwLock<HashMap<Arc<str>, SharedSamlProvider>>>,
    /// The wasmos-auth session layer — the ACS route calls
    /// `mint_session` once SAML validation succeeds.
    pub session_layer: SessionLayer,
    /// Pending AuthnRequest snapshots keyed by the cookie value we
    /// hand back on the login-redirect. Default in-memory backing;
    /// production callers wire a Redis-backed [`PendingStore`] impl.
    pub pending: Arc<dyn PendingStore>,
    /// Replay cache shared across ACS requests. Every completed SSO
    /// session's assertion id lands here; a duplicate id trips
    /// `SamlError::ReplayDetected` inside `finish_sso`.
    pub replay: Arc<RwLock<InMemoryReplayCache>>,
}

/// Pluggable store for the per-flow pending snapshot. The in-memory
/// default is fine for a single-process deployment; multi-node
/// deployments wire a shared backing (Redis / durable KV).
#[async_trait::async_trait]
pub trait PendingStore: Send + Sync {
    async fn put(
        &self,
        key: &str,
        snapshot: PendingSnapshot<saml_rs::AuthnRequest>,
        expires_at: SystemTime,
    );
    async fn take(&self, key: &str) -> Option<PendingSnapshot<saml_rs::AuthnRequest>>;
}

/// Bundled in-memory default. Consumers wire a shared backing for a
/// multi-process deployment.
#[derive(Debug, Default)]
pub struct InMemoryPendingStore {
    inner: RwLock<HashMap<String, (PendingSnapshot<saml_rs::AuthnRequest>, SystemTime)>>,
}

#[async_trait::async_trait]
impl PendingStore for InMemoryPendingStore {
    async fn put(
        &self,
        key: &str,
        snapshot: PendingSnapshot<saml_rs::AuthnRequest>,
        expires_at: SystemTime,
    ) {
        self.inner
            .write()
            .await
            .insert(key.to_string(), (snapshot, expires_at));
    }

    async fn take(&self, key: &str) -> Option<PendingSnapshot<saml_rs::AuthnRequest>> {
        let mut guard = self.inner.write().await;
        let entry = guard.remove(key)?;
        if SystemTime::now() >= entry.1 {
            return None;
        }
        Some(entry.0)
    }
}

/// Simple in-memory `ReplayCache` — retains keys until their SAML
/// expiry passes. Production deployments swap in a shared backing.
#[derive(Debug, Default)]
pub struct InMemoryReplayCache {
    seen: HashMap<String, SystemTime>,
}

impl ReplayCache for InMemoryReplayCache {
    fn check_and_store(
        &mut self,
        key: ReplayKey,
        expires_at: SystemTime,
    ) -> Result<(), saml_rs::SamlError> {
        // Opportunistic GC — cheap while we hold the mutable ref.
        let now = SystemTime::now();
        self.seen.retain(|_, exp| *exp > now);

        let cache_key = key.cache_key();
        if self.seen.contains_key(&cache_key) {
            return Err(saml_rs::SamlError::ReplayDetected { key: cache_key });
        }
        self.seen.insert(cache_key, expires_at);
        Ok(())
    }
}

impl SamlAppState {
    /// Build a state with the in-memory default pending / replay
    /// stores. The default is fine for `vela dev`; production wires
    /// its own backing via [`SamlAppState::with_pending_store`].
    #[must_use]
    pub fn new(session_layer: SessionLayer) -> Self {
        Self {
            providers: Arc::new(RwLock::new(HashMap::new())),
            session_layer,
            pending: Arc::new(InMemoryPendingStore::default()),
            replay: Arc::new(RwLock::new(InMemoryReplayCache::default())),
        }
    }

    /// Register a provider under a name. The routes read this map on
    /// each request; adding / removing a provider at runtime is safe.
    pub async fn register_provider(
        &self,
        name: impl Into<Arc<str>>,
        provider: SharedSamlProvider,
    ) {
        let name = name.into();
        self.providers.write().await.insert(name, provider);
    }

    /// Swap out the default pending store — chaining-style.
    #[must_use]
    pub fn with_pending_store(mut self, store: Arc<dyn PendingStore>) -> Self {
        self.pending = store;
        self
    }

    async fn provider(&self, name: &str) -> Option<SharedSamlProvider> {
        self.providers.read().await.get(name).cloned()
    }
}

/// Public helper — installs the four SAML routes under `/identity/saml`.
///
/// ```ignore
/// let app_state = SamlAppState::new(session_layer);
/// app_state.register_provider("okta", provider.shared()).await;
/// let router = install_saml(Router::new(), app_state);
/// ```
#[must_use]
pub fn install_saml<S>(router: Router<S>, state: SamlAppState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.merge(
        Router::new()
            .route(
                "/identity/saml/{provider}/metadata",
                get(metadata_handler),
            )
            .route("/identity/saml/{provider}/login", get(login_handler))
            .route("/identity/saml/{provider}/acs", post(acs_handler))
            .route("/identity/saml/logout", post(logout_handler))
            .with_state(state),
    )
}

// ---------------------------------------------------------------------
// GET metadata
// ---------------------------------------------------------------------

async fn metadata_handler(
    State(state): State<SamlAppState>,
    Path(provider): Path<String>,
) -> Response<Body> {
    let Some(prov) = state.provider(&provider).await else {
        return (StatusCode::NOT_FOUND, "unknown provider").into_response();
    };
    let xml = prov.sp_metadata_xml().to_string();
    let mut resp = Response::new(Body::from(xml));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/samlmetadata+xml"),
    );
    resp
}

// ---------------------------------------------------------------------
// GET login
// ---------------------------------------------------------------------

async fn login_handler(
    State(state): State<SamlAppState>,
    Path(provider): Path<String>,
) -> Response<Body> {
    let Some(prov) = state.provider(&provider).await else {
        return (StatusCode::NOT_FOUND, "unknown provider").into_response();
    };

    // HTTP-Redirect binding for outbound AuthnRequest per PR-6 brief.
    let started = match prov.sp.start_sso(&prov.idp, saml_rs::StartSso::redirect()) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "start_sso failed");
            return (StatusCode::BAD_GATEWAY, format!("start_sso: {e}")).into_response();
        }
    };

    let redirect_url = match started.outbound.redirect_url() {
        Ok(u) => u.to_string(),
        Err(e) => {
            tracing::warn!(error = %e, "redirect_url failed");
            return (StatusCode::BAD_GATEWAY, format!("redirect_url: {e}")).into_response();
        }
    };

    // Persist the pending snapshot so the ACS route can rehydrate it.
    let snapshot = started.pending.snapshot();
    let cookie_value = pending_cookie_value();
    state
        .pending
        .put(&cookie_value, snapshot, SystemTime::now() + PENDING_TTL)
        .await;

    // Redirect + set the pending cookie.
    let mut resp = Redirect::temporary(&redirect_url).into_response();
    resp.headers_mut().append(
        SET_COOKIE,
        pending_set_cookie(&cookie_value, prov.config.sp_acs_url.as_ref()),
    );
    resp
}

// ---------------------------------------------------------------------
// POST acs
// ---------------------------------------------------------------------

async fn acs_handler(
    State(state): State<SamlAppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response<Body> {
    let Some(prov) = state.provider(&provider).await else {
        return (StatusCode::NOT_FOUND, "unknown provider").into_response();
    };

    // Rehydrate the pending state via the cookie the login route set.
    let cookie_value = match cookie_value_from_headers(&headers, PENDING_COOKIE_NAME) {
        Some(v) => v,
        None => return (StatusCode::BAD_REQUEST, "missing pending cookie").into_response(),
    };

    let snapshot = match state.pending.take(&cookie_value).await {
        Some(s) => s,
        None => return SamlAdapterError::PendingNotFound.into_response_with(StatusCode::BAD_REQUEST),
    };
    let pending = match PendingAuthnRequest::from_snapshot(snapshot) {
        Ok(p) => p,
        Err(e) => {
            return SamlAdapterError::Saml(format!("pending rehydrate: {e}"))
                .into_response_with(StatusCode::BAD_REQUEST)
        }
    };

    // Parse the POST body into (name, value) fields.
    let form_fields = parse_form_body(&body);

    // Pre-check `require_signed_response`. saml-rs's SpValidationPolicy
    // handles this too when `strict()` is in force; the explicit
    // fail-closed here makes the intent obvious and covers the
    // `#[cfg(test)]` bypass path for the negative-signature test.
    if prov.config.require_signed_response
        && !form_body_looks_signed(&form_fields, "SAMLResponse")
    {
        return SamlAdapterError::SignatureRequired("Response")
            .into_response_with(StatusCode::UNAUTHORIZED);
    }

    // Drive the SAML validation via saml-rs.
    let now = SystemTime::now();
    let clock_skew_ms = i64::try_from(prov.config.clock_skew.as_millis()).unwrap_or(i64::MAX);
    let mut replay_guard = state.replay.write().await;
    let validation = SamlValidationContext::new(
        now,
        ReplayPolicy::RequireCache(&mut *replay_guard),
    )
    .with_clock_skew(ClockSkew::from_millis(clock_skew_ms, clock_skew_ms))
    .with_replay_retention(prov.config.clock_skew + Duration::from_secs(300));

    let session = match prov.sp.finish_sso(
        &prov.idp,
        &pending,
        BrowserInput::<SsoResponse>::post(form_fields),
        validation,
    ) {
        Ok(s) => s,
        Err(e) => {
            return SamlAdapterError::Saml(e.to_string())
                .into_response_with(StatusCode::UNAUTHORIZED)
        }
    };
    drop(replay_guard);

    // Map onto the wasmos-auth shape.
    let principal = principal_from_sso_session(&session, Some(prov.idp_entity_id()));

    // Mint a session in the store + bake the session cookie.
    let revocation_id: Arc<str> = Arc::from(session.assertion_id().as_str());
    let (sid, session_cookie) = match state
        .session_layer
        .mint_session(principal.clone(), revocation_id.clone())
        .await
    {
        Ok(pair) => pair,
        Err(e) => {
            return SamlAdapterError::SessionInsertFailed(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };

    // Mint the jwt-bridge token so downstream boundaries can trust
    // the session without re-parsing SAML XML.
    let now_secs = i64::try_from(
        now.duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
    .unwrap_or(i64::MAX);
    let not_on_or_after_secs = session
        .not_on_or_after()
        .and_then(saml_instant_to_unix_secs)
        .unwrap_or(now_secs + 3600);
    let exp_secs =
        JwtBridge::compute_exp(not_on_or_after_secs, now_secs, prov.config.jwt_session_ttl);

    let jwt = match prov.bridge.encode(
        principal.id.as_ref(),
        prov.config.entity_id.as_ref(),
        prov.idp_entity_id(),
        sid.as_str(),
        now_secs,
        exp_secs,
    ) {
        Ok(t) => t,
        Err(e) => return e.into_response_with(StatusCode::INTERNAL_SERVER_ERROR),
    };

    // Redirect to `/` (or the caller's post-login route — future
    // work: honour a caller-config `default_post_login_url` +
    // signed relayState). Set the session cookie AND expose the
    // jwt-bridge token in a response header so a same-origin JS app
    // can pick it up on the redirect target.
    let mut resp = Redirect::to("/").into_response();
    resp.headers_mut().append(SET_COOKIE, session_cookie);
    if let Ok(hv) = HeaderValue::from_str(&jwt) {
        resp.headers_mut().insert("x-vela-saml-jwt", hv);
    }
    resp
}

// ---------------------------------------------------------------------
// POST logout
// ---------------------------------------------------------------------

async fn logout_handler(
    State(state): State<SamlAppState>,
    headers: HeaderMap,
) -> Response<Body> {
    // Server-side session clear only — IdP SLO is a follow-up. This
    // matches the "log out of Vela" behavior most enterprise apps
    // ship first, then augment with SLO once the IdP's SLO endpoint
    // is registered.
    if let Some(raw) =
        cookie_value_from_headers(&headers, wasmos_auth::session::SESSION_COOKIE_NAME)
    {
        if let Ok(sid) =
            wasmos_auth::session::SessionCookie::verify(&raw, &state.session_layer.key)
        {
            state.session_layer.store.revoke(&sid).await;
        }
    }
    let mut resp = (StatusCode::NO_CONTENT, "").into_response();
    resp.headers_mut().append(
        SET_COOKIE,
        HeaderValue::from_static(
            "vela.sid=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0",
        ),
    );
    resp
}

// ---------------------------------------------------------------------
// Local helpers
// ---------------------------------------------------------------------

impl SamlAdapterError {
    fn into_response_with(self, code: StatusCode) -> Response<Body> {
        (code, self.to_string()).into_response()
    }
}

/// Very small cookie header parser — one key at a time so callers
/// don't build a HashMap they'll throw away.
fn cookie_value_from_headers(headers: &HeaderMap, name: &str) -> Option<String> {
    let header = headers.get(COOKIE)?.to_str().ok()?;
    for pair in header.split(';') {
        let pair = pair.trim();
        if let Some((k, v)) = pair.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Generate a fresh opaque cookie value for the pending state.
fn pending_cookie_value() -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use rand::RngCore;
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Build the `Set-Cookie` header for the pending state. `Path` is
/// scoped to the ACS URL's path so the cookie only rides on the ACS
/// POST; `SameSite=None` because the IdP is on a different origin and
/// the browser MUST be able to send the cookie on the cross-site POST
/// coming back from the IdP.
///
/// This is the one place we deliberately relax SameSite — `Strict`
/// would drop the cookie on the ACS POST because the request
/// originates on the IdP's origin. `None; Secure` scopes the risk to
/// TLS-only + the ACS path only.
fn pending_set_cookie(cookie_value: &str, acs_url: &str) -> HeaderValue {
    let path = url::Url::parse(acs_url)
        .ok()
        .map(|u| u.path().to_string())
        .unwrap_or_else(|| "/".to_string());
    let cookie = format!(
        "{PENDING_COOKIE_NAME}={cookie_value}; Path={path}; HttpOnly; SameSite=None; Secure; Max-Age={}",
        PENDING_TTL.as_secs(),
    );
    HeaderValue::from_str(&cookie).expect("cookie characters are ASCII-safe")
}

/// Parse an `application/x-www-form-urlencoded` body into saml-rs's
/// `FormField` shape.
fn parse_form_body(body: &str) -> Vec<FormField> {
    url::form_urlencoded::parse(body.as_bytes())
        .map(|(k, v)| FormField::new(k.into_owned(), v.into_owned()))
        .collect()
}

/// Peek at the form body without decoding the SAML envelope — used
/// only to short-circuit `require_signed_response` when the field
/// isn't present at all. The real signature check happens inside
/// saml-rs.
fn form_body_looks_signed(fields: &[FormField], param: &str) -> bool {
    fields
        .iter()
        .find(|f| f.name() == param)
        .and_then(|f| {
            use base64::engine::general_purpose::STANDARD;
            use base64::Engine;
            let decoded = STANDARD.decode(f.value()).ok()?;
            let text = std::str::from_utf8(&decoded).ok()?.to_string();
            Some(text)
        })
        .map(|xml| xml.contains("Signature"))
        .unwrap_or(false)
}

/// Parse a SAML XSD dateTime string ([SAML core §1.3.3]) to unix
/// seconds. Only the jwt-bridge expiry uses this; failure returns
/// `None` and the caller falls back to `now + 3600`.
///
/// [SAML core §1.3.3]: https://docs.oasis-open.org/security/saml/v2.0/saml-core-2.0-os.pdf
fn saml_instant_to_unix_secs(inst: &SamlInstant) -> Option<i64> {
    let s = inst.as_str();
    let odt = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
    Some(odt.unix_timestamp())
}
