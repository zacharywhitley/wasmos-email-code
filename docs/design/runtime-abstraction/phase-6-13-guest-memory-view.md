# Phase 6.13 — Guest memory view (`MemoryView<'a>`)

**Date opened**: 2026-09-16
**Workload**: fiji-substrate → wasmos-runtime-api migration,
Rank #1 internals (openjdk-core's `GuestMemory` implementation).
See fijivm-side audit: `doctrine/forks/wasmos-migration-2026-09-15/openjdk-core-interior-audit-2026-09-16.md`.
**Status**: DESIGN — no impl yet.

## Motivating workload

`crates/openjdk-core/src/lib.rs` defines a `GuestMemory` enum
wrapping `wasmtime::Memory` and `wasmtime::SharedMemory`. Its
methods take `impl AsContext[Mut]` (a wasmtime trait bound) and
call `Memory::data(&store)` / `Memory::data_mut(&mut store)`
to hand out `&[u8]` / `&mut [u8]` slices for zero-copy read/
write on the guest's linear memory.

This pattern is called ~150+ times across the openjdk-core
JIT dispatch, JNI marshalling, GC, and interpreter paths.
Every call is on the hot path — copying per read (which the
current wasmos `read_memory` / `write_memory` primitives do)
is not acceptable.

The Fiji-migration audit closed openjdk-core's **public**
wasmtime-typed surface (30 Fiji-side commits, 20/20 audit items
now pub(crate); see `f-wasmos-migration-2026-09-15` in Fiji's
auto-memory). But the **internals** — GuestMemory's wasmtime-
typed fields and the methods that read them — remain wasmtime-
native. Migrating them requires a wasmos primitive that
provides zero-copy borrow-scoped byte-slice access.

## Existing wasmos surface (§7 baseline)

`wasmos-runtime-api::ModuleInstance`:
  * `async fn read_memory(name, offset, dest: &mut [u8])` —
    copy-in-caller shape.
  * `async fn write_memory(name, offset, src: &[u8])` — copy.
  * `async fn memory_size(name) -> u64`
  * `async fn grow_memory(name, delta_pages) -> u64`

Not fit for openjdk-core's use case because:
  1. Async surface; openjdk-core's dispatch loops are sync.
  2. Copy semantics; each JNI marshalling call reads a
     4-byte pointer that then dereferences to another struct
     — a chain of 5-10 4-byte reads that today are direct
     pointer offsets into the linear-memory `&[u8]`.
  3. Byte-length-per-read shape; wasmtime's `Memory::data`
     returns the full slice and callers slice into it. That
     shape is friendlier for the JIT-emitted C-like access
     pattern.

## Proposed shape

Add to `wasmos-runtime-api`:

```rust
/// Borrow-scoped view of a guest-exported memory. Returned
/// by [`ModuleInstance::memory_view`]. Lifetime is tied to
/// the ModuleInstance borrow — the view cannot outlive it.
pub struct MemoryView<'a> {
    inner: Box<dyn MemoryViewImpl + 'a>,
}

impl<'a> MemoryView<'a> {
    /// Zero-copy read-only view of the memory's current pages.
    pub fn bytes(&self) -> &[u8] {
        self.inner.bytes()
    }
    /// Zero-copy mutable view. Consumers using this MUST NOT
    /// call any other method on the parent ModuleInstance
    /// that could grow the memory or execute guest code while
    /// the borrow is live — that would invalidate the slice's
    /// backing pointer under wasmtime's aliasing rules. The
    /// borrow checker enforces this.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.inner.bytes_mut()
    }
    /// Size in Wasm pages (64 KiB each).
    pub fn size_pages(&self) -> u64 {
        self.inner.size_pages()
    }
}

pub trait MemoryViewImpl {
    fn bytes(&self) -> &[u8];
    fn bytes_mut(&mut self) -> &mut [u8];
    fn size_pages(&self) -> u64;
}

impl ModuleInstance {
    /// Get a borrow-scoped view of a guest-exported memory.
    /// Adapters that can't provide zero-copy access should
    /// still implement this — the view MAY copy under the
    /// hood, but the borrow-scoped API contract is what
    /// consumers program against.
    pub fn memory_view(&mut self, name: &str)
        -> RuntimeResult<MemoryView<'_>>;
}
```

## Sync vs async

`memory_view` is SYNC. Getting a slice view of a memory does
not perform I/O — it just borrows the underlying buffer. The
`async` on `read_memory` / `write_memory` was defensive against
adapters that might route through IPC or a network. For
`memory_view` that trade-off doesn't apply: an adapter that
can't provide sync borrow-scoped access should return an
error, not silently async-yield.

## Adapter implementation cost

* **wasmtime v48**: trivial. Store the `wasmtime::Memory` +
  a `&mut Store<T>` (or equivalent) and implement `bytes` as
  `self.memory.data(&self.store)`. The lifetime already threads
  cleanly through wasmtime's own API.
* **girder, tvm-wasm**: TBD — need to survey these adapters'
  memory-access shapes. Likely acceptable since both use
  wasmtime internally today.
* **wamr**: unclear. WAMR's C API exposes raw memory pointers
  through `wasm_memory_data()` — sync, zero-copy, no explicit
  store lifetime. Should be a natural fit.

## Fiji-side migration plan (post-primitive)

Once this primitive lands:
1. Change `openjdk-core::GuestMemory` to wrap a wasmos
   `ModuleInstance` handle + memory name, replacing the raw
   `wasmtime::Memory` / `SharedMemory` variants.
2. Update `GuestMemory::data(&store)` → `GuestMemory::view()`
   returning a `MemoryView<'_>`.
3. Consumers that hold `&[u8]` slices from `data()` continue
   to work — they call `view.bytes()` and get the same slice
   type. The wasmtime type is gone from the signature.

This is the migration path that closes Rank #1 internals and
unblocks Rank #4 (fiji-substrate self, which currently exposes
LoadedJvm::into_parts returning wasmtime types).

## Non-goals

  * **Cross-adapter portable pointer**: A `MemoryView` from a
    wasmtime adapter is not portable to a girder adapter. The
    `'a` lifetime plus the opaque impl trait ensure it can
    only be used through the API surface.
  * **Concurrent access**: The `&mut` borrow gates concurrent
    mutation at the Rust level. Wasm-threads shared-memory
    concerns remain the adapter's problem (openjdk-core's
    GuestMemory already handles `SharedMemory` via a raw
    pointer + unsafe slice-from-raw-parts pattern; the wasmos
    MemoryView would preserve that shape internally).

## Sequencing

  1. Land the API trait + default `CapabilityUnavailable` body
     (wasmos-runtime-api). Bounded slice.
  2. Wasmtime v48 impl routing to `Memory::data`/`data_mut`.
     Bounded slice.
  3. v48 smoke test round-tripping a WAT module's memory
     export.
  4. Fiji-side `openjdk-core::GuestMemory` rewrap.
     Multi-week — every downstream consumer of GuestMemory
     methods gets the same API but on the new backing.

Steps 1-3 could land together in one session-scale slice.
Step 4 is the openjdk-core internals migration proper.

## Related

  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/openjdk-core-interior-audit-2026-09-16.md`
  * fijivm `f-wasmos-migration-2026-09-15` auto-memory
  * ADR-0029 §7 (per-workload primitive derivation)
  * ADR-0029 §12 (capability model)
