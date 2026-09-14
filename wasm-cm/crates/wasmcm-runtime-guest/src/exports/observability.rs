//! Observability + drop-observer + stream + R3-Lower A/B knob externs.
//!
//! Small independent extern families, grouped here because they share
//! a common shape (runtime probe / registration surface, not a hot
//! entry point) and would each be too small to warrant its own
//! sibling.
//!
//! * §15.9 trace-ring dump — copies `wasmcm_runtime`'s diagnostic
//!   ring into caller-provided memory.
//! * Stream reads (Path B — see `docs/decisions.md#d-003` in
//!   elena-wasm) — `stream_read` + `stream_is_closed`.
//! * nm3 (F2 landing) imported-resource-drop observer registration.
//! * R3-Lower observability + A/B knob (ADR-009 Phase 2).

#![allow(
    clippy::cast_ptr_alignment,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use alloc::sync::Arc;

use wasmcm_runtime::RuntimeError;

use crate::allocator::dispatch_alloc;
use crate::codec;
use crate::host_imports as h;
use crate::runtime_state::with_state;

use super::entry_points::write_err;

// -----------------------------------------------------------------
// §15.9 diagnostic trace-ring dump.
// -----------------------------------------------------------------

/// Copy `wasmcm_runtime`'s diagnostic trace ring into caller-provided
/// memory. Returns the number of bytes written (clamped to
/// `out_len`). Full-lossless dump is 8196 bytes: 256 entries × 32
/// bytes + 4-byte monotonic write cursor at the tail.
///
/// Entry wire layout (repr(C), 32 bytes):
///
/// ```text
///   u8  op          // 1=set, 2=get, 3=begin_task, 4=end_task
///   u8  pad[3]
///   u32 task_id
///   u32 slot
///   u32 pad2
///   u64 value_lo
///   u64 value_hi
/// ```
///
/// Written entries live at `entries[i % 256]` where `i` runs
/// `0..cursor`; a cursor > 256 indicates wrap-around. Callers should
/// walk from `(cursor - 256).max(0) .. cursor` for chronological
/// order.
///
/// # Safety
///
/// `out_ptr` must reference a writable guest-memory region of at
/// least `out_len` bytes. Zero `out_ptr` or `out_len` is a safe no-op.
#[no_mangle]
pub extern "C" fn wasmcm_trace_dump(out_ptr: u32, out_len: u32) -> u32 {
    if out_ptr == 0 || out_len == 0 {
        return 0;
    }
    // SAFETY: caller warrants the buffer per doc; wasm32 is single-
    // threaded so nothing else is writing here concurrently.
    let out = unsafe { core::slice::from_raw_parts_mut(out_ptr as *mut u8, out_len as usize) };
    #[allow(clippy::cast_possible_truncation)]
    let written = wasmcm_runtime::trace_dump(out) as u32;
    written
}

// -----------------------------------------------------------------------------
// Stream reads (Path B — see docs/decisions.md#d-003 in elena-wasm).
//
// JS-side consumers drive `canon stream.read` against a lifted
// `stream<T>` handle via these two exports. Element-typed in-band
// lifting (Path A generalization with TAG_STREAM carrying element
// metadata) is deferred; for now, JS reads a value frame containing
// zero or more lifted `ComponentValue`s, and polls `is_closed` to
// know when the writer has dropped and no more items are coming.
// -----------------------------------------------------------------------------

