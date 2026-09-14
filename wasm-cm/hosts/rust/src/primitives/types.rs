//! Record types + shared `HostState` accessible via `caller.data_mut()`.
//!
//! Extracted from `primitives.rs` on 2026-08-23 (mechanical split, no
//! behavioural changes). Everything here is re-exported from
//! [`super`] so the crate's public API stays stable.

use wasmtime::{Engine, Global, Instance, Memory, Module, Table};

use crate::handle_tables::{Handle, HandleTable};

/// Record held in the module handle table.
#[derive(Clone)]
pub struct ModuleRec {
    /// Compiled wasmtime module.
    pub module: Module,
}

/// Record held in the function handle table.
#[derive(Clone)]
pub struct FuncRec {
    /// Instance handle the function was extracted from.
    pub instance_handle: Handle,
    /// Export name.
    pub name: String,
    /// Cached parameter value-type tags (`HOST_VT_*`).
    pub param_tags: Vec<u32>,
    /// Cached result value-type tags.
    pub result_tags: Vec<u32>,
}

/// String encoding for a memory-mode canon-lower trampoline. Mirrors
/// the `wasmos:host/embedder-api@0.1.0::string-encoding` WIT variant
/// (Holdout-3.5, wasm-cm@9c2d606). Tag ordering is load-bearing —
/// matches the guest-side `wasmcm_canonical::StringEncoding` fold in
/// `crates/wasmcm-runtime-guest/src/wit_bindings.rs` and the raw-extern
/// `wasmcm_host_provider_attach_memory` tag decode in `exports.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringEncoding {
    /// UTF-8. Wire tag `0`.
    Utf8,
    /// UTF-16. Wire tag `1`.
    Utf16,
    /// Latin-1-or-UTF-16. Wire tag `2`.
    Latin1OrUtf16,
}

/// Opt-in memory-mode context attached to a host provider via
/// `wasmos:host/embedder-api@0.1.0::host-provider.attach-memory`
/// (Holdout-3.5, wasm-cm@9c2d606).
///
/// `memory` and `realloc` are opaque 64-bit handles the host interprets
/// against its own tables; the guest passes them back verbatim on
/// dispatch and never introspects them. Wire encoding matches
/// `wasmcm_host_api::MemoryHandle::from_raw` / `FuncHandle::from_raw`.
/// See the doc comment on `record host-provider-memory` in
/// `wit/wasmos-host/embedder.wit` for the full contract.
#[derive(Clone, Copy, Debug)]
pub struct ProviderMemoryContext {
    /// Opaque host-side memory handle.
    pub memory: u64,
    /// Opaque host-side realloc-func handle.
    pub realloc: u64,
    /// String encoding the memory-mode trampoline should use.
    pub string_encoding: StringEncoding,
}

/// Host-side registration record for a WIT interface the host provides.
///
/// Populated on `host-provider` construction (WIT-native via the guest-
/// exported `wasmos:host/embedder-api@0.1.0` constructor, raw-extern
/// via `wasmcm_register_host_provider`). The `memory` slot is `None`
/// until `attach-memory` opt-in is called (Holdout-3.5); once populated
/// it carries the memory-mode dispatch triple. Replace-semantics on
/// repeated `attach-memory` calls mirrors the guest-side
/// `RuntimeState::attach_host_provider_memory` (wasm-cm@9c2d606).
#[derive(Clone, Debug)]
pub struct ProviderEntry {
    /// Fully-qualified WIT interface name this provider satisfies.
    pub interface_name: String,
    /// Number of functions on the interface (used for guest-side
    /// bounds-checking on dispatch; not enforced by this host today).
    pub num_funcs: u32,
    /// Memory-mode context attached via `attach-memory`, or `None`
    /// for pre-Holdout-3.5 providers (backwards-compat).
    pub memory: Option<ProviderMemoryContext>,
}

/// Data stored in the wasmtime Store — accessed via `caller.data_mut()`.
///
/// Handle tables + engine reference. All primitive closures read/write
/// this through the wasmtime store's data channel.
pub struct HostState {
    /// Wasmtime engine for compiling modules on demand.
    pub engine: Engine,
    /// Module handle table.
    pub modules: HandleTable<ModuleRec>,
    /// Instance handle table.
    pub instances: HandleTable<Instance>,
    /// Function handle table.
    pub funcs: HandleTable<FuncRec>,
    /// Memory handle table.
    pub memories: HandleTable<Memory>,
    /// Table handle table.
    pub tables: HandleTable<Table>,
    /// Global handle table.
    pub globals: HandleTable<Global>,
    /// Host-provider registration table (Holdout-3.5, wasm-cm@9c2d606).
    ///
    /// A row is inserted per registered provider; the `memory` slot on
    /// each entry stays `None` until `host-provider.attach-memory`
    /// opt-in is called. Pre-Holdout-3.5 embedders never populate this
    /// table and every downstream primitive that inspects it treats
    /// absence as "no memory-mode context" — backwards-compat with
    /// providers registered before the WIT surface grew `attach-memory`.
    pub providers: HandleTable<ProviderEntry>,
    /// Runtime-guest instance — used to reach its `wasmcm_alloc` for
    /// result-frame writing. Set by the shim after linking.
    pub runtime_guest: Option<Instance>,
}

impl HostState {
    /// Fresh host state bound to `engine`.
    #[must_use]
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            modules: HandleTable::new(),
            instances: HandleTable::new(),
            funcs: HandleTable::new(),
            memories: HandleTable::new(),
            tables: HandleTable::new(),
            globals: HandleTable::new(),
            providers: HandleTable::new(),
            runtime_guest: None,
        }
    }

    /// Register a host-provider row. Convenience helper analogous to
    /// the guest-side `wasmcm_register_host_provider` / WIT
    /// `host-provider.constructor` — populates the [`providers`] table
    /// with `memory: None`. Returns the fresh non-zero handle.
    ///
    /// [`providers`]: HostState::providers
    pub fn register_provider(&self, interface_name: impl Into<String>, num_funcs: u32) -> Handle {
        self.providers.insert(ProviderEntry {
            interface_name: interface_name.into(),
            num_funcs,
            memory: None,
        })
    }

    /// Attach a memory-mode context to a previously registered provider.
    ///
    /// Returns `false` when `handle` is not currently live (matches the
    /// guest-side `attach_memory_on_unknown_handle_returns_false`
    /// semantics on `RuntimeState::attach_host_provider_memory` in
    /// `crates/wasmcm-runtime-guest/src/runtime_state.rs`).
    ///
    /// Additive: providers whose `attach-memory` is never called stay
    /// with `memory: None`. Replace-semantics on repeated calls — the
    /// prior context is silently dropped (mirrors the WIT doc comment
    /// on `host-provider.attach-memory` in `wit/wasmos-host/embedder.wit`).
    #[must_use]
    pub fn attach_provider_memory(&self, handle: Handle, ctx: ProviderMemoryContext) -> bool {
        let Some(mut entry) = self.providers.get(handle) else {
            return false;
        };
        entry.memory = Some(ctx);
        self.providers.replace(handle, entry)
    }
}
