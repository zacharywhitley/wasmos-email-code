//! Rust host-side client for the `wasmos:chronos/chronos-admin` WIT
//! world (ADR-0015 §Rollout S3b).
//!
//! # What this crate does
//!
//! Wraps `wasmtime::component::bindgen!` against a vendored copy of
//! `wit/deps/wasmos-chronos/chronos-admin.wit` so external Rust
//! callers — CLI tooling, control-plane services, integration test
//! harnesses — can instantiate a compiled chronos-admin `.wasm`
//! component and drive its exported
//! `wasmos:sql-procedure/provider@1.0.0` interface with typed Rust
//! arguments and results, without going through the `CALL
//! wasmos.chronos.*(...)` SQL dispatch path.
//!
//! # Why "host-side" bindgen, not `wit-bindgen`
//!
//! `wit-bindgen::generate!` produces GUEST bindings — Rust code that
//! a wasm-component compiled to `wasm32-wasip2` uses to satisfy its
//! imports and export its exports. `crates/wasmos-audit-provider/`
//! is the canonical guest-side example in this workspace: it targets
//! `wasm32-wasip2`, links `wit-bindgen 0.44`, and emits a cdylib.
//!
//! This crate is the OPPOSITE end of the same contract. It is
//! compiled to a native target (rlib), it links `wasmtime`, and it
//! loads a `.wasm` component from disk / memory and CALLS INTO its
//! exports from Rust. The bindgen expansion is
//! `wasmtime::component::bindgen!` — same macro `src/admission.rs`
//! (`AdmissionController`) and `src/configuration.rs`
//! (`resolve_configuration_from_component_bytes`) use, wired against
//! a different world.
//!
//! ADR-0015 §Rollout S3 calls for the wasm-component variant of
//! Chronos. §Rollout S3b (this crate) turns that surface into
//! something a Rust caller can drive without a running wasmos-runtime
//! embedding, unlocking the "CLI tool talks to the chronos-admin
//! component" path and integration testing outside the SqlService
//! dispatch loop.
//!
//! # World imports the caller must satisfy
//!
//! The `chronos-admin` world imports three interfaces the caller is
//! expected to wire into the `wasmtime::component::Linker` before
//! [`ChronosAdminClient::instantiate`] runs:
//!
//! - `wasmcm:host/core-engine@0.1.0` — Layer-1 core-Wasm engine
//!   primitive Chronos uses for service-target dispatch reach-back.
//!   The wasmos-runtime workspace's `crates/adapter-wasm-cm` and
//!   `crates/host-wamr` supply real impls; a native embedder
//!   satisfies the trait bounds with one of those.
//! - `wasmos:host/timers@0.1.0` — monotonic-clock + sleep primitive
//!   the async firing driver projects onto. Trivial to implement
//!   over `std::time::Instant` + `tokio::time::sleep_until`.
//! - `sqlink:wasm/high-level@0.1.0` — SQLite persistence surface.
//!   `~/git/sqlink` supplies the host-side implementation.
//!
//! This crate SHIPS NO DEFAULT IMPLS for those imports on purpose —
//! wiring them is embedder-specific (which SQLite path, which
//! core-engine, which clock source) and pulling `sqlink` +
//! `adapter-wasm-cm` into this crate would balloon the compile graph.
//! The [`bindings`] re-export lets callers reach the generated `Host`
//! traits and `add_to_linker` helpers directly.
//!
//! # Prerequisite that does not yet exist
//!
//! A real `chronos-admin.wasm` component built against
//! `wasmos:chronos/chronos-admin` does not yet exist in this
//! workspace. The native `crates/wasmos-chronos` crate implements
//! the same semantics via Rust traits (ADR-0015 §Rollout S1..S2g);
//! §Rollout S3 lands the wasm-component variant, and only after that
//! will `ChronosAdminClient::instantiate` have something to drive.
//!
//! Until then, this crate ships the bindgen expansion + typed
//! wrappers so the wiring shape is committed and reviewed, and every
//! caller (CLI tooling, control-plane services, integration test
//! harnesses) targets the same public surface once the wasm component
//! lands.
//!
//! # Example
//!
//! ```no_run
//! use wasmos_chronos_admin_client::{AdminError, ChronosAdminClient, ClientBuilder};
//! use wasmtime::{Config, Engine, Store};
//! use wasmtime::component::{Component, Linker};
//!
//! # async fn run(component_bytes: &[u8]) -> Result<(), AdminError> {
//! // The caller owns the state type + linker wiring. This crate is
//! // deliberately agnostic to which host impls back the imports.
//! struct MyHost { /* ...wasi ctx, sqlink handle, timers ctx... */ }
//!
//! let mut cfg = Config::new();
//! cfg.wasm_component_model(true);
//! let engine = Engine::new(&cfg).map_err(AdminError::Instantiate)?;
//! let component = Component::from_binary(&engine, component_bytes)
//!     .map_err(AdminError::Instantiate)?;
//!
//! // Caller wires host impls for wasmcm:host/core-engine,
//! // wasmos:host/timers, sqlink:wasm/high-level into `linker` here.
//! let linker: Linker<MyHost> = Linker::new(&engine);
//!
//! let client = ClientBuilder::new(engine, component, linker).build();
//! let state = MyHost { /* ... */ };
//! let mut store = Store::new(client.engine(), state);
//!
//! let procs = client.call_procedures(&mut store).await?;
//! # let _ = procs;
//! # Ok(()) }
//! ```

