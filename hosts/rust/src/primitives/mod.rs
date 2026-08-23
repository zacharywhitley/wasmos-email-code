//! The 47 `host_*` primitives satisfying `env.host_*` imports of
//! `wasmcm_runtime_guest.wasm`. Installed onto a
//! `wasmtime::Linker<HostState>` by [`install_primitives`].
//!
//! # Navigation — parallel wires (raw-extern + WIT-wire)
//!
//! Many host primitives exist as TWO bindings on the linker: a raw-
//! extern `env.<name>` variant AND a WIT-wire dual under
//! `wasmos:host/transport@0.1.0::<name-with-dashes>` or
//! `wasmos:host/embedder-callbacks@0.1.0::<name>`. The two paths were
//! introduced in parallel during the ADR-008 raw-C-ABI + WIT-canonical
//! split; the runtime-guest picks which to call based on generated
//! wit-bindings vs `--features trampoline-inline`.
//!
//! **This file holds only the functional wire.** All raw-extern
//! stubs + the always-error WIT-wire `host-call` handler moved to
//! [`crate::stubs`] on 2026-08-15 per rec #6 of the structural
//! review — see that module's docstring for the split rationale.
//! If you're diagnosing a callback that trips `HOST_ERR_UNSUPPORTED`
//! or "no HostCallbackDispatcher registered", check
//! `crate::stubs` for the trap-shaped shim and shadow it with
//! `hosts/rust-cm::install_host_provider_dispatcher` for the real
//! body.
//!
//! | Primitive | raw-extern (env.*) — see [`crate::stubs`] | WIT-wire dual (this file) |
//! |---|---|---|
//! | Callback mint (sync) | `host_create_host_func` STUB | `WIT_TRANSPORT_MODULE::host-create-host-func` **functional** |
//! | Callback mint (suspending) | `host_create_host_func_suspending` STUB | `WIT_TRANSPORT_MODULE::host-create-host-func-suspending` **functional** |
//! | Instantiate w/ imports | `host_instantiate_with_imports` STUB for non-empty | `WIT_TRANSPORT_MODULE::host-instantiate-with-imports` **functional** (`dispatch_m12c_callback` body) |
//! | Host-provider callback dispatch | `env.wasmcm_host_call_v2` — bound elsewhere (`hosts/rust-cm::CmHostedLinker`); this crate does NOT provide it | `WIT_EMBEDDER_CALLBACKS_MODULE::host-call` — always-error stub in [`crate::stubs`]; CmHostedLinker shadows both |
//!
//! See ADR-017 (`docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`)
//! for the raw-extern-vs-WIT-wire rationale and the
//! `trampoline-inline` feature. See
//! `docs/reviews/2026-08-15-structural-review.md` §1-2 for the
//! motivation behind this NAV block and rec #6 for the stubs
//! extraction.
//!
//! # Pattern
//!
//! Each closure receives `Caller<'_, HostState>`. We reach the caller's
//! linear memory via `caller.get_export("memory")` and the shared host
//! state via `caller.data_mut()`. Memory bytes and the store data are
//! split via `Memory::data_and_store_mut` so both can be mutably
//! borrowed at once — the wasmtime-safe alternative to holding two
//! `&mut store` borrows.
//!
//! Wire layouts (error slot, args/results frames, module import
//! layout) are load-bearing: rename or shape drift breaks the guest.

use wasmtime::{AsContextMut, Caller, Instance, Linker, Module, Val};

use crate::errors::{
    HOST_ERR_COMPILE, HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_IO, HOST_ERR_TRAP,
    HOST_ERR_UNLINKABLE, HOST_ERR_UNSUPPORTED, HOST_TRAP_OTHER,
    HOST_VT_F32, HOST_VT_F64, HOST_VT_I32, HOST_VT_I64,
};

mod callback;
mod canonical;
mod global_ops;
mod memory_ops;
mod module_introspection;
mod release_ops;
mod table_ops;
mod transport;
mod types;
mod wire;

