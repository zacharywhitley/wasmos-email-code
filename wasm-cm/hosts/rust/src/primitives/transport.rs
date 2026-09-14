//! WIT-native `wasmos:host/transport@0.1.0` handlers (12 primitives
//! actually exercised in-workload today) plus the split-out `host-call`
//! body.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes).

use wasmtime::{AsContextMut, Caller, Instance, Linker, Memory, Module, Val};

use crate::errors::{
    HOST_ERR_COMPILE, HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_IO, HOST_ERR_TRAP,
    HOST_ERR_UNLINKABLE, HOST_ERR_UNSUPPORTED, HOST_TRAP_OTHER, HOST_VT_F32, HOST_VT_F64,
    HOST_VT_I32, HOST_VT_I64,
};

use super::callback::dispatch_m12c_callback;
use super::canonical::{
    guest_cabi_realloc, write_wit_err_result, write_wit_invalid_handle, write_wit_ok_disc,
    WIT_TRANSPORT_MODULE,
};
use super::types::{FuncRec, HostState, ModuleRec, ProviderMemoryContext, StringEncoding};
use super::wire::{caller_memory, read_bytes, read_string, tag_for_valtype};

/// Install the 12 `wasmos:host/transport@0.1.0` handlers actually
/// exercised in-workload today. Any remaining primitives declared on
/// the runtime-guest's import list are wired as trap-on-call stubs by
/// [`crate::HostedLinker::instantiate_runtime_guest`] via
/// `Linker::define_unknown_imports_as_traps` — matching the JVM
/// `trapUnimplementedWit` pattern.
///
/// The `i32`/`i64` closure parameters come from wit-bindgen's Canonical
/// ABI emission (pointer values are non-negative but typed as `i32` at
/// the wasm boundary); the mechanical `as u32`/`as u64`/`as usize` casts
/// on those are load-bearing and safe on wasm32, hence the blanket
/// truncation/sign-loss allow.
#[allow(
    clippy::too_many_lines,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