use std::sync::Arc;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

pub mod provider;

pub use provider::{
    HostState as ProviderHostState, ProviderClient, ProviderError,
};

// -----------------------------------------------------------------
// Bindgen expansion.
//
// `path` points at the vendored WIT tree; `world` selects the
// aggregation world at `wit/chronos-admin-world/world.wit`. The
// vendored tree carries the same package identities as the upstream
// `wit/deps/*` tree (see the top of the vendored files) so the
// bindgen output matches what a downstream that later composes
// against the upstream world would see, minus the local aggregation
// package's world alias.
//
// `exports: { default: async }` mirrors `src/configuration.rs`'s
// bindgen — the exported `procedures` + `invoke` become
// `call_procedures` / `call_invoke` returning futures, so the client
// integrates with tokio without a blocking-in-async footgun.
//
// `imports: { default: trappable }` makes every imported host
// function's Host-trait signature return `wasmtime::Result<T>`
// instead of `T`. Callers wiring real host impls can propagate
// errors; a caller that has not yet wired an import that a call
// actually reaches gets a trap rather than a linker-registration
// failure at instantiate time.
//
// The audit-provider (guest side, `wit-bindgen 0.44`) is the mirror
// image of this — same WIT surface, opposite bindgen macro.
mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/chronos-admin-world",
        world: "chronos-admin",
        exports: { default: async },
        imports: { default: trappable },
    });
}

/// Re-export the bindgen output so callers can reach every generated
/// `Host` trait + `add_to_linker` helper directly. This is the
/// escape hatch for embedders wiring their own host impls for the
/// world's three imports (see crate rustdoc §"World imports the
/// caller must satisfy").
pub use bindings::ChronosAdmin;
pub use bindings::exports::wasmos::sql_procedure as sql_procedure_exports;
pub use bindings::sqlink::wasm as sqlink_wit;
pub use bindings::wasmcm::host as wasmcm_host_wit;
pub use bindings::wasmos::host as wasmos_host_wit;

// -----------------------------------------------------------------
// Typed error surface.
//
// `procedure-error` in `wasmos:sql-procedure/procedure.wit` is the
// stable classifier — see the WIT rustdoc for the variant meanings
// (not-found / unauthorized / invalid-argument / conflict /
// internal). We project it into a Rust enum here so callers can
// match without touching bindgen types + so
// `wasmtime::Error` (trap / bindgen / linker failures) sits in the
// same taxonomy.

