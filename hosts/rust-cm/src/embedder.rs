//! `wasmos:host/embedder@0.1.0` — ADR-006 embedder implementation
//! (WIT-native, ADR-008 §Migration Rust-CLI lane).
//!
//! This module is the ADR-008 §Migration replacement for Task 31's
//! 1,607-LOC hand-rolled binding layer. Per ADR-006 the shape is:
//!
//! * `wasmtime::component::bindgen!` consumes
//!   [`crates/wasmcm-runtime-guest/wit/embedder.wit`](../../../crates/wasmcm-runtime-guest/wit/embedder.wit)
//!   — the runtime-guest's wit-bindgen-shape variant of the world, which
//!   wraps the resources in `interface embedder-api` — and emits
//!   host-role bindings for the exported resources plus a linker-add
//!   trait for the imported `embedder-callbacks` interface. See
//!   §"Shape mismatch" below for why the canonical
//!   `wit/wasmos-host/embedder.wit` is not consumable here.
//! * [`wasmos_start`] is the ~150-LOC native shim ADR-006 calls out —
//!   creates an engine, loads a componentized `wasmcm_runtime_guest`
//!   blob via `wasmtime::component::Component`, wires the
//!   `EmbedderCallbacks` trait onto the store, instantiates the world,
//!   and returns an [`EmbedderRuntime`] handle whose methods delegate
//!   into the generated `Embedder` type's resource methods.
//!
//! # ADR-008 status at this landing
//!
//! Task 36 landed the runtime-guest wit-bindgen guest scaffold
//! (`crates/wasmcm-runtime-guest/src/wit_bindings.rs`); Task 37 is the
//! env-mapping fix that enables `wasm-tools component new` to emit a
//! real componentized `wasmcm_runtime_guest.component.wasm`. Until
//! Task 37 lands, the componentized blob does not exist, so
//! [`wasmos_start`] returns a coded skip-friendly [`Error`] and the
//! sandwich test at `hosts/rust-cm/tests/sandwich.rs` skips.
//!
//! # Shape mismatch — canonical WIT vs. bindgen-consumable WIT
//!
//! `wit/wasmos-host/embedder.wit` uses **hoisted world resources**
//! (`world embedder { resource host-provider { ... } resource
//! runtime-instance { ... } import embedder-callbacks; }`). ADR-006
//! §Shape chose this to keep JVM bindgen's output free of a dead-weight
//! wrapper interface. `wasmtime::component::bindgen!` on that shape
//! treats the resources as world-level **imports** (traits
//! `HostHostProvider` / `HostRuntimeInstance` the host would
//! *implement*), not exports the host *consumes* — see
//! `expand`ed output on wasmtime 47.0.2:
//!   `pub trait EmbedderImports: HostHostProvider + HostRuntimeInstance {}`
//! This mirrors wit-bindgen 0.36's guest-role behavior recorded in
//! `crates/wasmcm-runtime-guest/wit/embedder.wit` head comment. The
//! runtime-guest sidesteps it by wrapping the resources in
//! `interface embedder-api` and exporting the interface. This module
//! consumes the runtime-guest's wit file for the same reason.
//!
//! The receipt is: **the canonical `wit/wasmos-host/embedder.wit`
//! needs the `embedder-api` wrapper** — the "no dead-weight wrapper"
//! choice does not survive contact with either bindgen. Reconciling
//! is out of scope here (it triggers a coordinated JVM-lane regen)
//! but tracked in the guest wit file's `TODO(ADR-008 follow-on)`.
//!
//! # Additional caveat
//! **Runtime-instance methods are guest-side stubs.** Task 36's
//! `wit_bindings.rs` wires only `host-provider.new` end-to-end;
//! `runtime-instance.instantiate` / `.call-export` / `.introspect`
//! / `.verify-world` return a coded `error::other` with a
//! `TODO(ADR-008 follow-on)` message. Even once the componentized
//! blob exists, calling those methods surfaces the guest-side stub
//! verbatim through this file's [`Error`] type.

