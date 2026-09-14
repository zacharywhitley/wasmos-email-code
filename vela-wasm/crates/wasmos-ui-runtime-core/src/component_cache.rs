//! Shared compiled-component cache and polymorphic component registry.
//!
//! Both the session runtime and the SSR render actor look up component
//! implementations by ident string. Using one cache means a process
//! hosting both pays each Wasm compile exactly once regardless of
//! which surface first resolves the ident.
//!
//! ## D-019 polymorphism
//!
//! Post-D-019 the cache holds
//! [`ComponentImplementation`](crate::ComponentImplementation) values,
//! not raw compiled Wasm components. The three variants (`Wasm`,
//! `Host`, `Remote`) mirror the JS-side registry union in
//! `packages/host-component/src/types.ts`. Consumers pattern-match on
//! the variant to dispatch; Wasm behaviour is byte-identical to the
//! pre-D-019 shape (the wasmtime instantiate path receives the same
//! `Arc<Component>` it did before).
//!
//! The Wasm path stays compile-on-miss via the injected
//! [`SharedResolver`]; `Host` and `Remote` variants are pre-registered
//! synchronously via [`ComponentCache::register_host`] /
//! [`ComponentCache::register_remote`]. A pre-registered entry
//! short-circuits the resolver on subsequent [`ComponentCache::resolve`]
//! calls.

use std::sync::Arc;

use wasmtime::component::Component;
use wasmtime::Engine;

use crate::bindings::exports::wasmos::ui::reactive_view::ViewError;
use crate::component_impl::{ComponentImplementation, HostComponent, RemoteComponent};
use crate::error::RuntimeError;
use crate::resolver::SharedResolver;

/// Cache of component implementations keyed by resolver-ident string.
///
/// Post-D-019 the entries are polymorphic — a `Wasm` variant is
/// compiled on demand via the injected [`SharedResolver`], while
/// `Host` and `Remote` variants are pre-registered synchronously by
/// the caller. See the [module doc](self) for the design rationale.
#[derive(Clone)]
pub struct ComponentCache {
    inner: moka::future::Cache<String, Arc<ComponentImplementation>>,
}

