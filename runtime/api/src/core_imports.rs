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

use std::any::Any;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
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

    /// Return a type-erased mutable reference to the consumer's own
    /// store data, if the adapter chose to expose it to the handler.
    ///
    /// ADR-0029 Phase 6.9.d Session 4 — the core-import sibling of
    /// [`crate::HostCallCtxImpl::consumer_state`], added to close
    /// the per-actor state gap for consumers migrating a
    /// wasmtime-native raw core-imports linker to the wasmos
    /// composite (tvm-wasm's `raw_linker.rs` → `raw_linker_wasmos.rs`
    /// per-actor variant, and girder-wasmtime's
    /// `RawTvmActorInstance` which follows).
    ///
    /// Populated by adapters that bridge a [`CoreImportFn`] into a
    /// consumer's own wasmtime store — the bridge stashes
    /// `&mut S` (where `S` is the consumer's store data type) into
    /// this slot so a wasmos-native handler can operate on the
    /// store's state without holding its own `Arc<Mutex<...>>` clone.
    ///
    /// ## Retrieval
    ///
    /// Consumers call [`CoreImportContext::consumer_state`] with a
    /// concrete type parameter; that method does the `downcast_mut`
    /// against this slot. The concrete-type API is safer than
    /// downcasting on the raw `dyn Any` here.
    ///
    /// ## Default
    ///
    /// Returns `None`. The wasmos adapter's own `Runtime` path
    /// (which owns its store data internally) has no separate
    /// consumer state to expose; the consumer-migration bridge in
    /// `wasmos-runtime-wasmtime-v48::core_import_bridge` is the
    /// primary populator.
    ///
    /// Backward-compatible: default returns `None` so every existing
    /// [`CoreImportCtxImpl`] compiles unchanged.
    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        None
    }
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

    /// ADR-0029 Phase 6.9.d Session 4 — recover the consumer's own
    /// store data as `&mut T`, if the adapter populated the
    /// consumer-state slot.
    ///
    /// Returns `None` when:
    /// - The adapter didn't populate the slot (default for
    ///   [`CoreImportCtxImpl::consumer_state`] is `None` — the
    ///   wasmos adapter's own `Runtime` path doesn't expose
    ///   consumer state because its store data is the adapter's
    ///   own internal state, not the consumer's).
    /// - The slot IS populated but with a different concrete type
    ///   than `T` — the downcast fails and this returns `None`.
    ///
    /// ## Primary populator
    ///
    /// `wasmos-runtime-wasmtime-v48::core_import_bridge::
    /// install_core_imports` (and its edge sibling) populate this
    /// slot with `&mut S` where `S` is the wasmtime `Store<S>`
    /// data type on the consumer side. A wasmos-native core-import
    /// handler bridged into a consumer's own wasmtime linker pulls
    /// its state via `ctx.consumer_state::<S>()` rather than
    /// closing an `Arc` clone at register time — matches the
    /// store's actual state, no coherence gap.
    ///
    /// Consumer example (tvm-wasm per-actor raw_linker_wasmos
    /// pattern that unblocks girder's `RawTvmActorInstance`):
    ///
    /// ```rust,ignore
    /// // Registered on a CoreImports composite; adapter dispatches
    /// // it against a wasmtime Linker<TvmHost> that carries the
    /// // per-actor TvmHost in its store data.
    /// async fn alloc(
    ///     &self,
    ///     ctx: &mut CoreImportContext<'_>,
    ///     args: Vec<CoreValue>,
    /// ) -> RuntimeResult<Vec<CoreValue>> {
    ///     let host = ctx.consumer_state::<TvmHost>().ok_or_else(|| {
    ///         RuntimeError::msg("raw_linker_wasmos: no TvmHost in ctx")
    ///     })?;
    ///     // ... use host.directory.alloc(...), etc.
    /// }
    /// ```
    pub fn consumer_state<T: 'static>(&mut self) -> Option<&mut T> {
        self.inner.consumer_state()?.downcast_mut::<T>()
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

