//! `auth-enterprise-sso-server` — axum backend for the
//! `examples/auth-enterprise-sso` Vite frontend, paired with a small
//! in-process SAML IdP (`saml_rs::Saml<Idp>`) so the SAML SP-initiated
//! Web SSO showcase runs fully offline.
//!
//! Two axum services are spawned in one process:
//!
//! - **Mock IdP** on `127.0.0.1:8193`. Publishes IdP metadata at
//!   `GET /idp/metadata`, accepts SP AuthnRequests over the
//!   HTTP-Redirect binding at `GET /idp/sso`, renders a tiny consent
//!   page ("Sign in as alice@example.com"), and on consent emits a
//!   signed SAMLResponse via an auto-submitting HTML form back to the
//!   SP's ACS URL. All XML-DSIG on the response is real — signed with
//!   the shared fixture keypair the SP verifies against.
//! - **Vela SP** on `127.0.0.1:8093`. Runs `install_saml(...)` pointed
//!   at the mock IdP's metadata under the short name `mock`, plus
//!   `GET /demo/whoami` (readiness probe used by Playwright's
//!   `backend()` helper), `GET /demo/current` returning the current
//!   principal, and `POST /demo/protected` gated by
//!   `wasmos_auth::require!`.
//!
//! Run:
//!
//! ```sh
//! cargo run --example auth-enterprise-sso-server -p identity-enterprise-sso
//! ```
//!
//! # Why one process, two listeners
//!
//! Same shape as `identity-oidc::examples::auth_oidc_server`: the
//! browser navigates the redirect chain across origins (Vite proxy on
//! `localhost:5304` for the SP, `127.0.0.1:8193` for the IdP), so the
//! two must be reachable at distinct origins. Running them in one
//! tokio process keeps the operator story simple — one `cargo run`
//! starts both, `select!` propagates either exit.
//!
//! # Fixture keys — TEST-ONLY, NEVER PRODUCTION
//!
//! The SP AND the mock IdP share the fixture keypair redistributed at
//! `crates/identity-enterprise-sso/examples/fixtures/key/`. See the
//! adjacent `PROVENANCE` file for the samlify → saml-rs → us chain.
//! Real enterprise deployments MUST issue two separate keypairs; the
//! shared-key shortcut is fixture-only.
//!
//! # Swapping in a real IdP (Okta, Entra ID, PingID, ADFS)
//!
//! Replace the mock-IdP registration below with a `SamlConfig` whose
//! `idp_metadata_xml` is the real IdP's `IDPSSODescriptor` metadata:
//!
//! ```ignore
//! // Okta / Entra / PingID / ADFS all publish their metadata at an
//! // HTTPS URL — fetch it once out-of-band (or on a periodic refresh
//! // schedule) and hand the XML string in. `SamlConfig` does not
//! // drive I/O so the caller stays in control of the trust bootstrap.
//! let idp_metadata_xml = std::fs::read_to_string("okta-metadata.xml")?;
//! let config = SamlConfig::new(
//!     "https://sp.example.com/metadata",
//!     "https://sp.example.com/identity/saml/okta/acs",
//!     idp_metadata_xml,
//!     PrivateKey::new(sp_signing_key_pem),
//!     Certificate::new(sp_signing_cert_pem),
//!     JwtBridgeKey::from_ed25519(session_seed),
//! );
//! let provider = SamlProvider::new("okta", config)?.shared();
//! saml_state.register_provider("okta", provider).await;
//! ```
//!
//! Register the published SP metadata (served at
//! `GET /identity/saml/okta/metadata`) with the IdP's admin console.
//! Entra ID and PingID use the same shape; ADFS wants the SP metadata
//! URL pasted into its "Add Relying Party Trust" wizard.
//!
//! Not a production server — the session cookie is `Secure = false`
//! (`insecure_for_local_dev`) so it works over plaintext HTTP on
//! localhost. IdP-initiated SSO stays out of scope (PR 6 checkpoint).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::{
    extract::{Extension, Query, State},
    http::{HeaderValue, Method, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tracing_subscriber::EnvFilter;

use identity_enterprise_sso::{
    install_saml, Certificate, JwtBridgeKey, PrivateKey, SamlAppState, SamlConfig, SamlProvider,
};
use wasmos_auth::{
    extractor::MaybePrincipal,
    require,
    session::{session_mw, SessionLayer, SigningKey as SessionSigningKey},
    types::PrincipalRecord,
    DevProvider, Principal, SharedAuth,
};

use saml_rs::{
    raw::{Binding as RawBinding, EntitySetting, LoginResponseOptions, ServiceProvider, User},
    template::{LoginResponseAttribute, LoginResponseTemplate},
    BrowserInput, Credentials as SamlCredentials, EntityId as SamlEntityId, IdpConfig,
    IdpValidationPolicy, MetadataTrustPolicy, Outbound, PrivateKeyPem, ReplayPolicy, Saml,
    SamlValidationContext, SpDescriptor, SsoEndpoint, SsoResponse, TemplatePolicy,
};

/// Bind for the Vela SP backend. Vite proxies `/identity/*` +
/// `/demo/*` here from port 5304.
const SP_LISTEN: &str = "127.0.0.1:8093";
/// Bind for the mock SAML IdP.
const IDP_LISTEN: &str = "127.0.0.1:8193";
/// Short-name registered with `install_saml`. Shows up in the public
/// route path `/identity/saml/mock/{login,acs,metadata}`.
const PROVIDER_NAME: &str = "mock";
/// The seeded subject the mock IdP signs assertions for. Matches the
/// label on the consent page + the assertion asserted by the spec.
const SEED_SUBJECT: &str = "alice@example.com";
const SEED_DISPLAY_NAME: &str = "Alice Example";

/// SP entity id — used as the AudienceRestriction in every assertion
/// the mock IdP mints. Real deployments use a URI they've registered
/// with the IdP; `metadata` here doubles as the SP metadata URL the
/// IdP admin plugs into the console.
const SP_ENTITY_ID: &str = "http://localhost:5304/identity/saml/mock/metadata";
/// The ACS URL the IdP posts back to. Must be browser-reachable —
/// hence `localhost:5304` (Vite dev origin), NOT `127.0.0.1:8093`
/// (the backend bind). Vite proxies the POST to the backend.
const SP_ACS_URL: &str = "http://localhost:5304/identity/saml/mock/acs";
/// The IdP entity id — becomes `saml:{this}` on `PrincipalRecord.issuer`.
const IDP_ENTITY_ID: &str = "http://127.0.0.1:8193/idp/metadata";
/// The IdP SSO endpoint the SP redirects the browser to.
const IDP_SSO_URL: &str = "http://127.0.0.1:8193/idp/sso";

/// TTL applied to server-side pending flows on the mock IdP side.
/// The consent page redisplays the flow_id in its form action; if the
/// user takes longer than this to click "sign in", we forget the flow.
const IDP_FLOW_TTL: Duration = Duration::from_secs(5 * 60);

// Fixture-key redistribution — see `examples/fixtures/PROVENANCE`.
const FIXTURE_PRIVKEY_PEM: &str = include_str!("fixtures/key/sp_privkey.pem");
const FIXTURE_CERT_PEM: &str = include_str!("fixtures/key/sp_signing_cert.cer");

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    // ---- mock IdP setup --------------------------------------------
    let idp_credentials = SamlCredentials {
        signing_key: Some(PrivateKeyPem::new(FIXTURE_PRIVKEY_PEM.to_string())),
        signing_certificate: Some(saml_rs::CertificatePem::new(FIXTURE_CERT_PEM.to_string())),
        ..SamlCredentials::default()
    };

    // The IdP declares two attribute placeholders — `email` and
    // `displayName` — which get filled from the fixture user at
    // response-mint time. The SP's `principal_from_sso_session`
    // maps these onto the Vela claim URIs via the allowlist in
    // `principal.rs`. This is what real IdPs (Okta, Entra) emit.
    let templates = TemplatePolicy {
        login_response_template: Some(LoginResponseTemplate {
            context: None,
            attributes: vec![
                LoginResponseAttribute {
                    name: "email".to_string(),
                    name_format: "urn:oasis:names:tc:SAML:2.0:attrname-format:basic".to_string(),
                    value_xsi_type: "xs:string".to_string(),
                    value_tag: "Email".to_string(),
                    value_xmlns_xs: None,
                    value_xmlns_xsi: None,
                },
                LoginResponseAttribute {
                    name: "displayName".to_string(),
                    name_format: "urn:oasis:names:tc:SAML:2.0:attrname-format:basic".to_string(),
                    value_xsi_type: "xs:string".to_string(),
                    value_tag: "DisplayName".to_string(),
                    value_xmlns_xs: None,
                    value_xmlns_xsi: None,
                },
            ],
        }),
        ..Default::default()
    };

    let idp_config = IdpConfig::builder(SamlEntityId::try_new(IDP_ENTITY_ID)?)
        // Both bindings advertised so the SP can pick either;
        // start_sso(::redirect()) matches the redirect endpoint.
        .sso_endpoint(SsoEndpoint::redirect(IDP_SSO_URL)?)
        .sso_endpoint(SsoEndpoint::post(IDP_SSO_URL)?)
        .credentials(idp_credentials)
        .validation(IdpValidationPolicy::strict())
        .templates(templates)
        .build()?;
    let idp = Arc::new(Saml::idp(idp_config)?);
    let idp_metadata_xml = idp.metadata_xml().to_string();

    // ---- Vela SP setup ---------------------------------------------
    //
    // `.with_clock_skew(Duration::ZERO)` — the ACS route
    // (`crates/identity-enterprise-sso/src/routes.rs`) maps
    // `SamlConfig::clock_skew` into `ClockSkew::from_millis(N, N)`. saml-rs
    // interprets the first `N` as a `NotBefore` shift-forward: positive
    // `N` means the SP demands the assertion's `NotBefore` be at least
    // `N` ms in the PAST (`not_before + N <= now`). saml-rs 0.3.0's
    // default IdP template stamps `Conditions.NotBefore = now_iso8601()`
    // — the same instant as when the response is minted — so the
    // 60-second default skew rejects every assertion the mock IdP
    // produces. In a full offline in-process demo there's no real clock
    // skew to tolerate, so we set the SP-side skew to zero here. A
    // production deployment fronting a real IdP either lives with the
    // strict `NotBefore` check or waits on a follow-up that flips the
    // routes.rs mapping to `from_millis(-skew_ms, skew_ms)` (positive
    // `not_on_or_after` skew is the leniency that actually matters).
    let saml_config = SamlConfig::new(
        SP_ENTITY_ID,
        SP_ACS_URL,
        idp_metadata_xml,
        PrivateKey::new(FIXTURE_PRIVKEY_PEM.to_string()),
        Certificate::new(FIXTURE_CERT_PEM.to_string()),
        JwtBridgeKey::generate(),
    )
    .with_clock_skew(Duration::ZERO);
    let provider = SamlProvider::new(PROVIDER_NAME, saml_config)?.shared();

    // The mock IdP needs an `SpDescriptor` to verify the SP's
    // outbound AuthnRequest, plus a raw `ServiceProvider` (built from
    // the same SP metadata) to drive the response render. Both parse
    // once at boot from the SP's published metadata.
    let sp_metadata_xml = provider.sp_metadata_xml().to_string();
    let sp_descriptor = SpDescriptor::from_metadata_xml_for(
        SamlEntityId::try_new(SP_ENTITY_ID)?,
        &sp_metadata_xml,
        MetadataTrustPolicy::UnsignedForCompatibility,
    )?;
    let raw_sp = Arc::new(ServiceProvider::from_metadata(
        &sp_metadata_xml,
        EntitySetting::default(),
    )?);

    let session_layer = SessionLayer::new(SessionSigningKey::generate())
        .insecure_for_local_dev();
    let auth: SharedAuth = Arc::new(DevProvider::new());

    let saml_state = SamlAppState::new(session_layer.clone());
    saml_state
        .register_provider(PROVIDER_NAME, provider.clone())
        .await;

    // Demo routes carry no state; SAML routes carry `SamlAppState`
    // which `install_saml` wires internally.
    let app_routes = Router::new()
        .route("/demo/current", get(current_handler))
        .route("/demo/whoami", get(whoami_handler))
        .route("/demo/protected", post(protected_handler))
        .layer(Extension(auth));

    let sp_router = install_saml(app_routes, saml_state)
        .layer(axum::middleware::from_fn_with_state(
            session_layer.clone(),
            session_mw,
        ))
        .layer(cors_for_local_vite("http://localhost:5304"));

    // ---- mock IdP router -------------------------------------------
    let idp_state = MockIdpState {
        idp: idp.clone(),
        sp_descriptor,
        raw_sp,
        flows: Arc::new(RwLock::new(HashMap::new())),
    };
    let idp_router = mock_idp_router(idp_state);

    // ---- serve both concurrently -----------------------------------
    let sp_listener = TcpListener::bind(SP_LISTEN).await?;
    let idp_listener = TcpListener::bind(IDP_LISTEN).await?;
    tracing::info!("mock SAML IdP listening on http://{IDP_LISTEN}");
    tracing::info!("auth-enterprise-sso SP listening on http://{SP_LISTEN}");
    tracing::info!("seeded subject: {SEED_SUBJECT}");

    let idp_handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(idp_listener, idp_router).await {
            tracing::error!("mock IdP server exited: {e}");
        }
    });
    let sp_handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(sp_listener, sp_router).await {
            tracing::error!("SP server exited: {e}");
        }
    });
    tokio::select! {
        r = idp_handle => { r?; }
        r = sp_handle => { r?; }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// SP handlers
// ---------------------------------------------------------------------

/// Readiness probe used by Playwright's `backend()` helper. Returns
/// 204 for the unauthenticated caller (still 2xx, so the "server
/// ready" check accepts it) or 200 with `{ principal }` if the caller
/// already has a session.
async fn whoami_handler(MaybePrincipal(principal): MaybePrincipal) -> Response {
    match principal {
        Some(p) => Json(json!({ "principal": p })).into_response(),
        None => (StatusCode::NO_CONTENT, "").into_response(),
    }
}

/// Public read of the current principal. Frontend fetches this on
/// load + after ACS to render the signed-in view.
async fn current_handler(principal: Option<Extension<PrincipalRecord>>) -> Response {
    match principal {
        Some(Extension(p)) => Json(json!({ "principal": p })).into_response(),
        None => (StatusCode::NO_CONTENT, "").into_response(),
    }
}

/// `require!`-gated demo route. The `DevProvider` is permissive so any
/// authenticated caller passes; the point of the example is to
/// demonstrate the shape.
async fn protected_handler(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
) -> Response {
    require!(auth, principal.0, "demo.protected", "read");
    Json(json!({
        "message": "hello from the protected route",
        "principal": *principal,
    }))
    .into_response()
}

// ---------------------------------------------------------------------
// Mock SAML IdP
// ---------------------------------------------------------------------

/// One outstanding SP-initiated flow the mock IdP is tracking between
/// its `/idp/sso` (parse AuthnRequest, render consent) and
/// `/idp/consent` (mint response) handlers.
///
/// Stored server-side so the consent page's form only carries a short
/// opaque `flow_id` rather than round-tripping the full base64+
/// deflated SAMLRequest through the browser.
#[derive(Debug, Clone)]
struct PendingFlow {
    /// SP AuthnRequest ID — becomes `InResponseTo` on the SAMLResponse.
    request_id: String,
    /// Echoed back verbatim per SAML core §3.4.3.
    relay_state: Option<String>,
    /// Wall-clock deadline. Consent pages that sit unattended past
    /// this drop the flow when the consent handler tries to `take` it.
    expires_at: SystemTime,
}

#[derive(Clone)]
struct MockIdpState {
    idp: Arc<Saml<saml_rs::Idp>>,
    /// Parsed once at boot from the SP's published metadata — used to
    /// verify the SP's AuthnRequest signature.
    sp_descriptor: SpDescriptor,
    /// Raw `ServiceProvider` handle used to drive
    /// `create_login_response` with attribute statements (typed
    /// `respond_sso` doesn't yet propagate attribute values — see the
    /// `render_signed_response` docstring).
    raw_sp: Arc<ServiceProvider>,
    flows: Arc<RwLock<HashMap<String, PendingFlow>>>,
}

fn mock_idp_router(state: MockIdpState) -> Router {
    Router::new()
        .route("/idp/metadata", get(idp_metadata_handler))
        .route("/idp/sso", get(idp_sso_handler))
        .route("/idp/consent", get(idp_consent_handler))
        .with_state(state)
}

/// IdP metadata — served with the SAML content type so an admin who
/// pastes this URL into an IdP-side "SP registration" tool sees a
/// machine-readable descriptor. (Real deployments consume metadata
/// from the IdP, not the SP; here it's just for symmetry / dev
/// inspection.)
async fn idp_metadata_handler(State(st): State<MockIdpState>) -> Response {
    let xml = st.idp.metadata_xml().to_string();
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "application/samlmetadata+xml",
        )],
        xml,
    )
        .into_response()
}

