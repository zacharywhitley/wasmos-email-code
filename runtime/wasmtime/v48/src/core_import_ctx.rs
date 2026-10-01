//! ADR-0029 §Phase 6.13 — wasmtime v48's `CoreImportCtxImpl`
//! adapter.
//!
//! Wraps a `wasmtime::Caller<'_, T>` so a `CoreImportFn` handler
//! can reach into guest-exported memory via the wasmos-side
//! `CoreImportContext` surface. Guest-exports-memory (as opposed
//! to host-imports-memory via
//! [`wasmos_runtime_api::SharedMemoryImports`]) is the standard
//! wasm pattern — every wasm-bindgen guest, every WASI module,
//! every wit-bindgen output exports memory. See the recon at
//! `docs/design/runtime-abstraction/phase-6-9-tvm-wasm-recon.md`
//! §"Discovered blocker on migration attempt" for why this
//! surface exists.

use wasmos_runtime_api::{CoreImportCtxImpl, RuntimeError, RuntimeResult};

use crate::instance::ModuleStoreState;

/// The v48-native ctx impl. Holds a mutable borrow of the
/// wasmtime `Caller` so the guest-memory access methods can
/// `caller.get_export(name)` + `Memory::data{,_mut,_size}` /
/// `Memory::grow` at call time.
///
/// `T` is the store-data type. Historically `()`; today it's
/// [`crate::instance::ModuleStoreState`] on the module-instantiate
/// path — the [`Self::consumer_state`] implementation unwraps that
/// carrier so consumers see their own state (rather than the
/// carrier). Set `unwrap_module_state = true` at construction to
/// enable the unwrap (girder Stage 5 Path A, 2026-09-24).
pub(crate) struct WasmtimeCoreImportCtx<'ctx, 'store, T: 'static> {
    caller: &'ctx mut wasmtime::Caller<'store, T>,
    /// When true, `consumer_state()` returns
    /// `caller.data_mut().consumer_state` (assuming `T` is
    /// [`ModuleStoreState`]); when false, it returns `caller.data_mut()`
    /// directly — the pre-existing dylink / component-projection
    /// shape.
    unwrap_module_state: bool,
}

impl<'ctx, 'store, T: 'static> WasmtimeCoreImportCtx<'ctx, 'store, T> {
    pub(crate) fn new(caller: &'ctx mut wasmtime::Caller<'store, T>) -> Self {
        Self {
            caller,
            unwrap_module_state: false,
        }
    }

    /// Specialized constructor for the module-instantiate path.
    /// `T` must be [`ModuleStoreState`]; `consumer_state()` will
    /// unwrap `caller.data_mut().consumer_state` so consumers see
    /// their own state slot instead of the store carrier.
    pub(crate) fn new_module(caller: &'ctx mut wasmtime::Caller<'store, T>) -> Self
    where
        T: 'static,
    {
        debug_assert!(
            std::any::TypeId::of::<T>() == std::any::TypeId::of::<ModuleStoreState>(),
            "WasmtimeCoreImportCtx::new_module requires T = ModuleStoreState"
        );
        Self {
            caller,
            unwrap_module_state: true,
        }
    }

    /// Look up a guest-exported memory by name. Returns
    /// `RuntimeError::msg` when the name isn't exported, or when
    /// the export exists but isn't a memory (e.g. it's a
    /// function).
    #[allow(clippy::needless_lifetimes)] // 'ctx / 'store split matters for callers
    fn memory(&mut self, name: &str) -> RuntimeResult<wasmtime::Memory> {
        match self.caller.get_export(name) {
            Some(wasmtime::Extern::Memory(m)) => Ok(m),
            Some(_) => Err(RuntimeError::msg(format!(
                "CoreImportContext: guest export {name:?} exists but is not a memory"
            ))),
            None => Err(RuntimeError::msg(format!(
                "CoreImportContext: guest does not export a memory named {name:?}"
            ))),
        }
    }

    /// Look up a guest-exported table by name (sibling to
    /// `memory`). Used by `compile_module_and_install_into_table`.
    fn table(&mut self, name: &str) -> RuntimeResult<wasmtime::Table> {
        match self.caller.get_export(name) {
            Some(wasmtime::Extern::Table(t)) => Ok(t),
            Some(_) => Err(RuntimeError::msg(format!(
                "CoreImportContext: guest export {name:?} exists but is not a table"
            ))),
            None => Err(RuntimeError::msg(format!(
                "CoreImportContext: guest does not export a table named {name:?}"
            ))),
        }
    }
}