// ─── Monomorphized "static" dispatch path (Phase 6.13 Session 3) ─
//
// The default `register` path stores `Arc<dyn CoreImportFn>` — one
// vtable indirection per guest→host call. Fine for most workloads;
// a real concern for perf-hot paths that fire millions of times a
// second (tvm-wasm's raw_linker.rs, which was the recon's motivating
// case per phase-6-9-tvm-wasm-recon.md).
//
// `register_static<F>` gives an alternative path that captures the
// handler by concrete type. Stored as an `Arc<dyn Any + Send + Sync>`
// (opaque to the adapter's iteration) + a monomorphized `invoke` fn
// pointer that already knows how to dispatch to `<F as CoreImportFn>
// ::call`. At call time the adapter does:
//
//   (invoke)(handler_ref, ctx, args)  // one direct fn-ptr call
//
// vs the dynamic path:
//
//   handler.call(ctx, args)           // one vtable indirection
//
// Both end up doing roughly one indirect call; the wins over the
// dynamic path come from:
//   * The `invoke` fn is a *direct* fn ptr (branch predictor
//     recognises it easily), not a vtable slot walk.
//   * The `invoke` body is monomorphized against F — when the
//     handler's call method is small enough to inline, LLVM can
//     collapse the whole thing into a leaf call.
//   * `Arc<F>` is cheaper to clone than `Arc<dyn CoreImportFn>`
//     when the adapter needs to hoist the handler out of the
//     BTreeMap into the closure (fewer fat-ptr operations).
//
// Micro-benchmark comparison (dynamic vs static) is deferred to
// Phase 6.9.b when tvm-wasm's raw_linker migration is measurable.
// The API is landed now so consumers don't have to re-migrate
// once the perf case triggers.

type StaticInvokeFn = for<'ctx> fn(
    handler: &'ctx (dyn Any + Send + Sync),
    ctx: &'ctx mut CoreImportContext<'_>,
    args: Vec<CoreValue>,
) -> Pin<Box<dyn Future<Output = RuntimeResult<Vec<CoreValue>>> + Send + 'ctx>>;

/// One monomorphized core-import handler + its type-erased
/// dispatch shim. Constructed by [`CoreImports::register_static`];
/// iterated by adapters via [`CoreImports::iter_static`].
///
/// The `Arc<dyn Any + Send + Sync>` storage lets `CoreImports`
/// hold registrations of heterogeneous types in a single map
/// keyed by `(module, name)`. The `invoke` fn ptr is
/// monomorphized against the concrete `F` at registration time —
/// each `register_static::<MyHandler>(...)` produces a distinct
/// function pointer that already knows how to downcast + call
/// `MyHandler::call` without a vtable walk.
#[derive(Clone)]
pub struct StaticCoreImport {
    handler: Arc<dyn Any + Send + Sync>,
    invoke: StaticInvokeFn,
}

impl StaticCoreImport {
    /// Adapter-facing. Dispatch to the concrete handler's `call`
    /// method via the monomorphized `invoke` fn pointer. Returns
    /// the future without polling; adapter awaits inside its
    /// own async body.
    pub fn call<'ctx>(
        &'ctx self,
        ctx: &'ctx mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> Pin<Box<dyn Future<Output = RuntimeResult<Vec<CoreValue>>> + Send + 'ctx>> {
        (self.invoke)(&*self.handler, ctx, args)
    }
}

impl std::fmt::Debug for StaticCoreImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticCoreImport")
            .field("handler_type", &(*self.handler).type_id())
            .finish_non_exhaustive()
    }
}

/// The set of core-module import registrations a caller is passing
/// through [`crate::ExecutionContext::with_core_imports`].
///
/// Registration key is `(module_name, function_name)` — mirrors the
/// core-Wasm two-level import namespace (e.g. `("env", "log")`).
///
/// # Dynamic vs static dispatch
///
/// Two registration paths, both live simultaneously:
///
///   * [`Self::register`] — `Arc<dyn CoreImportFn>`, dynamic
///     dispatch, existing shape. Fine for most workloads.
///   * [`Self::register_static`] — captures the handler by
///     concrete type, adapter iterates via [`Self::iter_static`]
///     and dispatches through a monomorphized fn pointer. Wins
///     when the per-call cost of the vtable walk matters
///     (perf-hot paths firing >1M times/sec).
///
/// Adapters MAY implement only the dynamic path (still complete
/// coverage) or both. Wasmtime v48 + edge implement both;
/// dynamic entries wire via `handler.call`, static entries via
/// `static_import.call(ctx, args)`.
#[derive(Default)]
pub struct CoreImports {
    /// `(module, name)` → callback. `BTreeMap` for deterministic
    /// iteration order (matches [`crate::HostImports`]).
    pub(crate) fns: BTreeMap<(String, String), Arc<dyn CoreImportFn>>,
    /// Phase 6.13 Session 3 — sibling storage for the
    /// monomorphized dispatch path. Same key shape; adapters
    /// iterate this separately from `fns` and dispatch through
    /// [`StaticCoreImport::call`].
    pub(crate) static_fns: BTreeMap<(String, String), StaticCoreImport>,
}

