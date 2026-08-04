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

use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};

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

// Native backend — direct in-process access to secure-log's Rust API
// bypassing the wasm provider component. Used when the CLI is invoked
// without `--provider <path.wasm>`; see the module docs for the trust
// posture (this backend does NOT enforce capability grants, that's the
// composed-provider path's job).
pub mod native_backend;
pub use native_backend::{lift_secure_log_error, NativeBackend};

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
        // Route through the native `ControlError` mirror below so both
        // backends land in the same Rust-side taxonomy before lifting
        // to `AuditError`. Cheap — the wasm-backend enum and the
        // native enum are variant-for-variant equivalent.
        ControlError::from(e).into()
    }
}

// -----------------------------------------------------------------
// Native mirror of the WIT `control-error` variant.
//
// The bindgen expansion produces `secure_log_exports::types::ControlError`
// scoped to the loaded `.wasm` provider component — it's the type that
// crosses the wasmtime boundary. `NativeBackend` (see native_backend.rs)
// does NOT go through wasmtime; it needs a first-class Rust enum with
// the same variant shape so the `LogError → ControlError` lift the
// composed provider would apply lives in normal Rust code.
//
// This is the type ADR-0020 §Vendored substrate documents the 11-arm
// `SecureLogError → ControlError` mapping against; the lift lives in
// `native_backend::lift_secure_log_error`.

/// Rust-side mirror of `wasmos:secure-log@0.1.0/types.control-error`.
///
/// Variant-for-variant equivalent to `secure_log_exports::types::ControlError`
/// (the bindgen expansion of the same WIT variant), but not tied to a
/// loaded `.wasm` component. Used by the native backend so a
/// `wasmosctl audit ...` invocation without `--provider <path.wasm>`
/// still produces the same structured error taxonomy as the
/// composed-provider path.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ControlError {
    /// Grant does not permit the requested op / stream / tenant.
    /// Never produced by the native backend — capability enforcement
    /// happens upstream of the substrate; a `--native` invocation
    /// bypasses tenant scoping entirely. See `NativeBackend`'s module
    /// docs for the trust posture.
    #[error("not authorized: {0}")]
    NotAuthorized(String),
    /// Named stream / segment / seqno does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// Hash chain, inclusion proof, or checkpoint signature did not
    /// verify — evidence of tampering or bit-rot. MUST NOT be
    /// swallowed (ADR-0016 §Load-bearing invariants #4).
    #[error("integrity violation: {0}")]
    IntegrityViolation(String),
    /// Backend surfaced a diagnostic. Backend-specific.
    #[error("backend: {0}")]
    Backend(String),
    /// Request itself was malformed.
    #[error("invalid: {0}")]
    Invalid(String),
}

impl From<secure_log_exports::types::ControlError> for ControlError {
    fn from(e: secure_log_exports::types::ControlError) -> Self {
        use secure_log_exports::types::ControlError as W;
        match e {
            W::NotAuthorized(s) => ControlError::NotAuthorized(s),
            W::NotFound(s) => ControlError::NotFound(s),
            W::IntegrityViolation(s) => ControlError::IntegrityViolation(s),
            W::Backend(s) => ControlError::Backend(s),
            W::Invalid(s) => ControlError::Invalid(s),
        }
    }
}

impl From<ControlError> for AuditError {
    fn from(e: ControlError) -> Self {
        match e {
            ControlError::NotAuthorized(s) => AuditError::NotAuthorized(s),
            ControlError::NotFound(s) => AuditError::NotFound(s),
            ControlError::IntegrityViolation(s) => AuditError::IntegrityViolation(s),
            ControlError::Backend(s) => AuditError::Backend(s),
            ControlError::Invalid(s) => AuditError::Invalid(s),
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
    linker: Linker<()>,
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
        // The world is exports-only; no host impls to add to the
        // linker. The loaded component must be pre-composed so every
        // `secure-log:log/*` import is satisfied inside the graph.
        let linker: Linker<()> = Linker::new(&engine);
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
        store: &mut Store<()>,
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
    pub async fn open(&self, store: &mut Store<()>, config: &str) -> Result<(), AuditError> {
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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
        store: &mut Store<()>,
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

/// Construct a fresh `Store<()>` from an [`AuditClient`]'s engine.
/// Wrapper kept out of `AuditClient` proper so the client type stays
/// `Clone` (a Store is not Clone).
pub fn new_store(client: &AuditClient) -> Store<()> {
    Store::new(client.engine(), ())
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
