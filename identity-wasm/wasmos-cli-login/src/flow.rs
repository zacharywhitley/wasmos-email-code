//! `LoginFlow` builder + `login(cfg, store)` convenience + the
//! end-to-end OAuth/OIDC Authorization Code + PKCE orchestration.
//!
//! The whole state machine lives here so Cobalt (and every other
//! consumer) sees only `login(cfg, store).await?` without
//! reconstructing any part of it.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use url::Url;
use wasmos_oidc::{
    discover, AuthorizationRequestBuilder, DiscoveryDocument, HttpClient, PkceVerifier,
    ReqwestHttpClient,
};
use wasmos_tokens::{
    AccessToken, Clock, CredentialStore, PersistedCredential, SecretString, SystemClock, TokenType,
};

use crate::browser::{BrowserLauncher, SystemBrowserLauncher};
use crate::config::{derive_store_key, LoginConfig, LoginOutcome};
use crate::error::LoginError;
use crate::loopback::LoopbackListener;

/// Normal consumer entry point.
///
/// Delegates to `LoginFlow::new(cfg).run(store).await` with the
/// system defaults for HTTP (`ReqwestHttpClient`), browser
/// (`SystemBrowserLauncher`), and clock (`SystemClock`).
pub async fn login(
    cfg: LoginConfig,
    store: Arc<dyn CredentialStore>,
) -> Result<LoginOutcome, LoginError> {
    LoginFlow::new(cfg).run(store).await
}

/// Full-control login flow — the normal `login(cfg, store)`
/// delegates to this with system defaults. Tests reach for this
/// builder to inject mock HTTP / browser / clock.
pub struct LoginFlow {
    cfg: LoginConfig,
    http: Option<Arc<dyn HttpClient>>,
    browser: Option<Arc<dyn BrowserLauncher>>,
    clock: Option<Arc<dyn Clock>>,
    /// Optional pre-fetched discovery document — skips
    /// `discover()` entirely. Used by tests whose mock AS runs
    /// on `http://127.0.0.1:...` and therefore cannot be a valid
    /// `Issuer` (which requires https).
    discovery_override: Option<DiscoveryDocument>,
    /// Optional pre-generated PKCE verifier — tests use this to
    /// assert the token-request body carries the expected
    /// `code_verifier`.
    pkce_override: Option<PkceVerifier>,
    /// Optional pre-generated state — tests use this to assert
    /// state round-trips through the browser-redirect path.
    state_override: Option<String>,
}

impl LoginFlow {
    /// Start a flow with just the config. All other dependencies
    /// default to real implementations.
    pub fn new(cfg: LoginConfig) -> Self {
        Self {
            cfg,
            http: None,
            browser: None,
            clock: None,
            discovery_override: None,
            pkce_override: None,
            state_override: None,
        }
    }

    /// Inject a custom [`HttpClient`] (used by tests).
    pub fn http(mut self, http: Arc<dyn HttpClient>) -> Self {
        self.http = Some(http);
        self
    }

    /// Inject a custom [`BrowserLauncher`] (used by tests).
    pub fn browser(mut self, browser: Arc<dyn BrowserLauncher>) -> Self {
        self.browser = Some(browser);
        self
    }

    /// Inject a custom [`Clock`] (used by tests).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Skip OIDC discovery and use the supplied document directly
    /// (test-only — the real path always goes through
    /// `wasmos_oidc::discover`).
    pub fn discovery_document(mut self, doc: DiscoveryDocument) -> Self {
        self.discovery_override = Some(doc);
        self
    }

    /// Deterministic PKCE verifier for test assertions.
    pub fn pkce_verifier(mut self, v: PkceVerifier) -> Self {
        self.pkce_override = Some(v);
        self
    }

    /// Deterministic `state` for test assertions.
    pub fn state(mut self, state: impl Into<String>) -> Self {
        self.state_override = Some(state.into());
        self
    }

