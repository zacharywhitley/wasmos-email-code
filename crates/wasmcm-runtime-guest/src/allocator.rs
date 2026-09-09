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

use alloc::vec::Vec;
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
/// bundle's `model.onnx` is ~500 MiB. Even with the wall-19
/// TAG_LIST_U8_VIEW fast path (per-element overhead back to ~1×),
/// stacking the raw model bytes on top of surrounding call frames
/// blew the 128 MiB cap the wall-21 sizing landed on. Cognition's
/// EmbedAdoptPanel surfaced this as
/// "dispatch scratch exhausted encoding callback args" the moment
/// the composed `embed.adopt.wasm` fired
/// `host:onnx-runtime.session.load(model-bytes)`. Doubling to
/// 256 MiB was the first-pass mitigation; it still fell short of a
/// naïve encode (`need 547310291, cursor 360, cap 268435456` — the
/// scratch memcpy alone doubled the footprint) and the real fix
/// landed as the zero-copy `host_callback_dispatch` path
/// (see `exports.rs` Wall-22 doc-comment) that skips the scratch
/// buffer entirely and passes the heap-owned frame pointer to the
/// host extern directly. This 256 MiB sizing now only has to
/// cover surrounding call frames (out-slots, err-slot, any
/// non-fast-path encodes) rather than the model bytes themselves,
/// so it also comfortably absorbs the M12 e5-small-v2
/// (~130 MiB combined ONNX + tokenizer).
///
/// Wall 28b (2026-08-15): `DISPATCH_STACK_BYTES` still caps the
/// legacy shared arena (region 0) that pre-Wall-28b callers use.
/// Concurrent-JSPI fibers can each take a per-fiber heap-backed
/// region via `scratch_enter_call` — those grow on demand and are
/// not bounded by this constant. NOTE: the C-ABI exports for
/// `scratch_enter_call` / `scratch_exit_call` are currently
/// withheld (see the exports.rs hot-fix); per-fiber isolation is
/// silently disabled until the interpreter follow-up lands.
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

/// Dispatch-scratch backing for region 0 (the legacy shared arena; used by
/// any caller that never invokes `scratch_enter_call`).
static DISPATCH_STACK: HeapRegion<DISPATCH_STACK_BYTES> = HeapRegion::new();
/// Dispatch-stack cursor for region 0 (bytes consumed).
static mut DISPATCH_CURSOR: usize = 0;

// ---------- Wall 28b: per-fiber heap-backed scratch regions --------------
//
// The Wall 28 save/restore of a shared bump cursor prevented an interleaved
// fiber from LEAVING the cursor in a state that corrupts subsequent
// scenarios. But it did not stop two live fibers from CONCURRENTLY
// allocating on the same arena — each `dispatch_alloc` still advances the
// same `DISPATCH_CURSOR`, so fiber B's allocation lands past fiber A's
// still-live region, and when B unwinds through its `dispatch_free`s the
// cursor rewinds back through A's still-referenced pointers. This surfaces
// as `memory access out of bounds` deep inside the runtime-guest itself
// when A resumes and touches its scratch again.
//
// Wall 28b fix: each entry-point call can request its own heap-backed
// scratch region via `scratch_enter_call`. The region is a `Vec<u8>` with
// a per-region cursor; `dispatch_alloc` / `dispatch_free` operate on the
// currently-active region (region 0 = the legacy shared arena; regions ≥ 1
// are per-call heap-backed). The active region is set by
// `scratch_set_active(handle)` — the JS loader captures the fiber's
// current handle before every Suspending await and restores it after.
// Result: two live fibers each hold their own region; concurrent
// allocations never collide.

/// Per-call heap-backed scratch region. `buf.len()` grows on demand up to
/// a soft ceiling well below the u32 cursor arithmetic in the callers.
struct HeapScratch {
    buf: Vec<u8>,
    cursor: usize,
    /// Set by `scratch_exit_call`. A retired region's memory stays
    /// alive so the host can read a return-frame pointer that lives
    /// inside it; the region is dropped by `dispatch_free` the moment
    /// its cursor rewinds back to 0 (i.e. the host's paired
    /// `wasmcm_free` for that return frame). Non-retired regions are
    /// still owned by an in-flight fiber; `dispatch_free` never drops
    /// them on cursor==0 (the fiber may allocate again).
    retired: bool,
}

