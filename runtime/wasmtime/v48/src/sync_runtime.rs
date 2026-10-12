//! `SyncRuntime` + `SyncInstance` — synchronous facade over the
//! async wasmos-native `Runtime::instantiate` +
//! `Instance::call_export` path.
//!
//! ## Why this exists
//!
//! Consumers who use the escape-hatch bridges (`sync_bridge`,
//! `sync_bridge_resource`, `sync_export_bridge`) can drive guest
//! exports from sync code, but at the cost of holding wasmtime types
//! (`Store`, `Engine`, `Linker`, `Component`, `Instance`) in
//! consumer signatures — the last direct wasmtime references left
//! after `SyncStoreState<T>` retires the WasiView boilerplate.
//!
//! The wasmos-native path is where those wasmtime references
//! finally disappear. But every `Runtime` trait method is
//! `async fn` — moving off the escape hatch means absorbing the
//! sync→async cascade across every host handler, every test, and
//! every driver-core / handler / dot-command entry point.
//!
//! This module lets mid-migration consumers reach the wasmos-native
//! path from sync code without that cascade: the wrapper owns a
//! private tokio runtime and `block_on`s each async `Runtime` /
//! `Instance` method internally. Consumer surface stays sync.
//!
//! ## When to use this vs the escape hatch
//!
//! - **Escape hatch (`sync_bridge_resource::install_host_call`)** —
//!   for consumers who need a caller-owned `wasmtime::Linker<S>` +
//!   `Store<S>` (e.g. because they want fine-grained WASI opt-out
//!   or already have a `Store` from another code path they're
//!   splicing into). `SyncStoreState<T>` reduces the boilerplate.
//! - **Sync facade (`SyncRuntime`)** — for consumers who want the
//!   full wasmos-native path (no direct wasmtime references in
//!   their code) but can't move to `async fn` yet.
//!
//! Both remain valid targets during Path B; the escape hatch is
//! not deprecated by this landing.
//!
//! ## Runtime lifecycle
//!
//! [`SyncRuntime::new`] builds a private
//! `tokio::runtime::Runtime` with `rt-multi-thread` + `time`
//! features enabled (the minimum the v48 adapter needs for
//! `tokio::spawn`, `spawn_blocking`, `time::timeout`, and
//! wasi:http's oneshot channels). [`SyncInstance`] holds an
//! `Arc<tokio::runtime::Runtime>` alongside its wasmos `Instance`,
//! so instances outlive the `SyncRuntime` cleanly (the runtime
//! drops when the last `SyncInstance` / `SyncRuntime` referencing
//! it drops).
//!
//! ## Gated behind `sync-facade` Cargo feature
//!
//! The `sync-facade` feature widens the crate's tokio feature set;
//! consumers who don't need the wrapper stay lean. Enable with
//! `wasmos-runtime-wasmtime-v48 = { version = "…", features = ["sync-facade"] }`.

use std::sync::Arc;

use futures::future::FutureExt;
use tokio::runtime::Runtime as TokioRuntime;

/// Construct the private tokio multi-thread runtime `SyncRuntime`
/// wraps.
///
/// `TokioRuntime::new()` calls `Runtime::new` which builds a
/// multi-thread scheduler. When the CALLER thread is already inside
/// another tokio runtime (`#[tokio::test]`, an axum handler, any
/// async context), constructing the new runtime panics with
/// `Cannot start a runtime from within a runtime.`. That panic
/// blocks every `SyncRuntime::new` call made from within an outer
/// runtime — which is the natural pattern for test setup and any
/// consumer that mixes sync + async in the same process.
///
/// Fix: build the runtime on a dedicated OS thread via
/// `std::thread::scope`. That thread is never inside a tokio
/// scheduler, so `Runtime::new` runs unconditionally safely; scope
/// joins before returning, so no reference to the caller-context
/// leaks into the child thread. The constructed `TokioRuntime` is
/// still usable from any thread once returned.
fn build_private_tokio_runtime(caller: &'static str) -> RuntimeResult<TokioRuntime> {
    let mut slot: Option<Result<TokioRuntime, std::io::Error>> = None;
    let slot_ref = &mut slot;
    std::thread::scope(|s| {
        s.spawn(move || {
            *slot_ref = Some(TokioRuntime::new());
        });
    });
    slot.expect("std::thread::scope joined")
        .map_err(|e| RuntimeError::msg(format!("{caller}: build private tokio runtime: {e}")))
}

/// Block on `fut` using `tokio_rt`, isolating from any outer tokio
/// runtime the caller might already be inside.
///
/// The naive `tokio_rt.block_on(fut)` panics with
/// `Cannot start a runtime from within a runtime.` when the caller
/// thread is already driving a tokio runtime — the exact scenario
/// every sync-over-async facade hits when consumers mix async code
/// (axum handlers, `#[tokio::test]`) with sync code (this facade,
/// `Lookup`, `NpiCatalog`, `#[host_iface(sync)]`-style host bindings).
///
/// Isolation strategy depends on the outer runtime's flavor:
///
/// - **Multi-thread outer runtime**: use
///   [`tokio::task::block_in_place`] to move the current thread
///   aside from the outer scheduler while we `block_on` our private
///   runtime. Cheap — no extra thread.
///
/// - **Current-thread outer runtime** (or no runtime at all): use
///   a scoped OS thread via [`std::thread::scope`]. The child thread
///   has no runtime context, so `block_on` is safe there.
///
/// The choice is made at each call site by asking the outer runtime
/// directly (via a `try_current().and_then(Handle::runtime_flavor)`
/// probe — falls back to the OS-thread path on error).
fn safe_block_on<F: std::future::Future + Send>(tokio_rt: &TokioRuntime, fut: F) -> F::Output
where
    F::Output: Send,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| tokio_rt.block_on(fut))
        }
        Ok(_) => {
            // Current-thread outer runtime — block_in_place would
            // panic. Detach to a fresh OS thread instead.
            block_on_via_scoped_thread(tokio_rt, fut)
        }
        Err(_) => tokio_rt.block_on(fut),
    }
}

