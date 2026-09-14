//! `wasmos-blob-store` — in-memory reference implementation of the
//! `wasmos:blob-store` WIT ABI.
//!
//! Peer to `wasmos-dataset-duckdb` at the runtime tier — where that
//! crate owns the Rust-side counterpart to `wasmos:dataset/dataset`,
//! this crate owns the Rust-side counterpart to
//! `wasmos:blob-store/blob-store` plus a working in-memory provider
//! ([`InMemoryBlobStore`]).
//!
//! # Central position
//!
//! Phase-1 through Phase-3 shipped a portable dataset ABI
//! (`wasmos:dataset/dataset`) — SQL over rows. That interface is
//! deliberately silent on binaries. `wasmos:blob-store/blob-store`
//! is the peer surface for that shape — key-addressable,
//! content-typed, size-metadata-carrying, and portable across every
//! backend a deployment might swap in.
//!
//! This crate is the reference implementation — a small, honest
//! `Arc<Mutex<HashMap>>` byte store that satisfies the [`BlobStore`]
//! trait. Real consumers of the ABI plug in their own provider
//! (a filesystem-backed impl reading + writing files, an S3-shaped
//! adapter for `s3` / `r2` / `gcs`, a Zenoh-fronted distributed
//! store). Each future backend is its own crate; each satisfies the
//! same trait.
//!
//! # What ships in v0.1.0
//!
//! - **[`BlobMetadata`]** — Rust mirror of the WIT record. Field-for-
//!   field 1:1 with the wire shape.
//! - **[`PutRequest`]** — Rust mirror of the WIT record.
//! - **[`BlobStoreError`]** — Rust mirror of the WIT variant. Every
//!   arm of the WIT enum has a variant here.
//! - **[`BlobStore`]** — the trait every provider satisfies. Six
//!   methods, mirroring the WIT verbs: `put`, `put_strict`, `get`,
//!   `head`, `delete`, `list`.
//! - **[`InMemoryBlobStore`]** — the reference provider. Constructor
//!   default has no size limit; [`InMemoryBlobStore::with_max_blob_size`]
//!   configures a per-blob byte cap so tests + examples can exercise
//!   the `StorageFull` path.
//!
//! # What does NOT ship in v0.1.0
//!
//! - **Filesystem or S3-shaped backends.** Each is a sibling crate
//!   landing separately; each satisfies the same trait.
//! - **Async.** The reference impl is fully synchronous — no
//!   dependency on `tokio` / `async-trait` / `futures`. A backend
//!   whose I/O demands async (filesystem, S3) lands with its own
//!   async trait (or wraps the sync trait via `spawn_blocking`).
//! - **Streaming.** `bytes` is `Vec<u8>` — the payload materialises
//!   on both sides of every call. A streaming surface is a Phase-4
//!   revision; the six verbs stay portable across it.
//! - **Object versioning.** One key = one blob. `put` overwrites;
//!   the overwritten bytes are gone.
//! - **Authorization.** The reference trusts its caller — a wrapping
//!   provider integrated with D-016 / D-017 layers policy on top.

#![deny(rust_2018_idioms)]

pub mod error;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub use error::{BlobStoreError, Result};

/// The maximum UTF-8 byte length of a valid key. Anything longer is
/// rejected with [`BlobStoreError::InvalidKey`]. Matches the "≤1024
/// bytes" clause in the WIT docstring on `type key = string;`.
pub const MAX_KEY_BYTES: usize = 1024;

/// Metadata describing one stored blob. Mirrors the WIT record
/// `wasmos:blob-store/blob-store#blob-metadata`. Field names track
/// the WIT record's; WIT kebab-case → Rust snake_case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMetadata {
    /// The key this blob is stored under.
    pub key: String,
    /// Caller-supplied MIME type, echoed back on read. The store
    /// does NOT sniff MIME types — a caller who wants sniffing does
    /// it themselves before `put`.
    pub content_type: Option<String>,
    /// Number of bytes in the stored payload.
    pub byte_length: u64,
    /// Epoch-millis timestamp at which this blob was first created.
    /// Stable across subsequent `put` calls that overwrite the same
    /// key.
    pub created_at_ms: u64,
    /// Epoch-millis timestamp of the most recent write that touched
    /// this blob. A freshly-created blob has
    /// `updated_at_ms == created_at_ms`; a `put` that overwrites an
    /// existing blob bumps `updated_at_ms` while keeping
    /// `created_at_ms` stable.
    pub updated_at_ms: u64,
}

