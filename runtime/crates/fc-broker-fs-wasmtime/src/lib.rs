//! FortuneCookie filesystem broker — wasmtime host binding.
//!
//! Normative references:
//!
//! - FC-0009 — Capability Grant Model.
//! - FC-0010 — Runtime Capability Broker. This crate wraps
//!   [`fc_broker_fs::RestrictedDirectory`] (the pure-Rust materialisation)
//!   in the wasmtime component-model plumbing a guest actually calls.
//! - FC-0011 § `wasi:filesystem/types@0.2.3` — the operations subset the
//!   underlying broker enforces.
//!
//! # Scope
//!
//! The public WIT facade is deliberately narrow: three read operations
//! (`read-file`, `stat`, `list`) and three mutation operations
//! (`write-file`, `create-file`, `remove`) on a `restricted-directory`
//! resource, plus a host-facing `open-primary` function that hands the
//! guest the directory the host provisioned for it, and a
//! `grant-directory` function for guest-authored grants. Full
//! `wasi:filesystem/types` — `open-at`, `advise`, `sync`, `poll`, and
//! the rest — is deliberately out of scope; that surface is large enough
//! to be its own crate and its own RFC.
//!
//! Mutation semantics:
//!
//! - `write-file` returns the number of bytes written and refuses
//!   payloads that exceed the grant's optional `max-body-bytes` cap
//!   before any bytes reach the filesystem.
//! - `create-file` is non-truncating: it fails with `AlreadyExists`
//!   (surfaced as `io(_)`) when the target file is already present.
//! - `remove` is non-recursive: a non-empty directory returns
//!   `directory-not-empty(_)`, so callers must enumerate and remove
//!   children first.
//!
//! # Cross-crate positioning
//!
//! - [`fc_broker`] provides the value types (`EffectiveGrant`,
//!   `Session`) this crate binds to guest-visible resources.
//! - [`fc_broker_fs::RestrictedDirectory`] is the constraint-attenuated
//!   `std::fs` view we hand to guests via a wasmtime [`Resource`].
//!   Every I/O method re-checks operations and paths, so the wasmtime
//!   layer is a thin lift/lower shim.
//! - [`fc_runtime_wasmtime`] wires the FC-0004 verifier ABI; a
//!   real-world guest that also needs filesystem access adds
//!   [`add_to_linker`] to the same [`wasmtime::component::Linker`]
//!   before instantiation.
//!
//! # ResourceTable pattern
//!
//! Guests receive an *owned* handle from `open-primary`. Under the
//! hood the host clones the `RestrictedDirectory` (which is cheap —
//! it's `Arc`-backed for the descriptor counter) and pushes a
//! per-call [`RestrictedDirectoryResource`] into the store's
//! [`wasmtime::component::ResourceTable`]. Method calls on the
//! resource borrow it: bindgen renders `read-file: func(rel-path:
//! string) -> ...` as `fn read_file(&mut self, self_: Resource<...>,
//! rel_path: String) -> ...`, where `self_` is a `borrow<T>` handle
//! resolved through the table. When the guest drops the handle the
//! generated `drop` method removes it from the table — the underlying
//! `RestrictedDirectory` is dropped along with the wrapper.
//!
//! [`fc_runtime_wasmtime`]: https://docs.rs/fc-runtime-wasmtime

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::fmt;
use std::path::Path;

use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, COOKIE_ID_LEN,
};
use fc_broker_fs::{
    FsBrokerError, RestrictedDirectory, CONSTRAINT_FOLLOW_SYMLINKS,
    CONSTRAINT_MAX_BODY_BYTES, CONSTRAINT_MAX_OPEN_DESCRIPTORS, CONSTRAINT_ROOT,
};
use thiserror::Error;
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

// ---------------------------------------------------------------------------
// Generated bindings — the fortunecookie:broker-fs world.
// ---------------------------------------------------------------------------

