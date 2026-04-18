//! R2.2 — Snapshot transport layer.
//!
//! Resolves snapshot artifacts from local filesystem or remote URLs
//! with a local digest-keyed cache. Transport is cleanly separated
//! from restore — it only resolves where bytes come from.
//!
//! ## Locator model
//!
//! - `file:///path/to/snapshot` or bare path → local filesystem
//! - `http://...` or `https://...` → HTTP fetch via wasi:http
//!
//! ## Cache
//!
//! Fetched artifacts are cached by digest under:
//!   `<cache_root>/<algorithm>/<first-2-hex>/<digest-hex>`
//!
//! Cache is checked before network fetch. Digest is verified
//! after fetch before cache promotion.

use std::path::{Path, PathBuf};

// ----------------------------------------------------------------
// SnapshotLocator
// ----------------------------------------------------------------

/// Where a snapshot lives.
#[derive(Debug, Clone)]
pub enum SnapshotLocator {
    /// Local filesystem path.
    File(PathBuf),
    /// HTTP(S) URL.
    Http(String),
}

impl SnapshotLocator {
    /// Parse a locator from a string.
    ///
    /// - Bare paths and `file://` → File
    /// - `http://` or `https://` → Http
    pub fn parse(s: &str) -> Self {
        if s.starts_with("http://") || s.starts_with("https://") {
            Self::Http(s.to_string())
        } else if let Some(path) = s.strip_prefix("file://") {
            Self::File(PathBuf::from(path))
        } else {
            Self::File(PathBuf::from(s))
        }
    }

    /// Is this a remote (network) locator?
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Http(_))
    }

    /// Human-readable source description.
    pub fn source_label(&self) -> String {
        match self {
            Self::File(p) => format!("file://{}", p.display()),
            Self::Http(url) => url.clone(),
        }
    }

    /// Resolve a relative artifact path under this locator.
    pub fn resolve(&self, relative_path: &str) -> Self {
        match self {
            Self::File(base) => Self::File(base.join(relative_path)),
            Self::Http(base_url) => {
                let base = base_url.trim_end_matches('/');
                Self::Http(format!("{}/{}", base, relative_path))
            }
        }
    }
}

// ----------------------------------------------------------------
// SnapshotCache
// ----------------------------------------------------------------

/// Local digest-keyed artifact cache.
pub struct SnapshotCache {
    root: PathBuf,
}

impl SnapshotCache {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Default cache directory.
    pub fn default_root() -> PathBuf {
        if let Ok(dir) = std::env::var("V86_SNAPSHOT_CACHE_DIR") {
            return PathBuf::from(dir);
        }
        // Fall back to a temp-ish location inside the WASI filesystem.
        PathBuf::from("/tmp/wasmmachine-cache/snapshots")
    }

    /// Cache key path for a given digest.
    /// Layout: `<root>/<algorithm>/<first-2-hex>/<full-hex>`
    pub fn cache_path(&self, digest: &str) -> Option<PathBuf> {
        let (alg, hex) = digest.split_once(':')?;
        if hex.len() < 4 {
            return None;
        }
        let prefix = &hex[..2];
        Some(self.root.join(alg).join(prefix).join(hex))
    }

    /// Check if an artifact is cached. Returns the local path if so.
    pub fn get(&self, digest: &str) -> Option<PathBuf> {
        let path = self.cache_path(digest)?;
        if path.exists() {
            Some(path)
        } else {
            None
        }
    }

    /// Store bytes in the cache under the given digest.
    pub fn put(&self, digest: &str, data: &[u8]) -> Result<PathBuf, String> {
        let path = self.cache_path(digest)
            .ok_or_else(|| format!("invalid digest for cache: {}", digest))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create cache dir: {}", e))?;
        }
        std::fs::write(&path, data)
            .map_err(|e| format!("write cache: {}", e))?;
        Ok(path)
    }
}