/// Drain up to `max` items from the readable end of a `stream<T>`
/// handle owned by `instance_handle`. Returns a pointer to an
/// encoded value frame (same shape as [`wasmcm_call_export_v2`]'s
/// return frame — a list of lifted `ComponentValue`s).
///
/// Returns `0` and writes to `out_err_ptr` on error (stale handle,
/// wrong end, reader dropped). An empty frame (0 items) is
/// returned as a non-zero pointer with no error — the caller should
/// poll again if the writer is still alive (check
/// [`wasmcm_stream_is_closed`]).
///
/// # Safety
///
/// `out_err_ptr` must reference a 16-byte writable region or be
/// zero. Returned pointer, if non-zero, references a
/// dispatch-scratch-allocated buffer the caller must
/// [`wasmcm_free`] after reading.
#[no_mangle]
pub extern "C" fn wasmcm_stream_read(
    instance_handle: u32,
    stream_handle: u32,
    max: u32,
    out_err_ptr: u32,
) -> u32 {
    // Same JSPI re-entry hygiene as wasmcm_call_export_v2 — extract
    // instance pointer under a brief with_state borrow, then drop it
    // before calling the runtime's stream API (which locks a mutex
    // and could conceivably suspend on JSPI in the future).
    let instance_ptr = with_state(|state| {
        state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
            .map(|(_, inst)| inst as *mut wasmcm_runtime::RuntimeInstance)
    });
    let Some(instance_ptr) = instance_ptr else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "stream_read: instance handle out of range",
            0,
        );
        return 0;
    };

    // SAFETY: with_state borrow dropped; pointer remains valid per
    // the invariant documented on wasmcm_call_export_v2.
    let handle = wasmcm_runtime::StreamHandle::new(stream_handle);
    let result = unsafe { (*instance_ptr).stream_read_host(handle, max as usize) };
    let values = match result {
        Ok(v) => v,
        Err(RuntimeError::Unsupported(msg)) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID_HANDLE, &msg, 0);
            return 0;
        }
        Err(e) => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_IO,
                &alloc::format!("stream_read: {e:?}"),
                0,
            );
            return 0;
        }
    };
    let frame = codec::encode_frame(&values);
    let ptr = unsafe { dispatch_alloc(frame.len(), 4) };
    if ptr.is_null() {
        write_err(
            out_err_ptr,
            h::HOST_ERR_IO,
            "dispatch scratch exhausted encoding stream frame",
            0,
        );
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), ptr, frame.len());
    }
    ptr as u32
}

/// True iff the writable end of the stream has dropped AND the
/// buffer is empty — i.e. no more items will ever arrive on this
/// reader. Callers combine this with [`wasmcm_stream_read`] to
/// terminate a poll loop cleanly.
///
/// Returns `1` for closed, `0` for open (or for a stale handle —
/// callers should have caught staleness via `stream_read`'s error
/// return first).
///
/// # Safety
///
/// Trivial: reads from the runtime registry under the same lock as
/// `stream_read`.
#[no_mangle]
pub extern "C" fn wasmcm_stream_is_closed(instance_handle: u32, stream_handle: u32) -> u32 {
    let instance_ptr = with_state(|state| {
        state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
            .map(|(_, inst)| inst as *const wasmcm_runtime::RuntimeInstance)
    });
    let Some(instance_ptr) = instance_ptr else {
        return 0;
    };
    let handle = wasmcm_runtime::StreamHandle::new(stream_handle);
    u32::from(unsafe { (*instance_ptr).stream_is_closed(handle) })
}

// -----------------------------------------------------------------------------
// Host-produced stream<u8> sources.
//
// Complements `wasmcm_stream_read` (host reads a guest-produced
// stream) with the mirror direction: host allocates a stream<u8>
// pair, pushes raw bytes onto the writer end, and hands the reader
// handle to the guest via a host-provider return value
// (TAG_STREAM(reader_handle)). The guest consumes bytes via the
// canonical `stream.read` intrinsic — same machinery as any other
// stream, just with the writer end owned by the host instead of the
// guest.
//
// This closes the "host produces streams for guest to consume" gap
// that previously blocked wire-adapter routers for
// browser:fetch-async's `inbound()` and browser:websocket-async's
// `inbound()` methods.
// -----------------------------------------------------------------------------

