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

/// Size of the dispatch-scratch stack in bytes.
///
/// Wall 18 revisit: the pre-adopt sizing of 64 KiB comfortably held
/// every frame the M11 sandwich exercised, but the adopt-mode
/// pipeline routes `session.load(model-bytes: list<u8>)` (Inflect ⇢
/// host:onnx-runtime, `session.load` is func_idx=0 in the JS
/// provider — see `web/src/adopt/hosts.js::makeOnnxRuntimeRouter`)
/// through a `list<u8>` whose per-element codec encoding
/// (`web/src/adopt/codec.js::encodeValue` writes a 4-byte tag +
/// 1-byte payload for every `u8`) inflates 5× before it lands in
/// scratch. Inflect's nano encoder + decoder run to ~4 MiB combined,
/// so we need at least 20 MiB of headroom to survive
/// `session.load(encoder.onnx)`. Wall 17's 32 MiB fit the
/// composed-instance scratch (see [`crate::exports::wasmcm_call_export_v2`])
/// which carries the export args frame.
///
/// Wall 21 revisit: the same 5× inflation blows past 32 MiB for the
/// OUT-going callback path in [`crate::exports::host_callback_dispatch`].
/// The composed component's `session.load(decoder.onnx)` fires a
/// canon-lower memfull HostCallback back into the JS host provider;
/// the runtime-guest re-encodes the lifted `list<u8>` (~12.5 MiB
/// decoder.onnx from Inflect's `nano` model) into a codec frame
/// before handing it to `wasmos:host/embedder-callbacks.host-call`.
/// 12.5 MiB × 5 ≈ 62 MiB just for the args frame, and it stacks on
/// top of the outer export scratch. 128 MiB gives comfortable
/// headroom for that plus the surrounding call frames, and leaves
/// margin for whatever streaming byte payloads the M12 pipeline
/// routes over the same wire.
///
/// Follow-up (see the `FILE_READ_CHUNK` doc in
/// `wasi-p2-io-cm/src/lib.rs`): a compact bulk-bytes tag on the
/// codec would push per-element overhead back to ~1×, and let this
/// cap return to 64 KiB. Sizing at 256 MiB in the meantime — that's
/// wasm linear memory (grown on demand; initial memory pages grow
/// with the static reservation), not binary size (bss zeros are not
/// stored).
///
/// Wall 22 revisit (2026-08-13): the M11 nomic-embed-text-v1.5
/// bundle's `model.onnx` is ~133 MiB. Even with the wall-19
/// TAG_LIST_U8_VIEW fast path (per-element overhead back to ~1×),
/// stacking the raw model bytes on top of surrounding call frames
/// blew the 128 MiB cap the wall-21 sizing landed on. Cognition's
/// EmbedAdoptPanel surfaced this as
/// "dispatch scratch exhausted encoding callback args" the moment
/// the composed `embed.adopt.wasm` fired
/// `host:onnx-runtime.session.load(model-bytes)`. Doubling to
/// 256 MiB comfortably fits the nomic model plus a decoder-sized
/// second bundle in the same lifetime; the M12 e5-small-v2
/// (~130 MiB combined ONNX + tokenizer) also lands here.
const DISPATCH_STACK_BYTES: usize = 256 * 1024 * 1024;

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

