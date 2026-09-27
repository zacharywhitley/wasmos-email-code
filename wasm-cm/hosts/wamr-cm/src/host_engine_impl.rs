//! The `impl HostEngine for WamrEngine` block plus the `#[cfg(feature =
//! "wamr")] impl Drop for WamrEngine` cleanup that reclaims registered
//! native-symbol batches.  Extracted mechanically from the crate root by
//! the sibling-split refactor — private fields on `WamrEngine` and
//! `Tables` (declared in the crate root) remain visible from this child
//! module.

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::{
    EngineCapabilities, Error, ExternImport, ExternalType, FuncHandle, FuncType, GlobalHandle,
    GlobalType, HostEngine, ImportKey, InstanceHandle, MemoryHandle, MemoryType, ModuleHandle,
    TableHandle, TableType, ValType, Value,
};

#[cfg(feature = "wamr")]
use wasmcm_host_api::TrapCode;

use crate::{unsupported, CallbackEntry, WamrEngine, WamrFunctionRef};

#[cfg(feature = "wamr")]
use crate::{
    compile_err, ffi, ffi_to_engine_err, kind_to_external_type, proxy_inject, resources, trap_err,
    uninstantiable_err, RegisteredNativesBatch, WamrGlobalRef, WamrInstance, WamrMemoryRef,
    WamrModule, WamrTableRef,
};

// ---------------------------------------------------------------------------
// HostEngine impl.
//
// Method bodies fall into one of three shapes:
//   * **Covered by wamr-rust-sdk** — real body under `--features wamr`;
//     returns `UnsupportedFeature` under default.
//   * **ADR-013 Blocker 1 (missing SDK surface)** — returns
//     `UnsupportedFeature` with a diagnostic naming the specific C
//     symbol, in both builds.
//   * **Legitimately unsupported** — funcref/externref crossing the
//     boundary; table-grow/get/set; create_host_func (Blocker-2
//     follow-up).
// ---------------------------------------------------------------------------

impl HostEngine for WamrEngine {
    // -------------------- Introspection --------------------

    fn engine_capabilities(&self) -> EngineCapabilities {
        // WAMR interpreter default feature set. `simd` / `gc` /
        // `memory64` / `tail-call` all flip on with the JIT + explicit
        // build flags — reported false for the safe (interp) minimum.
        EngineCapabilities {
            multi_value: true,
            reference_types: true,
            bulk_memory: true,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: false,
            simd: false,
            tail_call: false,
            // ADR-015 D-3: `wamr_dispatch_trampoline` builds a
            // per-call `WamrCallerEngine` and passes it as the
            // `&dyn HostEngine` arg to `HostFuncCallback{Ext, Async}`
            // closures.  That view backs its memory ops via the
            // in-flight `wasm_exec_env_t` and delegates engine-scoped
            // ops to this outer engine.  The runtime's async-callback
            // trampoline in `wasmcm-runtime` (INV-3) will bind against
            // WAMR now that this bit is `true`.
            caller_mediated_call: true,
            // ADR-016: WAMR's C embedder API has no host-side table
            // grow / set (maintainer-declined, see
            // docs/wamr-table-mutation-upstream-gap.md).  The trait
            // methods fall back to the ADR-016 proxy-export convention
            // when the guest cooperates; a `false` here is the
            // conservative global claim (per-instance the trait method
            // can still succeed if proxies are present).
            host_side_table_mutation: false,
        }
    }

    // -------------------- Modules --------------------

    #[cfg(feature = "wamr")]
    fn compile(&self, bytes: &[u8]) -> Result<ModuleHandle, Error> {
        resources::ensure_thread_env();
        let rt = resources::wamr_runtime().map_err(compile_err)?;
        // v1.0.0 SDK: `Module::from_buf(&Runtime, buf, name)` — the
        // Module type is not lifetime-parameterised (SDK holds the
        // runtime as a raw wamr-sys handle internally); the returned
        // `Module` is `Send + Sync`-compatible via `unsafe impl` on
        // `WamrModule` above.
        let module = wamr_rust_sdk::module::Module::from_buf(rt, bytes, "core-module")
            .map_err(|e| compile_err(format!("{e:?}")))?;
        Ok(self.tables.borrow_mut().modules.insert(WamrModule {
            inner: module,
            bytes: bytes.to_vec(),
        }))
    }

