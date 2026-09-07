//! `wasmos-artifact-service-host` — abstraction-side satisfier for
//! `host:artifact-service@0.2.1` (ADR-0028 / ADR-0029).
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
//! Embedders on the ADR-0029 abstraction pipeline install the
//! satisfier via [`abstraction::HostArtifactServiceHost::install_on`]:
//!
//! ```ignore
//! use wasmos_artifact_service_host::{FsRootBackend, abstraction::HostArtifactServiceHost};
//! use wasmos_runtime_api::HostImports;
//! use std::path::PathBuf;
//!
//! let backend = FsRootBackend::new(PathBuf::from("/var/lib/models"));
//! let imports = HostArtifactServiceHost::new(backend).install_on(HostImports::new());
//! // then attach `imports` to the ExecutionContext at instantiate time
//! ```
//!
//! Embedders on a raw wasmtime `Linker<S>` bridge the handler onto
//! their linker via the v48 adapter's escape hatch —
//! `wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`
//! (see cognition's `wasi-nn-native-host` for a worked example). The
//! historical `add_to_linker` fn shipped in this crate through v0.2.x
//! is gone in v0.3.0; the abstraction handler + bridge is now the sole
//! wiring shape.
//!
//! ## Backends
//!
//! - [`FsRootBackend`] — the common case; `lookup(name)` reads
//!   `<root>/<name>` off disk with path-traversal rejection.
//! - Trait [`HostArtifactServiceBackend`] — for embedders that want
//!   in-memory maps, OCI cache, or manifest-walking.

mod error;
mod fs_root;

/// ADR-0029 abstraction-side satisfier for the same WIT interface.
/// See [`abstraction`] module docstring — a
/// `wasmos_runtime_api::SyncHostCall` installed on a consumer's
/// `HostImports`.
pub mod abstraction;

pub use abstraction::{install_matching, ArtifactServiceInstallation};
pub use error::to_artifact_error;
pub use fs_root::FsRootBackend;

use wasmos_runtime_api::{WitRecord, WitVariant};

// ── WIT mirror types ────────────────────────────────────────────────
//
// Canonical Rust-side mirrors of the WIT types declared in
// `wit/deps/host-artifact-service/service.wit`. Field / variant names
// use the Rust-idiomatic snake_case + PascalCase forms; the
// `#[derive(WitRecord / WitVariant)]` macros auto-kebab and
// auto-lowercase at wire time so the shape matches the WIT.
//
// v0.3.0 promotion note: through v0.2.x these types lived under
// [`abstraction::ArtifactError`] / [`abstraction::ArtifactManifest`]
// with `From` impls to and from the wasmtime bindgen-generated
// namesakes. The bindgen path retired in v0.3.0; the types are now
// standalone at the crate root and the `abstraction` module re-exports
// them under the same names for source compatibility.

/// Mirror of the WIT `host:artifact-service/service.artifact-error`
/// variant. Five arms carrying strings or nothing, per ADR-0028.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum ArtifactError {
    /// No source known to the host serves this name.
    NotFound,
    /// Bytes were retrieved but integrity check rejected them.
    Integrity(String),
    /// Host-side transport failure (network, disk, permission).
    Io(String),
    /// Artifact exists but exceeds a host-configured size limit.
    ResourceExhausted,
    /// Anything the host cannot classify.
    Internal(String),
}

/// Mirror of the WIT `host:artifact-service/service.artifact-manifest`
/// record. Field names are the Rust-idiomatic snake_case forms; the
/// `#[derive(WitRecord)]` macro auto-kebabs them (`content_type` →
/// `content-type`) at wire time.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ArtifactManifest {
    pub name: String,
    pub digest: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub role: Option<String>,
    pub source: Option<String>,
}

/// A backend that satisfies `host:artifact-service`. Embedders pick
/// one of the shipped backends ([`FsRootBackend`]) or implement this
/// trait for a custom source (in-memory, OCI, manifest-walker).
///
/// The abstraction handler ([`abstraction::HostArtifactServiceHost`])
/// wraps whichever backend the embedder picks and exposes it through
/// a `wasmos_runtime_api::SyncHostCall` dispatcher.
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
