//! Reqwest-backed [`JwtBearerEndpoint`] (Slice F.a follow-on).
//!
//! Cargo feature: `reqwest`. Real HTTP-backed token endpoint that
//! POSTs a JWT-bearer assertion to a live OAuth 2.0 token endpoint
//! and parses the response into a Slice D [`AccessToken`]. Kept
//! behind a feature so wasm-guest consumers stay free of reqwest's
//! native rustls/hyper/tokio graph.
//!
//! Design §32 Slice F acceptance ("authenticate to TegmentumIAM or
//! another test service without embedding a static secret") is
//! satisfied by pairing this endpoint with a [`WorkloadIdentity`]
//! whose signing credential lives inside a [`CredentialHandle`] —
//! only the assertion travels over the wire; the private key never
//! leaves the credential provider.
//!
//! ## Wire format
//!
//! POST body is `application/x-www-form-urlencoded` with:
//!
//! ```text
//! grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer
//! &assertion=<compact JWT>
//! &audience=<optional>
//! &scope=<space-joined>
//! ```
//!
//! Response is JSON `{access_token, token_type?, expires_in?,
//! scope?}` per RFC 6749 §5.1. Missing `expires_in` maps to
//! [`AccessToken::expires_at`] = `None`.
//!
//! [`WorkloadIdentity`]: super::WorkloadIdentity
//! [`CredentialHandle`]: wasmos_credentials::CredentialHandle

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::Deserialize;
use url::Url;
use wasmos_tokens::{AccessToken, SecretString, TokenError};

use crate::JwtBearerEndpoint;

/// Default per-request timeout used by
/// [`ReqwestJwtBearerEndpoint::new`].
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// [`JwtBearerEndpoint`] backed by a `reqwest::Client`.
///
/// POSTs `application/x-www-form-urlencoded` grants to a fixed token
/// endpoint URL. Timeout is applied at the underlying
/// `reqwest::Client` level and covers connect + TLS + response.
#[derive(Debug, Clone)]
pub struct ReqwestJwtBearerEndpoint {
    client: reqwest::Client,
    token_endpoint: Url,
}

impl ReqwestJwtBearerEndpoint {
    /// New endpoint with [`DEFAULT_TIMEOUT`] (10 s).
    pub fn new(token_endpoint: Url) -> Self {
        Self::with_timeout(token_endpoint, DEFAULT_TIMEOUT)
    }

    /// New endpoint with a custom timeout.
    pub fn with_timeout(token_endpoint: Url, timeout: Duration) -> Self {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .expect("reqwest client builder");
        Self {
            client,
            token_endpoint,
        }
    }

    /// Wrap a pre-built `reqwest::Client` — embedders bring their own
    /// connection pool, mTLS config, proxy config, or middleware.
    pub fn with_client(client: reqwest::Client, token_endpoint: Url) -> Self {
        Self {
            client,
            token_endpoint,
        }
    }
}

/// Wire shape of the token endpoint's RFC 6749 §5.1 success response.
#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    #[allow(dead_code)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
}

#[async_trait]
impl JwtBearerEndpoint for ReqwestJwtBearerEndpoint {
    async fn exchange(
        &self,
        assertion_jwt: &str,
        audience: Option<&str>,
        scopes: &[String],
    ) -> Result<AccessToken, TokenError> {
        // RFC 7523 §2.1 form-encoded grant.
        let mut form: Vec<(&str, String)> = vec![
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:jwt-bearer".into(),
            ),
            ("assertion", assertion_jwt.to_owned()),
        ];
        if let Some(aud) = audience {
            form.push(("audience", aud.to_owned()));
        }
        if !scopes.is_empty() {
            form.push(("scope", scopes.join(" ")));
        }

        let resp = self
            .client
            .post(self.token_endpoint.as_str())
            .form(&form)
            .send()
            .await
            .map_err(|e| TokenError::EndpointFailure(format!("transport: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| TokenError::Internal(format!("body read: {e}")))?;

        if !status.is_success() {
            return Err(TokenError::EndpointFailure(format!(
                "status={} body={body}",
                status.as_u16()
            )));
        }

        let parsed: TokenResponse = serde_json::from_str(&body)
            .map_err(|e| TokenError::InvalidGrant(format!("token response: {e}")))?;

        let expires_at = parsed.expires_in.map(|s| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            now.saturating_add(s)
        });

        let scopes = parsed
            .scope
            .map(|s| s.split_whitespace().map(String::from).collect::<Vec<_>>())
            .unwrap_or_default();

        Ok(AccessToken {
            value: SecretString::new(parsed.access_token),
            expires_at,
            scopes,
            audience: audience.map(String::from),
            subject: None,
            issuer: None,
            refresh_token: parsed.refresh_token.map(SecretString::new),
        })
    }
}