use global_ops::install_global_ops;
use memory_ops::install_memory_ops;
use module_introspection::install_module_introspection;
use release_ops::install_release_ops;
use table_ops::install_table_ops;
use transport::install_wit_transport;

pub use canonical::WIT_EMBEDDER_CALLBACKS_MODULE;
pub use types::{FuncRec, HostState, ModuleRec, ProviderEntry, ProviderMemoryContext, StringEncoding};
pub(crate) use canonical::guest_cabi_realloc;
pub(crate) use wire::{caller_memory, write_err};
use wire::{clear_err, read_bytes, read_string, tag_for_valtype, write_bytes};

/// Install every `env.host_*` closure onto `linker`.
///
/// # Errors
/// Returns any wasmtime linker error (e.g. name collision).
#[allow(clippy::too_many_lines)] // Primitive count is intrinsic — 47 host_* functions.
pub fn install_primitives(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    // --- Engine capabilities ----------------------------------------
    linker.func_wrap("env", "host_engine_capabilities", |_caller: Caller<'_, HostState>| -> u64 {
        // multi-value + reference-types + bulk-memory. Match JS shim.
        0b111
    })?;

    // --- Modules ----------------------------------------------------
    linker.func_wrap(
        "env",
        "host_compile",
        |mut caller: Caller<'_, HostState>, bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(wasm_bytes) = read_bytes(mem, &mut caller, bytes_ptr, bytes_len) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                return 0;
            };
            let engine = caller.data().engine.clone();
            match Module::from_binary(&engine, &wasm_bytes) {
                Ok(module) => caller.data_mut().modules.insert(ModuleRec { module }),
                Err(_) => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_COMPILE, 0);
                    0
                }
            }
        },
    )?;

    // --- Instantiate (empty-imports only for MVP) -------------------
    linker.func_wrap(
        "env",
        "host_instantiate",
        |mut caller: Caller<'_, HostState>,
         module_handle: u64,
         _imports_frame_ptr: u32,
         imports_frame_len: u32,
         out_err_ptr: u32|
         -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(rec) = caller.data().modules.get(module_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            if imports_frame_len != 0 {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, 0);
                return 0;
            }
            match Instance::new(caller.as_context_mut(), &rec.module, &[]) {
                Ok(inst) => caller.data_mut().instances.insert(inst),
                Err(_) => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNLINKABLE, 0);
                    0
                }
            }
        },
    )?;

    // --- Instance export lookups ------------------------------------
    linker.func_wrap(
        "env",
        "host_instance_export_func",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(f) = inst.get_func(caller.as_context_mut(), &name) else { return 0; };
            let ty = f.ty(&caller);
            let param_tags: Vec<u32> = ty.params().map(|p| tag_for_valtype(&p)).collect();
            let result_tags: Vec<u32> = ty.results().map(|r| tag_for_valtype(&r)).collect();
            caller.data_mut().funcs.insert(FuncRec {
                instance_handle: inst_h,
                name,
                param_tags,
                result_tags,
            })
        },
    )?;

    linker.func_wrap(
        "env",
        "host_instance_export_memory",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(m) = inst.get_memory(caller.as_context_mut(), &name) else { return 0; };
            caller.data_mut().memories.insert(m)
        },
    )?;

    linker.func_wrap(
        "env",
        "host_instance_export_table",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(t) = inst.get_table(caller.as_context_mut(), &name) else { return 0; };
            caller.data_mut().tables.insert(t)
        },
    )?;

    linker.func_wrap(
        "env",
        "host_instance_export_global",
        |mut caller: Caller<'_, HostState>, inst_h: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32| -> u64 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(inst) = caller.data().instances.get(inst_h) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr, name_len) else { return 0; };
            let Some(g) = inst.get_global(caller.as_context_mut(), &name) else { return 0; };
            caller.data_mut().globals.insert(g)
        },
    )?;

    // --- Function type reflection ------------------------------------
    linker.func_wrap("env", "host_func_type_size", |caller: Caller<'_, HostState>, func_handle: u64| -> u32 {
        caller
            .data()
            .funcs
            .get(func_handle)
            .map_or(0, |r| 8 + u32::try_from(r.param_tags.len() + r.result_tags.len()).unwrap_or(0))
    })?;

    linker.func_wrap(
        "env",
        "host_func_type_of",
        |mut caller: Caller<'_, HostState>, func_handle: u64, out_ptr: u32, out_cap: u32| -> u32 {
            let Some(rec) = caller.data().funcs.get(func_handle) else { return 0; };
            let need = 8 + rec.param_tags.len() + rec.result_tags.len();
            if need > out_cap as usize {
                return 0;
            }
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(rec.param_tags.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(rec.result_tags.len()).unwrap_or(0).to_le_bytes());
            for t in &rec.param_tags {
                buf.push(u8::try_from(*t).unwrap_or(0));
            }
            for t in &rec.result_tags {
                buf.push(u8::try_from(*t).unwrap_or(0));
            }
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            if !write_bytes(mem, &mut caller, out_ptr, &buf) {
                return 0;
            }
            u32::try_from(need).unwrap_or(0)
        },
    )?;

    // --- Call: args frame → wasmtime::Val → results frame -----------
    linker.func_wrap(
        "env",
        "host_call",
        |mut caller: Caller<'_, HostState>,
         func_handle: u64,
         args_frame_ptr: u32,
         args_frame_len: u32,
         out_result_ptr_ptr: u32,
         out_result_len_ptr: u32,
         out_err_ptr: u32|
         -> u32 {
            let Some(mem) = caller_memory(&mut caller) else { return 0; };
            clear_err(mem, &mut caller, out_err_ptr);
            let Some(rec) = caller.data().funcs.get(func_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let Some(inst) = caller.data().instances.get(rec.instance_handle) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            // Decode args frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count
            let mut args: Vec<Val> = Vec::new();
            if args_frame_len != 0 {
                let Some(bytes) = read_bytes(mem, &mut caller, args_frame_ptr, args_frame_len) else {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                    return 0;
                };
                if bytes.len() < 4 {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                    return 0;
                }
                let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4]));
                for i in 0..count as usize {
                    let base = 4 + i * 24;
                    if base + 24 > bytes.len() {
                        write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID, 0);
                        return 0;
                    }
                    let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap_or([0; 4]));
                    let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap_or([0; 8]));
                    let val = match tag {
                        HOST_VT_I32 => Val::I32(lo as i32),
                        HOST_VT_I64 => Val::I64(lo as i64),
                        HOST_VT_F32 => Val::F32((lo & 0xffff_ffff) as u32),
                        HOST_VT_F64 => Val::F64(lo),
                        _ => {
                            write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
                            return 0;
                        }
                    };
                    args.push(val);
                }
            }
            let Some(func) = inst.get_func(caller.as_context_mut(), &rec.name) else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_INVALID_HANDLE, 0);
                return 0;
            };
            let mut results: Vec<Val> = rec
                .result_tags
                .iter()
                .map(|t| match *t {
                    HOST_VT_I64 => Val::I64(0),
                    HOST_VT_F32 => Val::F32(0),
                    HOST_VT_F64 => Val::F64(0),
                    _ => Val::I32(0),
                })
                .collect();
            if let Err(_e) = func.call(caller.as_context_mut(), &args, &mut results) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_TRAP, HOST_TRAP_OTHER);
                return 0;
            }
            // Write result frame using the runtime-guest's wasmcm_alloc.
            let frame_size = 4 + results.len() * 24;
            let Some(rt_guest) = caller.data().runtime_guest else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                return 0;
            };
            let Ok(alloc_fn) = rt_guest.get_typed_func::<(u32, u32), u32>(caller.as_context_mut(), "wasmcm_alloc") else {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                return 0;
            };
            let alloc_ptr = match alloc_fn.call(caller.as_context_mut(), (u32::try_from(frame_size).unwrap_or(0), 8)) {
                Ok(p) if p > 0 => p,
                _ => {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                    return 0;
                }
            };
            let mut buf = Vec::with_capacity(frame_size);
            buf.extend_from_slice(&u32::try_from(results.len()).unwrap_or(0).to_le_bytes());
            for (i, val) in results.iter().enumerate() {
                let (tag, lo) = match val {
                    Val::I32(v) => (HOST_VT_I32, u64::from(*v as u32)),
                    Val::I64(v) => (HOST_VT_I64, *v as u64),
                    Val::F32(bits) => (HOST_VT_F32, u64::from(*bits)),
                    Val::F64(bits) => (HOST_VT_F64, *bits),
                    _ => (rec.result_tags.get(i).copied().unwrap_or(HOST_VT_I32), 0u64),
                };
                buf.extend_from_slice(&tag.to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes());
                buf.extend_from_slice(&lo.to_le_bytes());
                buf.extend_from_slice(&0u64.to_le_bytes());
            }
            if !write_bytes(mem, &mut caller, alloc_ptr, &buf) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_IO, 0);
                return 0;
            }
            let _ = mem.write(caller.as_context_mut(), out_result_ptr_ptr as usize, &alloc_ptr.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                out_result_len_ptr as usize,
                &u32::try_from(frame_size).unwrap_or(0).to_le_bytes(),
            );
            0
        },
    )?;

    // --- host_create_host_func + host_instantiate_with_imports ------
    // Non-functional raw-extern stubs, extracted to `stubs.rs` per
    // rec #6. See that module's docstring for why they still ship.
    crate::stubs::install_raw_extern_callback_stubs(linker)?;

    // --- Memory ops --------------------------------------------------
    install_memory_ops(linker)?;
    install_table_ops(linker)?;
    install_global_ops(linker)?;
    install_release_ops(linker)?;
    install_module_introspection(linker)?;

    // --- ADR-010 Phase 2A WIT handlers ------------------------------
    //
    // Post-Task-48 the runtime-guest binds the CM-native
    // `wasmos:host/transport@0.1.0` interface (12 primitives) plus
    // `wasmos:host/embedder-callbacks@0.1.0::host-call` at the
    // core-Wasm import boundary via wit-bindgen. Each handler decodes
    // Canonical-ABI-shaped arguments (list<u8> -> (ptr, len); u64
    // handles verbatim) and writes the `result<T, error>` return into
    // the caller-supplied ret area passed as the trailing i32 parameter.
    // See `adapters/endive/src/main/java/…/WasmcmRuntimeGuestLoader.java`
    // (Task 50, commit `b93b7c1`) for the JVM reference implementation.
    install_wit_transport(linker)?;
    crate::stubs::install_wit_embedder_callbacks(linker)?;

    Ok(())
}