// bindgen! renders the WIT interface into a tree of generated modules,
// traits, and types. The crate-level #![deny(missing_docs)] would fault
// each one individually; wrapping the expansion in a private module lets
// us #[allow(missing_docs)] the generated surface once without spilling
// that allowance to hand-authored code.
#[allow(missing_docs)]
mod generated {
    // Point the `restricted-directory` WIT resource at the host-side
    // wrapper type so bindgen generates `Resource<super::
    // RestrictedDirectoryResource>` in every method signature. The
    // resource key is `<ns>:<pkg>/<interface>[@<version>].<resource>`
    // — the same shape `fc-runtime-wasmtime` uses for its ctx resource.
    wasmtime::component::bindgen!({
        world: "broker-fs-guest",
        path: "wit",
        with: {
            "fortunecookie:broker-fs/fs@0.1.0.restricted-directory":
                super::RestrictedDirectoryResource,
        },
        // Every host import may fail with a bad resource handle. Mark
        // trappable so the generated trait signatures return
        // `wasmtime::Result<T>` instead of a bare `T`.
        imports: { default: trappable },
    });
}

use generated::fortunecookie::broker_fs::fs as wit_fs;

// The bindgen-generated world struct is re-exported for consumers that
// want to instantiate `broker-fs-guest` components. Real production
// guests typically instantiate a different world (e.g. the FC-0004
// verifier world) and use `add_to_linker` from this crate to attach
// the fs interface as an additional import.
pub use generated::BrokerFsGuest;
pub use generated::fortunecookie::broker_fs::fs::{FsError as WitFsError, FsMetadata as WitFsMetadata};

// ---------------------------------------------------------------------------
// Host-side wrapper type.
// ---------------------------------------------------------------------------

/// Host-side view of a [`RestrictedDirectory`] published into a
/// guest's [`wasmtime::component::ResourceTable`].
///
/// The wrapper keeps the originating [`EffectiveGrant`] alongside the
/// materialised directory so the host can, for example, log the
/// grant's provenance on every I/O call without a second broker round
/// trip. The guest never sees the grant — it only holds the WIT
/// resource handle.
pub struct RestrictedDirectoryResource {
    inner: RestrictedDirectory,
    grant: EffectiveGrant,
}

impl fmt::Debug for RestrictedDirectoryResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestrictedDirectoryResource")
            .field("root", &self.inner.root())
            .field("allowed_ops", &self.inner.allowed_ops())
            .finish_non_exhaustive()
    }
}

impl RestrictedDirectoryResource {
    /// The materialised directory.
    pub fn directory(&self) -> &RestrictedDirectory {
        &self.inner
    }

    /// The grant that produced this resource.
    pub fn grant(&self) -> &EffectiveGrant {
        &self.grant
    }
}

// ---------------------------------------------------------------------------
// FilesystemBrokerHost.
// ---------------------------------------------------------------------------

/// Host state for the `fortunecookie:broker-fs/fs` interface.
///
/// Embedders keep one of these in their [`wasmtime::Store`] data and
/// route the bindgen-generated trait implementations through it via
/// [`FilesystemBrokerContext`]. The host pre-provisions directories
/// with [`Self::insert`]; each call to the guest's `open-primary`
/// import returns a fresh [`Resource`] handle that borrows the same
/// underlying [`RestrictedDirectory`] template.
///
/// # Template model
///
/// A "template" here is just the pair
/// `(RestrictedDirectory, EffectiveGrant)` — the directory carries the
/// `Arc`-backed descriptor counter, so cloning it into a per-call
/// resource is cheap and preserves the descriptor cap across handles.
/// This crate ships with a single primary slot; multiplexing several
/// templates per guest lands with FC-0012.
pub struct FilesystemBrokerHost {
    /// The resource table backing every guest-visible directory
    /// handle. Owned by the host so [`Self::insert`] can hand out
    /// [`Resource`] handles synchronously.
    table: ResourceTable,
    /// The templates the host has provisioned. `open-primary` returns
    /// a clone of index 0; production embedders will extend this to a
    /// keyed lookup once FC-0012 lands the naming story.
    templates: Vec<(RestrictedDirectory, EffectiveGrant)>,
}