// ----------------------------------------------------------------
// SnapshotFetcher
// ----------------------------------------------------------------

/// Fetch mode for transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchMode {
    /// Check cache first, fetch on miss (default).
    CacheFirst,
    /// Always fetch from source, update cache.
    NetworkFirst,
    /// Only use cache, fail on miss.
    Offline,
}

impl FetchMode {
    pub fn from_env() -> Self {
        match std::env::var("V86_FETCH_MODE").as_deref() {
            Ok("network-first") => Self::NetworkFirst,
            Ok("offline") => Self::Offline,
            _ => Self::CacheFirst,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::CacheFirst => "cache-first",
            Self::NetworkFirst => "network-first",
            Self::Offline => "offline",
        }
    }
}

/// Fetches snapshot artifacts from local or remote sources with caching.
pub struct SnapshotFetcher {
    pub cache: SnapshotCache,
    pub mode: FetchMode,
    /// Counters for transport banner.
    pub network_fetches: u32,
    pub network_bytes: u64,
    pub cache_hits: u32,
}

impl SnapshotFetcher {
    pub fn new() -> Self {
        Self {
            cache: SnapshotCache::new(SnapshotCache::default_root()),
            mode: FetchMode::from_env(),
            network_fetches: 0,
            network_bytes: 0,
            cache_hits: 0,
        }
    }

    /// Fetch bytes from a locator. For remote sources, checks cache
    /// first (unless NetworkFirst mode).
    pub fn fetch_bytes(&mut self, locator: &SnapshotLocator) -> Result<Vec<u8>, String> {
        match locator {
            SnapshotLocator::File(path) => {
                std::fs::read(path)
                    .map_err(|e| format!("read {}: {}", path.display(), e))
            }
            SnapshotLocator::Http(url) => {
                self.fetch_http(url)
            }
        }
    }

    /// Fetch bytes from a locator with optional digest verification
    /// and caching.
    pub fn fetch_verified(
        &mut self,
        locator: &SnapshotLocator,
        expected_digest: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        // For remote sources with a known digest, check cache first.
        if locator.is_remote() {
            if let Some(digest) = expected_digest {
                if self.mode != FetchMode::NetworkFirst {
                    if let Some(cached_path) = self.cache.get(digest) {
                        let data = std::fs::read(&cached_path)
                            .map_err(|e| format!("read cache: {}", e))?;
                        self.cache_hits += 1;
                        return Ok(data);
                    }
                }
                if self.mode == FetchMode::Offline {
                    return Err(format!("offline mode: cache miss for {}", digest));
                }
            }
        }

        let data = self.fetch_bytes(locator)?;

        // Verify digest if provided.
        if let Some(digest) = expected_digest {
            let alg = crate::trust::types::DigestAlgorithm::from_digest_prefix(digest);
            if let Some(alg) = alg {
                let actual = alg.digest(&data);
                if actual != digest {
                    return Err(format!(
                        "digest mismatch: expected {}, got {}",
                        digest, actual,
                    ));
                }
            }
        }

        // Cache remote fetches.
        if locator.is_remote() {
            if let Some(digest) = expected_digest {
                let _ = self.cache.put(digest, &data);
            }
        }

        Ok(data)
    }