/// Query the IdP receives from the SP's HTTP-Redirect AuthnRequest.
/// Fields are the SAML core §3.4.4.1 wire shape.
#[derive(Debug, Deserialize)]
struct AuthnRequestQuery {
    #[serde(default, rename = "SAMLRequest")]
    saml_request: Option<String>,
    #[serde(default, rename = "RelayState")]
    relay_state: Option<String>,
    #[serde(default, rename = "SigAlg")]
    sig_alg: Option<String>,
    #[serde(default, rename = "Signature")]
    signature: Option<String>,
}

/// Handle the SP's HTTP-Redirect AuthnRequest, parse via the typed
/// `receive_sso`, stash the request-id + relay-state under a fresh
/// flow_id, and render the "consent" page.
async fn idp_sso_handler(
    State(st): State<MockIdpState>,
    Query(params): Query<AuthnRequestQuery>,
) -> Response {
    let query = rebuild_query(&params);
    let input = BrowserInput::<saml_rs::AuthnRequest>::redirect(&query);

    // `DisabledForCompatibility` on the replay cache — the mock IdP
    // side runs no replay cache of its own; the SP-side one is the
    // authoritative guard against response replay, and it's covered
    // by the spec's replay-rejection edge case.
    let validation = SamlValidationContext::new(
        SystemTime::now(),
        ReplayPolicy::DisabledForCompatibility,
    )
    .with_replay_retention(Duration::from_secs(300));

    let received = match st.idp.receive_sso(&st.sp_descriptor, input, validation) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "receive_sso failed");
            return (
                StatusCode::BAD_REQUEST,
                format!("mock-idp: invalid SAMLRequest: {e}"),
            )
                .into_response();
        }
    };

    let flow_id = random_token();
    let flow = PendingFlow {
        request_id: received.message().id().as_str().to_string(),
        relay_state: received
            .relay_state()
            .as_deref()
            .map(std::string::ToString::to_string),
        expires_at: SystemTime::now() + IDP_FLOW_TTL,
    };
    st.flows.write().await.insert(flow_id.clone(), flow);

    let issuer = received.message().issuer().as_str().to_string();
    let body = render_consent_page(&flow_id, &issuer);
    Html(body).into_response()
}

