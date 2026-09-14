//! Wall 28e diagnostic trace ring. Post-mortem observability for
//! concurrent-JSPI-stack corruption in the runtime-guest.
//!
//! # Why this exists
//!
//! `girder`'s `loop_recv_reply` scenario reliably traps `memory access
//! out of bounds` deep inside the runtime-guest interpreter (not the
//! workload). Three independent mitigations targeting the plausible
//! concurrency vectors have been ruled out empirically:
//!
//! - Wall 28 / 28b: per-fiber scratch regions (scratch corruption
//!   ruled out).
//! - Wall 28c: JS-side suspend-aware execLock (verified interleaves
//!   correctly; trap still fires — concurrency at the callExport
//!   granularity ruled out).
//! - Wall 28d: pre-reserve `state.instances` Vec capacity (documented
//!   Wall 27 UB window closed; trap still fires).
//!
//! The corruption must be inside `RuntimeInstance` or `HostEngineWasm`
//! state mutated during a call that a concurrent fiber observes
//! clobbered on resume. Reasoning from the wasm-level stack trace
//! alone has hit a wall — this ring gives us structured evidence.
//!
//! # What it records
//!
//! Ring of [`DiagEntry`] rows, each stamped with:
//!
//! - `seq`: monotonic counter, oldest-to-newest.
//! - `fiber`: the active scratch handle at the time of the event
//!   (0 = shared arena). This is the closest thing to a "fiber id"
//!   the runtime-guest has after Wall 28b.
//! - `op`: an opcode ([`DiagOp`]) naming the checkpoint.
//! - `data0` / `data1`: op-specific payloads (instance id, cache
//!   key hash, Vec ptr/len, whatever's useful for the specific op).
//!
//! # How to use it
//!
//! Instrument call-boundary hooks in `wasmcm_call_export_v2` and any
//! runtime-internal mutation the trap might depend on. After a
//! `loop_recv_reply` failure, call [`crate::exports::wasmcm_diag_dump`]
//! (a new export defined alongside the ring) from the JS harness and
//! parse the returned frame to identify the specific mutation pattern
//! that broke.
//!
//! # Not `Sync`
//!
//! wasm32-unknown-unknown is single-threaded; the ring lives in a
//! `static mut` for zero overhead when disabled.

use core::cell::UnsafeCell;

/// One trace-ring entry. 32 bytes for a stable wire layout the JS
/// side reads directly from wasm memory. `#[repr(C)]`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DiagEntry {
    /// Monotonic seq — helps a reader align dumps across multiple
    /// snapshots and see wraparound.
    pub seq: u64,
    /// Op code — see [`DiagOp`] for the taxonomy.
    pub op: u32,
    /// Active scratch handle at record time. 0 = shared arena
    /// (a caller that never entered a per-fiber region);
    /// n ≥ 1 = per-fiber region.
    pub fiber: u32,
    /// Op-specific payload. Interpretation documented on [`DiagOp`].
    pub data0: u64,
    /// Op-specific payload #2.
    pub data1: u64,
}

impl DiagEntry {
    const ZERO: Self = Self {
        seq: 0,
        op: 0,
        fiber: 0,
        data0: 0,
        data1: 0,
    };
}