fn block_on_via_scoped_thread<F: std::future::Future + Send>(
    tokio_rt: &TokioRuntime,
    fut: F,
) -> F::Output
where
    F::Output: Send,
{
    let mut slot: Option<F::Output> = None;
    let slot_ref = &mut slot;
    std::thread::scope(|s| {
        s.spawn(move || {
            *slot_ref = Some(tokio_rt.block_on(fut));
        });
    });
    slot.expect("std::thread::scope joined")
}
use wasmos_runtime_api::{
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HttpRequest,
    HttpResponse, Instance, RuntimeConfig, RuntimeError, RuntimeMetadata, RuntimeResult, Value,
    runtime::Runtime,
};

use crate::WasmtimeV48Runtime;

/// Drive an already-synchronous future to completion without
/// entering any executor context on the current thread. Used by
/// the sync-dispatch facade paths where the inner `async fn` body
/// hits no `.await` point and is guaranteed to be Ready on first
/// poll. Panics if the future returns `Poll::Pending` — that would
/// indicate a bug (an actual `.await` reached under sync_dispatch,
/// which should be impossible by construction) and callers must
/// not silently deadlock on it.
fn sync_dispatch_now_or_never<F, R>(fut: F, site: &'static str) -> R
where
    F: std::future::Future<Output = R>,
{
    fut.now_or_never().unwrap_or_else(|| {
        panic!(
            "sync_dispatch bug at {site}: inner future returned Poll::Pending — \
             the adapter is expected to hit no `.await` under sync_dispatch"
        )
    })
}

/// Synchronous facade over [`WasmtimeV48Runtime`]. Owns a private
/// `tokio::runtime::Runtime` and mirrors the async `Runtime` trait's
/// component-side methods as sync fns. See the module docs for
/// design rationale and when to use vs the escape-hatch bridges.
///
/// Not `Clone` — the underlying tokio runtime shouldn't be shared
/// between `SyncRuntime` instances (each should own its own to
/// keep instance-lifetime semantics clean). Clone the produced
/// [`SyncInstance`]s' `Arc<TokioRuntime>` handle instead if you
/// need to fan out.
pub struct SyncRuntime {
    inner: WasmtimeV48Runtime,
    // Option so Drop can `.take()` out the Arc and drop it on a
    // dedicated OS thread (see impl Drop below for the full
    // nested-runtime-shutdown rationale).
    tokio_rt: Option<Arc<TokioRuntime>>,
}

impl SyncRuntime {
    /// Build a fresh `SyncRuntime` from a wasmos [`RuntimeConfig`].
    /// Builds the underlying `WasmtimeV48Runtime` + a private
    /// `rt-multi-thread` + `time`-enabled tokio runtime.
    ///
    /// The tokio runtime lives inside this `SyncRuntime` and every
    /// [`SyncInstance`] it produces — dropped when the last
    /// reference goes away.
    pub fn new(config: RuntimeConfig) -> RuntimeResult<Self> {
        let tokio_rt = build_private_tokio_runtime("SyncRuntime::new")?;
        let inner = WasmtimeV48Runtime::new(config)?;
        Ok(Self {
            inner,
            tokio_rt: Some(Arc::new(tokio_rt)),
        })
    }

    /// Wrap an already-built `WasmtimeV48Runtime`. Useful when the
    /// consumer wants to configure the adapter directly and then
    /// hand it to the sync facade.
    pub fn from_runtime(inner: WasmtimeV48Runtime) -> RuntimeResult<Self> {
        let tokio_rt = build_private_tokio_runtime("SyncRuntime::from_runtime")?;
        Ok(Self {
            inner,
            tokio_rt: Some(Arc::new(tokio_rt)),
        })
    }

    /// Internal accessor — every method uses this to reach the
    /// private tokio runtime (the Option<Arc<_>> wrapper exists
    /// only so Drop can take ownership for scoped-thread shutdown).
    fn tokio_rt(&self) -> &Arc<TokioRuntime> {
        self.tokio_rt
            .as_ref()
            .expect("tokio_rt is only None during Drop; method calls after drop are impossible")
    }

    /// Runtime metadata pass-through. Cheap; no async work.
    pub fn metadata(&self) -> &RuntimeMetadata {
        self.inner.metadata()
    }

    /// Sync mirror of [`Runtime::compile_component`].
    pub fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        safe_block_on(
            self.tokio_rt(),
            self.inner.compile_component(source, options),
        )
    }

    /// Sync mirror of [`Runtime::instantiate`]. Returns a
    /// [`SyncInstance`] that shares the private tokio runtime.
    pub fn instantiate(
        &self,
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<SyncInstance> {
        let mut inst = safe_block_on(self.tokio_rt(), self.inner.instantiate(component, context))?;
        // Pick up the Instance-level auto-derived `sync_dispatch` —
        // runtime.instantiate() flips it true when all host imports
        // are `#[host_iface(sync)]`-shaped (so `add_to_linker_sync`
        // is wired), independent of the legacy-sync-dispatch config
        // field. SyncInstance needs this to skip the tokio-ambient
        // `block_on` path on dispatch — necessary when the caller
        // runs the sync facade from inside a `#[tokio::test]` outer
        // runtime (axum handlers + spawn_blocking), since
        // wasmtime-wasi's `in_tokio` panics with "Cannot start a
        // runtime from within a runtime" if it finds our tokio_rt
        // as the ambient Handle.
        let auto_sync = inst
            .as_any_mut()
            .and_then(|a| a.downcast_mut::<crate::instance::WasmtimeInstance>())
            .map(|w| w.sync_dispatch)
            .unwrap_or(false);
        Ok(SyncInstance {
            inner: inst,
            tokio_rt: Some(Arc::clone(self.tokio_rt())),
            sync_dispatch: self.inner.is_sync_dispatch() || auto_sync,
        })
    }
}

/// Dropping a `tokio::runtime::Runtime` from inside an outer tokio
/// runtime panics with "Cannot drop a runtime in a context where
/// blocking is not allowed" — the private runtime's blocking-
/// shutdown pool wants to drain on the dropping thread, which the
/// outer scheduler refuses. Consumers like `cognition-openai-
/// server`'s `#[tokio::test]` HTTP tests hit this when a
/// `SyncRuntime` goes out of scope inside the test future.
///
/// Fix: detach the Arc<TokioRuntime> and drop it on a dedicated OS
/// thread via `std::thread::scope`. The scoped thread has no tokio
/// context, so the private runtime's shutdown drains uneventfully.
/// `std::thread::scope` joins before `Drop` returns, so the
/// shutdown is still synchronous from the caller's perspective.
///
/// If the Arc still has outstanding references (shared with a
/// `SyncInstance`), dropping the Arc here just decrements the
/// count without touching the inner runtime — the LAST referrer
/// pays the shutdown cost. That means Drop runs cheaply here most
/// of the time; the OS-thread detach only matters on the final
/// drop. Every other `SyncInstance` has the same Drop impl so the
/// property holds regardless of drop order.
impl Drop for SyncRuntime {
    fn drop(&mut self) {
        if let Some(arc) = self.tokio_rt.take() {
            drop_arc_tokio_runtime_safely(arc);
        }
    }
}

/// Drop `arc` on a scoped OS thread. If the Arc still has
/// outstanding references, the inner tokio runtime isn't dropped
/// here and the overhead is a thread spawn/join — tolerable; the
/// alternative (panic from nested runtime drop) is unacceptable.
pub(crate) fn drop_arc_tokio_runtime_safely(arc: Arc<TokioRuntime>) {
    std::thread::scope(|s| {
        s.spawn(move || {
            drop(arc);
        });
    });
}

/// Synchronous facade over [`Instance`]. Shares the private tokio
/// runtime with the [`SyncRuntime`] that produced it via an
/// `Arc<TokioRuntime>`.
///
/// Every method `block_on`s the underlying async `Instance` method,
/// EXCEPT when the runtime was built with
/// `RuntimeConfig::sync_dispatch(true)`. Under sync_dispatch, the
/// facade skips `tokio.block_on` on the paths that would otherwise
/// enter the private tokio runtime as an ambient Handle — the inner
/// adapter methods are already sync-shaped in that mode, and leaving
/// the tokio Handle unentered is what lets a nested wasmtime-wasi
/// host body (invoked via a callback that fires under
/// `call_export_reentrant`) start its own fresh runtime instead of
/// panicking with "Cannot start a runtime from within a runtime".
///
/// Handler-side host imports registered on the wasmos-native path
/// (`HostImports::register` / `register_sync`) run inside the
/// same tokio runtime (async dispatch mode) or synchronously
/// via `SyncHostCallAdapter` (sync_dispatch mode).
pub struct SyncInstance {
    inner: Instance,
    tokio_rt: Option<Arc<TokioRuntime>>,
    /// Snapshot of `RuntimeConfig::sync_dispatch` at instantiate
    /// time. When true, the facade methods skip `tokio.block_on`.
    sync_dispatch: bool,
}

impl SyncInstance {
    /// Sync mirror of [`Instance::call_export`].
    ///
    /// Under `sync_dispatch`, `inner.call_export` is already
    /// synchronous — its `async fn` body hits no `.await` point
    /// (it dispatches through wasmtime's sync `Func::call` via
    /// `invoke_func_sync`), so the returned future is Ready on
    /// first poll. We drive it with `.now_or_never()` rather than
    /// any `block_on` variant — critically, `now_or_never` does
    /// NOT enter any executor context on the current thread, so
    /// (a) a nested wasmtime-wasi host body reached via a callback
    /// can `Handle::try_current() → Err` and start its own fresh
    /// runtime, and (b) a nested SyncInstance dispatch that also
    /// runs under sync_dispatch doesn't trip
    /// `futures::executor`'s "cannot execute LocalPool from within
    /// another executor" guard.
    pub fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        if self.sync_dispatch {
            sync_dispatch_now_or_never(self.inner.call_export(name, args), "call_export")
        } else {
            let rt = Arc::clone(self.tokio_rt());
            safe_block_on(&rt, self.inner.call_export(name, args))
        }
    }

    /// Priority 3 follow-up (2026-09-24) — typed variant of
    /// [`Self::call_export`]. Sync mirror of
    /// [`wasmos_runtime_api::Instance::call_typed_export`]. Args
    /// lower via the wasmos typed vocabulary + Ret lifts from the
    /// returned `Vec<Value>`. Same `sync_dispatch` gating and
    /// `now_or_never` vs `block_on` shape as `call_export`.
    ///
    /// Retires the pattern where consumers manually construct
    /// `&[Value::S32(x), Value::S32(y), ...]` args + match on
    /// `Vec<Value>` returns.
    ///
    /// Consumer migration example:
    ///
    /// ```rust,ignore
    /// // Before:
    /// match sync_inst.call_export("add", &[Value::S32(5), Value::S32(7)])? {
    ///     ref v => match v.as_slice() { [Value::S32(n)] => *n, _ => return Err(...) },
    /// }
    ///
    /// // After:
    /// let (n,): (i32,) = sync_inst.call_typed_export("add", (5i32, 7i32))?;
    /// ```
    pub fn call_typed_export<Args, Ret>(&mut self, name: &str, args: Args) -> RuntimeResult<Ret>
    where
        Args: wasmos_runtime_api::TypedExportArgs,
        Ret: wasmos_runtime_api::TypedExportRet,
    {
        let vals = <Args as wasmos_runtime_api::TypedHostRet>::to_values(args);
        let out = self.call_export(name, &vals)?;
        <Ret as wasmos_runtime_api::TypedHostArgs>::from_values(out)
    }

    /// Sync mirror of [`Instance::call_wasi_command`]. Convenience
    /// for wasi:cli/run components. See [`Self::call_export`] for
    /// the sync_dispatch rationale.
    pub fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        if self.sync_dispatch {
            sync_dispatch_now_or_never(self.inner.call_wasi_command(), "call_wasi_command")
        } else {
            let rt = Arc::clone(self.tokio_rt());
            safe_block_on(&rt, self.inner.call_wasi_command())
        }
    }

    /// Sync mirror of [`Instance::call_wasi_http_incoming_handler`].
    /// Convenience for wasi:http/proxy components.
    ///
    /// Under `sync_dispatch`, the inner future dispatches through
    /// the sync `wasi:http/proxy` binding (`proxy_sync` on the
    /// underlying `WasmtimeInstance`) — its `call_handle(...)` is
    /// synchronous, the receiver/body-collect are driven with
    /// `try_recv` + `now_or_never`, and no `.await` yield-point is
    /// reached; the returned future is Ready on first poll. Drive it
    /// with `now_or_never` for the same reason `call_export` /
    /// `call_wasi_command` do: staying out of `tokio.block_on` lets
    /// wasmtime-wasi's `in_tokio` observe no ambient runtime and
    /// spin up its own mini-runtime for host-side async work,
    /// instead of hitting "Cannot start a runtime from within a
    /// runtime". Streaming responses (guest sets response early and
    /// keeps writing body after handle returns) are NOT supported on
    /// this path — see the `proxy_sync` doc-comment on
    /// `WasmtimeInstance` for the rationale.
    pub fn call_wasi_http_incoming_handler(
        &mut self,
        request: HttpRequest,
    ) -> RuntimeResult<HttpResponse> {
        if self.sync_dispatch {
            sync_dispatch_now_or_never(
                self.inner.call_wasi_http_incoming_handler(request),
                "call_wasi_http_incoming_handler",
            )
        } else {
            let rt = Arc::clone(self.tokio_rt());
            safe_block_on(
                &rt,
                self.inner.call_wasi_http_incoming_handler(request),
            )
        }
    }

    /// Escape hatch back to the async surface. Consumers who need
    /// a specific async operation this facade doesn't mirror can
    /// borrow the inner `Instance` and drive it themselves through
    /// [`Self::tokio_runtime`].
    pub fn as_async_mut(&mut self) -> &mut Instance {
        &mut self.inner
    }

    /// Sync mirror of [`Instance::consumer_state_mut`]. Reach the
    /// per-instance consumer state supplied via
    /// [`wasmos_runtime_api::ExecutionContext::consumer_state`] at
    /// instantiate time — from outer sync code, without a host
    /// callback.
    pub fn consumer_state_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.inner.consumer_state_mut()
    }

    /// The tokio runtime handle backing this instance. Consumers
    /// who need to `block_on` an async operation this facade
    /// doesn't mirror can pair this with [`Self::as_async_mut`].
    pub fn tokio_runtime(&self) -> &Arc<TokioRuntime> {
        self.tokio_rt()
    }

    /// Internal accessor — the Option<Arc<_>> wrapper exists only
    /// so `Drop` can take ownership for scoped-thread shutdown
    /// (see `impl Drop for SyncInstance` below).
    fn tokio_rt(&self) -> &Arc<TokioRuntime> {
        self.tokio_rt
            .as_ref()
            .expect("tokio_rt is only None during Drop; method calls after drop are impossible")
    }

    /// Reentrant-safe sibling of [`Self::call_export`].
    ///
    /// [`Self::call_export`] internally uses `tokio.block_on` on
    /// this instance's private tokio runtime. That is invalid when
    /// the caller is already running inside a DIFFERENT tokio
    /// runtime — tokio's multi-threaded scheduler traps
    /// unconditionally with the "Cannot start a runtime from
    /// within a runtime" panic. Consumers that embed a
    /// `SyncInstance` inside their own tokio-driven pipeline
    /// (external consumers running their own `SyncRuntime`,
    /// `#[tokio::main]` binaries, integration tests using
    /// `#[tokio::test]`) reach this path any time their host
    /// handler wants to call back into the ducklink-hosted
    /// instance.
    ///
    /// This method dispatches synchronously via wasmtime's
    /// `Func::call` (through the same `invoke_func_sync` path
    /// [`SyncCrossInstanceHandle::call_export_via_store`] uses),
    /// bypassing the private tokio runtime entirely. Safe from
    /// any sync context, including within another runtime's
    /// executor thread.
    ///
    /// # When to prefer this over `call_export`
    ///
    /// - You are inside a tokio runtime not owned by this
    ///   `SyncRuntime` (the panic condition above).
    /// - You want same-instance dispatch that doesn't burn a
    ///   `block_on` thread hop per call.
    ///
    /// `call_export`'s async-driven path stays valid for callers
    /// on wasmos's own runtime and callers that need async
    /// component-model features (streams / futures / etc.) that
    /// require the async execution machinery.
    ///
    /// Semantics otherwise match [`Self::call_export`]: same
    /// `iface#method`-or-bare-name form, same `Value::Resource`
    /// marshalling through the store's per-instance resource
    /// table, same `RuntimeError` taxonomy.
    pub fn call_export_reentrant(
        &mut self,
        name: &str,
        args: &[wasmos_runtime_api::Value],
    ) -> wasmos_runtime_api::RuntimeResult<Vec<wasmos_runtime_api::Value>> {
        use wasmtime::AsContextMut;
        let wt = self
            .inner
            .as_any_mut()
            .and_then(|a| a.downcast_mut::<crate::instance::WasmtimeInstance>())
            .expect(
                "SyncInstance::call_export_reentrant: inner Instance is not a WasmtimeInstance",
            );
        let instance = wt.raw;
        let func = crate::instance::resolve_export(&instance, wt.store.as_context_mut(), name)?;
        crate::instance::invoke_func_sync(func, wt.store.as_context_mut(), args)
    }

    /// Priority 3 follow-up (2026-09-24) — typed variant of
    /// [`Self::call_export_reentrant`]. Consumer supplies typed Args
    /// lowering to `Vec<Value>` via the wasmos typed vocabulary,
    /// receives typed Ret lifted from the returned `Vec<Value>`.
    /// Same reentry-shape as `call_export_reentrant` (uses the
    /// sync `WasmtimeInstance` bypass rather than the async
    /// InstancePre stack); retires the `Vec<Value>` boilerplate at
    /// consumer sites.
    ///
    /// Primary consumer: ducklink's 15+ per-extension callback
    /// dispatch sites (`sync_inst.call_export_reentrant("iface#method",
    /// &args)`), where the args and returns follow known WIT
    /// interface shapes and were being hand-marshalled through
    /// `Vec<Value>`.
    pub fn call_typed_export_reentrant<Args, Ret>(
        &mut self,
        name: &str,
        args: Args,
    ) -> wasmos_runtime_api::RuntimeResult<Ret>
    where
        Args: wasmos_runtime_api::TypedExportArgs,
        Ret: wasmos_runtime_api::TypedExportRet,
    {
        let vals = <Args as wasmos_runtime_api::TypedHostRet>::to_values(args);
        let out = self.call_export_reentrant(name, &vals)?;
        <Ret as wasmos_runtime_api::TypedHostArgs>::from_values(out)
    }

    /// Drop a guest resource identified by its wasmos-native
    /// `(store_id, handle_id)` — the fields carried inside
    /// [`Value::Resource`]. Consumes the entry from the store's
    /// per-instance resource table and calls wasmtime's
    /// `ResourceAny::resource_drop` against the store.
    ///
    /// Provided so consumers holding [`Value::Resource`] as their
    /// canonical resource-handle shape can drop resources without
    /// ever naming `wasmtime::component::ResourceAny` themselves.
    /// Complements [`Self::call_export`]'s wasmos-native resource
    /// marshalling on the dispatch side.
    ///
    /// # Errors
    ///
    /// - `RuntimeError::Internal` naming the missing
    ///   `(store_id, handle_id)` when the resource is not in this
    ///   instance's table (already dropped, wrong store, or was
    ///   never minted here).
    /// - `RuntimeError::Internal` wrapping wasmtime's trap when
    ///   the guest's canonical-ABI destructor traps.
    pub fn resource_drop(&mut self, store_id: u64, handle_id: u64) -> RuntimeResult<()> {
        use wasmtime::AsContextMut;
        let wt = self
            .inner
            .as_any_mut()
            .and_then(|a| a.downcast_mut::<crate::instance::WasmtimeInstance>())
            .expect("SyncInstance::resource_drop: inner Instance is not a WasmtimeInstance");
        let ra = wt
            .store
            .data_mut()
            .take_resource(store_id, handle_id)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "SyncInstance::resource_drop: no resource for \
                     (store_id={store_id}, handle_id={handle_id}) — \
                     either already dropped, wrong store, or never registered"
                ))
            })?;
        ra.resource_drop(wt.store.as_context_mut()).map_err(|e| {
            RuntimeError::msg(format!(
                "SyncInstance::resource_drop: guest destructor trapped: {e}"
            ))
        })
    }

    /// ADR-0029 Phase 6.24 — adapter-internal unsafe primitive for
    /// **cross-instance sync reentry**. See
    /// [`docs/design/runtime-abstraction/phase-6-24-cross-instance-sync-reentry.md`].
    ///
    /// Snapshots opaque raw handles into this instance's underlying
    /// wasmtime store + component instance, packaged as a
    /// [`SyncCrossInstanceHandle`]. Consumers typically stash the
    /// returned handle in TLS at the top of a callback pipeline
    /// (via an RAII guard) and read it back from a deeper sync host
    /// handler running on a DIFFERENT `SyncInstance` to dispatch a
    /// nested export on this one.
    ///
    /// This complements [`wasmos_runtime_api::ReentryCapability::call_export_sync`]
    /// (same-instance reentry, Phase 6.22) — the two primitives
    /// address disjoint reentry shapes.
    ///
    /// # Safety
    ///
    /// See [`SyncCrossInstanceHandle::call_export_sync`] for the
    /// full invariant list. Summary: target must be quiescent,
    /// same-thread dispatch, no aliasing borrows. This primitive
    /// does NOT require `allow_host_callback_reentry = true` —
    /// unlike Phase 6.22's same-instance reentry, cross-instance
    /// dispatch works under the default async component-model
    /// config too.
    pub unsafe fn cross_instance_reentry_handle(&mut self) -> SyncCrossInstanceHandle {
        // Reach the concrete WasmtimeInstance through the
        // adapter-internal downcast seam.
        let wt = self
            .inner
            .as_any_mut()
            .and_then(|a| a.downcast_mut::<crate::instance::WasmtimeInstance>())
            .expect(
                "SyncInstance::cross_instance_reentry_handle: inner Instance is \
                 not a WasmtimeInstance — indicates the SyncInstance was built \
                 from a non-wasmtime-v48 adapter's Instance, which is an \
                 API-level type error caught here rather than silently misusing \
                 the wrong runtime",
            );
        SyncCrossInstanceHandle {
            store_ptr: (&mut wt.store) as *mut wasmtime::Store<crate::host_state::AdapterHostState>,
            instance: wt.raw,
            adapter_id: crate::ADAPTER_IDENTITY,
        }
    }
}

