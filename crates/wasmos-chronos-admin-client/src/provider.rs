//! `ProviderClient` — the `--provider <composed.wasm>` path for
//! [`wasmos-chronos-guest`] cdylibs (ADR-0015 §Rollout S3b
//! continuation of S3).
//!
//! [`wasmos-chronos-guest`]: https://github.com/tegmentum/wasmos-runtime/tree/main/crates/wasmos-chronos-guest
//!
//! # What this module does
//!
//! Loads a *pre-composed* `chronos-guest` `.wasm` component off disk
//! (or in-memory bytes) via wasmtime, wires `wasi:*` on the linker
//! through [`wasmtime_wasi::p2::add_to_linker_async`], instantiates
//! it against a caller-supplied [`Store<HostState>`], and drives its
//! exported `wasmos:sql-procedure/provider@1.0.0` interface with
//! typed Rust arguments and results.
//!
//! The full `ChronosAdminClient` shape in the parent [`crate`] is
//! deliberately kept for embedders wiring the three primitive
//! imports (`wasmcm:host/core-engine`, `wasmos:host/timers`,
//! `sqlink:wasm/high-level`) themselves via a custom linker. This
//! module is the pre-composed sibling: the loaded `.wasm` has ALL
//! non-wasi imports satisfied inside its own graph via `wac plug`,
//! so the client's linker only owns `wasi:*`.
//!
//! # Layered vs full-linker paths
//!
//! | Path | Imports the client resolves | Loaded `.wasm` shape |
//! | ---- | --------------------------- | -------------------- |
//! | [`ChronosAdminClient`] (parent module) | Everything the world declares | Raw chronos-guest cdylib (imports unsatisfied) |
//! | [`ProviderClient`] (this module) | `wasi:*` only | Composed graph (`wac plug` output) |
//!
//! Same shape [`wasmosctl::AuditClient`] uses for its `--provider
//! <composed.wasm>` path against the ADR-0020 secure-log admin world.
//!
//! [`wasmosctl::AuditClient`]: https://github.com/tegmentum/wasmos-runtime/tree/main/crates/wasmosctl
//! [`ChronosAdminClient`]: crate::ChronosAdminClient
//!
//! # Bindgen root
//!
//! The bindgen expansion below keys off the exports-only
//! `chronos-provider-client` world declared in
//! `wit/chronos-admin-world/world.wit` (alongside the full
//! `chronos-admin` world the parent module uses). This world has
//! ZERO imports and just the one export the upstream
//! `wasmos:chronos/chronos-admin` world publishes, so the emitted
//! `add_to_linker` helpers only need to bind `wasi:*`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wasmtime::component::{Component, HasData, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::AdminError;

// -----------------------------------------------------------------
// Bindgen expansion — exports-only world.
//
// `path` reuses the same vendored WIT tree the parent module's
// full-linker bindgen keys off. `world` selects the ADR-0015 §S3b-
// continuation caller-side world declared in the same `world.wit`
// file. Two worlds under one package is a standard WIT pattern —
// bindgen resolves the world alias without cross-world coupling.
//
// `exports: { default: async }` matches the parent bindgen — the
// exported `procedures` + `invoke` become `call_procedures` /
// `call_invoke` async wrappers so tokio drives the polling loop.
mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/chronos-admin-world",
        world: "chronos-provider-client",
        exports: { default: async },
    });
}

// Re-export the bindgen output so downstream callers can reach the
// typed handles directly.
pub use bindings::ChronosProviderClient as ProviderBindings;
pub use bindings::exports::wasmos::sql_procedure as sql_procedure_exports;

/// Typed re-exports of the WIT-generated types callers name in their
/// own signatures. Kept as `pub use` (not `pub type`) so the WIT
/// rustdoc on each record / variant flows through.
pub use sql_procedure_exports::provider::{
    InvocationContext, ProcedureDefinition, ProcedureError as WitProcedureError,
    ProcedureResult, Value,
};

