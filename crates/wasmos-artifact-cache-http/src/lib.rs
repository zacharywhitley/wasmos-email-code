//! `wasmos-artifact-cache-http` — HTTPS-backed `ArtifactSource`.
//!
//! One implementation of the `wasmos-artifact-cache::ArtifactSource`
//! trait that fetches from a content-addressed origin over HTTPS
//! and verifies bytes hash to the requested digest before returning.
//!
//! Design §8.2 pins the URL shape:
//!
//! ```text
//! ${cas_origin}/<algo>/<hex>
//! ```
//!
//! `HttpSource` composes naturally with `FsCache` via
//! `wasmos-artifact-cache::Composed`:
//!
//! ```text
//! Composed
//!     .with_cache(FsCache)     // cache-first, populated on hit
//!     .with_source(HttpSource) // fallback to network
//! ```
//!
//! `Composed` populates every registered cache on a downstream
//! source hit — a network fetch through this source warms the
//! preceding `FsCache` automatically, so the caller no longer has
//! to wrap the response back into `FsCache::put` themselves.
//!
//! ## Sync-only for now
//!
//! Uses `ureq` (blocking HTTP client) to match the sync
//! `ArtifactSource` trait. An async variant lands when
//! `ArtifactSource` grows an async counterpart.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::io::Read;
use std::time::Duration;

use wasmos_artifact_cache::{ArtifactSource, Digest, FetchError};

/// HTTPS-backed source. Rooted at a CAS origin, constructs the
/// per-digest URL from the design's `<algo>/<hex>` layout.
pub struct HttpSource {
    origin: String,
    agent: ureq::Agent,
    max_bytes: Option<u64>,
}

/// Options for constructing an [`HttpSource`].
#[derive(Debug, Clone)]
pub struct HttpSourceOptions {
    /// Optional per-artifact size cap. Fetches larger than this
    /// surface as [`FetchError::ResourceExhausted`] before the
    /// full body is read.
    pub max_bytes: Option<u64>,
    /// Per-request timeout. Defaults to 30 seconds.
    pub timeout: Duration,
}

impl Default for HttpSourceOptions {
    fn default() -> Self {
        Self {
            max_bytes: None,
            timeout: Duration::from_secs(30),
        }
    }
}

impl HttpSource {
    /// Construct with default options (no size cap, 30-second timeout).
    #[must_use]
    pub fn new(origin: impl Into<String>) -> Self {
        Self::with_options(origin, &HttpSourceOptions::default())
    }

    #[must_use]
    pub fn with_options(origin: impl Into<String>, options: &HttpSourceOptions) -> Self {
        let origin = origin.into().trim_end_matches('/').to_string();
        let agent = ureq::AgentBuilder::new()
            .timeout(options.timeout)
            .build();
        Self {
            origin,
            agent,
            max_bytes: options.max_bytes,
        }
    }

    fn url_for(&self, digest: &Digest) -> String {
        format!(
            "{}/{}/{}",
            self.origin,
            digest.algo().scheme(),
            hex_encode(digest.bytes()),
        )
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(&mut out, "{b:02x}").expect("string write is infallible");
    }
    out
}

impl ArtifactSource for HttpSource {
    fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError> {
        let url = self.url_for(digest);
        let response = match self.agent.get(&url).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(status, _)) => {
                return Err(if status == 404 {
                    FetchError::NotFound(digest.to_string_form())
                } else {
                    FetchError::Internal(format!(
                        "HTTP {status} fetching {}",
                        digest.to_string_form()
                    ))
                });
            }
            Err(other) => {
                return Err(FetchError::Internal(format!(
                    "network fetch of {} failed: {other}",
                    digest.to_string_form()
                )));
            }
        };

        // Enforce the size cap against the declared Content-Length
        // before reading the body. Servers that lie about the
        // Content-Length are re-checked below via the read counter.
        if let Some(cap) = self.max_bytes {
            if let Some(declared) = response
                .header("content-length")
                .and_then(|s| s.parse::<u64>().ok())
            {
                if declared > cap {
                    return Err(FetchError::ResourceExhausted(format!(
                        "artifact {} declares {declared} bytes; cap is {cap}",
                        digest.to_string_form()
                    )));
                }
            }
        }

        let mut reader = response.into_reader().take(
            self.max_bytes
                .map_or(u64::MAX, |cap| cap.saturating_add(1)),
        );
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|e| FetchError::Internal(format!("body read failed: {e}")))?;

        if let Some(cap) = self.max_bytes {
            if bytes.len() as u64 > cap {
                return Err(FetchError::ResourceExhausted(format!(
                    "artifact {} exceeds cap of {cap} bytes during read",
                    digest.to_string_form()
                )));
            }
        }

        digest.verify(&bytes)?;
        Ok(bytes)
    }
}