/// Mirrors `impl Drop for SyncRuntime` — drops the Arc<TokioRuntime>
/// on a scoped OS thread so dropping from inside an outer tokio
/// runtime (`#[tokio::test]`, axum HTTP handlers, etc.) doesn't
/// panic with "Cannot drop a runtime in a context where blocking
/// is not allowed". If the Arc still has outstanding references,
/// the inner tokio runtime isn't dropped here and the overhead is
/// a thread spawn/join; the final referrer pays the shutdown cost.
impl Drop for SyncInstance {
    fn drop(&mut self) {
        if let Some(arc) = self.tokio_rt.take() {
            drop_arc_tokio_runtime_safely(arc);
        }
    }
}

/// ADR-0029 Phase 6.24 — adapter-internal unsafe handle for
/// cross-instance sync reentry. Constructed by
/// [`SyncInstance::cross_instance_reentry_handle`]; used from a
/// sync host handler running on a DIFFERENT `SyncInstance` to
/// dispatch a nested export on the source.
///
/// `Copy` so consumers can stash the handle in TLS, per-frame RAII
/// guards, or any other data structure that needs to pass it across
/// callback boundaries.
///
/// See
/// [`docs/design/runtime-abstraction/phase-6-24-cross-instance-sync-reentry.md`]
/// for the design and safety rationale.
#[derive(Clone, Copy)]
pub struct SyncCrossInstanceHandle {
    // Opaque to the consumer — kept as raw pointer / Copy handle so
    // the whole struct is Copy without exposing wasmtime types in
    // the field API.
    store_ptr: *mut wasmtime::Store<crate::host_state::AdapterHostState>,
    instance: wasmtime::component::Instance,
    adapter_id: &'static str,
}

