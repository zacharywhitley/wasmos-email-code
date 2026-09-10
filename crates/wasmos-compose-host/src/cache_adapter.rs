//! Real `ArtifactCache` adapter backed by
//! [`wasmos_artifact_cache::WritableSource`].
//!
//! # Why a separate module
//!
//! The base `wasmos-compose-host` crate ships
//! [`crate::InMemoryArtifactCache`] as a test stand-in. That
//! stores everything in-process and dies with the guest boot;
//! production callers want composed artifacts to persist
//! across guest boots + across host restarts. Plugging
//! `wasmos-artifact-cache::FsCache` (filesystem CAS) or
//! `MemoryCache` here gives that.
//!
//! # Shape mapping
//!
//! `wasmos_artifact_cache::WritableSource` operates on
//! `Digest { algo, bytes }` values; the [`crate::ArtifactCache`]
//! trait on this crate takes raw `&[u8]` digests. The adapter
//! wraps every WritableSource call in a `Digest::sha256_of`
//! conversion. sys-compose plans currently only pin SHA-256
//! digests (`wasmos_compose::compose` uses that algorithm), so
//! the adapter hard-codes `DigestAlgo::Sha256` when
//! constructing Digest values from raw bytes.
//!
//! # Emit-key sidecar
//!
//! `wasmos-artifact-cache` is content-addressed by digest only —
//! it has no notion of the sys-compose "emit-key" (a stable
//! plan-inputs cache identity used by `check-cache`). This
//! adapter keeps the emit-key → digest map in a `Mutex<HashMap>`
//! sidecar per adapter instance. Two persistence tiers:
//!
//! * In-memory sidecar (default): first `compose` call for a
//!   known plan populates the map; subsequent calls in the same
//!   process hit the fast path; a restart resets the map.
//! * Filesystem sidecar (opt-in via
//!   [`WasmosCacheAdapter::with_emit_key_sidecar`]): each `put`
//!   also writes `<sidecar_root>/<emit-key-hex>` carrying the
//!   digest hex. `emit_key_lookup` reads that file on cache miss
//!   and repopulates the in-memory map, so check-cache hits
//!   survive process restarts.
//!
//! Content bytes always persist through the wasmos-artifact-cache
//! backend the adapter wraps (`FsCache` for cross-boot,
//! `MemoryCache` for process-life).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wasmos_artifact_cache::{Digest, DigestAlgo, WritableSource};

use crate::ArtifactCache;

/// Adapter that fronts a `wasmos_artifact_cache::WritableSource`
/// as the sys-compose `ArtifactCache` for
/// [`crate::HostSysComposeEmit`].
///
/// Owns:
///
/// * `store` — the real content-addressed backend
///   (`FsCache` for cross-boot persistence, `MemoryCache` for
///   long-lived embedders that don't want disk I/O).
/// * `emit_key_index` — in-memory emit-key → digest side-table.
///
/// Cheap to construct + clone (both members are `Arc`-wrapped).
///
/// # Example
///
/// ```ignore
/// use std::sync::Arc;
/// use wasmos_artifact_cache::FsCache;
/// use wasmos_compose_host::{HostSysComposeEmit, cache_adapter::WasmosCacheAdapter};
/// use wasmos_runtime_api::HostImports;
/// use std::collections::HashMap;
///
/// let store = Arc::new(FsCache::open("/var/lib/wasmos/cache")?);
/// let cache = WasmosCacheAdapter::new(store);
/// let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
/// let handler = HostSysComposeEmit::new(blobs, cache);
/// let imports = handler.install_on(HostImports::new());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct WasmosCacheAdapter {
    store: Arc<dyn WritableSource + Send + Sync>,
    emit_key_index: Arc<Mutex<HashMap<Vec<u8>, Vec<u8>>>>,
    /// Optional filesystem sidecar for cross-boot emit-key
    /// persistence. When set, `put()` writes each mapping to
    /// `<sidecar_root>/<emit-key-hex>` (containing the digest
    /// hex on one line); `emit_key_lookup()` reads that file
    /// back on cache miss and repopulates the in-memory
    /// HashMap.
    ///
    /// Absent = in-memory sidecar only (v0.1 behavior). Present
    /// = wasmos runtime restart preserves the check-cache fast
    /// path for previously-composed plans.
    emit_key_sidecar: Option<PathBuf>,
}

