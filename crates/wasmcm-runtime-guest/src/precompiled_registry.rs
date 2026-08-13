//! Guest-side registry for pre-compiled core modules.
//!
//! # Why
//!
//! Some hosts prohibit dynamic Wasm compilation at runtime — Cloudflare
//! Workers is the motivating case (`new WebAssembly.Module(bytes)`
//! throws "Wasm code generation disallowed by embedder"). The runtime
//! normally reaches back through `host-compile` on every core module a
//! component embeds, which fails on those hosts.
//!
//! The workaround is a two-step build-time contract:
//!
//!   1. [`wasmcm_decompose`](../../wasmcm-decompose/index.html) splits
//!      the component into content-hash-addressed sidecars + a
//!      manifest, at build time.
//!   2. At boot, the host pre-compiles each sidecar and registers the
//!      resulting handle here via the
//!      `wasmcm_provide_precompiled_module` C-ABI export.
//!
//! When the guest's `HostEngineWasm::compile` runs, it first hashes
//! the bytes, checks this registry, and if a hit — hands back the
//! stored handle without ever calling the (banned) `host-compile`
//! primitive.
//!
//! # Isolation from `RuntimeState`
//!
//! The registry is a separate global (behind a `spin::Mutex`) rather
//! than a field on `RuntimeState` because `HostEngineWasm::compile`
//! runs inside the borrow that [`crate::runtime_state::with_state`]
//! holds during `instantiate_with_imports`. Reaching back through
//! `with_state` from `compile` would trip ADR-015 INV-5's re-entrancy
//! trap (RefCell double-borrow). A dedicated global sidesteps that
//! without weakening the invariant.
//!
//! # SHA-256 was picked over blake3
//!
//! * Every JS runtime ships `crypto.subtle.digest("SHA-256", …)` and
//!   Node ships `crypto.createHash("sha256")` — no dependency to pull
//!   in on the host side.
//! * Rust hosts get `sha2 = "0.10"` — already in wasm-cm's dep graph
//!   for the decomposer, so no additional footprint here.
//! * blake3 would be faster but requires a JS polyfill on
//!   pre-`crypto.subtle.digest` browsers; SHA-256 is universal.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use sha2::{Digest, Sha256};
use spin::Mutex;

/// Length of a SHA-256 digest in bytes.
pub const HASH_LEN: usize = 32;

/// Per-hash registry state.
///
/// The `handle` field is the opaque `u64` the host emitted from a
/// prior `host_compile`-equivalent — that alone was the whole v1
/// registry. The optional `bytes` field is populated only when a
/// caller uses the byte-carrying registration path
/// (`wasmcm_provide_precompiled_module_with_bytes`), and enables the
/// runtime-guest to RECONSTRUCT a v2-stripped component at parse time
/// by splicing the pre-registered bytes back into
/// `Payload::ModuleSection` slots the wire form no longer carries.
///
/// Hosts that don't use v2 stripping never populate `bytes`; the
/// compile short-circuit path only needs `handle` and continues to
/// work with or without bytes.
#[derive(Clone)]
struct Entry {
    handle: u64,
    /// Raw core-module bytes, retained (as an `Arc`) whenever the
    /// host went through the byte-carrying registration variant.
    /// Cloned cheaply into every reconstructed [`wasmcm_ir::CoreModule`].
    bytes: Option<Arc<[u8]>>,
}

/// Registry keyed by SHA-256 of the module's raw bytes.
type Entries = BTreeMap<[u8; HASH_LEN], Entry>;

static REGISTRY: Mutex<Option<Entries>> = Mutex::new(None);

/// Register `(hash → host_module_handle)` without carrying bytes.
///
/// Overwrites any existing entry's `handle` for the same hash (the
/// bytes, if previously stored, are preserved). Returns `false` iff
/// `hash.len() != HASH_LEN`.
///
/// # Panics
///
/// Panics if the internal lazy-init sentinel is polled after `Some`
/// insertion succeeded but before returning — a state that cannot
/// arise on the single-threaded wasm32 target this crate ships to.
pub fn insert(hash: &[u8], host_module_handle: u64) -> bool {
    if hash.len() != HASH_LEN {
        return false;
    }
    let mut key = [0u8; HASH_LEN];
    key.copy_from_slice(hash);
    let mut guard = REGISTRY.lock();
    if guard.is_none() {
        *guard = Some(BTreeMap::new());
    }
    let map = guard.as_mut().expect("just initialised");
    match map.get_mut(&key) {
        Some(existing) => existing.handle = host_module_handle,
        None => {
            map.insert(
                key,
                Entry {
                    handle: host_module_handle,
                    bytes: None,
                },
            );
        }
    }
    true
}