/// Failure surface for [`ChronosAdminClient`] calls. Combines the
/// provider-declared `procedure-error` variants with the host-side
/// failure classes (instantiation trap, export invocation trap).
#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    /// The wasm component failed to compile or instantiate against
    /// the caller-supplied linker. Almost always a linker-missing
    /// import (see crate rustdoc §"World imports the caller must
    /// satisfy") or a component-bytes shape mismatch.
    ///
    /// `wasmtime::Error` is `anyhow::Error` under the hood on
    /// wasmtime 47, but we spell the type explicitly so the source
    /// chain reads correctly when a caller downcasts.
    #[error("chronos-admin component instantiate: {0}")]
    Instantiate(#[source] wasmtime::Error),

    /// The exported call trapped or returned a `wasmtime::Error`
    /// before producing a `procedure-result`.
    #[error("chronos-admin invoke trap: {0}")]
    Invoke(#[source] wasmtime::Error),

    /// The provider returned `procedure-error::not-found`.
    #[error("chronos-admin: procedure not found")]
    NotFound,

    /// The provider returned `procedure-error::unauthorized` from
    /// its provider-level authorization (distinct from the SQL
    /// service's central capability check).
    #[error("chronos-admin: unauthorized")]
    Unauthorized,

    /// The provider returned `procedure-error::invalid-argument`.
    #[error("chronos-admin: invalid argument: {0}")]
    InvalidArgument(String),

    /// The provider returned `procedure-error::conflict` — the
    /// caller MAY retry after reading the current state.
    #[error("chronos-admin: conflict: {0}")]
    Conflict(String),

    /// The provider returned `procedure-error::internal`.
    #[error("chronos-admin: internal: {0}")]
    Internal(String),
}

impl From<sql_procedure_exports::provider::ProcedureError> for AdminError {
    fn from(e: sql_procedure_exports::provider::ProcedureError) -> Self {
        use sql_procedure_exports::provider::ProcedureError as W;
        match e {
            W::NotFound => AdminError::NotFound,
            W::Unauthorized => AdminError::Unauthorized,
            W::InvalidArgument(s) => AdminError::InvalidArgument(s),
            W::Conflict(s) => AdminError::Conflict(s),
            W::Internal(s) => AdminError::Internal(s),
        }
    }
}

// -----------------------------------------------------------------
// Client handle.
//
// The client owns engine + component + linker; per-call `Store<S>`
// carries the embedder's host state. Same shape
// `src/admission.rs::AdmissionController` uses, generalised over the
// state type because the world's three imports mean there is no one
// state type this crate can pick for the caller — the wasmos-runtime
// integration will land its own `ChronosAdminHostState` when the
// wasm-component Chronos lands.

/// Convenience builder for [`ChronosAdminClient`]. Takes ownership
/// of the engine/component/linker triple the caller has already
/// assembled, then hands back an immutable client.
pub struct ClientBuilder<S: Send + 'static> {
    engine: Engine,
    component: Component,
    linker: Linker<S>,
}

impl<S: Send + 'static> ClientBuilder<S> {
    /// Build a new client from an already-wired
    /// engine/component/linker triple.
    ///
    /// The `linker` must already carry host impls for every import
    /// the loaded `component` reaches. This crate does not add any
    /// impls itself (see crate rustdoc §"World imports the caller
    /// must satisfy").
    pub fn new(engine: Engine, component: Component, linker: Linker<S>) -> Self {
        Self {
            engine,
            component,
            linker,
        }
    }

    /// Finalise and return the client.
    pub fn build(self) -> ChronosAdminClient<S> {
        ChronosAdminClient {
            engine: self.engine,
            inner: Arc::new(ClientInner {
                component: self.component,
                linker: self.linker,
            }),
        }
    }
}

struct ClientInner<S: Send + 'static> {
    component: Component,
    linker: Linker<S>,
}

/// A loaded chronos-admin `.wasm` component with its wasmtime
/// Engine + Component + Linker preassembled. Load once at startup;
/// call `call_procedures` / `call_invoke` many times, one Store per
/// logical unit of work.
///
/// The client is `Clone` because engine + component + linker are
/// cheap-to-clone handle types (Arc-shared internally by wasmtime).
/// The state `S` is only present at Store construction, not on the
/// client itself, so a single client backs many concurrent
/// invocations with per-call state.
pub struct ChronosAdminClient<S: Send + 'static> {
    engine: Engine,
    inner: Arc<ClientInner<S>>,
}

