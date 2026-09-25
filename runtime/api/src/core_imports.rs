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
//! Originally landed for the case where the host provides memory
//! via [`crate::SharedMemoryImports`] and import handlers operate
//! on `CoreValue` args only, without caller access. Phase 6.13
//! added the [`CoreImportContext`] surface for the sibling pattern
//! where guests EXPORT memory and host imports reach into it — the
//! wasmtime `Caller::get_export` pattern.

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
    fn guest_memory_read(&mut self, name: &str, offset: u64, dest: &mut [u8]) -> RuntimeResult<()>;

    /// Write `src` bytes into guest-exported memory `name`
    /// starting at `offset`.
    ///
    /// Errors as [`Self::guest_memory_read`], plus when the
    /// guest memory is read-only in the adapter's view (rare —
    /// only relevant for adapters that model read-only imports).
    fn guest_memory_write(&mut self, name: &str, offset: u64, src: &[u8]) -> RuntimeResult<()>;

    /// Return the current size of guest-exported memory `name`
    /// in BYTES. Multiply by [`crate::WASM_PAGE_SIZE`] if you
    /// need pages.
    fn guest_memory_size(&mut self, name: &str) -> RuntimeResult<u64>;

    /// Grow guest-exported memory `name` by `delta_pages` wasm
    /// pages (64 KiB each). Returns the previous page count on
    /// success; errors when the grow would exceed the memory's
    /// declared maximum (or the adapter's hard cap).
    fn guest_memory_grow(&mut self, name: &str, delta_pages: u64) -> RuntimeResult<u64>;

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
    /// The zero-copy perf-hot path — write bytes into guest
    /// memory without an intermediate buffer. Typical shape:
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
    /// [`crate::HostCallCtxImpl::consumer_state`]. Closes the
    /// per-actor state gap for consumers bridging a wasmtime-native
    /// raw core-imports linker into the wasmos composite: the
    /// bridge stashes `&mut S` (the consumer's store data) into the
    /// slot so wasmos-registered `CoreImportFn`s can reach it.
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

    /// JIT-pattern helper: compile a nested wasm module from raw
    /// bytes, instantiate it into the caller's store with an empty
    /// import namespace, retrieve its named exported function, grow
    /// the caller-exported `table_name` table by 1 slot, and
    /// initialize that slot with the funcref. Returns the new slot
    /// index (0-based).
    ///
    /// # Security posture
    ///
    /// **This is a dynamic wasm-code loading primitive** invoked
    /// only from inside a guest host-callback scope: the guest
    /// calls a host import that then invokes this method. The
    /// trust model is: the guest is the one requesting the
    /// install, so the guest-supplied bytes are self-generated.
    /// Adapters MUST NOT let this primitive be invoked with
    /// bytes originating outside the guest's own execution.
    ///
    /// The self-contained (empty-imports) shape means the
    /// installed child module can only touch state via what its
    /// own exports let the guest reach; it cannot import parent
    /// memory or table directly.
    ///
    /// ## Errors
    ///
    /// - `CapabilityUnavailable(wasmos:jit-install-into-table)` —
    ///   the adapter does not support nested-module compilation
    ///   into the caller's store.
    /// - `Internal` — module compile / instantiate failure, missing
    ///   named export, table not found, table grow rejected.
    ///
    /// ## Default
    ///
    /// Returns `CapabilityUnavailable`. Adapters that support the
    /// pattern (wasmtime v48; likely also edge) override with a
    /// concrete implementation.
    ///
    /// Backward-compatible: default keeps every existing
    /// [`CoreImportCtxImpl`] compiling.
    fn compile_module_and_install_into_table(
        &mut self,
        _module_bytes: &[u8],
        _export_func_name: &str,
        _table_name: &str,
    ) -> RuntimeResult<u32> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_JIT_INSTALL_INTO_TABLE,
                Vec::new(),
            ),
        ))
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
    pub fn guest_memory_write(&mut self, name: &str, offset: u64, src: &[u8]) -> RuntimeResult<()> {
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
    pub fn guest_memory_grow(&mut self, name: &str, delta_pages: u64) -> RuntimeResult<u64> {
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
    /// Example — a wasmos-registered core-import that dispatches
    /// against a consumer's per-instance store data:
    ///
    /// ```rust,ignore
    /// // Registered on a CoreImports composite; adapter dispatches
    /// // it against a wasmtime Linker<MyHost> that carries the
    /// // per-instance MyHost in its store data.
    /// async fn alloc(
    ///     &self,
    ///     ctx: &mut CoreImportContext<'_>,
    ///     args: Vec<CoreValue>,
    /// ) -> RuntimeResult<Vec<CoreValue>> {
    ///     let host = ctx.consumer_state::<MyHost>().ok_or_else(|| {
    ///         RuntimeError::msg("bridged handler: no MyHost in ctx")
    ///     })?;
    ///     // ... use host.alloc(...), etc.
    /// }
    /// ```
    pub fn consumer_state<T: 'static>(&mut self) -> Option<&mut T> {
        self.inner.consumer_state()?.downcast_mut::<T>()
    }

    /// JIT-pattern helper — see
    /// [`CoreImportCtxImpl::compile_module_and_install_into_table`].
    ///
    /// Compiles a nested wasm module from bytes, instantiates it
    /// into the caller's store, retrieves its named exported func,
    /// grows the caller's `table_name` table by 1 with that func as
    /// the initial value, and returns the new slot index.
    pub fn compile_module_and_install_into_table(
        &mut self,
        module_bytes: &[u8],
        export_func_name: &str,
        table_name: &str,
    ) -> RuntimeResult<u32> {
        self.inner
            .compile_module_and_install_into_table(module_bytes, export_func_name, table_name)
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
// second.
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
// Micro-benchmark comparison (dynamic vs static) is deferred
// until a perf-hot workload lands to measure against. The API
// is landed now so consumers don't have to re-migrate once the
// perf case triggers.

type StaticInvokeFn =
    for<'ctx> fn(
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
    /// ADR-0029 D2 follow-up (2026-09-01) — sibling storage for
    /// the typed-args + sync dispatch path. See
    /// [`Self::register_typed`] for the full rationale.
    pub(crate) typed_fns: BTreeMap<(String, String), TypedCoreImport>,
}

impl CoreImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self {
            fns: BTreeMap::new(),
            static_fns: BTreeMap::new(),
            typed_fns: BTreeMap::new(),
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

    /// ADR-0029 D2 follow-up (2026-09-01) — **typed-args + sync
    /// registration path**. Closes the largest remaining wasmos-side
    /// perf gap identified at Session 8's `wasmos_overhead` bench
    /// (~50-100ns per call for `Vec<CoreValue>` boxing on the
    /// existing dynamic + static dispatch paths, ~200-300ns for
    /// async future construction on the tokio bridge). Consumers
    /// with sync handlers whose arg + return shapes fit
    /// [`TypedCoreArgs`] + [`TypedCoreRet`] (i32/i64/f32/f64 +
    /// tuples up to arity 6, and `()` for unit) get:
    ///
    /// - No `Vec<CoreValue>` allocation on entry (args lift
    ///   directly from the adapter's native representation into the
    ///   handler's typed Rust args at the lift boundary).
    /// - No `Pin<Box<dyn Future>>` construction on the dispatch
    ///   closure (the handler is called synchronously from inside
    ///   the adapter's async body, not wrapped in an async block).
    ///
    /// Semantically equivalent to [`Self::register`] +
    /// [`Self::register_static`] for handlers whose shape fits;
    /// the wire behaviour is identical, only the per-call cost
    /// changes. Handlers that need async I/O, resource types, or
    /// arg shapes not covered by [`TypedCoreArgs`] stay on the
    /// existing paths.
    ///
    /// Example — a typed handler taking two i32 args and returning
    /// an i64 packed handle:
    ///
    /// ```rust,ignore
    /// let imports = CoreImports::new().register_typed(
    ///     "env",
    ///     "alloc",
    ///     |ctx: &mut CoreImportContext<'_>, (region_id, size): (i32, i32)| -> RuntimeResult<i64> {
    ///         // ... handler body ...
    ///         Ok(packed_handle)
    ///     },
    /// );
    /// ```
    ///
    /// Adapters that support the typed path (currently wasmtime
    /// v48 + edge — see [`Self::iter_typed`]) dispatch through
    /// the monomorphized per-registration invoke fn ptr. Adapters
    /// that don't fall back to the caller's dynamic +
    /// static-dispatch registrations for the same key (via
    /// [`Self::get`] / [`Self::get_static`]) — declare typed
    /// alongside a fallback if you need portable coverage.
    ///
    /// Overrides an existing typed registration on the same
    /// `(module, name)`. Precedence when multiple paths register
    /// the same key: typed > static > dynamic.
    pub fn register_typed<F, Args, Ret>(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: TypedCoreImportFn<Args, Ret>,
        Args: TypedCoreArgs,
        Ret: TypedCoreRet,
    {
        // Monomorphize the lift/lower + dispatch shim. The runtime
        // storage is Arc<dyn Any> like register_static; the fn ptr
        // knows the concrete F, Args, Ret at compile time so the
        // per-call cost is one indirect fn-ptr call + typed access.
        let invoke: TypedInvokeFn = |handler, ctx, raw_args| {
            let concrete: &F = handler
                .downcast_ref::<F>()
                .expect("TypedCoreImport dispatched with mismatched handler type");
            // Lift raw CoreValue vec (still constructed by the
            // adapter for the typed-path fallback) → typed Args.
            let args = Args::from_core_values(raw_args)?;
            let ret = <F as TypedCoreImportFn<Args, Ret>>::call(concrete, ctx, args)?;
            Ok(ret.to_core_values())
        };
        self.typed_fns.insert(
            (module.into(), name.into()),
            TypedCoreImport {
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

    /// Look up a typed handler. Adapter-facing.
    pub fn get_typed(&self, module: &str, name: &str) -> Option<&TypedCoreImport> {
        self.typed_fns.get(&(module.to_string(), name.to_string()))
    }

    /// Iterate `((module, name), TypedCoreImport)` pairs for the
    /// typed-args registrations. Adapter-facing. See
    /// [`Self::register_typed`].
    pub fn iter_typed(&self) -> impl Iterator<Item = (&(String, String), &TypedCoreImport)> {
        self.typed_fns.iter()
    }

    /// True when no registrations of any path exist.
    pub fn is_empty(&self) -> bool {
        self.fns.is_empty() && self.static_fns.is_empty() && self.typed_fns.is_empty()
    }

    /// Combined count across all dispatch paths (dynamic + static
    /// + typed). Duplicated `(module, name)` pairs across paths
    /// count once per path.
    pub fn len(&self) -> usize {
        self.fns.len() + self.static_fns.len() + self.typed_fns.len()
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
            typed_fns: self.typed_fns.clone(),
        }
    }
}

impl std::fmt::Debug for CoreImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreImports")
            .field("fns", &self.fns.keys().collect::<Vec<_>>())
            .field("static_fns", &self.static_fns.keys().collect::<Vec<_>>())
            .field("typed_fns", &self.typed_fns.keys().collect::<Vec<_>>())
            .finish()
    }
}

// ─── Typed-args + sync dispatch path (ADR-0029 D2 follow-up) ──────
//
// See CoreImports::register_typed for the full rationale. This block
// defines the trait surface (TypedCoreImportFn / TypedCoreArgs /
// TypedCoreRet) and blanket impls for the core-Wasm scalar shapes
// + tuple arities up to 6 (a common ceiling for raw core-import
// handlers). The storage type + dispatch fn ptr live here too,
// mirroring StaticCoreImport but with a synchronous invoke
// signature — the handler is called from inside the adapter's
// async body without a `Pin<Box<Future>>` wrap.

/// Sync + typed handler variant of [`CoreImportFn`]. Same call
/// semantics but with typed arguments + return, and a non-async
/// body — the adapter dispatches synchronously from inside its
/// async closure.
///
/// Automatically implemented for closures / fn pointers of shape
/// `fn(&mut CoreImportContext<'_>, Args) -> RuntimeResult<Ret>`.
pub trait TypedCoreImportFn<Args, Ret>: Send + Sync + 'static {
    /// Dispatch one core-Wasm import call with typed args + return.
    /// Adapter has already lifted the raw wasm values into `Args`;
    /// the handler produces `Ret` which the adapter lowers back to
    /// the native wasm return format.
    fn call(&self, ctx: &mut CoreImportContext<'_>, args: Args) -> RuntimeResult<Ret>;
}

impl<F, Args, Ret> TypedCoreImportFn<Args, Ret> for F
where
    F: Fn(&mut CoreImportContext<'_>, Args) -> RuntimeResult<Ret> + Send + Sync + 'static,
{
    fn call(&self, ctx: &mut CoreImportContext<'_>, args: Args) -> RuntimeResult<Ret> {
        (self)(ctx, args)
    }
}

/// Trait for types that can lift from a raw `Vec<CoreValue>` args
/// list into the handler's typed shape. Implemented for the core-
/// Wasm scalar types (`i32`, `i64`, `f32`, `f64`), `()`, and
/// tuples up to arity 6.
///
/// Adapters that support the typed path MAY skip the intermediate
/// `Vec<CoreValue>` construction entirely and lift directly from
/// native args (wasmtime's `Val::I32` etc) to the typed shape.
/// The Vec-based signature is the fallback + the shape the
/// [`CoreImports::register_typed`] shim uses.
pub trait TypedCoreArgs: Send + Sized + 'static {
    /// Lift a raw `Vec<CoreValue>` into the typed argument shape.
    /// Errors when the vec length doesn't match the tuple arity
    /// or when an element's `CoreValue` variant doesn't match the
    /// expected scalar type.
    fn from_core_values(vals: Vec<CoreValue>) -> RuntimeResult<Self>;
}

/// Trait for types that can lower into a `Vec<CoreValue>` return
/// list. Implemented for the same shape set as [`TypedCoreArgs`].
pub trait TypedCoreRet: Send + 'static {
    /// Lower this typed return value into a `Vec<CoreValue>` the
    /// adapter can encode back into native wasm return values.
    fn to_core_values(self) -> Vec<CoreValue>;
}

/// Priority 4 (2026-09-24) — marker for a Rust type a consumer
/// passes as typed args to a core-Wasm function via
/// [`crate::ModuleInstance::call_typed_function`] or
/// [`crate::TypedFunctionHandle::call`]. Semantic direction is the
/// mirror of [`TypedCoreRet`]: on the core-import HANDLER side,
/// `TypedCoreRet::to_core_values` lowers a handler's RETURN. On the
/// guest-function CALL side, the same `to_core_values` lowers the
/// consumer's ARGS. Blanket impl'd so any type in the
/// `TypedCoreRet` vocabulary (scalars, tuples up to arity 6, `()`)
/// is a valid Args shape at zero migration cost.
///
/// Sibling of [`crate::TypedExportArgs`] for the component-model
/// path — same shape trick, different Value type (CoreValue vs
/// Value).
pub trait TypedFunctionArgs: TypedCoreRet {}
impl<T: TypedCoreRet> TypedFunctionArgs for T {}

/// Priority 4 (2026-09-24) — marker for a Rust type a consumer
/// receives as the typed return from a core-Wasm function via
/// [`crate::ModuleInstance::call_typed_function`] or
/// [`crate::TypedFunctionHandle::call`]. Semantic direction is the
/// mirror of [`TypedCoreArgs`]: on the core-import HANDLER side,
/// `TypedCoreArgs::from_core_values` lifts arriving args. On the
/// guest-function CALL side, the same `from_core_values` lifts the
/// guest's returned Ret.
///
/// Sibling of [`crate::TypedExportRet`] for the core-module path.
pub trait TypedFunctionRet: TypedCoreArgs {}
impl<T: TypedCoreArgs> TypedFunctionRet for T {}

// ── Scalar impls (i32, i64, f32, f64) ──

macro_rules! typed_scalar_impl {
    ($ty:ty, $variant:ident) => {
        impl TypedCoreArgs for $ty {
            fn from_core_values(vals: Vec<CoreValue>) -> RuntimeResult<Self> {
                match vals.as_slice() {
                    [CoreValue::$variant(v)] => Ok(*v),
                    other => Err(crate::error::RuntimeError::msg(format!(
                        "TypedCoreArgs<{}>::from_core_values: expected [CoreValue::{}], got {:?}",
                        stringify!($ty),
                        stringify!($variant),
                        other,
                    ))),
                }
            }
        }
        impl TypedCoreRet for $ty {
            fn to_core_values(self) -> Vec<CoreValue> {
                vec![CoreValue::$variant(self)]
            }
        }
    };
}

typed_scalar_impl!(i32, I32);
typed_scalar_impl!(i64, I64);
typed_scalar_impl!(f32, F32);
typed_scalar_impl!(f64, F64);

// ── Unit `()` ──

impl TypedCoreArgs for () {
    fn from_core_values(vals: Vec<CoreValue>) -> RuntimeResult<Self> {
        if !vals.is_empty() {
            return Err(crate::error::RuntimeError::msg(format!(
                "TypedCoreArgs<()>::from_core_values: expected [], got {vals:?}"
            )));
        }
        Ok(())
    }
}
impl TypedCoreRet for () {
    fn to_core_values(self) -> Vec<CoreValue> {
        Vec::new()
    }
}

// ── Tuple impls (arity 2-6) ──
//
// Enough for every core-Wasm handler shape in raw_linker.rs. Higher
// arities can be added when a workload demands.

macro_rules! typed_tuple_impl {
    ($($ty:ident $idx:tt),+) => {
        impl<$($ty: TypedCoreArgs),+> TypedCoreArgs for ($($ty,)+) {
            fn from_core_values(vals: Vec<CoreValue>) -> RuntimeResult<Self> {
                // We need one CoreValue per tuple slot; each scalar
                // impl accepts a length-1 vec.
                let expected: usize = 0 $(+ { let _ = stringify!($ty); 1 })+;
                if vals.len() != expected {
                    return Err(crate::error::RuntimeError::msg(format!(
                        "TypedCoreArgs<tuple>: expected {} values, got {}",
                        expected, vals.len(),
                    )));
                }
                let mut iter = vals.into_iter();
                Ok(($(
                    $ty::from_core_values(vec![iter.next().unwrap()])?,
                )+))
            }
        }
        impl<$($ty: TypedCoreRet),+> TypedCoreRet for ($($ty,)+) {
            fn to_core_values(self) -> Vec<CoreValue> {
                let mut out = Vec::new();
                $(
                    out.extend(self.$idx.to_core_values());
                )+
                out
            }
        }
    };
}

typed_tuple_impl!(A 0, B 1);
typed_tuple_impl!(A 0, B 1, C 2);
typed_tuple_impl!(A 0, B 1, C 2, D 3);
typed_tuple_impl!(A 0, B 1, C 2, D 3, E 4);
typed_tuple_impl!(A 0, B 1, C 2, D 3, E 4, F 5);
typed_tuple_impl!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
typed_tuple_impl!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
typed_tuple_impl!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);