/// Initial capacity reserved for a fresh per-fiber region.
///
/// The region's `Vec<u8>` can grow on demand, but growing means
/// `Vec::reserve` may reallocate the backing buffer — which invalidates
/// every raw pointer a prior `dispatch_alloc` handed out on this
/// region. Girder's `host_callback_dispatch` (sandwich.rs) does three
/// sequential `dispatch_alloc` calls and then dereferences the earlier
/// pointers; if the third one grew the Vec, the first two would dangle
/// and the follow-up writes trap as "memory access out of bounds".
///
/// Pre-reserving enough to hold a typical turn's peak sidesteps the
/// hazard for the common case. 4 MiB matches wall-21's per-callback
/// scratch cost + comfortable headroom (encode_frame on a modest
/// list<u8> plus a few out-slots) while keeping the per-fiber cost
/// bounded — five live fibers = 20 MiB, small next to the shared
/// arena's 256 MiB static reservation.
///
/// Larger single allocations (nomic-embed-text-v1.5's 500 MiB model
/// bytes) route via the zero-copy `encode_frame` heap path per Wall 22
/// and never touch this region, so this cap does not regress them.
const HEAP_SCRATCH_INITIAL_CAPACITY: usize = 4 * 1024 * 1024;

impl HeapScratch {
    fn new() -> Self {
        // Pre-reserve so a single fiber's sequential allocs stay
        // pointer-stable — see the `HEAP_SCRATCH_INITIAL_CAPACITY`
        // doc-comment. Bytes are only committed to wasm memory on first
        // write, so this is a cheap virtual reservation.
        Self {
            buf: Vec::with_capacity(HEAP_SCRATCH_INITIAL_CAPACITY),
            cursor: 0,
            retired: false,
        }
    }
}

/// Per-fiber region table. Handle 0 is reserved for the shared arena
/// (`DISPATCH_STACK`); handles ≥ 1 index into `HEAP_SCRATCH_REGIONS`
/// after subtracting 1. Freed regions become `None`; the next enter_call
/// reuses the lowest free slot.
static mut HEAP_SCRATCH_REGIONS: Option<Vec<Option<HeapScratch>>> = None;

/// Currently-active scratch handle. 0 = shared arena (legacy);
/// n ≥ 1 = HEAP_SCRATCH_REGIONS[n - 1].
static mut ACTIVE_SCRATCH: u32 = 0;

