//! Rust host-side client for the `wasmos:secure-log@0.1.0/control`
//! interface (ADR-0020).
//!
//! # What this crate does
//!
//! Wraps `wasmtime::component::bindgen!` against a vendored copy of
//! `wit/deps/wasmos-secure-log/control.wit` so `wasmosctl audit ...`
//! (and other native Rust callers — control-plane services,
//! integration test harnesses) can instantiate a compiled
//! `wasmos-secure-log-admin` `.wasm` component and drive its exported
//! control-plane operations with typed Rust arguments and results,
//! without going through the `CALL wasmos.audit.*(...)` SQL dispatch
//! path (there is no such path — the control-plane surface is
//! deliberately not exposed through SQL; see ADR-0020).
//!
//! # Why "host-side" bindgen, not `wit-bindgen`
//!
//! `wit-bindgen::generate!` produces GUEST bindings — Rust code that
//! a wasm-component compiled to `wasm32-wasip2` uses to satisfy its
//! imports and export its exports. `crates/wasmos-audit-provider/`
//! is the canonical guest-side example in this workspace.
//!
//! This crate is the OPPOSITE end of the same contract. It compiles
//! to a native target (rlib + bin), links `wasmtime`, and loads a
//! `.wasm` component from disk and CALLS INTO its exports from Rust.
//! Same shape as `crates/wasmos-chronos-admin-client/`, wired against
//! the ADR-0020 world.
//!
//! # Prerequisite that does not yet exist
//!
//! A real `wasmos-secure-log-admin.wasm` component built against
//! `wasmos:secure-log/admin-provider` does not yet exist in this
//! workspace. ADR-0020 §Consequences notes this: shipping the CLI
//! against the fixed WIT contract unblocks the provider-component
//! implementation as a separate landing.
//!
//! Until the provider component ships, `AuditClient::from_provider_path`
//! surfaces a clean [`AuditError::ProviderMissing`] error if the
//! `--provider <path.wasm>` path is empty or unreadable, and the CLI
//! prints a pointer to the ADR / follow-up doc.
//!
//! # World shape
//!
//! This crate's bindgen root is `wit/wasmosctl-audit-world/world.wit`
//! — a caller-side aggregation of `wasmos:secure-log/{types, control}`
//! that assumes a *pre-composed* provider `.wasm` (all
//! `secure-log:log/*` imports already satisfied inside the composed
//! graph). A caller that wants to instantiate a non-composed
//! admin-provider can key off the upstream `admin-provider` world
//! with its own bindgen! expansion; that path is out of scope for the
//! CLI's canonical flow.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// -----------------------------------------------------------------
// Bindgen expansion.
//
// `path` points at the vendored WIT tree; `world` selects the local
// aggregation world at `wit/wasmosctl-audit-world/world.wit`. The
// vendored tree carries the same package identities as the workspace
// `wit/deps/*` tree (see the top of the vendored files) so the
// bindgen output matches what a downstream that later composes
// against the upstream world would see, minus the local aggregation
// package's world alias.
//
// `exports: { default: async }` mirrors `wasmos-chronos-admin-client`'s
// bindgen — the exported control operations become `call_*` async
// wrappers so the CLI's tokio runtime drives the polling.
mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/wasmosctl-audit-world",
        world: "audit-client",
        exports: { default: async },
    });
}

// Re-export the bindgen output so downstream callers can reach the
// generated typed handles + `instantiate_async` helper directly.
pub use bindings::AuditClient as AuditClientBindings;
pub use bindings::exports::wasmos::secure_log as secure_log_exports;

// -----------------------------------------------------------------
// Host state for the wasmtime `Store<HostState>` the client operates
// against. Bundles a `wasmtime_wasi::WasiCtx` (so the composed
// provider's substrate imports of `wasi:*` — `secure-log-file` needs
// `wasi:filesystem` for `open(path)`, every WASI-p2 component needs
// the boilerplate CLI / IO / clocks / random baggage — resolve
// against a real context) with a `ResourceTable` (required by
// `WasiView`).
//
// Default state (`HostState::new()` / `Default`) inherits stdio for
// panic messages but has NO preopened directories, matching the CLI's
// bare `--provider <path.wasm>` posture. Callers that need
// filesystem access (e.g. the composed-provider e2e smoke,
// substrate `open(path)` invocations) build a
// [`wasmtime_wasi::WasiCtxBuilder`] with `preopened_dir` /
// `inherit_env` / etc. and pass it to
// [`AuditClient::store_with_wasi`].
//
// The store data is publicly documented so downstream drivers can
// build their own `Store<HostState>` with custom wasi contexts (the
// operator's `--preopen <host>=<guest>` flag on any future landing
// would build a `WasiCtx` here).
pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
}

