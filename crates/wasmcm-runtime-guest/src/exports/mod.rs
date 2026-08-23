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

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_runtime::RuntimeError;

use crate::allocator::{
    dispatch_alloc, dispatch_free, scratch_get_active,
    scratch_set_active,
};
use crate::codec;
use crate::dispatch;
use crate::host_func_registry;
use crate::host_imports as h;
use crate::runtime_state::{
    try_shutdown_state, with_state, ABI_VERSION,
};

mod entry_points;
mod sandwich;

// Bridge shared helpers for remaining unextracted sections. When the
// remaining Wall-8/introspection/observability slabs come out, these
// re-uses shrink to only what each sibling needs and this list is
// pruned to zero.
use entry_points::write_err;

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
