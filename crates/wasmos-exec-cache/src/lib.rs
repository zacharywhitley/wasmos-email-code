//! ADR-0035 Phase-5 content-addressed cache layer.
//!
//! A cache has one job: given a `CacheKey` describing all inputs
//! that could affect an operation's output, return the previous
//! output if we have one. The key composition is explicit — new
//! inputs MUST be added to the key, not stored out of band — so
//! cache rows cannot become an authority side-channel between
//! unrelated tenants.
//!
//! Phase 5 ships:
//!
//! - [`CacheKey`] + [`CacheKeyBuilder`] for consistent key hashing.
//! - [`SharedPolicy`]: PerTenant vs PublicImmutable. Cross-tenant
//!   caching is restricted to `PublicImmutable` entries.
//! - [`Cache`] trait + [`LocalCache`] filesystem backend.
//!
//! Later phases plug object-storage / ZeroFS backends in behind
//! the trait.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// A content-addressed cache key. The hex-encoded sha256 of a
/// canonical byte stream of (name, value) tuples.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey(pub String);

impl CacheKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for CacheKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Build a cache key from (name, value) pairs. Pairs are sorted
/// before hashing so insertion order doesn't matter.
pub struct CacheKeyBuilder {
    pairs: Vec<(String, String)>,
}

impl CacheKeyBuilder {
    pub fn new() -> Self {
        Self { pairs: Vec::new() }
    }

    pub fn put(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.pairs.push((name.into(), value.into()));
        self
    }

    pub fn put_opt(
        self,
        name: impl Into<String>,
        value: Option<impl Into<String>>,
    ) -> Self {
        match value {
            Some(v) => self.put(name, v),
            None => self,
        }
    }

    pub fn build(mut self) -> CacheKey {
        self.pairs.sort();
        let mut h = Sha256::new();
        for (n, v) in &self.pairs {
            h.update(n.as_bytes());
            h.update(b"\0");
            h.update(v.as_bytes());
            h.update(b"\n");
        }
        CacheKey(format!("sha256:{}", hex(h.finalize().as_slice())))
    }
}

impl Default for CacheKeyBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Who may read a cache row. Brief §18 restriction: cross-tenant
/// caching for anything but immutable public content requires an
/// explicit secure-sharing design. Phase 5 enforces that at the
/// trait boundary — a `PerTenant` entry's tenant id is part of
/// its key so a lookup from a different tenant simply misses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedPolicy {
    /// Row is scoped to one tenant. Attempting to fetch it under
    /// a different tenant id MUST miss.
    PerTenant { tenant_id: String },
    /// Row content is from an immutable public source (e.g. a
    /// pinned crates.io version). Safe to share across tenants.
    PublicImmutable,
}

impl SharedPolicy {
    /// Mix the sharing policy into a key so a tenant collision is
    /// impossible.
    pub fn mix_into(&self, builder: CacheKeyBuilder) -> CacheKeyBuilder {
        match self {
            SharedPolicy::PerTenant { tenant_id } => builder
                .put("_sharing", "per-tenant")
                .put("_tenant", tenant_id),
            SharedPolicy::PublicImmutable => {
                builder.put("_sharing", "public-immutable")
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache io: {0}")]
    Io(#[from] std::io::Error),
    #[error("cache: {0}")]
    Other(String),
}

/// Minimal cache interface — put bytes, get bytes, check exists.
/// Workflow-specific metadata (file names, tree layout for a
/// `/target` cache, etc.) lives above this layer; this trait sees
/// opaque byte blobs.
#[async_trait]
pub trait Cache: Send + Sync {
    /// Store `value` under `key`. Overwriting is allowed; the key
    /// is already content-addressed so overwrites should be
    /// identical content.
    async fn put(&self, key: &CacheKey, value: &[u8]) -> Result<(), CacheError>;

    /// Retrieve bytes for `key`, or `Ok(None)` for a miss. Must
    /// not surface IO errors as misses — only genuinely-absent
    /// keys return `None`.
    async fn get(&self, key: &CacheKey) -> Result<Option<Vec<u8>>, CacheError>;

    /// Fast existence check.
    async fn contains(&self, key: &CacheKey) -> Result<bool, CacheError>;

    /// Delete an entry. Idempotent — removing a missing key is Ok.
    async fn delete(&self, key: &CacheKey) -> Result<(), CacheError>;
}

/// Local filesystem backend. One file per key under `root`.
pub struct LocalCache {
    root: PathBuf,
}

impl LocalCache {
    pub async fn open(root: PathBuf) -> Result<Self, CacheError> {
        tokio::fs::create_dir_all(&root).await?;
        tracing::debug!(root = %root.display(), "LocalCache opened");
        Ok(Self { root })
    }

    fn path_for(&self, key: &CacheKey) -> PathBuf {
        // Shard by first 2 chars of the hash to keep directories
        // from blowing up — basic file-tree sharding.
        let slug = key.as_str().replace(':', "_");
        let (prefix, _) = slug.split_at(slug.len().min(2));
        self.root.join(prefix).join(&slug)
    }
}

#[async_trait]
impl Cache for LocalCache {
    async fn put(&self, key: &CacheKey, value: &[u8]) -> Result<(), CacheError> {
        let path = self.path_for(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, value).await?;
        tracing::debug!(
            key = %key,
            bytes = value.len(),
            "cache put",
        );
        Ok(())
    }
    async fn get(&self, key: &CacheKey) -> Result<Option<Vec<u8>>, CacheError> {
        let path = self.path_for(key);
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                tracing::debug!(key = %key, "cache hit");
                Ok(Some(bytes))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::debug!(key = %key, "cache miss");
                Ok(None)
            }
            Err(e) => Err(CacheError::Io(e)),
        }
    }
    async fn contains(&self, key: &CacheKey) -> Result<bool, CacheError> {
        let path = self.path_for(key);
        match tokio::fs::try_exists(&path).await {
            Ok(b) => Ok(b),
            Err(e) => Err(CacheError::Io(e)),
        }
    }
    async fn delete(&self, key: &CacheKey) -> Result<(), CacheError> {
        let path = self.path_for(key);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CacheError::Io(e)),
        }
    }
}