/// Op taxonomy. Add entries as instrumentation grows. Numbers are
/// stable — a JS reader keys off them, so extend at the tail rather
/// than inserting.
pub mod op {
    /// Entry to `wasmcm_call_export_v2`. `data0 = instance_handle`,
    /// `data1 = arg_frame_len`.
    pub const CALL_EXPORT_ENTER: u32 = 1;
    /// Exit from `wasmcm_call_export_v2`, success path. `data0 =
    /// instance_handle`, `data1 = result_ptr` (0 for empty result).
    pub const CALL_EXPORT_EXIT_OK: u32 = 2;
    /// Exit from `wasmcm_call_export_v2`, error path. `data0 =
    /// instance_handle`, `data1 = err tag`.
    pub const CALL_EXPORT_EXIT_ERR: u32 = 3;
    /// About to invoke `Runtime::instantiate_with_imports` from the
    /// WIT-side path. `data0 = component_handle`, `data1 = import_count`.
    pub const WIT_INSTANTIATE_ENTER: u32 = 10;
    /// Returned from `Runtime::instantiate_with_imports`. `data0 =
    /// instance_handle` (0 on error), `data1 = ok? 1 : 0`.
    pub const WIT_INSTANTIATE_EXIT: u32 = 11;
    /// About to invoke `RuntimeInstance::call_export` from the WIT-side
    /// path. `data0 = instance_slot`, `data1 = args_len`.
    pub const WIT_CALL_EXPORT_ENTER: u32 = 20;
    /// Returned from `RuntimeInstance::call_export`. `data0 =
    /// instance_slot`, `data1 = ok? 1 : 0`.
    pub const WIT_CALL_EXPORT_EXIT: u32 = 21;
    /// Host callback dispatched (embedder-callbacks::host-call about
    /// to fire). `data0 = (provider_handle << 32) | func_idx`,
    /// `data1 = args_len`.
    pub const HOST_CALLBACK_ENTER: u32 = 30;
    /// Host callback returned. `data0 = provider_handle`,
    /// `data1 = ok? result_len : ~err_len`.
    pub const HOST_CALLBACK_EXIT: u32 = 31;
    /// Pointer capture for a Wall 27 raw-pointer-into-state pattern.
    /// `data0 = raw_ptr_as_u64`, `data1 = tag` (10 = instance_ptr,
    /// 11 = engine_ptr, 12 = component_ptr, ...).
    pub const RAW_PTR_CAPTURE: u32 = 40;
    /// `state.instances.push(...)` about to fire. `data0 = old_len`,
    /// `data1 = old_capacity`.
    pub const INSTANCES_PUSH: u32 = 50;
    /// After push. `data0 = new_len`, `data1 = new_capacity`.
    /// If `new_capacity` != prior `INSTANCES_PUSH.data1`, the Vec
    /// reallocated — every raw-pointer capture from a prior fiber is
    /// now dangling.
    pub const INSTANCES_PUSHED: u32 = 51;
    /// Component registered — Vec push. Same shape as INSTANCES_*.
    pub const COMPONENTS_PUSH: u32 = 52;
    pub const COMPONENTS_PUSHED: u32 = 53;
    /// Host provider registered.
    pub const HOST_PROVIDERS_PUSH: u32 = 54;
    pub const HOST_PROVIDERS_PUSHED: u32 = 55;
    /// Wall 28b diag: `wasmcm_scratch_enter_call` fired. `data0` = returned
    /// handle (1-based; 0 means the machinery is disabled). `data1` = 0.
    pub const SCRATCH_ENTER: u32 = 70;
    /// Wall 28b diag: `wasmcm_scratch_exit_call` fired. `data0` = handle
    /// being released. `data1` = 0.
    pub const SCRATCH_EXIT: u32 = 71;

    /// Wall 28f: panic hook fired. `data0` = source-line hash (fnv-1a of
    /// "file:line" string), `data1` = message-first-word hash. Actual
    /// message goes to the panic-message ring (see [`crate::diag::last_panic_message`]).
    pub const PANIC_HOOK: u32 = 80;

    /// About to call `RuntimeInstance::call_export` from
    /// `wasmcm_call_export_v2`. `data0` = instance_handle,
    /// `data1` = method-name-first-8-chars-as-u64.
    pub const PRE_CALL_EXPORT: u32 = 90;
    /// Returned from `RuntimeInstance::call_export` (Ok or Err). `data0`
    /// = instance_handle, `data1` = 1 if Ok else 0.
    pub const POST_CALL_EXPORT: u32 = 91;

    /// A `dispatch_alloc` on a per-fiber `HeapScratch` region triggered a
    /// `Vec::reserve` that MOVED the backing buffer to a new address.
    /// Every raw pointer a prior `dispatch_alloc` handed out on this
    /// region is now dangling. If this op fires while any earlier
    /// dispatch pointer is still live (e.g. a `frame_ptr` written before
    /// the second `dispatch_alloc` for `out_slots` inside
    /// `HostEngineWasm::call`), the immediately-following host_call sees
    /// garbage — and any Rust heap chunk adjacent to the old buffer that
    /// gets subsequently freed can trip dlmalloc's `validate_size`.
    ///
    /// `data0` packs `(old_capacity as u32) | ((old_base as u32) << 32)`;
    /// `data1` packs `(new_capacity as u32) | ((new_base as u32) << 32)`.
    /// Both bases are wasm32 pointers so the truncation is exact.
    pub const SCRATCH_GROW: u32 = 100;

