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
//! sidecar per adapter instance. That means:
//!
//! * Content bytes persist across process restarts (they land
//!   in the wasmos-artifact-cache backend).
//! * Emit-key lookups reset on restart. First `compose` call for
//!   a known plan repopulates the sidecar; subsequent calls hit
//!   the fast path.
//!
//! A future slice can back the emit-key sidecar with a small
//! filesystem sidecar (`<cache_root>/emit-keys/<hex>` files
//! carrying the associated digest) if callers need cross-boot
//! emit-key hits.

use std::collections::HashMap;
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
}

impl WasmosCacheAdapter {
    /// Wrap a `WritableSource` — typically an `FsCache` for
    /// cross-boot persistence or a `MemoryCache` for
    /// long-lived embedders.
    pub fn new(store: Arc<dyn WritableSource + Send + Sync>) -> Self {
        Self {
            store,
            emit_key_index: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Number of emit-key → digest mappings currently held in
    /// the in-memory sidecar. Diagnostic use — an operator can
    /// watch this to gauge how much cross-run cache warmth the
    /// process has accumulated.
    pub fn emit_key_index_len(&self) -> usize {
        self.emit_key_index.lock().unwrap().len()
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
        self.emit_key_index
            .lock()
            .unwrap()
            .get(emit_key)
            .cloned()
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
        if self.store.put(&d, &bytes).is_ok() {
            self.emit_key_index
                .lock()
                .unwrap()
                .insert(emit_key.to_vec(), digest.to_vec());
        }
    }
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
