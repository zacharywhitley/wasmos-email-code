//! `SyncRuntime` + `SyncInstance` — synchronous facade over the
//! async `WamrCmRuntime` / `Instance` surface.
//!
//! Mirrors `wasmos_runtime_wasmtime_v48::sync_runtime`. The wamr-cm
//! adapter is already sync-under-async at the worker-thread level
//! (per Slice 3: mpsc/oneshot pattern isolates the `!Send`
//! `WamrPortableRuntime`), so the sync facade is a thin block-on
//! wrapper — no in-adapter async work happens on the caller thread
//! after the block_on returns.
//!
//! # Why this exists
//!
//! Consumers programming against `wasmos_runtime_select::
//! SelectedSyncRuntime` should be able to swap `wasmtime-lts` for
//! `wamr-cm` in Cargo features and have their sync code compile +
//! run unchanged. Prior to this landing the selector's
//! `sync-facade` compile_error alternation only permitted
//! `wasmtime-lts` — this crate closes that gap.
//!
//! # Runtime lifecycle
//!
//! [`SyncRuntime::new`] builds a private
//! `tokio::runtime::Runtime` (multi-thread flavor). Every async
//! call to the underlying `WamrCmRuntime` block-ons through that
//! runtime. [`SyncInstance`] holds an `Arc<TokioRuntime>`
//! alongside its wasmos `Instance` so instances outlive the
//! `SyncRuntime` cleanly.
//!
//! # Isolation from outer runtimes
//!
//! Same discipline as v48's facade: build the private tokio
//! runtime on a scoped OS thread (so `TokioRuntime::new` never
//! panics with "Cannot start a runtime from within a runtime"
//! when the caller thread is inside another tokio runtime), and
//! block-on via `block_in_place` when an outer multi-thread
//! runtime is present or via a scoped OS thread when it's
//! current-thread / absent.
//!
//! # Gated behind `sync-facade` Cargo feature
//!
//! Consumers who don't need the wrapper stay lean. Enable with
//! `wasmos-runtime-wamr-cm = { ..., features = ["wamr-cm-sdk",
//! "sync-facade"] }` or through the selector via
//! `wasmos-runtime-select = { ..., features = ["wamr-cm",
//! "sync-facade"] }`.

use std::sync::Arc;

use tokio::runtime::Runtime as TokioRuntime;

use wasmos_runtime_api::{
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, Instance,
    RuntimeConfig, RuntimeError, RuntimeMetadata, RuntimeResult, Value,
    runtime::Runtime,
};

use crate::WamrCmRuntime;

/// Construct the private tokio multi-thread runtime `SyncRuntime`
/// wraps. Same scoped-OS-thread pattern as the v48 facade — see
/// that crate's `sync_runtime.rs` for the rationale (avoids
/// `Cannot start a runtime from within a runtime.` when the
/// caller thread is already inside another tokio runtime).
fn build_private_tokio_runtime(caller: &'static str) -> RuntimeResult<TokioRuntime> {
    let mut slot: Option<Result<TokioRuntime, std::io::Error>> = None;
    let slot_ref = &mut slot;
    std::thread::scope(|s| {
        s.spawn(move || {
            *slot_ref = Some(TokioRuntime::new());
        });
    });
    slot.expect("std::thread::scope joined").map_err(|e| {
        RuntimeError::msg(format!("{caller}: build private tokio runtime: {e}"))
    })
}

/// Block on `fut` using `tokio_rt`, isolating from any outer tokio
/// runtime the caller might already be inside. Mirrors v48's
/// `safe_block_on`.
fn safe_block_on<F: std::future::Future + Send>(tokio_rt: &TokioRuntime, fut: F) -> F::Output
where
    F::Output: Send,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle)
            if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread =>
        {
            tokio::task::block_in_place(|| tokio_rt.block_on(fut))
        }
        Ok(_) => block_on_via_scoped_thread(tokio_rt, fut),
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

/// Synchronous facade over [`WamrCmRuntime`]. Owns a private
/// `tokio::runtime::Runtime` and mirrors the async `Runtime`
/// trait's component-side methods as sync fns.
///
/// Not `Clone` — the underlying tokio runtime shouldn't be shared
/// between `SyncRuntime` instances. Clone the produced
/// [`SyncInstance`]s' `Arc<TokioRuntime>` handle instead if you
/// need to fan out.
pub struct SyncRuntime {
    inner: WamrCmRuntime,
    tokio_rt: Arc<TokioRuntime>,
}

