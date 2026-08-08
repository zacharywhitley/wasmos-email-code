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
//!   Kept for the "log out of Vela only" flow that predates SLO.
//!
//! - `POST /identity/saml/{provider}/slo` + `GET /identity/saml/{provider}/slo`
//!   — installed only when `SamlConfig::sp_slo_url` is set. Handles
//!   IdP-initiated Single Logout: verifies the inbound signed
//!   `LogoutRequest`, tears down every matching local session, and
//!   returns a signed `LogoutResponse` on the same binding the
//!   request came in on (POST auto-submit form for POST, 302 for
//!   Redirect). The same route also accepts the `LogoutResponse` an
//!   IdP returns to a prior SP-initiated `LogoutRequest`; the two
//!   halves are disambiguated by the presence of `SAMLResponse` vs
//!   `SAMLRequest` on the form (POST) or query string (Redirect).
//!
//! - `POST /identity/saml/{provider}/slo/init` — installed only when
//!   `SamlConfig::sp_slo_url` is set. Kicks off SP-initiated SLO:
//!   reads the current session cookie, revokes the local session
//!   IMMEDIATELY (the user experiences "logged out" instantly; the
//!   IdP round-trip is confirmation, not gating), mints a signed
//!   `LogoutRequest` via `SamlProvider::sp.start_slo`, records the
//!   outstanding request in the outstanding-SLO store, expires the
//!   `vela.sid` cookie, and returns a JSON envelope carrying the
//!   binding + action URL + form fields the browser needs to POST/
//!   redirect the request to the IdP. Landed 2026-08-08.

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
    BrowserInput, ClockSkew, FormField, LogoutRequest, LogoutResponse, LogoutSubject, NameId,
    PendingAuthnRequest, PendingLogoutRequest, PendingSnapshot, ReplayCache, ReplayKey,
    ReplayPolicy, RespondSlo, SamlInstant, SamlValidationContext, SsoResponse, StartSlo,
};

use tokio::sync::RwLock;

use crate::error::SamlAdapterError;
use crate::jwt_bridge::JwtBridge;
use crate::outstanding_slo::{InMemoryOutstandingSloIndex, OutstandingSloIndex};
use crate::principal::principal_from_sso_session;
use crate::provider::SharedSamlProvider;
use crate::slo_index::{InMemorySamlSessionIndex, SamlSessionIndex, SamlSessionKey};

use wasmos_auth::SessionLayer;