/// Payload for `put` / `put_strict`. Mirrors the WIT record
/// `wasmos:blob-store/blob-store#put-request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutRequest {
    /// Key to store `bytes` under. Must satisfy the key format
    /// contract (non-empty, ≤1024 bytes UTF-8, no NUL); a violation
    /// surfaces as [`BlobStoreError::InvalidKey`].
    pub key: String,
    /// Bytes to store. Empty is legal (a zero-byte blob is a valid
    /// entity — some upload flows create a placeholder then a
    /// subsequent `put` fills it).
    pub bytes: Vec<u8>,
    /// Optional MIME type. Not sniffed by the store — echoed back
    /// on read.
    pub content_type: Option<String>,
}

/// Rust-side counterpart to `wasmos:blob-store/blob-store`. Six
/// verbs, all synchronous. Every backend (in-memory reference here,
/// filesystem + S3 as follow-up crates) implements this trait.
///
/// Trait is `Send + Sync` so a caller can share one implementation
/// across threads (the in-memory reference uses `Arc<Mutex<...>>`
/// internally to make this cheap).
pub trait BlobStore: Send + Sync {
    /// Store `request.bytes` under `request.key`. Creates on
    /// absence; overwrites on presence. Returns the resulting
    /// metadata (with `content_type` echoed, `byte_length` matching
    /// the payload, and timestamps updated per the docstrings on
    /// [`BlobMetadata`]).
    ///
    /// `put` NEVER surfaces `NotFound` — the whole point is to
    /// create on absence. It DOES surface `InvalidKey`,
    /// `StorageFull`, and `Internal`.
    fn put(&self, request: PutRequest) -> Result<BlobMetadata>;

    /// Store `request.bytes` under `request.key` IF AND ONLY IF the
    /// key does not already exist. Fails with `KeyConflict` if it
    /// does.
    fn put_strict(&self, request: PutRequest) -> Result<BlobMetadata>;

    /// Fetch a blob's metadata + bytes in one call. Returns
    /// `NotFound(key)` if the key isn't present.
    fn get(&self, key: &str) -> Result<(BlobMetadata, Vec<u8>)>;

    /// Fetch a blob's metadata without its bytes. Returns
    /// `NotFound(key)` if the key isn't present.
    fn head(&self, key: &str) -> Result<BlobMetadata>;

    /// Remove a blob. Returns `NotFound(key)` if the key wasn't
    /// present — deleting a missing key is an error, not a no-op.
    fn delete(&self, key: &str) -> Result<()>;

    /// Enumerate blob metadata, filtered by prefix. When `prefix`
    /// is `None`, returns every blob's metadata; when
    /// `prefix = Some(p)`, returns every blob whose key begins with
    /// the exact byte sequence `p`. Result is sorted by key in
    /// ASCII byte order, ascending.
    fn list(&self, prefix: Option<&str>) -> Result<Vec<BlobMetadata>>;
}

/// One entry in the in-memory backing map. Pairs the bytes with
/// their metadata so a `head` doesn't need to re-derive size /
/// content-type from the payload.
#[derive(Debug, Clone)]
struct StoredBlob {
    bytes: Vec<u8>,
    metadata: BlobMetadata,
}

/// In-memory reference implementation of [`BlobStore`]. Stores every
/// blob in an `Arc<Mutex<HashMap<String, StoredBlob>>>` — cheap to
/// clone, safe to share across threads, and correct without a
/// tokio dependency.
///
/// # Construction
///
/// - [`InMemoryBlobStore::new`] — no size limit.
/// - [`InMemoryBlobStore::with_max_blob_size`] — sets a per-blob
///   byte cap (see [`InMemoryBlobStore::set_max_blob_size`] for the
///   full contract).
///
/// The store's [`Clone`] impl shares the underlying map — two
/// clones of the same store see the same blobs. To make an
/// independent store, call [`InMemoryBlobStore::new`] a second
/// time.
#[derive(Debug, Clone)]
pub struct InMemoryBlobStore {
    inner: Arc<Mutex<HashMap<String, StoredBlob>>>,
    max_blob_size: Option<usize>,
    clock: Clock,
}

