//! C ABI exports.
//!
//! These are the functions the host loader looks up by name. Every
//! `wasmcm_*` symbol here is stable across the ABI version encoded by
//! [`crate::runtime_state::ABI_VERSION`].

#![allow(
    clippy::cast_ptr_alignment,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::match_same_arms,
    clippy::manual_let_else,
    // decode_imports_frame declares ROW_LEN inline next to its use so
    // the wire layout stays visible; hoisting it above the function
    // body separates the constant from the reader it exists for.
    clippy::items_after_statements,
)]

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use alloc::collections::BTreeMap;

use wasmcm_canonical::ComponentValue;
use wasmcm_runtime::{
    HostCallbackDispatch, HostProviderId, ImportedInstance, RuntimeError,
};

use crate::allocator::{
    dispatch_alloc, dispatch_free, scratch_get_active,
    scratch_set_active,
};
use crate::codec;
use crate::dispatch;
use crate::host_func_registry;
use crate::host_imports as h;
use crate::runtime_state::{
    try_shutdown_state, with_state, GrantRecord, HostProviderEntry,
    HostProviderHandle, ABI_VERSION,
};

// -----------------------------------------------------------------------------
// Version
// -----------------------------------------------------------------------------

/// Guest ABI version — see [`ABI_VERSION`]. Called by the host loader
/// once at attach time.
///
/// # Safety
///
/// Trivial: takes no arguments and reads a compile-time constant.
#[no_mangle]
pub extern "C" fn wasmcm_abi_version() -> u32 {
    ABI_VERSION
}


// -----------------------------------------------------------------------------
// Graceful teardown.
// -----------------------------------------------------------------------------

/// Best-effort graceful-teardown pass.
///
/// Drops every registered component, live [`wasmcm_runtime::RuntimeInstance`],
/// and host-provider entry (via the singleton [`crate::runtime_state::RuntimeState`]),
/// clears the [`crate::precompiled_registry`], and clears the
/// [`crate::host_func_registry`]. Meant to be called from the JS
/// loader's `shutdown()` wrapper right before it poisons the boot
/// bundle and lets `WebAssembly.Instance` fall out of scope for GC.
///
/// # Invariants
///
/// * **Idempotent.** Two consecutive calls return the same result;
///   the second sees an empty state and re-clears (a no-op). Every
///   registry / cache reached from here is safe to `clear()` on an
///   empty container.
/// * **Non-blocking.** Every internal step is a lock-free `take()`
///   / `clear()`; nothing spins or waits. Safe to call during a
///   browser-tab-close hook where the page has at most tens of ms.
/// * **Reentrancy-safe.** If a call reaches this export while
///   another guest export still holds the [`with_state`] borrow (for
///   instance a JSPI-suspended call), the shutdown of the singleton
///   state falls through as a no-op — [`try_shutdown_state`] returns
///   `false`. The scratch registries (precompiled + host_func) are
///   still cleared. Returns `0` on that partial-clear path so a
///   caller can retry once the outer call unwinds.
///
/// # Return
///
/// * `1` — full teardown pass completed (state slot cleared).
/// * `0` — could not clear the [`with_state`] singleton because a
///   nested borrow was live; the two scratch registries have still
///   been cleared. Callers may retry after the outer call unwinds.
///
/// # Safety
///
/// Trivial: takes no arguments and touches only guest-side globals
/// through their documented lock / borrow discipline. Does NOT free
/// any host-side resource handles (module / instance / func / memory
/// tables live host-side and outlive the guest instance by
/// construction — they are freed when the host tears down the
/// `WebAssembly.Instance`).
#[no_mangle]
pub extern "C" fn wasmcm_shutdown() -> u32 {
    // Scratch registries first — these are always safe to clear and
    // never re-enter `with_state`. Doing them before the main state
    // means a partial shutdown (state borrow live) still reclaims the
    // callback / precompiled-module tables.
    // SAFETY: single-threaded target; the caller is JS via a top-level
    // export invocation, not a nested dispatch.
    unsafe { host_func_registry::clear() };
    crate::precompiled_registry::clear();
    if try_shutdown_state() {
        1
    } else {
        0
    }
}

// -----------------------------------------------------------------------------
// Dispatcher-frame v1 required trio.
// -----------------------------------------------------------------------------

/// Allocate `size` bytes of dispatch scratch, aligned to `align`.
///
/// See `docs/dispatcher-frame.md` §Required guest exports.
///
/// # Safety
///
/// This is a C ABI export — the guest and host cooperate on LIFO
/// pop / push discipline.
#[no_mangle]
pub extern "C" fn wasmcm_alloc(size: u32, align: u32) -> u32 {
    if size == 0 {
        return 0;
    }
    // SAFETY: aligns are validated inside `dispatch_alloc`.
    unsafe { dispatch_alloc(size as usize, align as usize) as u32 }
}

/// Free a scratch region previously returned by [`wasmcm_alloc`].
///
/// # Safety
///
/// LIFO. Must not free out of order — see the dispatcher-frame doc.
#[no_mangle]
pub extern "C" fn wasmcm_free(ptr: u32, size: u32) {
    if ptr == 0 || size == 0 {
        return;
    }
    // SAFETY: paired with a prior wasmcm_alloc.
    unsafe { dispatch_free(ptr as *mut u8, size as usize) };
}

/// Wall 28 (concurrent JSPI stacks): return an opaque handle representing
/// the current active-scratch cursor state. The JS loader captures this
/// before every `WebAssembly.Suspending` await and hands it back via
/// [`wasmcm_scratch_set_active`] after the await resolves — a fiber that
/// gets interleaved with another fiber (loop-actor `run()` parked on
/// `host.recv` while a turn-actor's `handle()` fires) then finds its own
/// scratch position on resume rather than wherever the intervening
/// fiber left the cursor. See `crate::allocator::scratch_get_active`
/// for the full rationale.
///
/// # Safety
///
/// Reads the module-local dispatch cursor. Trivial.
#[no_mangle]
pub extern "C" fn wasmcm_scratch_get_active() -> u32 {
    // SAFETY: single-threaded wasm; leaf read of a module-local usize.
    unsafe { scratch_get_active() }
}

/// Wall 28 (concurrent JSPI stacks): rewind the active-scratch cursor to
/// `handle` (a value previously returned by [`wasmcm_scratch_get_active`]).
/// A no-op when `handle` would advance the cursor rather than rewind it —
/// see `crate::allocator::scratch_set_active` for why. Safe to arm
/// unconditionally around every `WebAssembly.Suspending` await site.
///
/// # Safety
///
/// Writes the module-local dispatch cursor. Trivial.
#[no_mangle]
pub extern "C" fn wasmcm_scratch_set_active(handle: u32) {
    // SAFETY: single-threaded wasm; leaf write of a module-local usize.
    unsafe { scratch_set_active(handle) };
}

// Wall 28b (per-fiber heap-backed scratch) C-ABI exports intentionally
// withheld pending an interpreter fix — see 2026-08-15 hot-fix comment
// below. Removing these two `wasmcm_scratch_{enter,exit}_call` exports
// makes the JS loader's `typeof ex.wasmcm_scratch_enter_call ===
// "function"` gate fall back to a no-op, so per-fiber region isolation
// is silently disabled and every call runs on region 0 (the shared
// arena). That is the pre-`fde3a5a` behaviour that opencv + embed
// pipelines depend on.
//
// Hot-fix (2026-08-15): commit `fde3a5a` exposed these exports and
// exposed a latent interpreter bug — `with_state` re-entry / dispatch
// state that is not fiber-local — surfacing as `memory access out of
// bounds` on opencv's grayscale conversion (and previously flagged in
// fde3a5a's own commit message on girder's `loop_recv_reply`). Bisect
// isolated fde3a5a as the sole regression between `af8c53e` (good) and
// `63eaae8` (main tip, bad): opencv smoke goes 12/12 → 10/1 there.
//
// Undoing just the two C-ABI exports is the minimal effective revert
// (the internal `scratch_enter_call` / `scratch_exit_call` fns in
// `crate::allocator` stay, so the machinery is ready to re-enable when
// the follow-up interpreter fix lands). Re-add these two exports as
// part of that landing.


/// Wall 28e diag: turn the trace-ring recorder on. See
/// [`crate::diag`] for the taxonomy of events and the ring semantics.
///
/// # Safety
///
/// Single-threaded wasm; leaf mutation.
#[no_mangle]
pub extern "C" fn wasmcm_diag_enable() {
    // SAFETY: single-threaded wasm.
    unsafe { crate::diag::enable() };
}

/// Wall 28e diag: turn the recorder off (ring contents preserved).
///
/// # Safety
///
/// Single-threaded wasm; leaf mutation.
#[no_mangle]
pub extern "C" fn wasmcm_diag_disable() {
    // SAFETY: single-threaded wasm.
    unsafe { crate::diag::disable() };
}

/// Wall 28e diag: reset the ring to empty. Useful before a targeted
/// repro run so a subsequent `wasmcm_diag_dump` returns only that
/// run's events.
///
/// # Safety
///
/// Single-threaded wasm; mutates the ring buffer.
#[no_mangle]
pub extern "C" fn wasmcm_diag_clear() {
    // SAFETY: single-threaded wasm.
    unsafe { crate::diag::clear() };
}

/// Wall 28e diag: copy the ring into a caller-supplied buffer. The
/// caller allocates `out_cap` bytes via `wasmcm_alloc`, hands the
/// pointer here, then reads back one `DiagEntry` (32 bytes each)
/// per slot. Returns the number of NON-EMPTY entries — a full ring
/// returns `RING_CAP` (2048).
///
/// The buffer should be `RING_CAP * 32 = 65536` bytes. Smaller
/// buffers get truncated to their capacity.
///
/// See [`crate::diag`] for the entry layout + op-code taxonomy.
///
/// # Safety
///
/// `out_ptr` must reference a writable region of at least `out_cap`
/// bytes. Single-threaded wasm.
#[no_mangle]
pub extern "C" fn wasmcm_diag_dump(out_ptr: u32, out_cap: u32) -> u32 {
    // SAFETY: caller warrants the buffer range.
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        crate::diag::dump(out_ptr as *mut u8, out_cap as usize) as u32
    }
}

/// Invoke the callback whose id was assigned at binding time.
///
/// See `docs/dispatcher-frame.md`.
///
/// # Safety
///
/// `arg_ptr` MUST point into the dispatch scratch region and be
/// correctly framed for the callback's registered signature.
#[no_mangle]
pub extern "C" fn wasmcm_dispatch(callback_id: u64, arg_ptr: u32) -> u32 {
    // SAFETY: leaf export; dispatch::dispatch is safe wrt allocator.
    unsafe { dispatch::dispatch(callback_id, arg_ptr) }
}

// -----------------------------------------------------------------------------
// Higher-level runtime entry points.
// -----------------------------------------------------------------------------

/// Parse component bytes into a registered `ComponentHandle`.
///
/// `bytes_ptr` / `bytes_len` describe a buffer in guest memory
/// (usually written there by the host via [`wasmcm_alloc`] +
/// `HostEngine::memory_write`).
///
/// Returns the component-handle on success, or `0` on failure. Detailed
/// error information is not yet plumbed back through the ABI — a
/// follow-on adds an error-out slot mirroring the host-side error
/// protocol. For M11 the coarse "success / fail" signal is enough for
/// the Endive smoke test.
///
/// # Safety
///
/// `bytes_ptr..bytes_ptr+bytes_len` must be a valid range in guest
/// memory.
#[no_mangle]
pub extern "C" fn wasmcm_parse(bytes_ptr: u32, bytes_len: u32) -> u32 {
    // SAFETY: caller warrants the range.
    let bytes = unsafe {
        core::slice::from_raw_parts(bytes_ptr as *const u8, bytes_len as usize)
    };
    // v2 reconstruction pass is transparent to non-stripped inputs.
    // The v1 wire (this coarse `wasmcm_parse` shape, no err slot)
    // silently returns 0 on any reconstruction failure — the caller
    // gets no diagnostic. New callers should use `wasmcm_parse_v2`,
    // which does surface the reconstruction message.
    let reconstructed = match wasmcm_parser::stripped::reconstruct_if_stripped(
        bytes,
        crate::precompiled_registry::lookup_bytes_by_hash,
    ) {
        Ok(v) => v,
        Err(_) => return 0,
    };
    let parsed = match wasmcm_parser::parse(&reconstructed) {
        Ok(c) => c,
        Err(_) => return 0,
    };
    // ADR-015 INV-5: with_state now RefCell-checks re-entrancy.
    with_state(|state| state.register_component(Arc::new(parsed)).0)
}

/// Instantiate a component previously returned by [`wasmcm_parse`].
///
/// Returns the instance-handle on success, `0` on failure.
///
/// # Safety
///
/// `component_handle` must be a value returned by an earlier
/// `wasmcm_parse` call on this guest.
#[no_mangle]
pub extern "C" fn wasmcm_instantiate(component_handle: u32) -> u32 {
    // ADR-015 INV-5: with_state now RefCell-checks re-entrancy.
    with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            return 0;
        };
        match state.runtime.instantiate(component.clone()) {
            Ok(inst) => state.register_instance(component, inst).0,
            Err(_) => 0,
        }
    })
}

/// Call a named component export.
///
/// `arg_frame_ptr` / `arg_frame_len` is the component-value argument
/// list encoded as a length-prefixed buffer of `ComponentValue`
/// serialisations (schema in `docs/engine-onboarding.md` §Component
/// value wire format). For M11 this entry point supports the empty
/// signature only — a follow-on wires in the full component-value
/// codec.
///
/// Returns a result-frame pointer allocated on the dispatch stack, or
/// `0` on failure or empty result. The host frees the frame via
/// [`wasmcm_free`].
///
/// # Safety
///
/// See parameter contracts above.
#[no_mangle]
pub extern "C" fn wasmcm_call_export(
    instance_handle: u32,
    name_ptr: u32,
    name_len: u32,
    _arg_frame_ptr: u32,
) -> u32 {
    // SAFETY: caller warrants the name buffer.
    let name_bytes = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        return 0;
    };

    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some((_, instance)) = state
                .instances
                .get_mut(instance_handle as usize)
                .and_then(Option::as_mut)
            else {
                return 0;
            };
            // For M11 the arg frame is not yet decoded; we only support
            // zero-arg exports. Extending this to the full component
            // value codec is the follow-on that pairs with the Endive
            // component test.
            let args: [ComponentValue; 0] = [];
            let engine_ptr: *mut _ = state.runtime.engine_mut();
            let Ok(results) = instance.call_export(&mut *engine_ptr, name, &args) else {
                // Every runtime failure collapses to "0" on the wire.
                // Detailed diagnostics land through the follow-on
                // error-out slot; for M11 the coarse signal is what
                // the smoke test needs.
                let _ = RuntimeError::MissingExport(alloc::string::String::new());
                return 0;
            };
            encode_result_frame(&results)
        })
    }
}