    /// Execute the login dance:
    ///
    ///   1. OIDC discovery (unless `discovery_document` was set).
    ///   2. Generate PKCE verifier (S256) + random `state`.
    ///   3. Bind loopback listener on `cfg.redirect_port`.
    ///   4. Build the authorization URL (via `wasmos-oidc`).
    ///   5. Launch the browser (surface URL on failure).
    ///   6. Accept exactly one valid callback (strict bounds).
    ///   7. Verify `state` matches; extract code.
    ///   8. Exchange code + verifier at the token endpoint.
    ///   9. Persist [`PersistedCredential`] via `store`.
    ///  10. Return the [`LoginOutcome`].
    pub async fn run(
        self,
        store: Arc<dyn CredentialStore>,
    ) -> Result<LoginOutcome, LoginError> {
        let http: Arc<dyn HttpClient> =
            self.http.unwrap_or_else(|| Arc::new(ReqwestHttpClient::default()));
        let browser: Arc<dyn BrowserLauncher> =
            self.browser.unwrap_or_else(|| Arc::new(SystemBrowserLauncher));
        let clock: Arc<dyn Clock> = self.clock.unwrap_or_else(|| Arc::new(SystemClock));

        // 1 · discovery
        let discovery = match self.discovery_override {
            Some(d) => d,
            None => discover(&self.cfg.issuer, &*http)
                .await
                .map_err(|e| LoginError::Discovery(e.to_string()))?,
        };
        let authorize_endpoint = discovery
            .authorization_endpoint
            .clone()
            .ok_or_else(|| LoginError::Discovery(
                "discovery document missing authorization_endpoint".into(),
            ))?;
        let token_endpoint = discovery.token_endpoint.clone();

        // 2 · PKCE + state
        let verifier = self.pkce_override.unwrap_or_else(PkceVerifier::random);
        let challenge = verifier.challenge_s256();
        let state = self.state_override.unwrap_or_else(random_state);

        // 3 · loopback listener
        let listener = LoopbackListener::bind(self.cfg.redirect_port).await?;
        let redirect_uri = listener.redirect_uri();

        // 4 · authorization URL
        let mut builder = AuthorizationRequestBuilder::new(authorize_endpoint, &self.cfg.client_id)
            .redirect_uri(&redirect_uri)
            .scopes(self.cfg.scopes.clone())
            .state(&state)
            .pkce(challenge);
        if let Some(aud) = &self.cfg.audience {
            // RFC 8707 — AS pins the resource at authorize time and
            // uses it as the minted token's `aud`. Legacy `audience`
            // param kept for AS's that only recognise that spelling.
            builder = builder.extra_param("audience", aud.clone());
            builder = builder.extra_param("resource", aud.clone());
        }
        let auth_url = builder
            .build()
            .map_err(|e| LoginError::Discovery(format!("build auth url: {e}")))?;
        let auth_url_str = auth_url.to_string();

        // 5 · browser (surface URL on failure; keep listener running)
        if let Err(_be) = browser.open(&auth_url_str) {
            // The listener stays bound inside its hard timeout —
            // the user can paste the URL into any browser and the
            // dance still completes. Signal to the caller that
            // automatic launch failed so the CLI can print
            // guidance; the caller will typically still await
            // the listener, but to keep this layer honest we
            // surface the error and let the caller decide
            // whether to proceed. Cobalt's `cobalt login` wraps
            // this into "couldn't open browser; open: <url>" +
            // continues waiting.
            return Err(LoginError::BrowserLaunchFailed { url: auth_url_str });
        }

        // 6 · one valid callback within the overall timeout
        let callback = listener.accept_one_callback(self.cfg.timeout).await?;

        // 7 · state check
        if callback.state.as_deref() != Some(state.as_str()) {
            return Err(LoginError::StateMismatch);
        }

        // 8 · token exchange
        let (access_token, unverified_claims) = token_exchange(
            &token_endpoint,
            &self.cfg.client_id,
            &redirect_uri,
            &callback.code,
            &verifier,
            &self.cfg.scopes,
            self.cfg.audience.as_deref(),
            clock.as_ref(),
        )
        .await?;

        // 9 · persist
        let store_key = derive_store_key(&self.cfg);
        let persisted = persisted_from(
            &self.cfg,
            &access_token,
            unverified_claims.clone(),
            clock.as_ref(),
        );
        store.put(&store_key, &persisted).await?;

        // 10 · outcome
        Ok(LoginOutcome {
            token: access_token,
            unverified_id_token_claims: unverified_claims,
            store_key,
        })
    }
}

