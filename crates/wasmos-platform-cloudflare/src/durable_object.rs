//! Durable Objects client — wraps the sibling Worker's
//! `/platform/do/<binding>/<id>` proxy endpoint.
//!
//! ## Wire shape
//!
//! | Operation                         | Method | Path                                | Request body | Response body                              |
//! |-----------------------------------|--------|-------------------------------------|--------------|--------------------------------------------|
//! | `fetch(id, method, path, body)`   | `POST` | `/platform/do/{binding}/{id}`       | JSON envelope with method + path + body_base64 | JSON envelope with status + body_base64 |
//!
//! A DO's own `fetch(request)` handler is HTTP-shaped, so a direct
//! HTTP passthrough would seem natural. The layer of indirection —
//! wrapping the request in a JSON envelope on the wire between the
//! platform crate and the Worker — buys three things:
//!
//! * The Worker is a single `POST` route rather than a full-fidelity
//!   HTTP proxy. Keeping the wire format uniform across all three
//!   capabilities (R2/KV/DO) makes the Worker code simpler and lets
//!   the platform crate share [`crate::transport`] helpers.
//! * The path and method the DO's fetch handler sees stay under the
//!   caller's control — the outer `POST /platform/do/...` metadata
//!   never leaks into the DO's own routing.
//! * Response body bytes ferry as base64 (JSON has no native byte
//!   array), so callers do not have to think about
//!   Content-Type sniffing on the intermediate hop.

use serde::{Deserialize, Serialize};

use crate::transport::{
    build_client, decode_base64_body, decode_json_body, encode_base64_body, platform_url,
    PlatformResult,
};

const SEGMENT: &str = "do";

/// Client for one Durable Object binding on the sibling Worker.
///
/// Cheap to construct; internally shares a reqwest connection pool per
/// instance. The DO's own state lives inside the Worker; this client
/// is stateless.
#[derive(Debug, Clone)]
pub struct CloudflareDurableObject {
    worker_url: String,
    binding: String,
    client: reqwest::Client,
}

impl CloudflareDurableObject {
    /// Construct a new DO client bound to `binding` on the Worker at
    /// `worker_url`.
    ///
    /// `binding` is the identifier that appears in
    /// `wrangler.jsonc`'s `durable_objects.bindings[*].name` (typical
    /// spelling: `MY_DO`). The Worker resolves it against
    /// `env[binding]` on its own side.
    ///
    /// # Errors
    ///
    /// Returns [`PlatformError::BadUrl`] wrapping the reqwest builder
    /// failure if the shared client cannot be constructed.
    pub fn new(
        worker_url: impl Into<String>,
        binding: impl Into<String>,
    ) -> PlatformResult<Self> {
        Ok(Self {
            worker_url: worker_url.into(),
            binding: binding.into(),
            client: build_client()?,
        })
    }

    /// Invoke the DO's `fetch` handler.
    ///
    /// The Worker resolves `id` via `env[binding].idFromName(id)` and
    /// then dispatches to the resulting stub's `fetch(request)`. The
    /// request the DO sees carries `method` + `path` + `body`
    /// verbatim; `path` gets prefixed with a synthetic `http://do/`
    /// so it parses as an absolute URL (a DO fetch handler requires
    /// one, but only the pathname is meaningful — the origin is
    /// unused).
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces, plus
    /// [`PlatformError::BadResponse`] if the DO response envelope
    /// cannot be decoded.
    pub async fn fetch(
        &self,
        id: &str,
        request: DoRequest,
    ) -> PlatformResult<DoResponse> {
        let url = platform_url(&self.worker_url, SEGMENT, &self.binding, Some(id))?;
        let wire_req = WireRequest {
            method: request.method,
            path: request.path,
            body_base64: request
                .body
                .as_ref()
                .map(|b| encode_base64_body(b)),
        };
        let response = self
            .client
            .post(url)
            .json(&wire_req)
            .send()
            .await?;
        let wire_resp: WireResponse = decode_json_body(response).await?;
        let body = match wire_resp.body_base64 {
            Some(b) if !b.is_empty() => decode_base64_body(&b)?,
            _ => Vec::new(),
        };
        Ok(DoResponse {
            status: wire_resp.status,
            body,
        })
    }

    /// The binding name this client targets. Handy for operator UX.
    #[must_use]
    pub fn binding(&self) -> &str {
        &self.binding
    }
}

