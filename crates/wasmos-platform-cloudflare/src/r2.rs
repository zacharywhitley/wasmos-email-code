//! R2 (object-storage) client — wraps the sibling Worker's
//! `/platform/r2/<binding>/<key>` proxy endpoints.
//!
//! ## Wire shape
//!
//! | Operation           | Method | Path                                              | Request body       | Response body                                                          |
//! |---------------------|--------|---------------------------------------------------|--------------------|------------------------------------------------------------------------|
//! | `put(key, bytes)`   | `PUT`  | `/platform/r2/{binding}/{key}`                    | raw bytes          | empty on success                                                       |
//! | `get(key)`          | `GET`  | `/platform/r2/{binding}/{key}`                    | none               | `{"present": true, "value_base64": "<b64>"}` or `{"present": false}`   |
//! | `delete(key)`       | `DEL`  | `/platform/r2/{binding}/{key}`                    | none               | empty on success                                                       |
//! | `list(prefix?)`     | `GET`  | `/platform/r2/{binding}?prefix=<...>`             | none               | `{"keys": ["a", "b", ...], "truncated": bool}`                         |
//!
//! ## Design choices
//!
//! * `put` sends bytes raw (not base64-wrapped). The Worker forwards
//!   the request body to R2 unchanged, and R2's `put` accepts any
//!   `ReadableStream`. Base64-in-JSON is only used on the `get` path,
//!   because JSON has no native byte-array type and the response
//!   envelope carries other fields alongside the payload.
//! * `list` returns just keys, not the full R2 `Object` metadata
//!   (`{ etag, size, uploaded, … }`). The capability contract in
//!   [`crate::caps::OBJECT_STORE`] is deliberately narrow — every
//!   platform-agnostic thing you want to do with a bucket sits in
//!   `{put, get, delete, list}`. Metadata surfaces are a future
//!   subcapability the resolver can express separately.
//! * `list` pagination — the Worker returns `truncated: true` when
//!   there are more keys to page through. This client does NOT
//!   auto-page — that's a caller decision (paging behaviour depends on
//!   whether the caller wants "all keys" or "one page" semantics).
//!   [`ListResponse::truncated`] is surfaced so callers can implement
//!   whichever they need.

use serde::Deserialize;

use crate::transport::{
    build_client, decode_base64_body, decode_json_body, expect_success, platform_url,
    PlatformError, PlatformResult,
};

/// The URL segment the Worker reserves for R2 routes.
const SEGMENT: &str = "r2";

/// Client for one R2 bucket binding on the sibling Worker.
///
/// Cheap to construct; internally shares a reqwest connection pool per
/// instance. Callers with several bindings should construct one client
/// per binding — the connection pool is amortized across every method
/// call on the same instance.
#[derive(Debug, Clone)]
pub struct CloudflareR2 {
    worker_url: String,
    binding: String,
    client: reqwest::Client,
}

impl CloudflareR2 {
    /// Construct a new R2 client bound to `binding` on the Worker at
    /// `worker_url`.
    ///
    /// `binding` is the identifier that appears in
    /// `wrangler.jsonc`'s `r2_buckets[*].binding` (typical spelling:
    /// `MY_BUCKET`). It rides through as a path segment — the Worker
    /// resolves it against `env[binding]` on its own side.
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

    /// Put an object into the bucket.
    ///
    /// Sends the raw bytes as the request body — the Worker forwards
    /// them to `env[binding].put(key, body)` unchanged.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces (URL,
    /// transport, non-2xx status).
    pub async fn put(&self, key: &str, bytes: Vec<u8>) -> PlatformResult<()> {
        let url = platform_url(&self.worker_url, SEGMENT, &self.binding, Some(key))?;
        let response = self
            .client
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes)
            .send()
            .await?;
        expect_success(response).await
    }

    /// Get an object out of the bucket. Returns `Ok(None)` when the
    /// key is absent — a missing object is a common non-error outcome,
    /// so callers get a straight `Option` rather than a typed
    /// `NotFound` variant.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces, plus
    /// [`PlatformError::BadResponse`] if the envelope decode fails.
    pub async fn get(&self, key: &str) -> PlatformResult<Option<Vec<u8>>> {
        let url = platform_url(&self.worker_url, SEGMENT, &self.binding, Some(key))?;
        let response = self.client.get(url).send().await?;
        let envelope: GetResponse = decode_json_body(response).await?;
        if !envelope.present {
            return Ok(None);
        }
        let payload = envelope.value_base64.ok_or_else(|| {
            PlatformError::BadResponse(
                "get envelope with present=true is missing value_base64".to_string(),
            )
        })?;
        Ok(Some(decode_base64_body(&payload)?))
    }

    /// Delete an object from the bucket. Deleting a missing key is a
    /// no-op — the Worker returns `2xx` in that case, matching R2's
    /// own idempotent-delete semantics.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn delete(&self, key: &str) -> PlatformResult<()> {
        let url = platform_url(&self.worker_url, SEGMENT, &self.binding, Some(key))?;
        let response = self.client.delete(url).send().await?;
        expect_success(response).await
    }

    /// List keys in the bucket, optionally filtered by prefix.
    ///
    /// Returns one page of results. When
    /// [`ListResponse::truncated`] is `true`, more keys are available;
    /// the caller decides whether to page (the paging cursor is not
    /// yet exposed on this API — that's a future extension).
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn list(&self, prefix: Option<&str>) -> PlatformResult<ListResponse> {
        let mut url = platform_url(&self.worker_url, SEGMENT, &self.binding, None)?;
        if let Some(p) = prefix {
            url.query_pairs_mut().append_pair("prefix", p);
        }
        let response = self.client.get(url).send().await?;
        decode_json_body(response).await
    }

    /// The binding name this client targets. Handy for operator UX /
    /// audit-log rendering.
    #[must_use]
    pub fn binding(&self) -> &str {
        &self.binding
    }
}

