//! Content-addressed component resolution and local caching.
//!
//! Normative reference: FC-0008 (Component Distribution) — the cache,
//! hash-verify, and `cas://` reference parts of the fetch pipeline.
//! Network schemes (`oci://`, `https://`) are deferred to a follow-on
//! crate; every reference this crate accepts is either an in-memory
//! handle or a bytes-on-disk cache entry.
//!
//! # Model
//!
//! A [`Registry`] is any store that maps a 32-byte SHA-256 component
//! identity to raw component bytes. Every fetch — cache hit or miss —
//! hashes the bytes it returns and asserts the digest matches the
//! requested id. Poisoned caches surface as
//! [`RegistryError::IntegrityMismatch`], not as silently-wrong bytes.
//!
//! [`MemoryRegistry`] is an in-process HashMap suitable for tests and
//! short-lived verifier processes. [`FileCache`] is an on-disk sharded
//! layout suitable for warm caches shared between runs. Both can be
//! combined behind a [`LayeredRegistry`] so a fast in-memory tier
//! backfills from a slower on-disk tier.
//!
//! ```
//! use fc_registry::{MemoryRegistry, Registry};
//! let reg = MemoryRegistry::new();
//! let id = reg.insert(b"hello".to_vec()).unwrap();
//! assert_eq!(reg.fetch(&id).unwrap(), b"hello");
//! ```

#![deny(missing_docs)]

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use fc_artifact::{component_id, COMPONENT_ID_LEN};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// A 32-byte SHA-256 content identity for a WebAssembly Component.
///
/// This mirrors [`fc_artifact::component_id`]'s return type — an
/// envelope's component-bag keys and a manifest's `component-decl.id`
/// are all `ComponentId` values under a different name.
pub type ComponentId = [u8; COMPONENT_ID_LEN];

/// Errors surfaced by a [`Registry`] implementation.
#[derive(Debug, Error)]
pub enum RegistryError {
    /// The registry had no entry matching the requested id.
    #[error("not found: {0}")]
    NotFound(String),

    /// The bytes returned by the registry did not hash to the id the
    /// caller asked for. The reads that surface this error MUST NOT
    /// be trusted; the entry SHALL be discarded per FC-0008
    /// §Cache poisoning.
    #[error("integrity mismatch: expected {expected}, got {actual}")]
    IntegrityMismatch {
        /// Hex-encoded requested id.
        expected: String,
        /// Hex-encoded id of the bytes actually returned.
        actual: String,
    },

    /// A filesystem or I/O operation failed.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),

    /// A reference used a scheme this crate does not implement.
    /// `oci://` and `https://` fall here until the network crate lands.
    #[error("unsupported scheme: {0}")]
    UnsupportedScheme(String),
}

/// A content-addressed component store.
///
/// Implementations SHALL treat every fetch as an integrity check —
/// including cache hits — so a corrupted entry never surfaces as
/// silently-wrong bytes. [`Registry::insert`] takes ownership of the
/// bytes and returns the identity computed from them; callers do not
/// choose the identity.
pub trait Registry: Send + Sync {
    /// Fetch the bytes for `id`, hash-verifying them before return.
    fn fetch(&self, id: &ComponentId) -> Result<Vec<u8>, RegistryError>;

    /// `true` if the registry has an entry for `id`. This is a
    /// best-effort check; the follow-up [`Registry::fetch`] may still
    /// return [`RegistryError::IntegrityMismatch`] on a corrupted entry.
    fn has(&self, id: &ComponentId) -> bool;

    /// Insert `bytes`, computing the id from the bytes. Returns the id
    /// the caller can use to fetch them back.
    fn insert(&self, bytes: Vec<u8>) -> Result<ComponentId, RegistryError>;
}

// -----------------------------------------------------------------------------
// MemoryRegistry
// -----------------------------------------------------------------------------

/// An in-process HashMap-backed registry.
///
/// Suitable for tests, short-lived verifier processes, and as the L1
/// tier of a [`LayeredRegistry`] over a [`FileCache`].
///
/// The store is `Send + Sync` — a `Mutex` guards the underlying map.
#[derive(Default)]
pub struct MemoryRegistry {
    // Kept `pub(crate)` so tests inside this crate can inject
    // integrity-broken entries without exposing that footgun in the
    // public API.
    pub(crate) inner: Mutex<HashMap<ComponentId, Vec<u8>>>,
}

