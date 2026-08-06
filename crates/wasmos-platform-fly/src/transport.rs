//! Shared HTTP transport for the Machines API.
//!
//! Every operation on [`crate::machines::FlyMachinesClient`] is one
//! HTTP round-trip against the Fly Machines API at
//! `http://_api.internal:4280`. This module owns:
//!
//! * The single [`reqwest::Client`] instance the machines client uses
//!   (via [`build_client`]) — same pattern the sibling
//!   `wasmos-platform-cloudflare` crate follows so the two live on one
//!   HTTP stack in the workspace lockfile.
//! * The [`PlatformError`] enum — one variant per named failure the
//!   Machines API or transport can surface.
//! * Small helpers shared by every operation:
//!   [`decode_json_body`] (JSON responses),
//!   [`expect_success`] (no-body 2xx responses).

use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;
use thiserror::Error;

/// Alias for the fallible result every wire operation returns.
pub type PlatformResult<T> = Result<T, PlatformError>;

/// Every failure mode the transport can surface.
///
/// Kept flat + `Display`-able so operator-facing renderers (audit,
/// tracing) can format an error without walking a nested cause chain.
/// Every named variant carries just enough context to diagnose
/// (HTTP status, JSON error message) without leaking bytes of user
/// data into logs.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// URL construction — invariant violation (bad app name that
    /// can't be percent-encoded, `api_base` without a scheme, etc.).
    /// Callers should surface this as a config error, not a retry.
    #[error("bad platform URL: {0}")]
    BadUrl(String),

    /// Missing required env var / config field — e.g. no
    /// `FLY_API_TOKEN` in the environment. Distinguished from
    /// [`Self::BadUrl`] because the fix is different: BadUrl means
    /// "your value is wrong", MissingConfig means "you didn't supply
    /// the value".
    #[error("missing platform config: {0}")]
    MissingConfig(&'static str),

    /// Network transport — connection refused, DNS failure, timeout.
    /// Retryable in principle; the caller's retry policy owns the
    /// decision.
    #[error("transport error: {0}")]
    Transport(String),

    /// Machines API responded with a non-success HTTP status. Body
    /// message is best-effort; truncated at
    /// [`HTTP_ERROR_BODY_MAX_BYTES`] so a runaway `5xx` from the
    /// upstream doesn't dump a megabyte of body into the audit log.
    #[error("machines API returned HTTP {status}: {message}")]
    Http {
        /// The HTTP status code.
        status: u16,
        /// Best-effort truncated body message.
        message: String,
    },

    /// Response body was not valid JSON in the shape this crate
    /// expects. Almost always a Fly-side schema drift — surface
    /// distinctly so operator UX can direct debugging at the API
    /// version rather than the client.
    #[error("bad response envelope from machines API: {0}")]
    BadResponse(String),
}

impl From<reqwest::Error> for PlatformError {
    fn from(err: reqwest::Error) -> Self {
        // Distinguish transport vs URL-shape errors — the reqwest
        // crate packs both into the same error type. Both surface as
        // strings because reqwest::Error's underlying source chain is
        // not structurally useful past the top-level classification.
        if err.is_builder() {
            Self::BadUrl(err.to_string())
        } else {
            Self::Transport(err.to_string())
        }
    }
}

/// Maximum bytes of response body we keep on the `Http` error path.
/// Kept small so an accidentally-huge `5xx` body doesn't blow up the
/// audit log; the full response is discarded either way.
pub(crate) const HTTP_ERROR_BODY_MAX_BYTES: usize = 512;

/// Build the shared reqwest client. One connection pool for the whole
/// crate; every per-capability client keeps a handle. Timeouts are
/// deliberately conservative — the Machines API is fast (< 200ms
/// typical for list; low-seconds for create) but a machine cold-start
/// call can wait for the microVM boot cycle.
///
/// # Errors
///
/// Returns [`PlatformError::BadUrl`] wrapping the reqwest builder
/// failure if the client cannot be constructed (broken TLS config in
/// the host environment, etc.).
pub fn build_client() -> PlatformResult<Client> {
    Client::builder()
        // 30s covers the P99 of a machine create call including
        // Firecracker boot + service-registration. Callers doing a
        // batch of long-running creates should carve out a bespoke
        // client with a larger timeout.
        .timeout(Duration::from_secs(30))
        // Connect timeout kept short — the Machines API is either
        // reachable over the machine-internal DNS (production) or on
        // `127.0.0.1:<port>` (tests). If the connect stalls past 5s
        // something is fundamentally wrong with the network path.
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(Into::into)
}

/// Attempt to parse the response body as `T` after asserting a
/// success status. Deliberately factored out because every
/// JSON-shaped wire response follows the same "check status, read
/// body, decode JSON" flow.
///
/// # Errors
///
/// * [`PlatformError::Http`] on any non-2xx status.
/// * [`PlatformError::BadResponse`] if the body is not valid JSON in
///   the requested shape.
/// * [`PlatformError::Transport`] if the body cannot be read.
pub async fn decode_json_body<T: DeserializeOwned>(
    response: reqwest::Response,
) -> PlatformResult<T> {
    let status = response.status();
    let bytes = response.bytes().await.map_err(PlatformError::from)?;
    if !status.is_success() {
        return Err(http_error(status, &bytes));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| PlatformError::BadResponse(format!("json decode failed: {e}")))
}

/// Same shape as [`decode_json_body`] but for endpoints whose success
/// response body we don't care about (Fly's stop / destroy return a
/// small `{"ok":true}` envelope; the client doesn't need to inspect
/// it). Returns `Ok(())` on any 2xx status, or a typed error otherwise.
///
/// # Errors
///
/// [`PlatformError::Http`] on any non-2xx status.
pub async fn expect_success(response: reqwest::Response) -> PlatformResult<()> {
    let status = response.status();
    if status.is_success() {
        // Drain the body so the connection can be returned to the
        // pool. On some transports (chunked encoding) skipping this
        // read strands the connection.
        let _ = response.bytes().await;
        return Ok(());
    }
    let bytes = response.bytes().await.map_err(PlatformError::from)?;
    Err(http_error(status, &bytes))
}

fn http_error(status: StatusCode, body: &[u8]) -> PlatformError {
    let len = body.len().min(HTTP_ERROR_BODY_MAX_BYTES);
    let message = String::from_utf8_lossy(&body[..len]).into_owned();
    PlatformError::Http {
        status: status.as_u16(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_error_truncates_oversize_body() {
        let big = vec![b'A'; HTTP_ERROR_BODY_MAX_BYTES * 4];
        let err = http_error(StatusCode::INTERNAL_SERVER_ERROR, &big);
        match err {
            PlatformError::Http { status, message } => {
                assert_eq!(status, 500);
                assert_eq!(message.len(), HTTP_ERROR_BODY_MAX_BYTES);
            }
            other => panic!("expected Http, got {other:?}"),
        }
    }

    #[test]
    fn missing_config_is_display_able() {
        let err = PlatformError::MissingConfig("WASMOS_FLY_API_TOKEN");
        let s = err.to_string();
        assert!(s.contains("WASMOS_FLY_API_TOKEN"), "unexpected: {s}");
    }

    #[test]
    fn build_client_smoke() {
        // We can't assert the client's TLS/timeout config from the
        // outside — reqwest hides those — but the build call itself
        // must succeed on every host the workspace CI runs on.
        assert!(build_client().is_ok());
    }
}
