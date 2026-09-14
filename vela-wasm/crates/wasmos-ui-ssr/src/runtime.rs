//! `SsrRuntime` — top-level API of `wasmos-ui-ssr`.
//!
//! Owns the engine, linker, resolver, and compiled-component cache
//! (via `wasmos-ui-runtime-core`). Every `render(req)` call runs one
//! one-shot render actor on the shared substrate and returns the
//! rendered HTML + `ResumeDescriptor`.
//!
//! The runtime is cloneable — internally an `Arc` — so a subprocess
//! bridge (`bin/render_cli.rs`) can dispatch every incoming request
//! against one shared engine + cache.

use std::sync::Arc;

use wasmtime::component::{Component, Linker};
use wasmtime::Engine;

use wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::{
    MountRequest, ViewError,
};
use wasmos_ui_runtime_core::{
    AllowAll, BuildError, CapabilityGrant, ComponentCache, ComponentImplementation, DenialReason,
    EngineBuilder, FilesystemResolver, HostState, LinkerBuilder, RuntimeError, SharedChecker,
    SharedResolver, ShutdownError,
};

use crate::render::{render_once, RenderedView, RetainPolicy};
use crate::warm_pool::WarmPool;

/// Re-check the mount-time grant fields the checker itself may have
/// already validated. Cheap belt-and-suspenders — see D-013 for the
/// contract shape and `crates/wasmos-ui-runtime/src/runtime.rs::mount`
/// for the sister enforcement.
fn enforce_grant_at_mount(grant: &CapabilityGrant, req: &MountRequest) -> Result<(), RuntimeError> {
    if grant.is_expired() {
        return Err(RuntimeError::View(ViewError::AuthorityDenied(
            DenialReason::Expired.to_string(),
        )));
    }
    if !grant.allows_projection(&req.projection) {
        return Err(RuntimeError::View(ViewError::AuthorityDenied(
            DenialReason::ProjectionOutOfScope {
                projection: req.projection.clone(),
                scope: grant
                    .projection_scope()
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            }
            .to_string(),
        )));
    }
    Ok(())
}

/// Top-level SSR runtime handle. Cloneable — internally an `Arc`.
#[derive(Clone)]
pub struct SsrRuntime {
    inner: Arc<SsrRuntimeInner>,
}

struct SsrRuntimeInner {
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    components: ComponentCache,
    resolver: SharedResolver,
    capability: SharedChecker,
    default_retain: RetainPolicy,
    /// Warm-pool of parked view-sessions. Populated when a caller
    /// asks for `RetainPolicy::HoldWarm`; consulted on subsequent
    /// renders for the same `(component, instance_name)`.
    warm_pool: Arc<WarmPool>,
}

impl SsrRuntime {
    #[must_use]
    pub fn builder() -> SsrRuntimeBuilder {
        SsrRuntimeBuilder::default()
    }

    /// Render one mount request.
    ///
    /// Runs the one-shot render actor on the shared engine + linker,
    /// returns `{html, descriptor}`. The capsule-side instance
    /// created by the mount survives per D-006; the browser's later
    /// `hydrate()` reattaches to it by passing
    /// `MountRequest.instanceName = descriptor.instanceName`.
    pub async fn render(&self, req: MountRequest) -> Result<RenderedView, RuntimeError> {
        // Capability check first — cheapest gate.
        let grant =
            self.inner.capability.check_mount(&req).map_err(|denial| {
                RuntimeError::View(ViewError::AuthorityDenied(denial.to_string()))
            })?;
        enforce_grant_at_mount(&grant, &req)?;

        let ident = req.component.clone();
        let component: Arc<Component> = self.resolve_wasm_component(&ident).await?;

        render_once(
            self.inner.engine.clone(),
            self.inner.linker.clone(),
            component,
            req,
            grant,
            self.inner.default_retain,
            Some(self.inner.warm_pool.clone()),
        )
        .await
    }

    /// Render one mount request with an explicit `RetainPolicy`
    /// override, ignoring the runtime's default. Useful when a
    /// caller wants HoldWarm for one specific request but doesn't
    /// want to change the runtime-wide default.
    pub async fn render_with_retain(
        &self,
        req: MountRequest,
        retain: RetainPolicy,
    ) -> Result<RenderedView, RuntimeError> {
        let grant =
            self.inner.capability.check_mount(&req).map_err(|denial| {
                RuntimeError::View(ViewError::AuthorityDenied(denial.to_string()))
            })?;
        enforce_grant_at_mount(&grant, &req)?;
        let ident = req.component.clone();
        let component: Arc<Component> = self.resolve_wasm_component(&ident).await?;
        render_once(
            self.inner.engine.clone(),
            self.inner.linker.clone(),
            component,
            req,
            grant,
            retain,
            Some(self.inner.warm_pool.clone()),
        )
        .await
    }