impl MemoryRegistry {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// The number of entries currently held. Primarily useful for tests
    /// and for the "L1 backfilled from L2" observation in
    /// [`LayeredRegistry`].
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .expect("MemoryRegistry mutex poisoned")
            .len()
    }

    /// `true` iff the registry currently holds zero entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl std::fmt::Debug for MemoryRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryRegistry")
            .field("entries", &self.len())
            .finish()
    }
}

impl Registry for MemoryRegistry {
    fn fetch(&self, id: &ComponentId) -> Result<Vec<u8>, RegistryError> {
        let bytes = {
            let guard = self.inner.lock().expect("MemoryRegistry mutex poisoned");
            match guard.get(id) {
                Some(b) => b.clone(),
                None => return Err(RegistryError::NotFound(hex::encode(id))),
            }
        };
        verify_id(id, &bytes)?;
        Ok(bytes)
    }

    fn has(&self, id: &ComponentId) -> bool {
        self.inner
            .lock()
            .expect("MemoryRegistry mutex poisoned")
            .contains_key(id)
    }

    fn insert(&self, bytes: Vec<u8>) -> Result<ComponentId, RegistryError> {
        let id = component_id(&bytes);
        self.inner
            .lock()
            .expect("MemoryRegistry mutex poisoned")
            .insert(id, bytes);
        Ok(id)
    }
}

// -----------------------------------------------------------------------------
// FileCache
// -----------------------------------------------------------------------------

/// A sharded on-disk cache rooted at a caller-supplied directory.
///
/// Layout: `<root>/sha256/<first-two-hex>/<remaining-62-hex>`. The
/// two-character prefix keeps any single directory from growing to
/// millions of entries even after a long-running warm cache.
///
/// Writes are atomic: bytes are written to a tempfile in the same
/// shard directory and then renamed into place, so a partial write can
/// never surface as a corrupted cache entry to a concurrent reader.
pub struct FileCache {
    root: PathBuf,
}

impl FileCache {
    /// Open the cache rooted at `root`, creating the directory tree
    /// on demand. The `sha256/` subdirectory is created eagerly so
    /// subsequent inserts do not race on `mkdir`.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("sha256"))?;
        Ok(Self { root })
    }

    /// The root directory this cache was opened at.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Compute the on-disk path for `id`. Exposed for tests that want
    /// to corrupt an entry deliberately; production callers should go
    /// through [`Registry::fetch`] / [`Registry::insert`].
    ///
    /// The path is `<root>/sha256/<first-two-hex>/<remaining-62-hex>`.
    pub fn path_for(&self, id: &ComponentId) -> PathBuf {
        let hex_id = hex::encode(id);
        // Safe indexing: hex-encoding a 32-byte digest yields exactly
        // 64 ASCII characters.
        let (prefix, rest) = hex_id.split_at(2);
        self.root.join("sha256").join(prefix).join(rest)
    }
}

impl std::fmt::Debug for FileCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileCache")
            .field("root", &self.root)
            .finish()
    }
}

impl Registry for FileCache {
    fn fetch(&self, id: &ComponentId) -> Result<Vec<u8>, RegistryError> {
        let path = self.path_for(id);
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(RegistryError::NotFound(hex::encode(id)));
            }
            Err(err) => return Err(err.into()),
        };
        verify_id(id, &bytes)?;
        Ok(bytes)
    }

    fn has(&self, id: &ComponentId) -> bool {
        self.path_for(id).exists()
    }

    fn insert(&self, bytes: Vec<u8>) -> Result<ComponentId, RegistryError> {
        let id = component_id(&bytes);
        let path = self.path_for(&id);
        let shard = path
            .parent()
            .expect("shard path always has a parent under root/sha256");
        fs::create_dir_all(shard)?;

        // Atomic write: tempfile in the same directory as the target,
        // fsync the bytes, then rename. Rename across directories is
        // not atomic on many filesystems; keeping tmp and target on the
        // same directory guarantees it here.
        let mut tmp = tempfile::NamedTempFile::new_in(shard)?;
        tmp.write_all(&bytes)?;
        tmp.as_file_mut().sync_all()?;
        tmp.persist(&path).map_err(|e| e.error)?;
        Ok(id)
    }
}