    /// Fetch from HTTP using wasi:http.
    fn fetch_http(&mut self, url: &str) -> Result<Vec<u8>, String> {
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
                    .map_err(|e| format!("fetch {}: {}", url, e))?;
                let status = resp.status();
                if !status.is_success() {
                    return Err(format!("HTTP {} fetching {}", status, url));
                }
                let body = resp.into_body().into_boxed_body().collect().await
                    .map_err(|e| format!("collect body: {}", e))?;
                let bytes = body.to_bytes().to_vec();
                self.network_fetches += 1;
                self.network_bytes += bytes.len() as u64;
                Ok(bytes)
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Err(format!("HTTP not available on this target: {}", url))
        }
    }

    /// Open a snapshot artifact from a locator.
    /// Fetches manifest + activation manifest + activation index.
    pub fn open_snapshot(
        &mut self,
        locator: &SnapshotLocator,
    ) -> Result<crate::snapshot_artifact::SnapshotArtifact, String> {
        use crate::trust::snapshot_format::*;

        // Fetch manifest.
        let manifest_loc = locator.resolve("manifest.json");
        let manifest_bytes = self.fetch_bytes(&manifest_loc)?;
        let manifest_json = String::from_utf8(manifest_bytes)
            .map_err(|e| format!("manifest not UTF-8: {}", e))?;
        let manifest: SnapshotManifest = serde_json::from_str(&manifest_json)
            .map_err(|e| format!("parse manifest: {}", e))?;

        // Fetch activation manifest (optional).
        let activation_loc = locator.resolve("activation.json");
        let activation: Option<ActivationManifest> = self.fetch_bytes(&activation_loc)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|json| serde_json::from_str(&json).ok());

        // Fetch memory activation index (optional).
        let index_loc = locator.resolve("memory-activation-index.json");
        let memory_activation_index: Option<MemoryActivationIndex> =
            self.fetch_bytes(&index_loc)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|json| serde_json::from_str(&json).ok());

        // For file locators, snapshot_dir is the path.
        // For HTTP, we use a placeholder — the fetcher handles resolution.
        let snapshot_dir = match locator {
            SnapshotLocator::File(p) => p.clone(),
            SnapshotLocator::Http(_) => PathBuf::from("/remote"),
        };

        Ok(crate::snapshot_artifact::SnapshotArtifact {
            manifest,
            activation,
            memory_activation_index,
            snapshot_dir,
        })
    }

    /// Materialize a remote snapshot into a local directory.
    ///
    /// Downloads the manifest, discovers all referenced artifacts,
    /// fetches them (with cache), and writes the full snapshot
    /// layout to `local_dir`. The result is a directory that
    /// `DiskSnapshotManager` can restore from directly.
    ///
    /// Returns the path to the materialized snapshot directory
    /// structured as `<local_dir>/<machine_id>/<snapshot_id>/`.
    pub fn materialize_snapshot(
        &mut self,
        locator: &SnapshotLocator,
        local_root: &Path,
    ) -> Result<PathBuf, String> {
        use crate::trust::snapshot_format::SnapshotManifest;

        // 1. Fetch manifest.
        let manifest_loc = locator.resolve("manifest.json");
        let manifest_bytes = self.fetch_bytes(&manifest_loc)?;
        let manifest_json = String::from_utf8(manifest_bytes.clone())
            .map_err(|e| format!("manifest not UTF-8: {}", e))?;
        let manifest: SnapshotManifest = serde_json::from_str(&manifest_json)
            .map_err(|e| format!("parse manifest: {}", e))?;

        // 2. Create local directory structure.
        let snap_dir = local_root
            .join(&manifest.machine_id)
            .join(&manifest.snapshot_id);
        for subdir in &["cpu", "devices", "memory", "activation", "integrity"] {
            let _ = std::fs::create_dir_all(snap_dir.join(subdir));
        }

        // 3. Write manifest.
        std::fs::write(snap_dir.join("manifest.json"), &manifest_bytes)
            .map_err(|e| format!("write manifest: {}", e))?;

        // 4. Fetch + write metadata files.
        for name in &["activation.json", "memory-activation-index.json", "block-restore-index.json"] {
            let loc = locator.resolve(name);
            if let Ok(bytes) = self.fetch_bytes(&loc) {
                let _ = std::fs::write(snap_dir.join(name), &bytes);
            }
        }

        // 5. Fetch + write signature if present.
        let sig_loc = locator.resolve("integrity/signature.json");
        if let Ok(bytes) = self.fetch_bytes(&sig_loc) {
            let _ = std::fs::write(snap_dir.join("integrity/signature.json"), &bytes);
        }

        // 6. Fetch all segment files referenced in the manifest.
        let mut artifact_paths: Vec<(String, Option<String>)> = Vec::new();

        // CPU segments.
        for seg in &manifest.segments.cpu {
            artifact_paths.push((seg.path.clone(), Some(seg.sha256.clone())));
        }
        // Memory segments (skip zero/inherited).
        for seg in &manifest.segments.memory {
            if !seg.path.is_empty() {
                artifact_paths.push((seg.path.clone(), Some(seg.sha256.clone())));
            }
        }
        // Device segments.
        for seg in &manifest.segments.devices {
            artifact_paths.push((seg.path.clone(), Some(seg.sha256.clone())));
        }
        // Storage segments.
        for seg in &manifest.segments.storage {
            if !seg.path.is_empty() {
                artifact_paths.push((seg.path.clone(), Some(seg.sha256.clone())));
            }
        }

        // Activation extents (from memory activation index if present).
        let index_loc = locator.resolve("memory-activation-index.json");
        if let Ok(index_bytes) = self.fetch_bytes(&index_loc) {
            if let Ok(index_json) = String::from_utf8(index_bytes) {
                if let Ok(index) = serde_json::from_str::<crate::trust::snapshot_format::MemoryActivationIndex>(&index_json) {
                    for ext in &index.extents {
                        artifact_paths.push((ext.path.clone(), Some(ext.sha256.clone())));
                    }
                }
            }
        }

        eprintln!(
            "v86 transport: materializing {} artifacts to {}",
            artifact_paths.len(),
            snap_dir.display(),
        );

        for (path, digest) in &artifact_paths {
            let local_path = snap_dir.join(path);
            if let Some(parent) = local_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }

            // R3.1b: Try to link from cache instead of copying.
            // This eliminates the ~111ms materialization overhead
            // for cached remote restores.
            if let Some(ref dig) = digest {
                if let Some(cached) = self.cache.get(dig) {
                    // Try hard_link first (instant, no data copy).
                    if std::fs::hard_link(&cached, &local_path).is_ok() {
                        self.cache_hits += 1;
                        continue;
                    }
                    // Fall back to copy if hard_link fails.
                }
            }

            // Fetch (possibly from cache) and write.
            let art_loc = locator.resolve(path);
            let data = self.fetch_verified(&art_loc, digest.as_deref())?;
            std::fs::write(&local_path, &data)
                .map_err(|e| format!("write {}: {}", path, e))?;
        }

        Ok(snap_dir)
    }
}