impl HostState {
    /// Build a fresh [`HostState`] with the supplied WASI context.
    /// Callers wanting the CLI's default posture (inherit stdio, no
    /// preopens) prefer [`Default::default`] / [`HostState::new`].
    #[must_use]
    pub fn from_wasi(wasi: WasiCtx) -> Self {
        Self {
            wasi,
            table: ResourceTable::new(),
        }
    }

    /// The CLI's default host state: inherit stdio (so guest panics
    /// surface in operator terminals), NO preopened directories. A
    /// substrate that dispatches `open(path)` on wasi:filesystem
    /// against this state gets `err(no-preopens)` — the caller must
    /// build a custom [`HostState::from_wasi`] with preopens for
    /// filesystem-backed substrates.
    #[must_use]
    pub fn new() -> Self {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio();
        Self::from_wasi(builder.build())
    }
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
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

// ADR-0021 host impl for the CLI's rescue-tool posture.
//
// The composed provider dispatches every control-op through
// `wasmos:host/capability-authority.check(...)` (see
// `crates/wasmos-secure-log-admin/src/lib.rs`). wasmosctl runs as an
// operator CLI without an ambient authority to check grants against —
// same "no capability enforcement" posture the `native_backend`
// documents. We satisfy the import with a permit-all impl so the
// composed graph instantiates cleanly and every control-op executes
// against the substrate.
//
// A downstream driver that WANTS policy enforcement (e.g. a
// `wasmos-runtime`-embedded call site with real grant state) would
// build its own `Store` + linker + wire the real
// `CapabilityAuthority::check`; wasmosctl deliberately does not pull
// `wasmos-runtime` in (10-minute compile).
impl bindings::wasmos::host::capability_authority::Host for HostState {
    fn check(
        &mut self,
        _capability: String,
        _constraints: Vec<bindings::wasmos::host::capability_authority::Constraint>,
    ) -> bindings::wasmos::host::capability_authority::Decision {
        bindings::wasmos::host::capability_authority::Decision::Permit(None)
    }
}

// -----------------------------------------------------------------
// Typed error surface.
//
// `control-error` in `wasmos:secure-log/types` is the stable
// classifier — see the WIT file for the variant meanings
// (not-authorized / not-found / integrity-violation / backend /
// invalid). We project it into a Rust enum so CLI code + downstream
// library callers can match without touching bindgen types and so
// `wasmtime::Error` (trap / bindgen / linker failures) sits in the
// same taxonomy alongside the provider-missing signal the CLI's
// `--provider` flag surfaces.

/// Failure surface for [`AuditClient`] calls. Combines the
/// provider-declared `control-error` variants with the host-side
/// failure classes (instantiation trap, export invocation trap,
/// provider-not-loaded).
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// The `--provider <path.wasm>` argument was empty or the file
    /// could not be read. Almost always means the operator has not
    /// yet built or placed a `wasmos-secure-log-admin.wasm`
    /// component; the CLI prints an ADR-0020 pointer alongside this
    /// error at `main()` boundary.
    #[error("provider component missing at {path}: {reason}")]
    ProviderMissing { path: PathBuf, reason: String },

