//! C ABI exports — facade module.
//!
//! These are the functions the host loader looks up by name. Every
//! `wasmcm_*` symbol here is stable across the ABI version encoded by
//! [`crate::runtime_state::ABI_VERSION`].
//!
//! This module keeps the version / graceful-teardown /
//! dispatcher-frame-v1 / diagnostic-ring cores that stand alone. The
//! larger extern families live in sibling modules:
//!
//! * [`entry_points`] — v1 + v2 parse / instantiate / call / grants /
//!   trap-recovery
//! * [`sandwich`] — Wall 1 host-provider registration +
//!   instantiate-with-imports + the shared host-callback dispatch
//!   trampoline
//! * [`host_func_dispatch`] — Wall 8 host-func synthesis dispatch +
//!   value-frame codec
//! * [`introspection`] — export-name / -count probes + the WIT
//!   introspect / verify-world methods
//! * [`observability`] — trace ring + stream + drop-observer + R3-Lower
//!   A/B knob externs

#![allow(clippy::cast_possible_truncation)]

use crate::allocator::{
    dispatch_alloc, dispatch_free, scratch_enter_call, scratch_exit_call, scratch_get_active,
    scratch_set_active,
};
use crate::dispatch;
use crate::host_func_registry;
use crate::runtime_state::{try_shutdown_state, ABI_VERSION};

mod entry_points;
mod host_func_dispatch;
mod introspection;
mod observability;
mod sandwich;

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

/// Wall 28b (per-fiber heap-backed scratch): allocate a fresh heap-backed
/// scratch region for the calling fiber and make it active. Returns the
/// region handle (always ≥ 1). Paired with [`wasmcm_scratch_exit_call`]
/// on the fiber's return path.
///
/// `capacity_hint` is a size hint the region can pre-reserve to reduce
/// grow-and-copy cost; pass 0 to start empty and grow on demand.
///
/// See `wasmcm-runtime-guest-loader.mjs`'s entry-point wrappers for the
/// paired JS-side call; every JSPI-aware entry-point wrapper (callExport,
/// dispatchHostCallback, etc.) captures a fresh region here so
/// concurrent JSPI fibers each hold their own arena.
///
/// # Safety
///
/// Mutates the module-local region table. Single-threaded wasm.
#[no_mangle]
pub extern "C" fn wasmcm_scratch_enter_call(capacity_hint: u32) -> u32 {
    let _ = capacity_hint; // reserved for a future pre-reserve optimisation
                           // SAFETY: single-threaded wasm; leaf mutation.
    let h = unsafe { scratch_enter_call() };
    unsafe {
        crate::diag::record(crate::diag::op::SCRATCH_ENTER, u64::from(h), 0);
    }
    h
}

/// Wall 28b: release a per-fiber scratch region previously returned by
/// [`wasmcm_scratch_enter_call`]. If the region still holds live bytes
/// (typically a return-frame pointer the host will read + free), the
/// region is marked retired; its backing memory persists until the
/// host's paired `wasmcm_free` for that pointer, at which point the
/// slot is dropped. Otherwise the region is freed immediately.
///
/// # Safety
///
/// Mutates the module-local region table. Single-threaded wasm.
#[no_mangle]
pub extern "C" fn wasmcm_scratch_exit_call(handle: u32) {
    // SAFETY: single-threaded wasm; leaf mutation.
    unsafe {
        crate::diag::record(crate::diag::op::SCRATCH_EXIT, u64::from(handle), 0);
        scratch_exit_call(handle);
    }
}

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
    // Wall 28f: enabling diag also arms the panic hook so any Rust
    // panic that lands between now and a `wasmcm_reset_after_trap`
    // records its message + file:line for JS to read via
    // `wasmcm_diag_last_panic_message`. Cheap and idempotent.
    crate::install_panic_hook();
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

/// Wall 28f: copy the last panic message the crate's panic hook
/// captured into a caller-supplied buffer. Returns bytes written.
/// Zero when no panic has fired since boot.
///
/// # Safety
///
/// `out_ptr` must reference a writable region of at least `out_cap`
/// bytes. Single-threaded wasm.
#[no_mangle]
pub extern "C" fn wasmcm_diag_last_panic_message(out_ptr: u32, out_cap: u32) -> u32 {
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        crate::diag::dump_panic_message(out_ptr as *mut u8, out_cap as usize) as u32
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