/// POST to the token endpoint with the authorization-code grant.
/// Returns the AccessToken + the parsed id_token claims.
///
/// Doing this directly (instead of composing
/// `wasmos-tokens::AuthorizationCodeProvider`) keeps the slice
/// contained — the Provider's `TokenEndpoint` trait needs a
/// reqwest-backed concrete impl which does not yet live in
/// `wasmos-tokens`. The right follow-on is a reqwest `TokenEndpoint`
/// in `wasmos-tokens` so `AuthorizationCodeProvider` and
/// `RefreshingProvider` can be used off-the-shelf.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn token_exchange(
    token_endpoint: &Url,
    client_id: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &PkceVerifier,
    scopes: &[String],
    audience: Option<&str>,
    clock: &dyn Clock,
) -> Result<(AccessToken, serde_json::Value), LoginError> {
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("client_id", client_id.to_string()),
        ("code_verifier", verifier.as_str().to_string()),
    ];
    if !scopes.is_empty() {
        form.push(("scope", scopes.join(" ")));
    }
    if let Some(aud) = audience {
        // Send both the legacy `audience` param (what some AS's accept
        // on token-exchange and auth-code flows) AND RFC 8707
        // `resource` (what spec-compliant AS's use for AC+PKCE to pin
        // the minted token's `aud`). Many AS's — including
        // TegmentumIAM — only use `resource` on authorization-code
        // flow; sending both maximises interop without widening scope.
        // Executable evidence: Cobalt Campaign IX Slice 4 walk
        // 2026-10-03 saw TegmentumIAM mint `aud:[]` on AC+PKCE despite
        // the client passing `audience`, which caused the resource
        // server to reject the token with "aud claim does not name
        // this resource server".
        form.push(("audience", aud.to_string()));
        form.push(("resource", aud.to_string()));
    }

    let resp = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| LoginError::Http(format!("http client: {e}")))?
        .post(token_endpoint.as_str())
        .header("accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| LoginError::Http(format!("POST token endpoint: {e}")))?;

    let status = resp.status();
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| LoginError::Http(format!("token response not JSON: {e}")))?;

    if !status.is_success() {
        // Map OAuth 2 error-response shape to TokenError.
        let err = body.get("error").and_then(|v| v.as_str()).unwrap_or("");
        return Err(LoginError::ReLoginRequired(format!(
            "token endpoint returned {status}: {err}"
        )));
    }

    let access_value = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LoginError::Http("token response missing access_token".into()))?
        .to_string();
    let refresh_value = body
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let expires_in = body
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_else(|| scopes.to_vec());
    let id_token_str = body
        .get("id_token")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let now = clock.now();
    let expires_at = Some(now.saturating_add(expires_in));

    let id_token_claims = match id_token_str.as_deref() {
        Some(jwt) => decode_jwt_payload(jwt).unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    };

    let token = AccessToken {
        value: SecretString::new(access_value),
        expires_at,
        scopes: scope,
        audience: audience.map(str::to_string),
        subject: id_token_claims
            .get("sub")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        issuer: id_token_claims
            .get("iss")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        refresh_token: refresh_value.map(SecretString::new),
    };
    Ok((token, id_token_claims))
}

/// Decode a JWT payload without verifying — this is NOT a
/// signature-verifying parser. The id_token's signature should
/// be checked by callers who care; for persistence we only need
/// the claim shape.
pub(crate) fn decode_jwt_payload(jwt: &str) -> Option<serde_json::Value> {
    let mut parts = jwt.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.as_bytes()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn persisted_from(
    cfg: &LoginConfig,
    token: &AccessToken,
    id_token_claims: serde_json::Value,
    _clock: &dyn Clock,
) -> PersistedCredential {
    PersistedCredential {
        issuer: cfg.issuer.as_url().as_str().trim_end_matches('/').to_string(),
        client_id: cfg.client_id.clone(),
        scopes: token.scopes.clone(),
        access_token: token.value.clone(),
        token_type: TokenType::AccessToken,
        expires_at: token.expires_at.unwrap_or(0),
        refresh_token: token.refresh_token.clone(),
        id_token_claims,
    }
}

/// 32 bytes of CSPRNG → 43-char url-safe base64 (no padding).
pub(crate) fn random_state() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS CSPRNG failure");
    URL_SAFE_NO_PAD.encode(bytes)
}

