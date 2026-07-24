//! Guest-dispatch callback protocol — spec-encoded frame helpers +
//! real resource constructor. Cross-instance import wiring is
//! deferred pending a shared-Store refactor of `CoreInstance` — see
//! notes below.
//!
//! # Protocol summary (dispatcher-frame v1)
//!
//! Authoritative source: `docs/dispatcher-frame.md` at the wasm-cm
//! repo root. The guest CM runtime exports three functions:
//!
//! ```text
//! wasmcm_alloc:    (size: u32, align: u32) -> ptr: u32
//! wasmcm_free:     (ptr: u32, size: u32)
//! wasmcm_dispatch: (callback_id: u64, arg_ptr: u32) -> result_ptr: u32
//! ```
//!
//! Note: the WIT comment on `resource guest-dispatch` claims a
//! three-param dispatch `(callback-id, arg-ptr, arg-len)`, but the
//! runtime-guest source at
//! `crates/wasmcm-runtime-guest/src/exports.rs:98` and dispatcher-
//! frame.md v1 both agree on TWO params (`callback_id, arg_ptr`) with
//! length embedded in the frame layout itself. The WIT comment is
//! outdated; this crate follows v1.
//!
//! # Invocation sequence (host adapter, given callback-id + args + sig)
//!
//! ```text
//! 1. arg_size, arg_align = frame_size(sig.params), frame_align(sig.params)
//! 2. arg_ptr = wasmcm_alloc(arg_size, arg_align)
//! 3. write_frame(arg_ptr, sig.params, args)
//! 4. result_ptr = wasmcm_dispatch(callback_id, arg_ptr)
//! 5. results = read_frame(result_ptr, sig.results)
//! 6. wasmcm_free(result_ptr, frame_size(sig.results))
//! 7. wasmcm_free(arg_ptr, arg_size)
//! ```
//!
//! Empty results: `result_ptr` is undefined and MUST NOT be freed.
//! Empty args: implementations MAY skip alloc/free (pass arg_ptr = 0).
//!
//! # Frame layout (per dispatcher-frame v1 §Layout)
//!
//! | val-type   | bytes | align |
//! |------------|------:|------:|
//! | i32        |     4 |     4 |
//! | i64        |     8 |     8 |
//! | f32        |     4 |     4 |
//! | f64        |     8 |     8 |
//! | v128       |    16 |    16 |
//! | funcref    |     8 |     8 |
//! | externref  |     8 |     8 |
//!
//! Frame size = last-value-offset rounded up to frame alignment
//! (= max value alignment; 1 if empty).
//!
//! # Cross-instance blocker
//!
//! `wasmtime::Instance`, `Func`, `Memory`, `Table`, `Global` are
//! **Store-bound**: passing a handle from one `Store<T>` to another
//! panics. Our current `CoreInstance` design owns its own
//! `Store<()>` per instance (matching wasi-io's pattern), so calling
//! `instantiate(module, imports)` where an import references a
//! resource owned by a DIFFERENT `CoreInstance` is not possible.
//!
//! Resolution: refactor `CoreInstance` to hold an `Rc<RefCell<Store<()>>>`
//! so multiple instances can share one store. The dispatcher's store
//! becomes shared with the target instance at `instantiate` time
//! when function bindings are present, and imported memory/table/
//! global bindings similarly force store-sharing with their source.
//!
//! That refactor touches every wasmtime call-site (~15 methods) and
//! is deferred to a follow-up iteration. This iteration ships the
//! resource + frame-layout helpers so the WIT-level composition
//! step works and the outstanding gap is well-specified.

use crate::bindings::wasmcm::host::core_engine as ce;

/// Metadata for a registered guest-dispatch. Stored in the
/// ResourceTable.
///
/// The `dispatcher_instance_id` is the raw rep of a
/// `Resource<CoreInstance>` — the caller-side view types don't cross
/// this crate's public API, so we store the rep and cast at lookup
/// time. `export_name` is the name of the dispatch export
/// (typically `"wasmcm_dispatch"`).
pub struct GuestDispatch {
    pub dispatcher_instance_id: u32,
    pub export_name: String,
}

/// Byte size of a single core value type per dispatcher-frame v1.
pub const fn value_bytes(t: &ce::CoreValType) -> u32 {
    match t {
        ce::CoreValType::I32 | ce::CoreValType::F32 => 4,
        ce::CoreValType::I64
        | ce::CoreValType::F64
        | ce::CoreValType::Funcref
        | ce::CoreValType::Externref => 8,
        ce::CoreValType::V128 => 16,
    }
}

/// Natural alignment of a single core value type. For every
/// core-Wasm type dispatcher-frame v1 defines, alignment == bytes.
pub const fn value_align(t: &ce::CoreValType) -> u32 {
    value_bytes(t)
}

/// Compute (frame_size, frame_align) for a sequence of value types
/// per dispatcher-frame v1 §Layout. Empty sequence yields (0, 1).
pub fn frame_layout(types: &[ce::CoreValType]) -> (u32, u32) {
    if types.is_empty() {
        return (0, 1);
    }
    let mut offset: u32 = 0;
    let mut max_align: u32 = 1;
    for t in types {
        let align = value_align(t);
        let bytes = value_bytes(t);
        if align > max_align {
            max_align = align;
        }
        offset = align_up(offset, align);
        offset = offset.saturating_add(bytes);
    }
    let total = align_up(offset, max_align);
    (total, max_align)
}

/// Compute individual field offsets for values in a frame, in order.
/// Returns (offsets, total_size, frame_align).
pub fn frame_offsets(types: &[ce::CoreValType]) -> (Vec<u32>, u32, u32) {
    let mut offsets = Vec::with_capacity(types.len());
    if types.is_empty() {
        return (offsets, 0, 1);
    }
    let mut offset: u32 = 0;
    let mut max_align: u32 = 1;
    for t in types {
        let align = value_align(t);
        let bytes = value_bytes(t);
        if align > max_align {
            max_align = align;
        }
        offset = align_up(offset, align);
        offsets.push(offset);
        offset = offset.saturating_add(bytes);
    }
    let total = align_up(offset, max_align);
    (offsets, total, max_align)
}

const fn align_up(x: u32, align: u32) -> u32 {
    // align is a power of two per the spec; standard alignment formula.
    (x + align - 1) & !(align - 1)
}