/// A request the DO's fetch handler will see.
///
/// Constructed by the caller — the platform crate does not opinionate
/// on the DO's URL shape or method vocabulary beyond passing them
/// through unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoRequest {
    /// HTTP method (`GET`, `POST`, …). Passed through verbatim; the
    /// DO's own handler decides which methods it supports.
    pub method: String,
    /// Absolute path the DO sees (`/state`, `/actions/tick`, …).
    /// Leading slash is expected — the Worker constructs the DO's
    /// synthetic URL as `http://do{path}`.
    pub path: String,
    /// Optional request body. `None` sends no body at all; `Some(vec)`
    /// (including `Some(vec![])`) sends a request with a body.
    pub body: Option<Vec<u8>>,
}

impl DoRequest {
    /// Build a bodyless request. Convenience for `GET`-shaped calls.
    #[must_use]
    pub fn get(path: impl Into<String>) -> Self {
        Self {
            method: "GET".to_string(),
            path: path.into(),
            body: None,
        }
    }

    /// Build a `POST` with a body.
    #[must_use]
    pub fn post(path: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            method: "POST".to_string(),
            path: path.into(),
            body: Some(body),
        }
    }
}

/// The DO's fetch response, decoded from the Worker's envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoResponse {
    /// The HTTP status the DO's handler returned.
    pub status: u16,
    /// Response body bytes. Empty when the DO returned no body.
    pub body: Vec<u8>,
}

// Wire types — private to this module. The public API takes/returns
// the typed `DoRequest` / `DoResponse` above; the JSON envelope
// wrapping is an implementation detail of the wire format.

#[derive(Debug, Serialize)]
struct WireRequest {
    method: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_base64: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireResponse {
    status: u16,
    #[serde(default)]
    body_base64: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{run_mock_worker, MockRequest, MockResponse};
    use crate::transport::PlatformError;

    #[tokio::test]
    async fn fetch_wraps_the_request_in_a_json_envelope() {
        let payload = b"hello".to_vec();
        let payload_clone = payload.clone();
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.path, "/platform/do/MY_DO/room-42");
            // The body IS the JSON envelope — decode it and assert
            // its shape rather than the raw bytes.
            let envelope: serde_json::Value =
                serde_json::from_slice(&req.body).expect("valid json envelope");
            assert_eq!(envelope["method"], "POST");
            assert_eq!(envelope["path"], "/actions/tick");
            // `body_base64` is base64 of `payload_clone`.
            let b64 = envelope["body_base64"].as_str().expect("body_base64 present");
            let decoded = crate::transport::decode_base64_body(b64).unwrap();
            assert_eq!(decoded, payload_clone);
            // Reply as the DO would.
            MockResponse::json(
                r#"{"status": 202, "body_base64": "b2s="}"#.to_string(),
            )
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareDurableObject::new(worker_url, "MY_DO").unwrap();
        let resp = client
            .fetch("room-42", DoRequest::post("/actions/tick", payload))
            .await
            .unwrap();
        assert_eq!(resp.status, 202);
        // "b2s=" decodes to "ok".
        assert_eq!(resp.body, b"ok");
    }

    #[tokio::test]
    async fn fetch_bodyless_request_omits_body_base64_field() {
        let handler = |req: MockRequest| {
            let envelope: serde_json::Value =
                serde_json::from_slice(&req.body).expect("valid json envelope");
            // The `#[serde(skip_serializing_if = "Option::is_none")]`
            // pragma keeps the field out of the wire form entirely.
            assert!(envelope.get("body_base64").is_none());
            assert_eq!(envelope["method"], "GET");
            assert_eq!(envelope["path"], "/state");
            MockResponse::json(r#"{"status": 200}"#.to_string())
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareDurableObject::new(worker_url, "MY_DO").unwrap();
        let resp = client
            .fetch("actor-1", DoRequest::get("/state"))
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        assert!(resp.body.is_empty());
    }

    #[tokio::test]
    async fn fetch_surfaces_non_2xx_worker_status_as_http_error() {
        // A 4xx from the WORKER (not from the DO's handler) — the DO
        // itself never ran. Distinct from a 4xx that rides inside the
        // envelope, which is `status: 400, body: ...` on Ok(DoResponse).
        let handler = |_req: MockRequest| MockResponse {
            status: 502,
            body: b"bad gateway".to_vec(),
            content_type: "text/plain",
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareDurableObject::new(worker_url, "MY_DO").unwrap();
        let err = client
            .fetch("actor-1", DoRequest::get("/state"))
            .await
            .unwrap_err();
        match err {
            PlatformError::Http { status, .. } => assert_eq!(status, 502),
            other => panic!("expected Http, got {other:?}"),
        }
    }
}