impl<T> CoreImportCtxImpl for WasmtimeCoreImportCtx<'_, '_, T>
where
    T: Send + 'static,
{
    fn guest_memory_read(&mut self, name: &str, offset: u64, dest: &mut [u8]) -> RuntimeResult<()> {
        let mem = self.memory(name)?;
        let src = mem.data(&*self.caller);
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(dest.len()).ok_or_else(|| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} + len {} overflows",
                dest.len(),
            ))
        })?;
        if end > src.len() {
            return Err(RuntimeError::msg(format!(
                "CoreImportContext: read of {} bytes at offset {offset} exceeds guest \
                 memory {name:?} size {}",
                dest.len(),
                src.len(),
            )));
        }
        dest.copy_from_slice(&src[start..end]);
        Ok(())
    }

    fn guest_memory_write(&mut self, name: &str, offset: u64, src: &[u8]) -> RuntimeResult<()> {
        let mem = self.memory(name)?;
        let dest = mem.data_mut(&mut *self.caller);
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(src.len()).ok_or_else(|| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} + len {} overflows",
                src.len(),
            ))
        })?;
        if end > dest.len() {
            return Err(RuntimeError::msg(format!(
                "CoreImportContext: write of {} bytes at offset {offset} exceeds guest \
                 memory {name:?} size {}",
                src.len(),
                dest.len(),
            )));
        }
        dest[start..end].copy_from_slice(src);
        Ok(())
    }

    fn guest_memory_size(&mut self, name: &str) -> RuntimeResult<u64> {
        let mem = self.memory(name)?;
        Ok(mem.data_size(&*self.caller) as u64)
    }

    fn guest_memory_grow(&mut self, name: &str, delta_pages: u64) -> RuntimeResult<u64> {
        let mem = self.memory(name)?;
        mem.grow(&mut *self.caller, delta_pages).map_err(|e| {
            RuntimeError::msg(format!(
                "CoreImportContext: grow of guest memory {name:?} by {delta_pages} pages \
                 failed: {e}"
            ))
        })
    }

    fn with_guest_memory(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&[u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        let mem = self.memory(name)?;
        let src = mem.data(&*self.caller);
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end_len = usize::try_from(len).map_err(|_| {
            RuntimeError::msg(format!(
                "CoreImportContext: len {len} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(end_len).ok_or_else(|| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} + len {len} overflows"
            ))
        })?;
        if end > src.len() {
            return Err(RuntimeError::msg(format!(
                "CoreImportContext: with_guest_memory range {offset}..{end} exceeds \
                 guest memory {name:?} size {}",
                src.len(),
            )));
        }
        f(&src[start..end])
    }

    fn with_guest_memory_mut(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&mut [u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        let mem = self.memory(name)?;
        let dest = mem.data_mut(&mut *self.caller);
        let start = usize::try_from(offset).map_err(|_| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} exceeds usize on this target"
            ))
        })?;
        let end_len = usize::try_from(len).map_err(|_| {
            RuntimeError::msg(format!(
                "CoreImportContext: len {len} exceeds usize on this target"
            ))
        })?;
        let end = start.checked_add(end_len).ok_or_else(|| {
            RuntimeError::msg(format!(
                "CoreImportContext: offset {offset} + len {len} overflows"
            ))
        })?;
        if end > dest.len() {
            return Err(RuntimeError::msg(format!(
                "CoreImportContext: with_guest_memory_mut range {offset}..{end} exceeds \
                 guest memory {name:?} size {}",
                dest.len(),
            )));
        }
        f(&mut dest[start..end])
    }

    /// ADR-0029 Phase 6.9.d Session 4 — expose the wasmtime
    /// `Store<T>` data as `&mut dyn Any + Send` so wasmos-native
    /// core-import handlers dispatched through
    /// [`crate::core_import_bridge::install_core_imports`] can
    /// reach the consumer's per-actor state (e.g. tvm-wasm's
    /// `TvmHost` in girder's `RawTvmActorInstance`).
    ///
    /// `T` is the wasmtime `Store` data type at the consumer's
    /// linker. The `Send + 'static` bounds on this impl already
    /// give us everything `Any + Send` needs; the coercion is
    /// unchecked because `Any` is auto-derived for any `'static`
    /// type.
    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        if self.unwrap_module_state {
            // Module-instantiate path: `T` is `ModuleStoreState`, and
            // the real consumer state (the caller's own type — e.g.
            // girder's `RawTvmState`) lives in
            // `ModuleStoreState.consumer_state`. Reach into it via a
            // TypeId-checked cast so downcast lands on the correct
            // type rather than the store carrier.
            let data = self.caller.data_mut();
            let any: &mut (dyn std::any::Any + Send) = data as &mut (dyn std::any::Any + Send);
            let module_state = any.downcast_mut::<ModuleStoreState>()?;
            return module_state.consumer_state.as_deref_mut();
        }
        Some(self.caller.data_mut() as &mut (dyn std::any::Any + Send))
    }

    /// JIT-pattern helper — nested-module compile + instantiate +
    /// named-func-into-guest-table.
    ///
    /// Motivating workload: fiji-substrate's
    /// `fiji_jit_instantiate_into_table` host import. The guest
    /// emits a nested wasm module (per JIT-compiled method) and
    /// hands us the bytes; we compile, instantiate (empty
    /// imports, into the caller's store), retrieve the named
    /// exported function, grow the guest-exported table by 1,
    /// and initialize the new slot with the func's funcref.
    /// Returns the new slot index.
    ///
    /// Uses `wasmtime::AsContextMut` on the caller so the nested
    /// module lands in the SAME store as the outer instance —
    /// the produced funcref is directly indexable from guest
    /// `call_indirect` sites.
    fn compile_module_and_install_into_table(
        &mut self,
        module_bytes: &[u8],
        export_func_name: &str,
        table_name: &str,
    ) -> RuntimeResult<u32> {
        use wasmtime::AsContextMut;

        // Look up target table BEFORE compile so failures are
        // reported without wasted compile cost.
        let table = self.table(table_name)?;

        // Compile in the caller's engine so the produced module is
        // instantiatable into the caller's store (same engine).
        let engine = self.caller.engine().clone();
        let inner_module = wasmtime::Module::new(&engine, module_bytes).map_err(|e| {
            RuntimeError::msg(format!(
                "compile_module_and_install_into_table: Module::new: {e}"
            ))
        })?;

        let inner_instance =
            wasmtime::Instance::new(self.caller.as_context_mut(), &inner_module, &[]).map_err(
                |e| {
                    RuntimeError::msg(format!(
                        "compile_module_and_install_into_table: Instance::new: {e}"
                    ))
                },
            )?;

        let func = inner_instance
            .get_func(self.caller.as_context_mut(), export_func_name)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "compile_module_and_install_into_table: inner module has no exported \
                     function named {export_func_name:?}"
                ))
            })?;

        let old_size = table
            .grow(
                self.caller.as_context_mut(),
                1,
                wasmtime::Ref::Func(Some(func)),
            )
            .map_err(|e| {
                RuntimeError::msg(format!(
                    "compile_module_and_install_into_table: Table::grow ({table_name}): {e}"
                ))
            })?;
        Ok(old_size as u32)
    }
}
