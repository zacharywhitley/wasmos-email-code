// ---------------------------------------------------------------------
// POST_BOOT — Wizer-facing static cache (wasm32-only)
// ---------------------------------------------------------------------
//
// Rationale (docs/design/wasmos-delivery.md §12.4.2): `run_bootstrap`
// used to drop all state at return, so a Wizer-frozen linear memory
// image had no observable effect at runtime — the second `init` call
// re-did every allocation. `POST_BOOT` breaks that: `wizer_initialize`
// runs the state machine on a canned config, stores
// `(canned_bytes, status_code)` in a `'static` cell, and resets the
// bump heap. The resulting linear-memory snapshot carries only
// `POST_BOOT`'s tiny footprint plus a mostly-zero bump heap that
// wasm-opt collapses. At runtime, `init(ptr, len)` compares its
// caller-supplied config bytes against the cell: identical bytes hit
// the cache and return the frozen status without touching the state
// machine.
//
// Config equality (`option (a)` from the refactor plan) is the safe
// choice for Phase 1. Design §12.2 warns that resolver output depends
// on the target machine, so any cache that ignored config differences
// would risk silently returning a status derived from the build-time
// canned inputs when the runtime caller wanted something else.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

/// Upper bound on the cached config payload. Sized to comfortably
/// hold the canned 12-byte "magic + version + zero fields" frame
/// plus any reasonable Phase-1 runtime config. Configs bigger than
/// this refuse to cache (the miss path re-runs bootstrap every
/// call, matching pre-refactor behavior); we accept that trade to
/// keep `POST_BOOT`'s static footprint bounded and inline (no heap
/// references that would break the `reset_bump_heap` invariant).
pub const CACHE_CAP: usize = 128;

/// Sentinel for `state`: cell is empty.
const STATE_EMPTY: u8 = 0;
/// Sentinel for `state`: cell holds a valid (config, status) pair.
const STATE_OCCUPIED: u8 = 1;

struct Entry {
    state: u8,
    config_len: u16,
    status: u32,
    config_buf: [u8; CACHE_CAP],
}

/// Cache cell for the boot outcome. Not thread-safe (bootstrap is
/// single-threaded per ADR-0006 §2 — the same invariant the bump
/// allocator relies on above), so the `Sync` impl is trivial.
pub struct PostBootCell {
    inner: UnsafeCell<Entry>,
}

unsafe impl Sync for PostBootCell {}

pub static POST_BOOT: PostBootCell = PostBootCell {
    inner: UnsafeCell::new(Entry {
        state: STATE_EMPTY,
        config_len: 0,
        status: 0,
        config_buf: [0u8; CACHE_CAP],
    }),
};

/// Total `init()` calls served from the cache since Wizer's
/// snapshot. Instrumentation for the runtime-win observation
/// documented in §12.4.2; exposed via the `__wasmos_init_post_boot_hits`
/// debug export (feature-gated on `wizer`).
pub static HIT_COUNT: AtomicU32 = AtomicU32::new(0);

impl PostBootCell {
    /// Store `(config, status)` in the cell. Overwrites any
    /// existing entry. Refuses configs larger than `CACHE_CAP` —
    /// the caller then treats the store as a no-op (miss path
    /// continues to re-run bootstrap on every call for that
    /// config).
    pub fn store(&self, config: &[u8], status: u32) {
        if config.len() > CACHE_CAP {
            return;
        }
        // Safety: single-threaded (ADR-0006 §2).
        let entry = unsafe { &mut *self.inner.get() };
        entry.status = status;
        // `config.len() <= CACHE_CAP == 128 < u16::MAX`, so the
        // cast cannot truncate.
        entry.config_len = u16::try_from(config.len()).unwrap_or(u16::MAX);
        entry.config_buf[..config.len()].copy_from_slice(config);
        // Publish last: readers see either the previous entry or
        // the fully-written new one, never a half-written mix.
        entry.state = STATE_OCCUPIED;
    }

    /// If the cell is occupied and its config bytes match, return
    /// the cached status. `None` for a miss (empty cell or config
    /// mismatch); the caller then runs bootstrap.
    pub fn lookup(&self, config: &[u8]) -> Option<u32> {
        // Safety: single-threaded (ADR-0006 §2).
        let entry = unsafe { &*self.inner.get() };
        if entry.state != STATE_OCCUPIED {
            return None;
        }
        let cached = &entry.config_buf[..entry.config_len as usize];
        if cached == config {
            HIT_COUNT.fetch_add(1, Ordering::Relaxed);
            Some(entry.status)
        } else {
            None
        }
    }
}