impl fmt::Debug for FilesystemBrokerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilesystemBrokerHost")
            .field("templates", &self.templates.len())
            .finish_non_exhaustive()
    }
}

impl Default for FilesystemBrokerHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FilesystemBrokerHost {
    /// Construct a fresh host, with no directories provisioned.
    pub fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            templates: Vec::new(),
        }
    }

    /// The resource table backing the guest-visible directory handles.
    ///
    /// Exposed so a wrapping host state (e.g. one that also needs to
    /// route wasi resources through the same table) can share the
    /// underlying table if it chooses. Most embedders never need to
    /// touch this directly.
    pub fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }

    /// Provision a directory template.
    ///
    /// The returned [`Resource`] handle can be handed straight to a
    /// guest — for example by an embedder that constructs the world's
    /// import set manually rather than going through `open-primary`.
    /// The template is also stored internally so subsequent calls to
    /// `open-primary` return a fresh handle over the same underlying
    /// directory.
    ///
    /// # Errors
    ///
    /// [`FilesystemBrokerError::Table`] if the resource table refuses
    /// the push (e.g. `Resource::MAX` handles already outstanding —
    /// vanishingly rare in practice).
    pub fn insert(
        &mut self,
        dir: RestrictedDirectory,
        grant: EffectiveGrant,
    ) -> Result<Resource<RestrictedDirectoryResource>, FilesystemBrokerError> {
        self.templates.push((dir.clone(), grant.clone()));
        let resource = RestrictedDirectoryResource { inner: dir, grant };
        self.table
            .push(resource)
            .map_err(|e| FilesystemBrokerError::Table(e.to_string()))
    }

    /// Number of directory templates currently provisioned.
    pub fn template_count(&self) -> usize {
        self.templates.len()
    }

    /// The primary template, if any.
    pub fn primary_template(&self) -> Option<&(RestrictedDirectory, EffectiveGrant)> {
        self.templates.first()
    }
}

// ---------------------------------------------------------------------------
// FilesystemBrokerContext + HasData plumbing.
// ---------------------------------------------------------------------------

/// Trait an embedder's store-data type implements to route the
/// generated `fortunecookie:broker-fs/fs` trait implementations at
/// their [`FilesystemBrokerHost`].
///
/// The blanket impl on [`FilesystemBrokerHost`] itself means test code
/// that stores nothing except the host can use `Store<FilesystemBrokerHost>`
/// directly, while embedders that need to combine several host modules
/// implement the trait on their own aggregate state struct.
pub trait FilesystemBrokerContext: Send + 'static {
    /// Return a mutable borrow of the [`FilesystemBrokerHost`] living
    /// inside the store's data.
    fn fs_host(&mut self) -> &mut FilesystemBrokerHost;
}

impl FilesystemBrokerContext for FilesystemBrokerHost {
    fn fs_host(&mut self) -> &mut FilesystemBrokerHost {
        self
    }
}

// HasData marker so the bindgen-generated `add_to_linker` can lift a
// `&mut T` (the store's data) down to a `&mut FilesystemBrokerHost`
// (the type carrying the trait implementations). See wasmtime's
// `wasmtime::component::HasData` docs for the pattern.
struct FilesystemBrokerData;

impl HasData for FilesystemBrokerData {
    type Data<'a> = &'a mut FilesystemBrokerHost;
}

// ---------------------------------------------------------------------------
// Errors.
// ---------------------------------------------------------------------------