#![allow(clippy::doc_markdown)]

use std::path::PathBuf;
use std::sync::Arc;

use wasmtime::component::{Component, HasData, Linker, ResourceAny};
use wasmtime::{Engine, Store};

// ---------------------------------------------------------------------------
// wasmtime::component::bindgen! — host-role bindings for the canonical
// wasmos:host/embedder@0.1.0 world.
//
// The generated code lives in the `bindings` module so it does not
// collide with the crate-level `bindings` module in `lib.rs` (which
// binds wasmcm:host/core-engine and friends against a different world).
// ---------------------------------------------------------------------------

/// Generated host bindings for `wasmos:host/embedder@0.1.0`.
#[allow(clippy::pedantic, missing_docs)]
pub mod bindings {
    wasmtime::component::bindgen!({
        world: "embedder",
        // Point at the runtime-guest's own WIT — the canonical
        // `wit/wasmos-host/embedder.wit` uses hoisted-world resources
        // which wasmtime bindgen treats as world-level *imports* the
        // host would implement, not exports the host consumes. The
        // runtime-guest's WIT wraps them in `interface embedder-api`
        // which is the shape that generates usable host bindings.
        // Both WITs describe the same wire; see the module header
        // §"Shape mismatch" for the reconciliation TODO.
        path: "../../crates/wasmcm-runtime-guest/wit",
        // Keep the generated `Error` distinct from `wasmtime::Error` by
        // routing the import trait's fallible return through
        // `Result<T, String>` verbatim — the WIT declares the
        // callback error channel as `string`, so bindgen already emits
        // the plain shape. No additional trappable_imports config is
        // needed here.
        with: {},
    });
}

// ---------------------------------------------------------------------------
// Public API surface — mirrors Task 31's shape so downstream callers
// (`hosts/rust-cm/tests/sandwich.rs`, future embedder consumers) see
// no observable rename.
// ---------------------------------------------------------------------------

/// Coded reason for an embedder-surface failure. Mirrors
/// `enum error-code` on `world embedder`.
pub use bindings::exports::wasmos::host::embedder_api::ErrorCode;

/// Free-form-message error record. Mirrors `record error`.
pub use bindings::exports::wasmos::host::embedder_api::Error;

/// Opaque resource identity for a host-implemented WIT interface.
///
/// The runtime-guest's `host-provider` resource is a `ResourceAny` at
/// the wasmtime component boundary; this wrapper holds it and hands out
/// clones (`ResourceAny: Copy`) via [`ImportSatisfaction::new`]. The
/// underlying handle stays live for the lifetime of the owning
/// [`EmbedderRuntime`] — dropping this wrapper does not release the
/// guest slot, matching Task 31's raw-extern shape and the WIT
/// resource lifecycle deferred in ADR-008 §Deferred.
#[derive(Clone, Copy)]
pub struct HostProvider {
    resource: ResourceAny,
}

impl HostProvider {
    /// The underlying `ResourceAny` handle. Exposed for diagnostics and
    /// for callers that need to pass it into a raw wasmtime call.
    #[must_use]
    pub fn resource_any(&self) -> ResourceAny {
        self.resource
    }
}

/// One `import-satisfaction` row — pairs a WIT interface name with the
/// [`HostProvider`] that satisfies it. Borrows the provider so a single
/// provider can satisfy multiple interfaces if the caller wants.
pub struct ImportSatisfaction<'a> {
    /// Fully-qualified interface name, e.g.
    /// `"wasip2:host/primitives@0.1.0"`.
    pub interface_name: String,
    /// Provider satisfying the interface.
    pub provider: &'a HostProvider,
}

impl<'a> ImportSatisfaction<'a> {
    /// Constructor mirroring the JVM-lane record.
    #[must_use]
    pub fn new(interface_name: impl Into<String>, provider: &'a HostProvider) -> Self {
        Self {
            interface_name: interface_name.into(),
            provider,
        }
    }
}

