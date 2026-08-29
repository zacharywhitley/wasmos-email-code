//! [`wasmos_runtime_api::SharedMemoryImpl`] for wasmtime 48
//! (Phase 8e — backs `wasmos:shared-memory`).
//!
//! Wraps `wasmtime::SharedMemory` behind the opaque handle so
//! consumers can allocate + query size without ever naming the
//! wasmtime type in their own code. `MemoryType::shared(min, max)`
//! creation, `SharedMemory::new(&engine, ty)` allocation, and
//! `size()` / `data_size()` queries all stay inside this file.

use std::any::Any;

use wasmos_runtime_api::shared_memory::{SharedMemoryImpl, WASM_PAGE_SIZE};

/// Adapter-side impl of the portable shared-memory handle. Owns the
/// underlying wasmtime `SharedMemory` for its lifetime; drop releases
/// the region.
pub(crate) struct WasmtimeSharedMemory {
    /// The wasmtime shared-memory type. Not exposed via any pub
    /// method — same discipline as `WasmtimeCompiledComponent.inner`.
    pub(crate) inner: wasmtime::SharedMemory,
}

impl SharedMemoryImpl for WasmtimeSharedMemory {
    fn size_pages(&self) -> u64 {
        // wasmtime::SharedMemory::size returns u64 pages.
        self.inner.size()
    }

    fn data_size_bytes(&self) -> usize {
        // wasmtime::SharedMemory::data_size returns usize bytes.
        // Sanity: derives from the same u64 page count `size()`
        // returns. Kept via `data_size` rather than multiplication so
        // any wasmtime-internal accounting (e.g. header pages) stays
        // canonical.
        self.inner.data_size()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// Portable `WASM_PAGE_SIZE` is 64 KiB — fixed by the WebAssembly
// spec, matches wasmtime's internal `Memory::DEFAULT_PAGE_SIZE`.
// wasmtime does not expose a public constant for it in 48.x; if a
// future version does, land a `const _: () = assert!(WASM_PAGE_SIZE
// == wasmtime::PUBLIC_CONST as usize)` guard here.
const _PORTABLE_PAGE_SIZE_IS_STANDARD_WASM_PAGE: () = {
    assert!(WASM_PAGE_SIZE == 64 * 1024);
};