// SAFETY: the handle is a bag of raw pointers; the invariants that
// make it safe are documented on the accessor and use methods, not
// on the type. Send + Sync so consumers can stash the handle in TLS
// / shared state alongside the reentry guard; single-thread pin is
// required by dispatch semantics, not by the type-level bounds.
unsafe impl Send for SyncCrossInstanceHandle {}
unsafe impl Sync for SyncCrossInstanceHandle {}

impl SyncCrossInstanceHandle {
    /// Dispatch a nested guest export on the source `SyncInstance`
    /// synchronously. Semantics match
    /// [`SyncInstance::call_export`] with resource marshalling
    /// delegated to the caller's
    /// [`crate::sync_export_bridge::ExportResourceTable`] — matches
    /// the shape ducklink's existing
    /// `sync_export_bridge::call_export_with_resources` entry point
    /// uses today.
    ///
    /// Unlike Phase 6.22's same-instance
    /// [`wasmos_runtime_api::ReentryCapability::call_export_sync`],
    /// this primitive does NOT require
    /// `allow_host_callback_reentry = true` on the source's
    /// `RuntimeConfig` — wasmtime's `may_enter` gate on the source
    /// has no "already-entered" state to reject the entry, because
    /// what's entered is the CALLER's instance, not this one. See
    /// `tests/cross_instance_sync_reentry.rs::cross_instance_sync_reentry_works_under_default_config`.
    ///
    /// # Safety
    ///
    /// - The source `SyncInstance` must still be alive at dispatch
    ///   time (the returned handle does not keep it alive).
    /// - The source `SyncInstance` must be QUIESCENT (no
    ///   `call_export` in progress on it) at the moment this method
    ///   is invoked.
    /// - This call must happen on the same OS thread that would
    ///   drive `SyncInstance::call_export` on the source directly.
    /// - No other `&mut Store` / `&Instance` borrow may be active
    ///   on the source at dispatch time.
    ///
    /// Violating any invariant is UB.
    pub unsafe fn call_export_sync(
        &mut self,
        interface: Option<&str>,
        method: &str,
        args: &[wasmos_runtime_api::Value],
        resources: &mut crate::sync_export_bridge::ExportResourceTable,
    ) -> wasmos_runtime_api::RuntimeResult<Vec<wasmos_runtime_api::Value>> {
        use wasmtime::AsContextMut;
        // Debug-assert the handle came from this adapter build; a
        // mismatch is a genuine API misuse worth flagging in dev
        // builds. Release builds skip the check — the caller has
        // already accepted the unsafe contract.
        debug_assert_eq!(
            self.adapter_id,
            crate::ADAPTER_IDENTITY,
            "SyncCrossInstanceHandle used with a mismatched adapter build"
        );
        // SAFETY: caller upholds all the invariants listed on this
        // fn's Safety block. This unsafe block localises the raw
        // deref to satisfy the Rust 2024 `unsafe_op_in_unsafe_fn`
        // lint.
        let store: &mut wasmtime::Store<crate::host_state::AdapterHostState> =
            unsafe { &mut *self.store_ptr };
        crate::sync_export_bridge::call_export_with_resources(
            store.as_context_mut(),
            &self.instance,
            interface,
            method,
            args,
            resources,
        )
    }