/// Host-implemented trait routing every guest-side host call, monotonic
/// clock read, and random-byte request back through the caller.
///
/// Mirrors WIT `interface embedder-callbacks`. The `wasmos_start` shim
/// installs a bridging shim onto the wasmtime linker that dispatches
/// through the caller's `Arc<dyn EmbedderCallbacks>`.
pub trait EmbedderCallbacks: Send + Sync {
    /// Route a guest-triggered host call. See ADR-006 §host-call.
    ///
    /// # Errors
    /// Returns a message that surfaces to the caller of
    /// [`RuntimeInstance::call_export`] as
    /// [`ErrorCode::HostCallbackFailed`].
    fn host_call(
        &self,
        provider_handle: u32,
        func_idx: u32,
        args: &[u8],
    ) -> Result<Vec<u8>, String>;

    /// Monotonic nanoseconds since an unspecified epoch.
    fn now_monotonic_ns(&self) -> u64;

    /// Fill `len` bytes with cryptographic randomness. Empty vec signals
    /// unavailable — guest falls back to a deterministic seed.
    fn read_random(&self, len: u32) -> Vec<u8>;
}

// ---------------------------------------------------------------------------
// Store data + generated-import trait plumbing.
// ---------------------------------------------------------------------------

/// Per-store state carried by the wasmtime `Store<HostState>`. Holds
/// an `Arc<dyn EmbedderCallbacks>` the generated import trait
/// dispatches through. No `ResourceTable` needed — the resources this
/// world declares are **exports** the host consumes, not imports the
/// host implements, so bindgen never asks for a table.
pub struct HostState {
    callbacks: Arc<dyn EmbedderCallbacks>,
}

impl HostState {
    fn new(callbacks: Arc<dyn EmbedderCallbacks>) -> Self {
        Self { callbacks }
    }
}

/// `HasData` marker matching the store state — wasmtime's `add_to_linker`
/// projection uses this to hand the generated import trait a `&mut
/// HostState` slice per call.
pub struct HostStateData;

impl HasData for HostStateData {
    type Data<'a> = &'a mut HostState;
}

impl bindings::wasmos::host::embedder_callbacks::Host for HostState {
    fn host_call(
        &mut self,
        provider_handle: u32,
        func_idx: u32,
        args: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        self.callbacks.host_call(provider_handle, func_idx, &args)
    }

    fn now_monotonic_ns(&mut self) -> u64 {
        self.callbacks.now_monotonic_ns()
    }

    fn read_random(&mut self, len: u32) -> Vec<u8> {
        self.callbacks.read_random(len)
    }
}

// ---------------------------------------------------------------------------
// wasmos_start — the ~150-LOC native shim ADR-006 calls out.
// ---------------------------------------------------------------------------

/// `wasmos_start` (ADR-006). Boot the componentized runtime-guest,
/// installing the caller's [`EmbedderCallbacks`] as the sole imported
/// interface.
///
/// `component_bytes` must be a **componentized** runtime-guest — the
/// output of `wasm-tools component new` on the core `wasmcm_runtime_guest.wasm`
/// blob. The core-wasm-only blob the Task 31 embedder used is rejected
/// with [`ErrorCode::InvalidComponent`].
///
/// # Errors
/// * [`ErrorCode::InvalidComponent`] if `component_bytes` does not parse
///   or validate as a Component Model binary.
/// * [`ErrorCode::Other`] on any wasmtime setup / instantiation failure.
pub fn wasmos_start(
    component_bytes: &[u8],
    callbacks: Arc<dyn EmbedderCallbacks>,
) -> Result<EmbedderRuntime, Error> {
    let engine = Engine::default();
    let component =
        Component::from_binary(&engine, component_bytes).map_err(|e| Error {
            code: ErrorCode::InvalidComponent,
            message: format!("runtime-guest component blob did not parse: {e}"),
        })?;
    let mut linker: Linker<HostState> = Linker::new(&engine);
    bindings::wasmos::host::embedder_callbacks::add_to_linker::<_, HostStateData>(
        &mut linker,
        |s| s,
    )
    .map_err(|e| other_err(format!("add embedder-callbacks to linker: {e}")))?;
    let mut store = Store::new(&engine, HostState::new(callbacks));
    let embedder = bindings::Embedder::instantiate(&mut store, &component, &linker)
        .map_err(|e| other_err(format!("instantiate componentized runtime-guest: {e}")))?;
    Ok(EmbedderRuntime {
        store,
        embedder,
    })
}

