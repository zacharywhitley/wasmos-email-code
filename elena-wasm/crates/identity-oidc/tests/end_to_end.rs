//! End-to-end OIDC flow, driven against a wiremock-mounted OP.
//!
//! Mocks the two OP endpoints Vela's authorization-code + PKCE flow
//! hits — the discovery document + the JWKS — and asserts the router:
//!
//! - Redirects to the OP's authorize URL carrying our state, nonce, and
//!   PKCE challenge.
//! - On callback with a matching state, exchanges the code, verifies
//!   the id_token, mints a session, and 302s back to the app.
//! - Rejects a callback whose state doesn't match a stored flow.
//! - Rejects a callback whose id_token signature is bogus.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::middleware;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rsa::pkcs8::EncodePrivateKey;
use serde_json::json;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use identity_oidc::{
    install_oidc, install_oidc_with_state_store, DiscoveryFetcher, JwksFetcher, MemoryStateStore,
    OidcConfig, OidcProvider, OidcProviderRegistry,
};
use wasmos_auth::session::{
    session_mw, MemorySessionStore, SessionLayer, SigningKey, SESSION_COOKIE_NAME,
};

// -----------------------------------------------------------------
// helpers
// -----------------------------------------------------------------

struct TestOp {
    server: MockServer,
    #[allow(dead_code)]
    rsa: rsa::RsaPrivateKey,
    priv_der: Vec<u8>,
    pub_der_n: String, // base64url(n)
    pub_der_e: String, // base64url(e)
    kid: String,
}

impl TestOp {
    async fn start() -> Self {
        let server = MockServer::start().await;
        let mut rng = rand::thread_rng();
        let priv_key = rsa::RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let priv_der = priv_key.to_pkcs8_der().unwrap().as_bytes().to_vec();
        let pub_key = priv_key.to_public_key();
        // Encode n and e as base64url for the JWKS.
        use rsa::traits::PublicKeyParts;
        let n = pub_key.n().to_bytes_be();
        let e = pub_key.e().to_bytes_be();
        let n_b64 = URL_SAFE_NO_PAD.encode(&n);
        let e_b64 = URL_SAFE_NO_PAD.encode(&e);
        Self {
            server,
            rsa: priv_key,
            priv_der,
            pub_der_n: n_b64,
            pub_der_e: e_b64,
            kid: "test-kid-1".into(),
        }
    }

    fn issuer(&self) -> String {
        self.server.uri()
    }

    async fn mount_discovery(&self) {
        let doc = json!({
            "issuer": self.issuer(),
            "authorization_endpoint": format!("{}/authorize", self.issuer()),
            "token_endpoint": format!("{}/token", self.issuer()),
            "jwks_uri": format!("{}/jwks", self.issuer()),
            "id_token_signing_alg_values_supported": ["RS256"],
            "code_challenge_methods_supported": ["S256"],
        });
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(doc))
            .mount(&self.server)
            .await;
    }

    async fn mount_jwks(&self) {
        let jwks = json!({
            "keys": [{
                "kty": "RSA",
                "kid": &self.kid,
                "alg": "RS256",
                "use": "sig",
                "n": &self.pub_der_n,
                "e": &self.pub_der_e,
            }]
        });
        Mock::given(method("GET"))
            .and(path("/jwks"))
            .respond_with(ResponseTemplate::new(200).set_body_json(jwks))
            .mount(&self.server)
            .await;
    }

    /// Fabricate a signed id_token for `sub`. Uses this crate's
    /// internal `jwt::encode_with_header` (available via
    /// `#[cfg(test)]`) so a signed token is byte-identical to what a
    /// real OP would emit against the same keypair.
    fn sign_id_token(&self, sub: &str, aud: &str, extra_claims: serde_json::Value) -> String {
        let mut claims = json!({
            "iss": self.issuer(),
            "sub": sub,
            "aud": aud,
            "exp": now_secs() + 300,
            "iat": now_secs(),
        });
        if let Some(obj) = extra_claims.as_object() {
            for (k, v) in obj {
                claims[k] = v.clone();
            }
        }
        let mut header_extra = serde_json::Map::new();
        header_extra.insert("kid".into(), json!(self.kid.clone()));
        identity_oidc::jwt::encode_with_header(
            identity_oidc::jwt::Algorithm::Rs256,
            &header_extra,
            &claims.to_string(),
            &self.priv_der,
        )
        .expect("sign")
    }

    /// Mount a `POST /token` handler that returns a signed id_token
    /// carrying `nonce` + `sub`. Used by the callback happy-path.
    async fn mount_token(&self, sub: &str, aud: &str, nonce: &str, extra_claims: serde_json::Value) {
        let id_token = self.sign_id_token(
            sub,
            aud,
            {
                let mut c = extra_claims;
                c["nonce"] = json!(nonce);
                c
            },
        );
        let body = json!({
            "access_token": "opaque-access",
            "token_type": "Bearer",
            "expires_in": 3600,
            "id_token": id_token,
        });
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&self.server)
            .await;
    }
}

