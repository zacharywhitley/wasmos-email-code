//! wasmcm-host-rust — Rust implementation of `wasmcm:host/core-engine`.
//!
//! # ADR-011 role: portable-CM validation lane
//!
//! Post-ADR-011 (2026-07-25) the two Rust host crates have distinct
//! architectural roles:
//!
//! * **`hosts/rust-cm`** — the *production* Rust embedder. Native-CM
//!   pass-through implementing the `wasmos:host/embedder@0.1.0` WIT
//!   surface directly against `wasmtime::component::*` API calls, no
//!   runtime-guest involvement. Consumers running on wasmtime should
//!   use this lane.
//! * **`hosts/rust`** (this crate) — the *portable-CM validation*
//!   lane. Binds `wasmos:host/transport@0.1.0` primitives against
//!   `wasmtime::Linker<HostState>` at the core-Wasm level so
//!   `wasmcm_runtime_guest.wasm` runs on top of wasmtime treated as
//!   a core-only engine. This proves the portable runtime-guest works
//!   on the Rust lane the way it does on Node/JVM/MCU embedders that
//!   lack native CM support. Not used in production Rust deployments;
//!   its receipt validates the runtime-guest for the benefit of the
//!   portable-CM embedders in ADR-011 §Decision.
//!
//! Install the primitives onto a `wasmtime::Linker<HostState>`, then
//! instantiate `wasmcm_runtime_guest.wasm` (or a transpile output
//! embedding it). See `hosts/js/` for the semantically-equivalent
//! JavaScript port.
//!
//! # Usage
//!
//! ```no_run
//! use wasmcm_host::{HostState, install_primitives};
//! use wasmtime::{Engine, Linker, Module, Store};
//!
//! let engine = Engine::default();
//! let mut linker: Linker<HostState> = Linker::new(&engine);
//! install_primitives(&mut linker)?;
//!
//! let mut store = Store::new(&engine, HostState::new(engine.clone()));
//! let module = Module::from_file(&engine, "runtime_guest.wasm")?;
//! let instance = linker.instantiate(&mut store, &module)?;
//! store.data_mut().runtime_guest = Some(instance);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod capabilities;
pub mod errors;
pub mod handle_tables;
pub mod primitives;
mod stubs;

pub use capabilities::Capabilities;
pub use errors::{
    HostError, HOST_ERR_COMPILE, HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_IO,
    HOST_ERR_MALFORMED, HOST_ERR_TRAP, HOST_ERR_UNINSTANTIABLE, HOST_ERR_UNLINKABLE,
    HOST_ERR_UNSUPPORTED, HOST_OK, HOST_TRAP_OTHER, HOST_VT_EXTERNREF, HOST_VT_F32, HOST_VT_F64,
    HOST_VT_FUNCREF, HOST_VT_I32, HOST_VT_I64, HOST_VT_V128,
};
pub use handle_tables::{Handle, HandleTable, NULL_HANDLE};
pub use primitives::{
    install_primitives, FuncRec, HostState, ModuleRec, ProviderEntry, ProviderMemoryContext,
    StringEncoding, KNOWN_HOST_IMPORTS, WIT_EMBEDDER_CALLBACKS_MODULE,
};

use wasmtime::{Engine, Instance, Linker, Module, Store};

/// Public convenience wrapper — engine + preconfigured store + linker.
/// For advanced integrations, use [`HostState`] directly instead.
pub struct HostedLinker {
    /// The wasmtime engine.
    pub engine: Engine,
    /// The wasmtime store with `HostState` as data.
    pub store: Store<HostState>,
    /// The linker with all `env.host_*` closures installed.
    pub linker: Linker<HostState>,
}

impl HostedLinker {
    /// Build a fresh engine + linker + store with `install_primitives`
    /// applied.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced during setup.
    pub fn new() -> wasmtime::Result<Self> {
        let engine = Engine::default();
        let store = Store::new(&engine, HostState::new(engine.clone()));
        let mut linker: Linker<HostState> = Linker::new(&engine);
        install_primitives(&mut linker)?;
        Ok(Self {
            engine,
            store,
            linker,
        })
    }

    /// Instantiate the runtime-guest and register it on the host state
    /// so primitives can reach into its `wasmcm_alloc` and `memory`.
    ///
    /// Unrecognised imports (WIT-native primitives not yet wired on this
    /// host lane) are installed as trap-on-call stubs so the module still
    /// links — mirrors the JVM Endive loader's `trapUnimplementedWit`
    /// pattern (see `WasmcmRuntimeGuestLoader.buildTransportImportHandlers`).
    /// Individual WIT primitives can then be promoted to real handlers in
    /// `crate::primitives::install_wit_transport` as downstream workloads
    /// reach for them; anything still stubbed traps with a clear diagnostic
    /// naming the missing import rather than failing to link.
    ///
    /// # Errors
    /// Returns any wasmtime compile/instantiate error.
    pub fn instantiate_runtime_guest(&mut self, bytes: &[u8]) -> wasmtime::Result<Instance> {
        let module = Module::from_binary(&self.engine, bytes)?;
        self.linker.define_unknown_imports_as_traps(&module)?;
        let inst = self.linker.instantiate(&mut self.store, &module)?;
        self.store.data_mut().runtime_guest = Some(inst);
        Ok(inst)
    }
}

/// Diagnostic: list `env.host_*` names in `module` we don't provide.
#[must_use]
pub fn unknown_host_imports(module: &Module) -> Vec<String> {
    let known: std::collections::HashSet<&str> = KNOWN_HOST_IMPORTS.iter().copied().collect();
    module
        .imports()
        .filter(|i| i.module() == "env" && !known.contains(i.name()))
        .map(|i| i.name().to_string())
        .collect()
}

/// Version string — matches `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
