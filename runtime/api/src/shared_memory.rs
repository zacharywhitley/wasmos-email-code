//! Shared-memory allocation surface (Phase 8e / ADR-0029 §12).
//!
//! Backs the `wasmos:shared-memory` capability. Adapters that implement
//! this create a host-owned shared-memory region — the wasm threads
//! proposal's `SharedMemory` — and return an opaque handle that
//! consumers can pass to guests as an imported memory, or share
//! across multiple guest instances.
//!
//! ## Inventory motivation
//!
//! Two Phase 0 consumers today:
//!
//! 1. **girder TVM shared-region** (girder-wasmtime lib.rs:1478 —
//!    `GirderEngine::create_region(…) -> SharedRegion`). Girder owns
//!    the SharedRegion and hands each TVM guest a memory-import bound
//!    to it, so guests in the same region see the same memory.
//! 2. **wasmos host-invocation** (`host_wasmtime_misc.rs:257-258` —
//!    `wasmtime::MemoryType::shared(min, max)` +
//!    `SharedMemory::new(&engine, ty)`). Wasmos exposes shared-memory
//!    creation as a host import for guests that programmatically
//!    build memory topologies.
//!
//! Both consumers only care about "allocate a shared memory of
//! (min, max) pages, get an opaque handle back, query size, drop." The
//! wasm-threads atomic-wait / atomic-notify surface is guest-side and
//! doesn't need a portable representation.
//!
//! ## Portable surface
//!
//! - [`SharedMemoryDescriptor`] — `min_pages` + `max_pages` in Wasm
//!   pages (64 KiB). Max is required because the wasm threads
//!   proposal itself requires shared memories to declare a max.
//! - [`SharedMemory`] — opaque handle wrapping `Arc<dyn
//!   SharedMemoryImpl>`. Consumers query current size in pages or
//!   bytes and downcast via `.as_any()` per the ADR §8 seam.
//! - [`SharedMemoryImpl`] — adapter-facing trait. One impl per
//!   adapter (wasmtime v48 today; edge tomorrow).
//!
//! ## Capability discipline
//!
//! Adapters that do NOT support shared memory return
//! [`crate::RuntimeError::CapabilityUnavailable`] naming
//! `wasmos:shared-memory` from
//! [`crate::Runtime::create_shared_memory`]. The declaration in
//! [`crate::RuntimeCapabilities`] and the actual implementation must
//! match — the same capability-honesty rule that Phase 7 enforced.

use std::any::Any;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Wasm page size in bytes. Fixed by the WebAssembly spec; matches
/// wasmtime's `wasmtime::WASM_PAGE_SIZE` (also 64 KiB). Duplicated
/// here rather than importing from wasmtime because the api crate has
/// zero wasmtime deps by construction.
pub const WASM_PAGE_SIZE: usize = 64 * 1024;

/// Descriptor for a shared-memory allocation.
///
/// Both bounds are in Wasm pages (64 KiB each). `max_pages` is
/// required because the wasm threads proposal itself requires shared
/// memories to declare a maximum — a shared memory with an
/// unbounded max would race any implementation that grew it.
///
/// Types are `u32` not `u64` because the underlying wasm shared-memory
/// declaration in a component is a `u32`; a wasm64 shared memory
/// would be a future capability with its own descriptor. Girder's
/// inventory use is well inside the u32 range.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SharedMemoryDescriptor {
    /// Minimum size in Wasm pages (64 KiB each).
    pub min_pages: u32,

    /// Maximum size in Wasm pages. Required.
    pub max_pages: u32,
}

impl SharedMemoryDescriptor {
    /// Construct a descriptor. `max_pages` must be `>= min_pages`
    /// — adapters are entitled to reject a descriptor that violates
    /// this with [`crate::RuntimeError::Internal`] naming the
    /// argument. The api crate does not validate at construction time
    /// because callers may want to build these programmatically before
    /// knowing final values.
    pub fn new(min_pages: u32, max_pages: u32) -> Self {
        Self { min_pages, max_pages }
    }
}