fn now_secs() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

fn build_router(op: &TestOp, state_store: Arc<MemoryStateStore>) -> (Router, SessionLayer) {
    let http = reqwest::Client::builder().build().unwrap();
    let discovery = Arc::new(DiscoveryFetcher::new(http.clone()));
    let jwks = Arc::new(JwksFetcher::new(http.clone()));
    let cfg = OidcConfig::new(op.issuer(), "test-client-id", "https://app.example/identity/oidc/testop/callback");
    let provider = OidcProvider {
        name: "testop".into(),
        config: cfg,
        discovery,
        jwks,
        http,
    };
    let mut registry = OidcProviderRegistry::new();
    registry.register(provider);
    let session_layer = SessionLayer::new(SigningKey::generate())
        .with_store(Arc::new(MemorySessionStore::default()))
        .insecure_for_local_dev();
    let router = install_oidc_with_state_store(
        Router::new(),
        registry,
        session_layer.clone(),
        state_store,
    );
    let router = router.layer(middleware::from_fn_with_state(session_layer.clone(), session_mw));
    (router, session_layer)
}

// -----------------------------------------------------------------
// tests
// -----------------------------------------------------------------

#[tokio::test]
async fn authorize_redirects_to_op_with_pkce_s256() {
    let op = TestOp::start().await;
    op.mount_discovery().await;

    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store.clone());
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/authorize")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::FOUND);
    let loc = resp.headers().get("location").unwrap().to_str().unwrap().to_string();
    assert!(loc.starts_with(&format!("{}/authorize", op.issuer())), "got: {loc}");
    // PKCE S256 present.
    assert!(loc.contains("code_challenge_method=S256"), "loc: {loc}");
    assert!(loc.contains("code_challenge="), "loc: {loc}");
    // State + nonce present.
    assert!(loc.contains("state="), "loc: {loc}");
    assert!(loc.contains("nonce="), "loc: {loc}");
    // Scope openid profile email requested.
    assert!(loc.contains("scope=openid+profile+email"), "loc: {loc}");
    // Response type is 'code' — Authorization Code flow, not implicit.
    assert!(loc.contains("response_type=code"), "loc: {loc}");
    // client_id echoed.
    assert!(loc.contains("client_id=test-client-id"), "loc: {loc}");
}

