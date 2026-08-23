//! `wasmos-artifact-service-host` — native wasmtime satisfier for
//! `host:artifact-service@0.2.0` (ADR-0028).
//!
//! Runtime, name-based artifact resolution for guests running under
//! wasmos. Complements the two existing artifact-adjacent primitives:
//!
//! - `host:artifact-fetch@0.1.0` — admission-scoped, content-addressed
//!   (`crates/wasmos-artifact-cache/`).
//! - `wasmos:bootstrap-host/artifact-source@1.0.0` — bootstrap-only,
//!   name-based, one-shot (`wit/deps/wasmos-bootstrap-host/`).
//!
//! ## Registration
//!
//! Embedders register via the ADR-0027 `LinkerBuilder` hook:
//!
//! ```ignore
//! use wasmos_runtime::internal::HostState;
//! use wasmos_artifact_service_host::{
//!     add_to_linker, FsRootBackend, HostArtifactServiceCtx,
//! };
//! use std::path::PathBuf;
//!
//! // In HostState: expose &mut HostArtifactServiceCtx via a getter.
//! //
//! // Then in your LinkerBuilder<HostState>::add_to_linker impl:
//! let backend = FsRootBackend::new(PathBuf::from("/var/lib/models"));
//! // The ctx wraps whichever backend the embedder picks.
//! // HostState must be able to hand back &mut HostArtifactServiceCtx.
//! add_to_linker::<HostState>(linker, |hs| hs.artifact_service_ctx_mut())?;
//! ```
//!
//! ## Backends
//!
//! - [`FsRootBackend`] — the common case; `lookup(name)` reads
//!   `<root>/<name>` off disk with path-traversal rejection.
//! - Trait [`HostArtifactServiceBackend`] — for embedders that want
//!   in-memory maps, OCI cache, or manifest-walking.

mod error;
mod fs_root;

pub use error::to_artifact_error;
pub use fs_root::FsRootBackend;

use std::sync::Arc;
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

wasmtime::component::bindgen!({
    // Path relative to this crate's Cargo.toml, pointing back to the
    // workspace's WIT vendor dir. Same discipline as host-wamr.
    path: "../../wit/deps/host-artifact-service",
    // Native-host world — imports the service interface so the
    // bindgen emits `Host` / `HostArtifact` traits for us to
    // implement. The sibling `artifact-service-provider` world is
    // for in-guest satisfiers (adopt-lane JS shim, downstream
    // satisfier components) and exports the same interface.
    world: "artifact-service-native-host",
    with: {
        // Resource key syntax: `<package>/<interface>.<resource>`
        // — matches the wasmtime-47 `bindgen!` convention (see
        // host-wamr's `host:wamr/runtime.runtime` mapping).
        "host:artifact-service/service.artifact": ArtifactRes,
    },
});

/// The generated bindings expose:
///
/// - trait `host::artifact_service::service::Host` (with `lookup`,
///   `list_artifacts`)
/// - trait `host::artifact_service::service::HostArtifact` (with
///   `manifest`, `read`, `open_stream`, `drop`)
///
/// We re-export the WIT types under aliases so consumers can name
/// them without descending the generated module tree.
pub use host::artifact_service::service::{ArtifactError, ArtifactManifest};

/// A resolved artifact handle held on the host side.
///
/// Owns whatever the backend returned at `lookup()` time — either the
/// metadata alone (bytes still unfetched) or the bytes plus metadata
/// (backend chose eager materialisation). `read()` on the guest side
/// hits `bytes.get_or_insert_with(...)`, falling through to the
/// backend if not yet populated.
pub struct ArtifactRes {
    manifest: ArtifactManifest,
    /// The backend that produced this handle — used to lazily fetch
    /// bytes on `read()` if the backend did not populate them at
    /// `lookup()` time.
    backend: Arc<dyn HostArtifactServiceBackend + Send + Sync>,
    /// Populated on first `read()`. Held in the resource so a second
    /// `read()` on the same handle is a memcpy, not another
    /// backend hit.
    bytes: Option<Vec<u8>>,
    /// Opaque hint the guest passed at `lookup()`. Retained so the
    /// backend can re-consult it during a lazy `read()`.
    hint: String,
}

/// A backend that satisfies `host:artifact-service`. Embedders pick
/// one of the shipped backends ([`FsRootBackend`]) or implement this
/// trait for a custom source (in-memory, OCI, manifest-walker).
pub trait HostArtifactServiceBackend {
    /// Resolve `name` to metadata. MAY return the bytes eagerly by
    /// stashing them wherever the implementation chooses; `read()`
    /// will call [`Self::read`] to materialise them lazily if the
    /// backend did not.
    ///
    /// `hint` is opaque per the WIT — `""` for default resolution;
    /// well-known values (`"workload:<name>"`, `"cache-only"`,
    /// `"digest:<algo>:<hex>"`) are backend-defined.
    fn lookup(&self, name: &str, hint: &str) -> Result<ArtifactManifest, ArtifactError>;

    /// Pull the bytes for a name previously resolved via
    /// [`Self::lookup`]. Called lazily from the guest's `read()`
    /// invocation.
    fn read(&self, name: &str, hint: &str) -> Result<Vec<u8>, ArtifactError>;

