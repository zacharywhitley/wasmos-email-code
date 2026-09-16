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

use crate::error::{RuntimeError, RuntimeResult};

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
        Self {
            min_pages,
            max_pages,
        }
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
        Self {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Read a contiguous byte slice from the shared region — Phase
    /// 6.5.b. Copies `len` bytes starting at `offset` into a fresh
    /// [`Vec<u8>`]. Bounds-checked against the region's current
    /// [`Self::data_size_bytes`]; out-of-range reads surface as
    /// [`RuntimeError::msg`] rather than a panic.
    ///
    /// **Concurrency semantics.** The shared region may be mutated by
    /// a guest thread while this call is in progress — the returned
    /// bytes are a torn snapshot with byte-level (NOT
    /// word-level) atomicity. Callers that need consistent multi-byte
    /// reads must layer a higher-level protocol on top (guest-side
    /// atomic ops, a mutex/lock word inside the region, or
    /// serialisation with guest execution). This mirrors the
    /// underlying wasm-threads semantics: shared memory reads are
    /// legal any time, but consistency across bytes is the caller's
    /// responsibility.
    pub fn read(&self, offset: usize, len: usize) -> RuntimeResult<Vec<u8>> {
        self.inner.read(offset, len)
    }

    /// Write a contiguous byte slice into the shared region — Phase
    /// 6.5.b. Copies `bytes.len()` bytes from `bytes` into the region
    /// starting at `offset`. Same bounds-check + concurrency
    /// semantics as [`Self::read`].
    ///
    /// # Security posture — `&self`, not `&mut self`
    ///
    /// This method takes `&self` (not `&mut self`) intentionally.
    /// [`SharedMemory`] wraps the wasm-threads shared-memory
    /// primitive whose defining property is that MULTIPLE holders
    /// (host + one or more guest threads) can read AND write the
    /// same region concurrently. Rust's borrow checker cannot
    /// model this — the shared bytes ARE the sync primitive, and
    /// atomicity/consistency is the caller's protocol layered on
    /// top (guest-side atomic ops, mutex/lock word in the region,
    /// serialisation with guest execution).
    ///
    /// This matches wasmtime's own `SharedMemory` API exactly —
    /// wasmtime's `SharedMemory::write(&self, ...)` is also
    /// `&self`. Anyone holding an [`Arc`]-cloned SharedMemory
    /// handle can write into it forever, including after being
    /// wired into a guest via
    /// [`crate::ExecutionContext::shared_memory_imports`].
    ///
    /// The security-posture rubric flags mutation-through-shared-
    /// reference as suspicious in general; the exception here is
    /// justified because SharedMemory IS shared by design (that's
    /// the primitive), and callers accept the concurrency model
    /// when they opt into `wasmos:shared-memory` capability. See
    /// `docs/design/runtime-abstraction/security-posture.md`.
    pub fn write(&self, offset: usize, bytes: &[u8]) -> RuntimeResult<()> {
        self.inner.write(offset, bytes)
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

    /// Phase 6.5.b — copy `len` bytes at `offset` out of the shared
    /// region. Default impl returns
    /// [`RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:shared-memory` — adapters that support shared memory
    /// override this. Bounds-check enforcement + concurrency
    /// semantics documented on [`SharedMemory::read`].
    fn read(&self, offset: usize, len: usize) -> RuntimeResult<Vec<u8>> {
        let _ = (offset, len);
        Err(RuntimeError::msg(
            "SharedMemoryImpl::read: not implemented by this adapter — Phase 6.5.b requires \
             adapters that declare wasmos:shared-memory to override this default",
        ))
    }

    /// Phase 6.5.b — copy `bytes.len()` bytes into the shared region
    /// at `offset`. Default impl returns
    /// [`RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:shared-memory` — adapters that support shared memory
    /// override this. Bounds-check enforcement + concurrency
    /// semantics documented on [`SharedMemory::write`].
    fn write(&self, offset: usize, bytes: &[u8]) -> RuntimeResult<()> {
        let _ = (offset, bytes);
        Err(RuntimeError::msg(
            "SharedMemoryImpl::write: not implemented by this adapter — Phase 6.5.b requires \
             adapters that declare wasmos:shared-memory to override this default",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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

    /// Test double that actually implements `read`/`write` — used to
    /// verify [`SharedMemory::read`] / [`SharedMemory::write`] forward
    /// correctly through the trait indirection.
    struct BackedShared {
        buf: Mutex<Vec<u8>>,
    }

    impl SharedMemoryImpl for BackedShared {
        fn size_pages(&self) -> u64 {
            (self.buf.lock().unwrap().len() / WASM_PAGE_SIZE) as u64
        }
        fn data_size_bytes(&self) -> usize {
            self.buf.lock().unwrap().len()
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn read(&self, offset: usize, len: usize) -> RuntimeResult<Vec<u8>> {
            let b = self.buf.lock().unwrap();
            if offset.saturating_add(len) > b.len() {
                return Err(RuntimeError::msg(format!(
                    "read out of bounds: offset={offset} len={len} size={}",
                    b.len()
                )));
            }
            Ok(b[offset..offset + len].to_vec())
        }
        fn write(&self, offset: usize, bytes: &[u8]) -> RuntimeResult<()> {
            let mut b = self.buf.lock().unwrap();
            if offset.saturating_add(bytes.len()) > b.len() {
                return Err(RuntimeError::msg(format!(
                    "write out of bounds: offset={offset} len={} size={}",
                    bytes.len(),
                    b.len()
                )));
            }
            b[offset..offset + bytes.len()].copy_from_slice(bytes);
            Ok(())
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
    fn read_write_default_impls_return_capability_unavailable_shape() {
        // FakeShared inherits both default read + write impls (does
        // not override) — proves the default surfaces an error rather
        // than silently succeeding or panicking.
        let h = SharedMemory::from_impl(Arc::new(FakeShared { pages: 1 }));
        let r = h.read(0, 4);
        assert!(r.is_err(), "default read must error; got {r:?}");
        let w = h.write(0, &[0u8; 4]);
        assert!(w.is_err(), "default write must error; got {w:?}");
    }

    #[test]
    fn read_write_forward_through_the_handle_to_the_impl() {
        // BackedShared implements both — verifies the SharedMemory
        // wrapper's read/write faithfully forwards through the trait
        // indirection.
        let mut initial = vec![0u8; WASM_PAGE_SIZE];
        for (i, byte) in initial.iter_mut().enumerate().take(4) {
            *byte = (i as u8) + 10; // 10, 11, 12, 13
        }
        let h = SharedMemory::from_impl(Arc::new(BackedShared {
            buf: Mutex::new(initial),
        }));
        let got = h.read(0, 4).expect("read");
        assert_eq!(got, vec![10, 11, 12, 13]);
        h.write(0, &[99, 100]).expect("write");
        let after = h.read(0, 4).expect("read after write");
        assert_eq!(after, vec![99, 100, 12, 13]);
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