/// Wall-clock source. `System` uses `SystemTime::now()`; `Fixed`
/// returns the same millis on every call — used by the test suite
/// to make timestamp assertions deterministic. Kept internal:
/// callers construct via the builder, not directly.
#[derive(Debug, Clone)]
enum Clock {
    System,
    Fixed(u64),
}

impl Clock {
    fn now_ms(&self) -> u64 {
        match self {
            Self::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            Self::Fixed(t) => *t,
        }
    }
}

impl Default for InMemoryBlobStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryBlobStore {
    /// Construct an empty in-memory store with no per-blob byte cap.
    /// A subsequent `put` of an arbitrarily large blob succeeds as
    /// long as the process has RAM; a caller who wants to bound the
    /// write size uses [`InMemoryBlobStore::with_max_blob_size`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            max_blob_size: None,
            clock: Clock::System,
        }
    }

    /// Builder — set the per-blob byte cap. A `put` (or `put_strict`)
    /// whose `bytes.len()` exceeds `max_bytes` fails with
    /// [`BlobStoreError::StorageFull`].
    ///
    /// The cap is per-blob, NOT aggregate — the store does not
    /// track total bytes across every key. A future backend that
    /// bounds total bytes (a file-system with a disk quota) surfaces
    /// `StorageFull` from ENOSPC; the wire shape stays the same.
    #[must_use]
    pub fn with_max_blob_size(mut self, max_bytes: usize) -> Self {
        self.max_blob_size = Some(max_bytes);
        self
    }

    /// Set the per-blob byte cap on an existing store. Callers who
    /// build via `new()` and later want to configure the cap use
    /// this; the builder-style `with_max_blob_size` is the more
    /// idiomatic entry.
    pub fn set_max_blob_size(&mut self, max_bytes: Option<usize>) {
        self.max_blob_size = max_bytes;
    }

    /// Builder — pin the clock to a fixed epoch-millis value. Used
    /// by the test suite so timestamp assertions are deterministic
    /// (a real deployment always uses [`InMemoryBlobStore::new`]).
    /// A `put` under a fixed clock records `created_at_ms == max`
    /// on first create and bumps `updated_at_ms` on every overwrite
    /// (still the same fixed value; the point is that the field is
    /// touched).
    ///
    /// Not `#[cfg(test)]`-gated so downstream crates writing their
    /// own tests can pin the clock too — same convention as
    /// `tokio::time::pause`.
    #[must_use]
    pub fn with_fixed_clock(mut self, now_ms: u64) -> Self {
        self.clock = Clock::Fixed(now_ms);
        self
    }

    /// Reassign the fixed-clock reading in place. Only useful
    /// together with [`InMemoryBlobStore::with_fixed_clock`] — a
    /// test that wants to observe `updated_at_ms` bumping across
    /// writes advances the fixed clock between puts. On a store
    /// built with the system clock this is a no-op (the internal
    /// clock stays `Clock::System`); the method silently converts
    /// to a fixed clock at the new reading so a caller who calls
    /// it on the system-clock store gets a fixed clock afterwards.
    pub fn set_fixed_clock(&mut self, now_ms: u64) {
        self.clock = Clock::Fixed(now_ms);
    }

    /// Number of blobs currently stored. Convenience for test
    /// assertions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().expect("inner mutex poisoned").len()
    }

    /// True when the store contains no blobs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.lock().expect("inner mutex poisoned").is_empty()
    }

    /// Validate a key against the format contract:
    /// - non-empty
    /// - ≤1024 UTF-8 bytes
    /// - no interior NUL byte (defense against C-string-shaped
    ///   backends that would truncate silently)
    fn validate_key(key: &str) -> Result<()> {
        if key.is_empty() {
            return Err(BlobStoreError::InvalidKey("empty key".to_string()));
        }
        if key.len() > MAX_KEY_BYTES {
            return Err(BlobStoreError::InvalidKey(format!(
                "key exceeds {MAX_KEY_BYTES}-byte limit: {} bytes",
                key.len()
            )));
        }
        if key.contains('\0') {
            return Err(BlobStoreError::InvalidKey(
                "key contains NUL byte".to_string(),
            ));
        }
        Ok(())
    }

    /// Check the payload size against the configured per-blob cap.
    /// Returns `Ok(())` when no cap is set or the payload fits.
    fn validate_size(&self, bytes_len: usize) -> Result<()> {
        if let Some(max) = self.max_blob_size {
            if bytes_len > max {
                return Err(BlobStoreError::StorageFull(format!(
                    "blob size {bytes_len} exceeds per-blob cap of {max} bytes"
                )));
            }
        }
        Ok(())
    }
}