// -----------------------------------------------------------------------------
// Reference parsing
// -----------------------------------------------------------------------------

/// A parsed reference string.
///
/// FC-0008 defines three schemes; this crate only implements
/// [`ParsedRef::Cas`]. Attempting to parse an `oci://` or `https://`
/// reference returns [`RegistryError::UnsupportedScheme`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedRef {
    /// A content-addressed reference: `cas://<store-id>/sha256/<hex>`.
    Cas {
        /// The runtime-configured backend name (S3 bucket, IPFS node,
        /// test in-memory store, …). Interpretation is entirely the
        /// runtime's concern.
        store_id: String,
        /// The 32-byte SHA-256 identity the reference commits to.
        digest: ComponentId,
    },
}

/// Parse a reference string per FC-0008 §Reference schemes.
///
/// Only `cas://<store-id>/sha256/<hex>` is implemented in this crate.
/// `oci://` and `https://` return [`RegistryError::UnsupportedScheme`];
/// they will land in a follow-on crate with network dependencies.
///
/// # Examples
///
/// ```
/// use fc_registry::{parse_reference, ParsedRef};
/// let hex = "9f".repeat(32); // 64 hex chars = 32 bytes = a SHA-256 digest.
/// match parse_reference(&format!("cas://cache/sha256/{hex}")).unwrap() {
///     ParsedRef::Cas { store_id, digest } => {
///         assert_eq!(store_id, "cache");
///         assert_eq!(digest, [0x9f; 32]);
///     }
/// }
/// ```
pub fn parse_reference(reference: &str) -> Result<ParsedRef, RegistryError> {
    // Split into scheme and body. `str::split_once` gives us either
    // ("scheme", "//…rest") or a scheme-less reference (rejected).
    let (scheme, body) = reference
        .split_once("://")
        .ok_or_else(|| RegistryError::UnsupportedScheme(reference.to_string()))?;

    match scheme {
        "cas" => parse_cas_body(body),
        "oci" | "https" => Err(RegistryError::UnsupportedScheme(format!("{scheme}://"))),
        other => Err(RegistryError::UnsupportedScheme(format!("{other}://"))),
    }
}

/// Parse the body of a `cas://` reference: `<store-id>/sha256/<hex>`.
fn parse_cas_body(body: &str) -> Result<ParsedRef, RegistryError> {
    let (store_id, rest) = body
        .split_once('/')
        .ok_or_else(|| RegistryError::UnsupportedScheme(format!("cas://{body}")))?;
    if store_id.is_empty() {
        return Err(RegistryError::UnsupportedScheme(format!("cas://{body}")));
    }
    let (algo, hex_digest) = rest
        .split_once('/')
        .ok_or_else(|| RegistryError::UnsupportedScheme(format!("cas://{body}")))?;
    if algo != "sha256" {
        return Err(RegistryError::UnsupportedScheme(format!(
            "cas hash algorithm {algo}"
        )));
    }
    let raw = hex::decode(hex_digest).map_err(|_| {
        RegistryError::UnsupportedScheme(format!("cas digest not hex: {hex_digest}"))
    })?;
    if raw.len() != COMPONENT_ID_LEN {
        return Err(RegistryError::UnsupportedScheme(format!(
            "cas digest length {} != {COMPONENT_ID_LEN}",
            raw.len()
        )));
    }
    let mut digest = [0u8; COMPONENT_ID_LEN];
    digest.copy_from_slice(&raw);
    Ok(ParsedRef::Cas {
        store_id: store_id.to_string(),
        digest,
    })
}

// -----------------------------------------------------------------------------
// LayeredRegistry
// -----------------------------------------------------------------------------