/// Trap-recovery: force the dispatch cursor back to zero.
///
/// The scratch stack is LIFO — every `dispatch_alloc` is paired with a
/// `dispatch_free` on normal return. When a wasm trap or Rust panic
/// unwinds the guest's stack mid-call, those `dispatch_free`s never
/// fire and the cursor stays wherever the traps left it. Subsequent
/// calls then allocate from the "used" end of the scratch instead of
/// from the start — burning through the arena and eventually reading
/// stale pointer + length values that a prior aborted call left
/// there, which surfaces to hosts as garbage return-frame decodes
/// ("value frame truncated: need N got M").
///
/// A recovery caller (typically a JS-side `try/catch` on the outer
/// promising-wrapped call) invokes [`crate::exports::wasmcm_reset_after_trap`]
/// after observing a hard trap; that extern calls this. Returns the
/// number of bytes reclaimed — non-zero means the cursor was actually
/// pushed forward by some aborted call.
///
/// # When NOT to call this
///
/// Never call this while a legitimate `wasmcm_call_export_v2` /
/// `wasmcm_dispatch_host_func` invocation is JSPI-parked on the wasm
/// stack — the parked frame still holds pointers into the scratch
/// and its resume would use them. Recovery callers rely on JS-side
/// try/catch to distinguish: a rejected promise means the wasm stack
/// unwound (trap / abort — safe to reset), a resolved promise means
/// the parked frame returned normally (nothing to reset).
///
/// # Safety
///
/// Trivial — reads and writes the module-local `DISPATCH_CURSOR`. On
/// wasm32-unknown-unknown the target is single-threaded so no
/// synchronisation is needed.
pub unsafe fn dispatch_reset() -> usize {
    let reclaimed = DISPATCH_CURSOR;
    DISPATCH_CURSOR = 0;
    reclaimed
}

// ---------- Wall 28: concurrent JSPI stack save/restore ------------------
//
// The host loader (`wasmcm-runtime-guest-loader.mjs`) wraps host-call and
// friends in `WebAssembly.Suspending` under JSPI. When those await, control
// returns to JS which is free to enter another `wasmcm_call_export_v2` from
// a different fiber (e.g. girder's loop-actor `run()` parked on `host.recv`
// while a turn-actor's `handle()` fires a `host.call`). Each such call
// allocates on the same shared dispatch-scratch cursor; if fiber A suspends
// at cursor P_A and fiber B runs on top of it — allocating past P_A and
// then freeing — the cursor lands wherever B left it, so when A resumes
// and does more allocations they land past B's still-live region. Worse:
// if A's original suspend was itself holding a scratch region (rare — most
// suspends happen with scratch already freed, but it's not guaranteed by
// the ABI), that region is now stale.
//
// Fix: expose the cursor as an opaque handle. The JS loader captures the
// handle before every await and restores it after. Concretely `set_active`
// only ever REWINDS the cursor — it never advances it, so a spurious
// call from JS cannot corrupt a running fiber. `get_active` is just a
// cursor read (cheap; no allocation).
//
// This is a strict superset of the pre-Wall-28 behavior — guests / callers
// that never touch these still see the same LIFO bump-with-checkpoints
// discipline. It only kicks in when JSPI actually interleaves fibers.

/// Return an opaque handle representing the current active-scratch state.
///
/// Handle is the current cursor value (a byte offset into the scratch
/// arena). Cheap; no allocation. Consumed by [`scratch_set_active`].
///
/// # Safety
///
/// Reads the module-local `DISPATCH_CURSOR`. On wasm32-unknown-unknown the
/// target is single-threaded, no synchronization needed.
pub unsafe fn scratch_get_active() -> u32 {
    // Cursor is capped at DISPATCH_STACK_BYTES = 256 MiB, comfortably fits
    // in u32 even for pathological inflation cases.
    DISPATCH_CURSOR as u32
}

/// Restore the cursor to `handle`, if and only if that would REWIND (not
/// advance) it. Advancing would move the watermark past live allocations,
/// which is never what a restore-after-suspend intends. A no-op rather
/// than a trap so the guard is safe to arm unconditionally around every
/// suspend site — a well-behaved caller passes back its own snapshot,
/// which by construction cannot exceed the current cursor.
///
/// # Safety
///
/// Writes the module-local `DISPATCH_CURSOR`. See [`scratch_get_active`].
pub unsafe fn scratch_set_active(handle: u32) {
    let target = handle as usize;
    if target <= DISPATCH_CURSOR {
        DISPATCH_CURSOR = target;
    }
    // else: caller handed us a handle from AFTER our current position —
    // must have originated from a concurrent fiber, ignore. A future
    // `_checked` variant could flag this back to the caller.
}