impl BlobStore for InMemoryBlobStore {
    fn put(&self, request: PutRequest) -> Result<BlobMetadata> {
        Self::validate_key(&request.key)?;
        self.validate_size(request.bytes.len())?;
        let mut inner = self.inner.lock().expect("inner mutex poisoned");
        let now = self.clock.now_ms();
        let byte_length = u64::try_from(request.bytes.len()).unwrap_or(u64::MAX);
        let metadata = if let Some(existing) = inner.get(&request.key) {
            // Overwrite path — preserve created_at_ms, bump
            // updated_at_ms, refresh content_type + byte_length.
            BlobMetadata {
                key: request.key.clone(),
                content_type: request.content_type.clone(),
                byte_length,
                created_at_ms: existing.metadata.created_at_ms,
                updated_at_ms: now,
            }
        } else {
            // Create path — created_at_ms == updated_at_ms.
            BlobMetadata {
                key: request.key.clone(),
                content_type: request.content_type.clone(),
                byte_length,
                created_at_ms: now,
                updated_at_ms: now,
            }
        };
        inner.insert(
            request.key,
            StoredBlob {
                bytes: request.bytes,
                metadata: metadata.clone(),
            },
        );
        Ok(metadata)
    }

    fn put_strict(&self, request: PutRequest) -> Result<BlobMetadata> {
        Self::validate_key(&request.key)?;
        self.validate_size(request.bytes.len())?;
        let mut inner = self.inner.lock().expect("inner mutex poisoned");
        if inner.contains_key(&request.key) {
            return Err(BlobStoreError::KeyConflict(request.key));
        }
        let now = self.clock.now_ms();
        let byte_length = u64::try_from(request.bytes.len()).unwrap_or(u64::MAX);
        let metadata = BlobMetadata {
            key: request.key.clone(),
            content_type: request.content_type.clone(),
            byte_length,
            created_at_ms: now,
            updated_at_ms: now,
        };
        inner.insert(
            request.key,
            StoredBlob {
                bytes: request.bytes,
                metadata: metadata.clone(),
            },
        );
        Ok(metadata)
    }

    fn get(&self, key: &str) -> Result<(BlobMetadata, Vec<u8>)> {
        Self::validate_key(key)?;
        let inner = self.inner.lock().expect("inner mutex poisoned");
        match inner.get(key) {
            Some(stored) => Ok((stored.metadata.clone(), stored.bytes.clone())),
            None => Err(BlobStoreError::NotFound(key.to_string())),
        }
    }

    fn head(&self, key: &str) -> Result<BlobMetadata> {
        Self::validate_key(key)?;
        let inner = self.inner.lock().expect("inner mutex poisoned");
        match inner.get(key) {
            Some(stored) => Ok(stored.metadata.clone()),
            None => Err(BlobStoreError::NotFound(key.to_string())),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        Self::validate_key(key)?;
        let mut inner = self.inner.lock().expect("inner mutex poisoned");
        match inner.remove(key) {
            Some(_) => Ok(()),
            None => Err(BlobStoreError::NotFound(key.to_string())),
        }
    }

    fn list(&self, prefix: Option<&str>) -> Result<Vec<BlobMetadata>> {
        let inner = self.inner.lock().expect("inner mutex poisoned");
        let mut out: Vec<BlobMetadata> = inner
            .values()
            .filter(|stored| match prefix {
                Some(p) => stored.metadata.key.starts_with(p),
                None => true,
            })
            .map(|stored| stored.metadata.clone())
            .collect();
        // Sort by key in ASCII byte order (String::cmp on UTF-8
        // agrees with byte order for ASCII, and treats non-ASCII as
        // byte-shape ordering — matches the WIT docstring).
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
}