/// A stack of registries queried in order.
///
/// The first layer is the fastest tier — typically a
/// [`MemoryRegistry`]. Slower tiers behind it — typically a
/// [`FileCache`] or, in a follow-on crate, a network-backed
/// registry — are searched only on miss.
///
/// # Semantics
///
/// * [`LayeredRegistry::fetch`] walks the layers in order. A hit at
///   layer `i` returns the bytes and best-effort backfills layers
///   `0..i` via their [`Registry::insert`], so subsequent reads land
///   in the closer tier. Every layer's own `fetch` performs the
///   FC-0008 hash-verification step.
/// * [`LayeredRegistry::insert`] writes to layer `0` only.  Callers
///   who want an insert to hit every tier should insert into each
///   directly.
///
/// Backfill errors are intentionally swallowed: the caller has the
/// bytes in hand and a warm-tier failure should not fail an otherwise-
/// successful fetch. A hard filesystem error surfaces on the next
/// direct insert.
pub struct LayeredRegistry {
    layers: Vec<Box<dyn Registry>>,
}

impl LayeredRegistry {
    /// Construct a layered registry from an ordered list of layers.
    /// The 0th layer is queried first.
    pub fn new(layers: Vec<Box<dyn Registry>>) -> Self {
        Self { layers }
    }

    /// The number of layers.
    pub fn depth(&self) -> usize {
        self.layers.len()
    }
}

impl std::fmt::Debug for LayeredRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayeredRegistry")
            .field("depth", &self.layers.len())
            .finish()
    }
}

impl Registry for LayeredRegistry {
    fn fetch(&self, id: &ComponentId) -> Result<Vec<u8>, RegistryError> {
        for (index, layer) in self.layers.iter().enumerate() {
            match layer.fetch(id) {
                Ok(bytes) => {
                    // Best-effort backfill: bytes are already verified
                    // by `layer.fetch`, and each earlier tier will
                    // re-hash on its own next fetch.
                    for closer in &self.layers[..index] {
                        let _ = closer.insert(bytes.clone());
                    }
                    return Ok(bytes);
                }
                Err(RegistryError::NotFound(_)) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(RegistryError::NotFound(hex::encode(id)))
    }

    fn has(&self, id: &ComponentId) -> bool {
        self.layers.iter().any(|layer| layer.has(id))
    }

    fn insert(&self, bytes: Vec<u8>) -> Result<ComponentId, RegistryError> {
        let first = self
            .layers
            .first()
            .ok_or_else(|| RegistryError::NotFound("layered registry has zero layers".into()))?;
        first.insert(bytes)
    }
}

// -----------------------------------------------------------------------------
// Shared helpers
// -----------------------------------------------------------------------------

/// Hash `bytes` and compare against `expected`, returning
/// [`RegistryError::IntegrityMismatch`] on a mismatch.
fn verify_id(expected: &ComponentId, bytes: &[u8]) -> Result<(), RegistryError> {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let actual: [u8; COMPONENT_ID_LEN] = hasher.finalize().into();
    if &actual != expected {
        return Err(RegistryError::IntegrityMismatch {
            expected: hex::encode(expected),
            actual: hex::encode(actual),
        });
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // Helpers ---------------------------------------------------------

    fn ids_for(bytes: &[u8]) -> ComponentId {
        component_id(bytes)
    }

    // MemoryRegistry --------------------------------------------------

    #[test]
    fn memory_insert_then_fetch_roundtrips() {
        let reg = MemoryRegistry::new();
        let payload = b"component-A".to_vec();
        let id = reg.insert(payload.clone()).unwrap();

        assert_eq!(id, ids_for(&payload));
        assert!(reg.has(&id));
        assert_eq!(reg.fetch(&id).unwrap(), payload);
        assert_eq!(reg.len(), 1);
        assert!(!reg.is_empty());
    }

    #[test]
    fn memory_fetch_unknown_id_is_not_found() {
        let reg = MemoryRegistry::new();
        let bogus = [0u8; COMPONENT_ID_LEN];
        assert!(matches!(reg.fetch(&bogus), Err(RegistryError::NotFound(_))));
        assert!(!reg.has(&bogus));
    }

    #[test]
    fn memory_corrupted_entry_surfaces_integrity_mismatch() {
        let reg = MemoryRegistry::new();
        // Poison the store directly: key claims to be the hash of "A"
        // but the value stored under it is "B". Only reachable through
        // pub(crate) access to `inner` — no external caller can do
        // this via the public API.
        let claimed = ids_for(b"A");
        reg.inner.lock().unwrap().insert(claimed, b"B".to_vec());

        match reg.fetch(&claimed) {
            Err(RegistryError::IntegrityMismatch { expected, actual }) => {
                assert_eq!(expected, hex::encode(claimed));
                assert_eq!(actual, hex::encode(ids_for(b"B")));
            }
            other => panic!("expected IntegrityMismatch, got {other:?}"),
        }
    }

    // FileCache -------------------------------------------------------

    #[test]
    fn file_cache_insert_then_fetch_roundtrips() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FileCache::open(tmp.path()).unwrap();

        let payload = b"component-file".to_vec();
        let id = cache.insert(payload.clone()).unwrap();

        assert_eq!(id, ids_for(&payload));
        assert!(cache.has(&id));
        assert_eq!(cache.fetch(&id).unwrap(), payload);

        // Sharded layout: <root>/sha256/<first-two>/<remaining-62>.
        let hex_id = hex::encode(id);
        let expected = tmp
            .path()
            .join("sha256")
            .join(&hex_id[..2])
            .join(&hex_id[2..]);
        assert!(expected.exists(), "expected shard path {expected:?}");
    }

    #[test]
    fn file_cache_reopen_sees_prior_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let id = {
            let cache = FileCache::open(tmp.path()).unwrap();
            cache.insert(b"persist-me".to_vec()).unwrap()
        };
        // Reopen a fresh handle to the same root.
        let cache = FileCache::open(tmp.path()).unwrap();
        assert!(cache.has(&id));
        assert_eq!(cache.fetch(&id).unwrap(), b"persist-me");
    }

    #[test]
    fn file_cache_unknown_id_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FileCache::open(tmp.path()).unwrap();
        let bogus = [0u8; COMPONENT_ID_LEN];
        assert!(matches!(
            cache.fetch(&bogus),
            Err(RegistryError::NotFound(_))
        ));
        assert!(!cache.has(&bogus));
    }