    /// Wall 28h phase brackets emitted by
    /// `RuntimeInstance::call_export_core` via `HostEngine::diag_probe`.
    /// Every ENTER has a matching EXIT UNLESS the phase trapped/panicked
    /// — the phase whose ENTER is orphaned before `PANIC_HOOK` is the
    /// corruption site. `data0` = phase-specific tag (see comments);
    /// `data1` = phase-specific length / count.
    ///
    /// Lower params (walks args, may realloc into guest linear memory).
    pub const MARSHAL_LOWER_ENTER: u32 = 110;
    /// Paired exit for [`MARSHAL_LOWER_ENTER`].
    pub const MARSHAL_LOWER_EXIT: u32 = 111;
    /// Invoke core func (`engine.call(core_func, &host_args)`). This is
    /// where JSPI suspension actually happens.
    pub const ENGINE_CALL_ENTER: u32 = 112;
    /// Paired exit for [`ENGINE_CALL_ENTER`].
    pub const ENGINE_CALL_EXIT: u32 = 113;
    /// Lift results (reads back core results, may load from guest
    /// linear memory).
    pub const MARSHAL_LIFT_ENTER: u32 = 114;
    /// Paired exit for [`MARSHAL_LIFT_ENTER`].
    pub const MARSHAL_LIFT_EXIT: u32 = 115;
    /// Post-return callback (declared via `(post-return)` canon opt);
    /// fires AFTER lift on the automatic-mode path in `call_export`.
    pub const POST_RETURN_ENTER: u32 = 116;
    /// Paired exit for [`POST_RETURN_ENTER`].
    pub const POST_RETURN_EXIT: u32 = 117;
    /// `codec::encode_frame(&results)` in `wasmcm_call_export_v2` after
    /// `call_export` returns Ok(results). Allocates a Vec<u8>; the drop
    /// of that Vec on the return path is where dlmalloc's `validate_size`
    /// has been tripping in the facade-render-probe.
    pub const ENCODE_FRAME_ENTER: u32 = 118;
    /// Paired exit for [`ENCODE_FRAME_ENTER`].
    pub const ENCODE_FRAME_EXIT: u32 = 119;

    /// Wall 28i drop-probes: the trap window is the return-path Rust
    /// destructor sequence in `wasmcm_call_export_v2`, AFTER
    /// `CALL_EXPORT_EXIT_OK` fires. Rust drops locals in reverse order
    /// of declaration; the surviving allocated Vecs at that point are
    /// (in drop order) `frame`, `results`, `args`. Explicit `drop()`
    /// calls bracketed by these ops let a post-mortem pin which Vec's
    /// dlmalloc `free` trips `validate_size`. `data0` = probe stage
    /// (see below); `data1` = 0.
    pub const DROP_PROBE_PRE_FRAME: u32 = 120;
    /// After `drop(frame)`; before `drop(results)`.
    pub const DROP_PROBE_POST_FRAME: u32 = 121;
    /// After `drop(results)`; before `drop(args)`.
    pub const DROP_PROBE_POST_RESULTS: u32 = 122;
    /// After `drop(args)`; final cleanup complete.
    pub const DROP_PROBE_POST_ARGS: u32 = 123;

    /// Wall 28i²: per-element bracket while draining `args` via
    /// `Vec::pop()` before the empty shell's own drop. `data0` =
    /// element index remaining in args after pop; `data1` =
    /// [`ComponentValue`] tag byte (see `wasmcm_value_codec::codec`
    /// TAG_* constants — Str=13, List=14, ListU8View=15, etc.).
    /// If the trap fires between `ARG_ELEM_MID` and `ARG_ELEM_POST`
    /// for a specific index, that element's INNER allocation is what
    /// dlmalloc trips on.
    pub const ARG_ELEM_MID: u32 = 124;
    /// Paired post for [`ARG_ELEM_MID`].
    pub const ARG_ELEM_POST: u32 = 125;
    /// About to drop the drained (empty) `args` Vec shell.
    pub const ARGS_SHELL_PRE: u32 = 126;
    /// Shell drop completed — the `args.capacity()`-byte backing
    /// buffer's `free` did not trip.
    pub const ARGS_SHELL_POST: u32 = 127;
    /// Snapshot at call entry of `args`'s fat pointer + capacity, so a
    /// pre-drop comparison can detect if the Vec's own meta was
    /// clobbered. `data0` = `args.as_ptr() as u32`;
    /// `data1` = `(args.capacity() as u32) | ((args.len() as u32) << 32)`.
    pub const ARGS_META_ENTRY: u32 = 128;
    /// Same snapshot immediately before draining. If the values differ
    /// from [`ARGS_META_ENTRY`], the Vec's fat pointer was mutated
    /// (impossible via safe Rust; UB from raw-pointer aliasing).
    pub const ARGS_META_PRE_DROP: u32 = 129;