/// Errors surfaced by [`add_to_linker`] and [`FilesystemBrokerHost::insert`].
///
/// Runtime I/O failures reach the guest through the WIT `fs-error`
/// variant instead — this type only covers host-side plumbing failures.
#[derive(Debug, Error)]
pub enum FilesystemBrokerError {
    /// The wasmtime linker refused a host-function registration. The
    /// payload is wasmtime's rendered diagnostic — see
    /// [`fc_runtime_wasmtime::WasmtimeExecutorError::Wasmtime`] for the
    /// rationale for stringifying.
    ///
    /// [`fc_runtime_wasmtime::WasmtimeExecutorError::Wasmtime`]: https://docs.rs/fc-runtime-wasmtime
    #[error("wasmtime linker: {0}")]
    Wasmtime(String),

    /// The resource table refused a `push`. In practice this only
    /// fires if the store has more than [`u32::MAX`] outstanding
    /// resource handles.
    #[error("resource table: {0}")]
    Table(String),
}

/// Attach the `fortunecookie:broker-fs/fs` interface to `linker`.
///
/// The embedder supplies a store-data type `T` that carries a
/// [`FilesystemBrokerHost`] and implements [`FilesystemBrokerContext`].
/// The generated host-trait implementations then reach the shared
/// host state via [`FilesystemBrokerContext::fs_host`].
///
/// # Examples
///
/// ```no_run
/// use fc_broker_fs_wasmtime::{add_to_linker, FilesystemBrokerHost};
/// use wasmtime::component::Linker;
/// use wasmtime::{Engine, Store};
///
/// let engine = Engine::default();
/// let mut linker: Linker<FilesystemBrokerHost> = Linker::new(&engine);
/// add_to_linker(&mut linker).expect("attach fs");
/// let mut store: Store<FilesystemBrokerHost> = Store::new(&engine, FilesystemBrokerHost::new());
/// # let _ = &mut store;
/// ```
///
/// # Errors
///
/// [`FilesystemBrokerError::Wasmtime`] if the linker refuses the host
/// registration — usually because a name collision with an already-added
/// interface.
pub fn add_to_linker<T: FilesystemBrokerContext>(
    linker: &mut Linker<T>,
) -> Result<(), FilesystemBrokerError> {
    wit_fs::add_to_linker::<T, FilesystemBrokerData>(linker, |t| t.fs_host())
        .map_err(|e| FilesystemBrokerError::Wasmtime(e.to_string()))
}

// ---------------------------------------------------------------------------
// Value bridges: FsBrokerError <-> WIT fs-error / FsMetadata.
// ---------------------------------------------------------------------------

fn fs_error_to_wit(err: FsBrokerError) -> wit_fs::FsError {
    match err {
        FsBrokerError::NotAuthorised(op) => wit_fs::FsError::NotAuthorised(op.as_wire().into()),
        FsBrokerError::PathEscape(path) => {
            wit_fs::FsError::PathEscape(path.to_string_lossy().into_owned())
        }
        FsBrokerError::SymlinkNotAllowed(path) => {
            wit_fs::FsError::SymlinkBlocked(path.to_string_lossy().into_owned())
        }
        FsBrokerError::DescriptorLimitReached(cap) => wit_fs::FsError::DescriptorLimitReached(cap),
        FsBrokerError::BodyTooLarge { limit, actual } => {
            wit_fs::FsError::BodyTooLarge(format!("{actual} > {limit}"))
        }
        FsBrokerError::DirectoryNotEmpty(path) => {
            wit_fs::FsError::DirectoryNotEmpty(path.to_string_lossy().into_owned())
        }
        FsBrokerError::Io(e) => wit_fs::FsError::Io(e.to_string()),
        // Materialise-time failures should not reach an I/O call — the
        // grant has already been checked. Surface them as `io(...)` so
        // the guest sees a well-typed error rather than a trap; the
        // wire name gives the host something to grep for.
        other @ (FsBrokerError::WrongInterface(_)
        | FsBrokerError::WrongResource(_)
        | FsBrokerError::MissingConstraint(_)
        | FsBrokerError::Expired { .. }
        | FsBrokerError::UnknownOperation(_)) => wit_fs::FsError::Io(other.to_string()),
    }
}