/// Allocate a fresh `stream<u8>` pair. Returns
/// `(writer_handle << 32) | reader_handle` — writer in the high 32
/// bits, reader in the low 32 bits.
///
/// The caller keeps the writer handle and pushes bytes via
/// [`wasmcm_stream_write_host_bytes`], closing with
/// [`wasmcm_stream_close_writer_host`]. The reader handle should be
/// handed back to the guest via a host-provider router return frame
/// as `TAG_STREAM(reader_handle)` — the guest then consumes bytes
/// through the canonical `stream.read` intrinsic.
///
/// Returns 0 on error (with err written to `out_err_ptr`).
///
/// # Safety
///
/// `out_err_ptr` must reference a 16-byte writable region or be
/// zero.
#[no_mangle]
pub extern "C" fn wasmcm_stream_new_pair_host(instance_handle: u32, out_err_ptr: u32) -> u64 {
    let instance_ptr = with_state(|state| {
        state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
            .map(|(_, inst)| inst as *mut wasmcm_runtime::RuntimeInstance)
    });
    let Some(instance_ptr) = instance_ptr else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "stream_new_pair_host: instance handle out of range",
            0,
        );
        return 0;
    };
    // TypeIdx(0) is fine — the ring buffer is element-agnostic;
    // only the canon-ABI lift/lower path consults the type, and
    // host-driven `stream_write_host` bypasses that path. Existing
    // runtime tests use TypeIdx(0) for the same reason.
    let (reader, writer) = unsafe { (*instance_ptr).stream_new_pair(wasmcm_ir::TypeIdx(0)) };
    (u64::from(writer.as_u32()) << 32) | u64::from(reader.as_u32())
}

/// Push raw bytes into a host-produced `stream<u8>` via its writer
/// handle. Bytes are appended one by one as `ComponentValue::U8` items
/// on the underlying ring buffer.
///
/// Returns the number of bytes accepted (may be `< bytes_len` under
/// back-pressure). Returns `u32::MAX` on error (with err written).
///
/// # Safety
///
/// `bytes_ptr` must reference `bytes_len` readable bytes; `out_err_ptr`
/// as with `stream_new_pair_host`.
#[no_mangle]
pub extern "C" fn wasmcm_stream_write_host_bytes(
    instance_handle: u32,
    writer_handle: u32,
    bytes_ptr: u32,
    bytes_len: u32,
    out_err_ptr: u32,
) -> u32 {
    let instance_ptr = with_state(|state| {
        state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
            .map(|(_, inst)| inst as *mut wasmcm_runtime::RuntimeInstance)
    });
    let Some(instance_ptr) = instance_ptr else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "stream_write_host_bytes: instance handle out of range",
            0,
        );
        return u32::MAX;
    };
    if bytes_ptr == 0 && bytes_len != 0 {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "stream_write_host_bytes: null bytes_ptr with non-zero bytes_len",
            0,
        );
        return u32::MAX;
    }
    // SAFETY: caller warrants the buffer per doc; wasm32 is single-
    // threaded so nothing else is writing to it concurrently.
    let src =
        unsafe { core::slice::from_raw_parts(bytes_ptr as *const u8, bytes_len as usize) };
    let items = src.iter().map(|b| wasmcm_canonical::ComponentValue::U8(*b));
    let handle = wasmcm_runtime::StreamHandle::new(writer_handle);
    match unsafe { (*instance_ptr).stream_write_host(handle, items) } {
        #[allow(clippy::cast_possible_truncation)]
        Ok(n) => n as u32,
        Err(RuntimeError::Unsupported(msg)) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID_HANDLE, &msg, 0);
            u32::MAX
        }
        Err(e) => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_IO,
                &alloc::format!("stream_write_host_bytes: {e:?}"),
                0,
            );
            u32::MAX
        }
    }
}

