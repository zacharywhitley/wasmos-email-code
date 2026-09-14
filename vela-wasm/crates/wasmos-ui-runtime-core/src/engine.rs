//! `EngineBuilder` and `LinkerBuilder` — the shared wasmtime setup.
//!
//! Both `wasmos-ui-runtime` (session actor) and `wasmos-ui-ssr` (render
//! actor) construct engines and linkers with the same flags. Extracting
//! the setup into one place keeps future changes (memory limits,
//! epoch interruption, WASI-preview2 imports, ...) in exactly one file.

use std::sync::Arc;

use wasmtime::component::Linker;
use wasmtime::{Config, Engine};

use crate::error::BuildError;
use crate::host_state::HostState;

/// Builder for a `wasmtime::Engine` configured for the wasmos:ui
/// component-model + component-model-async surface.
#[derive(Default)]
pub struct EngineBuilder {
    // Reserved for future overrides (memory limits, epoch interruption,
    // etc.). Kept as a builder-shaped API so extending it later doesn't
    // ripple through call sites.
    _unused: (),
}

impl EngineBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn build(self) -> Result<Arc<Engine>, BuildError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        let engine = Engine::new(&config)
            .map_err(|e| BuildError::Engine(format!("{e:#}")))?;
        Ok(Arc::new(engine))
    }
}

/// Builder for a `wasmtime::component::Linker<HostState>`.
///
/// The `browser-ui` world declares no imports today, so the linker
/// is empty. This builder is preserved as the seam where Phase 3
/// host-provided imports (WASI, wasmos:host/*, ...) will register
/// via `bindings::wasmos::<iface>::add_to_linker(...)` calls.
pub struct LinkerBuilder {
    engine: Arc<Engine>,
}

impl LinkerBuilder {
    #[must_use]
    pub fn new(engine: Arc<Engine>) -> Self {
        Self { engine }
    }

    #[must_use]
    pub fn build(self) -> Arc<Linker<HostState>> {
        // The `browser-ui` world declares no imports, so no linker
        // registration is needed — bindgen doesn't generate an
        // `add_to_linker` for BrowserUi. If Phase 3 introduces host-
        // provided imports, add the corresponding
        // `bindings::wasmos::<iface>::add_to_linker(...)` call here.
        Arc::new(Linker::new(&self.engine))
    }
}