/// Translate the guest-authored WIT `effective-grant` record into a
/// host-side [`EffectiveGrant`] the pure-Rust broker can materialise.
///
/// The four `interface-*` fields are joined into an [`InterfaceId`] —
/// the WIT record splits the canonical `<ns>:<pkg>/<iface>@<ver>` form
/// into four typed strings so the guest doesn't need to parse the
/// canonical rendering itself. `follow-symlinks` and
/// `max-open-descriptors` become the standard FC-0011 constraint keys
/// (`follow-symlinks`, `max-open-descriptors`) so
/// [`RestrictedDirectory::materialise`] picks them up unchanged; other
/// FC-0011 constraint keys are not surfaced through this shim (and are
/// added when the FC-0012 grant-handle plumbing lands).
///
/// The stamped [`GrantProvenance`] is a deliberate placeholder — see
/// the WIT `effective-grant` doc comment. It is stable across calls so
/// tests can assert on it if desired, but callers MUST NOT treat it as
/// evidence of a real cookie-authorized grant.
fn effective_grant_from_wit(wit: wit_fs::EffectiveGrant) -> EffectiveGrant {
    let mut constraints = Vec::with_capacity(4);
    constraints.push(Constraint::StringValue(CONSTRAINT_ROOT.into(), wit.root));
    constraints.push(Constraint::BooleanValue(
        CONSTRAINT_FOLLOW_SYMLINKS.into(),
        wit.follow_symlinks,
    ));
    if let Some(cap) = wit.max_open_descriptors {
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_OPEN_DESCRIPTORS.into(),
            i64::from(cap),
        ));
    }
    if let Some(cap) = wit.max_body_bytes {
        // FC-0011 max-body-bytes is a u64 cap on the wire; the pure-Rust
        // broker stores it as u64 internally but Constraint carries i64
        // for compactness. Values above i64::MAX collapse to the max
        // (which the broker will never exceed in practice for a real
        // write payload).
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_BODY_BYTES.into(),
            i64::try_from(cap).unwrap_or(i64::MAX),
        ));
    }
    EffectiveGrant {
        interface: InterfaceId::new(
            wit.interface_namespace,
            wit.interface_package,
            wit.interface_name,
            wit.interface_version,
        ),
        resource: wit.resource_name,
        operations: wit.operations,
        constraints,
        expires_at: wit.expires_at,
        provenance: placeholder_provenance(),
    }
}

/// Placeholder [`GrantProvenance`] stamped by [`effective_grant_from_wit`].
///
/// The WIT `effective-grant` record does not carry provenance because
/// the guest cannot forge it — FC-0010 requires provenance to be
/// host-stamped and unforgeable. A guest-supplied grant record cannot
/// prove its lineage, so the host attaches a zeroed placeholder and
/// documents that this path is a materialisation convenience, not a
/// substitute for the real FC-0012 grant-handle plumbing.
fn placeholder_provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0u8; COOKIE_ID_LEN],
        signers: Vec::new(),
        delegation_chain: None,
        issued_at: 0,
    }
}

fn metadata_to_wit(meta: std::fs::Metadata) -> wit_fs::FsMetadata {
    let file_type = meta.file_type();
    wit_fs::FsMetadata {
        file_size: meta.len(),
        is_directory: meta.is_dir(),
        is_symlink: file_type.is_symlink(),
    }
}

// ---------------------------------------------------------------------------
// Host trait implementations.
// ---------------------------------------------------------------------------

// The generated `wit_fs::Host` trait carries the interface-level free
// functions (currently `open-primary`). Implement it on
// `&mut FilesystemBrokerHost` — that's the projection the
// `FilesystemBrokerData` HasData marker lifts from `&mut T`.

impl wit_fs::Host for &mut FilesystemBrokerHost {
    fn open_primary(&mut self) -> wasmtime::Result<Resource<RestrictedDirectoryResource>> {
        let (dir, grant) = self
            .templates
            .first()
            .ok_or_else(|| {
                wasmtime::Error::msg(
                    "fortunecookie:broker-fs/fs: open-primary called before any directory \
                     was provisioned; host must call FilesystemBrokerHost::insert first",
                )
            })?
            .clone();
        let resource = RestrictedDirectoryResource { inner: dir, grant };
        let handle = self
            .table
            .push(resource)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(handle)
    }

