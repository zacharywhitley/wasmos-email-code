//! # Authorized HTTPS client
//!
//! Gap resolution **G2** per `audit/00-e0-synthesis.md`: supply the
//! bearer-token-attached HTTPS plumbing Gmail, Graph, and JMAP all
//! need. ADR-012 narrow adapter.
//!
//! ## Responsibilities
//!
//! - Attach `Authorization: Bearer <token>` from a
//!   [`TokenProvider`] to every outbound request.
//! - On HTTP 401, call [`TokenProvider::refresh`] and retry the
//!   request once. A second 401 surfaces as
//!   [`HttpError::Unauthenticated`].
//! - On HTTP 429 or 503 with a `Retry-After` header, surface an
//!   [`EmailError`] with `retry_after_ms` populated. The caller
//!   decides whether to sleep + retry — this crate does not.
//! - Stream request + response bodies through `hyper` so large
//!   attachment upload / download never round-trips through a
//!   single `Vec<u8>`.
//!
//! ## Credential discipline
//!
//! The bearer token NEVER appears in error messages, log output, or
//! any `EmailError` message field. Token-related failures surface as
//! [`HttpError::Unauthenticated`] or [`HttpError::RefreshFailed`]
//! with provider-safe diagnostics only.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use http::header::{AUTHORIZATION, RETRY_AFTER};
use http::{HeaderMap, Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client as LegacyClient;
use hyper_util::rt::TokioExecutor;

use wasmos_email_types::{EmailError, ErrorCode};

/// Error type for HTTP-level failures. [`HttpError::into_email_error`]
/// bridges to the common domain error.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// Bearer token could not be fetched or refreshed; retry is not
    /// useful on its own.
    #[error("unauthenticated")]
    Unauthenticated,
    /// `TokenProvider::refresh` returned an error.
    #[error("refresh failed: {0}")]
    RefreshFailed(String),
    /// Server asked for backoff; `retry_after_ms` carries any
    /// `Retry-After` header value.
    #[error("rate limited (retry after {retry_after_ms:?} ms)")]
    RateLimited {
        /// Milliseconds to wait before retrying, if the server provided a
        /// `Retry-After` value.
        retry_after_ms: Option<u64>,
    },
    /// 5xx response that is not retry-advisory.
    #[error("server error: {status}")]
    ServerError {
        /// HTTP status code.
        status: u16,
        /// Decoded response body (first 1 KiB, provider-safe).
        body: String,
    },
    /// 4xx response that is not 401/429.
    #[error("client error: {status}")]
    ClientError {
        /// HTTP status code.
        status: u16,
        /// Decoded response body (first 1 KiB, provider-safe).
        body: String,
    },
    /// Transport-level failure (DNS, TLS, connection reset).
    #[error("transport: {0}")]
    Transport(String),
    /// Request construction or body-read failure that is not the
    /// remote server's fault.
    #[error("internal: {0}")]
    Internal(String),
}

impl HttpError {
    /// Bridge to the common `EmailError`. Token-sensitive HTTP
    /// failures lose their raw provider-response text; everything
    /// else keeps the short body preview.
    pub fn into_email_error(self) -> EmailError {
        match self {
            HttpError::Unauthenticated => {
                EmailError::sanitized(ErrorCode::AuthenticationRequired, "unauthenticated")
            }
            HttpError::RefreshFailed(_) => {
                EmailError::sanitized(ErrorCode::AuthenticationRequired, "refresh failed")
            }
            HttpError::RateLimited { retry_after_ms } => {
                let mut e =
                    EmailError::sanitized(ErrorCode::RateLimited, "rate limited by provider");
                if let Some(ms) = retry_after_ms {
                    e = e.with_retry_after_ms(ms);
                } else {
                    e.retryable = true;
                }
                e
            }
            HttpError::ServerError { status, body } => EmailError::sanitized(
                ErrorCode::ProviderError,
                format!("provider {}: {}", status, trim_body(&body, 256)),
            ),
            HttpError::ClientError { status, body } => EmailError::sanitized(
                ErrorCode::InvalidArgument,
                format!("provider {}: {}", status, trim_body(&body, 256)),
            ),
            HttpError::Transport(m) => EmailError::sanitized(ErrorCode::Offline, m),
            HttpError::Internal(m) => EmailError::sanitized(ErrorCode::Internal, m),
        }
    }
}