fn other_err(message: impl Into<String>) -> Error {
    Error {
        code: ErrorCode::Other,
        message: message.into(),
    }
}

// ---------------------------------------------------------------------------
// Runtime handles.
// ---------------------------------------------------------------------------

/// The `wasmos_start` return value — the object the embedder hands out
/// to application code. Owns the componentized runtime-guest instance
/// and the wasmtime `Store<HostState>` its callbacks route through.
///
/// **Not `Clone`** — wasmtime `Store` is single-owner. Task 31's
/// hand-rolled wrapper was `Clone` because it held the store inside an
/// `Arc<Mutex<...>>`; the componentized path scopes the store to the
/// runtime handle (mirroring the JVM lane's `WasmcmEmbedderRuntime`).
pub struct EmbedderRuntime {
    store: Store<HostState>,
    embedder: bindings::Embedder,
}

impl EmbedderRuntime {
    /// Task 31 API compat alias for [`wasmos_start`]. New callers should
    /// prefer the free function — it names the ADR-006 shim explicitly.
    ///
    /// # Errors
    /// Same as [`wasmos_start`].
    pub fn start(
        component_bytes: &[u8],
        callbacks: Arc<dyn EmbedderCallbacks>,
    ) -> Result<Self, Error> {
        wasmos_start(component_bytes, callbacks)
    }

    /// Register a host-implemented interface with the guest. Mirrors
    /// `host-provider.constructor(interface-name, num-funcs)`.
    ///
    /// # Errors
    /// [`ErrorCode::Other`] on any wasmtime-side dispatch failure.
    pub fn register_host_provider(
        &mut self,
        interface_name: &str,
        num_funcs: u32,
    ) -> Result<HostProvider, Error> {
        let resource = self
            .embedder
            .wasmos_host_embedder_api()
            .host_provider()
            .call_constructor(&mut self.store, interface_name, num_funcs)
            .map_err(|e| other_err(format!("host-provider constructor: {e}")))?;
        Ok(HostProvider { resource })
    }