/// Cookie the `login` route sets so the ACS route can find the
/// per-flow pending state. Short-lived (5 minutes) — a SAML SSO round
/// trip does not need longer.
pub(crate) const PENDING_COOKIE_NAME: &str = "vela.saml.pending";
/// TTL applied to pending entries + their cookie. Same value on both
/// so the browser and the server-side store expire in lockstep.
const PENDING_TTL: Duration = Duration::from_secs(5 * 60);
/// TTL applied to an outstanding SP-initiated LogoutRequest — how
/// long we hold the correlation entry (`InResponseTo` → snapshot)
/// waiting for the IdP's `LogoutResponse` to come back. A SAML SLO
/// round-trip should arrive within seconds; 5 minutes matches the
/// pending-AuthnRequest TTL and gives generous headroom for a slow
/// IdP without leaking correlation entries forever.
const OUTSTANDING_SLO_TTL: Duration = Duration::from_secs(5 * 60);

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
    /// Reverse index (NameID + SessionIndex) → SessionId used by the
    /// SLO handler to look up the local wasmos-auth session an
    /// IdP-initiated `LogoutRequest` names. See [`SamlSessionIndex`]
    /// for the abstraction; the default is an in-memory `HashMap`.
    pub slo_index: Arc<dyn SamlSessionIndex>,
    /// Replay cache used only by the SLO route — kept separate from
    /// `replay` so an SSO `AssertionId` and a `LogoutRequestId`
    /// cannot collide inside one store (their key strings share the
    /// `id` shape; segregating the caches removes any ambiguity).
    pub slo_replay: Arc<RwLock<InMemoryReplayCache>>,
    /// Outstanding SP-initiated LogoutRequests keyed by their
    /// `InResponseTo` id. The `/slo/init` handler inserts on request;
    /// the `/slo` finish handler removes on matching response.
    /// See [`OutstandingSloIndex`].
    pub outstanding_slo: Arc<dyn OutstandingSloIndex>,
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
            slo_index: Arc::new(InMemorySamlSessionIndex::default()),
            slo_replay: Arc::new(RwLock::new(InMemoryReplayCache::default())),
            outstanding_slo: Arc::new(InMemoryOutstandingSloIndex::default()),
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

    /// Swap out the default in-memory SLO index — chaining-style.
    /// Multi-node deployments pass a shared backing here (Redis /
    /// durable KV) so an SLO LogoutRequest that lands on node B tears
    /// down a session that node A minted.
    #[must_use]
    pub fn with_slo_index(mut self, index: Arc<dyn SamlSessionIndex>) -> Self {
        self.slo_index = index;
        self
    }

    /// Swap out the default in-memory outstanding-SLO index —
    /// chaining-style. Multi-node deployments pass a shared backing
    /// (Redis / durable KV) so an SP-initiated LogoutRequest issued
    /// by node A can be finished by node B.
    #[must_use]
    pub fn with_outstanding_slo(mut self, index: Arc<dyn OutstandingSloIndex>) -> Self {
        self.outstanding_slo = index;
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
            // IdP-initiated SLO — POST binding (auto-submit form from
            // the IdP) and GET-Redirect binding (query-param signed
            // LogoutRequest). Both dispatch through the same handler
            // logic (`slo_handler`); it picks the binding off the
            // axum request kind. Only providers whose config called
            // `SamlConfig::with_slo_url` accept these; the handler
            // returns 404 for providers that didn't opt in.
            .route(
                "/identity/saml/{provider}/slo",
                post(slo_post_handler).get(slo_redirect_handler),
            )
            // SP-initiated SLO init — kick-off endpoint the JS side
            // POSTs to when the user clicks "sign out globally". The
            // handler returns a JSON envelope carrying the binding +
            // action URL + form fields the browser needs to POST /
            // redirect the LogoutRequest to the IdP. Only accepts
            // POST — SP-initiated init is a state-changing action
            // (immediate local session teardown) so a GET binding
            // isn't offered.
            .route(
                "/identity/saml/{provider}/slo/init",
                post(slo_init_handler),
            )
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

    // Record the (issuer, NameID, SessionIndex) → SessionId lookup so
    // an IdP-initiated LogoutRequest can find + tear down this session
    // later. Registered unconditionally — the memory cost is a single
    // HashMap entry per session; enabling SLO after the fact (e.g. a
    // config hot-reload) doesn't have to backfill the index.
    let session_index_arc: Option<Arc<str>> = session
        .authn_sessions()
        .iter()
        .find_map(saml_rs::AuthnSession::session_index)
        .map(|si| Arc::from(si.as_str()));
    let slo_key = SamlSessionKey::new(
        prov.idp_entity_id(),
        session.name_id().value(),
        session_index_arc,
    );
    state.slo_index.insert(slo_key, sid.clone()).await;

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
// POST /identity/saml/{provider}/slo  (IdP-initiated + SP-initiated finish)
// ---------------------------------------------------------------------

/// POST-binding SLO handler. The IdP posts either a signed
/// `LogoutRequest` (IdP-initiated) or a signed `LogoutResponse`
/// (finishing a prior SP-initiated LogoutRequest) as a form field on
/// this URL. The two halves are disambiguated by which field is
/// present.
///
/// # Security posture (D-015 landing brief)
///
/// - **Signature verification is mandatory.** An unsigned LogoutRequest
///   is rejected via saml-rs's `SpValidationPolicy::strict()` inside
///   `receive_slo`. The route's typed `strict()` policy is what
///   enforces XML-DSIG on the inbound envelope.
/// - **Fail-open on session-not-found.** If the SLO index doesn't know
///   the `(issuer, NameID, SessionIndex)` the IdP asks about, we
///   respond with `StatusCode::Success` all the same — the state the
///   IdP requested (session torn down) is already true from our
///   perspective. This matches SAML core §3.7.3.2's guidance and
///   prevents an IdP retry loop when a session expired locally first.
/// - **Fail-closed on cert mismatch.** `receive_slo` rejects a
///   LogoutRequest signed by a key that doesn't match the IdP metadata's
///   `KeyDescriptor`; the route returns 401 without touching sessions.
/// - **Idempotent.** Two LogoutRequests naming the same NameID both
///   respond `Success`; the SLO index's take-and-remove semantics mean
///   the second finds no sessions, hits the fail-open path, and returns
///   success.
async fn slo_post_handler(
    State(state): State<SamlAppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response<Body> {
    let Some(prov) = state.provider(&provider).await else {
        return (StatusCode::NOT_FOUND, "unknown provider").into_response();
    };
    if !prov.slo_enabled() {
        return SamlAdapterError::SloNotEnabled(provider)
            .into_response_with(StatusCode::NOT_FOUND);
    }

    let fields = parse_form_body(&body);
    let has_request = fields.iter().any(|f| f.name() == "SAMLRequest");
    let has_response = fields.iter().any(|f| f.name() == "SAMLResponse");

    match (has_request, has_response) {
        (true, false) => handle_idp_initiated_logout_post(&state, &prov, &headers, fields).await,
        (false, true) => {
            handle_sp_initiated_logout_finish_post(&state, &prov, fields).await
        }
        (true, true) => {
            // Both fields present is malformed — SAML core specifies
            // one or the other, never both, on the same POST.
            SamlAdapterError::MalformedRequest(
                "SLO POST carried both SAMLRequest and SAMLResponse".into(),
            )
            .into_response_with(StatusCode::BAD_REQUEST)
        }
        (false, false) => SamlAdapterError::SloEndpointAmbiguous
            .into_response_with(StatusCode::BAD_REQUEST),
    }
}

/// GET-Redirect binding SLO handler. Same dispatch shape as
/// [`slo_post_handler`] but reads the SAML envelope from the URL query
/// string. HTTP-Redirect is the second SAML binding IdPs commonly use
/// for SLO — HTTP-POST is preferred but strict Redirect is still in
/// the wild (short LogoutRequests fit under most 4kB URL limits).
async fn slo_redirect_handler(
    State(state): State<SamlAppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Response<Body> {
    let Some(prov) = state.provider(&provider).await else {
        return (StatusCode::NOT_FOUND, "unknown provider").into_response();
    };
    if !prov.slo_enabled() {
        return SamlAdapterError::SloNotEnabled(provider)
            .into_response_with(StatusCode::NOT_FOUND);
    }

    let Some(query) = query else {
        return SamlAdapterError::SloEndpointAmbiguous
            .into_response_with(StatusCode::BAD_REQUEST);
    };
    // Reuse the form parser — url::form_urlencoded works uniformly on
    // POST bodies and URL query strings (both `application/x-www-form-urlencoded`).
    // Peek at the query to route: we don't need to parse the SAML
    // envelope, just to decide which half of SLO applies. saml-rs's
    // redirect binding takes the raw query string, not a parsed
    // Vec<FormField>, so we hand it the untouched query.
    let has_request = query
        .split('&')
        .any(|kv| kv.split_once('=').map(|(k, _)| k) == Some("SAMLRequest"));
    let has_response = query
        .split('&')
        .any(|kv| kv.split_once('=').map(|(k, _)| k) == Some("SAMLResponse"));
    if has_request && !has_response {
        return handle_idp_initiated_logout_redirect(&state, &prov, &headers, query).await;
    }
    if has_response && !has_request {
        return handle_sp_initiated_logout_finish_redirect(&state, &prov, query).await;
    }
    SamlAdapterError::SloEndpointAmbiguous.into_response_with(StatusCode::BAD_REQUEST)
}

/// Shared core: parse + verify a LogoutRequest, tear down the local
/// session(s), and produce a signed LogoutResponse. Parametrised by
/// binding so POST returns an auto-submit HTML form and Redirect
/// returns a 302.
async fn handle_idp_initiated_logout_post(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    _headers: &HeaderMap,
    fields: Vec<FormField>,
) -> Response<Body> {
    let received = match verify_logout_request(state, prov, BrowserInput::<LogoutRequest>::post(fields)).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    // Look up + revoke matching sessions.
    tear_down_sessions_for(state, prov, received.message()).await;

    // Build a signed LogoutResponse over the POST binding.
    let response = match prov.sp.respond_slo(&prov.idp, &received, RespondSlo::post()) {
        Ok(r) => r,
        Err(e) => {
            return SamlAdapterError::SloResponseBuild(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };
    let post_form = match response.post_form() {
        Ok(f) => f,
        Err(e) => {
            return SamlAdapterError::SloResponseBuild(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };
    let html = render_auto_submit_html(post_form.action().as_str(), post_form.fields());
    logout_response_with_html(html, state)
}

async fn handle_idp_initiated_logout_redirect(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    _headers: &HeaderMap,
    query: String,
) -> Response<Body> {
    let received = match verify_logout_request(
        state,
        prov,
        BrowserInput::<LogoutRequest>::redirect(query),
    )
    .await
    {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    tear_down_sessions_for(state, prov, received.message()).await;

    let response = match prov.sp.respond_slo(&prov.idp, &received, RespondSlo::redirect()) {
        Ok(r) => r,
        Err(e) => {
            return SamlAdapterError::SloResponseBuild(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };
    let redirect_url = match response.redirect_url() {
        Ok(u) => u.to_string(),
        Err(e) => {
            return SamlAdapterError::SloResponseBuild(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };
    let mut resp = Redirect::temporary(&redirect_url).into_response();
    // Clear our own session cookie on the way out.
    resp.headers_mut()
        .append(SET_COOKIE, expired_session_cookie(state));
    resp
}

async fn verify_logout_request(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    input: BrowserInput<LogoutRequest>,
) -> Result<saml_rs::Received<LogoutRequest>, Response<Body>> {
    let now = SystemTime::now();
    let clock_skew_ms = i64::try_from(prov.config.clock_skew.as_millis()).unwrap_or(i64::MAX);
    let mut replay_guard = state.slo_replay.write().await;
    let validation = SamlValidationContext::new(now, ReplayPolicy::RequireCache(&mut *replay_guard))
        .with_clock_skew(ClockSkew::from_millis(clock_skew_ms, clock_skew_ms))
        .with_replay_retention(prov.config.clock_skew + Duration::from_secs(300));

    prov.sp
        .receive_slo(&prov.idp, input, validation)
        .map_err(|e| {
            SamlAdapterError::SloRequestRejected(e.to_string())
                .into_response_with(StatusCode::UNAUTHORIZED)
        })
}

/// Look up + revoke every local session matching the LogoutRequest's
/// (NameID, SessionIndex) tuple. Fail-open per the security posture
/// docs — if we find no matching sessions, we treat the state the IdP
/// requested as already true and let the caller build a success
/// LogoutResponse.
async fn tear_down_sessions_for(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    request: &LogoutRequest,
) {
    let issuer = prov.idp_entity_id();
    let Some(name_id) = request.name_id().map(|n| n.value().to_string()) else {
        tracing::debug!("LogoutRequest carried no NameID; no local sessions to tear down");
        return;
    };
    // SAML permits multiple SessionIndex elements per LogoutRequest;
    // if any are present we tear down the matching ones, otherwise
    // we tear down every session for the NameID (SAML core §3.7.2
    // "if the requester wishes to terminate all sessions"). We
    // deduplicate SessionIndex strings inside the closure so a
    // LogoutRequest that repeated the same index doesn't double the
    // work.
    let indices = request.session_indexes();
    let session_ids: Vec<wasmos_auth::SessionId> = if indices.is_empty() {
        state.slo_index.take_matching(issuer, &name_id, None).await
    } else {
        let mut all = Vec::new();
        for si in indices {
            let mut found = state
                .slo_index
                .take_matching(issuer, &name_id, Some(si.as_str()))
                .await;
            all.append(&mut found);
        }
        all
    };
    for sid in session_ids {
        state.session_layer.store.revoke(&sid).await;
    }
}

/// Emit an HTML page with an auto-submit POST form that carries the
/// SAML LogoutResponse fields to the IdP's SLO endpoint. Matches the
/// shape saml-rs's own auto-submit form produces and the shape every
/// SAML SP emits for POST-binding responses.
fn render_auto_submit_html(action: &str, fields: &[FormField]) -> String {
    use std::fmt::Write as _;
    let mut inputs = String::new();
    for f in fields {
        // Escape the value's `"` — the auto-submit shape puts values
        // in `value="…"` attributes. XML/HTML entity escape is enough;
        // the field names are always short SAML tags (no special chars).
        let val = f
            .value()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;");
        let name = f.name();
        let _ = write!(
            inputs,
            r#"<input type="hidden" name="{name}" value="{val}"/>"#
        );
    }
    // `noscript` warning + `onload` auto-submit — the same shape
    // saml-rs's PostForm renders when a caller asks for `to_html`.
    format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>Signing out…</title></head>
<body onload="document.forms[0].submit()">
<noscript><p>JavaScript is disabled — click Continue to finish signing out.</p></noscript>
<form method="POST" action="{action}">{inputs}<button type="submit">Continue</button></form>
</body></html>"#,
    )
}

/// Build the SLO POST response body carrying the auto-submit form.
/// Also expires the local session cookie on the way out.
fn logout_response_with_html(html: String, state: &SamlAppState) -> Response<Body> {
    let mut resp = Response::new(Body::from(html));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    resp.headers_mut()
        .append(SET_COOKIE, expired_session_cookie(state));
    resp
}

/// Build a `Set-Cookie` header that immediately expires the
/// wasmos-auth session cookie. Called from both SLO bindings so the
/// browser drops the stale sid at the same time as the IdP redirect
/// arrives.
fn expired_session_cookie(state: &SamlAppState) -> HeaderValue {
    let cookie = format!(
        "{}=; Path={}; HttpOnly; SameSite=Strict{}; Max-Age=0",
        wasmos_auth::session::SESSION_COOKIE_NAME,
        state.session_layer.cookie_path,
        if state.session_layer.cookie_secure {
            "; Secure"
        } else {
            ""
        },
    );
    HeaderValue::from_str(&cookie).expect("cookie characters are ASCII-safe")
}

// ---------------------------------------------------------------------
// POST /identity/saml/{provider}/slo/init  (SP-initiated SLO kick-off)
// ---------------------------------------------------------------------

/// JSON response envelope for the SP-initiated SLO init endpoint.
/// Callers (the browser-side `@vela/identity-enterprise-sso` package)
/// read this and either POST an auto-submit form (`binding = "post"`)
/// or navigate to `redirect_url` (`binding = "redirect"`).
///
/// The `auto_submit_html` field is a convenience: when present the
/// JS side can `document.write()` it and let the browser take over,
/// avoiding the need to hand-build the POST form. The raw fields are
/// also included so a bespoke UI can render its own form.
#[derive(Debug, serde::Serialize)]
struct SloInitResponseBody {
    /// Either `"post"` or `"redirect"`.
    binding: &'static str,
    /// The IdP's SLO endpoint URL — POST target (POST binding) or
    /// browser navigation target with query string (Redirect binding).
    action_url: String,
    /// The `LogoutRequest`'s `MessageId` — the `InResponseTo` value
    /// the IdP will echo on its LogoutResponse. Exposed so the caller
    /// can log / correlate on its own.
    request_id: String,
    /// The form fields (POST binding) — `SAMLRequest`, optionally
    /// `RelayState`, and `SigAlg` / `Signature` when saml-rs adds them.
    /// Empty for the Redirect binding (everything is in `action_url`'s
    /// query string).
    form_fields: Vec<SloInitFormField>,
    /// Auto-submit HTML page — present only for the POST binding.
    /// `None` for Redirect (the caller just navigates to `action_url`).
    auto_submit_html: Option<String>,
}

#[derive(Debug, serde::Serialize)]
struct SloInitFormField {
    name: String,
    value: String,
}

async fn slo_init_handler(
    State(state): State<SamlAppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
) -> Response<Body> {
    let Some(prov) = state.provider(&provider).await else {
        return (StatusCode::NOT_FOUND, "unknown provider").into_response();
    };
    if !prov.slo_enabled() {
        return SamlAdapterError::SloNotEnabled(provider)
            .into_response_with(StatusCode::NOT_FOUND);
    }

    // Read + verify the session cookie. SP-initiated SLO requires an
    // authenticated caller — otherwise there's nothing to log out.
    let raw = match cookie_value_from_headers(&headers, wasmos_auth::session::SESSION_COOKIE_NAME)
    {
        Some(v) => v,
        None => {
            return SamlAdapterError::SloInitNoSession
                .into_response_with(StatusCode::UNAUTHORIZED)
        }
    };
    let sid = match wasmos_auth::session::SessionCookie::verify(&raw, &state.session_layer.key) {
        Ok(sid) => sid,
        Err(_) => {
            return SamlAdapterError::SloInitNoSession
                .into_response_with(StatusCode::UNAUTHORIZED)
        }
    };
    let session = match state
        .session_layer
        .store
        .get(&sid, wasmos_auth::session::now_ms())
        .await
    {
        Some(s) => s,
        None => {
            return SamlAdapterError::SloInitNoSession
                .into_response_with(StatusCode::UNAUTHORIZED)
        }
    };

    // Build the LogoutSubject from the principal on the session. The
    // principal.id is the SAML NameID value stamped into the assertion
    // (see `principal::principal_from_sso_session`).
    let subject = LogoutSubject::from_name_id(NameId::new(session.principal.id.as_ref(), None));

    // Mint the LogoutRequest — POST binding is preferred (the IdP
    // metadata advertises both, saml-rs picks the matching one).
    let started = match prov.sp.start_slo(&prov.idp, subject, StartSlo::post()) {
        Ok(s) => s,
        Err(e) => {
            return SamlAdapterError::SloInitRequestBuild(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };

    // Extract the fields BEFORE we move `outbound` / `pending`.
    let post_form = match started.outbound.post_form() {
        Ok(f) => f,
        Err(e) => {
            return SamlAdapterError::SloInitRequestBuild(e.to_string())
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };
    let action_url = post_form.action().as_str().to_string();
    let raw_fields = post_form.fields().to_vec();
    let form_fields: Vec<SloInitFormField> = raw_fields
        .iter()
        .map(|f| SloInitFormField {
            name: f.name().to_string(),
            value: f.value().to_string(),
        })
        .collect();
    let auto_submit_html = Some(render_auto_submit_html(&action_url, &raw_fields));
    let request_id = started.pending.id().as_str().to_string();

    // Record the outstanding LogoutRequest keyed by its message id.
    // The finish handler pulls it out via `LogoutResponse.InResponseTo`.
    state
        .outstanding_slo
        .insert(
            request_id.clone(),
            started.pending.snapshot(),
            SystemTime::now() + OUTSTANDING_SLO_TTL,
        )
        .await;

    // Tear down the local session IMMEDIATELY. The IdP round-trip is
    // confirmation, not gating — the user experiences "logged out"
    // instantly. If the IdP is unreachable, the local session is
    // still gone; the JS side falls back to a local-only teardown
    // shape and reports a warning.
    state.session_layer.store.revoke(&sid).await;

    let body = SloInitResponseBody {
        binding: "post",
        action_url,
        request_id,
        form_fields,
        auto_submit_html,
    };
    let json = match serde_json::to_vec(&body) {
        Ok(v) => v,
        Err(e) => {
            return SamlAdapterError::SloInitRequestBuild(format!("json encode: {e}"))
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };
    let mut resp = Response::new(Body::from(json));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    resp.headers_mut()
        .append(SET_COOKIE, expired_session_cookie(&state));
    resp
}

// ---------------------------------------------------------------------
// SP-initiated SLO finish — the IdP's response to our LogoutRequest
// ---------------------------------------------------------------------

async fn handle_sp_initiated_logout_finish_post(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    fields: Vec<FormField>,
) -> Response<Body> {
    // Extract the SAMLResponse value + decode → XML → InResponseTo.
    let raw_response = fields
        .iter()
        .find(|f| f.name() == "SAMLResponse")
        .map(|f| f.value().to_string());
    let xml = raw_response.and_then(|v| decode_saml_response_xml_post(&v));
    let in_response_to = xml.as_deref().and_then(extract_in_response_to);
    finish_sp_initiated_slo(
        state,
        prov,
        in_response_to,
        BrowserInput::<LogoutResponse>::post(fields),
    )
    .await
}

async fn handle_sp_initiated_logout_finish_redirect(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    query: String,
) -> Response<Body> {
    // Extract the SAMLResponse query param → base64 → DEFLATE → XML
    // → InResponseTo. Redirect binding always compresses.
    let raw_response = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "SAMLResponse")
        .map(|(_, v)| percent_decode(v));
    let xml = raw_response.and_then(|v| decode_saml_response_xml_redirect(&v));
    let in_response_to = xml.as_deref().and_then(extract_in_response_to);
    finish_sp_initiated_slo(
        state,
        prov,
        in_response_to,
        BrowserInput::<LogoutResponse>::redirect(query),
    )
    .await
}

/// Shared SP-initiated finish path. Consults the outstanding-SLO
/// store to find the correlation entry the IdP's `InResponseTo`
/// names, runs `finish_slo` (which does XML-DSIG verify + status +
/// `InResponseTo` check), and returns a JSON status envelope.
///
/// # Security posture
///
/// - **Signature verification is mandatory.** `finish_slo` uses the
///   provider's `strict()` policy → an unsigned or wrong-cert
///   LogoutResponse is rejected.
/// - **InResponseTo correlation is mandatory.** A response whose
///   `InResponseTo` doesn't match any outstanding entry is rejected
///   with 401 — either the request expired or the IdP fabricated a
///   response.
/// - **Session already torn down.** SP-initiated init revokes the
///   session immediately; the finish handler doesn't touch sessions.
///   This handler's job is to close the correlation loop + return a
///   status envelope.
async fn finish_sp_initiated_slo(
    state: &SamlAppState,
    prov: &SharedSamlProvider,
    in_response_to: Option<String>,
    input: BrowserInput<LogoutResponse>,
) -> Response<Body> {
    let in_response_to = match in_response_to {
        Some(id) => id,
        None => {
            return SamlAdapterError::SloOutstandingNotFound
                .into_response_with(StatusCode::UNAUTHORIZED)
        }
    };
    // Look up + remove the outstanding entry.
    let snapshot = match state.outstanding_slo.take(&in_response_to).await {
        Some(s) => s,
        None => {
            return SamlAdapterError::SloOutstandingNotFound
                .into_response_with(StatusCode::UNAUTHORIZED)
        }
    };
    let pending = match PendingLogoutRequest::from_snapshot(snapshot) {
        Ok(p) => p,
        Err(e) => {
            return SamlAdapterError::SloResponseRejected(format!("pending rehydrate: {e}"))
                .into_response_with(StatusCode::INTERNAL_SERVER_ERROR)
        }
    };

    // Run finish_slo with strict validation.
    let now = SystemTime::now();
    let clock_skew_ms = i64::try_from(prov.config.clock_skew.as_millis()).unwrap_or(i64::MAX);
    let mut replay_guard = state.slo_replay.write().await;
    let validation = SamlValidationContext::new(
        now,
        ReplayPolicy::RequireCache(&mut *replay_guard),
    )
    .with_clock_skew(ClockSkew::from_millis(clock_skew_ms, clock_skew_ms))
    .with_replay_retention(prov.config.clock_skew + Duration::from_secs(300));

    match prov.sp.finish_slo(&prov.idp, &pending, input, validation) {
        Ok(_completed) => {
            // Success — the loop is closed. Return a JSON status
            // envelope + expire the session cookie for good measure
            // (already expired at init time, but idempotent).
            let body = br#"{"status":"ok","binding":"sp-initiated"}"#.to_vec();
            let mut resp = Response::new(Body::from(body));
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            resp.headers_mut()
                .append(SET_COOKIE, expired_session_cookie(state));
            resp
        }
        Err(e) => SamlAdapterError::SloResponseRejected(e.to_string())
            .into_response_with(StatusCode::UNAUTHORIZED),
    }
}

/// POST-binding decode: base64 → UTF-8 XML.
fn decode_saml_response_xml_post(raw: &str) -> Option<String> {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let decoded = STANDARD.decode(raw.as_bytes()).ok()?;
    std::str::from_utf8(&decoded).ok().map(|s| s.to_string())
}

/// Redirect-binding decode: base64 → (optionally DEFLATE →) UTF-8
/// XML. saml-rs's own redirect binding always DEFLATE-compresses, so
/// the peek here only recovers the InResponseTo when the payload
/// happens to be uncompressed (rare). When it can't peek, the finish
/// path surfaces `SloOutstandingNotFound` — the caller is expected
/// to drive SP-initiated SLO over the POST binding (the shape the
/// `/slo/init` route advertises). A future landing that adds DEFLATE
/// support here also unlocks Redirect-binding SP-initiated finish.
fn decode_saml_response_xml_redirect(raw: &str) -> Option<String> {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let decoded = STANDARD.decode(raw.as_bytes()).ok()?;
    let s = std::str::from_utf8(&decoded).ok()?;
    if s.contains('<') {
        Some(s.to_string())
    } else {
        None
    }
}

/// URL-percent-decode helper. Redirect binding values ride the query
/// string; the browser has already percent-encoded them.
fn percent_decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("v={s}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// Extract `InResponseTo="…"` from a LogoutResponse XML string. Best-
/// effort — a real XML parser would be overkill for this one
/// attribute (we're extracting a UUID from an XML attribute, not
/// running a validator).
fn extract_in_response_to(xml: &str) -> Option<String> {
    let needle = "InResponseTo=\"";
    let start = xml.find(needle)? + needle.len();
    let rest = &xml[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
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