/// Legacy length-prefixed result-frame encoder retained for the v1
/// [`wasmcm_call_export`] shim. Every [`ComponentValue`] variant is
/// serialised as its tag byte followed by a fixed-width payload — the
/// v1 encoder punts on non-scalar payloads and returns `0` if any
/// non-scalar arm shows up. The full [`codec`] handles those in the v2
/// path.
///
/// Layout (u32 count | { u8 tag, 3 pad, u64 payload } * count).
fn encode_result_frame(results: &[ComponentValue]) -> u32 {
    if results.is_empty() {
        return 0;
    }
    let entry_size = 12; // u32 tag + u64 payload, padded to 4-byte multiple
    let total = 4 + entry_size * results.len();
    // SAFETY: dispatch scratch; host frees with wasmcm_free.
    let ptr = unsafe { dispatch_alloc(total, 8) };
    if ptr.is_null() {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        core::ptr::write_unaligned(ptr.cast::<u32>(), results.len() as u32);
    }
    for (i, r) in results.iter().enumerate() {
        let entry = unsafe { ptr.add(4 + i * entry_size) };
        let (tag, payload): (u8, u64) = match r {
            ComponentValue::Bool(b) => (0, u64::from(*b)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S8(v) => (1, u64::from(*v as u8)),
            ComponentValue::U8(v) => (2, u64::from(*v)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S16(v) => (3, u64::from(*v as u16)),
            ComponentValue::U16(v) => (4, u64::from(*v)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S32(v) => (5, u64::from(*v as u32)),
            ComponentValue::U32(v) => (6, u64::from(*v)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S64(v) => (7, *v as u64),
            ComponentValue::U64(v) => (8, *v),
            ComponentValue::F32(v) => (9, u64::from(v.to_bits())),
            ComponentValue::F64(v) => (10, v.to_bits()),
            ComponentValue::Char(c) => (11, u64::from(*c as u32)),
            _ => {
                // Non-scalar aggregate: bail out. This is the M11
                // follow-on scope. Release the buffer so we do not
                // leak dispatch scratch.
                unsafe { dispatch_free(ptr, total) };
                return 0;
            }
        };
        unsafe {
            core::ptr::write_unaligned(entry.cast::<u8>(), tag);
            core::ptr::write_unaligned(entry.add(4).cast::<u64>(), payload);
        }
    }
    ptr as u32
}

// -----------------------------------------------------------------------------
// v2 exports.
//
// The v2 family adds an `out_err_ptr` argument mirroring the host-side
// error protocol (`u32 tag | u32 payload_len | u32 payload_ptr | u32
// trap_subtag` — 16 bytes total). On any failure path the guest writes
// a non-zero tag plus, when a message is available, a payload buffer
// allocated on the dispatch scratch stack. The host frees that payload
// via `wasmcm_free(payload_ptr, payload_len)` once it has copied the
// bytes out.
//
// v1 symbols remain published for backward compatibility; they collapse
// every failure to `0` and always operate on empty argument frames.
// -----------------------------------------------------------------------------

/// Write a fully-formed error into the caller's `out_err_ptr` slot.
/// The slot is a fixed 16-byte layout (`u32 tag | u32 payload_len |
/// u32 payload_ptr | u32 trap_subtag`).
///
/// `tag` is one of the [`h::HOST_ERR_*`] constants. `msg` (may be empty)
/// is copied into a dispatch-scratch buffer whose lifetime spans until
/// the host calls [`wasmcm_free`] on `(payload_ptr, payload_len)`.
/// `trap_subtag` is only meaningful when `tag == HOST_ERR_TRAP`.
///
/// Silently no-ops if `out_err_ptr == 0` — callers that pass a null
/// slot have opted out of detailed diagnostics.
fn write_err(out_err_ptr: u32, tag: u32, msg: &str, trap_subtag: u32) {
    if out_err_ptr == 0 {
        return;
    }
    let (payload_ptr, payload_len) = if msg.is_empty() {
        (0u32, 0u32)
    } else {
        // SAFETY: dispatch_alloc with 1-byte alignment; the host frees
        // via wasmcm_free(payload_ptr, payload_len).
        let bytes = msg.as_bytes();
        let ptr = unsafe { dispatch_alloc(bytes.len(), 1) };
        if ptr.is_null() {
            (0u32, 0u32)
        } else {
            // SAFETY: buffer just allocated at `bytes.len()`.
            unsafe {
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            }
            #[allow(clippy::cast_possible_truncation)]
            (ptr as u32, bytes.len() as u32)
        }
    };
    // SAFETY: caller warrants a 16-byte writable region at out_err_ptr.
    unsafe {
        let slot = out_err_ptr as *mut u8;
        core::ptr::write_unaligned(slot.cast::<u32>(), tag);
        core::ptr::write_unaligned(slot.add(4).cast::<u32>(), payload_len);
        core::ptr::write_unaligned(slot.add(8).cast::<u32>(), payload_ptr);
        core::ptr::write_unaligned(slot.add(12).cast::<u32>(), trap_subtag);
    }
}

/// Map a [`RuntimeError`] to a `(host_err_tag, message, trap_subtag)`
/// triple for [`write_err`]. Kept next to the v2 exports so the shape
/// stays in one place.
fn err_of_runtime(e: &RuntimeError) -> (u32, String, u32) {
    match e {
        RuntimeError::Engine(inner) => match inner {
            wasmcm_host_api::Error::Malformed(s) => (h::HOST_ERR_MALFORMED, s.clone(), 0),
            wasmcm_host_api::Error::Invalid(s) => (h::HOST_ERR_INVALID, s.clone(), 0),
            wasmcm_host_api::Error::Unlinkable(s) => (h::HOST_ERR_UNLINKABLE, s.clone(), 0),
            wasmcm_host_api::Error::Uninstantiable(s) => {
                (h::HOST_ERR_UNINSTANTIABLE, s.clone(), 0)
            }
            wasmcm_host_api::Error::Compile(s) => (h::HOST_ERR_COMPILE, s.clone(), 0),
            wasmcm_host_api::Error::Trap(code) => {
                // Diagnostic uplift: prefix every trap message with the
                // Rust Debug of the TrapCode variant, so a browser-side
                // consumer that only sees a garbled/empty message still
                // learns which arm fired. Cheap to add; regression-safe.
                let variant_tag = alloc::format!("[TrapCode::{code:?}] ");
                let (sub, msg) = match code {
                    wasmcm_host_api::TrapCode::Unreachable => (
                        h::HOST_TRAP_UNREACHABLE,
                        "guest wasm hit an unreachable instruction (no site info)".to_string(),
                    ),
                    wasmcm_host_api::TrapCode::MemoryOutOfBounds => {
                        (h::HOST_TRAP_MEMORY_OUT_OF_BOUNDS, String::new())
                    }
                    wasmcm_host_api::TrapCode::TableOutOfBounds => {
                        (h::HOST_TRAP_TABLE_OUT_OF_BOUNDS, String::new())
                    }
                    wasmcm_host_api::TrapCode::IndirectCallTypeMismatch => {
                        (h::HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH, String::new())
                    }
                    wasmcm_host_api::TrapCode::IntegerDivideByZero => {
                        (h::HOST_TRAP_INTEGER_DIVIDE_BY_ZERO, String::new())
                    }
                    wasmcm_host_api::TrapCode::IntegerOverflow => {
                        (h::HOST_TRAP_INTEGER_OVERFLOW, String::new())
                    }
                    wasmcm_host_api::TrapCode::InvalidConversionToInteger => {
                        (h::HOST_TRAP_INVALID_CONVERSION_TO_INTEGER, String::new())
                    }
                    wasmcm_host_api::TrapCode::NullReference => {
                        (h::HOST_TRAP_NULL_REFERENCE, String::new())
                    }
                    wasmcm_host_api::TrapCode::CastFailure => {
                        (h::HOST_TRAP_CAST_FAILURE, String::new())
                    }
                    wasmcm_host_api::TrapCode::StackOverflow => {
                        (h::HOST_TRAP_STACK_OVERFLOW, String::new())
                    }
                    wasmcm_host_api::TrapCode::Interrupted => {
                        (h::HOST_TRAP_INTERRUPTED, String::new())
                    }
                    wasmcm_host_api::TrapCode::Other(s) => (h::HOST_TRAP_OTHER, s.clone()),
                };
                (h::HOST_ERR_TRAP, alloc::format!("{variant_tag}{msg}"), sub)
            }
            wasmcm_host_api::Error::UnsupportedFeature(s) => {
                (h::HOST_ERR_UNSUPPORTED, s.clone(), 0)
            }
            wasmcm_host_api::Error::InvalidHandle => {
                (h::HOST_ERR_INVALID_HANDLE, String::new(), 0)
            }
            wasmcm_host_api::Error::Io(s) => (h::HOST_ERR_IO, s.clone(), 0),
        },
        RuntimeError::Canonical(_)
        | RuntimeError::MissingExport(_)
        | RuntimeError::NotALift(_)
        | RuntimeError::TypeMismatch { .. }
        | RuntimeError::PostReturnDebtViolation(_)
        | RuntimeError::MissingPostReturn { .. }
        | RuntimeError::Resource(_)
        | RuntimeError::Unsupported(_)
        | RuntimeError::UnknownResourceType { .. }
        | RuntimeError::UnknownResourceId { .. }
        | RuntimeError::UnsatisfiedImport { .. }
        | RuntimeError::ImportedExportMissing { .. }
        // ADR-015 D-2 landings — the three reentrancy arms surface here
        // as INVALID with the full `Display` payload so a host debugger
        // sees the specific ReentrancyKind / operation-name diagnostic.
        // Promoting to a dedicated wire tag is orthogonal (waits on the
        // v3 host_err_tag namespace); the current wire keeps ABI stable.
        | RuntimeError::Reentrancy(_)
        | RuntimeError::ReentryIntoInstance { .. }
        | RuntimeError::CallerMediatedCallRequired { .. } => {
            (h::HOST_ERR_INVALID, alloc::format!("{e}"), 0)
        }
    }
}

/// Parse component bytes into a registered `ComponentHandle`.
///
/// v2 variant of [`wasmcm_parse`] — reports parse failures through
/// `out_err_ptr` using the same wire format as the host-side error
/// slot.
///
/// # v2-stripped components
///
/// If the incoming bytes carry the `wasmcm-decomposed-v1` marker
/// custom section (see [`wasmcm_parser::stripped`]), this entry point
/// transparently reconstructs the full component using the
/// precompiled registry's byte-side lookup
/// ([`crate::precompiled_registry::lookup_bytes_by_hash`]) BEFORE
/// handing the bytes to [`wasmcm_parser::parse`]. Non-stripped
/// components take a single passthrough allocation and proceed
/// unchanged.
///
/// Any hash referenced by the marker section but not registered via
/// [`wasmcm_provide_precompiled_module_with_bytes`] surfaces as an
/// `HOST_ERR_MALFORMED` with the hex hash embedded in the message.
///
/// # Safety
///
/// See [`wasmcm_parse`]. `out_err_ptr` must point at a writable 16-byte
/// region in guest memory (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_parse_v2(bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32) -> u32 {
    // SAFETY: caller warrants the range.
    let bytes = unsafe {
        core::slice::from_raw_parts(bytes_ptr as *const u8, bytes_len as usize)
    };
    // v2 reconstruction pass. On non-stripped inputs this returns a
    // fresh Vec that is a byte-copy of the input; the extra allocation
    // is one-time-per-parse and dwarfed by the parser's own IR
    // building. Splicing an owned Vec (rather than borrowing) means the
    // downstream `wasmcm_parser::parse` sees a stable byte-slice with a
    // lifetime that outlives this function's scope.
    let reconstructed = match wasmcm_parser::stripped::reconstruct_if_stripped(
        bytes,
        crate::precompiled_registry::lookup_bytes_by_hash,
    ) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_MALFORMED, &msg, 0);
            return 0;
        }
    };
    let parsed = match wasmcm_parser::parse(&reconstructed) {
        Ok(c) => c,
        Err(e) => {
            write_err(out_err_ptr, h::HOST_ERR_MALFORMED, &alloc::format!("{e}"), 0);
            return 0;
        }
    };
    // ADR-015 INV-5: with_state itself now RefCell-checks for
    // re-entrancy; leaf-export claim still holds and the runtime
    // borrow-tracker upholds it.
    with_state(|state| state.register_component(Arc::new(parsed)).0)
}

/// Instantiate a component previously returned by [`wasmcm_parse`] or
/// [`wasmcm_parse_v2`]. v2 variant of [`wasmcm_instantiate`].
///
/// # Safety
///
/// See [`wasmcm_instantiate`]. `out_err_ptr` mirrors [`wasmcm_parse_v2`].
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_v2(component_handle: u32, out_err_ptr: u32) -> u32 {
    // ADR-015 INV-5: with_state upholds the leaf-export claim internally.
    with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "component handle out of range",
                0,
            );
            return 0;
        };
        match state.runtime.instantiate(component.clone()) {
            Ok(inst) => state.register_instance(component, inst).0,
            Err(e) => {
                let (tag, msg, sub) = err_of_runtime(&e);
                write_err(out_err_ptr, tag, &msg, sub);
                0
            }
        }
    })
}