/// Query on the consent handler — carries the `flow_id` we stashed.
#[derive(Debug, Deserialize)]
struct ConsentQuery {
    #[serde(default)]
    flow_id: Option<String>,
}

/// Consume the pending flow and mint a signed SAMLResponse. Returns
/// HTML with an auto-submitting form that POSTs the SAMLResponse to
/// the SP's ACS URL.
async fn idp_consent_handler(
    State(st): State<MockIdpState>,
    Query(q): Query<ConsentQuery>,
) -> Response {
    let flow_id = match q.flow_id {
        Some(id) if !id.is_empty() => id,
        _ => return (StatusCode::BAD_REQUEST, "missing flow_id").into_response(),
    };
    let flow = {
        let mut guard = st.flows.write().await;
        guard.remove(&flow_id)
    };
    let flow = match flow {
        Some(f) if SystemTime::now() < f.expires_at => f,
        Some(_) => return (StatusCode::BAD_REQUEST, "flow expired").into_response(),
        None => return (StatusCode::BAD_REQUEST, "unknown flow_id").into_response(),
    };

    match render_signed_response(&st, &flow) {
        Ok(html) => Html(html).into_response(),
        Err(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg).into_response(),
    }
}

/// Build the signed SAMLResponse HTML form. Uses the raw
/// `IdentityProvider::create_login_response` path so we can plumb
/// through `User::attributes` — the typed `Saml<Idp>::respond_sso`
/// only accepts a `Subject::name_id` and drops attribute statements in
/// saml-rs 0.3.0, so a caller that wants real IdP shapes (Okta, Entra
/// ID, PingID all emit `email` + `displayName` attributes) has to dip
/// into the raw layer. `Outbound<SsoResponse>::try_from` re-wraps the
/// raw `BindingContext` into the typed action shape.
fn render_signed_response(st: &MockIdpState, flow: &PendingFlow) -> Result<String, String> {
    let user = User {
        name_id: SEED_SUBJECT.to_string(),
        // Matches the TemplatePolicy attribute value_tags declared on
        // IdpConfig above (`Email`, `DisplayName`). saml-rs's response
        // renderer errors if a declared attribute is missing a value.
        attributes: vec![
            ("Email".to_string(), SEED_SUBJECT.to_string()),
            ("DisplayName".to_string(), SEED_DISPLAY_NAME.to_string()),
        ],
        session_index: None,
    };
    let options = LoginResponseOptions {
        in_response_to: Some(flow.request_id.as_str()),
        relay_state: flow.relay_state.as_deref(),
        encrypt_then_sign: false,
        custom: None,
    };
    let ctx = st
        .idp
        .raw_identity_provider()
        .create_login_response(&st.raw_sp, RawBinding::Post, &user, &options)
        .map_err(|e| format!("mock-idp: create_login_response failed: {e}"))?;
    // Wrap back into the typed action shape so we can use its own
    // auto-submit form renderer.
    let outbound = Outbound::<SsoResponse>::try_from(ctx)
        .map_err(|e| format!("mock-idp: outbound wrap failed: {e}"))?;
    Ok(outbound.raw_context().post_form())
}

