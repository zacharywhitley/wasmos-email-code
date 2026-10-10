//! H-full-slice-2 — crates.io fetch helper.
//!
//! Pulls a `.crate` tarball from a registry mirror (default
//! `https://static.crates.io`) and verifies its sha256 against the
//! expected checksum from `Cargo.lock` BEFORE writing to disk. The
//! verified-before-write ordering means a corrupted mirror cannot
//! leave partial-content files on disk that a later consumer might
//! trust.
//!
//! Deliberately a thin client — no auth, no retries, no HTTP cache.
//! Operators layer those on top (e.g. a corporate crates.io mirror
//! with its own retry/caching gateway).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("http status {status} for {url}")]
    Status { status: u16, url: String },
    #[error("checksum mismatch for {name}-{version}: expected sha256:{expected}, got sha256:{got}")]
    ChecksumMismatch {
        name: String,
        version: String,
        expected: String,
        got: String,
    },
    #[error("io error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Default registry mirror base. Operators override via
/// `with_registry_base` for a corporate mirror.
pub const DEFAULT_REGISTRY_BASE: &str = "https://static.crates.io";

/// Thin fetch client. `reqwest::Client` is reused so TCP connections
/// pool across calls.
pub struct CrateFetcher {
    client: reqwest::Client,
    registry_base: String,
}

impl CrateFetcher {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            registry_base: DEFAULT_REGISTRY_BASE.to_string(),
        }
    }

    /// Point at a different registry mirror. Trailing `/` stripped.
    pub fn with_registry_base(mut self, base: impl Into<String>) -> Self {
        self.registry_base = base.into().trim_end_matches('/').to_string();
        self
    }

    /// Download `<name>-<version>.crate` to `<out_dir>/<name>-<version>.crate`.
    /// Verifies the sha256 against `expected_checksum` BEFORE writing.
    /// Returns the written file path.
    pub async fn fetch_crate(
        &self,
        name: &str,
        version: &str,
        expected_checksum: &str,
        out_dir: &Path,
    ) -> Result<PathBuf, FetchError> {
        let url = format!(
            "{}/crates/{}/{}-{}.crate",
            self.registry_base, name, name, version
        );
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(FetchError::Status {
                status: status.as_u16(),
                url,
            });
        }
        let bytes = resp.bytes().await?;
        let got = format!("{:x}", Sha256::digest(&bytes));
        if got != expected_checksum {
            return Err(FetchError::ChecksumMismatch {
                name: name.to_string(),
                version: version.to_string(),
                expected: expected_checksum.to_string(),
                got,
            });
        }
        std::fs::create_dir_all(out_dir).map_err(|e| FetchError::Io {
            path: out_dir.to_path_buf(),
            source: e,
        })?;
        let out = out_dir.join(format!("{name}-{version}.crate"));
        std::fs::write(&out, &bytes).map_err(|e| FetchError::Io {
            path: out.clone(),
            source: e,
        })?;
        Ok(out)
    }
}

impl Default for CrateFetcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn crate_bytes_and_sum(contents: &[u8]) -> (Vec<u8>, String) {
        let sum = format!("{:x}", Sha256::digest(contents));
        (contents.to_vec(), sum)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_crate_writes_file_when_checksum_matches() {
        let server = MockServer::start().await;
        let (body, sum) = crate_bytes_and_sum(b"pretend-this-is-a-tarball");
        Mock::given(method("GET"))
            .and(path("/crates/foo/foo-1.2.3.crate"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let fetcher = CrateFetcher::new().with_registry_base(server.uri());
        let out = fetcher
            .fetch_crate("foo", "1.2.3", &sum, dir.path())
            .await
            .expect("fetch ok");
        assert_eq!(out, dir.path().join("foo-1.2.3.crate"));
        assert_eq!(std::fs::read(&out).unwrap(), body);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_crate_rejects_checksum_mismatch_without_writing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/crates/foo/foo-1.2.3.crate"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"tampered".to_vec()))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let fetcher = CrateFetcher::new().with_registry_base(server.uri());
        let err = fetcher
            .fetch_crate("foo", "1.2.3", "expected-wrong-sha", dir.path())
            .await
            .expect_err("expected checksum mismatch");
        match err {
            FetchError::ChecksumMismatch { name, version, .. } => {
                assert_eq!(name, "foo");
                assert_eq!(version, "1.2.3");
            }
            other => panic!("unexpected: {other:?}"),
        }
        // Critical: no file was written for the tampered body.
        assert!(
            !dir.path().join("foo-1.2.3.crate").exists(),
            "tampered crate file was written to disk — security regression"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_crate_surfaces_non_2xx_as_status_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/crates/missing/missing-0.0.1.crate"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let fetcher = CrateFetcher::new().with_registry_base(server.uri());
        let err = fetcher
            .fetch_crate("missing", "0.0.1", "any", dir.path())
            .await
            .expect_err("expected 404 err");
        match err {
            FetchError::Status { status, .. } => assert_eq!(status, 404),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_registry_base_strips_trailing_slash() {
        let server = MockServer::start().await;
        let (body, sum) = crate_bytes_and_sum(b"ok");
        Mock::given(method("GET"))
            .and(path("/crates/bar/bar-0.1.0.crate"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let fetcher = CrateFetcher::new().with_registry_base(format!("{}/", server.uri()));
        fetcher
            .fetch_crate("bar", "0.1.0", &sum, dir.path())
            .await
            .unwrap();
    }
}