/// ADR-0026 (wasmos) §Rollout F.6a — instantiate a parsed
/// component and attach a per-instance grant table populated from
/// a router-produced grants frame (v1 layout, matching
/// `wasmcm_cm_host::encode_translated_caps_frame`).
///
/// Wire layout of the grants frame:
///
/// ```text
///   u32 LE: count (0 permits an empty grants table)
///   for each grant:
///     u32 LE: len(name) | UTF-8 name bytes
///     u32 LE: len(body) | opaque router bytes
/// ```
///
/// `grants_frame_len == 0` is treated as `count == 0` — the
/// instance is registered via
/// [`crate::runtime_state::RuntimeState::register_instance_with_grants`]
/// with an empty vector (distinguishable from the pre-F.6a
/// [`wasmcm_instantiate_v2`] path, whose grants slot lands as
/// `None`).
///
/// Grants storage is deliberately opaque to `wasmcm-runtime` at
/// F.6a: the guest-facing WIT surface that lets a workload
/// enumerate its own grants is deferred to **F.6b** (a new
/// `wasmos:host/grants-introspect` interface routed through the
/// host-callback dispatch chain). Today the records land, sit in
/// the parallel `instance_grants` vec, and are inspectable only
/// by host-side testing via
/// [`crate::runtime_state::RuntimeState::grants_for`].
///
/// # Errors
///
/// - `HOST_ERR_INVALID_HANDLE` — component handle out of range.
/// - `HOST_ERR_INVALID` — grants frame malformed (short count
///   header, truncated row, name not valid UTF-8).
///
/// # Safety
///
/// The grants frame range must be a valid guest-memory span. Same
/// caller warranty as [`wasmcm_instantiate_with_imports_v2`].
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_with_grants_v1(
    component_handle: u32,
    grants_frame_ptr: u32,
    grants_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    let grants = match decode_grants_frame(grants_frame_ptr, grants_frame_len) {
        Ok(g) => g,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };
    with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "component handle out of range",
                0,
            );
            return 0;
        };
        match state.runtime.instantiate(component.clone()) {
            Ok(inst) => state
                .register_instance_with_grants(component, inst, grants)
                .0,
            Err(e) => {
                let (tag, msg, sub) = err_of_runtime(&e);
                write_err(out_err_ptr, tag, &msg, sub);
                0
            }
        }
    })
}

/// wasmos ADR-0026 §F.6e step 4 (2026-08-12) — combined
/// grants+imports instantiate. Union of
/// [`wasmcm_instantiate_with_grants_v1`] (F.6a) and
/// [`wasmcm_instantiate_with_imports_v2`]: decodes both frames,
/// resolves the host-provider entries the imports frame names,
/// instantiates the component with the resulting import map, and
/// registers the resulting instance with its grants slot
/// populated.
///
/// Enables the F.6e WasmCm-lane path where a workload's
/// `wasmcm:host/grants-introspect@0.1.0` import routes through a
/// host-side provider (wasmos `WasmosGrantsIntrospectProvider`)
/// while the same workload's `grants` slot on the runtime-guest
/// state is populated for F.6d readback.
///
/// Either frame may be empty (`_len == 0`), matching the
/// behaviour of the two parent exports. All-empty degrades to
/// [`wasmcm_instantiate_v2`] exactly (no grants attached, no
/// import routing).
///
/// # Errors
/// - `HOST_ERR_INVALID_HANDLE` — component handle out of range,
///   or imports frame references an unknown provider handle.
/// - `HOST_ERR_INVALID` — grants or imports frame is malformed
///   (per the respective decoder's diagnostic).
/// - Runtime errors surfaced by
///   `wasmcm_runtime::Runtime::instantiate_with_imports`.
///
/// # Safety
/// Both frame ranges must be valid guest-memory spans; every
/// embedded `name_ptr` / `name_len` slice in the imports frame
/// must be too. `out_err_ptr` mirrors the standard error slot.
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_with_grants_and_imports_v1(
    component_handle: u32,
    grants_frame_ptr: u32,
    grants_frame_len: u32,
    imports_frame_ptr: u32,
    imports_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    // Decode both frames up front — a malformed frame surfaces as
    // a clean HOST_ERR_INVALID before touching the runtime.
    let grants = match decode_grants_frame(grants_frame_ptr, grants_frame_len) {
        Ok(g) => g,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };
    let imports = match decode_imports_frame(imports_frame_ptr, imports_frame_len) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };

    // Follow `wasmcm_instantiate_with_imports_v2`'s three-phase
    // pattern for re-entry safety under JSPI: prep + resolve under
    // one `with_state` borrow → instantiate outside any borrow →
    // register under a brief re-borrow.
    struct Prepared {
        component: Arc<wasmcm_ir::Component>,
        resolved: Vec<(String, u32, u32, Option<wasmcm_runtime::HostCallbackMemory>)>,
        runtime_ptr: *mut wasmcm_runtime::Runtime<crate::host_engine::HostEngineWasm>,
    }

    let prep_result: Result<Prepared, (u32, String, u32)> = with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            return Err((
                h::HOST_ERR_INVALID_HANDLE,
                String::from("component handle out of range"),
                0,
            ));
        };
        let mut resolved: Vec<(String, u32, u32, Option<wasmcm_runtime::HostCallbackMemory>)> =
            Vec::with_capacity(imports.len());
        for row in &imports {
            let Some(entry) = state.host_provider(HostProviderHandle(row.provider_handle))
            else {
                let msg = alloc::format!(
                    "imports frame references unknown host provider handle {} for '{}'",
                    row.provider_handle,
                    row.name,
                );
                return Err((h::HOST_ERR_INVALID_HANDLE, msg, 0));
            };
            resolved.push((
                row.name.to_string(),
                row.provider_handle,
                entry.num_funcs,
                entry.memory,
            ));
        }
        let runtime_ptr: *mut _ = &mut state.runtime;
        Ok(Prepared {
            component,
            resolved,
            runtime_ptr,
        })
    });
    let Prepared {
        component,
        resolved,
        runtime_ptr,
    } = match prep_result {
        Ok(p) => p,
        Err((tag, msg, sub)) => {
            write_err(out_err_ptr, tag, &msg, sub);
            return 0;
        }
    };

    // Build import map — mirror of _v2's construction.
    let mut import_map: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    for (name, provider_handle, num_funcs, provider_memory) in resolved {
        let dispatch: HostCallbackDispatch =
            alloc::sync::Arc::new(move |func_idx, args| {
                host_callback_dispatch(provider_handle, func_idx, args)
            });
        import_map.insert(
            name,
            ImportedInstance::HostCallback {
                provider_id: HostProviderId(provider_handle),
                num_funcs,
                dispatch,
                memory: provider_memory,
            },
        );
    }

    // Phase 2: no with_state borrow live — safe against JSPI
    // re-entry through host-callback constructor code.
    // SAFETY: runtime_ptr remains valid across the borrow gap as
    // long as GLOBAL.inner isn't cleared. Same discipline _v2 uses.
    let instantiate_result = unsafe {
        (*runtime_ptr).instantiate_with_imports(component.clone(), import_map)
    };

    match instantiate_result {
        Ok(inst) => with_state(|state| {
            state
                .register_instance_with_grants(component, inst, grants)
                .0
        }),
        Err(e) => {
            let (tag, msg, sub) = err_of_runtime(&e);
            write_err(out_err_ptr, tag, &msg, sub);
            0
        }
    }
}

/// Decode the v1 grants frame produced by
/// `wasmcm_cm_host::encode_translated_caps_frame`. Returns a
/// diagnostic string on any malformation so
/// [`wasmcm_instantiate_with_grants_v1`] can surface it as
/// `HOST_ERR_INVALID`.
fn decode_grants_frame(ptr: u32, len: u32) -> Result<Vec<GrantRecord>, &'static str> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len < 4 {
        return Err("grants frame too short for count header");
    }
    // SAFETY: caller warrants the buffer range.
    let bytes = unsafe {
        core::slice::from_raw_parts(ptr as *const u8, len as usize)
    };
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut out = Vec::with_capacity(count as usize);
    let mut off: usize = 4;
    for _ in 0..count {
        // name length + bytes
        if off + 4 > bytes.len() {
            return Err("grants frame truncated at name length");
        }
        let name_len = u32::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
        ]) as usize;
        off += 4;
        if off + name_len > bytes.len() {
            return Err("grants frame truncated at name bytes");
        }
        let name = core::str::from_utf8(&bytes[off..off + name_len])
            .map_err(|_| "grants frame name is not valid utf-8")?
            .to_string();
        off += name_len;
        // body length + bytes
        if off + 4 > bytes.len() {
            return Err("grants frame truncated at body length");
        }
        let body_len = u32::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
        ]) as usize;
        off += 4;
        if off + body_len > bytes.len() {
            return Err("grants frame truncated at body bytes");
        }
        let body = bytes[off..off + body_len].to_vec();
        off += body_len;
        out.push(GrantRecord { name, body });
    }
    Ok(out)
}

/// ADR-0026 (wasmos) §Rollout F.6d — read back the per-instance
/// grants table populated by [`wasmcm_instantiate_with_grants_v1`].
/// Enables host-side verification of the F.6a wire round-trip +
/// lets an outer runtime (wasmos-runtime) mirror the runtime-guest
/// view into its own InstanceRecord grants list without re-deriving
/// from the caller's original `caps` list.
///
/// Wire layout of the returned frame is identical to the input
/// frame [`wasmcm_instantiate_with_grants_v1`] consumes (matches
/// `wasmcm_cm_host::encode_translated_caps_frame`):
///
/// ```text
///   u32 LE: count
///   for each grant:
///     u32 LE: len(name) | UTF-8 name bytes
///     u32 LE: len(body) | opaque router bytes
/// ```
///
/// Returns a pointer to a freshly-allocated frame; the host reads
/// the count header, decodes the frame, then calls
/// [`wasmcm_free`] with `(ptr, frame_bytes)` where `frame_bytes`
/// is the returned `out_len` value. On error (stale handle, or
/// the instance was created via a pre-F.6a path with `None`
/// grants), returns `0` and sets `out_err_ptr` to the standard
/// 16-byte err struct.
///
/// # Errors
///
/// - `HOST_ERR_INVALID_HANDLE` — instance handle out of range OR
///   the instance was created via a pre-F.6a path (grants slot
///   is `None`, distinct from "instantiated with an empty grants
///   frame" which returns a 4-byte `[0,0,0,0]` empty-count frame).
///
/// # Safety
///
/// `out_len_ptr` must reference a writable 4-byte region; the
/// export writes the frame's total byte length there. `out_err_ptr`
/// must reference a writable 16-byte region (or be zero to opt out
/// of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_read_grants_v1(
    instance_handle: u32,
    out_len_ptr: u32,
    out_err_ptr: u32,
) -> u32 {
    with_state(|state| {
        let Some(grants) = state
            .instance_grants
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "instance handle out of range or created without a grants frame",
                0,
            );
            return 0;
        };

        // Encode the frame — exact layout mirror of
        // `wasmcm_cm_host::encode_translated_caps_frame`.
        let approx = 4
            + grants
                .iter()
                .map(|g| 4 + g.name.len() + 4 + g.body.len())
                .sum::<usize>();
        let mut frame = Vec::with_capacity(approx);
        #[allow(clippy::cast_possible_truncation)]
        let count = grants.len() as u32;
        frame.extend_from_slice(&count.to_le_bytes());
        for g in grants {
            #[allow(clippy::cast_possible_truncation)]
            let name_len = g.name.len() as u32;
            frame.extend_from_slice(&name_len.to_le_bytes());
            frame.extend_from_slice(g.name.as_bytes());
            #[allow(clippy::cast_possible_truncation)]
            let body_len = g.body.len() as u32;
            frame.extend_from_slice(&body_len.to_le_bytes());
            frame.extend_from_slice(&g.body);
        }

        // Publish frame length to out_len_ptr + return the pointer.
        #[allow(clippy::cast_possible_truncation)]
        let frame_len = frame.len() as u32;
        // SAFETY: caller warrants a writable 4-byte region at out_len_ptr.
        unsafe {
            core::ptr::write_unaligned(out_len_ptr as *mut u32, frame_len);
        }
        // Allocate the return buffer + copy the frame in. The host
        // will free it via wasmcm_free(ptr, frame_len).
        // SAFETY: dispatch_alloc is safe to call with valid size/align.
        let ptr = unsafe { dispatch_alloc(frame_len as usize, 4) };
        if ptr.is_null() {
            write_err(
                out_err_ptr,
                h::HOST_ERR_IO,
                "wasmcm_read_grants_v1: alloc failed",
                0,
            );
            return 0;
        }
        // SAFETY: dispatch_alloc returned a valid frame_len-sized region.
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), ptr, frame_len as usize);
        }
        ptr as u32
    })
}