fn heap_regions() -> &'static mut Vec<Option<HeapScratch>> {
    // SAFETY: single-threaded wasm; module-local static access.
    unsafe {
        if HEAP_SCRATCH_REGIONS.is_none() {
            HEAP_SCRATCH_REGIONS = Some(Vec::new());
        }
        HEAP_SCRATCH_REGIONS.as_mut().expect("just initialised")
    }
}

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
    assert!(
        align.is_power_of_two() && align <= 16,
        "dispatch align out of range"
    );
    if size == 0 {
        return ptr::null_mut();
    }
    // Route to the active region.
    if ACTIVE_SCRATCH == 0 {
        // Legacy shared arena (region 0).
        let base = DISPATCH_STACK.buf.get() as usize;
        let current = base + DISPATCH_CURSOR;
        let aligned = (current + align - 1) & !(align - 1);
        let end = aligned + size;
        if end - base > DISPATCH_STACK_BYTES {
            return ptr::null_mut();
        }
        DISPATCH_CURSOR = end - base;
        aligned as *mut u8
    } else {
        // Per-fiber heap-backed region (handle n → HEAP_SCRATCH_REGIONS[n-1]).
        let idx = (ACTIVE_SCRATCH - 1) as usize;
        let regions = heap_regions();
        let region = match regions.get_mut(idx).and_then(|slot| slot.as_mut()) {
            Some(r) => r,
            None => return ptr::null_mut(),
        };
        // Align the current cursor.
        let base = region.buf.as_ptr() as usize;
        let current = base + region.cursor;
        let aligned = (current + align - 1) & !(align - 1);
        let end = aligned + size;
        // Grow the buffer if it can't hold the aligned allocation. Reserve
        // in generous chunks — the underlying Vec's push amortisation keeps
        // per-call overhead low.
        let needed = end - base;
        if needed > region.buf.capacity() {
            // Wall 28g diag: growth here MOVES the Vec's backing buffer.
            // Any pointer a prior `dispatch_alloc` on this region issued
            // is now dangling — the pre-`HEAP_SCRATCH_INITIAL_CAPACITY`
            // reservation is supposed to keep this event impossible in
            // the common case. Record base+cap before/after so a
            // post-mortem can prove/disprove the hazard fired for this
            // fiber's session.
            let old_cap = region.buf.capacity();
            let old_base_u32 = region.buf.as_ptr() as usize as u32;
            region.buf.reserve(needed - region.buf.len() + 4096);
            let new_cap = region.buf.capacity();
            let new_base_u32 = region.buf.as_ptr() as usize as u32;
            #[allow(clippy::cast_possible_truncation)]
            crate::diag::record(
                crate::diag::op::SCRATCH_GROW,
                (old_cap as u64) | ((old_base_u32 as u64) << 32),
                (new_cap as u64) | ((new_base_u32 as u64) << 32),
            );
        }
        // SAFETY: we just reserved capacity ≥ `needed`. Extending len makes
        // the alignment padding + payload bytes valid to write. All bytes
        // are zeroed for compatibility with callers that may read
        // uninitialised alignment padding (matches DISPATCH_STACK's
        // zero-init behavior).
        if region.buf.len() < needed {
            region.buf.resize(needed, 0);
        }
        // Recompute the pointer AFTER the resize — Vec may have moved.
        let base = region.buf.as_ptr() as usize;
        let aligned = (base + region.cursor + align - 1) & !(align - 1);
        region.cursor = (aligned - base) + size;
        aligned as *mut u8
    }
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
    let addr = ptr as usize;
    // Try the shared arena first (fastest lookup — it's a fixed range).
    let shared_base = DISPATCH_STACK.buf.get() as usize;
    if addr >= shared_base && addr < shared_base + DISPATCH_STACK_BYTES {
        // Pop back to `addr` (LIFO). We compute the new cursor from the
        // pointer, not by subtracting `size`, so trailing padding inside
        // the frame does not accumulate.
        DISPATCH_CURSOR = addr - shared_base;
        let _ = size;
        return;
    }
    // Otherwise the pointer must live inside one of the per-fiber
    // regions. Linear scan to find which — the region table is small
    // (one per live JSPI-suspended fiber) so this is cheap in the
    // amortised case, and correct even when a fiber's `wasmcm_free`
    // for a return-frame allocation is called AFTER another fiber has
    // become the active one (a common pattern: driver.callExport
    // returns, host reads bytes, host calls wasmcm_free — meanwhile
    // another fiber may have entered its own call and set ACTIVE_SCRATCH).
    if let Some(regions) = HEAP_SCRATCH_REGIONS.as_mut() {
        for (i, slot) in regions.iter_mut().enumerate() {
            if let Some(region) = slot.as_mut() {
                let base = region.buf.as_ptr() as usize;
                if addr >= base && addr < base + region.buf.len() {
                    region.cursor = addr - base;
                    // Auto-drop retired regions once their cursor rewinds
                    // to zero. `scratch_exit_call` sets `retired = true`
                    // whenever a fiber exits while it still holds live
                    // dispatch allocations (return-frame the host reads +
                    // frees via `wasmcm_free` after the wasm returns).
                    // Once that final `wasmcm_free` empties the region we
                    // can release the backing `Vec<u8>` — otherwise every
                    // callExport leaks its 4 MiB `HeapScratch` for the
                    // rest of the runtime-guest's lifetime, and a
                    // long-running consumer (browser demo doing a
                    // per-frame snapshot readback) grows guest memory
                    // ~4 MiB per call until it hits the wasm32 4 GiB
                    // ceiling and traps with `unreachable`. Verified
                    // against the graph-web demo — memory growth flatlines
                    // after this drop and ticks run indefinitely.
                    if region.retired && region.cursor == 0 {
                        slot.take();
                    }
                    let _ = i;
                    let _ = size;
                    return;
                }
            }
        }
    }
    // Pointer did not match any live region — mis-wired free, ignore.
    let _ = size;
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
    // Reset both the shared arena and any lingering per-fiber regions.
    // Aborted calls may have left heap regions allocated; free them all
    // (their `Box`ed backing memory returns to the global allocator).
    let mut reclaimed = DISPATCH_CURSOR;
    DISPATCH_CURSOR = 0;
    ACTIVE_SCRATCH = 0;
    if let Some(regions) = HEAP_SCRATCH_REGIONS.as_mut() {
        for slot in regions.iter_mut() {
            if let Some(region) = slot.take() {
                reclaimed = reclaimed.saturating_add(region.cursor);
            }
        }
    }
    reclaimed
}