    /// Wasmos-native sibling of [`Self::call_export_sync`] that
    /// dispatches through the source instance's own per-instance
    /// resource table (via `AdapterHostState`) instead of a
    /// caller-owned [`crate::sync_export_bridge::ExportResourceTable`].
    ///
    /// Consumers holding [`wasmos_runtime_api::Value::Resource`]
    /// entries — as returned by [`SyncInstance::call_export`] —
    /// pass them directly. No `wasmtime::component::ResourceAny`
    /// at the API boundary.
    ///
    /// Use this variant when the resources are long-lived in the
    /// source's store table (e.g. a database connection minted by
    /// the guest and held for the process lifetime). Use
    /// [`Self::call_export_sync`] when the resource entries are
    /// caller-managed via a fresh `ExportResourceTable` per call.
    ///
    /// The `name` argument matches [`SyncInstance::call_export`]:
    /// either `"iface#method"` for interface-scoped exports or a
    /// bare export name for the root world.
    ///
    /// # Safety
    ///
    /// Same invariants as [`Self::call_export_sync`]: source must
    /// be quiescent, same-thread dispatch, no aliasing borrows.
    /// Does NOT require `allow_host_callback_reentry = true`.
    pub unsafe fn call_export_via_store(
        &mut self,
        name: &str,
        args: &[wasmos_runtime_api::Value],
    ) -> wasmos_runtime_api::RuntimeResult<Vec<wasmos_runtime_api::Value>> {
        use wasmtime::AsContextMut;
        debug_assert_eq!(
            self.adapter_id,
            crate::ADAPTER_IDENTITY,
            "SyncCrossInstanceHandle used with a mismatched adapter build"
        );
        // SAFETY: caller upholds all invariants — same as
        // `call_export_sync`. Localising the deref for the Rust
        // 2024 unsafe-op-in-unsafe-fn lint.
        let store: &mut wasmtime::Store<crate::host_state::AdapterHostState> =
            unsafe { &mut *self.store_ptr };
        let func = crate::instance::resolve_export(&self.instance, store.as_context_mut(), name)?;
        crate::instance::invoke_func_sync(func, store.as_context_mut(), args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_runtime_builds_with_default_config() {
        let sync_rt = SyncRuntime::new(RuntimeConfig::default())
            .expect("SyncRuntime::new should succeed with default config");
        // Metadata pass-through works without hitting the async
        // path — the metadata field is sync-owned on the inner.
        let meta = sync_rt.metadata();
        assert!(!meta.adapter.is_empty(), "adapter identity should be set");
    }

    #[test]
    fn sync_runtime_compile_and_instantiate_trivial_component() {
        // Minimal component that exports nothing — proves the
        // block_on plumbing works end-to-end for compile +
        // instantiate.
        let wat = r#"(component)"#;
        let bytes = wat::parse_str(wat).expect("wat parse");

        let sync_rt = SyncRuntime::new(RuntimeConfig::default()).unwrap();
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    name: Some("trivial".to_string()),
                    bytes: bytes.into(),
                },
                CompileOptions::default(),
            )
            .expect("compile_component");

        let ctx = ExecutionContext::new();
        let _inst = sync_rt
            .instantiate(&compiled, ctx)
            .expect("instantiate trivial component");
    }