    /// Wall 28j: raw read of the 16 bytes immediately preceding
    /// `args.as_ptr()`. dlmalloc places the chunk metadata (prev_size +
    /// size+flags on 32-bit wasm = 8 bytes) at `ptr - 8`, and the tail
    /// of the previous chunk sits at `ptr - 16` when the chunks are
    /// contiguous. Comparing this reading at [`ARGS_META_ENTRY`] and at
    /// [`ARGS_META_PRE_DROP`] shows whether the corruption is IN args's
    /// header (data0 differs) or in the tail of the adjacent chunk
    /// (data1 differs). Both intact but validate_size still trips ⇒
    /// corruption is farther away in the chunk graph.
    ///
    /// `data0` = little-endian u64 at `args.as_ptr() - 8` (chunk hdr).
    /// `data1` = little-endian u64 at `args.as_ptr() - 16` (prev tail).
    pub const ARGS_CHUNK_HEADER_ENTRY: u32 = 130;
    /// Paired reading at pre-drop time. See [`ARGS_CHUNK_HEADER_ENTRY`].
    pub const ARGS_CHUNK_HEADER_PRE_DROP: u32 = 131;

    /// Wall 28k: one u64 word from the neighborhood of `args.as_ptr()`
    /// at CALL ENTRY time. `data0` low 32 = signed offset (bytes)
    /// relative to `args.as_ptr()`; high 32 = 0. `data1` = the u64
    /// read at that offset. A single call emits many of these to
    /// dump a window on either side of args.
    pub const NEIGHBOR_WORD_ENTRY: u32 = 132;
    /// Paired reading at pre-drop. Diff vs [`NEIGHBOR_WORD_ENTRY`]
    /// at the same offset pinpoints exactly which byte-window changed.
    pub const NEIGHBOR_WORD_PRE_DROP: u32 = 133;
    /// Snapshot AFTER per-element `args.pop() + drop(elem)` completes,
    /// but BEFORE the empty shell drop. If an element's inner drop
    /// mutates memory near args (e.g. UAF via aliased Vec), the diff
    /// vs [`NEIGHBOR_WORD_PRE_DROP`] shows exactly which word changed.
    pub const NEIGHBOR_WORD_POST_ELEMS: u32 = 134;

    /// Wall 28p reproducer support: one u64 word of raw arg-frame
    /// bytes captured at the top of `wasmcm_call_export_v2`. Emitted
    /// in a burst (up to 16 words = 128 bytes) so a later post-mortem
    /// can transcribe the exact frame content that produced a trap
    /// into the wasmtime-side reproducer at
    /// `adapters/wasmtime-core/tests/wall_28p_reproducer.rs`. `data0`
    /// low 32 = byte offset into the frame; `data1` = raw u64 read
    /// at that offset. Guarded on `arg_frame_len > 0` at the call
    /// site — no emission for empty arg frames.
    pub const CALL_EXPORT_ARG_BYTE: u32 = 142;