/// Allocate a fresh per-fiber scratch region and return its handle. The
/// caller is responsible for pairing this with a `scratch_exit_call`
/// (called on normal + trap return of the wasm entry-point).
///
/// Handle 0 is never returned — that's reserved for the legacy shared
/// arena. The lowest freed slot in the region table is reused so the
/// handle space stays compact under long-running workloads.
///
/// # Safety
///
/// Mutates the module-local region table. Single-threaded wasm.
pub unsafe fn scratch_enter_call() -> u32 {
    let regions = heap_regions();
    // Find the first free slot for reuse; otherwise push a new one.
    let idx = if let Some((i, slot)) = regions.iter_mut().enumerate().find(|(_, s)| s.is_none()) {
        *slot = Some(HeapScratch::new());
        i
    } else {
        regions.push(Some(HeapScratch::new()));
        regions.len() - 1
    };
    // Handle = idx + 1 (0 reserved).
    let handle = (idx + 1) as u32;
    ACTIVE_SCRATCH = handle;
    handle
}

/// Free a per-fiber scratch region previously returned by
/// [`scratch_enter_call`]. Leaves the active handle unchanged if it
/// wasn't the one being freed; otherwise falls back to handle 0 (the
/// legacy shared arena).
///
/// # Safety
///
/// Mutates the module-local region table. Single-threaded wasm.
pub unsafe fn scratch_exit_call(handle: u32) {
    if handle == 0 {
        return;
    }
    let idx = (handle - 1) as usize;
    let regions = heap_regions();
    if let Some(Some(region)) = regions.get_mut(idx) {
        if region.cursor == 0 {
            // Nothing left in the region — drop it immediately (fiber
            // held no return-frame pointer, or the frame was already
            // freed inline).
            regions[idx] = None;
        } else {
            // Region still holds live bytes (typically the return-frame
            // the caller will read and then free via `wasmcm_free`).
            // Mark retired so `dispatch_free` drops the slot as soon
            // as the cursor rewinds to 0.
            region.retired = true;
        }
    }
    if ACTIVE_SCRATCH == handle {
        ACTIVE_SCRATCH = 0;
    }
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
    // Wall 28b: returns the currently-active region HANDLE (not a cursor).
    // Handle 0 = legacy shared arena; handles ≥ 1 = per-fiber heap-backed
    // regions. The JS loader captures this before every Suspending await
    // and restores it via `scratch_set_active` after — a fiber gets its
    // own region back on resume even if an interleaved fiber changed the
    // active handle while it was suspended.
    ACTIVE_SCRATCH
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
    // Wall 28b: set the active region HANDLE. Handle 0 selects the legacy
    // shared arena; handles ≥ 1 select a per-fiber heap-backed region
    // (must be a live handle from a prior `scratch_enter_call`).
    //
    // A handle that indexes a `None` (freed) slot silently falls back to
    // 0 rather than trapping — that way a mis-wired restore degrades to
    // "use the shared arena for one call" instead of hard-failing.
    if handle == 0 {
        ACTIVE_SCRATCH = 0;
        return;
    }
    let idx = (handle - 1) as usize;
    if let Some(regions) = HEAP_SCRATCH_REGIONS.as_ref() {
        if let Some(Some(_)) = regions.get(idx) {
            ACTIVE_SCRATCH = handle;
            return;
        }
    }
    // Handle refers to a slot that was never allocated or was freed —
    // fall back to shared arena for safety.
    ACTIVE_SCRATCH = 0;
}
