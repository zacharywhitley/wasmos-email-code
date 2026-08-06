//! HTTP transport shared by the three per-capability clients.
//!
//! Every operation in this crate is one HTTP round-trip to the sibling
//! Cloudflare Worker's `/platform/*` proxy. This module owns:
//!
//! * The single [`reqwest::Client`] instance the three clients share
//!   (via [`build_client`]) so we don't leak a fresh connection pool
//!   per operation.
//! * URL construction — [`platform_url`] handles the
//!   `/platform/<segment>/<binding>/<key>` shape with proper URL
//!   encoding of the key segment. Cloudflare allows fairly permissive
//!   key strings, including `/` and characters that must be
//!   percent-encoded in a URL path.
//! * The [`PlatformError`] enum — one variant per named failure the
//!   Worker or transport can surface (network, `4xx`/`5xx`, JSON parse,
//!   base64 decode of a get-body). Every downstream error path in
//!   `r2.rs` / `kv.rs` / `durable_object.rs` collapses to this enum so
//!   the resolver / audit / operator UX see one canonical shape.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;
use thiserror::Error;
use url::Url;

/// Alias for the fallible result every wire operation returns.
pub type PlatformResult<T> = Result<T, PlatformError>;

/// Every failure mode the transport can surface.
///
/// Kept flat + `Display`-able so operator-facing renderers (audit,
/// tracing) can format an error without walking a nested cause chain.
/// Every named variant carries just enough context to diagnose
/// (HTTP status, JSON error message) without leaking bytes of user data
/// (payload bodies, key bytes) into logs.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// URL construction — invariant violation (bad binding / key that
    /// can't be percent-encoded, worker_url without a scheme, etc.).
    /// Callers should surface this as a config error, not a retry.
    #[error("bad platform URL: {0}")]
    BadUrl(String),

    /// Network transport — connection refused, DNS failure, timeout.
    /// Retryable in principle; the caller's retry policy owns the
    /// decision.
    #[error("transport error: {0}")]
    Transport(String),

    /// Worker responded with a non-success HTTP status. Body message
    /// is best-effort — the Worker returns a small JSON envelope for
    /// its own error paths, but a proxy in between (Cloudflare's edge)
    /// may substitute a plain-text 5xx body.
    #[error("worker returned HTTP {status}: {message}")]
    Http {
        /// The HTTP status code.
        status: u16,
        /// Best-effort truncated body message. Truncated to a small
        /// bound so a runaway `413` from the Worker doesn't dump a
        /// megabyte of body into the audit log.
        message: String,
    },

    /// Response body was not valid JSON in the shape this crate
    /// expects. Almost always a Worker-side bug (a route returned a
    /// legacy shape after a schema change) — surface distinctly so
    /// operator UX can direct debugging at the Worker rather than the
    /// client.
    #[error("bad response envelope from worker: {0}")]
    BadResponse(String),
}