    /// Snapshot of every name the backend is willing to resolve.
    /// See the WIT — this is not a discovery API, it is a "what do
    /// you know about right now" query.
    fn list_artifacts(&self) -> Vec<ArtifactManifest>;
}

/// Per-instance host state — holds the backend Arc and the wasmtime
/// `ResourceTable` for `ArtifactRes` handles. Every embedder needs
/// one of these per store; hand it back from a getter passed to
/// [`add_to_linker`].
pub struct HostArtifactServiceCtx {
    backend: Arc<dyn HostArtifactServiceBackend + Send + Sync>,
    table: ResourceTable,
}

impl HostArtifactServiceCtx {
    /// Construct from any backend. The backend is `Send + Sync` and
    /// held in an `Arc` so the host trait impls can lazy-fetch on
    /// `read()` without borrowing across await points.
    pub fn new(backend: impl HostArtifactServiceBackend + Send + Sync + 'static) -> Self {
        Self {
            backend: Arc::new(backend),
            table: ResourceTable::new(),
        }
    }

    /// Access to the resource table — exposed so an embedder that
    /// shares a table with other host primitives can wire this in.
    /// Most embedders will not touch it.
    pub fn table_mut(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

/// HasData marker for the bindgen'd `add_to_linker` overloads.
pub struct HostArtifactServiceData;

impl HasData for HostArtifactServiceData {
    type Data<'a> = &'a mut HostArtifactServiceCtx;
}

/// Register `host:artifact-service@0.2.0` on `linker`. The `getter`
/// projects the linker's state `T` to the per-instance
/// [`HostArtifactServiceCtx`].
///
/// Errors: propagated from wasmtime's bindgen `add_to_linker` — this
/// happens if the interface is already registered on the linker.
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostArtifactServiceCtx,
) -> wasmtime::Result<()> {
    host::artifact_service::service::add_to_linker::<T, HostArtifactServiceData>(
        linker, getter,
    )
}

// ── Bindgen trait impls ──────────────────────────────────────────────

impl host::artifact_service::service::Host for HostArtifactServiceCtx {
    fn lookup(
        &mut self,
        name: String,
        hint: String,
    ) -> Result<Resource<ArtifactRes>, ArtifactError> {
        let manifest = self.backend.lookup(&name, &hint)?;
        let res = ArtifactRes {
            manifest,
            backend: Arc::clone(&self.backend),
            bytes: None,
            hint,
        };
        // ResourceTable::push returns wasmtime::Result — the only
        // failure mode is table-full, which we surface as
        // internal(...) rather than trap so a misbehaving workload
        // can't take down the host.
        self.table
            .push(res)
            .map_err(|e| ArtifactError::Internal(format!("resource table push: {e}")))
    }

    fn list_artifacts(&mut self) -> Vec<ArtifactManifest> {
        self.backend.list_artifacts()
    }
}

impl host::artifact_service::service::HostArtifact for HostArtifactServiceCtx {
    fn manifest(&mut self, self_: Resource<ArtifactRes>) -> ArtifactManifest {
        // WIT signature is infallible — the guest already has the
        // resource, so the entry MUST exist. Table-borrow errors here
        // are a wasmtime internal, not a guest-observable failure.
        self.table
            .get(&self_)
            .expect("artifact resource missing from table")
            .manifest
            .clone()
    }

    fn read(&mut self, self_: Resource<ArtifactRes>) -> Result<Vec<u8>, ArtifactError> {
        // First lookup: borrow immutably to peek at cached bytes.
        // If cached, clone out. Otherwise fetch, then insert.
        //
        // Split the operations because we cannot hold a mutable
        // borrow across the backend call while also inserting.
        let entry = self
            .table
            .get(&self_)
            .map_err(|e| ArtifactError::Internal(format!("resource borrow: {e}")))?;
        if let Some(bytes) = &entry.bytes {
            return Ok(bytes.clone());
        }
        let name = entry.manifest.name.clone();
        let hint = entry.hint.clone();
        let backend = Arc::clone(&entry.backend);
        // The immutable borrow ends here; get_mut below re-borrows.
        let bytes = backend.read(&name, &hint)?;
        let mut_entry = self
            .table
            .get_mut(&self_)
            .map_err(|e| ArtifactError::Internal(format!("resource borrow mut: {e}")))?;
        mut_entry.bytes = Some(bytes.clone());
        Ok(bytes)
    }

    fn open_stream(
        &mut self,
        _self_: Resource<ArtifactRes>,
    ) -> Result<wasmtime::component::StreamReader<u8>, ArtifactError> {
        // v0.2.0 stub. The WIT reserves the stream-return shape; a
        // v0.2.1 additive follow-up wires it against wasmtime's
        // component-model stream ABI once the canonical ABI stabilises
        // (currently gated behind the async component model feature
        // family that this crate's default features do not enable).
        //
        // Guests that hit this arm should fall through to `read()` —
        // buffered semantics are complete.
        Err(ArtifactError::Internal(
            "open-stream not yet supported in host:artifact-service@0.2.0 \
             (v0.2.1 follow-up wires the stream ABI); use read() instead"
                .to_string(),
        ))
    }

    fn drop(&mut self, rep: Resource<ArtifactRes>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(Into::into)
    }
}
