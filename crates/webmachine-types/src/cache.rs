//! Content-addressed cache types.

use std::path::{Path, PathBuf};

/// A content-addressed cache entry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CacheEntry {
    pub digest: String,
    pub size: u64,
    pub path: PathBuf,
}

/// Cache status summary.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CacheStatus {
    pub root: PathBuf,
    pub entries: u64,
    pub total_bytes: u64,
}

/// Snapshot fetch mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FetchMode {
    /// Check cache first, then network.
    CacheFirst,
    /// Check network first, update cache.
    NetworkFirst,
    /// Cache only — never fetch from network.
    Offline,
}

/// Resolve a digest to a cache file path.
///
/// Layout: `<root>/<algorithm>/<prefix-2>/<hex>`
pub fn cache_path(root: &Path, digest: &str) -> Option<PathBuf> {
    let (algo, hex) = digest.split_once(':')?;
    if hex.len() < 2 { return None; }
    Some(root.join(algo).join(&hex[..2]).join(hex))
}