impl ComponentCache {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: moka::future::Cache::builder().build(),
        }
    }

    /// Register a [`HostComponent`] implementation under `ident`.
    ///
    /// Subsequent [`resolve`](Self::resolve) / [`get_or_compile`](Self::get_or_compile)
    /// lookups on the same ident short-circuit the resolver and
    /// return the pre-registered [`ComponentImplementation::Host`]
    /// variant. Overwriting an existing entry is fine — later
    /// registrations win.
    pub async fn register_host(&self, ident: impl Into<String>, host: Arc<dyn HostComponent>) {
        self.inner
            .insert(ident.into(), Arc::new(ComponentImplementation::Host(host)))
            .await;
    }

    /// Register a [`RemoteComponent`] implementation under `ident`.
    /// See [`register_host`](Self::register_host).
    pub async fn register_remote(
        &self,
        ident: impl Into<String>,
        remote: Arc<dyn RemoteComponent>,
    ) {
        self.inner
            .insert(
                ident.into(),
                Arc::new(ComponentImplementation::Remote(remote)),
            )
            .await;
    }

    /// Resolve `ident` to an [`ComponentImplementation`]. If a pre-
    /// registered `Host` or `Remote` entry exists, return it
    /// unmodified. Otherwise fall through to `resolver` + `engine`
    /// and produce a [`ComponentImplementation::Wasm`] variant,
    /// caching the compile.
    pub async fn resolve(
        &self,
        engine: &Arc<Engine>,
        resolver: &SharedResolver,
        ident: &str,
    ) -> Result<Arc<ComponentImplementation>, RuntimeError> {
        let ident_key = ident.to_string();
        let resolver = resolver.clone();
        let engine = engine.clone();
        self.inner
            .try_get_with(ident_key.clone(), async move {
                let bytes = resolver
                    .resolve(&ident_key)
                    .await
                    .map_err(|e| RuntimeError::View(ViewError::ComponentNotFound(e.0)))?;
                let component = Component::new(&engine, bytes.as_ref())
                    .map_err(|e| RuntimeError::internal(format!("Component::new: {e:#}")))?;
                Ok::<_, RuntimeError>(Arc::new(ComponentImplementation::Wasm(Arc::new(component))))
            })
            .await
            .map_err(
                |arc_err: Arc<RuntimeError>| match Arc::try_unwrap(arc_err) {
                    Ok(e) => e,
                    Err(shared) => RuntimeError::internal(format!("{shared}")),
                },
            )
    }

    /// Resolve `ident` and, if it is (or resolves to) a
    /// [`ComponentImplementation::Wasm`], return the compiled
    /// component directly.
    ///
    /// Retained for backwards compatibility with pre-D-019 callers
    /// (the session actor and SSR render actor) whose entire code
    /// path expects an `Arc<Component>`. Callers that need to route
    /// across implementation kinds should use [`resolve`](Self::resolve)
    /// instead.
    ///
    /// Returns an error if the ident resolves to a non-`Wasm`
    /// variant — those variants cannot be instantiated through
    /// `wasmtime::component::Linker`. This is a deliberate seam: the
    /// error names the variant kind so a caller upgrading to the
    /// polymorphic path knows exactly what shape it just refused.
    pub async fn get_or_compile(
        &self,
        engine: &Arc<Engine>,
        resolver: &SharedResolver,
        ident: &str,
    ) -> Result<Arc<Component>, RuntimeError> {
        let impl_ = self.resolve(engine, resolver, ident).await?;
        match &*impl_ {
            ComponentImplementation::Wasm(c) => Ok(c.clone()),
            ComponentImplementation::Host(h) => Err(RuntimeError::internal(format!(
                "get_or_compile: ident {ident:?} resolves to a Host component ({}); \
                 use ComponentCache::resolve and dispatch through the trait",
                h.interface_id()
            ))),
            ComponentImplementation::Remote(r) => Err(RuntimeError::internal(format!(
                "get_or_compile: ident {ident:?} resolves to a Remote component ({}); \
                 use ComponentCache::resolve and dispatch through the transport",
                r.interface_id()
            ))),
        }
    }
}

impl Default for ComponentCache {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_impl::test_support::{EchoHost, StubRemote};
    use crate::resolver::{ComponentResolver, SharedResolver};
    use bytes::Bytes;

    /// Resolver that always errors — proves a pre-registered entry
    /// short-circuits the fallback path.
    struct AlwaysErrResolver;

    #[async_trait::async_trait]
    impl ComponentResolver for AlwaysErrResolver {
        async fn resolve(&self, _ident: &str) -> Result<Bytes, crate::ResolveError> {
            Err(crate::ResolveError::new("no bytes ever"))
        }
    }

    fn engine() -> Arc<Engine> {
        crate::EngineBuilder::new().build().expect("engine builds")
    }

    fn err_resolver() -> SharedResolver {
        Arc::new(AlwaysErrResolver) as SharedResolver
    }