/// Helper: build a cargo-registry cache key covering the §18
/// inputs. Not all inputs are known at the broker/cache layer —
/// this is a convenience for providers that have them.
pub fn cargo_registry_key(
    sharing: &SharedPolicy,
    rust_version: &str,
    target_triple: &str,
    cargo_lock_hash: &str,
) -> CacheKey {
    sharing
        .mix_into(
            CacheKeyBuilder::new()
                .put("kind", "cargo-registry")
                .put("rust_version", rust_version)
                .put("target_triple", target_triple)
                .put("cargo_lock_hash", cargo_lock_hash),
        )
        .build()
}

/// Helper: compiler-cache key per §18.
pub fn compiler_cache_key(
    sharing: &SharedPolicy,
    rust_version: &str,
    target_triple: &str,
    source_hash: &str,
    compile_flags_hash: &str,
) -> CacheKey {
    sharing
        .mix_into(
            CacheKeyBuilder::new()
                .put("kind", "compiler-cache")
                .put("rust_version", rust_version)
                .put("target_triple", target_triple)
                .put("source_hash", source_hash)
                .put("compile_flags_hash", compile_flags_hash),
        )
        .build()
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Convenience impl so paths can be stored under scratchpads
/// without creating directories if they don't exist yet.
pub fn ensure_dir_sync(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_sorts_inputs() {
        let k1 = CacheKeyBuilder::new()
            .put("a", "1")
            .put("b", "2")
            .build();
        let k2 = CacheKeyBuilder::new()
            .put("b", "2")
            .put("a", "1")
            .build();
        assert_eq!(k1, k2);
    }

    #[test]
    fn tenant_scoping_prevents_cross_tenant_hit() {
        let s1 = SharedPolicy::PerTenant {
            tenant_id: "t1".into(),
        };
        let s2 = SharedPolicy::PerTenant {
            tenant_id: "t2".into(),
        };
        let k1 = s1
            .mix_into(CacheKeyBuilder::new().put("kind", "x"))
            .build();
        let k2 = s2
            .mix_into(CacheKeyBuilder::new().put("kind", "x"))
            .build();
        assert_ne!(k1, k2);
    }

    #[test]
    fn public_immutable_shares_across_tenants() {
        let s = SharedPolicy::PublicImmutable;
        let k1 = s
            .clone()
            .mix_into(CacheKeyBuilder::new().put("kind", "y"))
            .build();
        let k2 = s
            .mix_into(CacheKeyBuilder::new().put("kind", "y"))
            .build();
        assert_eq!(k1, k2);
    }

    #[tokio::test]
    async fn put_get_contains_delete_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = LocalCache::open(tmp.path().to_path_buf()).await.unwrap();
        let key = CacheKey("sha256:deadbeef".into());
        assert!(!cache.contains(&key).await.unwrap());
        assert_eq!(cache.get(&key).await.unwrap(), None);
        cache.put(&key, b"payload").await.unwrap();
        assert!(cache.contains(&key).await.unwrap());
        assert_eq!(cache.get(&key).await.unwrap(), Some(b"payload".to_vec()));
        cache.delete(&key).await.unwrap();
        assert!(!cache.contains(&key).await.unwrap());
        // double-delete is idempotent
        cache.delete(&key).await.unwrap();
    }

    #[test]
    fn cargo_registry_key_covers_relevant_inputs() {
        let s = SharedPolicy::PublicImmutable;
        let k_1_84 = cargo_registry_key(&s, "1.84.0", "x86_64", "abc");
        let k_1_85 = cargo_registry_key(&s, "1.85.0", "x86_64", "abc");
        let k_diff_lock = cargo_registry_key(&s, "1.84.0", "x86_64", "def");
        assert_ne!(k_1_84, k_1_85);
        assert_ne!(k_1_84, k_diff_lock);
    }
}