// -----------------------------------------------------------------
// Failure surface.
//
// Wraps the parent module's [`AdminError`] with the two extra
// variants specific to the pre-composed path (missing/unreadable
// provider .wasm), following the same shape `AuditError` in the
// sibling `wasmosctl` crate uses.
// -----------------------------------------------------------------

/// Failure surface for [`ProviderClient`] calls.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// The `--provider <path.wasm>` argument was empty or the file
    /// could not be read. Almost always means the operator has not
    /// yet built or placed a composed chronos-guest `.wasm`; the
    /// higher-level caller typically prints an ADR-0015 §Rollout
    /// S3b pointer alongside this error.
    #[error("provider component missing at {path}: {reason}")]
    ProviderMissing { path: PathBuf, reason: String },

    /// The wasm component failed to compile or instantiate. Almost
    /// always means the loaded `.wasm` is not a fully composed
    /// chronos-guest — e.g. it still has open
    /// `wasmcm:host/core-engine` or `sqlink:wasm/high-level` imports
    /// that [`ProviderClient`] does not wire (see crate rustdoc
    /// §"Layered vs full-linker paths").
    #[error("chronos-guest provider instantiate: {0}")]
    Instantiate(#[source] wasmtime::Error),

    /// The exported call trapped or returned a `wasmtime::Error`
    /// before producing a `procedure-result`.
    #[error("chronos-guest provider invoke trap: {0}")]
    Invoke(#[source] wasmtime::Error),

    /// The provider returned a [`procedure-error`] variant. See the
    /// nested [`AdminError`] for the projected variant meanings —
    /// `not-found` / `unauthorized` / `invalid-argument` / `conflict`
    /// / `internal`.
    ///
    /// [`procedure-error`]: sql_procedure_exports::provider::ProcedureError
    #[error(transparent)]
    Procedure(#[from] AdminError),
}

impl From<WitProcedureError> for ProviderError {
    fn from(e: WitProcedureError) -> Self {
        // The bindgen expansion in this module generates its OWN
        // `ProcedureError` type, distinct from the parent module's
        // `sql_procedure_exports::provider::ProcedureError` even
        // though both project the same WIT `procedure-error`
        // variant. We re-project onto the parent `AdminError` by
        // hand so callers matching on `AdminError` see one taxonomy
        // regardless of which client (`ChronosAdminClient` or
        // `ProviderClient`) surfaced the error.
        let admin = match e {
            WitProcedureError::NotFound => AdminError::NotFound,
            WitProcedureError::Unauthorized => AdminError::Unauthorized,
            WitProcedureError::InvalidArgument(s) => AdminError::InvalidArgument(s),
            WitProcedureError::Conflict(s) => AdminError::Conflict(s),
            WitProcedureError::Internal(s) => AdminError::Internal(s),
        };
        ProviderError::Procedure(admin)
    }
}

// -----------------------------------------------------------------
// Host state.
//
// `HostState` carries a `WasiCtx` + a `ResourceTable` so
// `wasmtime_wasi::p2::add_to_linker_async` can bind `wasi:*` on the
// linker at construction time. Same shape `tests/e2e-wasm32/host/
// tests/smoke.rs` uses for its own composed-guest smoke — kept
// public so downstream callers that want to customise the WASI
// context (extra preopens, env vars, custom stdio) can build one and
// hand it to [`ProviderClient::new_store`].
// -----------------------------------------------------------------

/// State type the wasmtime `Store<S>` carries for a [`ProviderClient`]
/// call. Owns the `wasi:*` context + a resource table.
pub struct HostState {
    table: ResourceTable,
    wasi: WasiCtx,
}

impl HostState {
    /// Build a `HostState` inheriting the host process's stdio and
    /// env. Reasonable default for the CLI + smoke paths. Callers
    /// that need a custom wasi posture (preopened dirs, sanitised
    /// env, ...) should use [`HostState::with_wasi`] and build the
    /// `WasiCtx` themselves via `WasiCtx::builder()`.
    #[must_use]
    pub fn inherit_stdio() -> Self {
        let wasi = WasiCtx::builder().inherit_stdio().inherit_env().build();
        Self::with_wasi(wasi)
    }

    /// Build a `HostState` from a caller-supplied `WasiCtx`. Use this
    /// when the WASI posture is not "inherit stdio/env" — a smoke
    /// test that needs a preopened tempdir, a service that wants
    /// sandboxed stdio, ...
    #[must_use]
    pub fn with_wasi(wasi: WasiCtx) -> Self {
        Self {
            table: ResourceTable::new(),
            wasi,
        }
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// -----------------------------------------------------------------
// Host-provided non-wasi imports.
//
// ADR-0016 (audit) + ADR-0021 (capability-authority) added two
// imports to the chronos-guest world that were not part of the
// upstream `chronos-admin` world when `ProviderClient` first shipped.
// Both are host-provided at wasmtime instantiation time — same
// pattern as `wasi:cli/environment` (satisfied by `wasmtime_wasi`
// above). The default impls here are:
//
// - `wasmos:host/capability-authority.check(...)` — always
//   `Decision::Permit(None)`. Matches the shape-baseline guest
//   posture (`crates/wasmos-chronos-guest/README.md` §"Deliberately
//   still deferred / Capability enforcement") — a downstream that
//   wants real enforcement builds its own composed graph via the
//   full-linker `ChronosAdminClient` path and wires a real authority
//   backend into the linker themselves.
//
// - `wasmos:audit/audit.append(...)` — accepts the event and returns
//   a fixed sentinel `audit-id` (32 zero bytes, matches the SHA-256
//   width of a real sealed id). The read-only smoke paths
//   (`list-jobs`, `get-job`) never call `append`, so this stub is
//   only reached if a downstream calls a mutating procedure through
//   `ProviderClient` — at which point the caller should be composing
//   `wasmos-audit-provider` + a `secure-log:log` substrate into the
//   graph and using the full-linker path, not the pre-composed one.
// -----------------------------------------------------------------

use bindings::wasmos::audit::{
    audit as audit_iface, types as audit_types_iface,
};
use bindings::wasmos::host::capability_authority as cap_authority_iface;

impl cap_authority_iface::Host for HostState {
    fn check(
        &mut self,
        _capability: String,
        _constraints: Vec<cap_authority_iface::Constraint>,
    ) -> cap_authority_iface::Decision {
        // Permissive by default — the shape-baseline chronos-guest
        // does not enforce capabilities on the host side of the
        // `ProviderClient` boundary (see module rustdoc). A real
        // authority backend belongs in the full-linker path.
        cap_authority_iface::Decision::Permit(None)
    }
}

// `wasmos:audit/types` is a type-only interface — the generated
// `Host` trait is empty, but bindgen still requires an impl to
// bind the interface on the linker.
impl audit_types_iface::Host for HostState {}

impl audit_iface::Host for HostState {
    fn append(&mut self, _event: audit_iface::Event) -> audit_iface::AuditId {
        // Discard-and-return sentinel — see module rustdoc for the
        // full-linker escape hatch. Width matches ADR-0016
        // `audit-id = list<u8>` (SHA-256 of the sealed record).
        vec![0u8; 32]
    }
}

// Marker type plumbing `&mut HostState` through the bindgen
// `HasData` layer — same pattern as `wasmos-runtime`'s `HostData`
// marker (see `src/lib.rs` around the `add_all_to_linker` helper).
struct ProviderHostData;

impl HasData for ProviderHostData {
    type Data<'a> = &'a mut HostState;
}

// -----------------------------------------------------------------
// Client handle.
// -----------------------------------------------------------------

/// A loaded pre-composed chronos-guest `.wasm` component with its
/// wasmtime Engine + Component + Linker preassembled. Load once at
/// startup; call [`ProviderClient::procedures`] /
/// [`ProviderClient::invoke`] many times, one `Store<HostState>` per
/// logical unit of work.
///
/// The client is [`Clone`] because engine + component + linker are
/// cheap-to-clone handle types (Arc-shared internally by wasmtime).
pub struct ProviderClient {
    engine: Engine,
    inner: Arc<ClientInner>,
}

struct ClientInner {
    component: Component,
    linker: Linker<HostState>,
}

impl Clone for ProviderClient {
    fn clone(&self) -> Self {
        Self {
            engine: self.engine.clone(),
            inner: Arc::clone(&self.inner),
        }
    }
}

impl ProviderClient {
    /// Load a composed provider `.wasm` from disk and build the
    /// client. Returns [`ProviderError::ProviderMissing`] if the path
    /// does not exist or cannot be read. This is the canonical CLI /
    /// smoke-test entry point.
    ///
    /// The `.wasm` MUST be a pre-composed graph — every
    /// non-`wasi:*` import declared by the upstream
    /// `wasmos:chronos/chronos-admin` world (i.e.
    /// `wasmcm:host/core-engine`, `wasmos:host/timers`,
    /// `sqlink:wasm/high-level`) has to be satisfied inside the
    /// graph via `wac plug` or dead-code-eliminated by LLVM. If any
    /// import remains open, `Component::from_binary` returns a
    /// linker-registration error at instantiate time.
    pub fn from_provider_path(path: impl AsRef<Path>) -> Result<Self, ProviderError> {
        let path = path.as_ref().to_path_buf();
        if path.as_os_str().is_empty() {
            return Err(ProviderError::ProviderMissing {
                path,
                reason: "no path provided".into(),
            });
        }
        let bytes = std::fs::read(&path).map_err(|e| ProviderError::ProviderMissing {
            path: path.clone(),
            reason: e.to_string(),
        })?;
        Self::from_provider_bytes(&bytes)
    }

    /// Build the client from in-memory `.wasm` bytes. Useful for
    /// tests and callers that source the component from somewhere
    /// other than the filesystem (e.g. an OCI-artifact-registry
    /// pull that hands the bytes back as `Vec<u8>`).
    pub fn from_provider_bytes(bytes: &[u8]) -> Result<Self, ProviderError> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        // wasmtime 47 removed the standalone `async_support` toggle —
        // enabling the `async` feature on the wasmtime dep (see the
        // crate Cargo.toml) is the whole opt-in now.
        let engine = Engine::new(&cfg).map_err(ProviderError::Instantiate)?;
        let component =
            Component::from_binary(&engine, bytes).map_err(ProviderError::Instantiate)?;

        let mut linker: Linker<HostState> = Linker::new(&engine);
        // Wire `wasi:cli / wasi:filesystem / wasi:io / wasi:clocks /
        // wasi:random / wasi:sockets` into the linker. The composed
        // chronos-guest transitively imports a subset of these
        // through the wasm32-wasip2 target's std / tokio-time /
        // sqlink-runtime deps; wiring the whole surface is cheap and
        // avoids "linker missing" traps on transitively-added imports.
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(ProviderError::Instantiate)?;

        // Wire the two host-provided non-wasi imports the
        // shape-baseline chronos-guest reaches at first-invoke
        // (ADR-0021 capability-authority + ADR-0016 audit). Impls
        // live above alongside the `HostState` — see their block
        // comments for the permissive / discard policies. Downstream
        // callers that want real enforcement / persistence use the
        // full-linker `ChronosAdminClient` path.
        cap_authority_iface::add_to_linker::<HostState, ProviderHostData>(
            &mut linker,
            |s| s,
        )
        .map_err(ProviderError::Instantiate)?;
        audit_types_iface::add_to_linker::<HostState, ProviderHostData>(
            &mut linker,
            |s| s,
        )
        .map_err(ProviderError::Instantiate)?;
        audit_iface::add_to_linker::<HostState, ProviderHostData>(
            &mut linker,
            |s| s,
        )
        .map_err(ProviderError::Instantiate)?;

        Ok(Self {
            engine,
            inner: Arc::new(ClientInner { component, linker }),
        })
    }

    /// The wasmtime engine this client was built against. Callers
    /// use this to construct `Store<HostState>` instances that share
    /// the engine's compile / codegen caches.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Construct a fresh `Store<HostState>` from this client's
    /// engine with a caller-supplied [`HostState`]. Kept outside
    /// [`ProviderClient`]'s Clone impl so the client type stays
    /// Clone (a Store is not Clone).
    #[must_use]
    pub fn new_store(&self, state: HostState) -> Store<HostState> {
        Store::new(&self.engine, state)
    }

    /// Instantiate the composed component against the caller-supplied
    /// `store`. Returns the typed bindings handle exposing the
    /// exported `wasmos:sql-procedure/provider@1.0.0` interface.
    pub async fn instantiate(
        &self,
        store: &mut Store<HostState>,
    ) -> Result<ProviderBindings, ProviderError> {
        ProviderBindings::instantiate_async(store, &self.inner.component, &self.inner.linker)
            .await
            .map_err(ProviderError::Instantiate)
    }

    /// Call the exported `procedures` function — return the
    /// provider's declared procedure catalog. Convenience wrapper
    /// that instantiates + calls in one step.
    ///
    /// For the shape-baseline chronos-guest this returns exactly 10
    /// definitions under the `wasmos.chronos` schema (create-job,
    /// update-job, get-job, list-jobs, pause-job, resume-job,
    /// delete-job, trigger-now, list-occurrences, cancel-execution)
    /// — see the native `ChronosProcedureProvider::procedures()` for
    /// the source of truth.
    pub async fn procedures(
        &self,
        store: &mut Store<HostState>,
    ) -> Result<Vec<ProcedureDefinition>, ProviderError> {
        let b = self.instantiate(store).await?;
        b.wasmos_sql_procedure_provider()
            .call_procedures(&mut *store)
            .await
            .map_err(ProviderError::Invoke)
    }

    /// Call the exported `invoke` function — dispatch one procedure
    /// call. Convenience wrapper matching [`ProviderClient::procedures`].
    ///
    /// `procedure` is the procedure name (e.g. `"list-jobs"`,
    /// `"create-job"`); `arguments` is the wasmos:sql-value list per
    /// the provider's declared `procedure-definition`; `context`
    /// carries the invocation-context the SQL service would
    /// ordinarily supply (principal, capabilities snapshot,
    /// correlation-id, optional idempotency operation-id).
    pub async fn invoke(
        &self,
        store: &mut Store<HostState>,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProviderError> {
        let b = self.instantiate(store).await?;
        let raw = b
            .wasmos_sql_procedure_provider()
            .call_invoke(&mut *store, procedure, arguments, context)
            .await
            .map_err(ProviderError::Invoke)?;
        raw.map_err(ProviderError::from)
    }
}

// -----------------------------------------------------------------
// Small conversion helpers callers commonly reach for. Kept out of
// the wire-format hot path — the WIT-emitted enum names are already
// concise (`Value::VNull`, `Value::VS64(_)`, etc.); these helpers
// exist so callers can talk "empty context" / "no arguments" without
// spelling the full struct literal twice.
// -----------------------------------------------------------------

/// Build a placeholder [`InvocationContext`] with an empty principal
/// / capability list and the given correlation-id. Handy for smoke
/// tests and read-only calls (`list-jobs`, `get-job`) where the
/// provider does not consult the principal / capability fields.
///
/// A real SQL-service caller supplies the full attested context —
/// this helper is deliberately narrow: it exists so a smoke test can
/// call `invoke("wasmos.chronos.list-jobs", vec![],
/// empty_context("smoke-corr"))` without repeating the struct
/// literal at every call-site.
#[must_use]
pub fn empty_context(correlation_id: &str) -> InvocationContext {
    InvocationContext {
        principal: String::new(),
        capabilities: Vec::new(),
        correlation_id: correlation_id.to_string(),
        operation_id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-only assertion — proves the bindgen expansion against
    // the exports-only `chronos-provider-client` world is valid and
    // the client type has the expected shape without requiring a
    // real composed `.wasm` (which is fixture-optional; the e2e
    // harness at `tests/e2e-chronos-guest-composed/` provides one).
    #[test]
    fn client_type_shape_compiles() {
        fn assert_send<T: Send>() {}
        assert_send::<ProviderError>();
        assert_send::<ProviderClient>();
        assert_send::<HostState>();
    }

    // The provider-missing arm must surface a clean error without
    // touching wasmtime instantiation — this is the message a
    // downstream CLI displays when the operator runs
    // `<tool> --provider <path>` before a composed `.wasm` is on
    // disk.
    #[test]
    fn missing_provider_path_errors_cleanly() {
        match ProviderClient::from_provider_path("") {
            Err(ProviderError::ProviderMissing { .. }) => {}
            Err(other) => panic!("expected ProviderMissing, got {other:?}"),
            Ok(_) => panic!("expected ProviderMissing, got Ok"),
        }

        match ProviderClient::from_provider_path("/nonexistent/chronos-guest-composed.wasm") {
            Err(ProviderError::ProviderMissing { .. }) => {}
            Err(other) => panic!("expected ProviderMissing, got {other:?}"),
            Ok(_) => panic!("expected ProviderMissing, got Ok"),
        }
    }

    // Sanity check on the small `empty_context` helper — it exists
    // to keep call-sites tidy, so an assertion on the struct shape
    // is cheap insurance against a future field addition silently
    // changing what a call-site sends over the wire.
    #[test]
    fn empty_context_has_expected_shape() {
        let ctx = empty_context("corr-abc");
        assert_eq!(ctx.principal, "");
        assert!(ctx.capabilities.is_empty());
        assert_eq!(ctx.correlation_id, "corr-abc");
        assert_eq!(ctx.operation_id, None);
    }

    // `AdminError` conversion round-trips every variant of the WIT
    // `procedure-error`. Repeats the parent module's coverage on the
    // `ProviderError` wrapper to prove the flatten-through-From
    // chain works — a caller matches on `ProviderError::Procedure(e)`
    // and gets the parent `AdminError` variants without touching
    // bindgen types.
    #[test]
    fn wit_procedure_error_maps_through_admin_error() {
        // Cover each arm via the `From<WitProcedureError>` impl the
        // parent `AdminError` type provides — this module's
        // `From<WitProcedureError> for ProviderError` delegates to
        // that, so testing the wrapped mapping here covers the
        // whole chain.
        let mapped: ProviderError = WitProcedureError::NotFound.into();
        assert!(matches!(
            mapped,
            ProviderError::Procedure(AdminError::NotFound)
        ));

        let mapped: ProviderError = WitProcedureError::Unauthorized.into();
        assert!(matches!(
            mapped,
            ProviderError::Procedure(AdminError::Unauthorized)
        ));

        let mapped: ProviderError = WitProcedureError::InvalidArgument("bad".into()).into();
        assert!(matches!(
            mapped,
            ProviderError::Procedure(AdminError::InvalidArgument(ref s)) if s == "bad"
        ));

        let mapped: ProviderError = WitProcedureError::Conflict("stale".into()).into();
        assert!(matches!(
            mapped,
            ProviderError::Procedure(AdminError::Conflict(ref s)) if s == "stale"
        ));

        let mapped: ProviderError = WitProcedureError::Internal("boom".into()).into();
        assert!(matches!(
            mapped,
            ProviderError::Procedure(AdminError::Internal(ref s)) if s == "boom"
        ));
    }
}