    /// Load, validate, and instantiate a component through the
    /// runtime-guest. Mirrors `runtime-instance.instantiate`.
    ///
    /// # Errors
    /// Surfaces the guest's coded error verbatim, or wraps a wasmtime
    /// failure as [`ErrorCode::Other`].
    pub fn instantiate(
        &mut self,
        component_bytes: &[u8],
        imports: &[ImportSatisfaction<'_>],
    ) -> Result<RuntimeInstance, Error> {
        let wit_imports: Vec<bindings::exports::wasmos::host::embedder_api::ImportSatisfaction> =
            imports
                .iter()
                .map(|s| bindings::exports::wasmos::host::embedder_api::ImportSatisfaction {
                    interface_name: s.interface_name.clone(),
                    // `ResourceAny: Copy` — the underlying handle
                    // remains held by the caller's `HostProvider`
                    // wrapper; passing the copy in matches WIT
                    // `borrow<host-provider>` semantics.
                    provider: s.provider.resource,
                })
                .collect();
        let resource = self
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_instantiate(&mut self.store, component_bytes, &wit_imports)
            .map_err(|e| other_err(format!("runtime-instance.instantiate host call: {e}")))?
            .map_err(map_guest_err)?;
        Ok(RuntimeInstance { resource })
    }
}

/// Mirrors `resource runtime-instance`. Handle onto a live guest-side
/// instance. Every op flows through the owning [`EmbedderRuntime`].
///
/// `ResourceAny: Copy`, so this wrapper is `Clone + Copy` and the
/// underlying handle stays live for the runtime's lifetime (matches
/// the JVM lane's `RuntimeInstance` shape).
#[derive(Clone, Copy)]
pub struct RuntimeInstance {
    resource: ResourceAny,
}

impl RuntimeInstance {
    /// Invoke a component export by fully-qualified name. Mirrors
    /// `runtime-instance.call-export(name, args)`.
    ///
    /// # Errors
    /// Surfaces the guest err verbatim.
    pub fn call_export(
        &self,
        runtime: &mut EmbedderRuntime,
        name: &str,
        args: &[u8],
    ) -> Result<Vec<u8>, Error> {
        runtime
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_call_export(&mut runtime.store, self.resource, name, args)
            .map_err(|e| other_err(format!("runtime-instance.call-export host call: {e}")))?
            .map_err(map_guest_err)
    }

    /// Mirrors `runtime-instance.introspect`. Currently a guest-side
    /// stub (Task 36's `wit_bindings.rs` returns an empty string until
    /// the ADR-008 follow-on lands).
    ///
    /// # Errors
    /// [`ErrorCode::Other`] on any wasmtime-side dispatch failure.
    pub fn introspect(&self, runtime: &mut EmbedderRuntime) -> Result<String, Error> {
        runtime
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_introspect(&mut runtime.store, self.resource)
            .map_err(|e| other_err(format!("runtime-instance.introspect host call: {e}")))
    }

    /// Mirrors `runtime-instance.verify-world(expected-wit)`. Currently
    /// a guest-side stub — same status as [`Self::introspect`].
    ///
    /// # Errors
    /// Surfaces the guest err verbatim, or wraps a wasmtime failure as
    /// [`ErrorCode::Other`].
    pub fn verify_world(
        &self,
        runtime: &mut EmbedderRuntime,
        expected_wit: &str,
    ) -> Result<(), Error> {
        runtime
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_verify_world(&mut runtime.store, self.resource, expected_wit)
            .map_err(|e| other_err(format!("runtime-instance.verify-world host call: {e}")))?
            .map_err(map_guest_err)
    }

    /// The underlying `ResourceAny` handle. Exposed for diagnostics.
    #[must_use]
    pub fn resource_any(&self) -> ResourceAny {
        self.resource
    }
}

fn map_guest_err(e: bindings::exports::wasmos::host::embedder_api::Error) -> Error {
    Error {
        code: e.code,
        message: e.message,
    }
}

// ---------------------------------------------------------------------------
// Componentized-blob discovery helper (used by the sandwich test and
// eventually by tools that want a default lookup path).
// ---------------------------------------------------------------------------

/// Look up a componentized runtime-guest blob path.
///
/// Order matches Task 31's core-blob discovery: the
/// `WASMCM_RUNTIME_GUEST_COMPONENT_WASM` env var first, then the
/// workspace-relative fallback under `dist/`.
///
/// Returns `None` if neither exists — callers surface a coded skip
/// (matches the sandwich test's `WASMCM_SANDWICH_SKIP=...` pattern).
#[must_use]
pub fn locate_componentized_runtime_guest(manifest_dir: &str) -> Option<PathBuf> {
    const ENV_KEY: &str = "WASMCM_RUNTIME_GUEST_COMPONENT_WASM";
    if let Ok(v) = std::env::var(ENV_KEY) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let candidates = [
        "../../dist/wasmcm_runtime_guest.component.wasm",
        "../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm",
    ];
    for rel in candidates {
        let p = PathBuf::from(manifest_dir).join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