    /// Wall 28m: dlmalloc chunk-graph walk. Starting at args's own
    /// chunk (`args.as_ptr() - 8`), follow `next = current + (head & !7)`
    /// forward up to N steps, one diag entry per chunk. `data0` low 32 =
    /// signed byte offset from args's chunk to this chunk; high 32 = 0.
    /// `data1` = the raw 8 bytes at this chunk's start: low 32 = prev_foot,
    /// high 32 = head (size + flags). A chunk with `head & FLAG_BITS ==
    /// 0` (mmapped-flagged) or a `head` size of zero means the walker
    /// stops — usually the "top" chunk sentinel.
    pub const CHUNK_WALK_FORWARD: u32 = 135;
    /// Wall 28n: heap-wide chunk-graph walker that emits an entry ONLY
    /// when a chunk header looks corrupt (size < 16 or size > 4 MiB).
    /// This lets the walker cross many thousands of chunks without
    /// flooding the ring. `data0` low 32 = offset from walk start;
    /// `data1` = the raw 8 bytes at that chunk position.
    pub const CHUNK_WALK_ANOMALY: u32 = 136;
    /// Walker termination summary. `data0` = chunks visited;
    /// `data1` = total bytes traversed (final offset).
    pub const CHUNK_WALK_END: u32 = 137;

    /// Wall 28n²: payload bytes of an anomalous chunk. Emitted right
    /// after [`CHUNK_WALK_ANOMALY`] with 4 records covering the 32
    /// bytes immediately following the corrupt chunk header (i.e. what
    /// the chunk's user data or free-list pointers would be). Lets a
    /// post-mortem pattern-match against known serialisations (codec
    /// frame bytes, ComponentValue::Str payload, etc.) to identify
    /// which Rust allocation is doing the OOB write.
    ///
    /// `data0` low 32 = payload offset (0, 8, 16, 24) relative to the
    /// anomalous chunk's start; `data1` = raw 8 bytes at that offset.
    pub const CHUNK_WALK_ANOMALY_BYTES: u32 = 138;

    /// Wall 28o: heap-wide anomaly walk fired at a NAMED checkpoint
    /// inside `wasmcm_call_export_v2`. `data0` low 32 = checkpoint id
    /// (see below); `data1` = 0. Pairs with subsequent
    /// [`CHUNK_WALK_ANOMALY`] / [`CHUNK_WALK_END`] records so a
    /// post-mortem sees which call-phase introduced the corruption.
    ///
    /// Checkpoint IDs:
    ///   1 = after `codec::decode_frame(arg_bytes)` — pre-call baseline
    ///   2 = after `(*instance_ptr).call_export(...)` returns Ok(results)
    ///   3 = after `codec::encode_frame(&results)`
    ///   4 = right before `drop(args)` (the classic pre-drop checkpoint)
    pub const CHUNK_WALK_CHECKPOINT: u32 = 139;

    /// Wall 28p: right before we hand args to alloc::dealloc. `data0` =
    /// args.as_ptr() as u32; `data1` = (layout_size as u32) |
    /// ((layout_align as u32) << 32). The very last diag entry emitted
    /// before dealloc is called. If the panic fires on the immediately
    /// following free, these are the exact values passed.
    pub const EXPLICIT_DEALLOC_ARGS: u32 = 140;
    /// Fires AFTER the explicit dealloc returns. If we never see it,
    /// the dealloc itself trapped.
    pub const EXPLICIT_DEALLOC_DONE: u32 = 141;
}

/// Ring capacity. Power of two; wraparound is legal (`seq` distinguishes).
pub const RING_CAP: usize = 2048;

#[repr(C, align(16))]
struct DiagRing {
    entries: UnsafeCell<[DiagEntry; RING_CAP]>,
}

unsafe impl Sync for DiagRing {}

static DIAG_RING: DiagRing = DiagRing {
    entries: UnsafeCell::new([DiagEntry::ZERO; RING_CAP]),
};
static mut DIAG_CURSOR: usize = 0;
static mut DIAG_SEQ: u64 = 0;
static mut DIAG_ENABLED: bool = false;

/// Turn recording on. Idempotent; safe to call from JS at any time.
///
/// # Safety
///
/// Single-threaded wasm; leaf write.
pub unsafe fn enable() {
    DIAG_ENABLED = true;
}

/// Turn recording off. Doesn't clear the ring — a subsequent
/// [`dump`] still sees the last N events.
///
/// # Safety
///
/// Single-threaded wasm; leaf write.
pub unsafe fn disable() {
    DIAG_ENABLED = false;
}

/// Read whether recording is enabled. Zero-cost callers use this to
/// short-circuit heavier probe work (neighbor dumps, chunk walkers,
/// header snapshots) that would otherwise do real reads even when
/// every downstream `record` call is a no-op.
///
/// # Safety
///
/// Single-threaded wasm; leaf read of the module-local bool.
#[inline]
#[must_use]
pub unsafe fn is_enabled() -> bool {
    DIAG_ENABLED
}

