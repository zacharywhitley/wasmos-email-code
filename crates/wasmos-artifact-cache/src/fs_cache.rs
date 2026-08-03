//! Filesystem-backed CAS.
//!
//! Layout per design §15.1:
//!
//! ```text
//! <root>/
//!     blake3/<hex>            — raw bytes for a blake3 digest
//!     sha256/<hex>            — raw bytes for a sha256 digest
//! ```
//!
//! Writes go through a temp-file-then-rename so a concurrent reader
//! never observes a torn artifact. Reads verify hash before
//! returning — a corrupted on-disk file surfaces as
//! `InvalidArgument`, not silent bad bytes.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::digest::Digest;
use crate::error::FetchError;
use crate::source::{ArtifactSource, WritableSource};

/// Filesystem-backed content-addressed store.
///
/// Rooted at a directory the caller controls. Multiple `FsCache`
/// instances may point at the same root safely — writes are atomic
/// per artifact via rename.
pub struct FsCache {
    root: PathBuf,
    max_bytes: Option<u64>,
}

impl FsCache {
    /// Open an `FsCache` rooted at `root`. Creates the root and
    /// per-scheme subdirectories if absent.
    ///
    /// # Errors
    ///
    /// Filesystem errors during directory creation surface as
    /// [`FetchError::Internal`].
    pub fn open(root: impl AsRef<Path>) -> Result<Self, FetchError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("blake3"))?;
        fs::create_dir_all(root.join("sha256"))?;
        Ok(Self {
            root,
            max_bytes: None,
        })
    }

    /// Set a per-artifact size cap. `fetch` returns
    /// [`FetchError::ResourceExhausted`] for artifacts larger than
    /// this. Absent by default.
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = Some(max_bytes);
        self
    }

    fn artifact_path(&self, digest: &Digest) -> PathBuf {
        self.root
            .join(digest.algo().scheme())
            .join(hex::encode(digest.bytes()))
    }

    /// Insert bytes into the cache under `digest`.
    ///
    /// # Errors
    ///
    /// - [`FetchError::InvalidArgument`] if `content` does not
    ///   hash to `digest`.
    /// - [`FetchError::Internal`] on filesystem errors.
    pub fn put(&self, digest: &Digest, content: &[u8]) -> Result<(), FetchError> {
        digest.verify(content)?;
        let final_path = self.artifact_path(digest);
        let parent = final_path.parent().ok_or_else(|| {
            FetchError::Internal(format!(
                "artifact path has no parent: {}",
                final_path.display()
            ))
        })?;
        fs::create_dir_all(parent)?;

        let temp_path = parent.join(format!(".tmp-{}", std::process::id()));
        {
            let mut f = fs::File::create(&temp_path)?;
            f.write_all(content)?;
            f.sync_all()?;
        }
        fs::rename(&temp_path, &final_path)?;
        Ok(())
    }
}

impl WritableSource for FsCache {
    fn put(&self, digest: &Digest, content: &[u8]) -> Result<(), FetchError> {
        // Inherent `FsCache::put` already has the &[u8] shape; the
        // trait impl is a thin forward so Composed can populate
        // through a `dyn WritableSource`.
        Self::put(self, digest, content)
    }
}

impl ArtifactSource for FsCache {
    fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError> {
        let path = self.artifact_path(digest);
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(FetchError::NotFound(digest.to_string_form()));
            }
            Err(e) => return Err(FetchError::from(e)),
        };
        if let Some(cap) = self.max_bytes {
            if meta.len() > cap {
                return Err(FetchError::ResourceExhausted(format!(
                    "artifact {} is {} bytes, cap is {cap}",
                    digest.to_string_form(),
                    meta.len(),
                )));
            }
        }
        let bytes = fs::read(&path)?;
        digest.verify(&bytes)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn put_then_fetch_roundtrip() {
        let dir = TempDir::new().unwrap();
        let cache = FsCache::open(dir.path()).unwrap();
        let content = b"the artifact bytes";
        let digest = Digest::blake3_of(content);
        cache.put(&digest, content).unwrap();
        let got = cache.fetch(&digest).unwrap();
        assert_eq!(got, content);
    }

    #[test]
    fn put_rejects_mismatched_content() {
        let dir = TempDir::new().unwrap();
        let cache = FsCache::open(dir.path()).unwrap();
        let digest = Digest::blake3_of(b"declared");
        let err = cache.put(&digest, b"different").unwrap_err();
        assert!(matches!(err, FetchError::InvalidArgument(_)));
    }

    #[test]
    fn fetch_missing_is_not_found() {
        let dir = TempDir::new().unwrap();
        let cache = FsCache::open(dir.path()).unwrap();
        let digest = Digest::blake3_of(b"never inserted");
        let err = cache.fetch(&digest).unwrap_err();
        assert!(matches!(err, FetchError::NotFound(_)));
    }

    #[test]
    fn fetch_corrupted_on_disk_is_invalid_argument() {
        let dir = TempDir::new().unwrap();
        let cache = FsCache::open(dir.path()).unwrap();
        let content = b"correct bytes";
        let digest = Digest::blake3_of(content);
        cache.put(&digest, content).unwrap();

        // Simulate on-disk corruption.
        fs::write(cache.artifact_path(&digest), b"tampered").unwrap();

        let err = cache.fetch(&digest).unwrap_err();
        assert!(matches!(err, FetchError::InvalidArgument(_)));
    }

    #[test]
    fn size_cap_surfaces_as_resource_exhausted() {
        let dir = TempDir::new().unwrap();
        let cache = FsCache::open(dir.path()).unwrap().with_max_bytes(4);
        let content = b"more than four bytes";
        let digest = Digest::blake3_of(content);
        cache.put(&digest, content).unwrap();
        assert!(matches!(
            cache.fetch(&digest),
            Err(FetchError::ResourceExhausted(_))
        ));
    }
}
