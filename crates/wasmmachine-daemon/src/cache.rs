//! Content-addressed artifact cache.

use std::path::{Path, PathBuf};
use wasmmachine_types::cache::{CacheEntry, CacheStatus};

/// On-disk content-addressed cache.
///
/// Layout: `<root>/<algorithm>/<prefix-2>/<hex>`
pub struct DaemonCache {
    root: PathBuf,
}

impl DaemonCache {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self { root }
    }

    /// Check if a digest is cached.
    pub fn has(&self, digest: &str) -> bool {
        self.path_for(digest).map(|p| p.exists()).unwrap_or(false)
    }

    /// Get the path for a cached artifact.
    pub fn get(&self, digest: &str) -> Option<PathBuf> {
        let path = self.path_for(digest)?;
        if path.exists() { Some(path) } else { None }
    }

    /// Store a blob with digest verification.
    pub fn put_verified(&self, expected_digest: &str, data: &[u8]) -> Result<PathBuf, String> {
        // Verify digest
        let actual = format!("blake3:{}", blake3::hash(data).to_hex());
        if actual != expected_digest {
            return Err(format!("digest mismatch: expected {}, got {}", expected_digest, actual));
        }

        let path = self.path_for(expected_digest)
            .ok_or_else(|| "invalid digest format".to_string())?;

        // Atomic write: write to .tmp, then rename
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;

        Ok(path)
    }

    /// Store a blob without verification (trusted source).
    pub fn put(&self, digest: &str, data: &[u8]) -> Result<PathBuf, String> {
        let path = self.path_for(digest)
            .ok_or_else(|| "invalid digest format".to_string())?;
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        std::fs::write(&path, data).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// List all cached entries.
    pub fn list(&self) -> Vec<CacheEntry> {
        let mut entries = Vec::new();
        self.walk_dir(&self.root, &mut entries);
        entries
    }

    /// Cache status summary.
    pub fn status(&self) -> CacheStatus {
        let entries = self.list();
        let total_bytes: u64 = entries.iter().map(|e| e.size).sum();
        CacheStatus {
            root: self.root.clone(),
            entries: entries.len() as u64,
            total_bytes,
        }
    }

    /// Return which digests from a list are missing.
    pub fn missing(&self, digests: &[String]) -> Vec<String> {
        digests.iter().filter(|d| !self.has(d)).cloned().collect()
    }

    fn path_for(&self, digest: &str) -> Option<PathBuf> {
        wasmmachine_types::cache::cache_path(&self.root, digest)
    }

    fn walk_dir(&self, dir: &Path, entries: &mut Vec<CacheEntry>) {
        let Ok(read) = std::fs::read_dir(dir) else { return };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                self.walk_dir(&path, entries);
            } else if path.is_file() {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                // Reconstruct digest from path components
                let rel = path.strip_prefix(&self.root).unwrap_or(&path);
                let parts: Vec<&str> = rel.components()
                    .filter_map(|c| c.as_os_str().to_str())
                    .collect();
                if parts.len() >= 2 {
                    let digest = format!("{}:{}", parts[0], parts.last().unwrap_or(&""));
                    entries.push(CacheEntry { digest, size, path });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_put_and_get() {
        let dir = std::env::temp_dir().join("wm-cache-test");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DaemonCache::new(dir.clone());

        let data = b"hello cache";
        let digest = format!("blake3:{}", blake3::hash(data).to_hex());

        assert!(!cache.has(&digest));
        let path = cache.put_verified(&digest, data).unwrap();
        assert!(cache.has(&digest));
        assert_eq!(std::fs::read(&path).unwrap(), data);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_rejects_bad_digest() {
        let dir = std::env::temp_dir().join("wm-cache-test-bad");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DaemonCache::new(dir.clone());

        let result = cache.put_verified("blake3:0000", b"data");
        assert!(result.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_missing() {
        let dir = std::env::temp_dir().join("wm-cache-test-missing");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = DaemonCache::new(dir.clone());

        let data = b"test";
        let d1 = format!("blake3:{}", blake3::hash(data).to_hex());
        cache.put(&d1, data).unwrap();

        let missing = cache.missing(&[d1.clone(), "blake3:nonexistent".into()]);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("nonexistent"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