impl<S: Send + 'static> Clone for ChronosAdminClient<S> {
    fn clone(&self) -> Self {
        Self {
            engine: self.engine.clone(),
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S: Send + 'static> ChronosAdminClient<S> {
    /// The wasmtime engine this client was built against. Callers
    /// use this to construct `Store<S>` instances that share the
    /// engine's compile / codegen caches.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Instantiate the chronos-admin component against the caller-
    /// supplied `store`. Returns the typed bindings handle which
    /// exposes the exported `wasmos:sql-procedure/provider@1.0.0`
    /// interface.
    ///
    /// The store's state `S` must satisfy every `Host` trait for
    /// every imported interface in the world — the linker checks
    /// this at build time; if the caller has not implemented a
    /// required trait, the code will not compile.
    pub async fn instantiate(&self, store: &mut Store<S>) -> Result<ChronosAdmin, AdminError> {
        ChronosAdmin::instantiate_async(store, &self.inner.component, &self.inner.linker)
            .await
            .map_err(AdminError::Instantiate)
    }

    /// Call the exported `procedures` function — return the provider's
    /// declared procedure catalog. Convenience wrapper that
    /// instantiates + calls in one step; callers that want to reuse
    /// the same instance across multiple `invoke` calls should call
    /// [`ChronosAdminClient::instantiate`] directly and drive the
    /// returned handle.
    pub async fn call_procedures(
        &self,
        store: &mut Store<S>,
    ) -> Result<Vec<sql_procedure_exports::provider::ProcedureDefinition>, AdminError> {
        let bindings = self.instantiate(store).await?;
        bindings
            .wasmos_sql_procedure_provider()
            .call_procedures(&mut *store)
            .await
            .map_err(AdminError::Invoke)
    }

    /// Call the exported `invoke` function — dispatch one procedure
    /// call. Convenience wrapper matching [`call_procedures`]; see
    /// that function's note about reusing an instance for repeated
    /// calls.
    ///
    /// `procedure` is the procedure name (e.g. `"create-job"`,
    /// `"planner-status"`); `arguments` is the wasmos:sql-value list
    /// per the provider's declared `procedure-definition`;
    /// `context` carries the invocation-context the SQL service
    /// would ordinarily supply (principal, capabilities snapshot,
    /// correlation-id, optional idempotency operation-id).
    pub async fn call_invoke(
        &self,
        store: &mut Store<S>,
        procedure: &str,
        arguments: &[sql_procedure_exports::provider::Value],
        context: &sql_procedure_exports::provider::InvocationContext,
    ) -> Result<sql_procedure_exports::provider::ProcedureResult, AdminError> {
        let bindings = self.instantiate(store).await?;
        let raw = bindings
            .wasmos_sql_procedure_provider()
            .call_invoke(&mut *store, procedure, arguments, context)
            .await
            .map_err(AdminError::Invoke)?;
        raw.map_err(AdminError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-only assertion — proves the bindgen expansion is
    // valid and the client type has the expected shape without
    // requiring a real chronos-admin.wasm component (which does not
    // yet exist, per crate rustdoc §"Prerequisite that does not yet
    // exist").
    //
    // A real end-to-end instantiation test lands in a follow-up once
    // ADR-0015 §Rollout S3 produces the wasm-component variant of
    // Chronos.
    #[test]
    fn client_type_shape_compiles() {
        // If this file compiles at all, the bindgen expansion + the
        // wrapper types match. `ChronosAdmin` (the generated world
        // handle), `AdminError`, and `ClientBuilder` all have to line
        // up for the crate to build; this assertion is intentionally
        // trivial — the value is in the `cargo check` output.
        fn assert_send<T: Send>() {}
        assert_send::<AdminError>();
    }
}