impl SyncRuntime {
    /// Build a fresh `SyncRuntime` from a wasmos [`RuntimeConfig`].
    /// Builds the underlying `WamrCmRuntime` + a private
    /// `rt-multi-thread`-enabled tokio runtime.
    ///
    /// `RuntimeConfig` isn't consumed by wamr-cm today — the
    /// underlying `WamrCmRuntime::try_new()` is fallible for
    /// worker-init reasons unrelated to config. Kept as a
    /// parameter for API symmetry with v48's `SyncRuntime::new`.
    pub fn new(_config: RuntimeConfig) -> RuntimeResult<Self> {
        let tokio_rt = build_private_tokio_runtime("SyncRuntime::new")?;
        let inner = WamrCmRuntime::try_new()?;
        Ok(Self {
            inner,
            tokio_rt: Arc::new(tokio_rt),
        })
    }

    /// Wrap an already-built `WamrCmRuntime`. Useful when the
    /// consumer wants to configure the adapter directly.
    pub fn from_runtime(inner: WamrCmRuntime) -> RuntimeResult<Self> {
        let tokio_rt = build_private_tokio_runtime("SyncRuntime::from_runtime")?;
        Ok(Self {
            inner,
            tokio_rt: Arc::new(tokio_rt),
        })
    }

    /// Runtime metadata pass-through. Cheap; no async work.
    pub fn metadata(&self) -> &RuntimeMetadata {
        self.inner.metadata()
    }

    /// Sync mirror of [`Runtime::compile_component`].
    ///
    /// Bridged via `block_on` per ADR-0029 §18 — the async
    /// surface is preserved for engine-independence; the sync
    /// path here is a facade over the same underlying worker.
    pub fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        safe_block_on(
            &self.tokio_rt,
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
        // block_on: bridge async instantiate → sync facade per ADR-0029 §18.
        let inst = safe_block_on(&self.tokio_rt, self.inner.instantiate(component, context))?;
        Ok(SyncInstance {
            inner: inst,
            tokio_rt: Arc::clone(&self.tokio_rt),
        })
    }
}

/// Synchronous facade over [`Instance`]. Shares the private tokio
/// runtime with the [`SyncRuntime`] that produced it via an
/// `Arc<TokioRuntime>`. Every method `block_on`s the underlying
/// async `Instance` method.
///
/// wamr-cm has no `sync_dispatch` config (v48's mode where inner
/// futures are Ready on first poll) — every path goes through the
/// worker-thread `block_on`. That's semantically fine because the
/// worker itself is already sync-under-async; the additional
/// facade `block_on` just hops the mpsc/oneshot round-trip.
pub struct SyncInstance {
    inner: Instance,
    tokio_rt: Arc<TokioRuntime>,
}

impl SyncInstance {
    /// Sync mirror of [`Instance::call_export`].
    ///
    /// block_on: bridge async call_export → sync facade per
    /// ADR-0029 §18.
    pub fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        safe_block_on(&self.tokio_rt, self.inner.call_export(name, args))
    }

    /// Sync mirror of [`Instance::call_typed_export`]. Args lower
    /// via the wasmos typed vocabulary + Ret lifts from the
    /// returned `Vec<Value>`.
    pub fn call_typed_export<Args, Ret>(&mut self, name: &str, args: Args) -> RuntimeResult<Ret>
    where
        Args: wasmos_runtime_api::TypedExportArgs,
        Ret: wasmos_runtime_api::TypedExportRet,
    {
        let vals = <Args as wasmos_runtime_api::TypedHostRet>::to_values(args);
        let out = self.call_export(name, &vals)?;
        <Ret as wasmos_runtime_api::TypedHostArgs>::from_values(out)
    }

    /// Escape hatch back to the async surface. Consumers who need
    /// a specific async operation this facade doesn't mirror can
    /// borrow the inner `Instance` and drive it themselves through
    /// [`Self::tokio_runtime`].
    pub fn as_async_mut(&mut self) -> &mut Instance {
        &mut self.inner
    }

    /// The tokio runtime handle backing this instance. Pair with
    /// [`Self::as_async_mut`] to drive un-mirrored async ops.
    pub fn tokio_runtime(&self) -> &Arc<TokioRuntime> {
        &self.tokio_rt
    }
}