impl WasmosCacheAdapter {
    /// Wrap a `WritableSource` — typically an `FsCache` for
    /// cross-boot persistence or a `MemoryCache` for
    /// long-lived embedders. Emit-key sidecar is in-memory
    /// only; use [`Self::with_emit_key_sidecar`] for cross-boot
    /// emit-key persistence.
    pub fn new(store: Arc<dyn WritableSource + Send + Sync>) -> Self {
        Self {
            store,
            emit_key_index: Arc::new(Mutex::new(HashMap::new())),
            emit_key_sidecar: None,
        }
    }

    /// Enable a filesystem sidecar for cross-boot emit-key
    /// persistence. `sidecar_root` is created if it doesn't
    /// exist; each `put()` writes a
    /// `<sidecar_root>/<emit-key-hex>` file containing the
    /// digest hex, and `emit_key_lookup()` reads it back on
    /// cache miss.
    ///
    /// The store this adapter wraps handles content persistence
    /// (FsCache for cross-boot; MemoryCache for process-life);
    /// this method adds the same guarantee to the emit-key
    /// side-table so check-cache hits survive restarts.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` when `sidecar_root` can't be
    /// created (permission denied, parent doesn't exist, etc.).
    pub fn with_emit_key_sidecar(
        mut self,
        sidecar_root: impl Into<PathBuf>,
    ) -> Result<Self, std::io::Error> {
        let root = sidecar_root.into();
        std::fs::create_dir_all(&root)?;
        self.emit_key_sidecar = Some(root);
        Ok(self)
    }

    /// Number of emit-key → digest mappings currently held in
    /// the in-memory sidecar. Diagnostic use — an operator can
    /// watch this to gauge how much cross-run cache warmth the
    /// process has accumulated. Does NOT reflect the on-disk
    /// sidecar count (which grows/shrinks independently of the
    /// process-lifetime HashMap).
    pub fn emit_key_index_len(&self) -> usize {
        self.emit_key_index.lock().unwrap().len()
    }

    /// Path each emit-key sidecar entry lives at.
    fn sidecar_path(&self, emit_key: &[u8]) -> Option<PathBuf> {
        let root = self.emit_key_sidecar.as_ref()?;
        Some(root.join(hex::encode(emit_key)))
    }
}

impl ArtifactCache for WasmosCacheAdapter {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        // sys-compose plans always use SHA-256 (via
        // wasmos_compose::compose); construct the wasmos-side
        // Digest with that algorithm.
        let d = digest_from_raw(digest)?;
        self.store.fetch(&d).ok()
    }

    fn emit_key_lookup(&self, emit_key: &[u8]) -> Option<Vec<u8>> {
        // Fast path: in-memory HashMap.
        if let Some(digest) = self.emit_key_index.lock().unwrap().get(emit_key).cloned() {
            return Some(digest);
        }
        // Slow path: filesystem sidecar. On hit, repopulate the
        // in-memory map so subsequent lookups are fast.
        let path = self.sidecar_path(emit_key)?;
        let digest_hex = std::fs::read_to_string(&path).ok()?;
        let digest_hex = digest_hex.trim();
        // Validate hex + length before trusting the file — a
        // corrupt sidecar entry (partial write, disk swap,
        // out-of-band edit) shouldn't crash cache lookups. A
        // parse failure is treated as a miss, not an error.
        if digest_hex.len() != 64 {
            return None;
        }
        let digest = hex::decode(digest_hex).ok()?;
        self.emit_key_index
            .lock()
            .unwrap()
            .insert(emit_key.to_vec(), digest.clone());
        Some(digest)
    }

    fn put(&self, digest: &[u8], emit_key: &[u8], bytes: Vec<u8>) {
        // Best-effort: write the bytes via the backend (may fail
        // silently on a full disk — same graceful-degrade
        // discipline the wasmos-artifact-cache Composed chain
        // uses on populate-backwards). The emit-key sidecar
        // always populates on success.
        let Some(d) = digest_from_raw(digest) else {
            // Malformed digest — nothing to do. sys-compose never
            // produces one of these, so this branch is defensive
            // only.
            return;
        };
        if self.store.put(&d, &bytes).is_err() {
            return;
        }
        self.emit_key_index
            .lock()
            .unwrap()
            .insert(emit_key.to_vec(), digest.to_vec());
        // Sidecar write is best-effort — a full disk / permission
        // change / etc. should degrade to in-memory-only rather
        // than tear down the compose call.
        if let Some(path) = self.sidecar_path(emit_key) {
            let _ = write_sidecar_atomic(&path, digest);
        }
    }
}

