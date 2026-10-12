//! `SessionCache` — v0.3 graph-handle retention for
//! `host:executorch-runtime/runtime.session::load`.
//!
//! The adopt-lane's v0.2 shape rebuilds the `wasmtime::Store` per
//! iteration and, inside each iteration, `session::load` spools the
//! `.pte` bytes to a `NamedTempFile` and calls `Module::new` +
//! `module.load` — the full cost of parsing + backend registration is
//! paid on every iter. On MobileNetV2 (14 MB `.pte`) the per-iter
//! adopt-lane budget is 54 ms (CPU) / 56 ms (GPU) vs. the native-Rust
//! parity target of 4.48 ms / 0.47 ms — a 12x/120x gap dominated by
//! the graph reload.
//!
//! `SessionCache` closes much of that gap on the warm path by keeping
//! a hydrated `Module` alive across `session::load` calls, keyed by
//! the blake3 content-hash of the `.pte` bytes. On a cache hit
//! `session::load`:
//!
//!   1. Skips the tempfile spool write (~10 ms).
//!   2. Skips the `Module::new` + `module.load` parse / register
//!      cycle (~30–40 ms).
//!
//! Correctness held: identical `.pte` bytes hash identically, so a
//! cache hit is byte-transparent — the same `Program` + `Method` is
//! returned to a subsequent `session::load` that a fresh load would
//! have built. Modification-then-reload of a `.pte` file changes its
//! bytes, changes the hash, and yields a cache miss (which populates
//! the cache with the new hydrated `Module`).
//!
//! ## Cache key choice
//!
//! Content-hash (blake3, 256-bit) rather than `(path, mtime, size)`
//! because the WIT primitive [`session::load(bytes)`] does not carry
//! a path — the guest already read the file into linear memory before
//! the host sees the request. Hashing the bytes on entry is the
//! natural fingerprint. blake3's ~5 GB/s throughput on Apple Silicon
//! puts a 14 MB `.pte` hash at ~3 ms, comfortably below the ~30–40 ms
//! that a cache hit avoids.
//!
//! A path-keyed variant would require either (a) a new
//! `session::load-by-path` WIT verb (a caller-visible surface
//! extension) or (b) the guest reporting a path hint the host trusts
//! (unsafe with untrusted guests). The bytes-hash key sidesteps both.
//!
//! ## Concurrency model
//!
//! `SessionCache` is `Clone` (Arc-wrapped internals) and `Send + Sync`.
//! Each `HostState` clones the cache into itself; iterations across a
//! single `executorch-native-host` process share the same cache. The
//! per-key entry is a `Mutex<Option<Module>>` — at most one
//! `ExecutorchSession` at a time holds the hydrated `Module` for a
//! given key. If a second concurrent `session::load` hits the same
//! key while the first is in flight, the second sees the mutex is
//! empty and falls back to a fresh load (bench-time cost, safety
//! preserved).
//!
//! On `HostSession::drop`, if the dropped session's module came from
//! the cache, it is returned to the mutex; the next `session::load`
//! for the same key hits again. The tempfile backing the mmap is
//! held in the cache entry so it outlives every session that borrowed
//! the module — `Module` uses `LoadMode::File` (mmap) so the file
//! must stay on disk for the lifetime of every derived allocation.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tempfile::NamedTempFile;

use executorch::module::Module;

/// blake3 output size in bytes (256-bit hash).
pub type ContentHash = [u8; 32];

/// One cached, hydrated ExecuTorch program.
///
/// The `module` slot is `Some(...)` when no session is currently
/// borrowing it; `None` while a session has taken it out via
/// [`SessionCache::take`]. The `_backing_file` outlives every derived
/// allocation because `Module` mmaps the file (`LoadMode::File`); we
/// can only drop the file when the last session that borrowed the
/// module has itself been dropped, which is naturally handled by
/// keeping the `Arc<CachedEntry>` alive on both sides.
pub struct CachedEntry {
    /// The hydrated module. `None` iff a session currently holds it.
    /// `Mutex` (not `RwLock`) because takers hold exclusive access
    /// and no readers coexist with a taker.
    module: Mutex<Option<Module<'static>>>,
    /// Kept alive for the lifetime of the mmap. Dropping this file
    /// before the `Module` is unsafe (SIGBUS on next access to the
    /// mmap'd region).
    _backing_file: NamedTempFile,
}

impl CachedEntry {
    /// Build a fresh entry that ONWNS a hydrated module + its backing
    /// file. Used by callers on cache-miss populate.
    pub fn new(module: Module<'static>, backing_file: NamedTempFile) -> Self {
        Self {
            module: Mutex::new(Some(module)),
            _backing_file: backing_file,
        }
    }
}

/// Content-addressed cache of hydrated ExecuTorch programs. Cheap to
/// clone — internals are Arc-wrapped so every clone shares the same
/// map. `Send + Sync` — Modules are `Send` (verified against
/// executorch 0.12.0 `unsafe impl Send for Module<'_>` at
/// `src/module.rs:396`) and the outer map is Mutex-guarded.
#[derive(Clone, Default)]
pub struct SessionCache {
    entries: Arc<Mutex<HashMap<ContentHash, Arc<CachedEntry>>>>,
}

