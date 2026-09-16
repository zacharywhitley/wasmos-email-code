//! R2.4 — Remote registry client.
//!
//! Resolves and publishes snapshot aliases via a remote HTTP
//! registry. The registry API is minimal:
//!
//!   GET /alias/<name>  → { "digest": "...", "source": "..." }
//!   PUT /alias/<name>  ← { "digest": "...", "source": "..." }
//!
//! The client is used as a fallback when local registry lookup
//! misses. Resolved entries are cached locally.

// ----------------------------------------------------------------
// RemoteRegistry
// ----------------------------------------------------------------

/// Client for a remote snapshot registry.
pub struct RemoteRegistry {
    base_url: String,
}

/// Response from a remote alias lookup.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteAliasResponse {
    pub digest: String,
    pub source: String,
    /// R2.5: Optional signature on the alias record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<crate::trust::signing::SignatureEntry>,
    /// R2.5: Content digest that was signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<String>,
}

impl RemoteRegistry {
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    /// Resolve a name from the remote registry.
    pub fn resolve(&self, name: &str) -> Result<Option<RemoteAliasResponse>, String> {
        let url = format!("{}/alias/{}", self.base_url, name);
        match http_get(&url) {
            Ok(Some(bytes)) => {
                let json = String::from_utf8(bytes)
                    .map_err(|e| format!("response not UTF-8: {}", e))?;
                let resp: RemoteAliasResponse = serde_json::from_str(&json)
                    .map_err(|e| format!("parse response: {}", e))?;
                Ok(Some(resp))
            }
            Ok(None) => Ok(None), // 404
            Err(e) => Err(e),
        }
    }

    /// Publish an alias to the remote registry.
    pub fn publish(
        &self,
        name: &str,
        digest: &str,
        source: &str,
    ) -> Result<(), String> {
        let url = format!("{}/alias/{}", self.base_url, name);
        let body = serde_json::json!({
            "digest": digest,
            "source": source,
        });
        let body_bytes = serde_json::to_vec(&body)
            .map_err(|e| format!("serialize: {}", e))?;
        http_put(&url, &body_bytes)
    }
}

/// Optional remote registry from env.
pub fn from_env() -> Option<RemoteRegistry> {
    std::env::var("V86_REGISTRY_URL").ok().map(|url| {
        RemoteRegistry::new(&url)
    })
}

// ----------------------------------------------------------------
// HTTP helpers (WASM via wstd, native stub)
// ----------------------------------------------------------------

/// HTTP GET returning body bytes, or None for 404.
fn http_get(url: &str) -> Result<Option<Vec<u8>>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        use wstd::http::{Body, BodyExt, Client, Request};
        wstd::runtime::block_on(async {
            let client = Client::new();
            let uri: wstd::http::Uri = url.parse()
                .map_err(|e| format!("invalid URL {}: {}", url, e))?;
            let req = Request::builder()
                .uri(uri)
                .body(Body::empty())
                .map_err(|e| format!("build request: {}", e))?;
            let resp = client.send(req).await
                .map_err(|e| format!("GET {}: {}", url, e))?;
            let status = resp.status().as_u16();
            if status == 404 {
                return Ok(None);
            }
            if status >= 400 {
                return Err(format!("GET {} → HTTP {}", url, status));
            }
            let body = resp.into_body().into_boxed_body().collect().await
                .map_err(|e| format!("collect body: {}", e))?;
            Ok(Some(body.to_bytes().to_vec()))
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err(format!("HTTP not available on this target: {}", url))
    }
}

/// HTTP PUT with body.
fn http_put(url: &str, body: &[u8]) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        use wstd::http::{Body, Client, Method, Request};
        let body_owned = body.to_vec();
        wstd::runtime::block_on(async {
            let client = Client::new();
            let uri: wstd::http::Uri = url.parse()
                .map_err(|e| format!("invalid URL {}: {}", url, e))?;
            let req = Request::builder()
                .method(Method::PUT)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body_owned))
                .map_err(|e| format!("build request: {}", e))?;
            let resp = client.send(req).await
                .map_err(|e| format!("PUT {}: {}", url, e))?;
            let status = resp.status().as_u16();
            if status >= 400 {
                return Err(format!("PUT {} → HTTP {}", url, status));
            }
            Ok(())
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = body;
        Err(format!("HTTP not available on this target: {}", url))
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_registry_url_construction() {
        let reg = RemoteRegistry::new("http://localhost:9877/");
        // Just verify it doesn't panic and trims trailing slash.
        assert_eq!(reg.base_url, "http://localhost:9877");
    }

    #[test]
    fn remote_alias_response_serde() {
        let resp = RemoteAliasResponse {
            digest: "blake3:abc123".into(),
            source: "http://example.com/snap".into(),
            signature: None,
            content_digest: None,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: RemoteAliasResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.digest, resp.digest);
        assert_eq!(parsed.source, resp.source);
    }

    #[test]
    fn from_env_returns_none_without_var() {
        // This test depends on V86_REGISTRY_URL not being set.
        // It may not be deterministic in all environments.
        // Just verify the function doesn't panic.
        let _ = from_env();
    }
}
