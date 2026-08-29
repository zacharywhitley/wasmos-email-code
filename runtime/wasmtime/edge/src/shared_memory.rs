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
use wasmos_runtime_api::{RuntimeError, RuntimeResult};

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

    /// Phase 6.5.b — host-side byte read. See v48 shared_memory.rs
    /// for the concurrency + safety rationale; kept in lockstep.
    fn read(&self, offset: usize, len: usize) -> RuntimeResult<Vec<u8>> {
        let data = self.inner.data();
        let size = data.len();
        if offset.saturating_add(len) > size {
            return Err(RuntimeError::msg(format!(
                "shared memory read out of bounds: offset={offset} len={len} \
                 data_size_bytes={size}"
            )));
        }
        let mut out = vec![0u8; len];
        if len == 0 {
            return Ok(out);
        }
        // SAFETY: see v48 shared_memory.rs::read.
        unsafe {
            let src = (data.as_ptr() as *const u8).add(offset);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), len);
        }
        Ok(out)
    }

    /// Phase 6.5.b — host-side byte write. See v48 for rationale.
    fn write(&self, offset: usize, bytes: &[u8]) -> RuntimeResult<()> {
        let data = self.inner.data();
        let size = data.len();
        if offset.saturating_add(bytes.len()) > size {
            return Err(RuntimeError::msg(format!(
                "shared memory write out of bounds: offset={offset} len={} \
                 data_size_bytes={size}",
                bytes.len()
            )));
        }
        if bytes.is_empty() {
            return Ok(());
        }
        // SAFETY: see v48 shared_memory.rs::write.
        unsafe {
            let dst = (data.as_ptr() as *mut u8).add(offset);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
        Ok(())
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