/// Print transport banner to stderr.
pub fn print_transport_banner(
    locator: &SnapshotLocator,
    fetcher: &SnapshotFetcher,
    fetch_description: &str,
) {
    if !locator.is_remote() {
        return; // No banner for local files.
    }
    let lines = vec![
        format!("source:   {}", locator.source_label()),
        format!("cache:    {}", fetcher.cache.root.display()),
        format!("mode:     {}", fetcher.mode.name()),
        format!("fetch:    {}", fetch_description),
        format!(
            "network:  {} objects / {} KiB",
            fetcher.network_fetches,
            fetcher.network_bytes / 1024,
        ),
        format!("cache hits: {}", fetcher.cache_hits),
    ];

    let prefix = "v86 transport: ";
    let max_w = lines.iter().map(|l| l.len()).max().unwrap_or(0) + 2;
    let bar: String = "─".repeat(max_w);
    eprintln!("{}┌{}┐", prefix, bar);
    eprintln!("{}│ {:<w$} │", prefix, "Snapshot Transport", w = max_w - 2);
    eprintln!("{}├{}┤", prefix, bar);
    for line in &lines {
        eprintln!("{}│ {:<w$} │", prefix, line, w = max_w - 2);
    }
    eprintln!("{}└{}┘", prefix, bar);
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locator_parse_file() {
        let loc = SnapshotLocator::parse("/tmp/snapshot");
        assert!(matches!(loc, SnapshotLocator::File(_)));
        assert!(!loc.is_remote());
    }

    #[test]
    fn locator_parse_file_uri() {
        let loc = SnapshotLocator::parse("file:///tmp/snapshot");
        assert!(matches!(loc, SnapshotLocator::File(ref p) if p.to_str() == Some("/tmp/snapshot")));
    }

    #[test]
    fn locator_parse_http() {
        let loc = SnapshotLocator::parse("https://example.com/snap");
        assert!(matches!(loc, SnapshotLocator::Http(_)));
        assert!(loc.is_remote());
    }

    #[test]
    fn locator_resolve_file() {
        let loc = SnapshotLocator::File(PathBuf::from("/tmp/snap"));
        let child = loc.resolve("manifest.json");
        assert!(matches!(child, SnapshotLocator::File(ref p) if p.to_str() == Some("/tmp/snap/manifest.json")));
    }

    #[test]
    fn locator_resolve_http() {
        let loc = SnapshotLocator::Http("https://example.com/snap".into());
        let child = loc.resolve("activation.json");
        assert!(matches!(child, SnapshotLocator::Http(ref u) if u == "https://example.com/snap/activation.json"));
    }

    #[test]
    fn cache_path_blake3() {
        let cache = SnapshotCache::new(PathBuf::from("/tmp/cache"));
        let path = cache.cache_path("blake3:abcd1234deadbeef").unwrap();
        assert_eq!(
            path.to_str().unwrap(),
            "/tmp/cache/blake3/ab/abcd1234deadbeef",
        );
    }

    #[test]
    fn cache_path_sha256() {
        let cache = SnapshotCache::new(PathBuf::from("/tmp/cache"));
        let path = cache.cache_path("sha256:ef01234567890abc").unwrap();
        assert_eq!(
            path.to_str().unwrap(),
            "/tmp/cache/sha256/ef/ef01234567890abc",
        );
    }

    #[test]
    fn cache_path_invalid() {
        let cache = SnapshotCache::new(PathBuf::from("/tmp/cache"));
        assert!(cache.cache_path("nope").is_none());
        assert!(cache.cache_path("sha256:ab").is_none()); // too short
    }

    #[test]
    fn cache_put_get_roundtrip() {
        let dir = std::env::temp_dir().join("v86-cache-test");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = SnapshotCache::new(dir.clone());

        let digest = "blake3:abcdef0123456789abcdef0123456789";
        cache.put(digest, b"test data").unwrap();
        let path = cache.get(digest).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert_eq!(data, b"test data");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_miss() {
        let cache = SnapshotCache::new(PathBuf::from("/tmp/nonexistent-cache"));
        assert!(cache.get("blake3:aaaa1111bbbb2222").is_none());
    }

    #[test]
    fn fetch_mode_names() {
        assert_eq!(FetchMode::CacheFirst.name(), "cache-first");
        assert_eq!(FetchMode::NetworkFirst.name(), "network-first");
        assert_eq!(FetchMode::Offline.name(), "offline");
    }

    #[test]
    fn fetcher_local_file() {
        let dir = std::env::temp_dir().join("v86-fetcher-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.txt"), b"hello").unwrap();

        let mut fetcher = SnapshotFetcher::new();
        let loc = SnapshotLocator::File(dir.join("test.txt"));
        let data = fetcher.fetch_bytes(&loc).unwrap();
        assert_eq!(data, b"hello");
        assert_eq!(fetcher.network_fetches, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_label_format() {
        let file_loc = SnapshotLocator::File(PathBuf::from("/tmp/snap"));
        assert!(file_loc.source_label().starts_with("file://"));

        let http_loc = SnapshotLocator::Http("https://example.com/snap".into());
        assert_eq!(http_loc.source_label(), "https://example.com/snap");
    }
}