/// Render the tiny "consent" page. One button that GETs the consent
/// handler with the flow_id.
fn render_consent_page(flow_id: &str, sp_issuer: &str) -> String {
    // Both the flow_id and the SP issuer come from server-side state
    // (the SP issuer comes from a signature-validated AuthnRequest),
    // so they are already trustworthy. Still, `html_escape` them
    // defensively to keep the fixture bomb-proof — the auth-oidc mock
    // OP does the same.
    let flow_id_esc = html_escape(flow_id);
    let sp_esc = html_escape(sp_issuer);
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Mock SAML IdP — sign in</title>
<style>
  body {{ font-family: system-ui, -apple-system, sans-serif; max-width: 32rem; margin: 3rem auto; padding: 0 1rem; color: #222; }}
  .card {{ border: 1px solid #ccc; border-radius: 0.5rem; padding: 1.5rem; }}
  h1 {{ margin-top: 0; font-size: 1.25rem; }}
  a.btn {{ display: inline-block; padding: 0.6rem 1rem; background: #2563eb; color: white; border-radius: 0.25rem; text-decoration: none; }}
  code {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.85rem; word-break: break-all; }}
</style>
</head>
<body>
  <div class="card">
    <h1>Mock SAML Identity Provider</h1>
    <p>
      Service Provider <code>{sp_esc}</code> is asking the IdP to
      sign you in.
    </p>
    <p>
      This is a mock IdP running in-process for the
      <code>examples/auth-enterprise-sso</code> showcase. No real
      credentials are checked; clicking below signs you in as
      <code>{SEED_SUBJECT}</code> and auto-posts a signed SAMLResponse
      to the SP's ACS URL.
    </p>
    <p>
      <a class="btn" data-testid="mock-idp-consent" href="/idp/consent?flow_id={flow_id_esc}">
        Sign in as {SEED_SUBJECT}
      </a>
    </p>
  </div>
</body>
</html>
"#
    )
}

// ---------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------

/// Rebuild the query string saml-rs's redirect-binding parser expects
/// — `SAMLRequest=...&RelayState=...&SigAlg=...&Signature=...` in the
/// order the SP emitted them. axum's `Query<T>` decodes into named
/// fields; we re-serialise so `BrowserInput::redirect` gets a single
/// query string it can hand to `saml-rs`'s parser.
fn rebuild_query(params: &AuthnRequestQuery) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    if let Some(v) = &params.saml_request {
        ser.append_pair("SAMLRequest", v);
    }
    if let Some(v) = &params.relay_state {
        ser.append_pair("RelayState", v);
    }
    if let Some(v) = &params.sig_alg {
        ser.append_pair("SigAlg", v);
    }
    if let Some(v) = &params.signature {
        ser.append_pair("Signature", v);
    }
    ser.finish()
}

fn random_token() -> String {
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

/// Minimal HTML entity escaper. Handles the five predefined XML
/// entities — plenty for `<code>` embeds. Not a general-purpose
/// escaper (no numeric character references), by design: the inputs
/// come from server-side state, not user text.
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Permissive CORS for the Vite dev origin. Credentials on so the
/// session cookie MAY cross an origin boundary during debugging.
/// The primary browser flow proxies through Vite so it's same-origin.
fn cors_for_local_vite(origin: &'static str) -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin(origin.parse::<HeaderValue>().unwrap())
        .allow_credentials(true)
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
}