#[tokio::test]
async fn unknown_provider_yields_400() {
    let op = TestOp::start().await;
    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store);
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/does-not-exist/authorize")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn callback_missing_state_yields_400() {
    let op = TestOp::start().await;
    op.mount_discovery().await;
    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store);
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/callback?code=xyz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn callback_unknown_state_rejected() {
    let op = TestOp::start().await;
    op.mount_discovery().await;
    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store);
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/callback?code=xyz&state=nope")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn callback_op_error_returned() {
    let op = TestOp::start().await;
    op.mount_discovery().await;
    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store);
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/callback?error=access_denied&error_description=User+cancelled&state=x")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn full_happy_path_mints_session() {
    let op = TestOp::start().await;
    op.mount_discovery().await;
    op.mount_jwks().await;

    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store.clone());

    // Drive authorize to stash a real state + PKCE + nonce.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/authorize?return_to=/dashboard")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let loc = resp.headers().get("location").unwrap().to_str().unwrap().to_string();
    let (state, nonce) = extract_state_and_nonce(&loc);

    // Register the token endpoint response using the nonce we just
    // stashed. wiremock's mounts stack, so this doesn't conflict with
    // discovery/jwks mounts above.
    op.mount_token(
        "user-123",
        "test-client-id",
        &nonce,
        json!({
            "email": "u@example.com",
            "email_verified": true,
            "name": "User Number 123",
        }),
    )
    .await;

    let resp = router
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/identity/oidc/testop/callback?code=goodcode&state={state}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::FOUND, "resp: {resp:?}");
    let loc = resp.headers().get("location").unwrap().to_str().unwrap();
    assert_eq!(loc, "/dashboard");
    // Session cookie present.
    let cookies = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(
        cookies.iter().any(|c| c.starts_with(&format!("{SESSION_COOKIE_NAME}="))),
        "session cookie not set. Cookies: {cookies:?}"
    );
}

#[tokio::test]
async fn callback_rejects_bogus_signature() {
    let op = TestOp::start().await;
    op.mount_discovery().await;
    op.mount_jwks().await;

    let store = Arc::new(MemoryStateStore::new());
    let (router, _sl) = build_router(&op, store);

    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/authorize")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let loc = resp.headers().get("location").unwrap().to_str().unwrap().to_string();
    let (state, _nonce) = extract_state_and_nonce(&loc);

    // Return a token whose id_token has a valid header but a garbage
    // signature suffix. Sign it against a DIFFERENT key by using a
    // freshly generated one.
    let mut rng = rand::thread_rng();
    let other = rsa::RsaPrivateKey::new(&mut rng, 2048).unwrap();
    let other_der = other.to_pkcs8_der().unwrap().as_bytes().to_vec();
    let mut extra = serde_json::Map::new();
    extra.insert("kid".into(), json!(op.kid.clone()));
    let bad_token = identity_oidc::jwt::encode_with_header(
        identity_oidc::jwt::Algorithm::Rs256,
        &extra,
        &json!({
            "iss": op.issuer(),
            "sub": "u",
            "aud": "test-client-id",
            "exp": now_secs() + 60,
            "iat": now_secs(),
        })
        .to_string(),
        &other_der,
    )
    .unwrap();

    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "a",
            "token_type": "Bearer",
            "id_token": bad_token,
        })))
        .mount(&op.server)
        .await;

    let resp = router
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/identity/oidc/testop/callback?code=whatever&state={state}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    // Signature mismatch — BAD_REQUEST per error kind mapping.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn install_oidc_mounts_default_state_store() {
    // Coverage for the memory-store-default install path.
    let op = TestOp::start().await;
    op.mount_discovery().await;

    let http = reqwest::Client::builder().build().unwrap();
    let discovery = Arc::new(DiscoveryFetcher::new(http.clone()));
    let jwks = Arc::new(JwksFetcher::new(http.clone()));
    let cfg = OidcConfig::new(op.issuer(), "cid", "https://app/cb");
    let provider = OidcProvider {
        name: "testop".into(),
        config: cfg,
        discovery,
        jwks,
        http,
    };
    let mut registry = OidcProviderRegistry::new();
    registry.register(provider);
    let session_layer = SessionLayer::new(SigningKey::generate()).insecure_for_local_dev();
    let router = install_oidc(Router::new(), registry, session_layer);
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/identity/oidc/testop/authorize")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FOUND);
}

/// Parse the state + nonce out of the OP-facing authorize URL the
/// authorize handler redirects to. Uses `url` for correctness so
/// url-encoded values round-trip cleanly.
fn extract_state_and_nonce(loc: &str) -> (String, String) {
    let u = url::Url::parse(loc).expect("valid location");
    let mut state = None;
    let mut nonce = None;
    for (k, v) in u.query_pairs() {
        if k == "state" {
            state = Some(v.into_owned());
        } else if k == "nonce" {
            nonce = Some(v.into_owned());
        }
    }
    (state.expect("state"), nonce.expect("nonce"))
}

