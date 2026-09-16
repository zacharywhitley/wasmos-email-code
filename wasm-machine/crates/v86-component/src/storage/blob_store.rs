//! Content-addressed blob store — immutable chunk storage.
//!
//! Stores and retrieves blobs by SHA-256 digest.  S0.1 uses an
//! in-memory store; persistent backends (filesystem, SQLite,
//! object store) can be swapped in later behind the same trait.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::types::{DigestRef, StorageError};

/// Content-addressed blob store trait.
pub trait BlobStore: Send {
    /// Store a blob and return its digest ref.
    fn put(&mut self, data: &[u8]) -> Result<DigestRef, StorageError>;

    /// Retrieve a blob by digest ref.
    fn get(&self, digest: &str) -> Result<Vec<u8>, StorageError>;

    /// Check if a blob exists.
    fn contains(&self, digest: &str) -> bool;
}

/// Compute the SHA-256 digest ref for a byte slice.
pub fn digest_of(data: &[u8]) -> DigestRef {
    let hash = Sha256::digest(data);
    let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
    format!("sha256:{}", hex)
}

/// In-memory blob store for testing and development.
#[derive(Default)]
pub struct MemoryBlobStore {
    blobs: BTreeMap<DigestRef, Vec<u8>>,
}

impl MemoryBlobStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn blob_count(&self) -> usize {
        self.blobs.len()
    }
}

impl BlobStore for MemoryBlobStore {
    fn put(&mut self, data: &[u8]) -> Result<DigestRef, StorageError> {
        let digest = digest_of(data);
        self.blobs.entry(digest.clone()).or_insert_with(|| data.to_vec());
        Ok(digest)
    }

    fn get(&self, digest: &str) -> Result<Vec<u8>, StorageError> {
        self.blobs
            .get(digest)
            .cloned()
            .ok_or_else(|| StorageError::NotFound {
                ref_id: digest.into(),
            })
    }

    fn contains(&self, digest: &str) -> bool {
        self.blobs.contains_key(digest)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_and_get() {
        let mut store = MemoryBlobStore::new();
        let digest = store.put(b"hello world").unwrap();
        assert!(digest.starts_with("sha256:"));
        let data = store.get(&digest).unwrap();
        assert_eq!(data, b"hello world");
    }

    #[test]
    fn dedup_by_content() {
        let mut store = MemoryBlobStore::new();
        let d1 = store.put(b"same").unwrap();
        let d2 = store.put(b"same").unwrap();
        assert_eq!(d1, d2);
        assert_eq!(store.blob_count(), 1);
    }

    #[test]
    fn not_found() {
        let store = MemoryBlobStore::new();
        assert!(store.get("sha256:nonexistent").is_err());
    }

    #[test]
    fn contains() {
        let mut store = MemoryBlobStore::new();
        let d = store.put(b"data").unwrap();
        assert!(store.contains(&d));
        assert!(!store.contains("sha256:missing"));
    }

    #[test]
    fn digest_deterministic() {
        assert_eq!(digest_of(b"test"), digest_of(b"test"));
        assert_ne!(digest_of(b"a"), digest_of(b"b"));
    }
}