    /// Shut down. Drops every warm-pool entry — each pooled actor
    /// sees its request channel close, calls guest `detach()`, and
    /// exits. Returns once the pool is empty; individual actor
    /// task exits are best-effort and observed via tracing.
    #[allow(clippy::unused_async)]
    pub async fn shutdown(&self) -> Result<(), ShutdownError> {
        self.inner.warm_pool.clear();
        Ok(())
    }

    /// Access the shared component cache — useful for co-hosting an
    /// `SsrRuntime` and a session `UiRuntime` in one process.
    ///
    /// Also the seam through which a caller pre-registers `Host` /
    /// `Remote` variants of
    /// [`ComponentImplementation`](wasmos_ui_runtime_core::ComponentImplementation)
    /// per [D-019][d-019]. The current render actor only knows how
    /// to instantiate the `Wasm` variant; a pre-registered
    /// non-`Wasm` variant surfaces at render time as a legible
    /// `RuntimeError` naming the trait's identifier, until a
    /// Phase-4+ dispatcher wires trait invocation through.
    ///
    /// [d-019]: ../../../docs/decisions.md#d-019
    #[must_use]
    pub fn component_cache(&self) -> ComponentCache {
        self.inner.components.clone()
    }

    /// Resolve `ident` through the polymorphic
    /// [`ComponentImplementation`] registry, returning the compiled
    /// Wasm component when the ident maps to the `Wasm` variant.
    ///
    /// `Host` and `Remote` variants surface a clear, variant-named
    /// error: the render actor talks wasmtime directly and cannot
    /// dispatch through the trait invocations those variants carry.
    /// The match is preserved as a seam for a Phase-4+ dispatcher.
    async fn resolve_wasm_component(&self, ident: &str) -> Result<Arc<Component>, RuntimeError> {
        let impl_ = self
            .inner
            .components
            .resolve(&self.inner.engine, &self.inner.resolver, ident)
            .await?;
        match &*impl_ {
            ComponentImplementation::Wasm(c) => Ok(c.clone()),
            ComponentImplementation::Host(host) => Err(RuntimeError::internal(format!(
                "render: ident {ident:?} resolved to a Host implementation ({}); \
                 the render actor does not yet dispatch to HostComponent trait \
                 invocations — Phase-4+ landing",
                host.interface_id()
            ))),
            ComponentImplementation::Remote(remote) => Err(RuntimeError::internal(format!(
                "render: ident {ident:?} resolved to a Remote implementation ({} at {}); \
                 the render actor does not yet dispatch across the transport — \
                 Phase-4+ landing",
                remote.interface_id(),
                remote.endpoint()
            ))),
        }
    }

    /// Snapshot the warm-pool's running `(hits, misses)` counters.
    /// Increments on every warm-pool lookup done by `render`; useful
    /// for tests and operational dashboards that want to confirm the
    /// HoldWarm path is doing its job.
    #[must_use]
    pub fn warm_pool_counters(&self) -> (u64, u64) {
        self.inner.warm_pool.counters()
    }

    /// Current number of entries parked in the warm-pool.
    #[must_use]
    pub fn warm_pool_len(&self) -> usize {
        self.inner.warm_pool.len()
    }
}

/// Builder for [`SsrRuntime`].
#[derive(Default)]
pub struct SsrRuntimeBuilder {
    resolver: Option<SharedResolver>,
    capability: Option<SharedChecker>,
    retain: Option<RetainPolicy>,
    components: Option<ComponentCache>,
}

impl SsrRuntimeBuilder {
    #[must_use]
    pub fn with_component_resolver(mut self, r: SharedResolver) -> Self {
        self.resolver = Some(r);
        self
    }

    #[must_use]
    pub fn with_capability_checker(mut self, c: SharedChecker) -> Self {
        self.capability = Some(c);
        self
    }

    #[must_use]
    pub fn with_retain(mut self, r: RetainPolicy) -> Self {
        self.retain = Some(r);
        self
    }

    /// Share a compiled-component cache with a co-hosted `UiRuntime`.
    /// Defaults to a fresh, private cache.
    #[must_use]
    pub fn with_component_cache(mut self, cache: ComponentCache) -> Self {
        self.components = Some(cache);
        self
    }

    pub fn build(self) -> Result<SsrRuntime, BuildError> {
        let engine = EngineBuilder::new().build()?;
        let linker = LinkerBuilder::new(engine.clone()).build();

        let resolver = self
            .resolver
            .unwrap_or_else(|| Arc::new(FilesystemResolver::new()));
        let capability = self
            .capability
            .unwrap_or_else(|| Arc::new(AllowAll) as SharedChecker);
        let components = self.components.unwrap_or_default();

        Ok(SsrRuntime {
            inner: Arc::new(SsrRuntimeInner {
                engine,
                linker,
                components,
                resolver,
                capability,
                default_retain: self.retain.unwrap_or_default(),
                warm_pool: Arc::new(WarmPool::new()),
            }),
        })
    }
}