/// Atomically write `digest_hex` to `path` — write to a `.tmp`
/// sibling + rename. Prevents a partial write from leaving a
/// corrupt hex string in the file if the process is killed
/// mid-write.
fn write_sidecar_atomic(path: &Path, digest: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let hex_digest = hex::encode(digest);
    std::fs::write(&tmp, hex_digest.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Construct a wasmos-side `Digest` from a raw 32-byte sha256
/// value. Returns `None` when the length doesn't match.
fn digest_from_raw(bytes: &[u8]) -> Option<Digest> {
    if bytes.len() != 32 {
        return None;
    }
    // Digest's only public constructor for arbitrary bytes is
    // parse("<algo>:<hex>"). sys-compose plans always use
    // SHA-256, so build the wire form + parse. Parse succeeds
    // for any 32-byte input; error path only fires on hex length
    // / non-hex, which our hex::encode above never produces.
    Digest::parse(&format!("sha256:{}", hex::encode(bytes))).ok()
}

// DigestAlgo re-export so downstream tests + doc examples don't
// need to depend on wasmos-artifact-cache directly to inspect a
// digest.
pub use wasmos_artifact_cache::DigestAlgo as ReexportedDigestAlgo;
const _: [(); 1] = [(); {
    // Compile-time assertion that DigestAlgo has a Sha256 variant
    // — if wasmos-artifact-cache renames or drops it, this
    // adapter needs a matching update.
    let _ = DigestAlgo::Sha256;
    1
}];

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_artifact_cache::MemoryCache;

    fn synthetic_bytes() -> Vec<u8> {
        b"synthetic composed bytes".to_vec()
    }

    fn synthetic_digest() -> Vec<u8> {
        Digest::sha256_of(&synthetic_bytes()).bytes().to_vec()
    }

    #[test]
    fn put_and_get_roundtrip_through_memory_cache() {
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store);

        let bytes = synthetic_bytes();
        let digest = synthetic_digest();
        let emit_key = b"synthetic-emit-key".to_vec();

        cache.put(&digest, &emit_key, bytes.clone());
        assert_eq!(cache.get(&digest), Some(bytes.clone()));
        assert_eq!(cache.emit_key_lookup(&emit_key), Some(digest));
    }

    #[test]
    fn get_returns_none_on_missing_digest() {
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store);
        let never_seen = vec![0u8; 32];
        assert_eq!(cache.get(&never_seen), None);
    }

    #[test]
    fn emit_key_lookup_returns_none_on_miss() {
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store);
        assert_eq!(cache.emit_key_lookup(b"no-such-key"), None);
    }

    #[test]
    fn digest_length_wrong_is_silent_no_op_on_put() {
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store);
        // Wrong length — put should be a silent no-op, get + emit-key
        // lookup should stay empty.
        cache.put(&[0u8; 16], b"key", synthetic_bytes());
        assert_eq!(cache.emit_key_lookup(b"key"), None);
        assert_eq!(cache.emit_key_index_len(), 0);
    }

    // ── Emit-key FS sidecar ──

    fn sidecar_test_root() -> tempfile::TempDir {
        tempfile::tempdir().expect("create tempdir")
    }

    #[test]
    fn with_emit_key_sidecar_creates_missing_dir() {
        let base = sidecar_test_root();
        let root = base.path().join("nested/dir/that/does/not/exist");
        assert!(!root.exists());
        let store = Arc::new(MemoryCache::new());
        let _cache = WasmosCacheAdapter::new(store)
            .with_emit_key_sidecar(&root)
            .expect("create sidecar");
        assert!(root.is_dir());
    }

    #[test]
    fn put_writes_sidecar_file_and_lookup_reads_it() {
        let base = sidecar_test_root();
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store)
            .with_emit_key_sidecar(base.path())
            .unwrap();

        let bytes = synthetic_bytes();
        let digest = synthetic_digest();
        let emit_key = b"emit-key-sidecar-test".to_vec();

        cache.put(&digest, &emit_key, bytes.clone());

        // The sidecar file exists at <root>/<emit-key-hex>.
        let sidecar_path = base.path().join(hex::encode(&emit_key));
        assert!(
            sidecar_path.is_file(),
            "sidecar file missing at {sidecar_path:?}"
        );

        // Its contents are the digest hex.
        let file_content = std::fs::read_to_string(&sidecar_path).unwrap();
        assert_eq!(file_content, hex::encode(&digest));
    }

    #[test]
    fn lookup_repopulates_in_memory_map_from_sidecar_after_restart() {
        // Simulates a wasmos restart: put on adapter A, drop A,
        // create B pointing at the same sidecar dir, lookup on
        // B should hit via the sidecar (in-memory HashMap starts
        // empty on B).
        let base = sidecar_test_root();

        let store_a = Arc::new(MemoryCache::new());
        {
            let a = WasmosCacheAdapter::new(store_a)
                .with_emit_key_sidecar(base.path())
                .unwrap();
            let bytes = synthetic_bytes();
            let digest = synthetic_digest();
            a.put(&digest, b"restart-key", bytes);
        }
        // A is dropped. B mimics a wasmos restart.
        let store_b = Arc::new(MemoryCache::new());
        let b = WasmosCacheAdapter::new(store_b)
            .with_emit_key_sidecar(base.path())
            .unwrap();
        // In-memory map starts empty.
        assert_eq!(b.emit_key_index_len(), 0);

        // Lookup by emit-key. Sidecar hit repopulates the map.
        let out = b.emit_key_lookup(b"restart-key");
        assert_eq!(out, Some(synthetic_digest()));
        assert_eq!(b.emit_key_index_len(), 1);

        // A second lookup goes through the in-memory fast path.
        // Delete the sidecar file to prove it doesn't re-read.
        std::fs::remove_file(base.path().join(hex::encode(b"restart-key"))).unwrap();
        assert_eq!(b.emit_key_lookup(b"restart-key"), Some(synthetic_digest()));
    }

    #[test]
    fn lookup_returns_none_when_sidecar_missing_and_hashmap_empty() {
        let base = sidecar_test_root();
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store)
            .with_emit_key_sidecar(base.path())
            .unwrap();
        assert_eq!(cache.emit_key_lookup(b"nothing-here"), None);
    }

    #[test]
    fn lookup_ignores_corrupt_sidecar_file() {
        let base = sidecar_test_root();
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store)
            .with_emit_key_sidecar(base.path())
            .unwrap();
        // Plant a corrupt sidecar file (non-hex garbage).
        let emit_key = b"corrupt-key".to_vec();
        std::fs::write(
            base.path().join(hex::encode(&emit_key)),
            b"this is not a hex digest",
        )
        .unwrap();
        // Lookup treats the parse failure as a miss.
        assert_eq!(cache.emit_key_lookup(&emit_key), None);
    }

    #[test]
    fn lookup_ignores_short_hex_sidecar_file() {
        let base = sidecar_test_root();
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store)
            .with_emit_key_sidecar(base.path())
            .unwrap();
        let emit_key = b"short-key".to_vec();
        // Valid hex but wrong length — treated as a miss.
        std::fs::write(base.path().join(hex::encode(&emit_key)), "deadbeef").unwrap();
        assert_eq!(cache.emit_key_lookup(&emit_key), None);
    }

    #[test]
    fn sidecar_writes_are_atomic_via_rename() {
        // Prove the atomic-rename write pattern by inspecting
        // the sidecar dir mid-put would only ever see the final
        // file (never a partial `.tmp`). Since the test can't
        // race actual writes, we assert that no `.tmp` file
        // lingers after a completed put.
        let base = sidecar_test_root();
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store)
            .with_emit_key_sidecar(base.path())
            .unwrap();
        cache.put(&synthetic_digest(), b"atomic-check", synthetic_bytes());
        for entry in std::fs::read_dir(base.path()).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            assert!(
                !name_str.ends_with(".tmp"),
                "leftover .tmp file: {name_str}"
            );
        }
    }

    #[test]
    fn multiple_puts_populate_emit_key_index() {
        let store = Arc::new(MemoryCache::new());
        let cache = WasmosCacheAdapter::new(store);
        for i in 0..5u8 {
            let mut bytes = synthetic_bytes();
            bytes.push(i);
            let digest = Digest::sha256_of(&bytes).bytes().to_vec();
            let emit_key = vec![i; 32];
            cache.put(&digest, &emit_key, bytes);
        }
        assert_eq!(cache.emit_key_index_len(), 5);
    }
}
