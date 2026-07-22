//! Dispatch-scratch stack used by `wasmcm_alloc` / `wasmcm_free` per
//! `docs/dispatcher-frame.md` §Required guest exports.
//!
//! The frame doc mandates LIFO ordering across a single logical
//! import invocation, so a bump-with-checkpoints is the natural fit.
//! This scratch stack is DISTINCT from the global heap the runtime's
//! `alloc::` types (`Vec`, `BTreeMap`, `String`, ...) allocate from
//! — that heap is supplied by whatever `#[global_allocator]` the
//! crate graph brings in. On `wasm32-unknown-unknown` `std` (dragged
//! transitively through `thiserror`) supplies a default allocator
//! that is good enough for M11 workloads. Swap in `dlmalloc` via a
//! `#[global_allocator]` block in `lib.rs` if steady-state
//! allocation churn ever dominates.

use core::cell::UnsafeCell;
use core::ptr;

/// Size of the dispatch-scratch stack in bytes. Frames are small
/// (worst case: a fully-loaded params list of v128s), so 64 KiB is
/// generous.
const DISPATCH_STACK_BYTES: usize = 64 * 1024;

#[repr(C, align(16))]
struct HeapRegion<const N: usize> {
    // UnsafeCell to permit interior mutation without pulling in Sync
    // machinery. The wasm32-unknown-unknown target is
    // single-threaded, so no synchronisation is needed.
    buf: UnsafeCell<[u8; N]>,
}

// SAFETY: The wasm32-unknown-unknown target is single-threaded; there
// is no thread that could observe a race on `buf`. If we ever grow a
// threads-enabled build, this must become a `Mutex`-wrapped region.
unsafe impl<const N: usize> Sync for HeapRegion<N> {}

impl<const N: usize> HeapRegion<N> {
    const fn new() -> Self {
        Self {
            buf: UnsafeCell::new([0u8; N]),
        }
    }
}

// ---------- dispatch scratch stack (bump with LIFO checkpoints) ----------

/// Dispatch-scratch backing.
static DISPATCH_STACK: HeapRegion<DISPATCH_STACK_BYTES> = HeapRegion::new();
/// Dispatch-stack cursor (bytes consumed).
static mut DISPATCH_CURSOR: usize = 0;

/// Allocate `size` bytes of scratch, aligned to `align`.
///
/// Returns a pointer into the dispatch-stack region, or the null
/// pointer if there is no room.
///
/// # Panics
///
/// Panics if `align` is not a non-zero power of two or exceeds 16 —
/// the dispatcher-frame v1 spec restricts alignments to
/// `{1, 2, 4, 8, 16}`.
///
/// # Safety
///
/// Guest exports call this via `wasmcm_alloc`. Callers MUST pair every
/// non-null return with a `dispatch_free(ptr, size)` in LIFO order per
/// `docs/dispatcher-frame.md`.
pub unsafe fn dispatch_alloc(size: usize, align: usize) -> *mut u8 {
    assert!(align.is_power_of_two() && align <= 16, "dispatch align out of range");
    if size == 0 {
        return ptr::null_mut();
    }
    let base = DISPATCH_STACK.buf.get() as usize;
    let current = base + DISPATCH_CURSOR;
    let aligned = (current + align - 1) & !(align - 1);
    let end = aligned + size;
    if end - base > DISPATCH_STACK_BYTES {
        // No room. Guest exports translate a null return into a trap
        // via `unreachable!` — dispatch scratch exhaustion is a
        // programming error, not something to recover from.
        return ptr::null_mut();
    }
    DISPATCH_CURSOR = end - base;
    aligned as *mut u8
}

/// Free `size` bytes previously returned by [`dispatch_alloc`].
///
/// LIFO by contract. Popping in the wrong order is a wire-format bug —
/// the caller has violated the dispatcher-frame invariant. We do not
/// bother detecting it here (no size accounting per allocation); a
/// future belt-and-braces mode could stash a canary word.
///
/// # Safety
///
/// See [`dispatch_alloc`].
pub unsafe fn dispatch_free(ptr: *mut u8, size: usize) {
    if ptr.is_null() || size == 0 {
        return;
    }
    let base = DISPATCH_STACK.buf.get() as usize;
    let addr = ptr as usize;
    debug_assert!(addr >= base && addr < base + DISPATCH_STACK_BYTES);
    // Pop back to `addr` (LIFO). We compute the new cursor from the
    // pointer, not by subtracting `size`, so trailing padding inside
    // the frame does not accumulate.
    let new_cursor = addr - base;
    DISPATCH_CURSOR = new_cursor;
    let _ = size; // acknowledged; only used by debug-mode canary later
}