/// Push a batch of pre-encoded `ComponentValue` items onto a
/// host-produced stream. Callers construct a value-frame using the
/// same `wasmcm-value-codec` shape the router return frames use
/// (`[u32 total | u32 count | value*]`) and pass its bytes here;
/// this decodes them and pushes each item onto the ring buffer.
///
/// Generalises [`wasmcm_stream_write_host_bytes`] — bytes work for
/// `stream<u8>`, but `stream<T>` for T other than `u8` (e.g.
/// `stream<frame>` on browser:websocket-async) needs typed
/// ComponentValues. Returns the count of items accepted; on decode
/// failure returns `u32::MAX` with `err` set to malformed.
///
/// # Safety
///
/// `frame_ptr` must reference `frame_len` readable bytes.
#[no_mangle]
pub extern "C" fn wasmcm_stream_write_host_items(
    instance_handle: u32,
    writer_handle: u32,
    frame_ptr: u32,
    frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    let instance_ptr = with_state(|state| {
        state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
            .map(|(_, inst)| inst as *mut wasmcm_runtime::RuntimeInstance)
    });
    let Some(instance_ptr) = instance_ptr else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "stream_write_host_items: instance handle out of range",
            0,
        );
        return u32::MAX;
    };
    if frame_ptr == 0 && frame_len != 0 {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "stream_write_host_items: null frame_ptr with non-zero frame_len",
            0,
        );
        return u32::MAX;
    }
    // SAFETY: caller warrants the buffer per doc.
    let frame_bytes =
        unsafe { core::slice::from_raw_parts(frame_ptr as *const u8, frame_len as usize) };
    let values = match codec::decode_frame(frame_bytes) {
        Ok(v) => v,
        Err(e) => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_MALFORMED,
                &alloc::format!("stream_write_host_items: decode: {e:?}"),
                0,
            );
            return u32::MAX;
        }
    };
    let handle = wasmcm_runtime::StreamHandle::new(writer_handle);
    match unsafe { (*instance_ptr).stream_write_host(handle, values) } {
        #[allow(clippy::cast_possible_truncation)]
        Ok(n) => n as u32,
        Err(RuntimeError::Unsupported(msg)) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID_HANDLE, &msg, 0);
            u32::MAX
        }
        Err(e) => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_IO,
                &alloc::format!("stream_write_host_items: {e:?}"),
                0,
            );
            u32::MAX
        }
    }
}

/// Drop the writer end of a host-produced stream, signalling
/// end-of-stream. Items already in the ring buffer remain readable;
/// [`wasmcm_stream_is_closed`] on the reader begins returning `1`
/// once those items are drained.
///
/// # Safety
///
/// `out_err_ptr` as with `stream_new_pair_host`.
#[no_mangle]
pub extern "C" fn wasmcm_stream_close_writer_host(
    instance_handle: u32,
    writer_handle: u32,
    out_err_ptr: u32,
) {
    let instance_ptr = with_state(|state| {
        state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
            .map(|(_, inst)| inst as *mut wasmcm_runtime::RuntimeInstance)
    });
    let Some(instance_ptr) = instance_ptr else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "stream_close_writer_host: instance handle out of range",
            0,
        );
        return;
    };
    let handle = wasmcm_runtime::StreamHandle::new(writer_handle);
    if let Err(e) = unsafe { (*instance_ptr).stream_drop_writer(handle) } {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            &alloc::format!("stream_close_writer_host: {e:?}"),
            0,
        );
    }
}

// -----------------------------------------------------------------------------
// nm3 (F2 landing) — imported-resource-drop observer registration.
//
// Pairs with [`wasmcm_runtime::RuntimeInstance::set_imported_resource_drop_observer`]
// on the Rust side. The host (JS driver, JVM loader, Rust host…)
// pre-mints a `FuncHandle` via the existing `hostCreateHostFunc`-style
// primitive whose callable body is the caller's own drop-notification
// callback, then hands that handle to this export along with the
// `(instance_handle, type_idx)` pair.
//
// On every subsequent effective drop of a handle of that resource
// type (successful `drop_own_by` or Wall-15 SlotOutOfBounds no-op),
// the Rust trampoline invokes the observer with the reclaimed handle.
// The observer closure this export installs simply calls
// `HostEngineWasm::call(func_handle, [Value::I32(handle)])`, so the
// host-supplied func handle receives one arg `i32 = handle.as_u32()`.
// Drop errors from the underlying `engine.call` are logged via
// `trace_record` (op 23 with the handle in the payload) but otherwise
// swallowed — the observer is fire-and-forget from the drop
// trampoline's perspective; propagating an error would trap the
// guest's canon.resource.drop, which is not the caller's expectation
// when the underlying drop itself succeeded.
//
// Passing a null `func_handle` (`0`) removes any previously
// registered observer for the (instance, type_idx) tuple — same
// semantics as calling `RuntimeInstance::remove_imported_resource_drop_observer`
// directly.
// -----------------------------------------------------------------------------