impl SessionCache {
    /// Empty cache. Same shape as [`Default::default`] but preserved
    /// as an explicit function so call sites read as intentional.
    pub fn new() -> Self {
        Self::default()
    }

    /// Compute the blake3 content-hash of `.pte` bytes. Exposed as a
    /// separate function so callers that already have a hash (from a
    /// prior load in the same session, say) can skip re-hashing.
    pub fn hash_bytes(bytes: &[u8]) -> ContentHash {
        *blake3::hash(bytes).as_bytes()
    }

    /// Try to take a hydrated module out of the cache. Returns
    /// `Some((module, entry))` on cache HIT with an idle module, or
    /// `None` on cache MISS (or on a HIT where another session already
    /// holds the module — fall back to a fresh load in that case).
    ///
    /// The returned `Arc<CachedEntry>` is the same handle to store on
    /// the session so [`SessionCache::put_back`] can return the module
    /// to the correct entry on drop.
    pub fn take(&self, key: &ContentHash) -> Option<(Module<'static>, Arc<CachedEntry>)> {
        let entries = self.entries.lock().ok()?;
        let entry_arc = entries.get(key)?.clone();
        drop(entries);
        let module = entry_arc.module.lock().ok()?.take()?;
        Some((module, entry_arc))
    }

    /// Populate the cache with a freshly-loaded module + its backing
    /// file. The returned `Arc<CachedEntry>` is what the session
    /// stores so [`SessionCache::put_back`] can return the module on
    /// drop — even though the entry starts with the module OUT (the
    /// caller has it in hand for the current session).
    ///
    /// If two concurrent loads race to populate the same key, the
    /// second win: the second load's entry replaces the first's. The
    /// first session still has a working `Arc<CachedEntry>` handle
    /// and its module returns to that (now-orphan) entry on drop.
    /// The orphan entry's tempfile is freed when its Arc count drops
    /// to zero (i.e., after the first session drops). Correctness
    /// holds; the only cost is a slightly-higher steady-state file
    /// count on a rare race.
    pub fn populate(
        &self,
        key: ContentHash,
        backing_file: NamedTempFile,
    ) -> Arc<CachedEntry> {
        let entry = Arc::new(CachedEntry {
            module: Mutex::new(None),
            _backing_file: backing_file,
        });
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(key, entry.clone());
        }
        entry
    }

    /// Return a borrowed module to its cache entry on session drop.
    /// If another concurrent session was populating the same key when
    /// the borrowed module was taken, `entry` may have already been
    /// replaced in the map — that's fine, the module goes back into
    /// `entry`'s mutex slot and is freed with the orphan entry when
    /// its Arc count drops to zero.
    pub fn put_back(entry: &Arc<CachedEntry>, module: Module<'static>) {
        if let Ok(mut slot) = entry.module.lock() {
            *slot = Some(module);
        }
    }

    /// Testing / diagnostics: how many distinct content-hashes are
    /// currently cached. Not exposed on the WIT surface.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.entries.lock().map(|m| m.len()).unwrap_or(0)
    }

    /// Testing / diagnostics: whether a given key is present.
    #[allow(dead_code)]
    pub fn contains(&self, key: &ContentHash) -> bool {
        self.entries
            .lock()
            .map(|m| m.contains_key(key))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The Module type requires an ExecuTorch install to exercise;
    // these tests cover the map-only surface without linking a real
    // Module. The full HIT/MISS integration test lives at
    // `crates/executorch-native-host/tests/session_cache_hit.rs` and
    // is EXECUTORCH_RS_EXECUTORCH_LIB_DIR-gated.

    #[test]
    fn hash_bytes_is_deterministic() {
        let a = SessionCache::hash_bytes(b"hello world");
        let b = SessionCache::hash_bytes(b"hello world");
        let c = SessionCache::hash_bytes(b"different");
        assert_eq!(a, b, "same bytes must hash identically");
        assert_ne!(a, c, "different bytes must hash differently");
    }

    #[test]
    fn empty_cache_reports_zero_len_and_no_contains() {
        let cache = SessionCache::new();
        assert_eq!(cache.len(), 0);
        let key = SessionCache::hash_bytes(b"anything");
        assert!(!cache.contains(&key));
        assert!(cache.take(&key).is_none(), "take on empty cache = None");
    }

    #[test]
    fn clone_shares_state() {
        let a = SessionCache::new();
        let b = a.clone();
        assert_eq!(a.len(), 0);
        assert_eq!(b.len(), 0);
        // Populate through `a`, observe through `b` — proves the Arc
        // is shared, not a shallow copy of the empty map.
        let tmp = NamedTempFile::new().expect("tempfile");
        let key = SessionCache::hash_bytes(b"payload");
        // We can't populate without a real Module, but we can insert
        // a bare Arc<CachedEntry> shape via a direct map access — do
        // it through the public API by using a bogus tempfile-only
        // entry. Since populate() stores an entry with None-module
        // (module is out in a fictitious loader) that's structurally
        // sound.
        let _entry = a.populate(key, tmp);
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1, "clone must observe populate via shared Arc");
        assert!(b.contains(&key));
    }
}