    #[test]
    fn sync_instance_consumer_state_mut_roundtrips() {
        // Consumer state supplied via ExecutionContext::with_consumer_state
        // is reachable through SyncInstance::consumer_state_mut for
        // outer-code mutation — the mirror of ModuleInstance::consumer_state_mut
        // on the component-instance path.
        #[derive(Debug, PartialEq)]
        struct Ducklinky {
            counter: u32,
        }

        let wat = r#"(component)"#;
        let bytes = wat::parse_str(wat).expect("wat parse");

        let sync_rt = SyncRuntime::new(RuntimeConfig::default()).unwrap();
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    name: Some("consumer-state-poc".to_string()),
                    bytes: bytes.into(),
                },
                CompileOptions::default(),
            )
            .expect("compile_component");

        let ctx = ExecutionContext::new().with_consumer_state(Ducklinky { counter: 42 });
        let mut inst = sync_rt
            .instantiate(&compiled, ctx)
            .expect("instantiate with consumer state");

        // Read + mutate the consumer state through the new accessor.
        {
            let cs = inst
                .consumer_state_mut()
                .expect("consumer_state_mut returns Some");
            let state = cs
                .downcast_mut::<Ducklinky>()
                .expect("downcast to Ducklinky");
            assert_eq!(state.counter, 42);
            state.counter = 100;
        }

        // Second read sees the mutation — proves &mut aliases the
        // actual store-owned box, not a snapshot copy.
        let cs = inst.consumer_state_mut().expect("still Some");
        let state = cs.downcast_mut::<Ducklinky>().expect("downcast");
        assert_eq!(state.counter, 100);
    }

    #[test]
    fn sync_instance_consumer_state_mut_none_when_unset() {
        let wat = r#"(component)"#;
        let bytes = wat::parse_str(wat).expect("wat parse");

        let sync_rt = SyncRuntime::new(RuntimeConfig::default()).unwrap();
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    name: Some("no-consumer".to_string()),
                    bytes: bytes.into(),
                },
                CompileOptions::default(),
            )
            .expect("compile_component");

        let mut inst = sync_rt
            .instantiate(&compiled, ExecutionContext::new())
            .expect("instantiate");
        assert!(inst.consumer_state_mut().is_none());
    }

    /// Phase 6.24 — the cross-instance reentry handle must be
    /// `Copy` so consumers can stash it in TLS + RAII guards without
    /// clone/borrow ceremony. Compile-time assertion.
    #[test]
    fn sync_cross_instance_handle_is_copy_send_sync() {
        fn assert_copy<T: Copy>() {}
        fn assert_send_sync<T: Send + Sync>() {}
        assert_copy::<SyncCrossInstanceHandle>();
        assert_send_sync::<SyncCrossInstanceHandle>();
    }

    /// `SyncInstance::call_export_reentrant` on a nonexistent export
    /// returns a clean `MissingImport` error naming the target — no
    /// panic even when the export doesn't exist. Locks the error path
    /// consumers rely on for defensive dispatch.
    ///
    /// The regression this method fixes lives at
    /// `docs/design/runtime-abstraction/phase-6-24-cross-instance-sync-reentry.md`:
    /// external consumers embedding a `SyncInstance` inside their own
    /// tokio-driven pipeline (their own `SyncRuntime`, `#[tokio::main]`,
    /// `#[tokio::test]`) would hit a "Cannot start a runtime from
    /// within a runtime" panic when `call_export`'s block_on tried to
    /// nest a second runtime on the executor thread. This method
    /// bypasses tokio entirely via wasmtime's sync `Func::call`.
    #[test]
    fn sync_instance_call_export_reentrant_missing_export_returns_clean_error() {
        let wat = r#"(component)"#;
        let bytes = wat::parse_str(wat).expect("wat parse");

        let sync_rt = SyncRuntime::new(RuntimeConfig::default()).unwrap();
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    name: Some("reentrant-error-path".to_string()),
                    bytes: bytes.into(),
                },
                CompileOptions::default(),
            )
            .expect("compile_component");
        let mut inst = sync_rt
            .instantiate(&compiled, ExecutionContext::new())
            .expect("instantiate");
        let err = inst
            .call_export_reentrant("nonexistent-export", &[])
            .expect_err("missing export must return an error");
        // MissingImport arm is what resolve_export emits for a
        // missing bare export name — same taxonomy call_export uses.
        assert!(
            matches!(err, wasmos_runtime_api::RuntimeError::MissingImport(_)),
            "expected MissingImport, got {err:?}"
        );
    }

    /// `SyncInstance::resource_drop` on a nonexistent
    /// `(store_id, handle_id)` returns a clean `RuntimeError` naming
    /// the missing handle — no panic, no UB. Locks the error path
    /// consumers rely on when they hand back a resource handle that
    /// was already dropped or came from a different instance.
    ///
    /// A round-trip test that mints and drops a real resource
    /// requires a component with a resource type declaration in
    /// WAT — deferred to the ducklink migration where the natural
    /// fixture (duckdb-core's connection resource) already exists.
    #[test]
    fn sync_instance_resource_drop_nonexistent_returns_clean_error() {
        let wat = r#"(component)"#;
        let bytes = wat::parse_str(wat).expect("wat parse");

        let sync_rt = SyncRuntime::new(RuntimeConfig::default()).unwrap();
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    name: Some("resource-drop-error-path".to_string()),
                    bytes: bytes.into(),
                },
                CompileOptions::default(),
            )
            .expect("compile_component");

        let mut inst = sync_rt
            .instantiate(&compiled, ExecutionContext::new())
            .expect("instantiate");

        let err = inst
            .resource_drop(0, 999_999)
            .expect_err("dropping a non-existent resource must fail");
        // The RuntimeError variant is Internal (via
        // RuntimeError::msg); its Display carries the missing
        // (store_id, handle_id) pair for diagnosability.
        let msg = format!("{err}");
        assert!(
            msg.contains("no resource for") && msg.contains("999999"),
            "error message should identify the missing handle: {msg}"
        );
    }

    /// Phase 6.24 — the primitive constructs cleanly on a
    /// well-formed SyncInstance under the required
    /// `allow_host_callback_reentry = true` config. This test locks
    /// the accessor plumbing (adapter-internal downcast succeeds,
    /// handle carries the expected adapter id) without exercising a
    /// full cross-instance dispatch — the round-trip lives in
    /// `tests/cross_instance_sync_reentry.rs` where the two-instance
    /// setup fits cleanly.
    #[test]
    fn sync_instance_cross_instance_handle_constructs() {
        let mut config = RuntimeConfig::default();
        config.allow_host_callback_reentry = true;

        let wat = r#"(component)"#;
        let bytes = wat::parse_str(wat).expect("wat parse");

        let sync_rt = SyncRuntime::new(config).expect("SyncRuntime::new");
        let compiled = sync_rt
            .compile_component(
                ComponentSource::Bytes {
                    name: Some("cross-instance-poc".to_string()),
                    bytes: bytes.into(),
                },
                CompileOptions::default(),
            )
            .expect("compile_component");

        let mut inst = sync_rt
            .instantiate(&compiled, ExecutionContext::new())
            .expect("instantiate");

        // SAFETY: the returned handle is inspected for its
        // adapter_id only, not dereferenced. The test doesn't
        // dispatch through it, so the idle-instance invariant is
        // trivially satisfied.
        let handle = unsafe { inst.cross_instance_reentry_handle() };
        assert_eq!(handle.adapter_id, crate::ADAPTER_IDENTITY);

        // The handle is Copy — proving it via an explicit clone
        // that leaves the original in scope. Compile-time proof is
        // the assert_copy above; this line documents runtime usage.
        let _handle_copy = handle;
        let _reuse = handle;
    }
}
