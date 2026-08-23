//! Wall 1 (full-sandwich): host-provider registration + instantiate-with-imports.
//!
//! Together these carve out the ABI shape a host uses to say "please
//! satisfy the component's `wasip2:host/primitives@0.1.0` import from
//! the callback table I registered earlier". The Java side of the
//! sandwich calls `wasmcm_register_host_provider` once at setup to
//! stash an interface's name + slot count, then passes the resulting
//! opaque handle back through `wasmcm_instantiate_with_imports_v2`'s
//! imports frame.
//!
//! The frame layout matches the disabled sandwich test's Javadoc:
//! `[u32 count]{u32 name_ptr, u32 name_len, u32 provider_handle}*` —
//! name pointers reference guest memory the host copied strings into
//! via `wasmcm_alloc` + `host_memory_write`.
//!
//! At this milestone the guest only records the intent — Wall 2 (in
//! `wasmcm-runtime`) is what teaches the runtime to actually route a
//! canon-lower against such an import back through a host callback.
//! Until Wall 2 lands, a non-empty imports frame naming a component
//! whose imports the runtime cannot satisfy locally surfaces as
//! [`RuntimeError::UnsatisfiedImport`] with the specific import name —
//! no fake success.

#![allow(
    clippy::cast_ptr_alignment,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::match_same_arms,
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

use crate::allocator::{dispatch_alloc, dispatch_free};
use crate::codec;
use crate::host_imports as h;
use crate::runtime_state::{
    with_state, HostProviderEntry, HostProviderHandle,
};

use super::entry_points::{err_of_runtime, write_err};
use super::host_func_dispatch::err_of_engine;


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
pub(super) fn host_callback_dispatch(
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
pub(super) struct ImportRow<'a> {
    pub(super) name: &'a str,
    pub(super) provider_handle: u32,
}

pub(super) fn decode_imports_frame(
    ptr: u32,
    len: u32,
) -> Result<Vec<ImportRow<'static>>, &'static str> {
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
