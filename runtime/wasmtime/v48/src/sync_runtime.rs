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

use tokio::runtime::Runtime as TokioRuntime;
use wasmos_runtime_api::{
    CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, HttpRequest,
    HttpResponse, Instance, RuntimeConfig, RuntimeError, RuntimeMetadata, RuntimeResult, Value,
    runtime::Runtime,
};

use crate::WasmtimeV48Runtime;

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
    tokio_rt: Arc<TokioRuntime>,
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
        let tokio_rt = TokioRuntime::new().map_err(|e| {
            RuntimeError::msg(format!(
                "SyncRuntime::new: build private tokio runtime: {e}"
            ))
        })?;
        let inner = WasmtimeV48Runtime::new(config)?;
        Ok(Self {
            inner,
            tokio_rt: Arc::new(tokio_rt),
        })
    }

    /// Wrap an already-built `WasmtimeV48Runtime`. Useful when the
    /// consumer wants to configure the adapter directly and then
    /// hand it to the sync facade.
    pub fn from_runtime(inner: WasmtimeV48Runtime) -> RuntimeResult<Self> {
        let tokio_rt = TokioRuntime::new().map_err(|e| {
            RuntimeError::msg(format!(
                "SyncRuntime::from_runtime: build private tokio runtime: {e}"
            ))
        })?;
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
    pub fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        self.tokio_rt
            .block_on(self.inner.compile_component(source, options))
    }

    /// Sync mirror of [`Runtime::instantiate`]. Returns a
    /// [`SyncInstance`] that shares the private tokio runtime.
    pub fn instantiate(
        &self,
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<SyncInstance> {
        let inst = self
            .tokio_rt
            .block_on(self.inner.instantiate(component, context))?;
        Ok(SyncInstance {
            inner: inst,
            tokio_rt: Arc::clone(&self.tokio_rt),
        })
    }
}

/// Synchronous facade over [`Instance`]. Shares the private tokio
/// runtime with the [`SyncRuntime`] that produced it via an
/// `Arc<TokioRuntime>`.
///
/// Every method `block_on`s the underlying async `Instance` method.
/// Handler-side host imports registered on the wasmos-native path
/// (`HostImports::register` / `register_sync`) run inside the
/// same tokio runtime, so sync handlers work as-is.
pub struct SyncInstance {
    inner: Instance,
    tokio_rt: Arc<TokioRuntime>,
}

impl SyncInstance {
    /// Sync mirror of [`Instance::call_export`].
    pub fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        self.tokio_rt.block_on(self.inner.call_export(name, args))
    }

    /// Sync mirror of [`Instance::call_wasi_command`]. Convenience
    /// for wasi:cli/run components.
    pub fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        self.tokio_rt.block_on(self.inner.call_wasi_command())
    }

    /// Sync mirror of [`Instance::call_wasi_http_incoming_handler`].
    /// Convenience for wasi:http/proxy components.
    pub fn call_wasi_http_incoming_handler(
        &mut self,
        request: HttpRequest,
    ) -> RuntimeResult<HttpResponse> {
        self.tokio_rt
            .block_on(self.inner.call_wasi_http_incoming_handler(request))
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
    pub fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.inner.consumer_state_mut()
    }

    /// The tokio runtime handle backing this instance. Consumers
    /// who need to `block_on` an async operation this facade
    /// doesn't mirror can pair this with [`Self::as_async_mut`].
    pub fn tokio_runtime(&self) -> &Arc<TokioRuntime> {
        &self.tokio_rt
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
}