/// Call a named component export, honouring the full argument codec
/// and reporting failures through `out_err_ptr`.
///
/// `arg_frame_ptr` / `arg_frame_len` is a [`codec::encode_frame`]
/// buffer of [`ComponentValue`] arguments. When `arg_frame_len == 0`
/// the codec treats the arguments as empty (matching the M11 v1
/// behaviour of the legacy [`wasmcm_call_export`]).
///
/// Returns a result frame pointer on success. The buffer begins with a
/// `u32 total_bytes_including_header` header — the host reads it,
/// consumes the frame via [`codec::decode_frame`], then calls
/// [`wasmcm_free`] with `(ptr, total_bytes)`. `0` is returned when the
/// export has no results (zero-length return list) *and* no error was
/// raised — the host checks `out_err_ptr` to disambiguate.
///
/// # Safety
///
/// See [`wasmcm_call_export`]. `out_err_ptr` must reference a writable
/// 16-byte region (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_call_export_v2(
    instance_handle: u32,
    name_ptr: u32,
    name_len: u32,
    arg_frame_ptr: u32,
    arg_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    // Wall 28e diag: record entry with the fiber's scratch handle.
    // SAFETY: single-threaded wasm; no-op when diag disabled.
    unsafe {
        crate::diag::record(
            crate::diag::op::CALL_EXPORT_ENTER,
            u64::from(instance_handle),
            u64::from(arg_frame_len),
        );
    }
    // Wall 28b: the JS loader (`wasmcm-runtime-guest-loader.mjs`
    // `#callExportAsync` / `#callExportSync`) has already called
    // `wasmcm_scratch_enter_call` before invoking us — the ACTIVE
    // scratch is already this fiber's dedicated heap-backed region.
    // Its paired `wasmcm_scratch_exit_call` fires after we return, so
    // we don't manage the region lifecycle here; we just allocate
    // return-frame bytes into whatever region is active.
    // SAFETY: caller warrants the name buffer.
    let name_bytes = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "export name is not valid utf-8",
            0,
        );
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_ERR,
                u64::from(instance_handle),
                u64::from(h::HOST_ERR_INVALID),
            );
        }
        return 0;
    };

    // SAFETY: caller warrants the arg buffer range.
    let arg_bytes = if arg_frame_len == 0 {
        &[][..]
    } else {
        unsafe {
            core::slice::from_raw_parts(arg_frame_ptr as *const u8, arg_frame_len as usize)
        }
    };
    let args = match codec::decode_frame(arg_bytes) {
        Ok(a) => a,
        Err(e) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &e.to_string(), 0);
            unsafe {
                crate::diag::record(
                    crate::diag::op::CALL_EXPORT_EXIT_ERR,
                    u64::from(instance_handle),
                    u64::from(h::HOST_ERR_INVALID),
                );
            }
            return 0;
        }
    };

    // Wall 27 (JSPI re-entry safety): the `instance.call_export` below
    // can suspend the outer stack via JSPI (e.g., a host-callback
    // dispatched inside the guest awaits ONNX inference). While
    // suspended, JS can fire ANOTHER entry-point call that also reaches
    // `with_state` — and the RefCell inside `GLOBAL` traps on the
    // re-entrant `try_borrow_mut`. We therefore extract the raw
    // pointers we need to the runtime + instance under a *brief*
    // `with_state` borrow, drop that borrow, and only then invoke
    // `call_export`. See docs/wall-27-investigation.md for the full
    // trace of the re-entry.
    //
    // SAFETY of the raw-pointer handoff: on wasm32-unknown-unknown the
    // interpreter is single-threaded. The pointers stay valid as long
    // as no re-entering `with_state` closure mutates
    // `state.instances` (a push could reallocate the Vec, invalidating
    // `instance_ptr`) or reassigns `GLOBAL.inner` to `None` (which no
    // code path does). The re-entering callers observed on the adopt
    // pipeline route through the leaf `host_func_registry` (see
    // `wasmcm_dispatch_host_func`) and never touch `state.instances`.
    let lookup = with_state(|state| {
        let Some((_, instance)) = state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
        else {
            return None;
        };
        let instance_ptr: *mut wasmcm_runtime::RuntimeInstance = instance;
        let engine_ptr: *mut _ = state.runtime.engine_mut();
        Some((instance_ptr, engine_ptr))
    });
    let Some((instance_ptr, engine_ptr)) = lookup else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "instance handle out of range",
            0,
        );
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_ERR,
                u64::from(instance_handle),
                u64::from(h::HOST_ERR_INVALID_HANDLE),
            );
        }
        return 0;
    };
    // Wall 28e diag: record the raw pointers captured for the
    // Wall 27 dance. If these dangle across a suspend, that's the
    // bug we're hunting.
    unsafe {
        crate::diag::record(
            crate::diag::op::RAW_PTR_CAPTURE,
            instance_ptr as usize as u64,
            10, // tag: instance_ptr
        );
        crate::diag::record(
            crate::diag::op::RAW_PTR_CAPTURE,
            engine_ptr as usize as u64,
            11, // tag: engine_ptr
        );
    }

    // SAFETY: with_state borrow has been dropped; the raw pointers
    // remain valid per the invariant documented above. `call_export`
    // may suspend via JSPI without deadlocking / trapping the guest.
    //
    // Note: call_export can call our WebAssembly.Suspending host imports,
    // which invoke `scratch_get_active` before awaiting and
    // `scratch_set_active(saved)` after resuming — so `dispatch_alloc`
    // stays bound to THIS fiber's region across any suspend/resume
    // interleaving with other fibers.
    let results = unsafe {
        match (*instance_ptr).call_export(&mut *engine_ptr, name, &args) {
            Ok(r) => r,
            Err(e) => {
                let (tag, msg, sub) = err_of_runtime(&e);
                let prefixed = if msg.is_empty() {
                    alloc::format!("in call_export('{name}')")
                } else {
                    alloc::format!("in call_export('{name}'): {msg}")
                };
                write_err(out_err_ptr, tag, &prefixed, sub);
                crate::diag::record(
                    crate::diag::op::CALL_EXPORT_EXIT_ERR,
                    u64::from(instance_handle),
                    u64::from(tag),
                );
                return 0;
            }
        }
    };
    if results.is_empty() {
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_OK,
                u64::from(instance_handle),
                0,
            );
        }
        return 0;
    }
    // Encode into a Vec, then copy into this fiber's scratch region.
    // The host reads the frame from that pointer and then calls
    // `wasmcm_free(ptr, len)` — the allocator's per-fiber lookup routes
    // that free back to THIS region even if another fiber has since
    // become the active one. When the region's cursor rewinds to 0 AND
    // it is retired (by scratch_exit_call below), the allocator drops
    // it so the Vec's backing memory returns to the global allocator.
    let frame = codec::encode_frame(&results);
    let ptr = unsafe { dispatch_alloc(frame.len(), 4) };
    if ptr.is_null() {
        write_err(
            out_err_ptr,
            h::HOST_ERR_IO,
            "dispatch scratch exhausted encoding result frame",
            0,
        );
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_ERR,
                u64::from(instance_handle),
                u64::from(h::HOST_ERR_IO),
            );
        }
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), ptr, frame.len());
    }
    // Region lifecycle is managed by the JS loader — it will call
    // `wasmcm_scratch_exit_call(handle)` after we return.
    unsafe {
        crate::diag::record(
            crate::diag::op::CALL_EXPORT_EXIT_OK,
            u64::from(instance_handle),
            ptr as usize as u64,
        );
    }
    ptr as u32
}

/// Trap-recovery: reset every guest-side transient per-call state on
/// this runtime so a host can retry after catching a hard trap.
///
/// # Background
///
/// [`wasmcm_call_export_v2`], [`wasmcm_dispatch_host_func`], and every
/// other export that pushes a scope onto the runtime's transient
/// state (reentry guard entry, dispatch-scratch bump, ...) relies on
/// RAII / LIFO-free discipline to unwind that scope on normal return.
/// On the `wasm32-unknown-unknown` target a wasm trap or a Rust panic
/// (both lower to `unreachable`) unwinds the wasm stack WITHOUT
/// running Rust destructors, and without executing the paired
/// `wasmcm_free`/`dispatch_free` pops. Every one of those transient
/// scopes then stays "held" forever, and subsequent calls see stale
/// state:
///
/// * The reentrancy guard's active set retains the owner of the
///   trapped call — the next `call_export` on that instance fails
///   with `RuntimeError::ReentryIntoInstance` (surfaces as guest err
///   tag=2 "reentry into instance #N rejected").
/// * The dispatch-scratch bump watermark stays wherever the last
///   `cabi_import_realloc` / `write_err` / value-frame encoder
///   pushed it. Subsequent allocations start above the used region,
///   burning through the arena, and eventually a
///   dispatch-scratch-write reads a NEIGHBOUR field that a prior
///   aborted call left as a stale pointer + length — the host sees
///   this as "value frame truncated: need N got M" garbage return-
///   frame decode.
///
/// # Usage
///
/// The host's `callExport` / `dispatchHostCallback` wrapper should
/// wrap the raw call in a `try/catch`; on any caught error, invoke
/// this extern with the same `instance_handle` before rethrowing so
/// the next call can proceed. Recovery is safe in that scope: a
/// rejected promise from the promising-wrapped export means the wasm
/// stack unwound (trap / abort — the transient state definitely
/// leaked); a soft error returned via `out_err_ptr` returned
/// normally through Rust `?` (the state already unwound, so this
/// call is a no-op on each individual scope).
///
/// The `instance_handle` is used only for the reentry-guard clear —
/// the dispatch-scratch reset is process-wide, since the scratch
/// stack is a single module-scoped `static` shared by every export.
/// Passing a bogus handle (or `0`) still resets the scratch and
/// still returns cleanly; only the reentry-guard clear is skipped.
///
/// Returns a bitmask summarising what was cleared:
///
/// * bit 0 (`1`) — reentry-guard entry for this instance was cleared.
/// * bit 1 (`2`) — additional reentry-guard entries were also
///   cleared (deep-trap case where an outer→delegate→callback chain
///   leaked more than one).
/// * bit 2 (`4`) — the dispatch-scratch cursor was pushed forward by
///   some aborted call and has now been reset to zero.
///
/// A return of `0` means the runtime was already clean — no leaked
/// state. Safe to ignore the return value; the bitmask exists for
/// tests + host telemetry that want to observe whether recovery
/// actually fired.
///
/// # When NOT to call this
///
/// Never call this while a legitimate `call_export` is JSPI-parked
/// on the wasm stack — the parked frame still holds pointers into
/// the dispatch scratch and its resume would use them. Recovery
/// callers rely on JS-side try/catch to distinguish: a rejected
/// promise means the wasm stack unwound (trap / abort — safe to
/// reset), a resolved promise means the parked frame returned
/// normally (nothing to reset).
///
/// # Safety
///
/// Trivial: reads only the handle and mutates the guard's active set
/// (under its own internal lock) plus the module-scoped scratch
/// cursor. No user-supplied pointers dereferenced.
#[no_mangle]
pub extern "C" fn wasmcm_reset_after_trap(instance_handle: u32) -> u32 {
    // Bit 0/1: reentry guard reset. Try the per-instance clear first —
    // when the caller knows the instance, this is the minimum-blast-
    // radius option and avoids stripping owners for other in-flight
    // instances the caller doesn't know about. If additional owners
    // were left over from a deep trap that unwound multiple frames,
    // record that in bit 1.
    let mut bits = with_state(|state| {
        let mut acc: u32 = 0;
        if let Some((_, instance)) = state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
        {
            if instance.force_release_reentry_entry_for_recovery() {
                acc |= 1;
            }
        }
        // Sweep any residual entries (from a deeper unwind). Bit 1
        // fires only if the per-instance clear above did NOT already
        // account for them.
        let extra = state.runtime.force_release_all_reentry_entries_for_recovery();
        if extra > 0 {
            acc |= 2;
        }
        acc
    });

    // Bit 2: dispatch-scratch reset. Independent of the instance
    // handle — the scratch is process-wide.
    // SAFETY: single-threaded target; the reset writes a static usize.
    let reclaimed = unsafe { crate::allocator::dispatch_reset() };
    if reclaimed > 0 {
        bits |= 4;
    }

    bits
}

/// Legacy alias for [`wasmcm_reset_after_trap`].
///
/// Kept so hosts pinned to the earlier extern name continue to work
/// without a wire-level change. The extended reset behaviour applies
/// through this entry point too — every host benefits from the
/// broader recovery, and the old name is source-compat.
///
/// Prefer [`wasmcm_reset_after_trap`] in new code — its return
/// bitmask carries strictly more information than the old
/// "0 vs 1" boolean.
///
/// # Safety
///
/// See [`wasmcm_reset_after_trap`].
#[no_mangle]
pub extern "C" fn wasmcm_reentry_release_after_trap(instance_handle: u32) -> u32 {
    // Preserve the historical return contract: 0 or 1, gated on
    // whether THIS instance's reentry entry was released. New
    // callers get the extra recovery for free (scratch reset + deep
    // sweep still happen) but the boolean shape they read from the
    // return is unchanged.
    let bits = wasmcm_reset_after_trap(instance_handle);
    u32::from((bits & 1) != 0)
}

// -----------------------------------------------------------------------------
// Introspection helpers.
// -----------------------------------------------------------------------------

/// Number of exports bound on the instance handle. Returns `0` for a
/// bogus handle. Useful for the Endive smoke test to assert that a
/// component's exports were discovered.
///
/// # Safety
///
/// See [`wasmcm_instantiate`].
#[no_mangle]
pub extern "C" fn wasmcm_instance_export_count(instance_handle: u32) -> u32 {
    // ADR-015 INV-5: with_state now RefCell-checks re-entrancy.
    with_state(|state| {
        state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
            .map_or(0, |(_, i)| {
                #[allow(clippy::cast_possible_truncation)]
                {
                    i.export_names().len() as u32
                }
            })
    })
}

/// Write the `index`th export name (UTF-8, no null terminator) into
/// `out_ptr` up to `out_cap` bytes. Returns the number of bytes
/// written (`0` if index out of range).
///
/// # Safety
///
/// `out_ptr..out_ptr+out_cap` must be a valid guest-memory range.
#[no_mangle]
pub extern "C" fn wasmcm_instance_export_name(
    instance_handle: u32,
    index: u32,
    out_ptr: u32,
    out_cap: u32,
) -> u32 {
    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some((_, inst)) = state
                .instances
                .get(instance_handle as usize)
                .and_then(Option::as_ref)
            else {
                return 0;
            };
            let names: Vec<&str> = inst.export_names();
            let Some(name) = names.get(index as usize) else {
                return 0;
            };
            let bytes = name.as_bytes();
            let n = core::cmp::min(bytes.len(), out_cap as usize);
            // SAFETY: caller warrants the buffer range.
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, n);
            #[allow(clippy::cast_possible_truncation)]
            {
                n as u32
            }
        })
    }
}

// -----------------------------------------------------------------------------
// Per-instance WIT introspection.
//
// Backing for `wasmos:host/embedder@0.1.0`'s `runtime-instance.introspect`
// and `runtime-instance.verify-world` methods. The runtime guest holds
// an `Arc<Component>` alongside every `RuntimeInstance` (see
// `RuntimeState::instances`), so the emit walk reuses the *same* IR
// that was validated at instantiation time — no re-parse, no drift.
//
// The JSON body itself is emitted by `wasmcm_tools_core::component_json::emit_json`
// — one source of truth shared with the native `wasmcm inspect --wit
// --format=json` CLI and the standalone `wasmcm-tools-guest` component.
// -----------------------------------------------------------------------------

