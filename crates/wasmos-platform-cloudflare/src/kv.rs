//! Workers KV client — wraps the sibling Worker's
//! `/platform/kv/<binding>/<key>` proxy endpoints.
//!
//! ## Wire shape
//!
//! | Operation                | Method | Path                                                    | Request body       | Response body                                                          |
//! |--------------------------|--------|---------------------------------------------------------|--------------------|------------------------------------------------------------------------|
//! | `put(key, value, ttl?)`  | `PUT`  | `/platform/kv/{binding}/{key}[?ttl=<s>]`                | raw bytes          | empty on success                                                       |
//! | `get(key)`               | `GET`  | `/platform/kv/{binding}/{key}`                          | none               | `{"present": true, "value_base64": "<b64>"}` or `{"present": false}`   |
//! | `delete(key)`            | `DEL`  | `/platform/kv/{binding}/{key}`                          | none               | empty on success                                                       |
//! | `list(prefix?, limit?)`  | `GET`  | `/platform/kv/{binding}?prefix=<...>&limit=<n>`         | none               | `{"keys": ["a", "b", ...], "list_complete": bool, "cursor": "..." }`   |
//!
//! ## Design choices
//!
//! * `put` accepts an optional `ttl` in seconds. KV enforces a minimum
//!   TTL of 60 seconds — this client does NOT validate the value
//!   locally; the Worker (or KV itself) returns a `4xx` if the caller
//!   passes an out-of-range value, and the client surfaces that as a
//!   [`PlatformError::Http`]. Local validation would duplicate a check
//!   Cloudflare owns and might drift.
//! * `list` — KV's paging is cursor-based (unlike R2's `truncated`
//!   flag). The Worker returns `list_complete: true` when there is
//!   nothing further, plus a `cursor` string when there is. This
//!   client surfaces both so callers can implement whichever paging
//!   discipline they want.

use serde::Deserialize;

use crate::r2::GetResponse;
use crate::transport::{
    build_client, decode_base64_body, decode_json_body, expect_success, platform_url,
    PlatformError, PlatformResult,
};

const SEGMENT: &str = "kv";

/// Client for one Workers KV namespace binding on the sibling Worker.
///
/// Cheap to construct; internally shares a reqwest connection pool per
/// instance. Same constructor / method shape as [`crate::CloudflareR2`]
/// so callers switching between them can reuse mental model.
#[derive(Debug, Clone)]
pub struct CloudflareKv {
    worker_url: String,
    binding: String,
    client: reqwest::Client,
}

impl CloudflareKv {
    /// Construct a new KV client bound to `binding` on the Worker at
    /// `worker_url`.
    ///
    /// `binding` is the identifier that appears in
    /// `wrangler.jsonc`'s `kv_namespaces[*].binding` (typical spelling:
    /// `MY_KV`).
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

    /// Put a value into KV, optionally with a TTL in seconds. Passing
    /// `None` for `ttl` stores the value indefinitely (KV's default).
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces (URL,
    /// transport, non-2xx status). A caller passing a TTL below KV's
    /// enforced minimum (60s) will observe [`PlatformError::Http`]
    /// with the message KV returned.
    pub async fn put(
        &self,
        key: &str,
        value: Vec<u8>,
        ttl_seconds: Option<u64>,
    ) -> PlatformResult<()> {
        let mut url = platform_url(&self.worker_url, SEGMENT, &self.binding, Some(key))?;
        if let Some(ttl) = ttl_seconds {
            url.query_pairs_mut().append_pair("ttl", &ttl.to_string());
        }
        let response = self
            .client
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(value)
            .send()
            .await?;
        expect_success(response).await
    }

    /// Get a value out of KV. Returns `Ok(None)` when the key is
    /// absent.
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

    /// Delete a KV entry. Deleting a missing key is a no-op — KV's own
    /// delete is idempotent, and the Worker forwards that behaviour.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn delete(&self, key: &str) -> PlatformResult<()> {
        let url = platform_url(&self.worker_url, SEGMENT, &self.binding, Some(key))?;
        let response = self.client.delete(url).send().await?;
        expect_success(response).await
    }

    /// List keys, optionally filtered by prefix and capped at `limit`.
    ///
    /// Returns one page of results. See [`ListResponse`] for the
    /// paging contract — the caller decides whether to page.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn list(
        &self,
        prefix: Option<&str>,
        limit: Option<u32>,
    ) -> PlatformResult<ListResponse> {
        let mut url = platform_url(&self.worker_url, SEGMENT, &self.binding, None)?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(p) = prefix {
                q.append_pair("prefix", p);
            }
            if let Some(n) = limit {
                q.append_pair("limit", &n.to_string());
            }
        }
        let response = self.client.get(url).send().await?;
        decode_json_body(response).await
    }

    /// The binding name this client targets. Handy for operator UX.
    #[must_use]
    pub fn binding(&self) -> &str {
        &self.binding
    }
}

