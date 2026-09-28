//! Reqwest-backed [`HttpClient`] implementation (Slice D.a follow-on).
//!
//! Cargo feature: `reqwest`. Provides a real HTTP transport so
//! `wasmos-oidc` can talk to a live OIDC provider — [`discover`] and
//! [`fetch_jwks`] use the trait, and this adapter wires the trait
//! onto the reqwest client. Kept behind a feature so wasm-guest
//! consumers can skip reqwest's native rustls/hyper/tokio graph and
//! plug their own `HttpClient` (e.g. a browser `fetch` shim).
//!
//! Design §16 identifies OIDC client transport as wasmos territory;
//! this crate satisfies that identifier without forcing native
//! transport on every consumer.
//!
//! ## Body limit
//!
//! GET responses are capped at [`MAX_BODY_BYTES`] (1 MiB). An OIDC
//! discovery document plus its JWKS payload never approaches this in
//! practice — larger bodies indicate something is wrong (misdirected
//! request, hostile server, HTML error page). Overflow surfaces as
//! [`OidcError::ParseError`].
//!
//! [`discover`]: super::discover
//! [`fetch_jwks`]: super::fetch_jwks

use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use crate::{HttpClient, HttpResponse, OidcError};

/// Default per-request timeout used by [`ReqwestHttpClient::new`].
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Response body cap in bytes (1 MiB). See module docs.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// [`HttpClient`] backed by a `reqwest::Client`.
///
/// GET-only. Timeout is applied at the underlying `reqwest::Client`
/// level, so it covers connect + TLS + response. Body is capped at
/// [`MAX_BODY_BYTES`].
#[derive(Debug, Clone)]
pub struct ReqwestHttpClient {
    client: reqwest::Client,
}

impl ReqwestHttpClient {
    /// New client with [`DEFAULT_TIMEOUT`] (10 s).
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_TIMEOUT)
    }

    /// New client with a custom timeout.
    ///
    /// A `reqwest::Client::builder()` failure is fatal — the only way
    /// this fails in practice is a broken TLS config, and callers who
    /// need finer control build the client themselves via
    /// [`ReqwestHttpClient::with_client`].
    pub fn with_timeout(timeout: Duration) -> Self {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .expect("reqwest client builder");
        Self { client }
    }

    /// Wrap a pre-built `reqwest::Client` — embedders bring their own
    /// connection pool, mTLS config, proxy config, or middleware.
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

impl Default for ReqwestHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn get(&self, url: &str) -> Result<HttpResponse, OidcError> {
        // Transport error → OidcError::Http { status: 0 } per the
        // HttpClient trait contract (see `HttpClient::get` rustdoc in
        // lib.rs — transports MUST propagate as status 0).
        let resp = self.client.get(url).send().await.map_err(|e| {
            OidcError::Http {
                status: 0,
                body: e.to_string(),
            }
        })?;
        let status = resp.status().as_u16();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| OidcError::Internal(format!("body read: {e}")))?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(OidcError::ParseError(format!(
                "response body {} bytes exceeds cap {MAX_BODY_BYTES}",
                bytes.len()
            )));
        }
        Ok(HttpResponse {
            status,
            body: Bytes::from(bytes.to_vec()),
        })
    }
}