/// Register (or unregister) the host-side drop observer for the
/// resource type named by `type_idx` on the instance named by
/// `instance_handle`.
///
/// `func_handle` is a raw `u64` [`wasmcm_host_api::FuncHandle`] — the
/// host has previously minted it via its own equivalent of the JS
/// loader's `hostCreateHostFunc` (any callable-backed FuncHandle
/// works). The func's declared type must accept a single `i32` param
/// and return no results; sending anything else may trap the drop
/// trampoline on the first firing.
///
/// Pass `func_handle == 0` to unregister — the map entry (if any) is
/// dropped and its `Arc<dyn Fn>` released.
///
/// Returns `1` on success, `0` on failure with the failure written
/// into `out_err_ptr` (see `write_err`):
///
/// * `HOST_ERR_INVALID_HANDLE` — unknown / stale `instance_handle`.
/// * `HOST_ERR_INVALID` — `type_idx` does not name a resource type
///   the instance knows about.
///
/// # Safety
///
/// `out_err_ptr` must reference a writable 16-byte scratch region (or
/// be `0` to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_set_imported_resource_drop_observer(
    instance_handle: u32,
    type_idx: u32,
    func_handle: u64,
    out_err_ptr: u32,
) -> u32 {
    use crate::host_engine::HostEngineWasm;
    use wasmcm_canonical::ResourceHandle;
    use wasmcm_host_api::{FuncHandle, HostEngine, Value};
    use wasmcm_ir::TypeIdx;
    use wasmcm_runtime::{ImportedResourceDropObserver, RuntimeError};

    let ty = TypeIdx(type_idx);
    // Enter the RuntimeState borrow only long enough to (un)install
    // the observer. The trampoline's fire path re-enters
    // `with_state` transitively via `engine.call` when the observer
    // eventually runs — we release before that can happen.
    let outcome: Result<(), RuntimeError> = with_state(|state| {
        let Some(inst) =
            state.instance_mut(crate::runtime_state::InstanceHandleGuest(instance_handle))
        else {
            return Err(RuntimeError::Engine(wasmcm_host_api::Error::InvalidHandle));
        };
        if func_handle == 0 {
            // Unregister — matches `func_handle == 0` sentinel used
            // elsewhere on the raw-C-ABI (see host_provider handles).
            let _ = inst.remove_imported_resource_drop_observer(ty)?;
            return Ok(());
        }
        // The observer captures a fresh `HostEngineWasm` (zero-cost —
        // the struct carries no state) so `engine.call` can reach
        // back into the JS host without holding a &mut Runtime alive
        // across the drop trampoline's callback body.
        let fh = FuncHandle::from_raw(func_handle);
        let observer: ImportedResourceDropObserver = Arc::new(move |handle: ResourceHandle| {
            let engine = HostEngineWasm::new();
            let arg = Value::I32(handle.as_u32() as i32);
            // Fire-and-forget: a failing host-callback must NOT trap
            // the guest's canon.resource.drop — the drop itself
            // already succeeded, so a broken observer would take the
            // effective outcome hostage. Swallow the error at the
            // seam so the caller's other observers (and the trampoline
            // itself) proceed cleanly.
            let _ = engine.call(fh, core::slice::from_ref(&arg));
        });
        let _ = inst.set_imported_resource_drop_observer(ty, observer)?;
        Ok(())
    });

    match outcome {
        Ok(()) => 1,
        Err(RuntimeError::Engine(wasmcm_host_api::Error::InvalidHandle)) => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "wasmcm_set_imported_resource_drop_observer: unknown instance handle",
                0,
            );
            0
        }
        Err(RuntimeError::UnknownResourceType { type_idx }) => {
            let msg = alloc::format!(
                "wasmcm_set_imported_resource_drop_observer: type_idx#{ti} \
                 does not name a resource type on this instance",
                ti = type_idx.0,
            );
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
            0
        }
        Err(e) => {
            let msg = alloc::format!("wasmcm_set_imported_resource_drop_observer: {e}");
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
            0
        }
    }
}