// ── Storage type + adapter dispatch signature ──

/// Function-pointer type the adapter calls to dispatch a
/// TypedCoreImport. Returns eagerly (sync — no future), letting
/// the adapter call it inside its own async body without an extra
/// `Box::pin(async { ... })` layer.
type TypedInvokeFn = for<'ctx> fn(
    handler: &'ctx (dyn Any + Send + Sync),
    ctx: &'ctx mut CoreImportContext<'_>,
    args: Vec<CoreValue>,
) -> RuntimeResult<Vec<CoreValue>>;

/// One typed-args + sync-dispatch handler registration. Sibling of
/// [`StaticCoreImport`]; the difference is the invoke fn ptr's
/// return type (`RuntimeResult<Vec<CoreValue>>` vs
/// `Pin<Box<dyn Future<...>>>`).
#[derive(Clone)]
pub struct TypedCoreImport {
    handler: Arc<dyn Any + Send + Sync>,
    invoke: TypedInvokeFn,
}

impl TypedCoreImport {
    /// Adapter-facing. Dispatch to the concrete handler's `call`
    /// method via the monomorphized invoke fn pointer. Returns
    /// synchronously — no future to await.
    pub fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        (self.invoke)(&*self.handler, ctx, args)
    }
}

impl std::fmt::Debug for TypedCoreImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedCoreImport")
            .field("handler_type", &(*self.handler).type_id())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Priority 4 (2026-09-24) — TypedFunctionArgs / TypedFunctionRet
    // are blanket-impl'd over the existing TypedCoreRet / TypedCoreArgs
    // vocabulary. Compile-only tests verify the marker traits resolve
    // at every scalar + tuple + unit shape girder-wasmtime's core
    // dispatch surfaces.

    #[test]
    fn typed_function_args_ret_reach_core_scalar_leaves() {
        fn args<T: TypedFunctionArgs>() {}
        fn ret<T: TypedFunctionRet>() {}
        args::<()>();
        args::<i32>();
        args::<i64>();
        args::<f32>();
        args::<f64>();
        args::<(i32, i64)>();
        args::<(i32, i32, i32, i32)>();
        ret::<()>();
        ret::<i32>();
        ret::<i64>();
        ret::<f32>();
        ret::<f64>();
        ret::<(i32, i64)>();
    }

    #[test]
    fn typed_function_args_round_trip_i32_pair() {
        // Priority 4 sketch consumer shape — girder's
        // Turn actor calls `handle(msg_ptr: i32, msg_len: i32) -> ()`.
        let args: (i32, i32) = (100, 42);
        let vals =
            <(i32, i32) as TypedCoreRet>::to_core_values(args);
        assert_eq!(vals.len(), 2);
        let round: (i32, i32) =
            <(i32, i32) as TypedCoreArgs>::from_core_values(vals).unwrap();
        assert_eq!(round, args);
    }

    #[test]
    fn typed_function_ret_round_trip_single_i64() {
        // Girder's Loop actor returns `next-turn() -> i64` (epoch).
        let ret_val: i64 = 12345678;
        let vals = <i64 as TypedCoreRet>::to_core_values(ret_val);
        assert_eq!(vals.len(), 1);
        let round: i64 =
            <i64 as TypedCoreArgs>::from_core_values(vals).unwrap();
        assert_eq!(round, ret_val);
    }
}