/// Record one event. Cheap and inlined-ish. No-op when disabled.
///
/// # Safety
///
/// Single-threaded wasm; mutates the module-local ring cursor.
#[inline]
pub unsafe fn record(op: u32, data0: u64, data1: u64) {
    if !DIAG_ENABLED {
        return;
    }
    let fiber = crate::allocator::scratch_get_active();
    DIAG_SEQ = DIAG_SEQ.wrapping_add(1);
    let entry = DiagEntry {
        seq: DIAG_SEQ,
        op,
        fiber,
        data0,
        data1,
    };
    let entries = &mut *DIAG_RING.entries.get();
    entries[DIAG_CURSOR] = entry;
    DIAG_CURSOR = (DIAG_CURSOR + 1) & (RING_CAP - 1);
}

/// Copy the ring's current contents into a caller-supplied buffer of
/// `RING_CAP` [`DiagEntry`]s. Oldest-first. Entries with seq == 0 are
/// empty slots (ring not full yet). Returns the number of NON-EMPTY
/// entries written.
///
/// The buffer is expected to be `RING_CAP * size_of::<DiagEntry>()`
/// bytes = `2048 * 32 = 65536` bytes. Any smaller buffer truncates.
///
/// # Safety
///
/// `out_ptr` must point at a writable region of at least `out_cap`
/// bytes. Single-threaded wasm.
pub unsafe fn dump(out_ptr: *mut u8, out_cap: usize) -> usize {
    let entry_size = core::mem::size_of::<DiagEntry>();
    let n = core::cmp::min(RING_CAP, out_cap / entry_size);
    if n == 0 {
        return 0;
    }
    let entries = &*DIAG_RING.entries.get();
    // Emit oldest-first: start from DIAG_CURSOR (the next-to-write slot,
    // i.e. the oldest live slot in a full ring) and wrap.
    let mut written = 0usize;
    let mut nonzero = 0usize;
    for i in 0..n {
        let src_idx = (DIAG_CURSOR + i) & (RING_CAP - 1);
        let src = entries[src_idx];
        let dst = out_ptr.add(written * entry_size).cast::<DiagEntry>();
        dst.write_unaligned(src);
        if src.seq != 0 {
            nonzero += 1;
        }
        written += 1;
    }
    let _ = written;
    nonzero
}

/// Wall 28f: last panic message captured (best-effort; overwritten on
/// each panic). 512-byte fixed buffer + used length so JS can read it
/// via a dedicated export.
static mut PANIC_MSG: [u8; 512] = [0; 512];
static mut PANIC_MSG_LEN: usize = 0;

/// Record a panic message so a later `wasmcm_diag_last_panic_message`
/// dump can hand it back to the host. Called from the crate's panic
/// hook. Safe on wasm32-unknown-unknown (single-threaded).
///
/// # Safety
///
/// Single-threaded wasm; mutates the module-local `PANIC_MSG` buffer.
pub unsafe fn record_panic_message(msg: &str) {
    let bytes = msg.as_bytes();
    let n = core::cmp::min(bytes.len(), PANIC_MSG.len());
    for i in 0..n {
        PANIC_MSG[i] = bytes[i];
    }
    PANIC_MSG_LEN = n;
}

/// Copy the last panic message into a caller-supplied buffer. Returns
/// the number of bytes written.
///
/// # Safety
///
/// `out_ptr` must reference a writable region of at least `out_cap`
/// bytes. Single-threaded wasm.
pub unsafe fn dump_panic_message(out_ptr: *mut u8, out_cap: usize) -> usize {
    let n = core::cmp::min(PANIC_MSG_LEN, out_cap);
    for i in 0..n {
        *out_ptr.add(i) = PANIC_MSG[i];
    }
    n
}

/// Reset the ring to empty. Useful before a targeted repro run.
///
/// # Safety
///
/// Single-threaded wasm.
pub unsafe fn clear() {
    let entries = &mut *DIAG_RING.entries.get();
    for e in entries.iter_mut() {
        *e = DiagEntry::ZERO;
    }
    DIAG_CURSOR = 0;
    DIAG_SEQ = 0;
}