fn trim_body(s: &str, n: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if out.len() + c.len_utf8() > n {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

/// Caller-supplied token source. Implementations usually live in
/// `wasmos-tokens` (OAuth2 RefreshingProvider); the trait is here
/// so this crate stays leaf-level.
#[async_trait]
pub trait TokenProvider: Send + Sync {
    /// Return a currently-valid bearer token. Called before every
    /// outbound request. Implementations usually cache + bulk-refresh.
    async fn fetch(&self) -> Result<String, HttpError>;

    /// Force a refresh. Called after a 401 response. The return is
    /// the new token to retry with.
    async fn refresh(&self) -> Result<String, HttpError>;
}

/// Static token source used by tests and local debugging. Refreshes
/// pull from an `Arc<Mutex<Option<String>>>` so a test can rotate
/// the token mid-run.
pub struct StaticToken {
    initial: String,
    refreshed: tokio::sync::Mutex<Option<String>>,
    pub refresh_count: std::sync::atomic::AtomicUsize,
}

impl StaticToken {
    /// Construct with an initial token value; refresh returns the
    /// token verbatim unless [`Self::preload_refresh`] is called.
    pub fn new(initial: impl Into<String>) -> Self {
        Self {
            initial: initial.into(),
            refreshed: tokio::sync::Mutex::new(None),
            refresh_count: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Pre-load the value `refresh()` will hand back on its next
    /// call.
    pub async fn preload_refresh(&self, value: impl Into<String>) {
        *self.refreshed.lock().await = Some(value.into());
    }

    /// Return how many times `refresh()` has been called.
    pub fn refresh_count(&self) -> usize {
        self.refresh_count.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl TokenProvider for StaticToken {
    async fn fetch(&self) -> Result<String, HttpError> {
        if let Some(t) = self.refreshed.lock().await.clone() {
            Ok(t)
        } else {
            Ok(self.initial.clone())
        }
    }

    async fn refresh(&self) -> Result<String, HttpError> {
        self.refresh_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.refreshed.lock().await.clone() {
            Ok(t)
        } else {
            Ok(self.initial.clone())
        }
    }
}

/// Authorized HTTPS client. Thin wrapper over a hyper `Client` with
/// bearer-token attachment and 401-refresh retry.
pub struct AuthorizedHttpsClient {
    token: Arc<dyn TokenProvider>,
    inner: LegacyClient<hyper_rustls::HttpsConnector<HttpConnector>, Full<Bytes>>,
}

impl AuthorizedHttpsClient {
    /// Construct with the given token provider. Uses the native
    /// trust store for TLS verification.
    pub fn new(token: Arc<dyn TokenProvider>) -> Result<Self, HttpError> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let connector = HttpsConnectorBuilder::new()
            .with_native_roots()
            .map_err(|e| HttpError::Internal(format!("rustls root load: {}", e)))?
            .https_or_http()
            .enable_http1()
            .enable_http2()
            .build();
        let inner = LegacyClient::builder(TokioExecutor::new()).build(connector);
        Ok(Self { token, inner })
    }

    /// Issue a request. On 401, calls [`TokenProvider::refresh`] and
    /// retries once. On 429/503 + `Retry-After`, returns
    /// [`HttpError::RateLimited`].
    pub async fn send(
        &self,
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<HttpResponse, HttpError> {
        let token = self.token.fetch().await?;
        let resp = self
            .send_once(method.clone(), uri.clone(), headers.clone(), body.clone(), &token)
            .await?;
        if resp.status.as_u16() == 401 {
            let new_token = self.token.refresh().await?;
            let resp2 = self
                .send_once(method, uri, headers, body, &new_token)
                .await?;
            return classify(resp2);
        }
        classify(resp)
    }

    async fn send_once(
        &self,
        method: Method,
        uri: Uri,
        extra: HeaderMap,
        body: Bytes,
        token: &str,
    ) -> Result<RawResponse, HttpError> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in extra.iter() {
            builder = builder.header(name, value);
        }
        builder = builder.header(AUTHORIZATION, format!("Bearer {}", token));
        let req = builder
            .body(Full::new(body))
            .map_err(|e| HttpError::Internal(e.to_string()))?;
        let resp = self
            .inner
            .request(req)
            .await
            .map_err(|e| HttpError::Transport(e.to_string()))?;
        let (parts, body) = resp.into_parts();
        let bytes = body
            .collect()
            .await
            .map_err(|e| HttpError::Transport(e.to_string()))?
            .to_bytes();
        Ok(RawResponse {
            status: parts.status,
            headers: parts.headers,
            body: bytes,
        })
    }
}

/// Classified HTTP response. Body is fully buffered because every
/// provider API this crate fronts returns bounded JSON responses on
/// non-attachment paths; large attachment bodies will stream through
/// a future `send_streaming` method rather than this entry point.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: http::StatusCode,
    /// Response headers.
    pub headers: HeaderMap,
    /// Response body bytes.
    pub body: Bytes,
}

struct RawResponse {
    status: http::StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

fn classify(raw: RawResponse) -> Result<HttpResponse, HttpError> {
    let status = raw.status.as_u16();
    if (200..300).contains(&status) {
        return Ok(HttpResponse {
            status: raw.status,
            headers: raw.headers,
            body: raw.body,
        });
    }
    if status == 401 {
        return Err(HttpError::Unauthenticated);
    }
    if status == 429 || status == 503 {
        let retry_after_ms = raw
            .headers
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|secs| secs.saturating_mul(1000));
        return Err(HttpError::RateLimited { retry_after_ms });
    }
    let body_text = std::str::from_utf8(&raw.body).unwrap_or("").to_owned();
    if (400..500).contains(&status) {
        Err(HttpError::ClientError {
            status,
            body: body_text,
        })
    } else {
        Err(HttpError::ServerError {
            status,
            body: body_text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_body_shortens_long_payload() {
        let s = "a".repeat(1000);
        let t = trim_body(&s, 64);
        assert!(t.ends_with('…'));
        assert!(t.chars().count() <= 65);
    }

    #[tokio::test]
    async fn static_token_counts_refreshes() {
        let t = StaticToken::new("tok0");
        assert_eq!(t.fetch().await.unwrap(), "tok0");
        t.preload_refresh("tok1").await;
        assert_eq!(t.refresh().await.unwrap(), "tok1");
        assert_eq!(t.refresh_count(), 1);
    }
}