/// Emit the instantiated component's WIT surface as a JSON manifest
/// string (schema: see `wasmcm_tools_core::component_json`).
///
/// Two-call size-then-copy discipline:
///
/// * On the first call the host passes `out_ptr == 0 || out_cap == 0`
///   to learn the byte length of the rendered JSON. The return value
///   is the required byte count; nothing is written.
/// * On the second call the host passes a buffer sized to that byte
///   count. Iff `out_cap >= required`, the JSON bytes are copied into
///   `out_ptr` and the return value is the number of bytes actually
///   written (== the required count). If `out_cap < required`, no
///   bytes are written and the return value is still the required
///   count — the host retries with a bigger buffer.
///
/// Zero return means "unknown instance handle". No `out_err_ptr` slot:
/// the only failure mode is a stale handle, which the host disambiguates
/// via [`wasmcm_instance_export_count`] (zero-return is unambiguous
/// because a real component always renders a non-empty JSON header
/// even when `imports`/`exports` are empty).
///
/// # Safety
///
/// `out_ptr..out_ptr+out_cap` must be a valid range in guest memory
/// when both are non-zero.
#[no_mangle]
pub extern "C" fn wasmcm_instance_introspect(
    instance_handle: u32,
    out_ptr: u32,
    out_cap: u32,
) -> u32 {
    use crate::runtime_state::InstanceHandleGuest;
    use wasmcm_tools_core::component_json::emit_json;
    use wasmcm_tools_core::DEFAULT_WORLD_NAME;
    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some(component) = state.instance_component(InstanceHandleGuest(instance_handle))
            else {
                return 0;
            };
            let json = emit_json(DEFAULT_WORLD_NAME, component);
            let bytes = json.as_bytes();
            #[allow(clippy::cast_possible_truncation)]
            let needed = bytes.len() as u32;
            if out_ptr != 0 && out_cap >= needed {
                // SAFETY: caller warrants the buffer range.
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, bytes.len());
            }
            needed
        })
    }
}

/// Verify the instantiated component's declared world structurally
/// satisfies `expected_wit` (WIT-source text at `(expected_wit_ptr,
/// expected_wit_len)`).
///
/// Delegates to `wasmcm_tools_core::validate_against::compare_world`
/// — the same walker `wasmcm validate --against` uses natively —
/// re-parsing the expected WIT via `wit_parser::Resolve::push_str`.
/// The instance's parsed [`wasmcm_ir::Component`] IR is reused directly
/// (no re-parse) because the guest holds an `Arc<Component>` alongside
/// every `RuntimeInstance`.
///
/// Returns `0` on match; a non-zero `h::HOST_ERR_*` tag on mismatch
/// with the diagnostic written into the 16-byte `out_err_ptr` slot
/// (same wire format as every other v2 export). Failure modes:
///
/// * `HOST_ERR_INVALID_HANDLE` — stale instance handle.
/// * `HOST_ERR_INVALID` — WIT text is not UTF-8, WIT parse fails,
///   no unique world can be selected, or one-or-more subtype
///   mismatches; the message carries a `\n`-joined diagnostic list.
///
/// # WIT-source contract
///
/// `expected_wit` must be *self-contained* — [`wit_parser::Resolve::push_str`]
/// does not touch the filesystem. Sources with `use ns:pkg/…` clauses
/// must be assembled on the caller's side before hitting this export
/// (or use the native CLI's `wasmcm validate --against <path>` mode,
/// which honors a sibling `deps/` tree).
///
/// # Safety
///
/// `expected_wit_ptr..expected_wit_ptr+expected_wit_len` must reference
/// a valid guest-memory UTF-8 range. `out_err_ptr` must reference a
/// writable 16-byte slot (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_instance_verify_world(
    instance_handle: u32,
    expected_wit_ptr: u32,
    expected_wit_len: u32,
    out_err_ptr: u32,
) -> u32 {
    use crate::runtime_state::InstanceHandleGuest;
    use wasmcm_tools_core::validate_against::compare_world;
    use wit_parser::Resolve;

    // SAFETY: caller warrants the WIT text range.
    let wit_bytes = unsafe {
        core::slice::from_raw_parts(expected_wit_ptr as *const u8, expected_wit_len as usize)
    };
    let Ok(expected_wit) = core::str::from_utf8(wit_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "verify-world: expected WIT text is not valid UTF-8",
            0,
        );
        return h::HOST_ERR_INVALID;
    };

    let mut resolve = Resolve::default();
    let pkg_id = match resolve.push_str("<expected>", expected_wit) {
        Ok(id) => id,
        Err(e) => {
            let msg = alloc::format!("verify-world: expected WIT failed to parse: {e:#}");
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
            return h::HOST_ERR_INVALID;
        }
    };
    let world_id = match resolve.select_world(&[pkg_id], None) {
        Ok(id) => id,
        Err(e) => {
            let msg = alloc::format!("verify-world: expected WIT world selection failed: {e:#}");
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
            return h::HOST_ERR_INVALID;
        }
    };

    // ADR-015 INV-5: with_state RefCell-checks re-entrancy internally;
    // `compare_world` borrows the `&Component` for the duration of a
    // single call — no re-entrancy through the guest during that span.
    let (found, issues) = with_state(|state| {
        match state.instance_component(InstanceHandleGuest(instance_handle)) {
            Some(component) => (true, compare_world(&resolve, world_id, component)),
            None => (false, Vec::new()),
        }
    });
    if !found {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "verify-world: instance handle out of range",
            0,
        );
        return h::HOST_ERR_INVALID_HANDLE;
    }
    if !issues.is_empty() {
        let msg = alloc::format!(
            "verify-world: component does not satisfy declared world:\n  {}",
            issues.join("\n  ")
        );
        write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
        return h::HOST_ERR_INVALID;
    }
    0
}

// -----------------------------------------------------------------------------
// Wall 1 (full-sandwich): host-provider registration + instantiate-with-imports.
//
// Together these carve out the ABI shape a host uses to say "please
// satisfy the component's `wasip2:host/primitives@0.1.0` import from
// the callback table I registered earlier". The Java side of the
// sandwich calls `wasmcm_register_host_provider` once at setup to
// stash an interface's name + slot count, then passes the resulting
// opaque handle back through `wasmcm_instantiate_with_imports_v2`'s
// imports frame.
//
// The frame layout matches the disabled sandwich test's Javadoc:
// `[u32 count]{u32 name_ptr, u32 name_len, u32 provider_handle}*` —
// name pointers reference guest memory the host copied strings into
// via `wasmcm_alloc` + `host_memory_write`.
//
// At this milestone the guest only records the intent — Wall 2 (in
// `wasmcm-runtime`) is what teaches the runtime to actually route a
// canon-lower against such an import back through a host callback.
// Until Wall 2 lands, a non-empty imports frame naming a component
// whose imports the runtime cannot satisfy locally surfaces as
// [`RuntimeError::UnsatisfiedImport`] with the specific import name —
// no fake success.
// -----------------------------------------------------------------------------

/// Register a host provider row in the per-guest provider table.
///
/// `name_ptr` / `name_len` points at a UTF-8 buffer in guest memory
/// (typically the interface id, e.g. `wasip2:host/primitives@0.1.0`).
/// `num_funcs` is the number of function slots the caller's dispatcher
/// will accept.
///
/// Returns a non-zero opaque handle on success, or `0` on failure with
/// the reason written into `out_err_ptr` (see the internal `write_err` helper).
///
/// The handle is only valid for the lifetime of this guest instance —
/// it indexes into a `Vec` on the singleton `RuntimeState` and does
/// not survive a re-instantiation of the guest module.
///
/// # Safety
///
/// See [`wasmcm_parse`]; the name buffer must be a valid guest-memory
/// range and `out_err_ptr` must reference a writable 16-byte slot (or
/// be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_register_host_provider(
    name_ptr: u32,
    name_len: u32,
    num_funcs: u32,
    out_err_ptr: u32,
) -> u32 {
    // SAFETY: caller warrants the name buffer.
    let name_bytes = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "host provider name is not valid utf-8",
            0,
        );
        return 0;
    };
    let entry = HostProviderEntry {
        name: name.to_string(),
        num_funcs,
        // Holdout-3.5 memory-mode is opt-in on the raw-extern wire
        // via the companion `wasmcm_host_provider_attach_memory`
        // (see below); the initial registration carries no memory
        // context so pre-memory-mode callers are unaffected.
        memory: None,
    };
    // ADR-015 INV-5: with_state RefCell-checks re-entrancy internally.
    with_state(|state| state.register_host_provider(entry).0)
}

/// Attach a memory-mode context to a previously registered host
/// provider on the raw-extern wire. Companion to the WIT-native
/// `wasmos:host/embedder-api.host-provider.attach-memory` method (see
/// `crate::wit_bindings::HostProviderImpl::attach_memory`).
///
/// `provider_handle` is a non-zero handle returned by a prior
/// [`wasmcm_register_host_provider`]. `memory_handle` and
/// `realloc_handle` are opaque host-side `u64`s the guest passes
/// verbatim into [`wasmcm_host_api::MemoryHandle::from_raw`] /
/// [`wasmcm_host_api::FuncHandle::from_raw`] — the host owns the
/// underlying tables, the guest never interprets them.
///
/// `string_encoding_tag` matches the tag encoding used by
/// [`crate::codec`]: `0` = UTF-8, `1` = UTF-16, `2` =
/// Latin1-or-UTF-16. Any other value surfaces as
/// `HOST_ERR_INVALID` and no memory context is attached.
///
/// Returns `1` on success, `0` on failure with the reason written
/// into `out_err_ptr` (see the internal `write_err` helper).
///
/// # Backwards compatibility
///
/// Additive: pre-Holdout-3.5 hosts never call this and their
/// providers behave exactly as before — `memory: None` on the
/// `ImportedInstance::HostCallback` variant and opts-derived-only
/// memory context on the runtime side.
///
/// # Safety
///
/// The same `out_err_ptr` protocol as the other extern exports —
/// pass `0` to opt out of diagnostics, or a writable 16-byte slot.
#[no_mangle]
pub extern "C" fn wasmcm_host_provider_attach_memory(
    provider_handle: u32,
    memory_handle: u64,
    realloc_handle: u64,
    string_encoding_tag: u32,
    out_err_ptr: u32,
) -> u32 {
    use wasmcm_canonical::StringEncoding;
    use wasmcm_runtime::HostCallbackMemory;

    let string_encoding = match string_encoding_tag {
        0 => StringEncoding::Utf8,
        1 => StringEncoding::Utf16,
        2 => StringEncoding::Latin1Utf16,
        other => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID,
                &alloc::format!(
                    "wasmcm_host_provider_attach_memory: string-encoding tag {other} is out of range (expected 0=utf8, 1=utf16, 2=latin1+utf16)"
                ),
                0,
            );
            return 0;
        }
    };
    let ctx = HostCallbackMemory {
        memory: wasmcm_host_api::MemoryHandle::from_raw(memory_handle),
        realloc: wasmcm_host_api::FuncHandle::from_raw(realloc_handle),
        string_encoding,
    };
    // ADR-015 INV-5: RefCell-checked re-entrancy.
    let ok = with_state(|state| {
        state.attach_host_provider_memory(HostProviderHandle(provider_handle), ctx)
    });
    if !ok {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            &alloc::format!(
                "wasmcm_host_provider_attach_memory: unknown provider handle {provider_handle}"
            ),
            0,
        );
        return 0;
    }
    1
}

/// ADR-0026 (wasmos) §F.6e step 4a (2026-08-12) — source the raw
/// `u64` [`wasmcm_host_api::MemoryHandle`] for a workload's core
/// export named `name` (typically `"memory"`).
///
/// Pairs with [`wasmcm_instance_get_export_func_handle`] as the
/// two input feeders for the pre-existing
/// [`wasmcm_host_provider_attach_memory`] export: an embedder that
/// wants to attach a memory-mode context to a registered host
/// provider (so aggregate params/results lift/lower through the
/// workload's own linear memory + `cabi_realloc`) can now source
/// real handles rather than passing stub sentinels.
///
/// Walks every core instance registered against the resolved
/// [`wasmcm_runtime::RuntimeInstance`] via
/// [`wasmcm_runtime::RuntimeInstance::find_core_export_memory`] and
/// returns the first matching handle. Returns `0` and writes to
/// `out_err_ptr` when:
///
/// * `HOST_ERR_INVALID_HANDLE` — instance handle out of range.
/// * `HOST_ERR_INVALID` — name is not valid UTF-8.
/// * `HOST_ERR_INVALID` — no core instance exports a memory of
///   this name (surfaces here rather than as a silent zero so a
///   caller typo doesn't collapse into a mysterious downstream
///   trap when the stub handle later dispatches).
/// * Engine errors surface as the mapped
///   [`h::HOST_ERR_*`] tag via [`err_of_engine`].
///
/// # Safety
///
/// `name_ptr..name_ptr+name_len` must be a valid guest-memory
/// range. `out_err_ptr` mirrors the standard 16-byte err-slot
/// protocol (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_instance_get_memory_handle(
    instance_handle: u32,
    name_ptr: u32,
    name_len: u32,
    out_err_ptr: u32,
) -> u64 {
    // SAFETY: caller warrants the name buffer.
    let name_bytes = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "wasmcm_instance_get_memory_handle: export name is not valid utf-8",
            0,
        );
        return 0;
    };
    // Copy the name to an owned buffer before dropping the guest
    // memory slice — the engine round-trip below may reach back
    // into with_state / host imports and we want the borrow of
    // guest memory to end here.
    let name_owned: String = name.to_string();
    with_state(|state| {
        let Some((_, instance)) = state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "wasmcm_instance_get_memory_handle: instance handle out of range",
                0,
            );
            return 0;
        };
        let engine = state.runtime.engine_mut();
        match instance.find_core_export_memory(engine, name_owned.as_str()) {
            Ok(Some(handle)) => handle.to_raw(),
            Ok(None) => {
                write_err(
                    out_err_ptr,
                    h::HOST_ERR_INVALID,
                    &alloc::format!(
                        "wasmcm_instance_get_memory_handle: no core instance exports a memory named '{name_owned}'"
                    ),
                    0,
                );
                0
            }
            Err(e) => {
                let (tag, msg, sub) = err_of_engine(&e);
                write_err(out_err_ptr, tag, &msg, sub);
                0
            }
        }
    })
}