/// Register `(hash → (host_module_handle, bytes))`. Overwrites any
/// existing entry for the same hash entirely. This is the path a v2
/// caller uses — the bytes make [`lookup_bytes_by_hash`] populate
/// [`wasmcm_ir::CoreModule::bytes`] during v2 reconstruction so the
/// existing compile short-circuit lands its hash-lookup hit.
///
/// Returns `false` iff `hash.len() != HASH_LEN`.
///
/// # Panics
///
/// Same as [`insert`].
pub fn insert_with_bytes(hash: &[u8], bytes: Arc<[u8]>, host_module_handle: u64) -> bool {
    if hash.len() != HASH_LEN {
        return false;
    }
    let mut key = [0u8; HASH_LEN];
    key.copy_from_slice(hash);
    let mut guard = REGISTRY.lock();
    if guard.is_none() {
        *guard = Some(BTreeMap::new());
    }
    guard
        .as_mut()
        .expect("just initialised")
        .insert(
            key,
            Entry {
                handle: host_module_handle,
                bytes: Some(bytes),
            },
        );
    true
}

/// Look up a pre-registered handle by the SHA-256 of some incoming
/// core-module bytes. Used by the compile short-circuit.
///
/// # Empty-registry fast path
///
/// Hosts that never call [`insert`] / [`insert_with_bytes`] (i.e.
/// don't opt into the pre-compile registry) still route every
/// `HostEngineWasm::compile` invocation through this function.
/// Without the guard below, every miss pays the full SHA-256 cost
/// before the guaranteed-`None` `BTreeMap::get` returns. That's
/// pure waste — the map is empty, no digest input can hit a key.
///
/// Cognition's ORT adopt bench measured this at ~9% of the warm
/// profile (`sha256_digest_round_x2` + `compress256` + `schedule`
/// — three monomorphs summing to ~100 ms of a 1078 ms wall) with
/// an empty registry. The check-first-lookup ordering below skips
/// the digest entirely on the empty-registry path; hosts that DO
/// pre-register (`wasmos-embedder`, `wasmos-browser`) hit the
/// unchanged compute-then-lookup path with one extra empty-check.
///
/// The two lock acquires trade a bit of extra bookkeeping for
/// keeping `sha256()` outside the guard — the original design's
/// invariant. Both are uncontended on `wasm32-unknown-unknown`
/// (single-threaded); the extra hop is a couple of cycles.
#[must_use]
pub fn lookup_bytes(bytes: &[u8]) -> Option<u64> {
    // Fast path: nothing has been registered — bail before we
    // spend the SHA-256 on a guaranteed miss. See the doc comment
    // above for the measurement backing this ordering.
    {
        let guard = REGISTRY.lock();
        match guard.as_ref() {
            None => return None,
            Some(m) if m.is_empty() => return None,
            Some(_) => {}
        }
    }
    let hash = sha256(bytes);
    let guard = REGISTRY.lock();
    guard.as_ref().and_then(|m| m.get(&hash)).map(|e| e.handle)
}

/// Look up the pre-registered raw module bytes for a SHA-256 digest.
/// Used by the v2 stripped-component reconstruction path inside
/// `wasmcm_parse_v2` — the digest comes from the stripped file's
/// marker custom section, and the returned bytes are spliced back
/// into the module wire slot before the parser runs.
#[must_use]
pub fn lookup_bytes_by_hash(hash: &[u8; HASH_LEN]) -> Option<Arc<[u8]>> {
    let guard = REGISTRY.lock();
    guard.as_ref().and_then(|m| m.get(hash)).and_then(|e| e.bytes.clone())
}

/// Number of registered entries. Diagnostic; used by tests.
#[must_use]
pub fn len() -> usize {
    let guard = REGISTRY.lock();
    guard.as_ref().map_or(0, BTreeMap::len)
}

/// Clear the registry. Diagnostic; used by tests.
pub fn clear() {
    let mut guard = REGISTRY.lock();
    if let Some(m) = guard.as_mut() {
        m.clear();
    }
}

/// Snapshot of the registered hashes (test helper).
#[must_use]
pub fn hashes() -> Vec<[u8; HASH_LEN]> {
    let guard = REGISTRY.lock();
    guard
        .as_ref()
        .map(|m| m.keys().copied().collect())
        .unwrap_or_default()
}

