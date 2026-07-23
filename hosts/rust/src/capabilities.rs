//! wasmcm:host/core-engine has no capability slots that need external
//! wiring — every op is a wasm-engine primitive (compile, instantiate,
//! call, memory ops). Capabilities that reach outside the sandbox
//! (crypto, time, filesystem, ...) live one layer above, in the
//! wasi-p2-* components that ride on top of this engine.
//!
//! This module exists to (a) match the pattern the JS shim and
//! wasi-p2-rs/adapters/browser use, and (b) provide a hook the shim
//! can grow into if a future core-engine op needs it (e.g. debug
//! logging).

/// Slots the host embedder can override — none required. Every field
/// has a sane default; construct with `Capabilities::default()`.
#[derive(Default, Clone)]
pub struct Capabilities {
    /// Called for otherwise-unhandled host_* traces. Silent by default.
    pub on_trace: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>,
}

impl std::fmt::Debug for Capabilities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capabilities")
            .field("on_trace", &self.on_trace.as_ref().map(|_| "<fn>"))
            .finish()
    }
}