    #[tokio::test(flavor = "current_thread")]
    async fn register_host_then_resolve_returns_host_variant() {
        let cache = ComponentCache::new();
        let host: Arc<dyn HostComponent> = Arc::new(EchoHost {
            id: "wasmos:log/log@0.1.0",
        });
        cache.register_host("log-1", host).await;

        let out = cache
            .resolve(&engine(), &err_resolver(), "log-1")
            .await
            .expect("pre-registered host should resolve");
        assert_eq!(out.kind(), "host");
        assert_eq!(out.interface_id(), Some("wasmos:log/log@0.1.0"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn register_remote_then_resolve_returns_remote_variant() {
        let cache = ComponentCache::new();
        let remote: Arc<dyn RemoteComponent> = Arc::new(StubRemote {
            id: "wasmos:log/log@0.1.0",
            endpoint: "unix:///dev/null",
        });
        cache.register_remote("log-remote", remote).await;

        let out = cache
            .resolve(&engine(), &err_resolver(), "log-remote")
            .await
            .expect("pre-registered remote should resolve");
        assert_eq!(out.kind(), "remote");
        assert_eq!(out.interface_id(), Some("wasmos:log/log@0.1.0"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pre_registered_host_short_circuits_resolver() {
        // Resolver would error — but a pre-registered entry means
        // it's never consulted. Any consult would surface as
        // `ComponentNotFound`.
        let cache = ComponentCache::new();
        let host: Arc<dyn HostComponent> = Arc::new(EchoHost { id: "x" });
        cache.register_host("shadowed", host).await;

        let out = cache
            .resolve(&engine(), &err_resolver(), "shadowed")
            .await
            .expect("pre-registered entry short-circuits resolver");
        assert!(matches!(&*out, ComponentImplementation::Host(_)));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn resolve_missing_ident_errors_through_resolver() {
        let cache = ComponentCache::new();
        let err = cache
            .resolve(&engine(), &err_resolver(), "missing")
            .await
            .expect_err("missing ident errors");
        // The error type is opaque; the important bit is that a
        // non-registered ident actually hits the resolver rather
        // than silently returning a spurious variant.
        let s = format!("{err}");
        assert!(
            s.contains("no bytes ever") || s.contains("component"),
            "err={s}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn get_or_compile_refuses_host_variant_with_named_error() {
        let cache = ComponentCache::new();
        let host: Arc<dyn HostComponent> = Arc::new(EchoHost {
            id: "wasmos:log/log@0.1.0",
        });
        cache.register_host("host-only", host).await;

        let res = cache
            .get_or_compile(&engine(), &err_resolver(), "host-only")
            .await;
        let Err(err) = res else {
            panic!("get_or_compile should refuse non-Wasm variants");
        };
        let s = format!("{err}");
        assert!(
            s.contains("Host") && s.contains("wasmos:log/log@0.1.0"),
            "error should name the variant kind and interface id: {s}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn get_or_compile_refuses_remote_variant_with_named_error() {
        let cache = ComponentCache::new();
        let remote: Arc<dyn RemoteComponent> = Arc::new(StubRemote {
            id: "wasmos:log/log@0.1.0",
            endpoint: "unix:///dev/null",
        });
        cache.register_remote("remote-only", remote).await;

        let res = cache
            .get_or_compile(&engine(), &err_resolver(), "remote-only")
            .await;
        let Err(err) = res else {
            panic!("get_or_compile should refuse non-Wasm variants");
        };
        let s = format!("{err}");
        assert!(
            s.contains("Remote") && s.contains("wasmos:log/log@0.1.0"),
            "error should name the variant kind and interface id: {s}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn register_overwrites_existing_entry() {
        let cache = ComponentCache::new();

        let first: Arc<dyn HostComponent> = Arc::new(EchoHost { id: "first" });
        cache.register_host("k", first).await;

        let second: Arc<dyn HostComponent> = Arc::new(EchoHost { id: "second" });
        cache.register_host("k", second).await;

        let out = cache
            .resolve(&engine(), &err_resolver(), "k")
            .await
            .expect("resolves");
        assert_eq!(out.interface_id(), Some("second"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn resolved_impl_is_shared_across_lookups() {
        let cache = ComponentCache::new();
        let host: Arc<dyn HostComponent> = Arc::new(EchoHost { id: "same" });
        cache.register_host("k", host).await;

        let a = cache
            .resolve(&engine(), &err_resolver(), "k")
            .await
            .expect("first");
        let b = cache
            .resolve(&engine(), &err_resolver(), "k")
            .await
            .expect("second");
        assert!(Arc::ptr_eq(&a, &b), "cache should return the same Arc");
    }
}