fn sha256(bytes: &[u8]) -> [u8; HASH_LEN] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    // The tests share a `Mutex`-guarded process-wide singleton; run
    // them serially via a test-only mutex so parallel `cargo test`
    // execution does not race on `clear()` / `insert()` from sibling
    // tests. The registry itself is thread-safe, but a cross-test
    // `clear` followed by another test's `insert` would still spuriously
    // fail an assert-count-1 check unless we gate on this mutex.
    //
    // `spin::Mutex` is used (not `std::sync::Mutex`) because this crate
    // is `#![no_std]`; `spin::Mutex` is already a dependency of the
    // registry itself. Nothing here spins meaningfully — the test
    // harness runs on native and contention on this mutex is trivial.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset() {
        clear();
    }

    #[test]
    fn insert_and_lookup_round_trip() {
        let _g = TEST_LOCK.lock();
        reset();
        let bytes = [0u8, 1, 2, 3, 4, 5, 6, 7];
        let hash = sha256(&bytes);
        assert!(insert(&hash, 0x1234_5678_9abc_def0));
        assert_eq!(lookup_bytes(&bytes), Some(0x1234_5678_9abc_def0));
        assert_eq!(len(), 1);
    }

    #[test]
    fn wrong_length_hash_rejected() {
        let _g = TEST_LOCK.lock();
        reset();
        assert!(!insert(&[0u8; 16], 42));
        assert!(!insert(&[0u8; 64], 42));
        assert!(!insert(&[], 42));
    }

    #[test]
    fn unknown_bytes_miss() {
        let _g = TEST_LOCK.lock();
        reset();
        let bytes = [9u8; 4];
        assert_eq!(lookup_bytes(&bytes), None);
    }

    /// After an `insert` + `clear`, the registry is empty again and the
    /// empty-registry fast path must still return `None` (the guard
    /// checks `is_empty()`, not just `Option::None`). Guards against a
    /// regression where the check only looked at the `Option` layer.
    #[test]
    fn empty_after_clear_still_misses() {
        let _g = TEST_LOCK.lock();
        reset();
        let hash = sha256(b"a-registered-module");
        assert!(insert(&hash, 42));
        assert_eq!(lookup_bytes(b"a-registered-module"), Some(42));
        clear();
        // Post-clear the BTreeMap is empty (but the `Some` is retained).
        // `lookup_bytes` must not hash — asserting `None` here would
        // hold even without the fast path; the point of the assertion
        // is that the observable semantics are unchanged.
        assert_eq!(lookup_bytes(b"a-registered-module"), None);
    }

    #[test]
    fn insert_overwrites_existing() {
        let _g = TEST_LOCK.lock();
        reset();
        let hash = sha256(&[0u8; 4]);
        assert!(insert(&hash, 111));
        assert!(insert(&hash, 222));
        assert_eq!(lookup_bytes(&[0u8; 4]), Some(222));
        assert_eq!(len(), 1);
    }

    /// `hashes()` snapshots the registry for test inspection — sanity
    /// check that it returns exactly the keys we inserted.
    #[test]
    fn hashes_snapshot_matches_inserts() {
        let _g = TEST_LOCK.lock();
        reset();
        let a = sha256(b"module-a");
        let b = sha256(b"module-b");
        assert!(insert(&a, 1));
        assert!(insert(&b, 2));
        let mut snap = hashes();
        snap.sort_unstable();
        let mut expect = alloc::vec![a, b];
        expect.sort_unstable();
        assert_eq!(snap, expect);
    }

    /// `insert_with_bytes` populates the reconstruction-side lookup
    /// too, while `insert` (v1 shape) leaves it empty.
    #[test]
    fn insert_with_bytes_populates_bytes_side() {
        let _g = TEST_LOCK.lock();
        reset();
        let payload: Arc<[u8]> = Arc::from(&b"\0asm\x01\0\0\0"[..]);
        let hash = sha256(&payload);
        assert!(insert_with_bytes(&hash, payload.clone(), 42));
        assert_eq!(lookup_bytes(&payload), Some(42));
        let got = lookup_bytes_by_hash(&hash).expect("bytes present");
        assert_eq!(&got[..], &payload[..]);
    }

    /// `insert` (v1 shape) does not populate bytes; `lookup_bytes_by_hash`
    /// returns `None` for entries registered without bytes. This is the
    /// path a v1-only host would take.
    #[test]
    fn insert_without_bytes_leaves_bytes_lookup_empty() {
        let _g = TEST_LOCK.lock();
        reset();
        let bytes = b"\0asm\x01\0\0\0";
        let hash = sha256(bytes);
        assert!(insert(&hash, 7));
        assert_eq!(lookup_bytes(bytes), Some(7));
        assert!(lookup_bytes_by_hash(&hash).is_none());
    }

    /// A subsequent `insert` on a hash that had bytes preserves those
    /// bytes but rewrites the handle. This keeps a v2-then-v1
    /// re-registration from silently discarding the reconstruction
    /// payload.
    #[test]
    fn insert_after_insert_with_bytes_preserves_bytes() {
        let _g = TEST_LOCK.lock();
        reset();
        let payload: Arc<[u8]> = Arc::from(&b"\0asm\x01\0\0\0"[..]);
        let hash = sha256(&payload);
        assert!(insert_with_bytes(&hash, payload.clone(), 100));
        assert!(insert(&hash, 200));
        assert_eq!(lookup_bytes(&payload), Some(200));
        assert!(lookup_bytes_by_hash(&hash).is_some(), "bytes preserved");
    }
}