// -----------------------------------------------------------------------------
// R3-Lower observability + A/B knob (ADR-009 Phase 2).
//
// These three externs are the raw-C-ABI mirror of the Rust surface
// documented on `wasmcm_runtime::Runtime` in
// `crates/wasmcm-runtime/src/lib.rs`:
//
//   * `Runtime::set_marshal_plan_enabled(bool)` — mint-time A/B knob
//     that forces every subsequent `mint_host_callback_handle_*`
//     invocation onto the interpreter fallback. Callers set this to
//     `false` BEFORE `wasmcm_instantiate_with_imports_v2` to isolate
//     the R3-Lower contribution from other trampoline cost.
//   * `Runtime::trampoline_plan_used_count()` — count of
//     `mint_host_callback_handle_*` invocations that lifted args
//     (and lowered results) via the pre-computed MarshalPlan.
//   * `Runtime::trampoline_plan_fallback_count()` — count of
//     invocations that took the interpreter tree-walk fallback.
//
// G13 discipline: cognition's bench harness reads used_count before
// vs after a real workload iteration to prove the fast path fires
// on the exact WIT shapes cognition exercises (browser:webgpu@0.8.0,
// host:onnx-runtime, wasi-nn provider callbacks). Without that
// verification the A/B measurement is unattributable.
// -----------------------------------------------------------------------------

/// Toggle the MarshalPlan fast path for subsequent trampoline mints.
///
/// Returns `1` on success (the toggle was applied), `0` on failure
/// (currently no failure path — reserved). Passing `enabled=0`
/// forces every future `mint_host_callback_handle_*` to build no
/// plan and dispatch through the interpreter fallback (`marshal::
/// lift_flat_component_value_memfree` + friends). Passing
/// `enabled=1` restores the default (plan built when the signature
/// is on the R3 covered surface).
///
/// The toggle affects mint time, not per-call time — callers must
/// set this BEFORE `wasmcm_instantiate_with_imports_v2` for it to
/// apply to that instance's imports. Trampolines already minted
/// under the previous toggle keep the path they were minted with.
///
/// # Safety
///
/// Trivial: forwards a boolean into `Runtime::set_marshal_plan_enabled`
/// under the [`with_state`] borrow.
#[no_mangle]
pub extern "C" fn wasmcm_set_marshal_plan_enabled(enabled: u32) -> u32 {
    with_state(|state| {
        state.runtime.set_marshal_plan_enabled(enabled != 0);
    });
    1
}

/// Return the current running total of trampoline invocations that
/// took the MarshalPlan fast path. Together with
/// [`wasmcm_trampoline_plan_fallback_count`] this accounts for every
/// `mint_host_callback_handle_*` invocation the runtime services;
/// their sum is the total guest→host trampoline count since state
/// init (or the last `wasmcm_shutdown`).
///
/// Wraps `Runtime::trampoline_plan_used_count`.
///
/// # Safety
///
/// Trivial: reads a `AtomicUsize::load(Relaxed)` and truncates to
/// u32 (bench harnesses never exceed 2^32 trampoline invocations
/// in a single run; a saturating truncation is fine for
/// observability).
#[no_mangle]
pub extern "C" fn wasmcm_trampoline_plan_used_count() -> u32 {
    with_state(|state| state.runtime.trampoline_plan_used_count() as u32)
}

/// Return the current running total of trampoline invocations that
/// took the interpreter fallback (either because the signature is
/// off the R3 covered surface — memory-mode leaf, ref-only variant,
/// ... — or because the caller had disabled the plan via
/// [`wasmcm_set_marshal_plan_enabled`]).
///
/// Wraps `Runtime::trampoline_plan_fallback_count`.
///
/// # Safety
///
/// Same as [`wasmcm_trampoline_plan_used_count`].
#[no_mangle]
pub extern "C" fn wasmcm_trampoline_plan_fallback_count() -> u32 {
    with_state(|state| state.runtime.trampoline_plan_fallback_count() as u32)
}