/// ADR-0026 (wasmos) §F.6e step 4a (2026-08-12) — source the raw
/// `u64` [`wasmcm_host_api::FuncHandle`] for a workload's core
/// export named `name` (typically `"cabi_realloc"`).
///
/// Twin of [`wasmcm_instance_get_memory_handle`] — see that
/// export's docstring for the wider design + failure modes.
///
/// Walks every core instance via
/// [`wasmcm_runtime::RuntimeInstance::find_core_export_func`] and
/// returns the first matching handle. Returns `0` and writes to
/// `out_err_ptr` on error (same tag palette as the memory twin).
///
/// # Safety
///
/// See [`wasmcm_instance_get_memory_handle`].
#[no_mangle]
pub extern "C" fn wasmcm_instance_get_export_func_handle(
    instance_handle: u32,
    name_ptr: u32,
    name_len: u32,
    out_err_ptr: u32,
) -> u64 {
    // SAFETY: caller warrants the name buffer.
    let name_bytes = unsafe {
        core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
    };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "wasmcm_instance_get_export_func_handle: export name is not valid utf-8",
            0,
        );
        return 0;
    };
    let name_owned: String = name.to_string();
    with_state(|state| {
        let Some((_, instance)) = state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "wasmcm_instance_get_export_func_handle: instance handle out of range",
                0,
            );
            return 0;
        };
        let engine = state.runtime.engine_mut();
        match instance.find_core_export_func(engine, name_owned.as_str()) {
            Ok(Some(handle)) => handle.to_raw(),
            Ok(None) => {
                write_err(
                    out_err_ptr,
                    h::HOST_ERR_INVALID,
                    &alloc::format!(
                        "wasmcm_instance_get_export_func_handle: no core instance exports a func named '{name_owned}'"
                    ),
                    0,
                );
                0
            }
            Err(e) => {
                let (tag, msg, sub) = err_of_engine(&e);
                write_err(out_err_ptr, tag, &msg, sub);
                0
            }
        }
    })
}

/// Pre-register a host-compiled core module keyed by content SHA-256.
///
/// Companion to the [`wasmcm-decompose`](../../wasmcm_decompose/index.html)
/// build-time tool. When a host build-time-bundles each of a
/// component's embedded core modules (because dynamic Wasm compilation
/// is banned in its execution environment — Cloudflare Workers being
/// the motivating case), it calls this before
/// [`wasmcm_instantiate_with_imports_v2`] once per unique module:
///
///   1. Compute SHA-256 of the module's raw bytes.
///   2. Compile the module into a host-side `WebAssembly.Module` (JS)
///      / `wasmtime::Module` (Rust) / equivalent, obtaining an opaque
///      `u64` handle in the same shape [`HostEngine::compile`](wasmcm_host_api::HostEngine::compile)
///      would have received from a `host-compile` extern call.
///   3. Call `wasmcm_provide_precompiled_module(hash_ptr, hash_len,
///      host_module_handle)`.
///
/// The runtime-guest stashes `(hash → host_module_handle)` in the
/// [`crate::precompiled_registry`] global. When
/// [`HostEngine::compile`](wasmcm_host_api::HostEngine::compile) is later invoked
/// (during `instantiate_with_imports_v2` unrolling the component's
/// core-module instantiations), it hashes the incoming bytes, hits
/// the registry, and returns the pre-registered handle directly —
/// never touching the banned `host-compile` primitive.
///
/// # Wire arguments
///
/// * `hash_ptr` / `hash_len` — a 32-byte SHA-256 digest in guest
///   memory. Any other `hash_len` fails with `HOST_ERR_INVALID`.
/// * `host_module_handle` — the opaque `u64` the host allocated for
///   the pre-compiled module. Treated as a black box; passed verbatim
///   to `ModuleHandle::from_raw` inside `HostEngineWasm::compile`.
///
/// Returns `1` on success, `0` on any error (with detail written to
/// `out_err_ptr` per the standard 16-byte err-slot protocol).
///
/// # Idempotency
///
/// Registering the same hash twice overwrites the earlier handle,
/// mirroring `wasmcm_host_provider_attach_memory`'s replace-semantics.
/// Hosts that boot multiple components can safely call this once per
/// unique module across their entire manifest bundle.
///
/// # Backwards compatibility
///
/// Additive. Hosts that never call this see identical behaviour —
/// [`HostEngine::compile`](wasmcm_host_api::HostEngine::compile) does a single
/// BTreeMap lookup on an empty map (constant time) and then falls
/// through to the existing `host_compile` path.
///
/// # Safety
///
/// `hash_ptr..hash_ptr+hash_len` must be a valid guest-memory range.
/// `out_err_ptr` must reference a writable 16-byte slot (or be zero
/// to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_provide_precompiled_module(
    hash_ptr: u32,
    hash_len: u32,
    host_module_handle: u64,
    out_err_ptr: u32,
) -> u32 {
    // SAFETY: caller warrants the hash buffer.
    let hash_bytes = unsafe {
        core::slice::from_raw_parts(hash_ptr as *const u8, hash_len as usize)
    };
    if hash_bytes.len() != crate::precompiled_registry::HASH_LEN {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            &alloc::format!(
                "wasmcm_provide_precompiled_module: hash length {} != {} (SHA-256)",
                hash_bytes.len(),
                crate::precompiled_registry::HASH_LEN,
            ),
            0,
        );
        return 0;
    }
    let ok = crate::precompiled_registry::insert(hash_bytes, host_module_handle);
    // `insert` returns false only on wrong length, which we already
    // gated above. Defence-in-depth surface it if that ever changes.
    if !ok {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "wasmcm_provide_precompiled_module: registry rejected insert",
            0,
        );
        return 0;
    }
    1
}

/// v2-decompose companion to [`wasmcm_provide_precompiled_module`]
/// that ALSO carries the raw core-module bytes.
///
/// # Why v2 needs bytes
///
/// A v2-stripped component (see [`wasmcm_parser::stripped`]) has its
/// top-level `ModuleSection`s removed from the wire; only the SHA-256
/// digests survive, in the leading `wasmcm-decomposed-v1` custom
/// section. [`wasmcm_parse_v2`] must splice the actual module bytes
/// back into those slots BEFORE the parser sees the component. This
/// entry point is how the host hands those bytes over — once at boot,
/// before the first parse — so the reconstruction pass can look each
/// hash up.
///
/// # Wire arguments
///
/// * `hash_ptr` / `hash_len` — 32-byte SHA-256 digest in guest
///   memory. Any other `hash_len` fails with `HOST_ERR_INVALID`.
/// * `bytes_ptr` / `bytes_len` — the raw module bytes whose digest
///   equals the hash. Copied out of guest memory into a heap `Arc`
///   the registry retains. NO digest verification is done here; the
///   host is trusted (its build pipeline computed both). The compile
///   short-circuit re-hashes at call time as a defence in depth.
/// * `host_module_handle` — the same opaque `u64` shape as
///   [`wasmcm_provide_precompiled_module`] takes.
///
/// # Idempotency
///
/// Registering the same hash twice overwrites the earlier entry
/// entirely (both handle and bytes). Hosts that boot multiple
/// components with overlapping module sets pay the byte allocation
/// once per unique hash across the aggregate manifest.
///
/// # Backwards compatibility
///
/// Additive. The existing [`wasmcm_provide_precompiled_module`]
/// (bytes-less) keeps working; v1 hosts that never call this see
/// identical behaviour. Only v2-stripped components require the
/// bytes-carrying variant.
///
/// # Safety
///
/// Both `hash_ptr..hash_ptr+hash_len` and
/// `bytes_ptr..bytes_ptr+bytes_len` must be valid guest-memory ranges.
/// `out_err_ptr` must reference a writable 16-byte slot (or be zero
/// to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_provide_precompiled_module_with_bytes(
    hash_ptr: u32,
    hash_len: u32,
    bytes_ptr: u32,
    bytes_len: u32,
    host_module_handle: u64,
    out_err_ptr: u32,
) -> u32 {
    // SAFETY: caller warrants the hash buffer.
    let hash_bytes = unsafe {
        core::slice::from_raw_parts(hash_ptr as *const u8, hash_len as usize)
    };
    if hash_bytes.len() != crate::precompiled_registry::HASH_LEN {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            &alloc::format!(
                "wasmcm_provide_precompiled_module_with_bytes: hash length {} != {} (SHA-256)",
                hash_bytes.len(),
                crate::precompiled_registry::HASH_LEN,
            ),
            0,
        );
        return 0;
    }
    // SAFETY: caller warrants the module bytes buffer.
    let module_bytes = unsafe {
        core::slice::from_raw_parts(bytes_ptr as *const u8, bytes_len as usize)
    };
    // Cheap-clone into an Arc<[u8]> so the reconstruction pass can
    // hand it to the parser without copying again.
    let arc: alloc::sync::Arc<[u8]> = alloc::sync::Arc::from(module_bytes);
    let ok = crate::precompiled_registry::insert_with_bytes(
        hash_bytes,
        arc,
        host_module_handle,
    );
    if !ok {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "wasmcm_provide_precompiled_module_with_bytes: registry rejected insert",
            0,
        );
        return 0;
    }
    1
}

/// Instantiate a component previously returned by [`wasmcm_parse_v2`],
/// supplying an imports frame that names host providers to satisfy each
/// component-level import.
///
/// `imports_frame_ptr` / `imports_frame_len` points at a length-prefixed
/// buffer laid out as `u32 count | { u32 name_ptr, u32 name_len, u32
/// provider_handle } * count`. Each `name_ptr` slice references guest
/// memory the host wrote into via [`wasmcm_alloc`] + `host_memory_write`;
/// each `provider_handle` was returned by a prior
/// [`wasmcm_register_host_provider`] call.
///
/// `wasmcm_instantiate_v2` remains the no-import fast path. When
/// `imports_frame_len == 0` (or `count == 0`) this entry point is
/// exactly equivalent to `wasmcm_instantiate_v2`.
///
/// # Wall 2 wiring
///
/// Each row of the imports frame is threaded through as an
/// [`ImportedInstance::HostCallback`] variant on the runtime's
/// `instantiate_with_imports` map. The closure captures the row's
/// `provider_handle` and, when the runtime dispatches through it,
/// marshals the [`ComponentValue`] args into a codec frame and
/// invokes the [`h::wasmcm_host_call`] extern (Wall 3 resolves that
/// import at bind time to the host-side `HostCallbackDispatcher` —
/// see `host_callback_dispatch` below for the guest half of the
/// wire).
///
/// # Landed dispatch chain (2026-07-25 onward)
///
/// The `HostCallback` slot is validated + recorded at bind time
/// (Wall 2's exit criterion), and the M4-carryover round wired the
/// runtime's `CoreInstance::Instantiate { args: non-empty }` +
/// `resolve_core_func` on `Origin::Canon` paths (see
/// `crates/wasmcm-runtime/tests/m4_carryover_gaps.rs` and
/// `docs/milestones/M4-aggregate-canonical-abi.md` §M4-carryover).
/// The canon-lower → callback dispatch is therefore live for the
/// scalar `Canon::Lower` shape:
///
/// * The synthesised `FuncHandle` (via `HostEngine::create_host_func`)
///   trampolines `Value` → `ComponentValue` → user dispatcher →
///   `ComponentValue` → `Value` in `RuntimeInstance::synthesize_canon_lower_func`.
/// * The sandwich provider component (`wasi_p2_clocks.component.wasm`)
///   runs end-to-end through this path in `probe_wasi_p2_clocks.rs`.
///
/// # Remaining gaps (block Endive `connectorInstantiateSmoke` on the
///   P3 adapter fixture)
///
/// Diagnosis of `adapter-wasm-cm.component.wasm` (2026-07-26): the
/// component parses cleanly (post-aa6123a null-alloc fix) but does
/// not instantiate through `instantiate_with_imports_v2` because it
/// exercises canon shapes beyond the scalar `Canon::Lower` arm the
/// M4-carryover landed. Three specific holdouts, each producing a
/// distinct `RuntimeError::Unsupported` from
/// `synthesize_canon_lower_func`:
///
/// 1. **Async / stream / future canon opcodes** — the runtime's eager
///    `Feature::Async|Stream|Future` check in
///    `instantiate_with_ref_imports` short-circuits any component
///    that used those features. wit-bindgen 0.36's P3 emitter sets
///    the bits whenever the WIT declares `async func` /
///    `stream<T>` / `future<T>` even when the *actual runtime path*
///    for the immediate call would not touch async machinery. The
///    fix is not a simple check relaxation — the deferred canon
///    variants (`task-return`, `subtask-*`, `waitable-set-*`,
///    `stream.{new,read,write,cancel,drop}`, `future.*`) each need
///    their own core-func trampoline + host-runtime dispatch. This
///    is the async-CM milestone arc.
/// 2. **`Canon::ResourceNew` / `ResourceDrop` / `ResourceRep` as
///    core-func imports** — wit-bindgen 0.36+ emits these canons as
///    core-func imports on the guest's main module (see canon
///    ordinal shapes in `dump_features` output). M6 wired the
///    host-side call surface (`RuntimeInstance::drop_resource` &c.)
///    but did not wire a synthesised trampoline that the guest core
///    module can bind against; `synthesize_canon_lower_func` now
///    returns a clean per-canon-kind diagnostic naming the offending
///    ordinal.
/// 3. **Handle- / aggregate-typed canon-lower signatures** — even
///    for the wired `Canon::Lower` arm, `mint_host_callback_handle`
///    refuses `own<T>` / `borrow<T>` / string / list / record / etc.
///    params or results (see `scalar_kind_of`). The P3 adapter's
///    `wasmos:host/http` fetch signature (record request → record
///    response) hits this on synthesis.
///
/// The three holdouts are independent — closing (1) requires a
/// dispatcher infrastructure round; closing (2) needs a shared
/// resource-table registry the synthesised trampoline can reach from
/// its `'static` callback closure; closing (3) is an extension of
/// the existing scalar bridge into the memory-mode lift/lower path
/// that `RuntimeInstance::call_export` already speaks.
///
/// # Safety
///
/// See [`wasmcm_instantiate_v2`]. The imports frame range must be a
/// valid guest-memory span; every embedded `name_ptr` / `name_len`
/// slice must be too. `out_err_ptr` mirrors the standard error slot.
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_with_imports_v2(
    component_handle: u32,
    imports_frame_ptr: u32,
    imports_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    // Decode the imports frame up front so a malformed frame surfaces
    // as a clean HOST_ERR_INVALID before touching the runtime.
    let imports = match decode_imports_frame(imports_frame_ptr, imports_frame_len) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };
    // Wall 27 (JSPI re-entry safety): mirror `wasmcm_call_export_v2`'s
    // split. `runtime.instantiate_with_imports` runs constructor code
    // that can dispatch host callbacks; those may JSPI-suspend the
    // outer stack, and JS-fired re-entrant entry-point calls that
    // reach `with_state` would trap on RefCell double-borrow.
    //
    // Phase 1: resolve the component + provider entries under a brief
    // `with_state` borrow and stash raw pointers we need afterwards.
    // Phase 2: run the actual instantiation outside any borrow.
    // Phase 3: register the resulting instance under a brief re-borrow.
    struct Prepared {
        component: Arc<wasmcm_ir::Component>,
        resolved: Vec<(String, u32, u32, Option<wasmcm_runtime::HostCallbackMemory>)>,
        runtime_ptr: *mut wasmcm_runtime::Runtime<crate::host_engine::HostEngineWasm>,
    }

    let prep_result: Result<Prepared, (u32, String, u32)> = with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            return Err((
                h::HOST_ERR_INVALID_HANDLE,
                String::from("component handle out of range"),
                0,
            ));
        };
        let mut resolved: Vec<(String, u32, u32, Option<wasmcm_runtime::HostCallbackMemory>)> =
            Vec::with_capacity(imports.len());
        for row in &imports {
            let Some(entry) = state.host_provider(HostProviderHandle(row.provider_handle))
            else {
                let msg = alloc::format!(
                    "imports frame references unknown host provider handle {} for '{}'",
                    row.provider_handle,
                    row.name,
                );
                return Err((h::HOST_ERR_INVALID_HANDLE, msg, 0));
            };
            resolved.push((
                row.name.to_string(),
                row.provider_handle,
                entry.num_funcs,
                entry.memory,
            ));
        }
        let runtime_ptr: *mut _ = &mut state.runtime;
        Ok(Prepared { component, resolved, runtime_ptr })
    });
    let Prepared { component, resolved, runtime_ptr } = match prep_result {
        Ok(p) => p,
        Err((tag, msg, sub)) => {
            write_err(out_err_ptr, tag, &msg, sub);
            return 0;
        }
    };

    // Build the import_map outside the borrow. The `dispatch` closures
    // capture the raw `provider_handle` only; they do not reach into
    // `state` themselves — the callback body (`host_callback_dispatch`)
    // is a leaf that uses `dispatch_alloc` + the `wasmcm_host_call`
    // extern (no `with_state`).
    let mut import_map: BTreeMap<alloc::string::String, ImportedInstance<'_>> = BTreeMap::new();
    for (name, provider_handle, num_funcs, provider_memory) in resolved {
        let dispatch: HostCallbackDispatch =
            alloc::sync::Arc::new(move |func_idx, args| {
                host_callback_dispatch(provider_handle, func_idx, args)
            });
        import_map.insert(
            name,
            ImportedInstance::HostCallback {
                provider_id: HostProviderId(provider_handle),
                num_funcs,
                dispatch,
                memory: provider_memory,
            },
        );
    }

    // Phase 2: no `with_state` borrow live. The runtime may drive
    // guest constructor code that invokes host callbacks; those await
    // freely without tripping the RefCell.
    //
    // SAFETY: `runtime_ptr` remains valid as long as `GLOBAL.inner` is
    // not cleared and `state.runtime` is not replaced. Both hold under
    // the re-entering call shapes the adopt pipeline exercises.
    let instantiate_result = unsafe {
        (*runtime_ptr).instantiate_with_imports(component.clone(), import_map)
    };

    match instantiate_result {
        Ok(inst) => with_state(|state| state.register_instance(component, inst).0),
        Err(e) => {
            let (tag, msg, sub) = err_of_runtime(&e);
            write_err(out_err_ptr, tag, &msg, sub);
            0
        }
    }
}