// Expose a tiny shim for refresh.rs — kept in this module so the
// `reqwest::Client::builder()` setup lives in one place.
pub(crate) async fn refresh_at_endpoint(
    token_endpoint: &Url,
    client_id: &str,
    refresh_token: &str,
    scopes: &[String],
    audience: Option<&str>,
    clock: &dyn Clock,
) -> Result<(AccessToken, serde_json::Value), LoginError> {
    let mut form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token.to_string()),
        ("client_id", client_id.to_string()),
    ];
    if !scopes.is_empty() {
        form.push(("scope", scopes.join(" ")));
    }
    if let Some(aud) = audience {
        form.push(("audience", aud.to_string()));
    }

    let resp = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| LoginError::Http(format!("http client: {e}")))?
        .post(token_endpoint.as_str())
        .header("accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| LoginError::Http(format!("POST refresh: {e}")))?;

    let status = resp.status();
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| LoginError::Http(format!("refresh response not JSON: {e}")))?;

    if !status.is_success() {
        let err = body.get("error").and_then(|v| v.as_str()).unwrap_or("");
        return Err(LoginError::ReLoginRequired(format!(
            "refresh rejected: {status}: {err}"
        )));
    }

    let access_value = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LoginError::Http("refresh response missing access_token".into()))?
        .to_string();
    // Rotation: if the AS returned a NEW refresh_token, that
    // replaces the old one. If it did not, the caller SHOULD
    // retain the old refresh_token where protocol semantics
    // permit — this helper returns `None` here and leaves that
    // decision to [`crate::refresh::ensure_valid_token`], which
    // merges new-or-retained with the persisted state before
    // calling `store.put` atomically.
    let refresh_value = body
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let expires_in = body
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_else(|| scopes.to_vec());
    let id_token_str = body
        .get("id_token")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let now = clock.now();
    let expires_at = Some(now.saturating_add(expires_in));

    let id_token_claims = match id_token_str.as_deref() {
        Some(jwt) => decode_jwt_payload(jwt).unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    };

    let token = AccessToken {
        value: SecretString::new(access_value),
        expires_at,
        scopes: scope,
        audience: audience.map(str::to_string),
        subject: id_token_claims
            .get("sub")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        issuer: id_token_claims
            .get("iss")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        refresh_token: refresh_value.map(SecretString::new),
    };
    Ok((token, id_token_claims))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_state_is_43_chars_url_safe() {
        let s = random_state();
        assert_eq!(s.len(), 43);
        for c in s.chars() {
            assert!(
                c.is_ascii_alphanumeric() || c == '-' || c == '_',
                "non-url-safe char: {c}"
            );
        }
    }

    #[test]
    fn decode_jwt_payload_reads_claims() {
        // RFC 7519 example payload (sub=alice, iss=example).
        let payload = serde_json::json!({"sub":"alice","iss":"example"});
        let p_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        let jwt = format!("header-ignored.{}.sig-ignored", p_b64);
        let got = decode_jwt_payload(&jwt).unwrap();
        assert_eq!(got["sub"], "alice");
        assert_eq!(got["iss"], "example");
    }

    #[test]
    fn decode_jwt_payload_returns_none_on_garbage() {
        assert!(decode_jwt_payload("not-a-jwt").is_none());
    }

    #[test]
    fn persisted_from_round_trips_scopes_and_refresh() {
        use std::time::Duration as D;
        use wasmos_oidc::Issuer;
        let cfg = LoginConfig {
            issuer: Issuer::parse("https://idp.example").unwrap(),
            client_id: "cli".into(),
            scopes: vec!["openid".into()],
            audience: None,
            redirect_port: 0,
            timeout: D::from_secs(10),
        };
        let token = AccessToken {
            value: SecretString::new("acc"),
            expires_at: Some(42),
            scopes: vec!["openid".into(), "profile".into()],
            audience: None,
            subject: None,
            issuer: None,
            refresh_token: Some(SecretString::new("ref")),
        };
        let p = persisted_from(&cfg, &token, serde_json::json!({"sub":"x"}), &SystemClock);
        assert_eq!(p.scopes, vec!["openid", "profile"]);
        assert_eq!(p.access_token.as_str(), "acc");
        assert_eq!(p.refresh_token.as_ref().map(|s| s.as_str()), Some("ref"));
        assert_eq!(p.expires_at, 42);
        assert_eq!(p.id_token_claims["sub"], "x");
    }
}
