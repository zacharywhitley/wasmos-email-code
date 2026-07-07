//! Artifact cache for the execution host.
//!
//! Content-addressed on-disk cache — writes are digest-verified before
//! they land, reads return `None` when the digest hasn't been ingested.
//! The compiled-component ("cwasm") tier that shipped alongside the
//! embedded backend was removed when that backend was excised.

use std::path::PathBuf;

pub struct ArtifactCache {
    root: PathBuf,
}

impl ArtifactCache {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self { root }
    }

    pub fn has(&self, digest: &str) -> bool {
        self.path_for(digest).map(|p| p.exists()).unwrap_or(false)
    }

    /// Read the raw wasm bytes for `digest`. Returns `None` if the
    /// digest isn't in the store yet.
    pub fn read(&self, digest: &str) -> Option<Vec<u8>> {
        let path = self.path_for(digest)?;
        std::fs::read(&path).ok()
    }

    pub fn put_verified(&self, digest: &str, data: &[u8]) -> Result<PathBuf, String> {
        let actual = format!("blake3:{}", blake3::hash(data).to_hex());
        if actual != digest {
            return Err(format!("digest mismatch: expected {}, got {}", digest, actual));
        }
        let path = self.path_for(digest).ok_or("invalid digest")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, data).map_err(|e| e.to_string())?;
        Ok(path)
    }

    fn path_for(&self, digest: &str) -> Option<PathBuf> {
        webmachine_types::cache::cache_path(&self.root, digest)
    }
}