    #[cfg(not(feature = "wamr"))]
    fn compile(&self, _bytes: &[u8]) -> Result<ModuleHandle, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; compile requires the WAMR SDK. \
             Enable the `wamr` feature and rebuild.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn module_imports(&self, m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        let tables = self.tables.borrow();
        let Ok(module) = tables.modules.get(m) else {
            return Vec::new();
        };
        let module_ptr = module.inner.get_inner_module();
        let Ok(items) = ffi::reflection::module_imports(module_ptr) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|it| {
                let key = ImportKey {
                    module: it.module_name,
                    name: it.name,
                };
                (key, kind_to_external_type(it.kind))
            })
            .collect()
    }

    #[cfg(not(feature = "wamr"))]
    fn module_imports(&self, _m: ModuleHandle) -> Vec<(ImportKey, ExternalType)> {
        // Default build: no WAMR C sources linked; enumeration returns
        // an empty list. Under `--features wamr` this is wired to
        // `ffi::reflection::module_imports`.
        Vec::new()
    }

    #[cfg(feature = "wamr")]
    fn module_exports(&self, m: ModuleHandle) -> Vec<(String, ExternalType)> {
        let tables = self.tables.borrow();
        let Ok(module) = tables.modules.get(m) else {
            return Vec::new();
        };
        let module_ptr = module.inner.get_inner_module();
        let Ok(items) = ffi::reflection::module_exports(module_ptr) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|it| (it.name, kind_to_external_type(it.kind)))
            .collect()
    }

    #[cfg(not(feature = "wamr"))]
    fn module_exports(&self, _m: ModuleHandle) -> Vec<(String, ExternalType)> {
        Vec::new()
    }

    // -------------------- Resource release --------------------
    //
    // Override the trait's default `Err(InvalidHandle)` impls so
    // handles are actually reclaimed. Each is a one-liner over the
    // corresponding `HandleTable::remove`.

    fn release_module(&self, m: ModuleHandle) -> Result<(), Error> {
        self.tables.borrow_mut().modules.remove(m).map(|_| ())
    }

    fn release_instance(&self, i: InstanceHandle) -> Result<(), Error> {
        self.tables.borrow_mut().instances.remove(i).map(|_| ())
    }

    fn release_func(&self, f: FuncHandle) -> Result<(), Error> {
        // Reclaim the funcs-table slot AND, if this was a callback-
        // backed synthesized func, release its pool slot + clear its
        // callback-table entry. Pool release is best-effort: a
        // poisoned lock leaves the slot dead but the outer remove has
        // already succeeded and the FuncHandle is invalidated.
        let removed = self.tables.borrow_mut().funcs.remove(f)?;
        match removed {
            WamrFunctionRef::Callback { slot } => {
                let slot_usize = slot as usize;
                let _ = self.callback_table.take(slot_usize);
                let _ = self.dispatcher_pool.release(slot_usize);
            }
            #[cfg(feature = "wamr")]
            WamrFunctionRef::Sdk { .. } => {
                // SDK-owned resources drop themselves as `removed`
                // goes out of scope.
            }
        }
        Ok(())
    }

    fn release_memory(&self, m: MemoryHandle) -> Result<(), Error> {
        self.tables.borrow_mut().memories.remove(m).map(|_| ())
    }

    fn release_table(&self, t: TableHandle) -> Result<(), Error> {
        self.tables.borrow_mut().tables.remove(t).map(|_| ())
    }

    fn release_global(&self, g: GlobalHandle) -> Result<(), Error> {
        self.tables.borrow_mut().globals.remove(g).map(|_| ())
    }

    // -------------------- Instances --------------------

    #[cfg(feature = "wamr")]
    fn instantiate(
        &self,
        m: ModuleHandle,
        imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        use wasmcm_host_api::ExternBinding;

        // `ExternBinding::Func` (dispatcher-callback pattern) — for
        // each such import, reserve a pool slot + install a
        // `CallbackEntry::DispatcherId { ty, callback_id }` so the
        // trampoline body can route through `dispatcher_callback_map`
        // at guest-call time.  The registered NativeSymbol treats
        // dispatcher-indirected slots the same as CoreFunc-backed
        // slots at the WAMR C boundary; the discriminator only
        // matters inside the trampoline.  Callers must have
        // registered the closure via
        // `WamrEngine::register_dispatcher_callback(callback_id, cb)`
        // before instantiate (or before the guest invokes the
        // import — whichever comes first).
        let mut dispatcher_bindings: Vec<(ImportKey, u64, usize)> = Vec::new();
        for imp in imports {
            if let ExternBinding::Func(fb) = &imp.binding {
                let slot = self.dispatcher_pool.reserve(fb.callback_id).map_err(|e| {
                    Error::UnsupportedFeature(format!(
                        "wasmcm-cm-host-wamr: ExternBinding::Func slot reserve failed: {e}"
                    ))
                })?;
                self.callback_table.install(
                    slot,
                    CallbackEntry::DispatcherId {
                        ty: fb.ty.clone(),
                        callback_id: fb.callback_id,
                    },
                )?;
                dispatcher_bindings.push((imp.key.clone(), fb.callback_id, slot));
            }
        }

        // Blocker-2 wiring: register a WAMR native symbol for every
        // `ExternBinding::CoreFunc(fh)` import so wasm can call into
        // the host closure the guest expects.  Each native carries
        // the callback-table slot as `NativeSymbol.attachment`; the
        // shared trampoline recovers it at guest-call time.
        //
        // Ownership: every C-string (module_name, per-symbol name,
        // per-symbol signature) and the `NativeSymbol` array itself
        // must outlive every future guest instantiation that references
        // the import.  We keep all of it on `self.registered_natives`
        // (a `RegisteredNativesBatch` per WAMR module_name) so the
        // engine's [`Drop`] can call `wasm_runtime_unregister_natives`
        // and reclaim the WAMR-side entries before the storage drops.
        // Prior iterations leaked all four allocations per import via
        // `Box::leak`; those leaks scaled with test-suite length and
        // could not be reclaimed because wamr-sys did not yet expose
        // the unregister call.  v1.1.0 does — see
        // `ffi::native::unregister_native_symbol_pool` and the Drop
        // impl at the bottom of this module.
        //
        // Symbols are grouped by import module_name — WAMR's
        // `wasm_runtime_register_natives` takes a single module_name +
        // an array of symbols under it, so we build one batch per
        // distinct module.
        {
            use std::collections::BTreeMap;
            // Per-module intermediate storage: symbol_names + signatures
            // are collected in parallel with the NativeSymbol array so
            // the raw pointers on each NativeSymbol point into stable
            // heap storage (CString on the Vec) as soon as we move
            // everything into the RegisteredNativesBatch.
            struct ModuleBatch {
                symbol_names: Vec<std::ffi::CString>,
                signatures: Vec<std::ffi::CString>,
                symbols: Vec<wamr_sys::NativeSymbol>,
            }
            let mut by_module: BTreeMap<String, ModuleBatch> = BTreeMap::new();
            // First: fold in the dispatcher-indirected slots we
            // reserved above.  These have no source FuncHandle — the
            // slot points at a `DispatcherId` entry we installed
            // directly on the callback_table.  Signature comes from
            // the FuncBinding's declared ty.
            for (key, callback_id, slot) in &dispatcher_bindings {
                let ty = self.callback_table.get(*slot)?.func_type().clone();
                let sig = crate::trampoline::wamr_signature_of(&ty)?;
                let symbol_c = std::ffi::CString::new(key.name.as_bytes()).map_err(|e| {
                    Error::Invalid(format!(
                        "ExternBinding::Func import name (callback_id = {callback_id}): {e}"
                    ))
                })?;
                let entry = by_module
                    .entry(key.module.clone())
                    .or_insert_with(|| ModuleBatch {
                        symbol_names: Vec::new(),
                        signatures: Vec::new(),
                        symbols: Vec::new(),
                    });
                entry.symbol_names.push(symbol_c);
                entry.signatures.push(sig);
                let symbol_ptr = entry.symbol_names.last().unwrap().as_ptr();
                let sig_ptr = entry.signatures.last().unwrap().as_ptr();
                entry.symbols.push(wamr_sys::NativeSymbol {
                    symbol: symbol_ptr,
                    func_ptr: crate::trampoline::wamr_dispatch_trampoline as *mut core::ffi::c_void,
                    signature: sig_ptr,
                    #[allow(clippy::cast_possible_truncation)]
                    attachment: *slot as *mut core::ffi::c_void,
                });
            }
            for imp in imports {
                let ExternBinding::CoreFunc(fh) = &imp.binding else {
                    continue;
                };
                // Skip `wasi_snapshot_preview1` imports — WAMR's own
                // built-in libc-wasi (enabled via `WAMR_BUILD_LIBC_WASI=1`
                // in the wamr-sys build; wired through
                // `Module::set_wasi_context` in the re-load path
                // below) resolves those at LOAD time directly. If we
                // installed our own CrossModuleTrampoline native
                // symbol for `wasi_snapshot_preview1.*`, WAMR would
                // pick our stub over its libc-wasi implementation,
                // then the trampoline would fail because
                // `wasm_runtime_call_wasm` mid-instantiation across
                // instances is not supported (see friction-ledger
                // entry "wamr-cm-host doesn't wire cross-module
                // CoreFunc imports"). The correct trade — recognized
                // 2026-09-26 while debugging the vtpm-wasm smoke — is
                // to let WAMR handle preview1 natively and rely on
                // WASI-preview2 imports being routed through
                // wasmcm-runtime's HostCallbackDispatch as normal.
                if imp.key.module == "wasi_snapshot_preview1" {
                    continue;
                }
                // The FuncHandle usually came from `create_host_func`
                // on THIS engine (funcs-table row = Callback{slot}).
                // A second, wider case (2026-09-26 cross-module fix):
                // the FuncHandle names another WAMR module's export —
                // an Sdk row minted by `instance_export_func`.
                // wasmcm-runtime routes both through
                // `ExternBinding::CoreFunc` and expects wamr-cm-host
                // to link both. For the Sdk case we mint a fresh
                // callback-table slot carrying a
                // `CrossModuleTrampoline` entry so the shared native-
                // symbol trampoline can re-enter
                // `wasm_runtime_call_wasm` on the source instance at
                // guest-call time. See friction-ledger entry
                // "wamr-cm-host doesn't wire cross-module CoreFunc
                // imports".
                let (slot, install_source): (usize, Option<wasmcm_host_api::FuncHandle>) = {
                    let tables = self.tables.borrow();
                    match tables.funcs.get(*fh)? {
                        WamrFunctionRef::Callback { slot } => (*slot as usize, None),
                        #[cfg(feature = "wamr")]
                        WamrFunctionRef::Sdk { .. } => {
                            // Return the source handle; slot is allocated
                            // after we drop `tables` (borrow discipline).
                            (usize::MAX, Some(*fh))
                        }
                    }
                };
                // If this is the cross-module case, allocate a fresh
                // pool slot + install a CrossModuleTrampoline callback
                // entry pointing at the source handle. The trampoline
                // body detects this variant and routes through
                // `call_cross_module_source`.
                #[cfg(feature = "wamr")]
                let slot = if let Some(source_handle) = install_source {
                    // Determine the source func's core-Wasm type — we
                    // need it for the native-symbol sig string. Look
                    // up parent_instance + func_inst on the Sdk row,
                    // then query `wamr_sys::wasm_func_get_*` via the
                    // ffi helper.
                    let (parent_instance, func_inst) = {
                        let tables = self.tables.borrow();
                        match tables.funcs.get(source_handle)? {
                            WamrFunctionRef::Sdk {
                                parent_instance,
                                func_inst,
                                ..
                            } => (*parent_instance, *func_inst),
                            _ => {
                                return Err(unsupported(
                                    "instantiate: cross-module CoreFunc source no \
                                     longer resolves as Sdk (race?)",
                                ));
                            }
                        }
                    };
                    let instance_ptr = {
                        let tables = self.tables.borrow();
                        let inst_ref = tables.instances.get(parent_instance)?;
                        inst_ref.inner.get_inner_instance()
                    };
                    let (params, results) =
                        ffi::reflection::function_type(func_inst, instance_ptr)
                            .map_err(ffi_to_engine_err)?;
                    let ty = FuncType {
                        params: params
                            .into_iter()
                            .map(crate::trampoline::valkind_to_valtype)
                            .collect(),
                        results: results
                            .into_iter()
                            .map(crate::trampoline::valkind_to_valtype)
                            .collect(),
                    };
                    // Reserve a pool slot + install the entry. We use
                    // callback_id = 0 as a synthetic marker; the
                    // trampoline detects CrossModuleTrampoline via
                    // `cross_module_source()`, not via callback_id.
                    let fresh_slot = self.dispatcher_pool.reserve(0).map_err(|e| {
                        Error::UnsupportedFeature(format!(
                            "wasmcm-cm-host-wamr: CrossModuleTrampoline slot reserve \
                             failed: {e}"
                        ))
                    })?;
                    self.callback_table.install(
                        fresh_slot,
                        crate::dispatcher::CallbackEntry::CrossModuleTrampoline {
                            ty,
                            source_handle,
                        },
                    )?;
                    fresh_slot
                } else {
                    slot
                };
                // Fetch the callback's declared FuncType so we can
                // derive the WAMR sig string.
                let ty = self.callback_table.get(slot)?.func_type().clone();
                let sig = crate::trampoline::wamr_signature_of(&ty)?;
                let symbol_c = std::ffi::CString::new(imp.key.name.as_bytes())
                    .map_err(|e| Error::Invalid(format!("import name: {e}")))?;
                let entry =
                    by_module
                        .entry(imp.key.module.clone())
                        .or_insert_with(|| ModuleBatch {
                            symbol_names: Vec::new(),
                            signatures: Vec::new(),
                            symbols: Vec::new(),
                        });
                // SAFETY note: pushing to Vec<CString> is safe (CString
                // owns heap storage; moving the CString element doesn't
                // move the storage), so the `.as_ptr()` captured after
                // push stays valid across further Vec growth as long as
                // the parent Vec isn't dropped.  We reserve capacity
                // ahead of the pushes so as_ptr() is stable — actually
                // CString.as_ptr() is stable regardless of the parent
                // Vec's reallocation because CString owns its own heap.
                entry.symbol_names.push(symbol_c);
                entry.signatures.push(sig);
                let symbol_ptr = entry.symbol_names.last().unwrap().as_ptr();
                let sig_ptr = entry.signatures.last().unwrap().as_ptr();
                entry.symbols.push(wamr_sys::NativeSymbol {
                    symbol: symbol_ptr,
                    func_ptr: crate::trampoline::wamr_dispatch_trampoline as *mut core::ffi::c_void,
                    signature: sig_ptr,
                    #[allow(clippy::cast_possible_truncation)]
                    attachment: slot as *mut core::ffi::c_void,
                });
            }
            for (module_name, batch) in by_module {
                let module_c = std::ffi::CString::new(module_name.as_bytes())
                    .map_err(|e| Error::Invalid(format!("import module: {e}")))?;
                let mut symbols_boxed = batch.symbols.into_boxed_slice();
                let n = symbols_boxed.len() as u32;
                let module_name_ptr = module_c.as_ptr();
                let symbols_ptr = symbols_boxed.as_mut_ptr();
                // Move the batch into engine-owned storage FIRST so the
                // C-strings + Box<[NativeSymbol]> outlive the registration.
                self.registered_natives
                    .borrow_mut()
                    .push(RegisteredNativesBatch {
                        module_name: module_c,
                        symbol_names: batch.symbol_names,
                        signatures: batch.signatures,
                        symbols: symbols_boxed,
                    });
                // SAFETY: `module_name_ptr` + `symbols_ptr` point into
                // the CString / Box<[NativeSymbol]> we just moved into
                // `registered_natives`; both allocations own stable heap
                // storage that outlives every future guest call.  Use
                // `_raw` variant — the trampoline expects the
                // `void(exec_env, uint64* args)` ABI, not the C-ABI
                // per-arg calling convention the non-raw variant uses.
                let ok = unsafe {
                    wamr_sys::wasm_runtime_register_natives_raw(module_name_ptr, symbols_ptr, n)
                };
                if !ok {
                    return Err(uninstantiable_err(format!(
                        "wasm_runtime_register_natives failed for module '{}' ({} symbols)",
                        // Re-borrow to read the module_name for the diagnostic.
                        self.registered_natives
                            .borrow()
                            .last()
                            .map(|b| b.module_name.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        n,
                    )));
                }
            }
        }

        resources::ensure_thread_env();
        let rt = resources::wamr_runtime().map_err(uninstantiable_err)?;
        // Re-load the module now that the natives are registered.
        // WAMR resolves imports at LOAD time; the initial load in
        // `compile` predates the register_natives calls above, so
        // the module's import table has the callback imports marked
        // unresolved.  Rebuilding from the retained bytes gives the
        // loader a fresh chance to link them.  For modules with no
        // CoreFunc imports the re-load is a small cost but correctness
        // is unchanged.
        let (fresh_module, inst_result) = {
            let tables = self.tables.borrow();
            let module = tables.modules.get(m)?;
            let mut fresh =
                wamr_rust_sdk::module::Module::from_buf(rt, &module.bytes, "core-module")
                    .map_err(|e| {
                        uninstantiable_err(format!("re-load for import linking: {e:?}"))
                    })?;
            // Roadmap-post-second-adapter §A1a Slice 2 — apply the
            // caller-supplied WASI ctx (if any) via wamrx's built-in
            // libc-wasi preview1 support. The wasmos-runtime-wamr-cm
            // worker stages the ctx via `WamrEngine::set_pending_wasi_ctx`
            // immediately before entering the wasmcm-runtime instantiate
            // path; this consumes the slot before `Instance::new_with_args`
            // so WAMR's own `wasm_snapshot_preview1` wiring resolves the
            // guest's WASI imports at LOAD time. Modules with no WASI
            // imports (or callers who did not stage a ctx) skip this
            // branch entirely and see no behaviour change.
            if let Some(wasi_ctx) = self.take_pending_wasi_ctx() {
                fresh.set_wasi_context(wasi_ctx);
            }
            // v1.0.0 `Instance::new_with_args(runtime, module, stack, heap)`
            //
            // `heap_size` allocates WAMR's built-in heap for
            // `wasm_runtime_module_malloc` / `_free` INSIDE the app's
            // linear memory. Default 64 KiB (1 wasm page) — when the
            // guest's declared initial memory has no spare room, WAMR
            // grows the linear memory by 1 page to fit the heap.
            // Consumer-observable effect: a guest declaring
            // `(memory 1)` sees `memory.size == 2` at start-time, and
            // `memory.grow(N)` returns 2 (not 1) as the previous size.
            // Documented via second-adapter arc friction-ledger entry
            // #6 (`docs/design/database-api/friction-ledger.md`).
            //
            // Consumers who don't use WAMR's built-in malloc and want
            // to eliminate the +1 page can set
            // `WASMOS_WAMR_HEAP_SIZE=0` (or any smaller byte count).
            // Malformed values fall back to the default. `stack_size`
            // stays fixed at 64 KiB — WAMR's C interpreter always
            // uses it for the value stack.
            let heap_size = std::env::var("WASMOS_WAMR_HEAP_SIZE")
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(64 * 1024);
            // Cross-module CoreFunc/Sdk fix (2026-09-26): if any of
            // the imports we just registered as native symbols is
            // wired as a `CrossModuleTrampoline`, WAMR's
            // instantiation itself can fire the trampoline (during
            // `_start`-style initialisation of the callee module).
            // The trampoline needs `ENGINE_TLS` to point at THIS
            // engine so it can reach `call_cross_module_source`.
            // Publish it around `Instance::new_with_args` with the
            // same save-and-restore discipline `HostEngine::call`
            // uses for nested calls.
            let prev_engine =
                crate::trampoline::ENGINE_TLS.with(|e| e.replace(self as *const WamrEngine));
            let stack_size = std::env::var("WASMOS_WAMR_STACK_SIZE")
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(64 * 1024);
            let inst = wamr_rust_sdk::instance::Instance::new_with_args(
                rt,
                &fresh,
                stack_size,
                heap_size,
            );
            crate::trampoline::ENGINE_TLS.with(|e| e.set(prev_engine));
            (fresh, inst)
        };
        // Keep the fresh module alive by replacing the stored module.
        // The Instance holds an internal pointer into the loaded
        // module state; the SDK's Instance does NOT retain the
        // Module for us, so dropping `fresh` here would invalidate
        // the instance.  Overwrite the modules-table row.
        {
            let mut tables = self.tables.borrow_mut();
            let bytes_clone = tables.modules.get(m)?.bytes.clone();
            // Drop the old row before writing the new one.  The
            // HandleTable API is `remove(handle) -> Result<T>` +
            // `insert(value) -> Handle`; a fresh insert here bumps
            // the generation, so callers should treat the original
            // handle as stale after `instantiate`.
            let _ = tables.modules.remove(m);
            let _ = tables.modules.insert(WamrModule {
                inner: fresh_module,
                bytes: bytes_clone,
            });
        }
        let inst = inst_result.map_err(|e| uninstantiable_err(format!("{e:?}")))?;
        // Roadmap-post-second-adapter A1b Slice 5 (2026-09-26):
        // cache the `_initialize` func pointer, if the module has
        // one. WAMR auto-called it at `wasm_runtime_instantiate`
        // time; wasmcm-runtime's `deferred_reactor_init` will try
        // to call it AGAIN via `HostEngine::call`, tripping wasi-
        // libc's re-entry guard. `HostEngine::call` compares the
        // target against this cached ptr and short-circuits.
        let module_inst = inst.get_inner_instance();
        let init_name_c = std::ffi::CString::new("_initialize").expect("literal");
        let initialize_func = unsafe {
            wamr_sys::wasm_runtime_lookup_function(module_inst, init_name_c.as_ptr())
        };
        Ok(self
            .tables
            .borrow_mut()
            .instances
            .insert(WamrInstance {
                inner: inst,
                initialize_func,
            }))
    }

    #[cfg(not(feature = "wamr"))]
    fn instantiate(
        &self,
        _m: ModuleHandle,
        _imports: &[ExternImport],
    ) -> Result<InstanceHandle, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instantiate requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_func(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        resources::ensure_thread_env();
        // Bypass `Function::find_export_func` / `Function::call` — see
        // the doc-block on `WamrFunctionRef::Sdk` for the SIGSEGV
        // rationale.  Use `wasm_runtime_lookup_function` directly and
        // store the raw `wasm_function_inst_t` pointer.
        let name_c = match std::ffi::CString::new(name) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let tables = self.tables.borrow();
        let inst_ref = tables.instances.get(i)?;
        // SAFETY: `get_inner_instance()` returns a live pointer for as
        // long as `inst_ref` (borrowed from the engine's HandleTable)
        // is not dropped.  The C call reads the name and returns a
        // borrowed function pointer whose lifetime is bounded by the
        // module instance's lifetime.
        let func_inst = unsafe {
            wamr_sys::wasm_runtime_lookup_function(
                inst_ref.inner.get_inner_instance(),
                name_c.as_ptr(),
            )
        };
        drop(tables);
        if func_inst.is_null() {
            return Ok(None);
        }
        Ok(Some(self.tables.borrow_mut().funcs.insert(
            WamrFunctionRef::Sdk {
                parent_instance: i,
                func_inst,
                // `instance_export_func` funcs don't have a table-slot
                // origin — they're module-level exports.  Only
                // `table_get`-minted Sdk rows carry an origin for the
                // ADR-016 non-null-init reprojection path.
                origin: None,
            },
        )))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_func(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<FuncHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_func \
             requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_memory(
        &self,
        i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        // WAMR's v1.0.0 `wamr-sys` tag has no `wasm_runtime_get_memory`,
        // but every module instance always exposes exactly one default
        // memory reachable through `wasm_runtime_addr_app_to_native`.
        // For adapter-wasm-cm and every guest we ship today the memory
        // export we care about IS that default memory, so returning a
        // handle to it satisfies `instance_export_memory` in the
        // single-memory case.
        //
        // Multi-memory guests would need `wasm_runtime_get_memory` in
        // wamr-sys — ADR-013 Blocker 1 follow-up.
        resources::ensure_thread_env();
        let instance_ptr = {
            let tables = self.tables.borrow();
            let inst = tables.instances.get(i)?;
            inst.inner.get_inner_instance()
        };
        Ok(Some(
            self.tables
                .borrow_mut()
                .memories
                .insert(WamrMemoryRef { instance_ptr }),
        ))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_memory(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<MemoryHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_memory \
             requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_table(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        // v1.1.0 unlock: `wasm_runtime_get_export_table_inst` present.
        // Probe via the same call the per-op re-fetch uses so we
        // return None cleanly when the export is missing.
        resources::ensure_thread_env();
        let name_c = match std::ffi::CString::new(name) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let instance_ptr = {
            let tables = self.tables.borrow();
            tables.instances.get(i)?.inner.get_inner_instance()
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        // SAFETY: extern C call; `tbl` is stack-allocated and written
        // by WAMR when the export is found.
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            return Ok(None);
        }
        // ADR-016 best-effort proxy lookup.  Four proxies per table:
        //   * `_grow` / `_set_funcref` — null-init (i32 == -1) or
        //     same-table src-slot fallback via a runtime branch.
        //   * `_grow_at` / `_set_at` — non-null init sourced from a
        //     same-table src-slot only; used when the caller passes a
        //     `Value::FuncRef(Some(fh))` whose FuncHandle was minted
        //     by `table_get` on THIS table (see
        //     `WamrFunctionRef::Sdk::origin` +
        //     `TableFuncRefOrigin`).
        // Missing proxies aren't an error — they surface later as
        // `HostEngine::table_grow` / `table_set` returning
        // `UnsupportedFeature`.
        let grow_name = format!("__wasmcm_proxy__table_grow__{name}");
        let set_name = format!("__wasmcm_proxy__table_set_funcref__{name}");
        let grow_at_name = format!("__wasmcm_proxy__table_grow_at__{name}");
        let set_at_name = format!("__wasmcm_proxy__table_set_at__{name}");
        let grow_externref_name = format!("__wasmcm_proxy__table_grow_externref__{name}");
        let set_externref_name = format!("__wasmcm_proxy__table_set_externref__{name}");
        let grow_proxy = self.instance_export_func(i, &grow_name).ok().flatten();
        let set_proxy = self.instance_export_func(i, &set_name).ok().flatten();
        let grow_at_proxy = self.instance_export_func(i, &grow_at_name).ok().flatten();
        let set_at_proxy = self.instance_export_func(i, &set_at_name).ok().flatten();
        let grow_externref_proxy = self
            .instance_export_func(i, &grow_externref_name)
            .ok()
            .flatten();
        let set_externref_proxy = self
            .instance_export_func(i, &set_externref_name)
            .ok()
            .flatten();
        let grow_externref_val_name = format!("__wasmcm_proxy__table_grow_externref_val__{name}");
        let set_externref_val_name = format!("__wasmcm_proxy__table_set_externref_val__{name}");
        let grow_externref_val_proxy = self
            .instance_export_func(i, &grow_externref_val_name)
            .ok()
            .flatten();
        let set_externref_val_proxy = self
            .instance_export_func(i, &set_externref_val_name)
            .ok()
            .flatten();

        Ok(Some(self.tables.borrow_mut().tables.insert(WamrTableRef {
            instance_ptr,
            export_name: name.to_string(),
            parent_instance: i,
            grow_proxy,
            set_proxy,
            grow_at_proxy,
            set_at_proxy,
            grow_externref_proxy,
            set_externref_proxy,
            grow_externref_val_proxy,
            set_externref_val_proxy,
        })))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_table(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<TableHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_table requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn instance_export_global(
        &self,
        i: InstanceHandle,
        name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        // v1.1.0 unlock: `wasm_runtime_get_export_global_inst` present.
        resources::ensure_thread_env();
        let name_c = match std::ffi::CString::new(name) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let instance_ptr = {
            let tables = self.tables.borrow();
            tables.instances.get(i)?.inner.get_inner_instance()
        };
        let mut g: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        // SAFETY: extern C call; `g` is stack-allocated and written
        // by WAMR when the export is found.
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut g)
        };
        if !ok {
            return Ok(None);
        }
        Ok(Some(self.tables.borrow_mut().globals.insert(
            WamrGlobalRef {
                instance_ptr,
                export_name: name.to_string(),
            },
        )))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_global(
        &self,
        _i: InstanceHandle,
        _name: &str,
    ) -> Result<Option<GlobalHandle>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance_export_global requires the WAMR SDK.",
        ))
    }

    // -------------------- Functions --------------------

    #[cfg(feature = "wamr")]
    fn func_type_of(&self, f: FuncHandle) -> FuncType {
        // Post-a974887 unlock: `WamrFunctionRef::Sdk` stores the raw
        // `wasm_function_inst_t` directly, so we can call
        // `ffi::reflection::function_type` without needing the SDK's
        // (still-private) `Function::get_inner_function()` accessor.
        //
        // The trait is infallible; on any lookup or reflection failure
        // we return an empty FuncType (matches the historical
        // placeholder-behaviour so callers that grep for empty as a
        // sentinel stay working).
        let empty = FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let tables = self.tables.borrow();
        let entry = match tables.funcs.get(f) {
            Ok(e) => e,
            Err(_) => return empty,
        };
        match entry {
            WamrFunctionRef::Callback { slot } => {
                let slot = *slot as usize;
                drop(tables);
                match self.callback_table.get(slot) {
                    Ok(e) => e.func_type().clone(),
                    Err(_) => empty,
                }
            }
            WamrFunctionRef::Sdk {
                parent_instance,
                func_inst,
                ..
            } => {
                let func_inst = *func_inst;
                let parent = *parent_instance;
                let instance_ptr = match tables.instances.get(parent) {
                    Ok(inst) => inst.inner.get_inner_instance(),
                    Err(_) => return empty,
                };
                drop(tables);
                match ffi::reflection::function_type(func_inst, instance_ptr) {
                    Ok((params, results)) => FuncType {
                        params: params
                            .into_iter()
                            .map(crate::trampoline::valkind_to_valtype)
                            .collect(),
                        results: results
                            .into_iter()
                            .map(crate::trampoline::valkind_to_valtype)
                            .collect(),
                    },
                    Err(_) => empty,
                }
            }
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn func_type_of(&self, _f: FuncHandle) -> FuncType {
        FuncType {
            params: Vec::new(),
            results: Vec::new(),
        }
    }

    #[cfg(feature = "wamr")]
    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Snapshot the discriminant + minimal fields so the borrow is
        // released before either dispatch path executes.
        enum Snap {
            Sdk(
                wasmcm_host_api::InstanceHandle,
                wamr_sys::wasm_function_inst_t,
            ),
            Callback(u32),
        }
        let snap: Snap = {
            let tables = self.tables.borrow();
            match tables.funcs.get(f)? {
                WamrFunctionRef::Sdk {
                    parent_instance,
                    func_inst,
                    ..
                } => Snap::Sdk(*parent_instance, *func_inst),
                WamrFunctionRef::Callback { slot } => Snap::Callback(*slot),
            }
        };
        match snap {
            Snap::Callback(slot) => {
                // Route directly through the engine's callback table.
                // Ext / Async arms receive `&self` as `&dyn HostEngine`.
                self.callback_table.dispatch(slot as usize, self, args)
            }
            Snap::Sdk(parent, func_inst) => {
                resources::ensure_thread_env();
                // Grab the module_inst up-front — needed by the
                // ExternRef arm of the argv-marshal loop to call
                // `wasm_externref_obj2ref`. Also capture the
                // `_initialize` func pointer so we can compare
                // against the target: WAMR auto-called
                // `_initialize` at `wasm_runtime_instantiate` time,
                // and wasi-libc's re-entry guard will trap on a
                // second call. See resources.rs `WamrInstance
                // ::initialize_func` for the design rationale.
                let (module_inst, cached_initialize_func) = {
                    let tables = self.tables.borrow();
                    let inst_ref = tables.instances.get(parent)?;
                    (
                        inst_ref.inner.get_inner_instance(),
                        inst_ref.initialize_func,
                    )
                };
                // A1b Slice 5 fix (2026-09-26): short-circuit the
                // redundant `_initialize` call that
                // wasmcm-runtime's `deferred_reactor_init` fires
                // after WAMR already auto-invoked it. Signature is
                // `func(): void`, so an empty return vec is the
                // correct output shape.
                if !cached_initialize_func.is_null()
                    && func_inst == cached_initialize_func
                {
                    return Ok(Vec::new());
                }
                // Build argv per WAMR's cell convention: each i32/f32
                // param takes 1 u32 cell, i64/f64 takes 2.  argc =
                // total cells consumed by params (NOT arg count).
                let mut argv: Vec<u32> = Vec::new();
                let mut argc_cells: u32 = 0;
                for a in args {
                    match *a {
                        Value::I32(x) => {
                            argv.push(x as u32);
                            argc_cells += 1;
                        }
                        Value::I64(x) => {
                            argv.push((x as u64) as u32);
                            argv.push(((x as u64) >> 32) as u32);
                            argc_cells += 2;
                        }
                        Value::F32(x) => {
                            argv.push(x.to_bits());
                            argc_cells += 1;
                        }
                        Value::F64(x) => {
                            let bits = x.to_bits();
                            argv.push(bits as u32);
                            argv.push((bits >> 32) as u32);
                            argc_cells += 2;
                        }
                        // ExternRef: raw-natives ABI passes externref
                        // slots through as opaque u64 without invoking
                        // `wasm_externref_ref2obj` / `_obj2ref`
                        // conversion.  Empirically verified by
                        // observing `argv[0]` on the return path
                        // holding the exact u64 the trampoline wrote.
                        // Identity marshaling on both sides — the
                        // trampoline arg-decode does the same
                        // (see `wamr_dispatch_trampoline`).  Null
                        // convention: u32::MAX (WAMR's `NULL_REF`
                        // sentinel in non-GC mode) → `ExternRef(None)`.
                        Value::ExternRef(None) => {
                            argv.push(u32::MAX);
                            argc_cells += 1;
                        }
                        Value::ExternRef(Some(obj_u64)) => {
                            // Push low-32 bits — WAMR's argv is
                            // uint32-slotted; the guest sees this as
                            // its externref value.
                            #[allow(clippy::cast_possible_truncation)]
                            argv.push(obj_u64 as u32);
                            argc_cells += 1;
                        }
                        Value::V128(_) | Value::FuncRef(_) => {
                            return Err(unsupported(
                                "v128 / funcref values across the HostEngine boundary are \
                                 not wired for the WAMR backend today (externref IS wired \
                                 as of this landing).",
                            ));
                        }
                    }
                }
                // Re-borrow for result-count metadata.
                let tables = self.tables.borrow();
                // SAFETY: raw C calls; module_inst + func_inst are
                // live for the duration of this call because inst_ref
                // is borrowed from the engine's HandleTable.
                let result_count =
                    unsafe { wamr_sys::wasm_func_get_result_count(func_inst, module_inst) };
                let result_slots = if result_count == 0 {
                    0
                } else {
                    let mut result_type: wamr_sys::wasm_valkind_t = 0;
                    unsafe {
                        wamr_sys::wasm_func_get_result_types(
                            func_inst,
                            module_inst,
                            &mut result_type,
                        );
                    }
                    match u32::from(result_type) {
                        wamr_sys::wasm_valkind_enum_WASM_I64 => 2,
                        wamr_sys::wasm_valkind_enum_WASM_F64 => 2,
                        _ => 1,
                    }
                };
                // Grow argv so [0..result_slots] is a valid write
                // target for WAMR's return marshalling — this is the
                // fix for the SDK v1.0.0 SIGSEGV where 0-arg /
                // i32-result functions had an empty argv Vec whose
                // as_mut_ptr() was dangling.
                let needed = argc_cells.max(result_slots) as usize;
                if argv.len() < needed {
                    argv.resize(needed, 0);
                }
                let exec_env =
                    unsafe { wamr_sys::wasm_runtime_get_exec_env_singleton(module_inst) };
                if exec_env.is_null() {
                    return Err(trap_err(
                        "wasm_runtime_get_exec_env_singleton returned NULL".to_string(),
                    ));
                }
                // Blocker-2: publish the engine pointer to
                // ENGINE_TLS for the duration of `wasm_runtime_call_wasm`
                // so the shared native-symbol trampoline
                // (`wamr_dispatch_trampoline`) can recover it when
                // guest wasm reaches into a `create_host_func`-minted
                // native import.  Save-and-restore so nested calls
                // work correctly.
                let prev_engine =
                    crate::trampoline::ENGINE_TLS.with(|e| e.replace(self as *const WamrEngine));
                let ok = unsafe {
                    wamr_sys::wasm_runtime_call_wasm(
                        exec_env,
                        func_inst,
                        argc_cells,
                        argv.as_mut_ptr(),
                    )
                };
                crate::trampoline::ENGINE_TLS.with(|e| e.set(prev_engine));
                if !ok {
                    let exc_ptr = unsafe { wamr_sys::wasm_runtime_get_exception(module_inst) };
                    let exc = if exc_ptr.is_null() {
                        "<no exception message>".to_string()
                    } else {
                        // SAFETY: WAMR guarantees a NUL-terminated
                        // string when non-null.
                        unsafe { std::ffi::CStr::from_ptr(exc_ptr) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    // Slice-9-extension (2026-09-27): WAMR's
                    // libc-wasi `wasi_proc_exit` sets the exception
                    // string to "wasi proc exit" and stashes the
                    // caller-supplied exit code on the wasi_ctx.
                    // Detect this specific exception, read the code
                    // via `wasm_runtime_get_wasi_exit_code`, and
                    // encode it in a distinctive tag string that
                    // the outer wasmos-runtime-wamr-cm SDK
                    // recognises and re-maps to
                    // `RuntimeError::WasiExit(code)`. Avoids adding
                    // an upstream `Error::WasiExit` variant to
                    // `wasmcm_host_api::Error` (which would ripple
                    // through every HostEngine consumer).
                    if exc.contains("wasi proc exit") {
                        let code =
                            unsafe { wamr_sys::wasm_runtime_get_wasi_exit_code(module_inst) };
                        return Err(trap_err(format!(
                            "wasmos-wamr-cm:wasi-exit:{code}"
                        )));
                    }
                    // Slice 5 diagnostic (2026-09-26): dump the
                    // wasm-level call stack to stderr on trap.
                    // Gated behind an env var so the trace only
                    // fires when consumers ask; the underlying
                    // WAMR feature (`WAMR_BUILD_DUMP_CALL_STACK=1`)
                    // is always on with the `wamr` cargo feature.
                    if std::env::var("WASMOS_WAMR_DUMP_CALL_STACK").is_ok() {
                        unsafe {
                            wamr_sys::wasm_runtime_dump_call_stack(exec_env);
                        }
                    }
                    return Err(trap_err(format!("wasm_runtime_call_wasm: {exc}")));
                }
                drop(tables);
                if result_count == 0 {
                    return Ok(Vec::new());
                }
                // Decode the return value from argv[0..result_slots].
                let mut result_type: wamr_sys::wasm_valkind_t = 0;
                {
                    let tables = self.tables.borrow();
                    let inst_ref = tables.instances.get(parent)?;
                    let module_inst = inst_ref.inner.get_inner_instance();
                    unsafe {
                        wamr_sys::wasm_func_get_result_types(
                            func_inst,
                            module_inst,
                            &mut result_type,
                        );
                    }
                }
                let out = match u32::from(result_type) {
                    wamr_sys::wasm_valkind_enum_WASM_I64 => {
                        let lo = u64::from(argv[0]);
                        let hi = u64::from(argv[1]);
                        Value::I64(((hi << 32) | lo) as i64)
                    }
                    wamr_sys::wasm_valkind_enum_WASM_F32 => Value::F32(f32::from_bits(argv[0])),
                    wamr_sys::wasm_valkind_enum_WASM_F64 => {
                        let lo = u64::from(argv[0]);
                        let hi = u64::from(argv[1]);
                        Value::F64(f64::from_bits((hi << 32) | lo))
                    }
                    // WAMR non-GC: externref kind = 128.  Result cell
                    // holds the raw externref u32 (identity
                    // marshaling — see the arg-encode block above for
                    // why we don't call ref2obj here).  u32::MAX =
                    // NULL_REF sentinel → `ExternRef(None)`.
                    128 => {
                        let raw = argv[0];
                        if raw == u32::MAX {
                            Value::ExternRef(None)
                        } else {
                            Value::ExternRef(Some(u64::from(raw)))
                        }
                    }
                    // Default (including WASM_I32 = 0): treat as i32.
                    _ => Value::I32(argv[0] as i32),
                };
                Ok(vec![out])
            }
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn call(&self, f: FuncHandle, args: &[Value]) -> Result<Vec<Value>, Error> {
        // Under the default build the funcs table only holds the
        // Callback arm (Sdk is feature-gated out). Dispatch through
        // the callback table.
        let slot = {
            let tables = self.tables.borrow();
            match tables.funcs.get(f)? {
                WamrFunctionRef::Callback { slot } => *slot,
            }
        };
        self.callback_table.dispatch(slot as usize, self, args)
    }

    fn create_host_func(
        &self,
        ty: FuncType,
        callback: HostFuncCallback,
    ) -> Result<FuncHandle, Error> {
        // ADR-013 Blocker-2 (create-side): reserve a pool slot, stash
        // the closure in `callback_table`, mint a
        // `WamrFunctionRef::Callback` in the funcs table. `call`
        // dispatches directly through `callback_table` — the WAMR-
        // native trampoline path activates once `instantiate` learns
        // to link `ExternBinding::Func` / `ExternBinding::CoreFunc`
        // through the pool (`ffi::native::register_native_symbol_pool`
        // + `wasm_runtime_get_function_attachment`; scaffolded in
        // `WamrEngine::init_callback_pool`).
        self.install_callback_slot(CallbackEntry::Narrow { ty, cb: callback })
    }

    fn create_host_func_ext(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackExt,
    ) -> Result<FuncHandle, Error> {
        // Widened surface uses the same pool machinery; only the
        // `CallbackEntry` arm differs. `call` passes `&self` as the
        // `&dyn HostEngine` the closure expects.
        self.install_callback_slot(CallbackEntry::Ext { ty, cb: callback })
    }

    fn create_host_func_async(
        &self,
        ty: FuncType,
        callback: HostFuncCallbackAsync,
    ) -> Result<FuncHandle, Error> {
        // Async surface is byte-identical to Ext per-call; a distinct
        // arm is stored for introspection only. WAMR v1.0.0 has no
        // fiber support, so async callbacks MUST behave synchronously
        // here — a follow-up may either require the callback to block
        // internally or restructure canon-lower to yield outside the
        // WAMR call.
        self.install_callback_slot(CallbackEntry::Async { ty, cb: callback })
    }

    // -------------------- Memory --------------------

    fn memory_type_of(&self, _m: MemoryHandle) -> MemoryType {
        // Blocker 1 — no SDK surface today.
        MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }
    }

    #[cfg(feature = "wamr")]
    fn memory_size_pages(&self, m: MemoryHandle) -> u64 {
        // Trait return is `u64` with no error channel; collapse any
        // FFI-side failure to 0 (matches "no memory means zero pages"
        // per the WASM spec convention).  Rich diagnostic still available
        // through `ffi::memory_size_pages` for callers that want it.
        let instance_ptr = {
            let tables = self.tables.borrow();
            let Ok(mr) = tables.memories.get(m) else {
                return 0;
            };
            mr.instance_ptr
        };
        ffi::memory_size_pages(instance_ptr).unwrap_or(0)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_size_pages(&self, _m: MemoryHandle) -> u64 {
        0
    }

    #[cfg(feature = "wamr")]
    fn memory_grow(&self, m: MemoryHandle, delta_pages: u64) -> Result<u64, Error> {
        // v1.1.0 unlock: `wasm_runtime_enlarge_memory(inst, delta)`
        // present.  ADR-014 trait doc says memory_grow returns the size
        // BEFORE growth.  WAMR doesn't return that on the grow call
        // itself, but the address-range trick from `ffi::memory_size_pages`
        // gives us the real previous-page-count via public API — snapshot
        // it, grow, return the snapshot.
        resources::ensure_thread_env();
        let tables = self.tables.borrow();
        let mr = tables.memories.get(m)?;
        let instance_ptr = mr.instance_ptr;
        drop(tables);
        let prev_pages = ffi::memory_size_pages(instance_ptr).unwrap_or(0);
        // SAFETY: extern C; instance_ptr is live for the duration.
        let ok = unsafe { wamr_sys::wasm_runtime_enlarge_memory(instance_ptr, delta_pages) };
        if !ok {
            return Err(Error::Trap(TrapCode::Other(
                "wasm_runtime_enlarge_memory returned false".to_string(),
            )));
        }
        Ok(prev_pages)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_grow(&self, _m: MemoryHandle, _delta_pages: u64) -> Result<u64, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory_grow requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn memory_read(&self, m: MemoryHandle, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let tables = self.tables.borrow();
        let mr = tables.memories.get(m)?;
        ffi::memory_read(mr.instance_ptr, offset, length).map_err(ffi_to_engine_err)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_read(&self, _m: MemoryHandle, _offset: u64, _length: u64) -> Result<Vec<u8>, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory_read requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn memory_write(&self, m: MemoryHandle, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let tables = self.tables.borrow();
        let mr = tables.memories.get(m)?;
        ffi::memory_write(mr.instance_ptr, offset, bytes).map_err(ffi_to_engine_err)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_write(&self, _m: MemoryHandle, _offset: u64, _bytes: &[u8]) -> Result<(), Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory_write requires the WAMR SDK.",
        ))
    }

    fn memory_read_u8(&self, m: MemoryHandle, offset: u64) -> Result<u8, Error> {
        Ok(self.memory_read(m, offset, 1)?[0])
    }
    fn memory_read_u16(&self, m: MemoryHandle, offset: u64) -> Result<u16, Error> {
        let b = self.memory_read(m, offset, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn memory_read_u32(&self, m: MemoryHandle, offset: u64) -> Result<u32, Error> {
        let b = self.memory_read(m, offset, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn memory_read_u64(&self, m: MemoryHandle, offset: u64) -> Result<u64, Error> {
        let b = self.memory_read(m, offset, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn memory_read_f32(&self, m: MemoryHandle, offset: u64) -> Result<f32, Error> {
        Ok(f32::from_bits(self.memory_read_u32(m, offset)?))
    }
    fn memory_read_f64(&self, m: MemoryHandle, offset: u64) -> Result<f64, Error> {
        Ok(f64::from_bits(self.memory_read_u64(m, offset)?))
    }

    fn memory_write_u8(&self, m: MemoryHandle, offset: u64, v: u8) -> Result<(), Error> {
        self.memory_write(m, offset, &[v])
    }
    fn memory_write_u16(&self, m: MemoryHandle, offset: u64, v: u16) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u32(&self, m: MemoryHandle, offset: u64, v: u32) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_u64(&self, m: MemoryHandle, offset: u64, v: u64) -> Result<(), Error> {
        self.memory_write(m, offset, &v.to_le_bytes())
    }
    fn memory_write_f32(&self, m: MemoryHandle, offset: u64, v: f32) -> Result<(), Error> {
        self.memory_write_u32(m, offset, v.to_bits())
    }
    fn memory_write_f64(&self, m: MemoryHandle, offset: u64, v: f64) -> Result<(), Error> {
        self.memory_write_u64(m, offset, v.to_bits())
    }

    // -------------------- Tables --------------------

    #[cfg(feature = "wamr")]
    fn table_type_of(&self, t: TableHandle) -> TableType {
        // v1.1.0 unlock: re-fetch the wasm_table_inst_t via the
        // stored export name; read `elem_kind` + `cur_size` + `max_size`.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.tables.get(t) else {
                return TableType {
                    element: ValType::FuncRef,
                    min: 0,
                    max: None,
                };
            };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return TableType {
                    element: ValType::FuncRef,
                    min: 0,
                    max: None,
                };
            };
            (r.instance_ptr, c)
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        // SAFETY: extern C; instance_ptr live via HandleTable row.
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            return TableType {
                element: ValType::FuncRef,
                min: 0,
                max: None,
            };
        }
        let element = match u32::from(tbl.elem_kind) {
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => ValType::FuncRef,
            k if k == 128 => ValType::ExternRef,
            _ => ValType::FuncRef,
        };
        let max = if tbl.max_size == u32::MAX {
            None
        } else {
            Some(tbl.max_size)
        };
        TableType {
            element,
            min: tbl.cur_size,
            max,
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_type_of(&self, _t: TableHandle) -> TableType {
        TableType {
            element: ValType::FuncRef,
            min: 0,
            max: None,
        }
    }

    #[cfg(feature = "wamr")]
    fn table_size(&self, t: TableHandle) -> u32 {
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.tables.get(t) else {
                return 0;
            };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return 0;
            };
            (r.instance_ptr, c)
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            0
        } else {
            tbl.cur_size
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_size(&self, _t: TableHandle) -> u32 {
        0
    }

    #[cfg(feature = "wamr")]
    fn table_grow(&self, t: TableHandle, delta: u32, init: Value) -> Result<u32, Error> {
        // ADR-016 routing.  Two proxy paths for grow:
        //
        //   * null init OR non-null init sourced from the same table
        //     (via TableFuncRefOrigin from `table_get`) → the null path
        //     goes through `_grow` with the `-1` sentinel; the same-
        //     table non-null path goes through `_grow_at` with
        //     `src_slot = origin.source_index`.
        //
        //   * Non-null init sourced from a DIFFERENT table, or from
        //     `instance_export_func` (no origin) → refuse: the raw-
        //     natives ABI has no channel to reproject a FuncHandle
        //     that isn't in the target table's namespace already.
        let (
            grow_proxy,
            grow_at_proxy,
            grow_externref_proxy,
            grow_externref_val_proxy,
            target_table,
            export_name,
        ) = {
            let tables = self.tables.borrow();
            let tr = tables.tables.get(t)?;
            (
                tr.grow_proxy,
                tr.grow_at_proxy,
                tr.grow_externref_proxy,
                tr.grow_externref_val_proxy,
                t,
                tr.export_name.clone(),
            )
        };
        // Decide which proxy + args based on the init value.
        enum Route {
            NullOrSameTable { proxy: FuncHandle, init_arg: i32 },
            SameTableAt { proxy: FuncHandle, src_slot: u32 },
            ExternrefNull { proxy: FuncHandle },
            ExternrefVal { proxy: FuncHandle, value: Value },
        }
        let route = match init {
            Value::FuncRef(None) => {
                let Some(proxy) = grow_proxy else {
                    return Err(unsupported(&format!(
                        "table_grow is a WAMR-DESIGN limitation.  The guest does not \
                         export the ADR-016 proxy \
                         `__wasmcm_proxy__table_grow__{export_name}` — apply \
                         `inject_wamr_proxies(bytes)` before `WamrEngine::compile` or add \
                         the export by hand.  See ADR-016 and \
                         ffi::upstream_status::TABLE_GROW.",
                    )));
                };
                Route::NullOrSameTable {
                    proxy,
                    init_arg: proxy_inject::NULL_FUNCREF_SENTINEL,
                }
            }
            Value::FuncRef(Some(fh)) => {
                // Inspect the FuncHandle's origin.
                let origin = {
                    let tables = self.tables.borrow();
                    match tables.funcs.get(fh)? {
                        WamrFunctionRef::Sdk { origin, .. } => *origin,
                        WamrFunctionRef::Callback { .. } => None,
                    }
                };
                match origin {
                    Some(origin) if origin.source_table == target_table => {
                        let Some(proxy) = grow_at_proxy else {
                            return Err(unsupported(&format!(
                                "table_grow with non-null init needs the ADR-016 \
                                 `__wasmcm_proxy__table_grow_at__{export_name}` proxy — \
                                 apply `inject_wamr_proxies(bytes)` before \
                                 `WamrEngine::compile` (proxy quartet added post-a77088c).",
                            )));
                        };
                        Route::SameTableAt {
                            proxy,
                            src_slot: origin.source_index,
                        }
                    }
                    _ => {
                        return Err(unsupported(
                            "table_grow with a non-null FuncRef init requires the \
                             FuncHandle to originate from `table_get` on the SAME table — \
                             cross-table + create_host_func-minted FuncHandles have no \
                             guest-visible src_slot the ADR-016 `_grow_at_` proxy can \
                             reference.  See ADR-016 §6.",
                        ));
                    }
                }
            }
            Value::ExternRef(None) => {
                let Some(proxy) = grow_externref_proxy else {
                    return Err(unsupported(&format!(
                        "table_grow with a null externref init needs the ADR-016 \
                         `__wasmcm_proxy__table_grow_externref__{export_name}` proxy — \
                         apply `inject_wamr_proxies(bytes)` before `WamrEngine::compile` \
                         (proxy pair added for externref-typed tables post-db27a19).",
                    )));
                };
                Route::ExternrefNull { proxy }
            }
            Value::ExternRef(Some(_)) => {
                let Some(proxy) = grow_externref_val_proxy else {
                    return Err(unsupported(&format!(
                        "table_grow with a non-null externref init needs the ADR-016 \
                         `__wasmcm_proxy__table_grow_externref_val__{export_name}` proxy \
                         — apply `inject_wamr_proxies(bytes)` before \
                         `WamrEngine::compile` (val-proxy pair added post-dced49d).",
                    )));
                };
                Route::ExternrefVal { proxy, value: init }
            }
            other => {
                return Err(Error::Invalid(format!(
                    "table_grow init must be a FuncRef or ExternRef value; got {other:?}"
                )));
            }
        };
        let delta_arg = Value::I32(delta as i32);
        let (proxy, args): (FuncHandle, Vec<Value>) = match route {
            Route::NullOrSameTable { proxy, init_arg } => {
                (proxy, vec![delta_arg, Value::I32(init_arg)])
            }
            Route::SameTableAt { proxy, src_slot } => {
                (proxy, vec![delta_arg, Value::I32(src_slot as i32)])
            }
            Route::ExternrefNull { proxy } => (proxy, vec![delta_arg]),
            Route::ExternrefVal { proxy, value } => (proxy, vec![delta_arg, value]),
        };
        let results = self.call(proxy, &args)?;
        match results.as_slice() {
            [Value::I32(prev)] => {
                if *prev < 0 {
                    Err(Error::Trap(TrapCode::Other(
                        "ADR-016 table.grow proxy returned -1 (WASM table.grow refused)"
                            .to_string(),
                    )))
                } else {
                    Ok(*prev as u32)
                }
            }
            other => Err(Error::Invalid(format!(
                "ADR-016 table.grow proxy returned unexpected result shape: {other:?}"
            ))),
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_grow(&self, _t: TableHandle, _delta: u32, _init: Value) -> Result<u32, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; table_grow requires the WAMR SDK \
             plus (per ADR-016) a guest-exported `__wasmcm_proxy__table_grow__<name>` \
             function.  See docs/wamr-table-mutation-upstream-gap.md and \
             ffi::upstream_status::TABLE_GROW.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn table_get(&self, t: TableHandle, index: u32) -> Result<Value, Error> {
        // v1.1.0 unlock: `wasm_table_get_func_inst` present.  Returns
        // only funcref values; non-funcref (externref, etc.) element
        // kinds still need a generalized `wasm_runtime_get_table_elem`
        // upstream.
        let (instance_ptr, name_c, parent_instance) = {
            let tables = self.tables.borrow();
            let r = tables.tables.get(t)?;
            let c = std::ffi::CString::new(r.export_name.as_bytes())
                .map_err(|e| Error::Invalid(format!("table export name: {e}")))?;
            (r.instance_ptr, c, r.parent_instance)
        };
        let mut tbl: wamr_sys::wasm_table_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_table_inst(instance_ptr, name_c.as_ptr(), &mut tbl)
        };
        if !ok {
            return Err(Error::InvalidHandle);
        }
        if index >= tbl.cur_size {
            return Err(Error::Invalid(format!(
                "table_get: index {index} out of range (cur_size={})",
                tbl.cur_size,
            )));
        }
        match u32::from(tbl.elem_kind) {
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => {
                // Workaround for WAMR upstream bug: `table.grow` with
                // `ref.null func` init sign-extends `POP_I32()` (int32
                // = -1) into the uintptr_t `table_elem_type_t` slot,
                // producing u64::MAX (0xFFFFFFFF_FFFFFFFF) instead of
                // the intended 0x00000000_FFFFFFFF NULL_REF value.
                // WAMR's own `wasm_table_get_func_inst` then compares
                // that u64 to `NULL_REF` (a u32 literal → 0x00000000_
                // FFFFFFFF after promotion), mismatches, falls through
                // to `bh_assert(func_idx < function_count)` — which
                // aborts in Debug builds and silently returns garbage
                // in Release.  Pre-check the raw slot for either the
                // spec-correct NULL_REF pattern or the buggy sign-
                // extended one and short-circuit to
                // `Value::FuncRef(None)` before invoking WAMR's C
                // accessor.  See `docs/wamr-table-grow-null-init-bug.md`
                // for the full analysis + minimal repro + suggested
                // upstream fix (`init_val = (uint32)POP_I32()` in
                // `wasm_interp_classic.c::WASM_OP_TABLE_GROW`).
                if !tbl.elems.is_null() {
                    // SAFETY: table_elem_type_t on 64-bit is uintptr_t;
                    // `tbl.elems` was populated by WAMR's
                    // `wasm_runtime_get_export_table_inst` above and is
                    // valid for `tbl.cur_size` slots.  `index` is
                    // bounds-checked earlier in this function.
                    let elems_u64 = tbl.elems.cast::<u64>();
                    let raw = unsafe { *elems_u64.add(index as usize) };
                    const NULL_REF_U32: u64 = 0xFFFF_FFFF;
                    if raw == NULL_REF_U32 || raw == u64::MAX {
                        return Ok(Value::FuncRef(None));
                    }
                }
                let f = unsafe { wamr_sys::wasm_table_get_func_inst(instance_ptr, &tbl, index) };
                if f.is_null() {
                    Ok(Value::FuncRef(None))
                } else {
                    // Materialise the raw `wasm_function_inst_t` as a
                    // fresh `WamrFunctionRef::Sdk` row.  The parent
                    // instance was captured in the WamrTableRef at
                    // instance_export_table time; `HostEngine::call`
                    // re-borrows it via the InstanceHandle at dispatch.
                    let fh = self.tables.borrow_mut().funcs.insert(WamrFunctionRef::Sdk {
                        parent_instance,
                        func_inst: f,
                        // Preserve provenance so a later
                        // `HostEngine::table_grow(t, delta,
                        // Value::FuncRef(Some(fh)))` /
                        // `table_set(t, dst, Some(fh))` on THIS
                        // table can reproject via the ADR-016
                        // `_grow_at_` / `_set_at_` proxies with
                        // `src_slot = index`.  Cross-table use
                        // still refuses per ADR-016 §6.
                        origin: Some(resources::TableFuncRefOrigin {
                            source_table: t,
                            source_index: index,
                        }),
                    });
                    Ok(Value::FuncRef(Some(fh)))
                }
            }
            k if k == 128 => {
                // Externref table — direct-struct workaround for the
                // missing upstream `wasm_runtime_get_table_elem` (see
                // ffi::upstream_status::TABLE_GET).  Slot layout:
                // `uintptr_t` where the low 32 bits are the WAMR-
                // managed externref idx.  Different marshaling than
                // raw-natives (which passes externref identity per
                // the trampoline empirical results): `table.grow $t`
                // + `table.set $t` in a proxy body pass through
                // `wasm_runtime_call_wasm`, which DOES do the
                // obj2ref conversion on host-supplied externref args
                // before the guest observes them.  Reversing with
                // `wasm_externref_ref2obj` here restores the original
                // host-supplied u64 slot id for round-trip identity.
                if tbl.elems.is_null() {
                    return Ok(Value::ExternRef(None));
                }
                // SAFETY: tbl.elems is a uintptr_t[] valid for
                // `tbl.cur_size` slots; index bounds-checked above.
                let elems_u64 = tbl.elems.cast::<u64>();
                let raw = unsafe { *elems_u64.add(index as usize) };
                let externref_idx = raw as u32;
                if externref_idx == u32::MAX {
                    return Ok(Value::ExternRef(None));
                }
                let mut obj_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
                // SAFETY: extern C; ref2obj is process-global.
                let ok =
                    unsafe { wamr_sys::wasm_externref_ref2obj(externref_idx, &raw mut obj_ptr) };
                if !ok || obj_ptr.is_null() {
                    Ok(Value::ExternRef(None))
                } else {
                    Ok(Value::ExternRef(Some(obj_ptr as u64)))
                }
            }
            _ => Err(unsupported(
                "table_get: element kind other than funcref / externref is not wired — \
                 GC ref types would need generalized upstream accessors that don't \
                 exist yet.  See ffi::upstream_status::TABLE_GET.",
            )),
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn table_get(&self, _t: TableHandle, _index: u32) -> Result<Value, Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; table_get requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn table_set(&self, t: TableHandle, index: u32, v: Value) -> Result<(), Error> {
        // ADR-016 routing — mirror of table_grow.  Same-table
        // reprojection path uses `_set_at_`; null path uses
        // `_set_funcref_` with the `-1` sentinel.
        let (
            set_proxy,
            set_at_proxy,
            set_externref_proxy,
            set_externref_val_proxy,
            target_table,
            export_name,
        ) = {
            let tables = self.tables.borrow();
            let tr = tables.tables.get(t)?;
            (
                tr.set_proxy,
                tr.set_at_proxy,
                tr.set_externref_proxy,
                tr.set_externref_val_proxy,
                t,
                tr.export_name.clone(),
            )
        };
        enum Route {
            NullOrSameTable { proxy: FuncHandle, value_arg: i32 },
            SameTableAt { proxy: FuncHandle, src_slot: u32 },
            ExternrefNull { proxy: FuncHandle },
            ExternrefVal { proxy: FuncHandle, value: Value },
        }
        let route = match v {
            Value::FuncRef(None) => {
                let Some(proxy) = set_proxy else {
                    return Err(unsupported(&format!(
                        "table_set is a WAMR-DESIGN limitation.  The guest does not \
                         export the ADR-016 proxy \
                         `__wasmcm_proxy__table_set_funcref__{export_name}` — apply \
                         `inject_wamr_proxies(bytes)` before `WamrEngine::compile` or \
                         add the export by hand.  See ADR-016 and \
                         ffi::upstream_status::TABLE_SET.",
                    )));
                };
                Route::NullOrSameTable {
                    proxy,
                    value_arg: proxy_inject::NULL_FUNCREF_SENTINEL,
                }
            }
            Value::FuncRef(Some(fh)) => {
                let origin = {
                    let tables = self.tables.borrow();
                    match tables.funcs.get(fh)? {
                        WamrFunctionRef::Sdk { origin, .. } => *origin,
                        WamrFunctionRef::Callback { .. } => None,
                    }
                };
                match origin {
                    Some(origin) if origin.source_table == target_table => {
                        let Some(proxy) = set_at_proxy else {
                            return Err(unsupported(&format!(
                                "table_set with non-null value needs the ADR-016 \
                                 `__wasmcm_proxy__table_set_at__{export_name}` proxy — \
                                 apply `inject_wamr_proxies(bytes)` before \
                                 `WamrEngine::compile` (proxy quartet added post-a77088c).",
                            )));
                        };
                        Route::SameTableAt {
                            proxy,
                            src_slot: origin.source_index,
                        }
                    }
                    _ => {
                        return Err(unsupported(
                            "table_set with a non-null FuncRef value requires the \
                             FuncHandle to originate from `table_get` on the SAME table — \
                             cross-table + create_host_func-minted FuncHandles have no \
                             guest-visible src_slot the ADR-016 `_set_at_` proxy can \
                             reference.  See ADR-016 §6.",
                        ));
                    }
                }
            }
            Value::ExternRef(None) => {
                let Some(proxy) = set_externref_proxy else {
                    return Err(unsupported(&format!(
                        "table_set with a null externref value needs the ADR-016 \
                         `__wasmcm_proxy__table_set_externref__{export_name}` proxy — \
                         apply `inject_wamr_proxies(bytes)` before `WamrEngine::compile` \
                         (proxy pair added for externref-typed tables post-db27a19).",
                    )));
                };
                Route::ExternrefNull { proxy }
            }
            Value::ExternRef(Some(_)) => {
                let Some(proxy) = set_externref_val_proxy else {
                    return Err(unsupported(&format!(
                        "table_set with a non-null externref value needs the ADR-016 \
                         `__wasmcm_proxy__table_set_externref_val__{export_name}` proxy \
                         — apply `inject_wamr_proxies(bytes)` before \
                         `WamrEngine::compile` (val-proxy pair added post-dced49d).",
                    )));
                };
                Route::ExternrefVal { proxy, value: v }
            }
            other => {
                return Err(Error::Invalid(format!(
                    "table_set value must be a FuncRef or ExternRef; got {other:?}"
                )));
            }
        };
        let index_arg = Value::I32(index as i32);
        let (proxy, args): (FuncHandle, Vec<Value>) = match route {
            Route::NullOrSameTable { proxy, value_arg } => {
                (proxy, vec![index_arg, Value::I32(value_arg)])
            }
            Route::SameTableAt { proxy, src_slot } => {
                (proxy, vec![index_arg, Value::I32(src_slot as i32)])
            }
            Route::ExternrefNull { proxy } => (proxy, vec![index_arg]),
            Route::ExternrefVal { proxy, value } => (proxy, vec![index_arg, value]),
        };
        let results = self.call(proxy, &args)?;
        if !results.is_empty() {
            return Err(Error::Invalid(format!(
                "ADR-016 table.set proxy returned unexpected result: {results:?}"
            )));
        }
        Ok(())
    }

    #[cfg(not(feature = "wamr"))]
    fn table_set(&self, _t: TableHandle, _index: u32, _v: Value) -> Result<(), Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; table_set requires the WAMR SDK \
             plus (per ADR-016) a guest-exported \
             `__wasmcm_proxy__table_set_funcref__<name>` function.  See \
             docs/wamr-table-mutation-upstream-gap.md and \
             ffi::upstream_status::TABLE_SET.",
        ))
    }

    // -------------------- Globals --------------------

    #[cfg(feature = "wamr")]
    fn global_type_of(&self, g: GlobalHandle) -> GlobalType {
        // v1.1.0 unlock: read the exported global's kind + mutability
        // via `wasm_runtime_get_export_global_inst` on demand.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.globals.get(g) else {
                return GlobalType {
                    content: ValType::I32,
                    mutable: false,
                };
            };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return GlobalType {
                    content: ValType::I32,
                    mutable: false,
                };
            };
            (r.instance_ptr, c)
        };
        let mut gi: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut gi)
        };
        if !ok {
            return GlobalType {
                content: ValType::I32,
                mutable: false,
            };
        }
        let content = match u32::from(gi.kind) {
            wamr_sys::wasm_valkind_enum_WASM_I64 => ValType::I64,
            wamr_sys::wasm_valkind_enum_WASM_F32 => ValType::F32,
            wamr_sys::wasm_valkind_enum_WASM_F64 => ValType::F64,
            4 => ValType::V128,
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => ValType::FuncRef,
            k if k == 128 => ValType::ExternRef,
            _ => ValType::I32,
        };
        GlobalType {
            content,
            mutable: gi.is_mutable,
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn global_type_of(&self, _g: GlobalHandle) -> GlobalType {
        GlobalType {
            content: ValType::I32,
            mutable: false,
        }
    }

    #[cfg(feature = "wamr")]
    fn global_get(&self, g: GlobalHandle) -> Value {
        // v1.1.0 unlock: read `global_data` through the pointer WAMR
        // hands out.  For i32/i64/f32/f64 this is a plain reinterpret;
        // v128 / funcref / externref use larger reads not wired today.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let Ok(r) = tables.globals.get(g) else {
                return Value::I32(0);
            };
            let Ok(c) = std::ffi::CString::new(r.export_name.as_bytes()) else {
                return Value::I32(0);
            };
            (r.instance_ptr, c)
        };
        let mut gi: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut gi)
        };
        if !ok || gi.global_data.is_null() {
            return Value::I32(0);
        }
        // SAFETY: WAMR guarantees `global_data` points at a live
        // slot sized appropriately for `kind`.
        unsafe {
            match u32::from(gi.kind) {
                wamr_sys::wasm_valkind_enum_WASM_I64 => Value::I64(*(gi.global_data as *const i64)),
                wamr_sys::wasm_valkind_enum_WASM_F32 => Value::F32(*(gi.global_data as *const f32)),
                wamr_sys::wasm_valkind_enum_WASM_F64 => Value::F64(*(gi.global_data as *const f64)),
                _ => Value::I32(*(gi.global_data as *const i32)),
            }
        }
    }

    #[cfg(not(feature = "wamr"))]
    fn global_get(&self, _g: GlobalHandle) -> Value {
        Value::I32(0)
    }

    #[cfg(feature = "wamr")]
    fn global_set(&self, g: GlobalHandle, v: Value) -> Result<(), Error> {
        // v1.1.0 unlock: same lookup as global_get, then a direct
        // write to `global_data`.  WAMR does NOT expose a
        // `wasm_global_set` helper at any version — the intended
        // embedder path IS direct-struct mutation via `global_data`.
        let (instance_ptr, name_c) = {
            let tables = self.tables.borrow();
            let r = tables.globals.get(g)?;
            let c = std::ffi::CString::new(r.export_name.as_bytes())
                .map_err(|e| Error::Invalid(format!("global export name: {e}")))?;
            (r.instance_ptr, c)
        };
        let mut gi: wamr_sys::wasm_global_inst_t = unsafe { core::mem::zeroed() };
        let ok = unsafe {
            wamr_sys::wasm_runtime_get_export_global_inst(instance_ptr, name_c.as_ptr(), &mut gi)
        };
        if !ok || gi.global_data.is_null() {
            return Err(Error::InvalidHandle);
        }
        if !gi.is_mutable {
            return Err(Error::Invalid("global_set: immutable global".to_string()));
        }
        // SAFETY: write matches the declared kind.
        unsafe {
            match (u32::from(gi.kind), v) {
                (wamr_sys::wasm_valkind_enum_WASM_I64, Value::I64(x)) => {
                    *(gi.global_data as *mut i64) = x;
                }
                (wamr_sys::wasm_valkind_enum_WASM_F32, Value::F32(x)) => {
                    *(gi.global_data as *mut f32) = x;
                }
                (wamr_sys::wasm_valkind_enum_WASM_F64, Value::F64(x)) => {
                    *(gi.global_data as *mut f64) = x;
                }
                (k, Value::I32(x))
                    if k != wamr_sys::wasm_valkind_enum_WASM_I64
                        && k != wamr_sys::wasm_valkind_enum_WASM_F32
                        && k != wamr_sys::wasm_valkind_enum_WASM_F64 =>
                {
                    *(gi.global_data as *mut i32) = x;
                }
                (k, v) => {
                    return Err(unsupported(&format!(
                        "global_set: kind={k} value={v:?} — only i32/i64/f32/f64 wired"
                    )));
                }
            }
        }
        Ok(())
    }

    #[cfg(not(feature = "wamr"))]
    fn global_set(&self, _g: GlobalHandle, _v: Value) -> Result<(), Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; global_set requires the WAMR SDK.",
        ))
    }
}

// ---------------------------------------------------------------------------
// Drop — unregister every native-symbol batch this engine handed to
// WAMR so the process-global native-symbol table can reclaim the
// entries.  Without this, engines created / dropped repeatedly (as
// happens in the test suite) accumulate stale (module_name, symbols_ptr)
// registrations, each of which pins a `RegisteredNativesBatch` worth of
// heap and blocks future engines from registering under overlapping
// symbols.  See `RegisteredNativesBatch` above for the ownership story.
// ---------------------------------------------------------------------------

#[cfg(feature = "wamr")]
impl Drop for WamrEngine {
    fn drop(&mut self) {
        // Take the whole vector out so we own each batch mutably for the
        // unregister call (WAMR's API wants a mutable NativeSymbol ptr
        // even though it doesn't write through it).
        let batches = self.registered_natives.get_mut();
        for batch in batches.drain(..) {
            // SAFETY: `module_name` and `symbols` are still alive
            // through the batch value we hold; both pointers are the
            // exact ones handed to `wasm_runtime_register_natives_raw`
            // in `instantiate` (WAMR looks up by pointer equality).
            // A false return means WAMR already dropped the entry
            // (e.g. runtime shut down out-of-order); we can't do
            // anything about it — best-effort cleanup is the point.
            let module_name_ptr = batch.module_name.as_ptr();
            // Reconstruct a mutable slice view without moving the Box.
            let mut symbols = batch.symbols;
            let _ = unsafe {
                wamr_sys::wasm_runtime_unregister_natives(module_name_ptr, symbols.as_mut_ptr())
            };
            // `symbols`, `batch.symbol_names`, `batch.signatures`, and
            // `batch.module_name` drop here — after WAMR has released
            // its references.
        }
    }
}
