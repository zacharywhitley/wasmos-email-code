//! Core-module import registrations (ADR-0029 Phase 6.5.a).
//!
//! Applies only to [`crate::Runtime::instantiate_module`]. The
//! component-model instantiate path uses
//! [`crate::HostImports`]/[`crate::HostCall`] instead — different
//! shape because the component model has WIT-typed interfaces with
//! method sets, while core-Wasm imports are individual `(module,
//! name)`-addressed functions.
//!
//! Landed to serve girder-runtime's SharedMemory TVM path, which
//! runs core-Wasm modules that import fns from an `"env"` (or
//! similar) namespace — typically for I/O + memory operations
//! against the shared region.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::RuntimeResult;
use crate::value::CoreValue;

/// A single core-Wasm import function's handler.
///
/// Dispatched by the adapter when the guest calls the imported
/// function. `args` come pre-marshalled from the runtime's native
/// value type; return value gets marshalled back.
///
/// Async by default — the adapter's async execution machinery
/// accommodates both sync + async host fns; making the trait async
/// keeps the future shape uniform with [`crate::HostCall`] on the
/// component-model side.
#[async_trait]
pub trait CoreImportFn: Send + Sync + 'static {
    /// Dispatch one core-Wasm import call.
    async fn call(&self, args: Vec<CoreValue>) -> RuntimeResult<Vec<CoreValue>>;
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