/// Opaque handle to a shared-memory allocation.
///
/// Wraps an adapter-owned `Arc<dyn SharedMemoryImpl>`. The `Arc`
/// backing means cloning the handle is cheap and multiple owners
/// (girder region, guest imports) can hold the same allocation.
///
/// Consumers query current size and downcast via [`Self::as_any`]
/// per the ADR §8 seam. The raw byte pointer is deliberately NOT
/// exposed — shared memory access from the host side is inherently
/// data-racy and is the adapter's concern, not the abstraction's.
pub struct SharedMemory {
    inner: Arc<dyn SharedMemoryImpl>,
}

impl SharedMemory {
    /// **Adapter-facing.** Wrap an adapter's implementation into the
    /// opaque handle. Consumers never call this directly.
    pub fn from_impl(inner: Arc<dyn SharedMemoryImpl>) -> Self {
        Self { inner }
    }

    /// Current size in Wasm pages. Grows over the region's lifetime
    /// as guests call `memory.grow` — never shrinks.
    pub fn size_pages(&self) -> u64 {
        self.inner.size_pages()
    }

    /// Current size in bytes. Convenience for callers that want to
    /// bounds-check a byte offset without multiplying by
    /// [`WASM_PAGE_SIZE`].
    pub fn data_size_bytes(&self) -> usize {
        self.inner.data_size_bytes()
    }

    /// ADR §8 downcast seam. Adapters expose their concrete impl type
    /// via this — the portable surface itself has no way to reach the
    /// underlying wasmtime `SharedMemory`; consumers that need it
    /// (a wasmtime-native adapter path, for example) downcast here.
    pub fn as_any(&self) -> &dyn Any {
        self.inner.as_any()
    }

    /// Clone the underlying Arc into a fresh handle. Cheap; shares
    /// the same allocation.
    pub fn clone_handle(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

impl std::fmt::Debug for SharedMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedMemory")
            .field("size_pages", &self.size_pages())
            .field("data_size_bytes", &self.data_size_bytes())
            .finish_non_exhaustive()
    }
}

/// Adapter-facing trait — implemented by each adapter for its
/// concrete shared-memory type. Not consumer-visible.
///
/// Every method must be cheap + non-blocking (no I/O, no lock
/// acquisition beyond the shared-memory's own internal size counter).
/// Consumers may call `size_pages` in hot paths.
pub trait SharedMemoryImpl: Send + Sync + 'static {
    /// Current size in Wasm pages.
    fn size_pages(&self) -> u64;

    /// Current size in bytes.
    fn data_size_bytes(&self) -> usize;

    /// ADR §8 downcast seam.
    fn as_any(&self) -> &dyn Any;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeShared {
        pages: u64,
    }

    impl SharedMemoryImpl for FakeShared {
        fn size_pages(&self) -> u64 {
            self.pages
        }
        fn data_size_bytes(&self) -> usize {
            self.pages as usize * WASM_PAGE_SIZE
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[test]
    fn descriptor_new_carries_bounds_verbatim() {
        let d = SharedMemoryDescriptor::new(1, 4);
        assert_eq!(d.min_pages, 1);
        assert_eq!(d.max_pages, 4);
    }

    #[test]
    fn opaque_handle_forwards_to_impl() {
        let h = SharedMemory::from_impl(Arc::new(FakeShared { pages: 3 }));
        assert_eq!(h.size_pages(), 3);
        assert_eq!(h.data_size_bytes(), 3 * WASM_PAGE_SIZE);
    }

    #[test]
    fn as_any_permits_downcast_to_concrete_impl() {
        let h = SharedMemory::from_impl(Arc::new(FakeShared { pages: 2 }));
        let concrete = h.as_any().downcast_ref::<FakeShared>().expect("downcast");
        assert_eq!(concrete.pages, 2);
    }

    #[test]
    fn clone_handle_shares_the_backing_arc() {
        let h1 = SharedMemory::from_impl(Arc::new(FakeShared { pages: 5 }));
        let h2 = h1.clone_handle();
        // Both handles point at the same FakeShared — same reported
        // size, and the impl-owned pointer address is identical.
        assert_eq!(h1.size_pages(), h2.size_pages());
        let p1 = h1.as_any() as *const dyn Any;
        let p2 = h2.as_any() as *const dyn Any;
        assert_eq!(p1 as *const (), p2 as *const ());
    }
}
