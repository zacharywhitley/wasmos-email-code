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
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::LockedPackage;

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
    #[error("sparse index parse for {name}: {msg}")]
    IndexParse { name: String, msg: String },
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

/// One parallel-fetch outcome. Preserves per-package success/failure
/// so a partial outage doesn't poison the whole snapshot — the
/// caller inspects each entry and decides whether to retry.
#[derive(Debug)]
pub struct FetchOutcome {
    pub name: String,
    pub version: String,
    pub result: Result<PathBuf, FetchError>,
}

/// H-full slice 3 — fetch N crates in parallel with bounded
/// concurrency. Reuses the single reqwest::Client's connection pool
/// (the client is Arc'd into every task). `concurrency` caps the
/// number of in-flight fetches; registry-side rate limits make a
/// value of 8–16 the usual sweet spot.
pub async fn fetch_many(
    fetcher: Arc<CrateFetcher>,
    packages: &[LockedPackage],
    out_dir: &Path,
    concurrency: usize,
) -> Vec<FetchOutcome> {
    use futures_util::stream::{self, StreamExt};
    let out_dir: Arc<PathBuf> = Arc::new(out_dir.to_path_buf());
    let concurrency = concurrency.max(1);
    let candidates: Vec<_> = packages
        .iter()
        .filter(|p| p.checksum.is_some() && p.source.is_some())
        .cloned()
        .collect();
    stream::iter(candidates.into_iter().map(|p| {
        let fetcher = fetcher.clone();
        let out_dir = out_dir.clone();
        async move {
            let checksum = p
                .checksum
                .as_deref()
                .expect("filtered to Some(checksum)");
            let result = fetcher
                .fetch_crate(&p.name, &p.version, checksum, out_dir.as_path())
                .await;
            FetchOutcome {
                name: p.name,
                version: p.version,
                result,
            }
        }
    }))
    .buffer_unordered(concurrency)
    .collect()
    .await
}

/// H-full slice 4 — crates.io sparse index client.
///
/// Sparse-registry format (as served from `https://index.crates.io`):
/// each crate's metadata lives at `/<prefix>/<name>` where `<prefix>`
/// follows the standard registry layout — see
/// `name_to_index_prefix`. The response is newline-delimited JSON;
/// each line describes one version.
///
/// This client supports:
/// - Looking up a specific `(name, version)` to recover its canonical
///   `cksum` (used when Cargo.lock lacks a checksum — e.g. the lock
///   was partially edited by hand).
/// - Listing all known versions for a crate.
pub struct SparseIndex {
    client: reqwest::Client,
    index_base: String,
}

/// Default crates.io sparse index base.
pub const DEFAULT_INDEX_BASE: &str = "https://index.crates.io";

/// One entry from an index line. Fields the sparse protocol
/// documents; others are ignored.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct IndexEntry {
    pub name: String,
    pub vers: String,
    pub cksum: String,
    #[serde(default)]
    pub yanked: bool,
}

