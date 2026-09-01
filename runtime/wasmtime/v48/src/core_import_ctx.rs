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

/// The v48-native ctx impl. Holds a mutable borrow of the
/// wasmtime `Caller` so the guest-memory access methods can
/// `caller.get_export(name)` + `Memory::data{,_mut,_size}` /
/// `Memory::grow` at call time.
///
/// `T` is the store-data type (always `()` for core-module
/// instantiations in the current v48 adapter — see
/// `runtime.rs::instantiate_module`).
pub(crate) struct WasmtimeCoreImportCtx<'ctx, 'store, T: 'static> {
    caller: &'ctx mut wasmtime::Caller<'store, T>,
}

impl<'ctx, 'store, T: 'static> WasmtimeCoreImportCtx<'ctx, 'store, T> {
    pub(crate) fn new(caller: &'ctx mut wasmtime::Caller<'store, T>) -> Self {
        Self { caller }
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
}

impl<T> CoreImportCtxImpl for WasmtimeCoreImportCtx<'_, '_, T>
where
    T: Send + 'static,
{
    fn guest_memory_read(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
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

    fn guest_memory_write(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()> {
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

    fn guest_memory_grow(
        &mut self,
        name: &str,
        delta_pages: u64,
    ) -> RuntimeResult<u64> {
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
        Some(self.caller.data_mut() as &mut (dyn std::any::Any + Send))
    }
}
