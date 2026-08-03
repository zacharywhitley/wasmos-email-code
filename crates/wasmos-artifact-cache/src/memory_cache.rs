//! In-process HashMap-backed source.
//!
//! Verifies on both `put` (rejects mis-declared inserts) and `fetch`
//! (guards against in-memory corruption). Primarily for tests and
//! short-lived embedders that hold the artifact set in RAM.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::digest::Digest;
use crate::error::FetchError;
use crate::source::{ArtifactSource, WritableSource};

pub struct MemoryCache {
    entries: RwLock<HashMap<String, Vec<u8>>>,
}

impl MemoryCache {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }

    /// Insert bytes under `digest`.
    ///
    /// # Errors
    ///
    /// [`FetchError::InvalidArgument`] when `content` does not hash
    /// to `digest`.
    pub fn put(&self, digest: &Digest, content: Vec<u8>) -> Result<(), FetchError> {
        digest.verify(&content)?;
        let mut w = self
            .entries
            .write()
            .map_err(|e| FetchError::Internal(format!("memory cache lock poisoned: {e}")))?;
        w.insert(digest.to_string_form(), content);
        Ok(())
    }
}

impl Default for MemoryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl WritableSource for MemoryCache {
    fn put(&self, digest: &Digest, content: &[u8]) -> Result<(), FetchError> {
        // Inherent `MemoryCache::put` takes owned Vec<u8> (it moves
        // the bytes into the map); the trait signature is &[u8] to
        // match FsCache, so we copy here. Composed's populate path
        // clones bytes anyway (they're also returned to the caller).
        Self::put(self, digest, content.to_vec())
    }
}

impl ArtifactSource for MemoryCache {
    fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError> {
        let r = self
            .entries
            .read()
            .map_err(|e| FetchError::Internal(format!("memory cache lock poisoned: {e}")))?;
        let bytes = r
            .get(&digest.to_string_form())
            .cloned()
            .ok_or_else(|| FetchError::NotFound(digest.to_string_form()))?;
        digest.verify(&bytes)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let cache = MemoryCache::new();
        let content = b"in memory".to_vec();
        let digest = Digest::blake3_of(&content);
        cache.put(&digest, content.clone()).unwrap();
        assert_eq!(cache.fetch(&digest).unwrap(), content);
    }

    #[test]
    fn missing_is_not_found() {
        let cache = MemoryCache::new();
        let digest = Digest::blake3_of(b"absent");
        assert!(matches!(cache.fetch(&digest), Err(FetchError::NotFound(_))));
    }
}