impl CoreImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self {
            fns: BTreeMap::new(),
            static_fns: BTreeMap::new(),
        }
    }

    /// Register a dynamic-dispatch callback for a `(module, name)`
    /// pair. The same pair registered twice keeps the LAST
    /// registration — silent override, matching
    /// [`crate::HostImports::register`].
    ///
    /// If the same `(module, name)` is registered via BOTH
    /// `register` and [`Self::register_static`], the static entry
    /// takes precedence — adapters check `static_fns` first.
    pub fn register(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        handler: Arc<dyn CoreImportFn>,
    ) -> Self {
        self.fns.insert((module.into(), name.into()), handler);
        self
    }

    /// Register a monomorphized-dispatch callback for a
    /// `(module, name)` pair. The handler `F` is captured by
    /// concrete type; adapters that support the static path
    /// (currently wasmtime v48 + edge) dispatch through a
    /// per-type fn pointer without vtable walks.
    ///
    /// Semantically equivalent to [`Self::register`] — same
    /// input arguments reach the handler, same return values
    /// flow back. The only difference is dispatch cost; use
    /// this on perf-hot paths, `register` elsewhere.
    ///
    /// Overrides an existing static registration on the same
    /// `(module, name)`. If a dynamic registration also exists
    /// on the same pair, the static one wins (see
    /// [`Self::register`] docs).
    pub fn register_static<F>(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: CoreImportFn,
    {
        // Monomorphized invoke shim — one per concrete F. The
        // downcast is infallible-by-construction (we know the
        // type because we own the handler) but we still Guard
        // against ABI mismatch via `expect`.
        let invoke: StaticInvokeFn = |handler, ctx, args| {
            let concrete: &F = handler
                .downcast_ref::<F>()
                .expect("StaticCoreImport dispatched with mismatched handler type");
            <F as CoreImportFn>::call(concrete, ctx, args)
        };
        self.static_fns.insert(
            (module.into(), name.into()),
            StaticCoreImport {
                handler: Arc::new(handler),
                invoke,
            },
        );
        self
    }

    /// Look up a dynamic handler. Adapter-facing.
    pub fn get(&self, module: &str, name: &str) -> Option<&Arc<dyn CoreImportFn>> {
        self.fns.get(&(module.to_string(), name.to_string()))
    }

    /// Look up a static (monomorphized) handler. Adapter-facing.
    /// Adapters that support both paths check this first; falling
    /// back to [`Self::get`] gives dynamic dispatch when no static
    /// registration exists for the `(module, name)` pair.
    pub fn get_static(&self, module: &str, name: &str) -> Option<&StaticCoreImport> {
        self.static_fns.get(&(module.to_string(), name.to_string()))
    }

    /// Iterate `((module, name), handler)` pairs for the dynamic
    /// registrations. Adapter-facing.
    pub fn iter(&self) -> impl Iterator<Item = (&(String, String), &Arc<dyn CoreImportFn>)> {
        self.fns.iter()
    }

    /// Iterate `((module, name), StaticCoreImport)` pairs for
    /// the monomorphized registrations. Adapter-facing.
    pub fn iter_static(&self) -> impl Iterator<Item = (&(String, String), &StaticCoreImport)> {
        self.static_fns.iter()
    }

    /// True when neither dynamic nor static registrations exist.
    pub fn is_empty(&self) -> bool {
        self.fns.is_empty() && self.static_fns.is_empty()
    }

    /// Combined count across dynamic + static registrations.
    /// Duplicated `(module, name)` pairs (registered on both
    /// paths) count as two.
    pub fn len(&self) -> usize {
        self.fns.len() + self.static_fns.len()
    }
}

// `Clone` implemented by-hand because auto-derive requires
// `Default` on generic type params; ours is Arc-shared internally
// so shallow clone works.
impl Clone for CoreImports {
    fn clone(&self) -> Self {
        Self {
            fns: self.fns.clone(),
            static_fns: self.static_fns.clone(),
        }
    }
}

impl std::fmt::Debug for CoreImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreImports")
            .field("fns", &self.fns.keys().collect::<Vec<_>>())
            .field("static_fns", &self.static_fns.keys().collect::<Vec<_>>())
            .finish()
    }
}