/// Set of import names this shim understands. Diagnostic — surfaces
/// early if runtime-guest adds a new `env.host_*` we don't provide.
pub const KNOWN_HOST_IMPORTS: &[&str] = &[
    "host_engine_capabilities",
    "host_compile",
    "host_instantiate",
    "host_instantiate_with_imports",
    "host_create_host_func",
    "host_create_host_func_suspending",
    "host_instance_export_func",
    "host_instance_export_memory",
    "host_instance_export_table",
    "host_instance_export_global",
    "host_func_type_of",
    "host_func_type_size",
    "host_call",
    "host_memory_type_of",
    "host_memory_size_pages",
    "host_memory_grow",
    "host_memory_read",
    "host_memory_write",
    "host_memory_read_u8",
    "host_memory_read_u16",
    "host_memory_read_u32",
    "host_memory_read_u64",
    "host_memory_read_f32",
    "host_memory_read_f64",
    "host_memory_write_u8",
    "host_memory_write_u16",
    "host_memory_write_u32",
    "host_memory_write_u64",
    "host_memory_write_f32",
    "host_memory_write_f64",
    "host_table_type_of",
    "host_table_size",
    "host_table_grow",
    "host_table_get",
    "host_table_set",
    "host_global_type_of",
    "host_global_get",
    "host_global_set",
    "host_release_module",
    "host_release_instance",
    "host_release_func",
    "host_release_memory",
    "host_release_table",
    "host_release_global",
    "host_module_imports_count",
    "host_module_exports_count",
    "host_module_import_at",
    "host_module_export_at",
    "wasmcm_host_call",
];