/// The per-callback body invoked from an
/// [`ImportedInstance::HostCallback`] closure the guest built inside
/// [`wasmcm_instantiate_with_imports_v2`].
///
/// Encodes the [`ComponentValue`] args into a codec frame, invokes the
/// [`h::wasmcm_host_call`] extern (satisfied by the Java side at
/// bind time — see the runtime-guest loader's registered import
/// handlers), and decodes the returned frame back into
/// [`ComponentValue`]s. Any error the host surfaces through the
/// standard `out_err_ptr` protocol becomes a
/// [`RuntimeError::Engine(wasmcm_host_api::Error::*)`] via the
/// `decode_host_err_frame` helper.
///
/// # Ceiling
///
/// This function is only reachable from a callback the runtime
/// actually dispatches; today the canon-lower ⇒ callback chain is
/// still deferred (see the `wasmcm_instantiate_with_imports_v2`
/// doc-comment). The wire is nonetheless the honest end-state — the
/// Java side implementing `env.wasmcm_host_call` can exercise it
/// directly from a test that hand-calls the returned dispatcher on
/// the `RuntimeInstance` (see `RuntimeInstance::host_callback_dispatch`
/// on the runtime crate).
fn host_callback_dispatch(
    provider_handle: u32,
    func_idx: u32,
    args: &[ComponentValue],
) -> Result<alloc::vec::Vec<ComponentValue>, RuntimeError> {
    // ADR-017 path (b) — under `trampoline-inline` route through the
    // WIT-typed `host-call-v2` dual instead of the raw
    // `env.wasmcm_host_call_v2` extern. The WIT dual lets
    // `wasm-tools component new` resolve the import cleanly (no
    // `--adapt` needed) and lets wit-bindgen consumers auto-wire
    // the binding. See ADR-017 §"Update 2026-08-18 — proxy
    // measurement" for the switch rationale + measured cost.
    //
    // wasm32-only: wit-bindgen's `wasmos::host::embedder_callbacks::*`
    // exists only on the wasm32 target. Off-wasm32 (native `cargo
    // test` for the crate's unit tests) we fall through to the raw-
    // extern arm below, which itself no-ops through the `host_stubs`
    // family in `crate::host_imports`.
    #[cfg(all(feature = "trampoline-inline", target_arch = "wasm32"))]
    {
        return crate::wit_bindings::host_callback_dispatch_wit_v2(
            provider_handle,
            func_idx,
            args,
        );
    }

    // Wall 28e diag: this is the raw-extern path (ADR-017 fast path);
    // wit_bindings has its own dispatcher. Girder's `girder:actor/host`
    // routes through THIS via the CmHostedLinker chain.
    #[allow(unreachable_code)]
    unsafe {
        crate::diag::record(
            crate::diag::op::HOST_CALLBACK_ENTER,
            (u64::from(provider_handle) << 32) | u64::from(func_idx),
            args.len() as u64,
        );
    }
    // Encode args into a codec frame. `encode_frame` returns a
    // heap-owned `Vec` whose buffer lives in wasm linear memory,
    // exactly the same address space the dispatch-scratch region
    // sits in — so the host extern can `mem.readBytes(ptr, len)` it
    // through its guest-memory-view API without a scratch detour.
    //
    // Wall 22 revisit (2026-08-13): we used to `dispatch_alloc` a
    // scratch buffer of `args_frame.len()` and `copy_nonoverlapping`
    // the frame into it. That doubled the memory footprint on the
    // encode side (heap Vec + scratch copy), and M11's
    // `nomic-embed-text-v1.5` bundle — whose `model.onnx` runs
    // ~500 MiB — pushed the copy past the 256 MiB scratch cap
    // (Wall 21 doubled it from 128 MiB) and blew up as
    // "dispatch scratch exhausted encoding callback args". Skipping
    // the memcpy lets a ~half-gigabyte payload ride on
    // ~half-gigabyte of wasm memory instead of ~one gigabyte.
    //
    // Lifetime: `args_frame` is a stack-local owning the buffer for
    // the whole `host_callback_dispatch` scope, which brackets the
    // synchronous `h::wasmcm_host_call{,_v2}` extern call. That
    // extern can suspend under JSPI while the host reads the buffer,
    // and per ADR-017 §"Wall-27 JSPI re-entry safety" Rust's stack
    // (including any owning locals rooted in the wasm heap) is
    // preserved across suspend/resume — the pointer stays valid the
    // whole time the host needs it. On normal or error return the
    // `Vec` drops naturally and its heap slot is reclaimed by
    // whichever `#[global_allocator]` the crate graph is using; no
    // paired `dispatch_free(args_ptr, ...)` — that would corrupt the
    // bump cursor by trying to LIFO-pop a slot that was never
    // scratch-allocated.
    let args_frame = codec::encode_frame(args);
    let args_ptr = args_frame.as_ptr() as *mut u8;
    // Two u32 out-slots for the host-allocated results frame, plus
    // the 16-byte err slot.
    let out_ptr_slot = unsafe { dispatch_alloc(4, 4) };
    let out_len_slot = unsafe { dispatch_alloc(4, 4) };
    let err_slot = unsafe { dispatch_alloc(16, 4) };
    if out_ptr_slot.is_null() || out_len_slot.is_null() || err_slot.is_null() {
        // LIFO free in reverse allocation order.
        if !err_slot.is_null() {
            unsafe { dispatch_free(err_slot, 16) };
        }
        if !out_len_slot.is_null() {
            unsafe { dispatch_free(out_len_slot, 4) };
        }
        if !out_ptr_slot.is_null() {
            unsafe { dispatch_free(out_ptr_slot, 4) };
        }
        // `args_ptr` points into the `args_frame` heap Vec — no
        // scratch pop; the Vec drops on scope exit.
        return Err(host_error("dispatch scratch exhausted for callback out-slots"));
    }
    // Zero the out-slots so a host that fails without writing them
    // does not leave dangling stack junk to be interpreted as a
    // pointer. LIFO free later reclaims them regardless.
    // SAFETY: freshly-allocated buffers we own for the duration.
    unsafe {
        core::ptr::write_bytes(out_ptr_slot, 0, 4);
        core::ptr::write_bytes(out_len_slot, 0, 4);
        core::ptr::write_bytes(err_slot, 0, 16);
    }
    // SAFETY: extern call; slot pointers are all valid, args frame
    // is inside guest memory per `dispatch_alloc` contract.
    //
    // Non-`trampoline-inline` legacy fallback: call the raw
    // `env.wasmcm_host_call` extern. Wire is the identical 7-arg
    // C-ABI shape — args in guest linear memory, out-ptr / out-len /
    // err slots the host writes into. This arm is only reached when
    // the `trampoline-inline` feature is OFF; when it's on,
    // `host_callback_dispatch` early-returns above through the
    // WIT-typed `host-call-v2` dual per ADR-017 §"Update 2026-08-18".
    //
    // Wall-27 invariant (see ADR-017 §"Wall-27 JSPI re-entry safety"):
    // this function is a *leaf* — it must not directly or transitively
    // touch `with_state`, borrow `GLOBAL.inner`, or invoke any
    // function that does. `dispatch_alloc` / `dispatch_free` and the
    // one host_call extern are the only calls permitted.
    #[allow(clippy::cast_possible_truncation)]
    let _ = unsafe {
        h::wasmcm_host_call(
            provider_handle,
            func_idx,
            args_ptr as u32,
            args_frame.len() as u32,
            out_ptr_slot as u32,
            out_len_slot as u32,
            err_slot as u32,
        )
    };
    // Read the tag; on any non-OK tag surface a diagnostic and bail.
    let tag = unsafe { core::ptr::read_unaligned(err_slot.cast::<u32>()) };
    if tag != h::HOST_OK {
        // Best-effort message extraction; matches the standard
        // 16-byte err-slot layout the guest itself writes.
        let payload_len = unsafe { core::ptr::read_unaligned(err_slot.add(4).cast::<u32>()) };
        let payload_ptr = unsafe { core::ptr::read_unaligned(err_slot.add(8).cast::<u32>()) };
        let msg = if payload_len > 0 && payload_ptr != 0 {
            let bytes = unsafe {
                core::slice::from_raw_parts(payload_ptr as *const u8, payload_len as usize)
            };
            core::str::from_utf8(bytes).unwrap_or("").to_string()
        } else {
            alloc::format!("wasmcm_host_call returned tag {tag}")
        };
        // LIFO free the scratch we own. `args_ptr` points into the
        // heap Vec `args_frame` — dropped on scope exit, not popped.
        unsafe { dispatch_free(err_slot, 16) };
        unsafe { dispatch_free(out_len_slot, 4) };
        unsafe { dispatch_free(out_ptr_slot, 4) };
        return Err(host_error(&msg));
    }
    let result_ptr = unsafe { core::ptr::read_unaligned(out_ptr_slot.cast::<u32>()) };
    let result_len = unsafe { core::ptr::read_unaligned(out_len_slot.cast::<u32>()) };
    let results: alloc::vec::Vec<ComponentValue> = if result_len == 0 || result_ptr == 0 {
        alloc::vec::Vec::new()
    } else {
        // SAFETY: host wrote a valid frame at this range (contract).
        let bytes = unsafe {
            core::slice::from_raw_parts(result_ptr as *const u8, result_len as usize)
        };
        match codec::decode_frame(bytes) {
            Ok(v) => v,
            Err(e) => {
                // LIFO free the scratch we own, then also the
                // host-side buffer (contract: caller frees).
                // `args_ptr` = heap Vec — dropped on scope exit.
                unsafe { dispatch_free(err_slot, 16) };
                unsafe { dispatch_free(out_len_slot, 4) };
                unsafe { dispatch_free(out_ptr_slot, 4) };
                unsafe { dispatch_free(result_ptr as *mut u8, result_len as usize) };
                return Err(host_error(&alloc::format!(
                    "wasmcm_host_call result frame decode failed: {e:?}"
                )));
            }
        }
    };
    // Free the host-supplied results buffer, then the local scratch.
    if result_ptr != 0 && result_len != 0 {
        unsafe { dispatch_free(result_ptr as *mut u8, result_len as usize) };
    }
    unsafe { dispatch_free(err_slot, 16) };
    unsafe { dispatch_free(out_len_slot, 4) };
    unsafe { dispatch_free(out_ptr_slot, 4) };
    // `args_ptr` points into the heap Vec (Wall 22 zero-copy) — the
    // Vec drops on scope exit; no paired `dispatch_free`.
    unsafe {
        crate::diag::record(
            crate::diag::op::HOST_CALLBACK_EXIT,
            u64::from(provider_handle),
            results.len() as u64,
        );
    }
    Ok(results)
}

/// Wrap a host-callback error into a
/// [`RuntimeError::Engine`] carrying the caller's message under the
/// closest matching engine-error arm. `wasmcm_host_api::Error::Io` is
/// used because a host callback failure is neither a canonical-ABI
/// nor a component-model shape error — it is a genuinely external
/// I/O-style failure from the runtime's perspective.
fn host_error(msg: &str) -> RuntimeError {
    RuntimeError::Engine(wasmcm_host_api::Error::Io(msg.into()))
}

/// One decoded row of the `wasmcm_instantiate_with_imports_v2` frame.
struct ImportRow<'a> {
    name: &'a str,
    provider_handle: u32,
}