    /// The wasm component failed to compile or instantiate against
    /// the linker. Typically means the loaded `.wasm` is not a fully
    /// composed `wasmos-secure-log-admin` — e.g. it still has open
    /// `secure-log:log/*` imports that `wasmosctl` does not wire.
    #[error("wasmos-secure-log-admin instantiate: {0}")]
    Instantiate(#[source] wasmtime::Error),

    /// The exported call trapped or returned a `wasmtime::Error`
    /// before producing a control-plane result.
    #[error("wasmos-secure-log-admin invoke trap: {0}")]
    Invoke(#[source] wasmtime::Error),

    /// The provider returned `control-error::not-authorized`. The
    /// caller's capability grant does not permit the requested op /
    /// stream / tenant.
    #[error("not authorized: {0}")]
    NotAuthorized(String),

    /// The provider returned `control-error::not-found`. The named
    /// stream / segment / seqno does not exist.
    #[error("not found: {0}")]
    NotFound(String),

    /// The provider returned `control-error::integrity-violation`.
    /// Hash chain, inclusion proof, or checkpoint signature did not
    /// verify — evidence of tampering or bit-rot. See ADR-0016
    /// §Load-bearing invariants #4 — this MUST NOT be swallowed.
    #[error("INTEGRITY VIOLATION: {0}")]
    IntegrityViolation(String),

    /// The provider returned `control-error::backend`. The underlying
    /// store surfaced a diagnostic; backend-specific.
    #[error("backend: {0}")]
    Backend(String),

    /// The provider returned `control-error::invalid`. The request
    /// itself was malformed (bad seqno range, missing field, unknown
    /// tier, ...).
    #[error("invalid request: {0}")]
    Invalid(String),
}

impl From<secure_log_exports::types::ControlError> for AuditError {
    fn from(e: secure_log_exports::types::ControlError) -> Self {
        use secure_log_exports::types::ControlError as W;
        match e {
            W::NotAuthorized(s) => AuditError::NotAuthorized(s),
            W::NotFound(s) => AuditError::NotFound(s),
            W::IntegrityViolation(s) => AuditError::IntegrityViolation(s),
            W::Backend(s) => AuditError::Backend(s),
            W::Invalid(s) => AuditError::Invalid(s),
        }
    }
}

// -----------------------------------------------------------------
// Re-exports of the bindgen-generated types callers name in their
// own function signatures. Kept as `pub use` (not `pub type`) so the
// docstrings on the WIT records / variants flow through.
pub use secure_log_exports::types::{StreamId, StreamPolicy, Tier};
pub use secure_log_exports::control::{
    EntryFields, InclusionProof, SegmentInfo, Severity,
};

// -----------------------------------------------------------------
// Client handle.
//
// The client owns engine + component + linker; per-call `Store<()>`
// carries no host state because the world is exports-only (see
// `wit/wasmosctl-audit-world/world.wit`). Same shape
// `wasmos-chronos-admin-client::ChronosAdminClient` uses, specialised
// to `S = ()` because the caller doesn't need to plumb state through.
//
// Load once at startup; call any of the `list_streams` / `head` /
// `tail` / ... methods many times, one Store per logical unit of
// work.

/// A loaded `wasmos-secure-log-admin` `.wasm` component with its
/// wasmtime Engine + Component + Linker preassembled. Load once at
/// startup; call the typed operations many times.
///
/// The client is `Clone` because engine + component + linker are
/// cheap-to-clone handle types (Arc-shared internally by wasmtime).
pub struct AuditClient {
    engine: Engine,
    inner: Arc<ClientInner>,
}

struct ClientInner {
    component: Component,
    linker: Linker<HostState>,
}

impl Clone for AuditClient {
    fn clone(&self) -> Self {
        Self {
            engine: self.engine.clone(),
            inner: Arc::clone(&self.inner),
        }
    }
}

impl AuditClient {
    /// Load a provider `.wasm` from disk and build the client.
    /// Returns [`AuditError::ProviderMissing`] if the path does not
    /// exist or cannot be read. This is the CLI's canonical entry
    /// point.
    pub fn from_provider_path(path: impl AsRef<Path>) -> Result<Self, AuditError> {
        let path = path.as_ref().to_path_buf();
        if path.as_os_str().is_empty() {
            return Err(AuditError::ProviderMissing {
                path,
                reason: "no path provided".into(),
            });
        }
        let bytes = std::fs::read(&path).map_err(|e| AuditError::ProviderMissing {
            path: path.clone(),
            reason: e.to_string(),
        })?;
        Self::from_provider_bytes(&bytes)
    }

    /// Build the client from in-memory `.wasm` bytes. Useful for
    /// tests and callers that source the component from somewhere
    /// other than the filesystem.
    pub fn from_provider_bytes(bytes: &[u8]) -> Result<Self, AuditError> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        // wasmtime 47 removed the standalone `async_support` toggle —
        // enabling the `async` feature on the wasmtime dep (see the
        // crate Cargo.toml) is the whole opt-in now.
        let engine = Engine::new(&cfg).map_err(AuditError::Instantiate)?;
        let component =
            Component::from_binary(&engine, bytes).map_err(AuditError::Instantiate)?;
        // ADR-0021: the composed provider dispatches every control-op
        // through `wasmos:host/capability-authority.check(...)`. The
        // CLI has no ambient authority to enforce grants against
        // (rescue-tool posture — see `crates/wasmosctl/src/native_backend.rs`
        // module docs), so we wire a permit-all impl. That preserves
        // the CLI's "always usable" posture while letting the composed
        // graph load; a downstream driver that WANTS policy enforcement
        // (e.g. a `wasmos-runtime`-embedded call site) would build its
        // own `Store<HostState>` + linker with the real
        // `CapabilityAuthority::check` wired in.
        let mut linker: Linker<HostState> = Linker::new(&engine);
        // Wire wasi:preview2 baggage (cli / clocks / filesystem / io /
        // random / sockets). The substrate imports these — e.g.
        // `secure-log-file` needs `wasi:filesystem` for `open(path)`.
        // Async because the CLI's tokio runtime drives the polling.
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(AuditError::Instantiate)?;
        bindings::wasmos::host::capability_authority::add_to_linker::<
            HostState,
            HasSelf<HostState>,
        >(&mut linker, |data| data)
        .map_err(AuditError::Instantiate)?;
        Ok(Self {
            engine,
            inner: Arc::new(ClientInner { component, linker }),
        })
    }

    /// The wasmtime engine this client was built against. Callers
    /// use this to construct `Store<()>` instances that share the
    /// engine's compile / codegen caches.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Instantiate the provider component and return the typed
    /// bindings handle. Callers that want to reuse the same instance
    /// across multiple operations should hold onto the returned
    /// handle; the per-operation convenience wrappers below
    /// instantiate + call in one step.
    pub async fn instantiate(
        &self,
        store: &mut Store<HostState>,
    ) -> Result<AuditClientBindings, AuditError> {
        AuditClientBindings::instantiate_async(store, &self.inner.component, &self.inner.linker)
            .await
            .map_err(AuditError::Instantiate)
    }

    /// Open the backing secure-log store. Forwards to
    /// `control.open(config)`. MUST be called once before any other
    /// operation. `config` is the raw secure-log store locator (see
    /// the `secure-log:log/log.open` docs for backend-specific
    /// formats — typically a filesystem path for the SQLite backend).
    pub async fn open(&self, store: &mut Store<HostState>, config: &str) -> Result<(), AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_open(&mut *store, config)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Register a new stream. Idempotent on (tenant, name); repeated
    /// calls with a differing tier / policy return `invalid`.
    pub async fn create_stream(
        &self,
        store: &mut Store<HostState>,
        policy: &StreamPolicy,
    ) -> Result<(), AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_create_stream(&mut *store, policy)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Enumerate streams. `tenant: None` returns all streams the
    /// caller's grant covers; `tenant: Some(t)` restricts to `t`.
    pub async fn list_streams(
        &self,
        store: &mut Store<HostState>,
        tenant: Option<&str>,
    ) -> Result<Vec<StreamId>, AuditError> {
        // The bindgen expansion takes `Option<&String>` for the
        // `option<tenant-id>` argument. Materialise a local String
        // to hand a stable reference to; the CLI passes a
        // `--tenant` flag whose value already lives on the stack
        // frame for the length of the call.
        let owned = tenant.map(str::to_string);
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_list_streams(&mut *store, owned.as_ref())
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Soft-delete a stream. Existing entries remain readable and
    /// verifiable; new appends are rejected upstream by the
    /// wasmos-audit provider.
    pub async fn deprecate_stream(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
    ) -> Result<(), AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_deprecate_stream(&mut *store, id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Read one entry by its globally-unique seqno.
    pub async fn read_entry(
        &self,
        store: &mut Store<HostState>,
        seqno: u64,
    ) -> Result<EntryFields, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_read_entry(&mut *store, seqno)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Read a contiguous slice of entries from one stream.
    pub async fn read_range(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
        from_seqno: u64,
        to_seqno: u64,
    ) -> Result<Vec<EntryFields>, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_read_range(&mut *store, id, from_seqno, to_seqno)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Highest seqno in a stream, or `None` if empty.
    pub async fn stream_head(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
    ) -> Result<Option<u64>, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_stream_head(&mut *store, id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Force closure of the currently-open segment for a stream,
    /// Merkle-sealing everything appended since the last close.
    pub async fn close_segment(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
    ) -> Result<SegmentInfo, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_close_segment(&mut *store, id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// List every sealed segment for a stream, oldest first.
    pub async fn list_segments(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
    ) -> Result<Vec<SegmentInfo>, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_list_segments(&mut *store, id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Read one sealed segment by id.
    pub async fn read_segment(
        &self,
        store: &mut Store<HostState>,
        segment_id: u64,
    ) -> Result<SegmentInfo, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_read_segment(&mut *store, segment_id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Walk the per-entry hash chain between two seqnos (inclusive)
    /// and verify every link. Errors as `IntegrityViolation` on the
    /// first broken link.
    pub async fn verify_chain(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
        from_seqno: u64,
        to_seqno: u64,
    ) -> Result<(), AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_verify_chain(&mut *store, id, from_seqno, to_seqno)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Build a Merkle inclusion proof for one seqno.
    pub async fn build_inclusion_proof(
        &self,
        store: &mut Store<HostState>,
        seqno: u64,
    ) -> Result<InclusionProof, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_build_inclusion_proof(&mut *store, seqno)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Verify one segment's stored signature against its recomputed
    /// checkpoint hash. Returns the checkpoint hash on success.
    pub async fn verify_segment_signature(
        &self,
        store: &mut Store<HostState>,
        segment_id: u64,
    ) -> Result<Vec<u8>, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_verify_segment_signature(&mut *store, segment_id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }

    /// Verify a stream's whole signed-checkpoint chain from genesis
    /// to head. Returns the count of signed segments walked.
    pub async fn verify_checkpoint_chain(
        &self,
        store: &mut Store<HostState>,
        id: &StreamId,
    ) -> Result<u32, AuditError> {
        let b = self.instantiate(store).await?;
        b.wasmos_secure_log_control()
            .call_verify_checkpoint_chain(&mut *store, id)
            .await
            .map_err(AuditError::Invoke)?
            .map_err(AuditError::from)
    }
}

/// Construct a fresh `Store<HostState>` with the CLI's default host
/// state (inherit stdio, no preopens). Wrapper kept out of
/// `AuditClient` proper so the client type stays `Clone` (a Store is
/// not Clone).
///
/// Callers that need filesystem access (the composed-provider e2e
/// smoke's `open("/tmp/audit.log")`, a future `--preopen` CLI flag,
/// ...) build their own [`HostState`] via
/// [`wasmtime_wasi::WasiCtxBuilder`] + [`HostState::from_wasi`] and
/// call [`new_store_with`] instead.
pub fn new_store(client: &AuditClient) -> Store<HostState> {
    new_store_with(client, HostState::new())
}

/// Construct a `Store<HostState>` from a caller-supplied [`HostState`]
/// (typically built with a [`wasmtime_wasi::WasiCtxBuilder`] that
/// preopens directories or sets env vars). Use this when the
/// composed provider's substrate needs wasi:filesystem access — the
/// bare [`new_store`] path is stdio-only and every
/// `open(path)` against it surfaces as `no-preopens`.
pub fn new_store_with(client: &AuditClient, state: HostState) -> Store<HostState> {
    Store::new(client.engine(), state)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-only assertion — proves the bindgen expansion is valid
    // and the client type has the expected shape without requiring a
    // real wasmos-secure-log-admin.wasm component (which does not yet
    // exist, per crate rustdoc §"Prerequisite that does not yet
    // exist").
    #[test]
    fn client_type_shape_compiles() {
        fn assert_send<T: Send>() {}
        assert_send::<AuditError>();
        assert_send::<AuditClient>();
    }

    // The provider-missing arm must surface a clean error without
    // touching wasmtime instantiation — this is the message CLI users
    // see when they run `wasmosctl audit ...` before a provider
    // component is available.
    #[test]
    fn missing_provider_path_errors_cleanly() {
        // The `Result::unwrap_err` shortcut wants `T: Debug`, and
        // `AuditClient` is deliberately not Debug (holds a
        // `wasmtime::Engine`). Match on the Result directly.
        match AuditClient::from_provider_path("") {
            Err(AuditError::ProviderMissing { .. }) => {}
            Err(other) => panic!("expected ProviderMissing, got {other:?}"),
            Ok(_) => panic!("expected ProviderMissing, got Ok"),
        }

        match AuditClient::from_provider_path("/nonexistent/wasmos-secure-log-admin.wasm") {
            Err(AuditError::ProviderMissing { .. }) => {}
            Err(other) => panic!("expected ProviderMissing, got {other:?}"),
            Ok(_) => panic!("expected ProviderMissing, got Ok"),
        }
    }
}