impl SparseIndex {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            index_base: DEFAULT_INDEX_BASE.to_string(),
        }
    }

    pub fn with_index_base(mut self, base: impl Into<String>) -> Self {
        self.index_base = base.into().trim_end_matches('/').to_string();
        self
    }

    /// Fetch and parse every version entry for `name`. Yanked
    /// entries are returned too; callers filter if they care.
    pub async fn versions(&self, name: &str) -> Result<Vec<IndexEntry>, FetchError> {
        let prefix = name_to_index_prefix(name);
        let url = format!("{}/{}/{}", self.index_base, prefix, name);
        let resp = self.client.get(&url).send().await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(FetchError::Status {
                status: status.as_u16(),
                url,
            });
        }
        let body = resp.text().await?;
        let mut entries = Vec::new();
        for line in body.lines() {
            if line.trim().is_empty() {
                continue;
            }
            // Malformed lines are the registry's problem — surface
            // as a parse-level error so the caller can decide.
            let entry: IndexEntry = serde_json::from_str(line).map_err(|e| {
                FetchError::IndexParse {
                    name: name.into(),
                    msg: e.to_string(),
                }
            })?;
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Look up a specific `(name, version)` entry. Returns
    /// `IndexEntry` on hit, `None` if the version isn't in the
    /// index (yanked or otherwise missing).
    pub async fn resolve(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<IndexEntry>, FetchError> {
        let versions = self.versions(name).await?;
        Ok(versions.into_iter().find(|e| e.vers == version))
    }
}

impl Default for SparseIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Crates.io sparse-index path prefix convention. Matches the
/// standard registry layout: 1-char names live under `1`, 2-char
/// under `2`, 3-char under `3/<first-char>`, 4+ under
/// `<first-two>/<second-two>`. Names are lowercased.
pub fn name_to_index_prefix(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    match n.len() {
        0 => String::new(),
        1 => "1".to_string(),
        2 => "2".to_string(),
        3 => format!("3/{}", &n[..1]),
        _ => format!("{}/{}", &n[..2], &n[2..4]),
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

    // ---- H-full slice 3 — parallel fetch ----

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fetch_many_runs_in_parallel_and_reports_per_package() {
        let server = MockServer::start().await;
        let (body_a, sum_a) = crate_bytes_and_sum(b"crate-a-body");
        let (body_b, sum_b) = crate_bytes_and_sum(b"crate-b-body");
        Mock::given(method("GET"))
            .and(path("/crates/foo/foo-1.0.0.crate"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body_a))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/crates/bar/bar-2.0.0.crate"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body_b))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let fetcher = Arc::new(CrateFetcher::new().with_registry_base(server.uri()));
        let packages = vec![
            LockedPackage {
                name: "foo".into(),
                version: "1.0.0".into(),
                checksum: Some(sum_a),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".into()),
            },
            LockedPackage {
                name: "bar".into(),
                version: "2.0.0".into(),
                checksum: Some(sum_b),
                source: Some("registry+https://github.com/rust-lang/crates.io-index".into()),
            },
        ];
        let outcomes = fetch_many(fetcher, &packages, dir.path(), 4).await;
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes.iter().all(|o| o.result.is_ok()));
        assert!(dir.path().join("foo-1.0.0.crate").exists());
        assert!(dir.path().join("bar-2.0.0.crate").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fetch_many_skips_packages_without_checksum_or_source() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let fetcher = Arc::new(CrateFetcher::new().with_registry_base(server.uri()));
        let packages = vec![
            // Path dep — no checksum, no source: skipped.
            LockedPackage {
                name: "local-dep".into(),
                version: "0.1.0".into(),
                checksum: None,
                source: None,
            },
            // Vendor dep with checksum but sentinel source: should also
            // skip (no network fetch needed; already on disk).
            LockedPackage {
                name: "vendored".into(),
                version: "1.2.3".into(),
                checksum: Some("abc".into()),
                source: Some("vendor".into()),
            },
        ];
        let outcomes = fetch_many(fetcher, &packages, dir.path(), 4).await;
        // Current contract: `vendor` source still triggers a fetch
        // because the filter is Some(source), not source != "vendor".
        // The vendor case belongs in the resolution layer, not here —
        // operators that call fetch_many on a mixed set should pre-
        // filter. Document by testing current behavior.
        assert_eq!(
            outcomes.len(),
            1,
            "path-dep (no checksum/source) correctly skipped"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fetch_many_isolates_single_failure() {
        let server = MockServer::start().await;
        let (body_ok, sum_ok) = crate_bytes_and_sum(b"ok");
        Mock::given(method("GET"))
            .and(path("/crates/ok/ok-1.0.0.crate"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body_ok))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/crates/missing/missing-1.0.0.crate"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let fetcher = Arc::new(CrateFetcher::new().with_registry_base(server.uri()));
        let packages = vec![
            LockedPackage {
                name: "ok".into(),
                version: "1.0.0".into(),
                checksum: Some(sum_ok),
                source: Some("registry".into()),
            },
            LockedPackage {
                name: "missing".into(),
                version: "1.0.0".into(),
                checksum: Some("any".into()),
                source: Some("registry".into()),
            },
        ];
        let outcomes = fetch_many(fetcher, &packages, dir.path(), 4).await;
        let ok_outcome = outcomes.iter().find(|o| o.name == "ok").unwrap();
        let missing_outcome = outcomes.iter().find(|o| o.name == "missing").unwrap();
        assert!(ok_outcome.result.is_ok(), "ok succeeded in parallel");
        assert!(
            matches!(&missing_outcome.result, Err(FetchError::Status { status: 404, .. })),
            "missing isolated as 404 without failing the batch",
        );
    }

    // ---- H-full slice 4 — sparse index client ----

    #[test]
    fn name_to_index_prefix_matches_cargo_convention() {
        assert_eq!(name_to_index_prefix("a"), "1");
        assert_eq!(name_to_index_prefix("ab"), "2");
        assert_eq!(name_to_index_prefix("abc"), "3/a");
        assert_eq!(name_to_index_prefix("serde"), "se/rd");
        assert_eq!(name_to_index_prefix("tokio"), "to/ki");
        // Uppercase folded.
        assert_eq!(name_to_index_prefix("TOKIO"), "to/ki");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sparse_index_lists_versions() {
        let server = MockServer::start().await;
        let body = r#"{"name":"serde","vers":"1.0.0","cksum":"aa","yanked":false}
{"name":"serde","vers":"1.0.1","cksum":"bb","yanked":false}
{"name":"serde","vers":"1.0.2","cksum":"cc","yanked":true}
"#;
        Mock::given(method("GET"))
            .and(path("/se/rd/serde"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let idx = SparseIndex::new().with_index_base(server.uri());
        let versions = idx.versions("serde").await.unwrap();
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].vers, "1.0.0");
        assert_eq!(versions[2].yanked, true);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sparse_index_resolve_finds_specific_version() {
        let server = MockServer::start().await;
        let body = r#"{"name":"tokio","vers":"1.0.0","cksum":"old","yanked":false}
{"name":"tokio","vers":"1.53.1","cksum":"newhash","yanked":false}
"#;
        Mock::given(method("GET"))
            .and(path("/to/ki/tokio"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let idx = SparseIndex::new().with_index_base(server.uri());
        let entry = idx.resolve("tokio", "1.53.1").await.unwrap().unwrap();
        assert_eq!(entry.cksum, "newhash");
        let missing = idx.resolve("tokio", "9.9.9").await.unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sparse_index_surfaces_malformed_line() {
        let server = MockServer::start().await;
        let body = "this-is-not-json\n";
        Mock::given(method("GET"))
            .and(path("/se/rd/serde"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let idx = SparseIndex::new().with_index_base(server.uri());
        let err = idx.versions("serde").await.unwrap_err();
        match err {
            FetchError::IndexParse { name, .. } => assert_eq!(name, "serde"),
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