/// The `GET /platform/kv/{binding}?prefix=...&limit=...` response
/// envelope.
///
/// Shape mirrors CF's own KV list response: keys + a "complete or
/// not" flag + a cursor for the next page. `cursor` is `None` on the
/// final page (a completed list has no next cursor).
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct ListResponse {
    /// Keys in this page, in KV's own order (lexicographic).
    pub keys: Vec<String>,
    /// `true` when there is no further page after this one.
    #[serde(default)]
    pub list_complete: bool,
    /// Opaque continuation cursor for the next page. Absent when
    /// [`ListResponse::list_complete`] is `true`.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::encode_base64_body;
    use crate::testutil::{run_mock_worker, MockRequest, MockResponse};

    #[tokio::test]
    async fn put_forwards_key_binding_and_ttl() {
        let payload = b"session-token".to_vec();
        let payload_clone = payload.clone();
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "PUT");
            // `/` inside the key segment is percent-encoded by
            // `platform_url` (verified in `transport::tests`), so a
            // logical `session/42` key rides as `session%2F42` on the
            // wire.
            assert_eq!(req.path, "/platform/kv/MY_KV/session%2F42");
            assert_eq!(req.query.as_deref(), Some("ttl=3600"));
            assert_eq!(req.body, payload_clone);
            MockResponse::empty_2xx()
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareKv::new(worker_url, "MY_KV").unwrap();
        client.put("session/42", payload, Some(3600)).await.unwrap();
    }

    #[tokio::test]
    async fn get_decodes_present_and_absent_envelopes() {
        // First a present envelope.
        let payload = b"abc".to_vec();
        let body_present = format!(
            r#"{{"present": true, "value_base64": "{}"}}"#,
            encode_base64_body(&payload),
        );
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.path, "/platform/kv/MY_KV/key");
            MockResponse::json(body_present.clone())
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareKv::new(worker_url, "MY_KV").unwrap();
        assert_eq!(client.get("key").await.unwrap(), Some(payload));

        // Then an absent envelope on a fresh mock server.
        let handler2 = |_req: MockRequest| MockResponse::json(r#"{"present": false}"#.to_string());
        let (worker_url2, _guard2) = run_mock_worker(handler2).await;
        let client2 = CloudflareKv::new(worker_url2, "MY_KV").unwrap();
        assert!(client2.get("missing").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn list_forwards_prefix_and_limit_and_parses_cursor() {
        let handler = |req: MockRequest| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.path, "/platform/kv/MY_KV");
            let q = req.query.expect("query present");
            // Query pairs land in insertion order.
            assert_eq!(q, "prefix=session%2F&limit=10");
            MockResponse::json(
                r#"{"keys": ["session/a"], "list_complete": false, "cursor": "abc"}"#.to_string(),
            )
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareKv::new(worker_url, "MY_KV").unwrap();
        let page = client.list(Some("session/"), Some(10)).await.unwrap();
        assert_eq!(
            page,
            ListResponse {
                keys: vec!["session/a".to_string()],
                list_complete: false,
                cursor: Some("abc".to_string()),
            },
        );
    }

    #[tokio::test]
    async fn delete_hits_delete_verb() {
        let handler = |req: MockRequest| {
            assert_eq!(req.method, "DELETE");
            assert_eq!(req.path, "/platform/kv/MY_KV/expired");
            MockResponse::empty_2xx()
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareKv::new(worker_url, "MY_KV").unwrap();
        client.delete("expired").await.unwrap();
    }

    #[tokio::test]
    async fn put_without_ttl_omits_query_string() {
        let handler = |req: MockRequest| {
            assert_eq!(req.method, "PUT");
            assert_eq!(req.path, "/platform/kv/MY_KV/permakey");
            assert!(req.query.is_none(), "unexpected query: {:?}", req.query);
            MockResponse::empty_2xx()
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareKv::new(worker_url, "MY_KV").unwrap();
        client.put("permakey", b"data".to_vec(), None).await.unwrap();
    }

    #[tokio::test]
    async fn list_final_page_reports_list_complete() {
        let handler = |_req: MockRequest| {
            MockResponse::json(
                r#"{"keys": ["only"], "list_complete": true}"#.to_string(),
            )
        };
        let (worker_url, _guard) = run_mock_worker(handler).await;
        let client = CloudflareKv::new(worker_url, "MY_KV").unwrap();
        let page = client.list(None, None).await.unwrap();
        assert_eq!(
            page,
            ListResponse {
                keys: vec!["only".to_string()],
                list_complete: true,
                cursor: None,
            },
        );
    }
}