// -----------------------------------------------------------------------------
// Wall 8: host-func synthesis dispatch.
//
// The mirror side of `HostEngineWasm::create_host_func`: whenever the
// host invokes a synthesised func handle it minted for us, it comes
// back through this export. The export decodes the value-frame args,
// looks up the closure the guest stashed under `callback_id` in the
// [`host_func_registry`] singleton, runs it, and encodes the results
// back into a fresh dispatch-scratch frame the host reads + frees.
//
// Wire encoding of the value frame matches the one `host_call` uses:
// `u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count`. Same
// per-value 24-byte stride the runtime already speaks in both
// directions, so a host adapter that already implements `host_call`
// can share its codec verbatim.
// -----------------------------------------------------------------------------

/// Dispatch a host-invoked call for a `create_host_func`-synthesised
/// handle. Called by the host adapter's synthetic-func trampoline when
/// the guest-side runtime hands the resulting handle to another
/// instantiation as an `ExternBinding::CoreFunc` import.
///
/// # Safety
///
/// `args_frame_ptr` must reference a valid guest-memory value-frame
/// buffer of `args_frame_len` bytes. `out_result_ptr_slot` and
/// `out_result_len_slot` must each reference a writable `u32` (4-byte
/// aligned). `out_err_ptr` must reference a writable 16-byte err slot
/// (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_dispatch_host_func(
    callback_id: u64,
    args_frame_ptr: u32,
    args_frame_len: u32,
    out_result_ptr_slot: u32,
    out_result_len_slot: u32,
    out_err_ptr: u32,
) -> u32 {
    // SAFETY: single-threaded registry lookup; the clone releases the
    // borrow before we invoke the callback.
    let Some(cb) = (unsafe { host_func_registry::get(callback_id) }) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "wasmcm_dispatch_host_func: unknown callback id",
            0,
        );
        // SAFETY: caller warrants writable 4-byte regions.
        unsafe {
            core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
            core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
        }
        return 0;
    };
    let args = match decode_value_frame(args_frame_ptr, args_frame_len) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            unsafe {
                core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
                core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
            }
            return 0;
        }
    };
    let results = match (cb)(&args) {
        Ok(r) => r,
        Err(err) => {
            let (tag, msg, sub) = err_of_engine(&err);
            write_err(out_err_ptr, tag, &msg, sub);
            unsafe {
                core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
                core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
            }
            return 0;
        }
    };
    if results.is_empty() {
        unsafe {
            core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
            core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
        }
        return 0;
    }
    // Encode the result frame into fresh dispatch scratch. Host reads,
    // then frees via `wasmcm_free(ptr, len)`.
    let frame_len = 4 + 24 * results.len();
    // SAFETY: dispatch scratch; host frees.
    let frame_ptr = unsafe { dispatch_alloc(frame_len, 8) };
    if frame_ptr.is_null() {
        write_err(
            out_err_ptr,
            h::HOST_ERR_IO,
            "dispatch scratch exhausted encoding host-func result frame",
            0,
        );
        unsafe {
            core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, 0);
            core::ptr::write_unaligned(out_result_len_slot as *mut u32, 0);
        }
        return 0;
    }
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        core::ptr::write_unaligned(frame_ptr.cast::<u32>(), results.len() as u32);
    }
    for (i, v) in results.iter().enumerate() {
        let (tag, lo, hi) = encode_wasmcm_value(*v);
        let entry = unsafe { frame_ptr.add(4 + i * 24) };
        unsafe {
            core::ptr::write_unaligned(entry.cast::<u32>(), tag);
            core::ptr::write_unaligned(entry.add(4).cast::<u32>(), 0);
            core::ptr::write_unaligned(entry.add(8).cast::<u64>(), lo);
            core::ptr::write_unaligned(entry.add(16).cast::<u64>(), hi);
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        core::ptr::write_unaligned(out_result_ptr_slot as *mut u32, frame_ptr as u32);
        core::ptr::write_unaligned(out_result_len_slot as *mut u32, frame_len as u32);
    }
    0
}

/// Decode a value-frame buffer produced by the host (or written by
/// [`crate::host_engine::HostEngineWasm::call`]) into a
/// [`wasmcm_host_api::Value`] list. Same 24-byte stride layout as the
/// call/host_call frames.
fn decode_value_frame(
    ptr: u32,
    len: u32,
) -> Result<Vec<wasmcm_host_api::Value>, &'static str> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len < 4 {
        return Err("value frame too short for count header");
    }
    // SAFETY: caller warrants the range.
    let base = ptr as *const u8;
    let count = unsafe { core::ptr::read_unaligned(base.cast::<u32>()) };
    let expected = 4u32.checked_add(count.checked_mul(24).ok_or("value frame overflow")?)
        .ok_or("value frame overflow")?;
    if len < expected {
        return Err("value frame shorter than declared count implies");
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let entry = unsafe { base.add(4 + i as usize * 24) };
        let tag = unsafe { core::ptr::read_unaligned(entry.cast::<u32>()) };
        let lo = unsafe { core::ptr::read_unaligned(entry.add(8).cast::<u64>()) };
        let hi = unsafe { core::ptr::read_unaligned(entry.add(16).cast::<u64>()) };
        out.push(decode_wasmcm_value(tag, lo, hi).ok_or("unknown value tag")?);
    }
    Ok(out)
}

/// Serialise a [`wasmcm_host_api::Value`] into the `(tag, lo, hi)`
/// triple used by the value-frame wire encoding.
fn encode_wasmcm_value(v: wasmcm_host_api::Value) -> (u32, u64, u64) {
    match v {
        wasmcm_host_api::Value::I32(x) => (h::HOST_VT_I32, u64::from(x as u32), 0),
        wasmcm_host_api::Value::I64(x) => (h::HOST_VT_I64, x as u64, 0),
        wasmcm_host_api::Value::F32(x) => (h::HOST_VT_F32, u64::from(x.to_bits()), 0),
        wasmcm_host_api::Value::F64(x) => (h::HOST_VT_F64, x.to_bits(), 0),
        wasmcm_host_api::Value::V128(x) => (h::HOST_VT_V128, x as u64, (x >> 64) as u64),
        wasmcm_host_api::Value::FuncRef(Some(fh)) => (h::HOST_VT_FUNCREF, fh.to_raw(), 0),
        wasmcm_host_api::Value::FuncRef(None) => (h::HOST_VT_FUNCREF, 0, 0),
        wasmcm_host_api::Value::ExternRef(Some(id)) => (h::HOST_VT_EXTERNREF, id, 0),
        wasmcm_host_api::Value::ExternRef(None) => (h::HOST_VT_EXTERNREF, 0, 0),
    }
}

fn decode_wasmcm_value(tag: u32, lo: u64, hi: u64) -> Option<wasmcm_host_api::Value> {
    Some(match tag {
        h::HOST_VT_I32 => wasmcm_host_api::Value::I32(lo as u32 as i32),
        h::HOST_VT_I64 => wasmcm_host_api::Value::I64(lo as i64),
        h::HOST_VT_F32 => wasmcm_host_api::Value::F32(f32::from_bits(lo as u32)),
        h::HOST_VT_F64 => wasmcm_host_api::Value::F64(f64::from_bits(lo)),
        h::HOST_VT_V128 => wasmcm_host_api::Value::V128((u128::from(hi) << 64) | u128::from(lo)),
        h::HOST_VT_FUNCREF => {
            if lo == 0 {
                wasmcm_host_api::Value::FuncRef(None)
            } else {
                wasmcm_host_api::Value::FuncRef(Some(wasmcm_host_api::FuncHandle::from_raw(lo)))
            }
        }
        h::HOST_VT_EXTERNREF => {
            if lo == 0 {
                wasmcm_host_api::Value::ExternRef(None)
            } else {
                wasmcm_host_api::Value::ExternRef(Some(lo))
            }
        }
        _ => return None,
    })
}

/// Map a [`wasmcm_host_api::Error`] onto the `(tag, msg, trap_subtag)`
/// triple [`write_err`] wants. Mirrors the `err_of_runtime` helper
/// used elsewhere in this module but for a bare engine error rather
/// than a [`RuntimeError`].
fn err_of_engine(e: &wasmcm_host_api::Error) -> (u32, String, u32) {
    match e {
        wasmcm_host_api::Error::Malformed(s) => (h::HOST_ERR_MALFORMED, s.clone(), 0),
        wasmcm_host_api::Error::Invalid(s) => (h::HOST_ERR_INVALID, s.clone(), 0),
        wasmcm_host_api::Error::Unlinkable(s) => (h::HOST_ERR_UNLINKABLE, s.clone(), 0),
        wasmcm_host_api::Error::Uninstantiable(s) => (h::HOST_ERR_UNINSTANTIABLE, s.clone(), 0),
        wasmcm_host_api::Error::Compile(s) => (h::HOST_ERR_COMPILE, s.clone(), 0),
        wasmcm_host_api::Error::Trap(code) => {
            let (sub, msg) = match code {
                wasmcm_host_api::TrapCode::Unreachable => {
                    (h::HOST_TRAP_UNREACHABLE, String::new())
                }
                wasmcm_host_api::TrapCode::MemoryOutOfBounds => {
                    (h::HOST_TRAP_MEMORY_OUT_OF_BOUNDS, String::new())
                }
                wasmcm_host_api::TrapCode::TableOutOfBounds => {
                    (h::HOST_TRAP_TABLE_OUT_OF_BOUNDS, String::new())
                }
                wasmcm_host_api::TrapCode::IndirectCallTypeMismatch => {
                    (h::HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH, String::new())
                }
                wasmcm_host_api::TrapCode::IntegerDivideByZero => {
                    (h::HOST_TRAP_INTEGER_DIVIDE_BY_ZERO, String::new())
                }
                wasmcm_host_api::TrapCode::IntegerOverflow => {
                    (h::HOST_TRAP_INTEGER_OVERFLOW, String::new())
                }
                wasmcm_host_api::TrapCode::InvalidConversionToInteger => {
                    (h::HOST_TRAP_INVALID_CONVERSION_TO_INTEGER, String::new())
                }
                wasmcm_host_api::TrapCode::NullReference => {
                    (h::HOST_TRAP_NULL_REFERENCE, String::new())
                }
                wasmcm_host_api::TrapCode::CastFailure => {
                    (h::HOST_TRAP_CAST_FAILURE, String::new())
                }
                wasmcm_host_api::TrapCode::StackOverflow => {
                    (h::HOST_TRAP_STACK_OVERFLOW, String::new())
                }
                wasmcm_host_api::TrapCode::Interrupted => {
                    (h::HOST_TRAP_INTERRUPTED, String::new())
                }
                wasmcm_host_api::TrapCode::Other(s) => (h::HOST_TRAP_OTHER, s.clone()),
            };
            (h::HOST_ERR_TRAP, msg, sub)
        }
        wasmcm_host_api::Error::UnsupportedFeature(s) => {
            (h::HOST_ERR_UNSUPPORTED, s.clone(), 0)
        }
        wasmcm_host_api::Error::InvalidHandle => {
            (h::HOST_ERR_INVALID_HANDLE, String::new(), 0)
        }
        wasmcm_host_api::Error::Io(s) => (h::HOST_ERR_IO, s.clone(), 0),
    }
}

fn decode_imports_frame(ptr: u32, len: u32) -> Result<Vec<ImportRow<'static>>, &'static str> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len < 4 {
        return Err("imports frame too short for count header");
    }
    // SAFETY: caller warrants the buffer range.
    let count = unsafe { core::ptr::read_unaligned(ptr as *const u32) };
    // Each row is (u32 name_ptr, u32 name_len, u32 provider_handle) = 12 bytes.
    const ROW_LEN: u32 = 12;
    let expected = 4u32.checked_add(count.checked_mul(ROW_LEN).ok_or("row count overflow")?)
        .ok_or("frame length overflow")?;
    if len < expected {
        return Err("imports frame shorter than declared count implies");
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        // SAFETY: bounds-checked via `expected` above.
        let row_ptr = unsafe { (ptr as *const u8).add(4 + (i * ROW_LEN) as usize) };
        let name_ptr = unsafe { core::ptr::read_unaligned(row_ptr.cast::<u32>()) };
        let name_len = unsafe { core::ptr::read_unaligned(row_ptr.add(4).cast::<u32>()) };
        let provider_handle = unsafe { core::ptr::read_unaligned(row_ptr.add(8).cast::<u32>()) };
        // SAFETY: name buffer inside guest memory per caller contract.
        let name_bytes = unsafe {
            core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize)
        };
        let name = core::str::from_utf8(name_bytes)
            .map_err(|_| "imports frame name is not valid utf-8")?;
        // Extend the borrow to `'static` — the imports table only
        // lives on the guest stack for this call; we never store the
        // borrow past `wasmcm_instantiate_with_imports_v2`'s return.
        // SAFETY: caller guarantees the name buffer outlives the call.
        let name: &'static str = unsafe { core::mem::transmute::<&str, &'static str>(name) };
        out.push(ImportRow { name, provider_handle });
    }
    Ok(out)
}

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
    let out = unsafe {
        core::slice::from_raw_parts_mut(out_ptr as *mut u8, out_len as usize)
    };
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
        let Some(inst) = state.instance_mut(crate::runtime_state::InstanceHandleGuest(
            instance_handle,
        )) else {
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
            let msg = alloc::format!(
                "wasmcm_set_imported_resource_drop_observer: {e}"
            );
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{decode_wasmcm_value, encode_wasmcm_value};
    use wasmcm_host_api::Value;

    /// Every `Value` arm the `wasmcm_dispatch_host_func` result frame
    /// carries must round-trip through the (tag, lo, hi) triple layout
    /// the wire uses.
    #[test]
    fn wasmcm_value_frame_roundtrip() {
        for v in [
            Value::I32(-1),
            Value::I32(0),
            Value::I32(i32::MAX),
            Value::I64(i64::MIN),
            Value::I64(0),
            Value::F32(f32::from_bits(0x7fc0_0000)),
            Value::F64(f64::from_bits(0x7ff0_0000_0000_0000)),
            Value::V128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210_u128),
            Value::FuncRef(None),
            Value::ExternRef(Some(0x1234_5678_9abc_def0_u64)),
        ] {
            let (tag, lo, hi) = encode_wasmcm_value(v);
            let back = decode_wasmcm_value(tag, lo, hi).expect("decode round-trip");
            assert_eq!(back, v, "value {v:?} did not round-trip");
        }
    }
}