/// The `GET /platform/r2/{binding}/{key}` response envelope.
///
/// Structured as `{ present, value_base64 }` rather than a bare byte
/// array so `Ok(None)` (key missing) is distinguishable from a real
/// empty payload (`present=true`, `value_base64=""`). Same shape the
/// KV client uses on its own get path.
#[derive(Debug, Deserialize)]
pub(crate) struct GetResponse {
    pub present: bool,
    #[serde(default)]
    pub value_base64: Option<String>,
}

/// The `GET /platform/r2/{binding}?prefix=...` response envelope.
///
/// `truncated` mirrors R2's own listing pagination — see
/// [`CloudflareR2::list`] for the paging convention.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct ListResponse {
    /// Keys in this page. Cloudflare guarantees lexicographic ordering
    /// per its R2 docs; this client passes them through unchanged.
    pub keys: Vec<String>,
    /// `true` when there are more keys past this page.
    #[serde(default)]
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::encode_base64_body;
    use crate::testutil::{run_mock_worker, MockRequest, MockResponse};

    #[tokio::test]
    async fn put_sends_bytes_to_the_expected_url() {
        let payload = b"hello world".to_vec();
        let payload_clone = payload.clone();
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "PUT");
            assert_eq!(req.path, "/platform/r2/MY_BUCKET/greeting.txt");
            assert_eq!(req.body, payload_clone);
            MockResponse::empty_2xx()
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        client.put("greeting.txt", payload).await.unwrap();
    }

    #[tokio::test]
    async fn get_decodes_present_envelope() {
        let payload = b"\x00\x01\xff".to_vec();
        let response_body = format!(
            r#"{{"present": true, "value_base64": "{}"}}"#,
            encode_base64_body(&payload),
        );
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.path, "/platform/r2/MY_BUCKET/blob");
            MockResponse::json(response_body.clone())
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        let got = client.get("blob").await.unwrap();
        assert_eq!(got, Some(payload));
    }

    #[tokio::test]
    async fn get_returns_none_when_absent() {
        let handler = |req: MockRequest| {
            assert_eq!(req.method, "GET");
            MockResponse::json(r#"{"present": false}"#.to_string())
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        assert!(client.get("missing").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn delete_hits_the_right_verb_and_url() {
        let handler = |req: MockRequest| {
            assert_eq!(req.method, "DELETE");
            assert_eq!(req.path, "/platform/r2/MY_BUCKET/oldkey");
            MockResponse::empty_2xx()
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        client.delete("oldkey").await.unwrap();
    }

    #[tokio::test]
    async fn list_passes_prefix_query_and_parses_response() {
        let handler = |req: MockRequest| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.path, "/platform/r2/MY_BUCKET");
            // The prefix rides as a query string.
            assert_eq!(req.query.as_deref(), Some("prefix=foo%2F"));
            MockResponse::json(
                r#"{"keys": ["foo/a", "foo/b"], "truncated": true}"#.to_string(),
            )
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        let out = client.list(Some("foo/")).await.unwrap();
        assert_eq!(
            out,
            ListResponse {
                keys: vec!["foo/a".to_string(), "foo/b".to_string()],
                truncated: true,
            }
        );
    }

    #[tokio::test]
    async fn get_present_without_value_base64_is_bad_response() {
        let handler = |_req: MockRequest| {
            MockResponse::json(r#"{"present": true}"#.to_string())
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        let err = client.get("blob").await.unwrap_err();
        assert!(matches!(err, PlatformError::BadResponse(_)));
    }

    #[tokio::test]
    async fn non_2xx_status_produces_http_error() {
        let handler = |_req: MockRequest| MockResponse {
            status: 500,
            body: b"boom".to_vec(),
            content_type: "text/plain",
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareR2::new(worker_url, "MY_BUCKET").unwrap();
        let err = client.get("blob").await.unwrap_err();
        match err {
            PlatformError::Http { status, message } => {
                assert_eq!(status, 500);
                assert_eq!(message, "boom");
            }
            other => panic!("expected Http, got {other:?}"),
        }
    }
}
