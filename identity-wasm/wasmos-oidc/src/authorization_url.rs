//! OAuth 2.0 authorization-endpoint URL construction + redirect
//! callback parsing (RFC 6749 §4.1 authorization-code grant with
//! RFC 7636 PKCE extension).
//!
//! wasmos-oidc does NOT run a browser or drive the user-agent redirect
//! — that is application code. What lives here is the generic URL
//! plumbing on either side of the redirect:
//!
//! * [`AuthorizationRequestBuilder`] composes the `/authorize` URL
//!   the app hands to the browser (RFC 6749 §4.1.1).
//! * [`parse_redirect_callback`] parses the callback URL the IdP
//!   redirects back to (RFC 6749 §4.1.2, including §4.1.2.1 error
//!   responses).
//!
//! Slice D.c already ships the code-to-token exchange
//! ([`crate::TokenEndpoint::authorization_code`](../../../wasmos_tokens/trait.TokenEndpoint.html#method.authorization_code)
//! and `AuthorizationCodeProvider`); this module is the redirect-shaped
//! bracket around it.
//!
//! Rules of thumb:
//! * The `state` parameter is anti-CSRF (RFC 6749 §10.12); apps MUST
//!   supply and verify it. The builder accepts a caller-supplied
//!   value verbatim; the parser echoes it back on success so the app
//!   can compare against what it sent.
//! * PKCE `code_challenge` + `code_challenge_method` (RFC 7636 §4.3)
//!   ride alongside the request when a [`PkceChallenge`] is set.
//! * Vendor-specific fields (e.g. Google's `access_type=offline`,
//!   Azure's `prompt=select_account`) go through
//!   [`AuthorizationRequestBuilder::extra_param`] and are appended
//!   verbatim.

use thiserror::Error;
use url::Url;

use crate::pkce::PkceChallenge;
use crate::OidcError;

/// Fluent builder for an OAuth 2.0 authorization-endpoint URL
/// (RFC 6749 §4.1.1).
///
/// Construct with [`AuthorizationRequestBuilder::new`], populate via
/// the setters, and call [`AuthorizationRequestBuilder::build`] to
/// produce the fully-formed URL the app redirects the browser to.
///
/// # Example
///
/// ```no_run
/// # use url::Url;
/// # use wasmos_oidc::{AuthorizationRequestBuilder, PkceChallenge, PkceVerifier};
/// let verifier = PkceVerifier::random().unwrap();
/// let challenge = verifier.challenge_s256();
/// let auth_url = AuthorizationRequestBuilder::new(
///     Url::parse("https://idp.example.test/authorize").unwrap(),
///     "cobalt-web",
/// )
/// .redirect_uri("https://app.example.test/cb")
/// .scopes(["openid", "profile", "email"])
/// .state("csrf-nonce-abc123")
/// .pkce(challenge)
/// .build()
/// .unwrap();
/// ```
#[derive(Debug, Clone)]
pub struct AuthorizationRequestBuilder {
    auth_endpoint: Url,
    client_id: String,
    redirect_uri: Option<String>,
    scopes: Vec<String>,
    state: Option<String>,
    pkce: Option<PkceChallenge>,
    nonce: Option<String>,
    response_type: String,
    extra: Vec<(String, String)>,
}

impl AuthorizationRequestBuilder {
    /// Start a new authorization request against `auth_endpoint`
    /// (the OIDC-discovery `authorization_endpoint` or vendor-known
    /// URL). `client_id` is the OAuth client identifier the IdP
    /// registered.
    ///
    /// Default `response_type` is `"code"` (RFC 6749 §4.1.1).
    pub fn new(auth_endpoint: Url, client_id: impl Into<String>) -> Self {
        Self {
            auth_endpoint,
            client_id: client_id.into(),
            redirect_uri: None,
            scopes: Vec::new(),
            state: None,
            pkce: None,
            nonce: None,
            response_type: "code".to_string(),
            extra: Vec::new(),
        }
    }

    /// Set the `redirect_uri` (RFC 6749 §3.1.2). Must match one of
    /// the URIs registered with the IdP for this client.
    pub fn redirect_uri(mut self, uri: impl Into<String>) -> Self {
        self.redirect_uri = Some(uri.into());
        self
    }

    /// Set the requested scopes (RFC 6749 §3.3). Values are
    /// space-joined in the outgoing `scope` parameter.
    pub fn scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Set the `state` parameter (RFC 6749 §4.1.1). This is the
    /// caller's anti-CSRF nonce; the app MUST verify the value
    /// echoed back on the redirect callback matches this one.
    pub fn state(mut self, state: impl Into<String>) -> Self {
        self.state = Some(state.into());
        self
    }

    /// Attach a PKCE code challenge (RFC 7636 §4.3). Adds
    /// `code_challenge` and `code_challenge_method` to the outgoing
    /// query.
    pub fn pkce(mut self, challenge: PkceChallenge) -> Self {
        self.pkce = Some(challenge);
        self
    }