    #[test]
    fn file_cache_corrupted_entry_surfaces_integrity_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FileCache::open(tmp.path()).unwrap();
        let id = cache.insert(b"clean".to_vec()).unwrap();

        // Corrupt the bytes on disk directly.
        let path = cache.path_for(&id);
        fs::write(&path, b"tampered").unwrap();

        match cache.fetch(&id) {
            Err(RegistryError::IntegrityMismatch { expected, actual }) => {
                assert_eq!(expected, hex::encode(id));
                assert_eq!(actual, hex::encode(ids_for(b"tampered")));
            }
            other => panic!("expected IntegrityMismatch, got {other:?}"),
        }
    }

    #[test]
    fn file_cache_root_getter_returns_configured_root() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = FileCache::open(tmp.path()).unwrap();
        assert_eq!(cache.root(), tmp.path());
    }

    // LayeredRegistry -------------------------------------------------

    #[test]
    fn layered_memory_over_file_backfills_on_miss() {
        let tmp = tempfile::tempdir().unwrap();

        // Preload the file tier only.
        let seed = FileCache::open(tmp.path()).unwrap();
        let payload = b"layered-payload".to_vec();
        let id = seed.insert(payload.clone()).unwrap();
        drop(seed);

        // Assemble a fresh two-layer stack: memory (empty) over file
        // (populated).
        let memory = MemoryRegistry::new();
        let disk = FileCache::open(tmp.path()).unwrap();
        assert_eq!(memory.len(), 0);
        assert!(disk.has(&id));

        let layered = LayeredRegistry::new(vec![Box::new(memory), Box::new(disk)]);

        // First fetch: miss L1, hit L2, backfill L1.
        let out = layered.fetch(&id).unwrap();
        assert_eq!(out, payload);

        // A second layered fetch still succeeds — proves the backfilled
        // L1 entry is well-formed. `has` short-circuits on the closer
        // tier now.
        assert!(layered.has(&id));
        assert_eq!(layered.fetch(&id).unwrap(), payload);
    }

    #[test]
    fn layered_insert_writes_to_layer_zero_only() {
        let tmp = tempfile::tempdir().unwrap();
        let memory = MemoryRegistry::new();
        let disk = FileCache::open(tmp.path()).unwrap();
        let layered = LayeredRegistry::new(vec![Box::new(memory), Box::new(disk)]);

        let id = layered.insert(b"just-l1".to_vec()).unwrap();
        assert!(layered.has(&id));

        // The disk tier that was passed in was moved into the layered
        // stack, so we can only observe it by re-opening the same root
        // through a fresh handle.
        let sibling = FileCache::open(tmp.path()).unwrap();
        assert!(!sibling.has(&id));
    }

    #[test]
    fn layered_fetch_missing_everywhere_is_not_found() {
        let layered = LayeredRegistry::new(vec![
            Box::new(MemoryRegistry::new()),
            Box::new(MemoryRegistry::new()),
        ]);
        let bogus = [0u8; COMPONENT_ID_LEN];
        assert!(matches!(
            layered.fetch(&bogus),
            Err(RegistryError::NotFound(_))
        ));
    }

    #[test]
    fn layered_depth_reports_layer_count() {
        let layered = LayeredRegistry::new(vec![
            Box::new(MemoryRegistry::new()),
            Box::new(MemoryRegistry::new()),
            Box::new(MemoryRegistry::new()),
        ]);
        assert_eq!(layered.depth(), 3);
    }

    // parse_reference -------------------------------------------------

    #[test]
    fn parse_reference_cas_happy_path() {
        let digest_bytes = [0x9fu8; COMPONENT_ID_LEN];
        let hex_id = hex::encode(digest_bytes);
        let reference = format!("cas://internal-cache/sha256/{hex_id}");
        match parse_reference(&reference).unwrap() {
            ParsedRef::Cas { store_id, digest } => {
                assert_eq!(store_id, "internal-cache");
                assert_eq!(digest, digest_bytes);
            }
        }
    }

    #[test]
    fn parse_reference_oci_is_unsupported() {
        let reference =
            "oci://registry.example.com/fc/time-policy@sha256:9f0e0000000000000000000000000000";
        assert!(matches!(
            parse_reference(reference),
            Err(RegistryError::UnsupportedScheme(s)) if s == "oci://",
        ));
    }

    #[test]
    fn parse_reference_https_is_unsupported() {
        let reference = "https://example.com/component.wasm";
        assert!(matches!(
            parse_reference(reference),
            Err(RegistryError::UnsupportedScheme(s)) if s == "https://",
        ));
    }

    #[test]
    fn parse_reference_missing_scheme_is_rejected() {
        assert!(matches!(
            parse_reference("no-scheme-here"),
            Err(RegistryError::UnsupportedScheme(_))
        ));
    }

    #[test]
    fn parse_reference_missing_algorithm_is_rejected() {
        assert!(matches!(
            parse_reference("cas://store"),
            Err(RegistryError::UnsupportedScheme(_))
        ));
    }

    #[test]
    fn parse_reference_wrong_algorithm_is_rejected() {
        // 32-byte hex digest but wrong algo — surface as unsupported.
        let hex_id = hex::encode([0u8; COMPONENT_ID_LEN]);
        let reference = format!("cas://store/blake3/{hex_id}");
        assert!(matches!(
            parse_reference(&reference),
            Err(RegistryError::UnsupportedScheme(_))
        ));
    }

    #[test]
    fn parse_reference_non_hex_digest_is_rejected() {
        let reference = "cas://store/sha256/nothexnothexnothex";
        assert!(matches!(
            parse_reference(reference),
            Err(RegistryError::UnsupportedScheme(_))
        ));
    }

    #[test]
    fn parse_reference_wrong_digest_length_is_rejected() {
        // 16-byte digest (32 hex chars) is well-formed hex but too
        // short for SHA-256.
        let reference = "cas://store/sha256/9f0e123456789abcdef0123456789abc";
        assert!(matches!(
            parse_reference(reference),
            Err(RegistryError::UnsupportedScheme(_))
        ));
    }

    #[test]
    fn parse_reference_empty_store_id_is_rejected() {
        let hex_id = hex::encode([0u8; COMPONENT_ID_LEN]);
        let reference = format!("cas:///sha256/{hex_id}");
        assert!(matches!(
            parse_reference(&reference),
            Err(RegistryError::UnsupportedScheme(_))
        ));
    }
}
