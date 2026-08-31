//! Core-module import registrations (ADR-0029 Phase 6.5.a; ctx
//! surface Phase 6.13).
//!
//! Applies only to [`crate::Runtime::instantiate_module`]. The
//! component-model instantiate path uses
//! [`crate::HostImports`]/[`crate::HostCall`] instead — different
//! shape because the component model has WIT-typed interfaces with
//! method sets, while core-Wasm imports are individual `(module,
//! name)`-addressed functions.
//!
//! Originally landed to serve girder-runtime's SharedMemory TVM
//! path (host provides memory via [`crate::SharedMemoryImports`];
//! import handlers operate on `CoreValue` args only, no caller
//! access needed). Phase 6.13 added the [`CoreImportContext`]
//! surface for the sibling pattern where guests EXPORT memory and
//! host imports reach into it — the wasmtime `Caller::get_export`
//! pattern that tvm-wasm's `raw_linker.rs` (and any similar host)
//! depends on.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::RuntimeResult;
use crate::value::CoreValue;

/// Adapter-implemented ctx surface — gives a running
/// [`CoreImportFn::call`] safe access to guest-exported memory
/// (and, in future, other caller-scoped state).
///
/// Adapters implement this by wrapping their runtime-native
/// caller handle (`wasmtime::Caller` for the v48/edge adapters).
/// Consumers never see this trait directly — they get a
/// [`CoreImportContext`] wrapper (Phase 6.13).
///
/// # Why sync
///
/// The methods on this trait are synchronous by design:
///   * The wasmtime `Memory::data(&caller) -> &[u8]` API is
///     synchronous.
///   * Async access would need to hold `Caller` across `.await`
///     points, adding lifetime complexity for zero benefit —
///     guest-memory access is a memcpy, not I/O.
///   * The enclosing [`CoreImportFn::call`] IS async; the ctx
///     method calls fit inline.
///
/// # Bytes vs pages
///
/// Wasm memories grow in 64 KiB pages; adapters expose the
/// current size in bytes via [`Self::guest_memory_size`] and
/// grow-by-pages via [`Self::guest_memory_grow`], matching the
/// core-Wasm `memory.size` (bytes) + `memory.grow` (pages)
/// distinction.
pub trait CoreImportCtxImpl: Send {
    /// Read exactly `dest.len()` bytes from guest-exported
    /// memory `name` starting at `offset` into `dest`.
    ///
    /// Errors when `name` is not a guest-exported memory, when
    /// the offset+length range is out of bounds, or when the
    /// adapter can't map the export name.
    fn guest_memory_read(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()>;

    /// Write `src` bytes into guest-exported memory `name`
    /// starting at `offset`.
    ///
    /// Errors as [`Self::guest_memory_read`], plus when the
    /// guest memory is read-only in the adapter's view (rare —
    /// only relevant for adapters that model read-only imports).
    fn guest_memory_write(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()>;

    /// Return the current size of guest-exported memory `name`
    /// in BYTES. Multiply by [`crate::WASM_PAGE_SIZE`] if you
    /// need pages.
    fn guest_memory_size(&mut self, name: &str) -> RuntimeResult<u64>;

    /// Grow guest-exported memory `name` by `delta_pages` wasm
    /// pages (64 KiB each). Returns the previous page count on
    /// success; errors when the grow would exceed the memory's
    /// declared maximum (or the adapter's hard cap).
    fn guest_memory_grow(
        &mut self,
        name: &str,
        delta_pages: u64,
    ) -> RuntimeResult<u64>;

    /// Zero-copy read access to a `[offset, offset+len)` slice of
    /// guest-exported memory `name`. Invokes `f` with the slice
    /// borrowed from the guest's linear memory — no memcpy at
    /// the ctx boundary. Phase 6.13 perf follow-up.
    ///
    /// The slice's lifetime is scoped to the callback body. Do
    /// NOT borrow anything out of it that would outlive `f`; the
    /// backing memory may be invalidated by any subsequent wasm
    /// execution (memory growth, adapter recycling).
    ///
    /// Same bounds-check semantics as [`Self::guest_memory_read`].
    fn with_guest_memory(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&[u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()>;

    /// Zero-copy mutable variant of [`Self::with_guest_memory`].
    ///
    /// Consumers wanting the tvm-wasm-style perf-hot path (write
    /// bytes into guest memory without an intermediate buffer)
    /// use this. The typical shape:
    ///
    /// ```ignore
    /// ctx.with_guest_memory_mut("memory", off, len, &mut |slice| {
    ///     // build bytes DIRECTLY into `slice`
    ///     slice[..my_data.len()].copy_from_slice(&my_data);
    ///     Ok(())
    /// })?;
    /// ```
    fn with_guest_memory_mut(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&mut [u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()>;
}

/// Consumer-facing wrapper around [`CoreImportCtxImpl`] — mirrors
/// the [`crate::HostCallContext`] pattern.
///
/// Adapters construct one per-call by wrapping their runtime-
/// native caller. Handlers receive `&mut CoreImportContext<'_>`
/// as the first arg to [`CoreImportFn::call`] and use its
/// methods to reach into guest memory.
///
/// The `'a` lifetime pins the underlying adapter state
/// (typically a wasmtime `Caller<'a, T>`) to the call frame; a
/// ctx can't outlive its call.
pub struct CoreImportContext<'a> {
    inner: &'a mut (dyn CoreImportCtxImpl + Send),
}

impl<'a> CoreImportContext<'a> {
    /// **Adapter-facing.** Wrap an adapter-provided ctx impl.
    /// Consumers get a `&mut CoreImportContext<'_>` from the
    /// runtime, never construct one directly.
    pub fn new(inner: &'a mut (dyn CoreImportCtxImpl + Send)) -> Self {
        Self { inner }
    }

    /// Read exactly `dest.len()` bytes from guest-exported
    /// memory `name` starting at `offset` into `dest`. See
    /// [`CoreImportCtxImpl::guest_memory_read`].
    pub fn guest_memory_read(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
        self.inner.guest_memory_read(name, offset, dest)
    }

    /// Write `src` bytes into guest-exported memory `name` at
    /// `offset`. See [`CoreImportCtxImpl::guest_memory_write`].
    pub fn guest_memory_write(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()> {
        self.inner.guest_memory_write(name, offset, src)
    }

    /// Current size of guest-exported memory `name` in bytes.
    /// See [`CoreImportCtxImpl::guest_memory_size`].
    pub fn guest_memory_size(&mut self, name: &str) -> RuntimeResult<u64> {
        self.inner.guest_memory_size(name)
    }

    /// Grow guest-exported memory `name` by `delta_pages` (64
    /// KiB each). Returns previous page count. See
    /// [`CoreImportCtxImpl::guest_memory_grow`].
    pub fn guest_memory_grow(
        &mut self,
        name: &str,
        delta_pages: u64,
    ) -> RuntimeResult<u64> {
        self.inner.guest_memory_grow(name, delta_pages)
    }

    /// Zero-copy read access — see
    /// [`CoreImportCtxImpl::with_guest_memory`].
    pub fn with_guest_memory(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&[u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        self.inner.with_guest_memory(name, offset, len, f)
    }

    /// Zero-copy mutable variant — see
    /// [`CoreImportCtxImpl::with_guest_memory_mut`].
    pub fn with_guest_memory_mut(
        &mut self,
        name: &str,
        offset: u64,
        len: u64,
        f: &mut dyn FnMut(&mut [u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        self.inner.with_guest_memory_mut(name, offset, len, f)
    }
}

/// A single core-Wasm import function's handler.
///
/// Dispatched by the adapter when the guest calls the imported
/// function. `args` come pre-marshalled from the runtime's native
/// value type; return value gets marshalled back. Phase 6.13
/// added `ctx: &mut CoreImportContext<'_>` for guest-memory
/// access — handlers that don't need it just take `_ctx`.
///
/// Async by default — the adapter's async execution machinery
/// accommodates both sync + async host fns; making the trait async
/// keeps the future shape uniform with [`crate::HostCall`] on the
/// component-model side.
#[async_trait]
pub trait CoreImportFn: Send + Sync + 'static {
    /// Dispatch one core-Wasm import call.
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>>;
}

/// The set of core-module import registrations a caller is passing
/// through [`crate::ExecutionContext::with_core_imports`].
///
/// Registration key is `(module_name, function_name)` — mirrors the
/// core-Wasm two-level import namespace (e.g. `("env", "log")`).
#[derive(Clone, Default)]
pub struct CoreImports {
    /// `(module, name)` → callback. `BTreeMap` for deterministic
    /// iteration order (matches [`crate::HostImports`]).
    pub(crate) fns: BTreeMap<(String, String), Arc<dyn CoreImportFn>>,
}

impl CoreImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self { fns: BTreeMap::new() }
    }

    /// Register a callback for a `(module, name)` pair. The same
    /// pair registered twice keeps the LAST registration — silent
    /// override, matching [`crate::HostImports::register`].
    pub fn register(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        handler: Arc<dyn CoreImportFn>,
    ) -> Self {
        self.fns.insert((module.into(), name.into()), handler);
        self
    }

    /// Look up a handler. Adapter-facing.
    pub fn get(&self, module: &str, name: &str) -> Option<&Arc<dyn CoreImportFn>> {
        self.fns.get(&(module.to_string(), name.to_string()))
    }

    /// Iterate `((module, name), handler)` pairs. Adapter-facing.
    pub fn iter(&self) -> impl Iterator<Item = (&(String, String), &Arc<dyn CoreImportFn>)> {
        self.fns.iter()
    }

    /// True when no imports are registered.
    pub fn is_empty(&self) -> bool {
        self.fns.is_empty()
    }

    /// Number of registered imports.
    pub fn len(&self) -> usize {
        self.fns.len()
    }
}

impl std::fmt::Debug for CoreImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreImports")
            .field("fns", &self.fns.keys().collect::<Vec<_>>())
            .finish()
    }
}