    /// Set the OIDC `nonce` claim (OpenID Connect Core §3.1.2.1) to
    /// bind the eventual id_token to this redirect flow. Verified
    /// against the id_token's `nonce` claim on the app side after the
    /// exchange completes.
    pub fn nonce(mut self, nonce: impl Into<String>) -> Self {
        self.nonce = Some(nonce.into());
        self
    }

    /// Override the `response_type` (default `"code"`). Some flows
    /// use `"code id_token"` for OIDC hybrid or `"id_token token"`
    /// for the implicit flow (discouraged but occasionally required).
    pub fn response_type(mut self, ty: &str) -> Self {
        self.response_type = ty.to_string();
        self
    }

    /// Append a vendor-specific query parameter that OAuth 2.0 does
    /// not define but a particular IdP requires — Google's
    /// `access_type=offline` for refresh tokens, Azure's
    /// `prompt=select_account`, Okta's `idp=<id>`, etc.
    pub fn extra_param(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra.push((key.into(), value.into()));
        self
    }

    /// Consume the builder and produce the final authorization URL.
    /// The returned URL is safe to hand to a browser redirect.
    ///
    /// Fails with [`OidcError::InvalidUrl`] if `client_id` is empty
    /// (RFC 6749 §2.2 requires a value).
    pub fn build(self) -> Result<Url, OidcError> {
        if self.client_id.is_empty() {
            return Err(OidcError::InvalidUrl("client_id must not be empty".into()));
        }
        let mut url = self.auth_endpoint;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("response_type", &self.response_type);
            q.append_pair("client_id", &self.client_id);
            if let Some(ref uri) = self.redirect_uri {
                q.append_pair("redirect_uri", uri);
            }
            if !self.scopes.is_empty() {
                // RFC 6749 §3.3: scope values are space-separated.
                q.append_pair("scope", &self.scopes.join(" "));
            }
            if let Some(ref state) = self.state {
                q.append_pair("state", state);
            }
            if let Some(ref challenge) = self.pkce {
                q.append_pair("code_challenge", challenge.as_str());
                q.append_pair("code_challenge_method", &challenge.method().to_string());
            }
            if let Some(ref nonce) = self.nonce {
                q.append_pair("nonce", nonce);
            }
            for (k, v) in &self.extra {
                q.append_pair(k, v);
            }
        }
        Ok(url)
    }
}

/// Successful redirect callback (RFC 6749 §4.1.2). Carries the
/// authorization `code` the app trades for a token via
/// [`AuthorizationCodeProvider`](../../../wasmos_tokens/struct.AuthorizationCodeProvider.html)
/// and the echoed `state` for CSRF verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectCallback {
    /// The one-shot authorization code the IdP minted.
    pub code: String,
    /// The `state` value the app supplied on the outgoing request,
    /// echoed back verbatim. Callers MUST compare this against the
    /// value they sent to defeat CSRF (RFC 6749 §10.12).
    pub state: Option<String>,
}

/// OAuth 2.0 error response body carried in a redirect callback
/// (RFC 6749 §4.1.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectError {
    /// The error code — one of `invalid_request`, `unauthorized_client`,
    /// `access_denied`, `unsupported_response_type`, `invalid_scope`,
    /// `server_error`, `temporarily_unavailable`, plus vendor-defined
    /// codes.
    pub error: String,
    /// Human-readable description the IdP surfaced.
    pub error_description: Option<String>,
    /// The echoed `state` value, if the IdP forwarded it.
    pub state: Option<String>,
}

/// Errors from [`parse_redirect_callback`].
#[derive(Debug, Error)]
pub enum RedirectResponseError {
    /// The IdP returned an OAuth 2.0 error (RFC 6749 §4.1.2.1).
    #[error("OAuth error: {}", .0.error)]
    OAuthError(RedirectError),

    /// The URL had neither a `code` nor an `error` parameter — the
    /// callback is malformed.
    #[error("redirect callback missing both `code` and `error`")]
    MissingCode,
}

/// Parse a redirect callback URL the IdP sent back to the app.
///
/// Returns:
/// * [`Ok(RedirectCallback)`] when the URL carries `code`.
/// * [`Err(RedirectResponseError::OAuthError)`] when the URL carries
///   `error` (RFC 6749 §4.1.2.1).
/// * [`Err(RedirectResponseError::MissingCode)`] when neither field
///   is present.
///
/// The caller is responsible for verifying `state` matches the value
/// they sent on the outgoing request — this parser only extracts it.
pub fn parse_redirect_callback(url: &Url) -> Result<RedirectCallback, RedirectResponseError> {
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;
    let mut error_description: Option<String> = None;

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            "error_description" => error_description = Some(v.into_owned()),
            _ => {}
        }
    }

    if let Some(error) = error {
        return Err(RedirectResponseError::OAuthError(RedirectError {
            error,
            error_description,
            state,
        }));
    }
    match code {
        Some(code) => Ok(RedirectCallback { code, state }),
        None => Err(RedirectResponseError::MissingCode),
    }
}
