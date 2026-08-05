//! Shared compiled-component cache.
//!
//! Both the session runtime and the SSR render actor look up compiled
//! `wasmtime::component::Component` values by ident string. Using one
//! cache means a process hosting both crates pays each compile
//! exactly once regardless of which surface first resolves the ident.

use std::sync::Arc;

use wasmtime::component::Component;
use wasmtime::Engine;

use crate::error::RuntimeError;
use crate::resolver::SharedResolver;
use crate::bindings::exports::wasmos::ui::reactive_view::ViewError;

/// Cache of compiled components keyed by resolver-ident string.
#[derive(Clone)]
pub struct ComponentCache {
    inner: moka::future::Cache<String, Arc<Component>>,
}

impl ComponentCache {
    #[must_use]
    pub fn new() -> Self {
        Self { inner: moka::future::Cache::builder().build() }
    }

    /// Resolve `ident` to component bytes via `resolver`, then compile
    /// against `engine`. Multiple concurrent misses on the same ident
    /// share one resolve + compile.
    pub async fn get_or_compile(
        &self,
        engine: &Arc<Engine>,
        resolver: &SharedResolver,
        ident: &str,
    ) -> Result<Arc<Component>, RuntimeError> {
        let ident_key = ident.to_string();
        let resolver = resolver.clone();
        let engine = engine.clone();
        self.inner
            .try_get_with(ident_key.clone(), async move {
                let bytes = resolver
                    .resolve(&ident_key)
                    .await
                    .map_err(|e| RuntimeError::View(ViewError::ComponentNotFound(e.0)))?;
                let component = Component::new(&engine, bytes.as_ref()).map_err(|e| {
                    RuntimeError::internal(format!("Component::new: {e:#}"))
                })?;
                Ok::<_, RuntimeError>(Arc::new(component))
            })
            .await
            .map_err(|arc_err: Arc<RuntimeError>| match Arc::try_unwrap(arc_err) {
                Ok(e) => e,
                Err(shared) => RuntimeError::internal(format!("{shared}")),
            })
    }
}

impl Default for ComponentCache {
    fn default() -> Self {
        Self::new()
    }
}