impl From<reqwest::Error> for PlatformError {
    fn from(err: reqwest::Error) -> Self {
        // Distinguish transport vs URL-shape errors — the reqwest crate
        // packs both into the same error type. Both surface as strings
        // because reqwest::Error's underlying source chain is not
        // structurally useful past the top-level classification.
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
/// deliberately conservative — CF's edge is fast (< 100ms typical) but
/// R2 puts of large objects and DO cold starts can push into the
/// low-seconds range.
///
/// # Errors
///
/// Returns [`PlatformError::BadUrl`] wrapping the reqwest builder
/// failure if the client cannot be constructed (broken TLS config in
/// the host environment, etc.).
pub fn build_client() -> PlatformResult<Client> {
    Client::builder()
        // 30s covers the P99 of DO cold starts and R2 puts up to ~50 MiB
        // over the cross-container path. Callers with longer-running
        // uploads should carve out a bespoke client.
        .timeout(Duration::from_secs(30))
        // Connect timeout kept short — the Worker is either reachable
        // over the container-local loopback (production) or on
        // `localhost:8787` (wrangler dev). If the connect stalls past
        // 5s something is fundamentally wrong with the entrypoint.
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(Into::into)
}

/// Build a `/platform/<segment>/<binding>/<key>` URL against
/// `worker_url`.
///
/// `key` is percent-encoded — CF allows slashes and other reserved
/// characters in keys, so the caller must never assume the key is a
/// bare identifier.
///
/// # Errors
///
/// Returns [`PlatformError::BadUrl`] if `worker_url` cannot be parsed
/// as a base URL. Bindings and keys are never rejected — every string
/// value is percent-encoded rather than validated against a grammar.
pub fn platform_url(
    worker_url: &str,
    segment: &str,
    binding: &str,
    key: Option<&str>,
) -> PlatformResult<Url> {
    // `Url::join` cannot append a path onto an authority-only URL that
    // lacks a trailing slash, and cannot leave the existing path
    // dangling either. Construct against a normalized base.
    let base = worker_url.trim_end_matches('/');
    let mut url = Url::parse(base).map_err(|e| PlatformError::BadUrl(format!("{e}: {base}")))?;
    // path_segments_mut is a fluent builder — extend one segment at a
    // time so each one is percent-encoded independently.
    {
        let mut segs = url
            .path_segments_mut()
            .map_err(|()| PlatformError::BadUrl(format!("worker_url is not path-capable: {base}")))?;
        // Clear any residual empty trailing segment from trim_end_matches
        // so the first push doesn't produce `//platform`.
        segs.pop_if_empty();
        segs.push("platform");
        segs.push(segment);
        segs.push(binding);
        if let Some(k) = key {
            segs.push(k);
        }
    }
    Ok(url)
}

/// Attempt to parse the response body as `T` after asserting a
/// success status. Deliberately factored out because every JSON-shaped
/// wire response follows the same "check status, read body, decode
/// JSON" flow.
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

/// Same shape as [`decode_json_body`] but for endpoints that return no
/// body on success (put/delete). Returns `Ok(())` on any 2xx status,
/// or a typed error otherwise.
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

/// Decode a base64-encoded byte payload out of a get-response
/// envelope. Split from the JSON path because the base64 hop can fail
/// even when the JSON parses.
///
/// # Errors
///
/// [`PlatformError::BadResponse`] on any base64 decode failure.
pub fn decode_base64_body(payload: &str) -> PlatformResult<Vec<u8>> {
    BASE64
        .decode(payload)
        .map_err(|e| PlatformError::BadResponse(format!("base64 decode failed: {e}")))
}

/// Encode a byte payload as base64 for the put-request body.
#[must_use]
pub fn encode_base64_body(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_url_encodes_key_segment_with_slashes() {
        let url = platform_url(
            "http://worker.local",
            "r2",
            "MY_BUCKET",
            Some("a/b/c d.txt"),
        )
        .unwrap();
        // `path_segments_mut().push(...)` percent-encodes each segment
        // individually — the `/` between `a`, `b`, `c d.txt` in the
        // *input* key becomes `%2F` on the wire, and the space becomes
        // `%20`. This is the point of running the key through the
        // segment builder rather than string-formatting it in.
        let s = url.as_str();
        assert!(
            s.starts_with("http://worker.local/platform/r2/MY_BUCKET/"),
            "unexpected url: {s}",
        );
        assert!(
            s.contains("a%2Fb%2Fc%20d.txt"),
            "key not percent-encoded per segment: {s}",
        );
    }

    #[test]
    fn platform_url_omits_key_when_not_supplied() {
        let url = platform_url(
            "http://worker.local",
            "kv",
            "NAMESPACE",
            None,
        )
        .unwrap();
        assert_eq!(url.as_str(), "http://worker.local/platform/kv/NAMESPACE");
    }

    #[test]
    fn platform_url_normalizes_trailing_slash() {
        // A trailing slash on the base URL must not produce a double
        // slash in the path. Real deployments hit this with URLs like
        // `https://wasmos-daemon.<account>.workers.dev/` (that trailing
        // `/` is what you get by copy-pasting from the CF dashboard).
        let url = platform_url(
            "http://worker.local/",
            "kv",
            "NAMESPACE",
            Some("k"),
        )
        .unwrap();
        assert_eq!(url.as_str(), "http://worker.local/platform/kv/NAMESPACE/k");
    }

    #[test]
    fn platform_url_rejects_scheme_less_input() {
        let err = platform_url("worker.local", "r2", "b", Some("k")).unwrap_err();
        assert!(matches!(err, PlatformError::BadUrl(_)));
    }

    #[test]
    fn base64_round_trip_preserves_bytes() {
        let bytes = b"\x00\x01\xffhello";
        let encoded = encode_base64_body(bytes);
        let decoded = decode_base64_body(&encoded).unwrap();
        assert_eq!(decoded, bytes);
    }

    #[test]
    fn base64_decode_reports_bad_response_on_garbage() {
        let err = decode_base64_body("!!not base64!!").unwrap_err();
        assert!(matches!(err, PlatformError::BadResponse(_)));
    }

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
}
