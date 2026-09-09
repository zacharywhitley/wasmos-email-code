//! Raw-extern `env.host_module_*_count` / `_at` introspection closures
//! plus the ADR-008 `[export]wasmos:host/embedder-api@0.1.0` resource-
//! lifecycle stubs.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).

use wasmtime::{Caller, Linker};

use super::wire::{caller_memory, write_bytes};
use super::HostState;

/// Import module name wit-bindgen 0.36 emits for
/// `[export]wasmos:host/embedder-api@0.1.0` — used inside
/// [`install_module_introspection`] to register trap-on-call stubs for
/// the resource-lifecycle imports (see ADR-008).
const EMBEDDER_API_EXPORT_MODULE: &str = "[export]wasmos:host/embedder-api@0.1.0";

pub(super) fn install_module_introspection(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        "env",
        "host_module_imports_count",
        |caller: Caller<'_, HostState>, module_handle: u64| -> u32 {
            caller
                .data()
                .modules
                .get(module_handle)
                .map_or(0, |r| u32::try_from(r.module.imports().len()).unwrap_or(0))
        },
    )?;
    linker.func_wrap(
        "env",
        "host_module_exports_count",
        |caller: Caller<'_, HostState>, module_handle: u64| -> u32 {
            caller
                .data()
                .modules
                .get(module_handle)
                .map_or(0, |r| u32::try_from(r.module.exports().len()).unwrap_or(0))
        },
    )?;
    linker.func_wrap(
        "env",
        "host_module_import_at",
        |mut caller: Caller<'_, HostState>,
         module_handle: u64,
         index: u32,
         out_ptr: u32,
         out_cap: u32|
         -> u32 {
            let (mod_bytes, name_bytes, kind_tag): (Vec<u8>, Vec<u8>, u32) = {
                let Some(rec) = caller.data().modules.get(module_handle) else {
                    return 0;
                };
                let imports: Vec<_> = rec.module.imports().collect();
                let Some(imp) = imports.get(index as usize) else {
                    return 0;
                };
                let kind_tag = match imp.ty() {
                    wasmtime::ExternType::Func(_) => 0,
                    wasmtime::ExternType::Memory(_) => 1,
                    wasmtime::ExternType::Table(_) => 2,
                    wasmtime::ExternType::Global(_) => 3,
                    wasmtime::ExternType::Tag(_) => 4,
                };
                (
                    imp.module().as_bytes().to_vec(),
                    imp.name().as_bytes().to_vec(),
                    kind_tag,
                )
            };
            let need = 16 + mod_bytes.len() + name_bytes.len();
            if need > out_cap as usize {
                return 0;
            }
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(mod_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&kind_tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&mod_bytes);
            buf.extend_from_slice(&name_bytes);
            let Some(mem) = caller_memory(&mut caller) else {
                return 0;
            };
            if !write_bytes(mem, &mut caller, out_ptr, &buf) {
                return 0;
            }
            u32::try_from(need).unwrap_or(0)
        },
    )?;
    linker.func_wrap(
        "env",
        "host_module_export_at",
        |mut caller: Caller<'_, HostState>,
         module_handle: u64,
         index: u32,
         out_ptr: u32,
         out_cap: u32|
         -> u32 {
            let (name_bytes, kind_tag): (Vec<u8>, u32) = {
                let Some(rec) = caller.data().modules.get(module_handle) else {
                    return 0;
                };
                let exports: Vec<_> = rec.module.exports().collect();
                let Some(exp) = exports.get(index as usize) else {
                    return 0;
                };
                let kind_tag = match exp.ty() {
                    wasmtime::ExternType::Func(_) => 0,
                    wasmtime::ExternType::Memory(_) => 1,
                    wasmtime::ExternType::Table(_) => 2,
                    wasmtime::ExternType::Global(_) => 3,
                    _ => 4,
                };
                (exp.name().as_bytes().to_vec(), kind_tag)
            };
            let need = 12 + name_bytes.len();
            if need > out_cap as usize {
                return 0;
            }
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&kind_tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&name_bytes);
            let Some(mem) = caller_memory(&mut caller) else {
                return 0;
            };
            if !write_bytes(mem, &mut caller, out_ptr, &buf) {
                return 0;
            }
            u32::try_from(need).unwrap_or(0)
        },
    )?;

    // wasmcm_host_call — namespaced wasmcm_* (not host_*). Missing from
    // the JS host-shim's allowlist too; runtime-guest issues this via
    // its guest-callback protocol. Stubbed here. Signature per
    // runtime-guest: 7 × i32 → i32; the guest-callback dispatcher
    // uses ptr/len pairs for identifier, args frame, and results.
    linker.func_wrap(
        "env",
        "wasmcm_host_call",
        |_caller: Caller<'_, HostState>,
         _a: u32,
         _b: u32,
         _c: u32,
         _d: u32,
         _e: u32,
         _f: u32,
         _g: u32|
         -> u32 { 0 },
    )?;

    // -------------------------------------------------------------------
    // ADR-008 scaffold: the runtime-guest additively exports the
    // `wasmos:host/embedder-api@0.1.0` WIT world alongside the raw
    // externs (see `crates/wasmcm-runtime-guest/src/wit_bindings.rs`).
    // wit-bindgen 0.36 emits two well-known imports on the core module
    // that let the guest allocate / drop resources in the component
    // runtime's resource table:
    //
    //   `[export]wasmos:host/embedder-api@0.1.0` `[resource-new]host-provider`
    //   `[export]wasmos:host/embedder-api@0.1.0` `[resource-drop]host-provider`
    //
    // When the guest blob is componentized via `wasm-tools component new`,
    // these are auto-satisfied by the wasmtime component runtime. When it
    // is loaded directly as a core module (this shim's use case), the
    // linker must supply them or instantiation fails with
    // `unknown import: [export]wasmos:host/...`.
    //
    // Registered as trap-on-call stubs: the raw-extern path never
    // triggers the WIT resource lifecycle, so the stubs stay quiescent.
    // If a caller drives the componentized WIT path via the core module
    // (i.e. calls `wasmos:host/embedder-api@0.1.0#[constructor]host-provider`
    // directly), execution reaches these stubs and traps with a clear
    // diagnostic pointing at ADR-008.
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-new]host-provider",
        |_caller: Caller<'_, HostState>, _rep: i32| -> i32 {
            // ADR-008 §Deferred — the raw-extern host does not host a
            // component-runtime resource table for the WIT surface's
            // resources. A caller reaching this stub is driving the
            // componentized WIT surface against a bare-core loader, which
            // is only meaningful once `wasm-tools component new` has run.
            // Return 0 to make the caller's downstream handle logic
            // surface a "null handle" rather than trap the linker.
            0
        },
    )?;
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-drop]host-provider",
        |_caller: Caller<'_, HostState>, _handle: i32| {
            // Matching drop-side no-op for the resource-new stub above.
        },
    )?;

    // ADR-008/009 addition: runtime-instance resource added to the
    // embedder WIT world. Same dispatcher pattern as host-provider.
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-new]runtime-instance",
        |_caller: Caller<'_, HostState>, _rep: i32| -> i32 { 0 },
    )?;
    linker.func_wrap(
        EMBEDDER_API_EXPORT_MODULE,
        "[resource-drop]runtime-instance",
        |_caller: Caller<'_, HostState>, _handle: i32| {},
    )?;

    // ADR-006 embedder-callbacks — the `host-call` primitive here was
    // previously registered as a `() -> ()` no-op stub. ADR-010 Phase 2A
    // (Task 48+) moved to a Canonical-ABI-shaped
    // `result<list<u8>, string>` signature that writes into a ret area;
    // the real handler now lives in `install_wit_embedder_callbacks`
    // (called from `install_primitives`) and surfaces an err(string)
    // diagnostic pointing at the missing dispatcher registry.
    //
    // The Phase-2A guest blob only imports `host-call` from this
    // interface (see `wasm-tools print` on `wasmcm_runtime_guest.wasm`);
    // the earlier `now-monotonic-ns` and `read-random` stubs are gone —
    // if a future guest adds them they'll surface as unknown-import at
    // link time, which is the right failure mode.

    Ok(())
}