    fn grant_directory(
        &mut self,
        grant: wit_fs::EffectiveGrant,
        now: i64,
    ) -> wasmtime::Result<Result<Resource<RestrictedDirectoryResource>, wit_fs::FsError>> {
        let grant = effective_grant_from_wit(grant);
        let dir = match RestrictedDirectory::materialise(&grant, now) {
            Ok(dir) => dir,
            Err(e) => return Ok(Err(fs_error_to_wit(e))),
        };
        let resource = RestrictedDirectoryResource {
            inner: dir,
            grant,
        };
        let handle = self
            .table
            .push(resource)
            .map_err(|e| wasmtime::Error::msg(format!("resource table push failed: {e}")))?;
        Ok(Ok(handle))
    }
}

impl wit_fs::HostRestrictedDirectory for &mut FilesystemBrokerHost {
    fn read_file(
        &mut self,
        this: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> wasmtime::Result<Result<Vec<u8>, wit_fs::FsError>> {
        let dir = &self.table.get(&this)?.inner;
        Ok(dir.read_file(Path::new(&rel_path)).map_err(fs_error_to_wit))
    }

    fn stat(
        &mut self,
        this: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> wasmtime::Result<Result<wit_fs::FsMetadata, wit_fs::FsError>> {
        let dir = &self.table.get(&this)?.inner;
        Ok(dir
            .stat(Path::new(&rel_path))
            .map(metadata_to_wit)
            .map_err(fs_error_to_wit))
    }

    fn list(
        &mut self,
        this: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> wasmtime::Result<Result<Vec<String>, wit_fs::FsError>> {
        let dir = &self.table.get(&this)?.inner;
        match dir.list(Path::new(&rel_path)) {
            Ok(entries) => {
                // The RestrictedDirectory returns paths relative to
                // the grant's root; render them as lossy UTF-8 strings
                // — WIT `list<string>` requires UTF-8 and non-Unicode
                // filenames are vanishingly rare on the platforms this
                // crate targets. A future revision may expose a
                // `list<list<u8>>` variant for byte-oriented paths.
                Ok(Ok(entries
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect()))
            }
            Err(e) => Ok(Err(fs_error_to_wit(e))),
        }
    }

    fn write_file(
        &mut self,
        this: Resource<RestrictedDirectoryResource>,
        rel_path: String,
        bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<u64, wit_fs::FsError>> {
        let dir = &self.table.get(&this)?.inner;
        Ok(dir
            .write_file(Path::new(&rel_path), &bytes)
            .map_err(fs_error_to_wit))
    }

    fn create_file(
        &mut self,
        this: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> wasmtime::Result<Result<(), wit_fs::FsError>> {
        let dir = &self.table.get(&this)?.inner;
        Ok(dir
            .create_file(Path::new(&rel_path))
            .map_err(fs_error_to_wit))
    }

    fn remove(
        &mut self,
        this: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> wasmtime::Result<Result<(), wit_fs::FsError>> {
        let dir = &self.table.get(&this)?.inner;
        Ok(dir.remove(Path::new(&rel_path)).map_err(fs_error_to_wit))
    }

    fn drop(&mut self, this: Resource<RestrictedDirectoryResource>) -> wasmtime::Result<()> {
        let _ = self.table.delete(this)?;
        Ok(())
    }
}

// Re-export the FC-0011 operation enum so downstream audit crates can
// label events consistently with the wire names this crate returns
// through [`WitFsError::NotAuthorised`]. Kept as a re-export rather
// than a public alias so `EnforcedOp::as_wire()` and any future
// helpers stay a single source of truth in `fc_broker_fs`.
pub use fc_broker_fs::FsOp as EnforcedOp;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