pub(super) fn install_wit_transport(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    // host-compile: func(bytes: list<u8>) -> result<module-handle, error>
    // wire: (i32 bytes_ptr, i32 bytes_len, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-compile",
        |mut caller: Caller<'_, HostState>, bytes_ptr: i32, bytes_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(bytes) = read_bytes(mem, &mut caller, bytes_ptr as u32, bytes_len as u32)
            else {
                write_wit_err_result(
                    &mut caller,
                    mem,
                    ret_ptr,
                    8,
                    HOST_ERR_INVALID,
                    "host-compile: bytes out of bounds",
                    0,
                );
                return;
            };
            let engine = caller.data().engine.clone();
            match Module::from_binary(&engine, &bytes) {
                Ok(module) => {
                    let handle = caller.data_mut().modules.insert(ModuleRec { module });
                    write_wit_ok_disc(mem, &mut caller, ret_ptr);
                    let _ = mem.write(
                        caller.as_context_mut(),
                        (ret_ptr + 8) as usize,
                        &handle.to_le_bytes(),
                    );
                }
                Err(e) => {
                    let msg = format!("host-compile: {e}");
                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_COMPILE, &msg, 0);
                }
            }
        },
    )?;

    // host-instantiate: func(mh: module-handle) -> result<instance-handle, error>
    // wire: (i64 mh, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instantiate",
        |mut caller: Caller<'_, HostState>, mh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(rec) = caller.data().modules.get(mh) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 8, "host-instantiate");
                return;
            };
            match Instance::new(caller.as_context_mut(), &rec.module, &[]) {
                Ok(inst) => {
                    let handle = caller.data_mut().instances.insert(inst);
                    write_wit_ok_disc(mem, &mut caller, ret_ptr);
                    let _ = mem.write(
                        caller.as_context_mut(),
                        (ret_ptr + 8) as usize,
                        &handle.to_le_bytes(),
                    );
                }
                Err(e) => {
                    let msg = format!("host-instantiate: {e}");
                    write_wit_err_result(
                        &mut caller,
                        mem,
                        ret_ptr,
                        8,
                        HOST_ERR_UNLINKABLE,
                        &msg,
                        0,
                    );
                }
            }
        },
    )?;

    // host-instantiate-with-imports:
    //   func(mh: module-handle, imports-frame: list<u8>)
    //     -> result<instance-handle, error>
    // wire: (i64 mh, i32 frame_ptr, i32 frame_len, i32 ret_ptr); ret area 24B; body@8
    //
    // Non-empty imports frame decoding matches the JVM's
    // `decodeImportsFrame` — a 32-byte-per-row format. Deferred until a
    // real caller drives it on the Rust host lane; empty-frame path
    // delegates to plain `Instance::new`.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instantiate-with-imports",
        |mut caller: Caller<'_, HostState>,
         mh: u64,
         frame_ptr: i32,
         frame_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            // Decode the imports frame per the runtime-guest wire (see
            // wasmcm-runtime-guest::host_engine::HostEngineWasm::instantiate):
            //   4-byte count header
            //   each row is 32 bytes: (mod_ptr, mod_len, name_ptr, name_len,
            //                          kind: EBK_CORE_FUNC/MEMORY/TABLE/GLOBAL,
            //                          pad u32, handle: u64)
            //   tail: UTF-8 module/name strings pointed at by row ptrs
            const ROW_LEN: usize = 32;
            let mut imports: Vec<wasmtime::Extern> = Vec::new();
            // Snapshot the target module's import FuncTypes so callback
            // stubs can mint a Func with the correct signature (kind=1
            // rows with inst_h=0 are m12c-callback stubs).
            let module_import_types: Vec<Option<wasmtime::FuncType>> = {
                let Some(rec) = caller.data().modules.get(mh) else {
                    write_wit_invalid_handle(&mut caller, mem, ret_ptr, 8, "host-instantiate-with-imports");
                    return;
                };
                rec.module
                    .imports()
                    .map(|i| match i.ty() {
                        wasmtime::ExternType::Func(ft) => Some(ft),
                        _ => None,
                    })
                    .collect()
            };
            if frame_len > 0 {
                let mut hdr = [0u8; 4];
                if mem.read(caller.as_context_mut(), frame_ptr as usize, &mut hdr).is_err() {
                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_IO, "host-instantiate-with-imports: header read failed", 0);
                    return;
                }
                let count = u32::from_le_bytes(hdr) as usize;
                for i in 0..count {
                    let row_off = 4 + i * ROW_LEN;
                    let mut row = [0u8; ROW_LEN];
                    if mem.read(caller.as_context_mut(), frame_ptr as usize + row_off, &mut row).is_err() {
                        write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_IO, "host-instantiate-with-imports: row read failed", 0);
                        return;
                    }
                    let _mod_ptr = u32::from_le_bytes(row[0..4].try_into().unwrap());
                    let _mod_len = u32::from_le_bytes(row[4..8].try_into().unwrap());
                    let _name_ptr = u32::from_le_bytes(row[8..12].try_into().unwrap());
                    let _name_len = u32::from_le_bytes(row[12..16].try_into().unwrap());
                    let kind = u32::from_le_bytes(row[16..20].try_into().unwrap());
                    let handle = u64::from_le_bytes(row[24..32].try_into().unwrap());
                    let extern_ = match kind {
                        1 => {
                            let Some(rec) = caller.data().funcs.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown func handle {handle}"), 0);
                                return;
                            };
                            let inst_h = rec.instance_handle;
                            let name = rec.name.clone();
                            if inst_h == 0 {
                                // Callback stub (m12c task #8) — mint a
                                // Func matching the module's declared
                                // import signature so linking succeeds.
                                // Task #10 (this) routes the body through
                                // `dispatch_m12c_callback`, which calls
                                // runtime-guest's exported
                                // `wasmcm_dispatch_host_func(cb_id, ...)`
                                // with a canonical value-frame — same
                                // wire the JS host uses.
                                let Some(Some(ft)) = module_import_types.get(i) else {
                                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID, &format!("host-instantiate-with-imports: callback row {i} lacks a module func-import type"), 0);
                                    return;
                                };
                                let ft = ft.clone();
                                // Extract callback ID from name "m12c-callback:{cb}".
                                let cb_id: u64 = name
                                    .strip_prefix("m12c-callback:")
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or_default();
                                let f = wasmtime::Func::new(&mut caller, ft, move |mut caller, args, results| {
                                    dispatch_m12c_callback(&mut caller, cb_id, args, results)
                                });
                                wasmtime::Extern::Func(f)
                            } else {
                                let Some(inst) = caller.data().instances.get(inst_h) else {
                                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, "host-instantiate-with-imports: func's instance vanished", 0);
                                    return;
                                };
                                let Some(f) = inst.get_func(caller.as_context_mut(), &name) else {
                                    write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: func '{name}' not on instance"), 0);
                                    return;
                                };
                                wasmtime::Extern::Func(f)
                            }
                        }
                        2 => {
                            let Some(m) = caller.data().memories.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown memory handle {handle}"), 0);
                                return;
                            };
                            wasmtime::Extern::Memory(m)
                        }
                        3 => {
                            let Some(t) = caller.data().tables.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown table handle {handle}"), 0);
                                return;
                            };
                            wasmtime::Extern::Table(t)
                        }
                        4 => {
                            let Some(g) = caller.data().globals.get(handle) else {
                                write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID_HANDLE, &format!("host-instantiate-with-imports: unknown global handle {handle}"), 0);
                                return;
                            };
                            wasmtime::Extern::Global(g)
                        }
                        other => {
                            write_wit_err_result(&mut caller, mem, ret_ptr, 8, HOST_ERR_INVALID, &format!("host-instantiate-with-imports: unknown extern kind {other}"), 0);
                            return;
                        }
                    };
                    imports.push(extern_);
                }
            }
            let Some(rec) = caller.data().modules.get(mh) else {
                write_wit_invalid_handle(
                    &mut caller, mem, ret_ptr, 8, "host-instantiate-with-imports",
                );
                return;
            };
            match Instance::new(caller.as_context_mut(), &rec.module, &imports) {
                Ok(inst) => {
                    let handle = caller.data_mut().instances.insert(inst);
                    write_wit_ok_disc(mem, &mut caller, ret_ptr);
                    let _ = mem.write(
                        caller.as_context_mut(),
                        (ret_ptr + 8) as usize,
                        &handle.to_le_bytes(),
                    );
                }
                Err(e) => {
                    let msg = format!("host-instantiate-with-imports: {e}");
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 8, HOST_ERR_UNLINKABLE, &msg, 0,
                    );
                }
            }
        },
    )?;

    // host-instance-export-func: func(ih, name: string) -> result<func-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-func",
        |mut caller: Caller<'_, HostState>, ih: u64, name_ptr: i32, name_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(inst) = caller.data().instances.get(ih) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 8, "host-instance-export-func");
                return;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr as u32, name_len as u32) else {
                write_wit_err_result(
                    &mut caller,
                    mem,
                    ret_ptr,
                    8,
                    HOST_ERR_INVALID,
                    "host-instance-export-func: name out of bounds",
                    0,
                );
                return;
            };
            let handle = if let Some(f) = inst.get_func(caller.as_context_mut(), &name) {
                let ty = f.ty(&caller);
                let param_tags: Vec<u32> = ty.params().map(|p| tag_for_valtype(&p)).collect();
                let result_tags: Vec<u32> = ty.results().map(|r| tag_for_valtype(&r)).collect();
                caller.data_mut().funcs.insert(FuncRec {
                    instance_handle: ih,
                    name,
                    param_tags,
                    result_tags,
                })
            } else {
                // Match raw-extern semantics: missing export -> ok(0);
                // caller checks the handle rather than the discriminant.
                0
            };
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // host-instance-export-memory: func(ih, name: string) -> result<memory-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-memory",
        |mut caller: Caller<'_, HostState>, ih: u64, name_ptr: i32, name_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(inst) = caller.data().instances.get(ih) else {
                write_wit_invalid_handle(
                    &mut caller,
                    mem,
                    ret_ptr,
                    8,
                    "host-instance-export-memory",
                );
                return;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr as u32, name_len as u32) else {
                write_wit_err_result(
                    &mut caller,
                    mem,
                    ret_ptr,
                    8,
                    HOST_ERR_INVALID,
                    "host-instance-export-memory: name out of bounds",
                    0,
                );
                return;
            };
            let handle = inst
                .get_memory(caller.as_context_mut(), &name)
                .map_or(0, |m| caller.data_mut().memories.insert(m));
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // host-instance-export-table: func(ih, name: string) -> result<table-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret area 24B; body@8
    //
    // Mirror of host-instance-export-func / host-instance-export-memory — the
    // only wire difference is the resource type. Runs when adapter-wasm-cm's
    // bag-of-exports re-projects a CoreTable through the componentized
    // runtime-guest (M11 CoreTable wiring surfaced this import — see
    // `wasm-cm@d99ee16` for the JVM Endive analog).
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-table",
        |mut caller: Caller<'_, HostState>, ih: u64, name_ptr: i32, name_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(inst) = caller.data().instances.get(ih) else {
                write_wit_invalid_handle(
                    &mut caller,
                    mem,
                    ret_ptr,
                    8,
                    "host-instance-export-table",
                );
                return;
            };
            let Some(name) = read_string(mem, &mut caller, name_ptr as u32, name_len as u32) else {
                write_wit_err_result(
                    &mut caller,
                    mem,
                    ret_ptr,
                    8,
                    HOST_ERR_INVALID,
                    "host-instance-export-table: name out of bounds",
                    0,
                );
                return;
            };
            let handle = inst
                .get_table(caller.as_context_mut(), &name)
                .map_or(0, |t| caller.data_mut().tables.insert(t));
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // host-call: func(fh: func-handle, args-frame: list<u8>)
    //   -> result<list<u8>, error>
    // wire: (i64 fh, i32 args_ptr, i32 args_len, i32 ret_ptr); ret area 20B; body@4
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-call",
        |mut caller: Caller<'_, HostState>, fh: u64, args_ptr: i32, args_len: i32, ret_ptr: i32| {
            wit_host_call(
                &mut caller,
                fh,
                args_ptr as u32,
                args_len as u32,
                ret_ptr as u32,
            );
        },
    )?;

    // host-create-host-func: func(cb: u64, ty: list<u8>) -> result<func-handle, error>
    // wire: (i64 cb, i32 ty_ptr, i32 ty_len, i32 ret_ptr); ret area 24B; body@8
    //
    // M12c call-export follow-up (task #8): the JS host wires this so
    // runtime-guest's async-lift path can mint callback funcs for the
    // dispatch loop. This is a MINIMAL reproducer dispatcher — mints a
    // fresh func handle via the existing funcs table (reuse gives us
    // monotonic IDs without adding infrastructure) and stashes the
    // callback_id in the FuncRec's `name` slot for later retrieval by
    // any dispatch site that needs it. Actually invoking these
    // callbacks isn't wired here; the goal is to unblock instantiation
    // so mount() can be called and the trap we're chasing fires.
    // ADR-011 says this path doesn't survive wasmtime #13976 in
    // production; a repro-only implementation is enough.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-create-host-func",
        |mut caller: Caller<'_, HostState>, cb: u64, _ty_ptr: i32, _ty_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let handle = caller.data_mut().funcs.insert(FuncRec {
                instance_handle: 0,
                name: format!("m12c-callback:{cb}"),
                param_tags: Vec::new(),
                result_tags: Vec::new(),
            });
            // disc=0 (ok) at ret_ptr; u64 payload at ret_ptr+8
            let _ = mem.write(
                caller.as_context_mut(),
                ret_ptr as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr as u32 + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // Wall-27b two-tier dispatch sibling — wasmtime has no native
    // suspender, so the suspending mint delegates to the sync body
    // (the wasm frame doesn't yield in the first place).
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-create-host-func-suspending",
        |mut caller: Caller<'_, HostState>, cb: u64, _ty_ptr: i32, _ty_len: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let handle = caller.data_mut().funcs.insert(FuncRec {
                instance_handle: 0,
                name: format!("m12c-callback:{cb}"),
                param_tags: Vec::new(),
                result_tags: Vec::new(),
            });
            let _ = mem.write(
                caller.as_context_mut(),
                ret_ptr as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr as u32 + 8) as usize,
                &handle.to_le_bytes(),
            );
        },
    )?;

    // ==================================================================
    // M12c call-export follow-up (task #8) — stub the runtime-guest
    // transport imports that JS wires but Rust doesn't. These exist so
    // the counter's mount call reaches wasmcm_call_export_v2 and the
    // async-lift dispatch trap fires (task #7). Real implementations
    // are the JS host's job today; ADR-011 says this Rust path doesn't
    // survive wasmtime #13976 in production, so repro-quality is fine.
    // Each stub returns a benign default or writes an err_result the
    // runtime-guest surfaces as a diagnostic.
    // ==================================================================

    // host-func-type-size: func(fh: u64) -> u32
    // Returns 0 — no type descriptor bytes. Runtime-guest may not
    // introspect the type for async-lift callbacks that we minted with
    // empty param/result tags.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-func-type-size",
        |_: Caller<'_, HostState>, _fh: u64| -> u32 { 0 },
    )?;

    // host-func-type-of: func(fh: u64) -> result<list<u8>, error>
    // Returns ok([]). See host-func-type-size rationale.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-func-type-of",
        |mut caller: Caller<'_, HostState>, _fh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let _ = mem.write(
                caller.as_context_mut(),
                ret_ptr as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &0u32.to_le_bytes(),
            );
        },
    )?;

    // host-engine-capabilities: func() -> u32
    // Return 0 — no advertised extended capabilities. Runtime-guest's
    // capability-based branches should fall through to sync-safe paths.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-engine-capabilities",
        |_: Caller<'_, HostState>| -> u64 { 0 },
    )?;

    // host-module-exports-count: func(mh: u64) -> u32
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-exports-count",
        |_: Caller<'_, HostState>, _mh: u64| -> u32 { 0 },
    )?;

    // host-module-export-at: func(mh, index) -> result<...>. Stub as
    // err(invalid-handle) since we advertise zero exports above.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-export-at",
        |mut caller: Caller<'_, HostState>, _mh: u64, _index: u32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_invalid_handle(&mut caller, mem, ret_ptr as u32, 4, "host-module-export-at");
        },
    )?;

    // host-instance-export-global: parallel to -func / -memory / -table.
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-instance-export-global",
        |mut caller: Caller<'_, HostState>, _ih: u64, _nptr: i32, _nlen: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_invalid_handle(
                &mut caller,
                mem,
                ret_ptr as u32,
                8,
                "host-instance-export-global",
            );
        },
    )?;

    // host-memory-type-of: func(mh: u64) -> result<list<u8>, error>
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-type-of",
        |mut caller: Caller<'_, HostState>, _mh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let _ = mem.write(
                caller.as_context_mut(),
                ret_ptr as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &0u32.to_le_bytes(),
            );
        },
    )?;

    // host-memory-size-pages: func(mh: u64) -> u64
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-size-pages",
        |_: Caller<'_, HostState>, _mh: u64| -> u64 { 0 },
    )?;

    // host-memory-grow: func(mh, delta_pages: u64) -> result<u64, error>
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-grow",
        |mut caller: Caller<'_, HostState>, _mh: u64, _delta: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_err_result(
                &mut caller,
                mem,
                ret_ptr as u32,
                8,
                HOST_ERR_UNSUPPORTED,
                "host-memory-grow: not wired on rust host (m12c-repro stub)",
                0,
            );
        },
    )?;

    // host-table-type-of / host-table-size / host-table-grow / host-table-get / host-table-set
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-type-of",
        |mut caller: Caller<'_, HostState>, _th: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let _ = mem.write(
                caller.as_context_mut(),
                ret_ptr as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &0u32.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &0u32.to_le_bytes(),
            );
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-size",
        |_: Caller<'_, HostState>, _th: u64| -> u32 { 0 },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-grow",
        |mut caller: Caller<'_, HostState>,
         _th: u64,
         _delta: u32,
         _init_tag: u32,
         _init_lo: u64,
         _init_hi: u64,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_err_result(
                &mut caller,
                mem,
                ret_ptr as u32,
                4,
                HOST_ERR_UNSUPPORTED,
                "host-table-grow: not wired (m12c-repro)",
                0,
            );
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-get",
        |mut caller: Caller<'_, HostState>, _th: u64, _index: u32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_err_result(
                &mut caller,
                mem,
                ret_ptr as u32,
                4,
                HOST_ERR_UNSUPPORTED,
                "host-table-get: not wired (m12c-repro)",
                0,
            );
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-table-set",
        |mut caller: Caller<'_, HostState>,
         _th: u64,
         _index: u32,
         _val_tag: u32,
         _val_lo: u64,
         _val_hi: u64,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_err_result(
                &mut caller,
                mem,
                ret_ptr as u32,
                4,
                HOST_ERR_UNSUPPORTED,
                "host-table-set: not wired (m12c-repro)",
                0,
            );
        },
    )?;

    // host-global-type-of / -get / -set
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-global-type-of",
        |_: Caller<'_, HostState>, _gh: u64| -> u64 { 0 },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-global-get",
        |mut caller: Caller<'_, HostState>, _gh: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_err_result(
                &mut caller,
                mem,
                ret_ptr as u32,
                4,
                HOST_ERR_UNSUPPORTED,
                "host-global-get: not wired (m12c-repro)",
                0,
            );
        },
    )?;
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-global-set",
        |mut caller: Caller<'_, HostState>,
         _gh: u64,
         _val_tag: u32,
         _val_lo: u64,
         _val_hi: u64,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            write_wit_err_result(
                &mut caller,
                mem,
                ret_ptr as u32,
                4,
                HOST_ERR_UNSUPPORTED,
                "host-global-set: not wired (m12c-repro)",
                0,
            );
        },
    )?;

    // host-release-*: unit results (writeResultUnit-shape). Stub as
    // successful no-ops — runtime-guest expects release to succeed.
    for name in [
        "host-release-module",
        "host-release-instance",
        "host-release-func",
        "host-release-memory",
        "host-release-table",
        "host-release-global",
    ] {
        linker.func_wrap(
            WIT_TRANSPORT_MODULE,
            name,
            |mut caller: Caller<'_, HostState>, _h: u64, ret_ptr: i32| {
                let Some(mem) = caller_memory(&mut caller) else {
                    return;
                };
                // result<_, error> unit: disc=0 at ret_ptr, no body.
                let _ = mem.write(
                    caller.as_context_mut(),
                    ret_ptr as usize,
                    &0u32.to_le_bytes(),
                );
            },
        )?;
    }

    // host-memory-read: func(mh, offset: u64, length: u64) -> result<list<u8>, error>
    // wire: (i64 mh, i64 offset, i64 length, i32 ret_ptr); ret area 20B; body@4
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-read",
        |mut caller: Caller<'_, HostState>, mh: u64, offset: u64, length: u64, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(target) = caller.data().memories.get(mh) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 4, "host-memory-read");
                return;
            };
            let bytes: Vec<u8> = {
                let data = target.data(&mut caller);
                let start = offset as usize;
                let Some(end) = start.checked_add(length as usize) else {
                    write_wit_err_result(
                        &mut caller,
                        mem,
                        ret_ptr,
                        4,
                        HOST_ERR_INVALID,
                        "host-memory-read: offset+length overflow",
                        0,
                    );
                    return;
                };
                if end > data.len() {
                    write_wit_err_result(
                        &mut caller,
                        mem,
                        ret_ptr,
                        4,
                        HOST_ERR_INVALID,
                        "host-memory-read: out of bounds",
                        0,
                    );
                    return;
                }
                data[start..end].to_vec()
            };
            let list_len = u32::try_from(bytes.len()).unwrap_or(0);
            let list_ptr = if list_len == 0 {
                0
            } else {
                let Some(p) = guest_cabi_realloc(&mut caller, list_len, 1) else {
                    write_wit_err_result(
                        &mut caller,
                        mem,
                        ret_ptr,
                        4,
                        HOST_ERR_IO,
                        "host-memory-read: cabi_realloc failed",
                        0,
                    );
                    return;
                };
                if mem
                    .write(caller.as_context_mut(), p as usize, &bytes)
                    .is_err()
                {
                    write_wit_err_result(
                        &mut caller,
                        mem,
                        ret_ptr,
                        4,
                        HOST_ERR_IO,
                        "host-memory-read: memory write failed",
                        0,
                    );
                    return;
                }
                p
            };
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &list_ptr.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &list_len.to_le_bytes(),
            );
        },
    )?;

    // host-memory-write: func(mh, offset: u64, src: list<u8>) -> result<_, error>
    // wire: (i64 mh, i64 offset, i32 src_ptr, i32 src_len, i32 ret_ptr); ret area 20B; err body@4
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-memory-write",
        |mut caller: Caller<'_, HostState>,
         mh: u64,
         offset: u64,
         src_ptr: i32,
         src_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let Some(target) = caller.data().memories.get(mh) else {
                write_wit_invalid_handle(&mut caller, mem, ret_ptr, 4, "host-memory-write");
                return;
            };
            let Some(src) = read_bytes(mem, &mut caller, src_ptr as u32, src_len as u32) else {
                write_wit_err_result(
                    &mut caller,
                    mem,
                    ret_ptr,
                    4,
                    HOST_ERR_INVALID,
                    "host-memory-write: src out of bounds",
                    0,
                );
                return;
            };
            if let Err(e) = target.write(caller.as_context_mut(), offset as usize, &src) {
                let msg = format!("host-memory-write: {e}");
                write_wit_err_result(&mut caller, mem, ret_ptr, 4, HOST_ERR_IO, &msg, 0);
                return;
            }
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
        },
    )?;

    // host-provider.attach-memory: func(provider-handle: u64,
    //   memory: u64, realloc: u64, string-encoding: u32) -> result<_, error>
    // wire: (i64 provider, i64 memory, i64 realloc, i32 encoding, i32 ret_ptr);
    // ret area 20B — disc@0, err body@4.
    //
    // Holdout-3.5 memory-mode wire (wasm-cm@9c2d606). Opt-in setter
    // that stashes a memory context on the [`HostState::providers`]
    // slot; downstream `embedder-callbacks.host-call` dispatch (when a
    // real dispatcher is wired) consults this to build the canon-lower
    // trampoline's memory context. Mirrors:
    //   * the guest-side raw-extern `wasmcm_host_provider_attach_memory`
    //     (`crates/wasmcm-runtime-guest/src/exports.rs`)
    //   * the WIT-native `HostProviderImpl::attach_memory`
    //     (`crates/wasmcm-runtime-guest/src/wit_bindings.rs`)
    //
    // The current runtime-guest wasm does not import this method from
    // the transport interface (the WIT surface lives on the guest's
    // exported `embedder-api` resource). Registered here defensively so
    // a future runtime-guest that routes the setter through transport
    // for the Rust portable-CM lane links cleanly instead of tripping
    // `Linker::define_unknown_imports_as_traps` — the same pattern that
    // pre-armed `host-instance-export-table` at `wasm-cm@d61e714`
    // before the M11 CoreTable wiring surfaced its import.
    //
    // On success writes `ok` (disc=0). On unknown handle writes
    // `err(invalid-handle)`; on an out-of-range encoding tag writes
    // `err(invalid)`. Silently no-ops if the ret area cannot be
    // reached (missing caller memory).
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-provider.attach-memory",
        |mut caller: Caller<'_, HostState>,
         provider_handle: u64,
         memory: u64,
         realloc: u64,
         string_encoding_tag: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let string_encoding = match string_encoding_tag {
                0 => StringEncoding::Utf8,
                1 => StringEncoding::Utf16,
                2 => StringEncoding::Latin1OrUtf16,
                other => {
                    let msg = format!(
                        "host-provider.attach-memory: string-encoding tag {other} is out of range (expected 0=utf8, 1=utf16, 2=latin1+utf16)"
                    );
                    write_wit_err_result(
                        &mut caller, mem, ret_ptr, 4, HOST_ERR_INVALID, &msg, 0,
                    );
                    return;
                }
            };
            let ctx = ProviderMemoryContext {
                memory,
                realloc,
                string_encoding,
            };
            let ok = caller.data().attach_provider_memory(provider_handle, ctx);
            if !ok {
                write_wit_invalid_handle(
                    &mut caller, mem, ret_ptr, 4, "host-provider.attach-memory",
                );
                return;
            }
            write_wit_ok_disc(mem, &mut caller, ret_ptr);
        },
    )?;

    // host-module-imports-count: func(mh: module-handle) -> u32
    // wire: (i64 mh) -> i32
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-imports-count",
        |caller: Caller<'_, HostState>, mh: u64| -> u32 {
            caller
                .data()
                .modules
                .get(mh)
                .map_or(0, |r| u32::try_from(r.module.imports().len()).unwrap_or(0))
        },
    )?;

    // host-module-import-at: func(mh, index: u32) -> list<u8>
    // wire: (i64 mh, i32 index, i32 ret_ptr); ret area 8B (ptr, len)
    linker.func_wrap(
        WIT_TRANSPORT_MODULE,
        "host-module-import-at",
        |mut caller: Caller<'_, HostState>, mh: u64, index: i32, ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else {
                return;
            };
            let ret_ptr = ret_ptr as u32;
            let write_empty = |caller: &mut Caller<'_, HostState>, mem: Memory| {
                let _ = mem.write(
                    caller.as_context_mut(),
                    ret_ptr as usize,
                    &0u32.to_le_bytes(),
                );
                let _ = mem.write(
                    caller.as_context_mut(),
                    (ret_ptr + 4) as usize,
                    &0u32.to_le_bytes(),
                );
            };
            let (mod_bytes, name_bytes, kind_tag): (Vec<u8>, Vec<u8>, u32) = {
                let Some(rec) = caller.data().modules.get(mh) else {
                    write_empty(&mut caller, mem);
                    return;
                };
                let imports: Vec<_> = rec.module.imports().collect();
                let Ok(idx) = usize::try_from(index) else {
                    write_empty(&mut caller, mem);
                    return;
                };
                let Some(imp) = imports.get(idx) else {
                    write_empty(&mut caller, mem);
                    return;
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
            let need_u32 = u32::try_from(need).unwrap_or(0);
            let Some(list_ptr) = guest_cabi_realloc(&mut caller, need_u32, 1) else {
                write_empty(&mut caller, mem);
                return;
            };
            let mut buf = Vec::with_capacity(need);
            buf.extend_from_slice(&u32::try_from(mod_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&kind_tag.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            buf.extend_from_slice(&mod_bytes);
            buf.extend_from_slice(&name_bytes);
            if mem
                .write(caller.as_context_mut(), list_ptr as usize, &buf)
                .is_err()
            {
                write_empty(&mut caller, mem);
                return;
            }
            let _ = mem.write(
                caller.as_context_mut(),
                ret_ptr as usize,
                &list_ptr.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &need_u32.to_le_bytes(),
            );
        },
    )?;

    Ok(())
}

/// Body of the `wasmos:host/transport@0.1.0::host-call` handler, split
/// out so the closure that installs it stays under the linter's line
/// budget. See [`install_wit_transport`] for the truncation-safety
/// rationale on the ABI-shaped casts inside.
#[allow(
    clippy::too_many_lines,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
fn wit_host_call(
    caller: &mut Caller<'_, HostState>,
    fh: u64,
    args_ptr: u32,
    args_len: u32,
    ret_ptr: u32,
) {
    let Some(mem) = caller_memory(caller) else {
        return;
    };
    let Some(rec) = caller.data().funcs.get(fh) else {
        write_wit_invalid_handle(caller, mem, ret_ptr, 4, "host-call");
        return;
    };
    let Some(inst) = caller.data().instances.get(rec.instance_handle) else {
        write_wit_invalid_handle(caller, mem, ret_ptr, 4, "host-call");
        return;
    };
    // Decode args frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count
    let mut args: Vec<Val> = Vec::new();
    if args_len != 0 {
        let Some(bytes) = read_bytes(mem, caller, args_ptr, args_len) else {
            write_wit_err_result(
                caller,
                mem,
                ret_ptr,
                4,
                HOST_ERR_INVALID,
                "host-call: args frame out of bounds",
                0,
            );
            return;
        };
        if bytes.len() < 4 {
            write_wit_err_result(
                caller,
                mem,
                ret_ptr,
                4,
                HOST_ERR_INVALID,
                "host-call: args frame too short",
                0,
            );
            return;
        }
        let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4]));
        for i in 0..count as usize {
            let base = 4 + i * 24;
            if base + 24 > bytes.len() {
                write_wit_err_result(
                    caller,
                    mem,
                    ret_ptr,
                    4,
                    HOST_ERR_INVALID,
                    "host-call: args frame truncated",
                    0,
                );
                return;
            }
            let tag = u32::from_le_bytes(bytes[base..base + 4].try_into().unwrap_or([0; 4]));
            let lo = u64::from_le_bytes(bytes[base + 8..base + 16].try_into().unwrap_or([0; 8]));
            let val = match tag {
                HOST_VT_I32 => Val::I32(lo as i32),
                HOST_VT_I64 => Val::I64(lo as i64),
                HOST_VT_F32 => Val::F32((lo & 0xffff_ffff) as u32),
                HOST_VT_F64 => Val::F64(lo),
                _ => {
                    write_wit_err_result(
                        caller,
                        mem,
                        ret_ptr,
                        4,
                        HOST_ERR_UNSUPPORTED,
                        "host-call: unsupported value tag",
                        0,
                    );
                    return;
                }
            };
            args.push(val);
        }
    }
    let Some(func) = inst.get_func(caller.as_context_mut(), &rec.name) else {
        write_wit_invalid_handle(caller, mem, ret_ptr, 4, "host-call");
        return;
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
    if let Err(e) = func.call(caller.as_context_mut(), &args, &mut results) {
        let msg = format!("host-call: {e}");
        write_wit_err_result(
            caller,
            mem,
            ret_ptr,
            4,
            HOST_ERR_TRAP,
            &msg,
            HOST_TRAP_OTHER,
        );
        return;
    }
    // Encode result frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } × count.
    let frame_len = 4 + results.len() * 24;
    let frame_len_u32 = u32::try_from(frame_len).unwrap_or(0);
    let list_ptr = if frame_len == 0 {
        0
    } else {
        let Some(p) = guest_cabi_realloc(caller, frame_len_u32, 8) else {
            write_wit_err_result(
                caller,
                mem,
                ret_ptr,
                4,
                HOST_ERR_IO,
                "host-call: cabi_realloc failed for result frame",
                0,
            );
            return;
        };
        let mut buf = Vec::with_capacity(frame_len);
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
        if mem
            .write(caller.as_context_mut(), p as usize, &buf)
            .is_err()
        {
            write_wit_err_result(
                caller,
                mem,
                ret_ptr,
                4,
                HOST_ERR_IO,
                "host-call: result frame write failed",
                0,
            );
            return;
        }
        p
    };
    write_wit_ok_disc(mem, caller, ret_ptr);
    let _ = mem.write(
        caller.as_context_mut(),
        (ret_ptr + 4) as usize,
        &list_ptr.to_le_bytes(),
    );
    let _ = mem.write(
        caller.as_context_mut(),
        (ret_ptr + 8) as usize,
        &frame_len_u32.to_le_bytes(),
    );
}
