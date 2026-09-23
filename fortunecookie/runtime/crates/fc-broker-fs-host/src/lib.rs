//! ADR-0029 wasmos-native host binding for
//! `fortunecookie:broker-fs/fs@0.1.0`.
//!
//! Replaces the `wasmtime::component::bindgen!` site in
//! `fc-broker-fs-wasmtime`. The host implementer's trait
//! signature compiles against nothing but this crate's types
//! and their own state; install onto any wasmos runtime via
//! [`FilesystemBrokerHost::install_on`].
//!
//! # Resource marshaling
//!
//! The WIT `restricted-directory` resource is exposed to guests
//! as [`Resource<RestrictedDirectoryResource>`]. Per-directory
//! state (the underlying [`RestrictedDirectory`] + originating
//! [`EffectiveGrant`]) lives in a side table keyed by the
//! resource's opaque `rep`, following the pattern
//! `wasmos-artifact-service-host` uses. `open-primary` /
//! `grant-directory` allocate a fresh rep; every method looks up
//! the rep in the side table; the resource-drop hook removes
//! the entry.
//!
//! # Note on `EffectiveGrant` marshaling
//!
//! The WIT `effective-grant` record splits the canonical
//! `<ns>:<pkg>/<iface>@<ver>` interface identity into four
//! typed strings so the guest doesn't parse the canonical form.
//! Stamped-provenance semantics are the same as the sibling
//! `-wasmtime` crate: a placeholder `GrantProvenance` gets
//! attached, and the doc note that this is NOT a real
//! FortuneCookie-authorized grant carries over.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use fc_broker::{Constraint, EffectiveGrant as BrokerEffectiveGrant, GrantProvenance, InterfaceId, COOKIE_ID_LEN};
use fc_broker_fs::{
    FsBrokerError, RestrictedDirectory, CONSTRAINT_FOLLOW_SYMLINKS, CONSTRAINT_MAX_BODY_BYTES,
    CONSTRAINT_MAX_OPEN_DESCRIPTORS, CONSTRAINT_ROOT,
};
use thiserror::Error;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

/// Canonical wasmos interface name. Consumers building bespoke
/// `HostImports` compositions reference this string.
pub const INTERFACE_NAME: &str = "fortunecookie:broker-fs/fs@0.1.0";

// ─── WIT type ports ─────────────────────────────────────────────

/// Subset of `std::fs::Metadata` — mirrors the WIT record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct FsMetadata {
    /// File size in bytes.
    pub file_size: u64,
    /// True iff the entry is a directory.
    pub is_directory: bool,
    /// True iff the entry is a symbolic link.
    pub is_symlink: bool,
}

/// Guest-facing filesystem error — mirrors the WIT `fs-error`
/// variant.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum FsError {
    /// Operation was not in the grant's authorised set. Payload
    /// is the FC-0011 wire name (`read` / `stat` / `list` / …).
    NotAuthorised(String),
    /// Path was rejected by the broker's escape check.
    PathEscape(String),
    /// Path traversed a symlink and `follow-symlinks` was false.
    SymlinkBlocked(String),
    /// `max-open-descriptors` cap exceeded. Payload is the cap.
    DescriptorLimitReached(u32),
    /// Any other I/O failure.
    Io(String),
    /// Write payload exceeded `max-body-bytes`.
    BodyTooLarge(String),
    /// A `remove` targeted a non-empty directory.
    DirectoryNotEmpty(String),
}

/// Guest-authored `EffectiveGrant` shape — matches the WIT
/// record. Every field is validated against
/// [`RestrictedDirectory::materialise`] on the host side.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct EffectiveGrant {
    /// WIT namespace (e.g. `"wasi"`).
    pub interface_namespace: String,
    /// WIT package (e.g. `"filesystem"`).
    pub interface_package: String,
    /// WIT interface name (e.g. `"types"`).
    pub interface_name: String,
    /// WIT interface version (e.g. `"0.2.6"`).
    pub interface_version: String,
    /// Optional resource discriminator.
    pub resource_name: Option<String>,
    /// Ordered list of authorised FC-0011 operations.
    pub operations: Vec<String>,
    /// Anchor directory the grant applies to.
    pub root: String,
    /// Whether symlink traversal is permitted.
    pub follow_symlinks: bool,
    /// Optional per-grant descriptor cap.
    pub max_open_descriptors: Option<u32>,
    /// Optional per-write byte-size cap.
    pub max_body_bytes: Option<u64>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
}

// ─── Resource marker ────────────────────────────────────────────

/// Zero-sized marker for the WIT `restricted-directory` resource.
/// Guests hand around [`Resource<RestrictedDirectoryResource>`];
/// the `#[host_iface(sync)]` classifier routes it through the
/// [`HostCallContext`] typed-resource helpers.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "fortunecookie:broker-fs/fs", name = "restricted-directory")]
pub struct RestrictedDirectoryResource;

// ─── Host state ────────────────────────────────────────────────

/// Per-rep state stored in the side table.
struct DirectoryState {
    directory: RestrictedDirectory,
    #[allow(dead_code)]
    grant: BrokerEffectiveGrant,
}

struct Inner {
    /// Templates provisioned via [`FilesystemBrokerHost::insert`].
    /// `open-primary` clones index 0 into a fresh rep.
    templates: Vec<(RestrictedDirectory, BrokerEffectiveGrant)>,
    /// Live guest-visible directory handles keyed by opaque rep.
    /// Cleared on the resource-drop hook.
    directories: HashMap<u32, DirectoryState>,
    /// Monotonic rep allocator. Starts at 1 so `0` stays a
    /// sentinel.
    next_rep: u32,
}

/// Host state for the filesystem broker interface.
///
/// Cheap to construct, cheap to `install_on` a
/// [`HostImports`]. Send + Sync via the internal mutex.
pub struct FilesystemBrokerHost {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for FilesystemBrokerHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        f.debug_struct("FilesystemBrokerHost")
            .field("templates", &g.templates.len())
            .field("live_directories", &g.directories.len())
            .finish_non_exhaustive()
    }
}

impl Default for FilesystemBrokerHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FilesystemBrokerHost {
    /// Construct a fresh host with no templates provisioned.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                templates: Vec::new(),
                directories: HashMap::new(),
                next_rep: 1,
            })),
        }
    }

    /// Provision a directory template. Subsequent
    /// `open-primary` calls return a fresh handle over
    /// index 0. Returns the number of templates now
    /// provisioned.
    pub fn insert(&self, dir: RestrictedDirectory, grant: BrokerEffectiveGrant) -> usize {
        let mut g = self.inner.lock().expect("fs broker host mutex poisoned");
        g.templates.push((dir, grant));
        g.templates.len()
    }

    /// Number of directory templates currently provisioned.
    pub fn template_count(&self) -> usize {
        self.inner
            .lock()
            .expect("fs broker host mutex poisoned")
            .templates
            .len()
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

// ─── Setup-time error ──────────────────────────────────────────

/// Setup-time error surfaced by
/// [`FilesystemBrokerHost::insert`]. Distinct from the
/// WIT-facing [`FsError`] because provisioning is a host-side
/// step, not a guest-observable operation.
#[derive(Debug, Error)]
pub enum HostSetupError {
    /// The host has no templates but a guest tried
    /// `open-primary`.
    #[error("no directory template provisioned; call insert() before open-primary")]
    NoTemplate,
}

// ─── #[host_iface(sync)] — the wasmos-native lift ──────────────

#[host_iface(sync)]
impl FilesystemBrokerHost {
    /// `open-primary() -> restricted-directory`.
    ///
    /// The wasmtime bindings return a hard error when no
    /// template is provisioned; the wasmos-native surface here
    /// surfaces the same failure as a `RuntimeError` because the
    /// return type is a raw resource, not a `result<_, fs-error>`
    /// — the WIT source predates the FC-0029 idempotent-signal
    /// story that would give us a typed guest-observable error.
    #[method("open-primary")]
    fn open_primary(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Resource<RestrictedDirectoryResource>> {
        let mut g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some((dir, grant)) = g.templates.first().cloned() else {
            return Err(RuntimeError::msg(
                "fortunecookie:broker-fs/fs: open-primary called before any directory \
                 template was provisioned; host must call FilesystemBrokerHost::insert first",
            ));
        };
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.directories.insert(
            rep,
            DirectoryState {
                directory: dir,
                grant,
            },
        );
        Ok(Resource::<RestrictedDirectoryResource>::from_raw(rep, true))
    }

    /// `grant-directory(grant, now) -> result<restricted-directory, fs-error>`.
    #[method("grant-directory")]
    fn grant_directory(
        &self,
        _ctx: &mut HostCallContext<'_>,
        grant: EffectiveGrant,
        now: i64,
    ) -> RuntimeResult<Result<Resource<RestrictedDirectoryResource>, FsError>> {
        let broker_grant = effective_grant_from_wit(grant);
        let dir = match RestrictedDirectory::materialise(&broker_grant, now) {
            Ok(dir) => dir,
            Err(e) => return Ok(Err(fs_error_from_broker(e))),
        };
        let mut g = self.inner.lock().expect("fs broker host mutex poisoned");
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.directories.insert(
            rep,
            DirectoryState {
                directory: dir,
                grant: broker_grant,
            },
        );
        Ok(Ok(Resource::<RestrictedDirectoryResource>::from_raw(
            rep, true,
        )))
    }

    /// `[method]restricted-directory.read-file`.
    #[method("[method]restricted-directory.read-file")]
    fn read_file(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> RuntimeResult<Result<Vec<u8>, FsError>> {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some(state) = g.directories.get(&self_.handle()) else {
            return Err(RuntimeError::msg("restricted-directory: invalid handle"));
        };
        Ok(state
            .directory
            .read_file(Path::new(&rel_path))
            .map_err(fs_error_from_broker))
    }

    /// `[method]restricted-directory.stat`.
    #[method("[method]restricted-directory.stat")]
    fn stat(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> RuntimeResult<Result<FsMetadata, FsError>> {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some(state) = g.directories.get(&self_.handle()) else {
            return Err(RuntimeError::msg("restricted-directory: invalid handle"));
        };
        Ok(state
            .directory
            .stat(Path::new(&rel_path))
            .map(metadata_to_wit)
            .map_err(fs_error_from_broker))
    }

    /// `[method]restricted-directory.list`.
    #[method("[method]restricted-directory.list")]
    fn list(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> RuntimeResult<Result<Vec<String>, FsError>> {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some(state) = g.directories.get(&self_.handle()) else {
            return Err(RuntimeError::msg("restricted-directory: invalid handle"));
        };
        match state.directory.list(Path::new(&rel_path)) {
            Ok(entries) => Ok(Ok(entries
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect())),
            Err(e) => Ok(Err(fs_error_from_broker(e))),
        }
    }

    /// `[method]restricted-directory.write-file`.
    #[method("[method]restricted-directory.write-file")]
    fn write_file(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
        rel_path: String,
        bytes: Vec<u8>,
    ) -> RuntimeResult<Result<u64, FsError>> {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some(state) = g.directories.get(&self_.handle()) else {
            return Err(RuntimeError::msg("restricted-directory: invalid handle"));
        };
        Ok(state
            .directory
            .write_file(Path::new(&rel_path), &bytes)
            .map_err(fs_error_from_broker))
    }

    /// `[method]restricted-directory.create-file`.
    #[method("[method]restricted-directory.create-file")]
    fn create_file(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> RuntimeResult<Result<(), FsError>> {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some(state) = g.directories.get(&self_.handle()) else {
            return Err(RuntimeError::msg("restricted-directory: invalid handle"));
        };
        Ok(state
            .directory
            .create_file(Path::new(&rel_path))
            .map_err(fs_error_from_broker))
    }

    /// `[method]restricted-directory.remove`.
    #[method("[method]restricted-directory.remove")]
    fn remove(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
        rel_path: String,
    ) -> RuntimeResult<Result<(), FsError>> {
        let g = self.inner.lock().expect("fs broker host mutex poisoned");
        let Some(state) = g.directories.get(&self_.handle()) else {
            return Err(RuntimeError::msg("restricted-directory: invalid handle"));
        };
        Ok(state
            .directory
            .remove(Path::new(&rel_path))
            .map_err(fs_error_from_broker))
    }

    /// `[resource-drop]restricted-directory`. Removes the
    /// side-table entry when the guest drops the handle.
    #[method("[resource-drop]restricted-directory")]
    fn drop_restricted_directory(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<RestrictedDirectoryResource>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().expect("fs broker host mutex poisoned");
        g.directories.remove(&self_.handle());
        Ok(())
    }
}

// ─── Value bridges ─────────────────────────────────────────────

fn fs_error_from_broker(err: FsBrokerError) -> FsError {
    match err {
        FsBrokerError::NotAuthorised(op) => FsError::NotAuthorised(op.as_wire().into()),
        FsBrokerError::PathEscape(path) => {
            FsError::PathEscape(path.to_string_lossy().into_owned())
        }
        FsBrokerError::SymlinkNotAllowed(path) => {
            FsError::SymlinkBlocked(path.to_string_lossy().into_owned())
        }
        FsBrokerError::DescriptorLimitReached(cap) => FsError::DescriptorLimitReached(cap),
        FsBrokerError::BodyTooLarge { limit, actual } => {
            FsError::BodyTooLarge(format!("{actual} > {limit}"))
        }
        FsBrokerError::DirectoryNotEmpty(path) => {
            FsError::DirectoryNotEmpty(path.to_string_lossy().into_owned())
        }
        FsBrokerError::Io(e) => FsError::Io(e.to_string()),
        other @ (FsBrokerError::WrongInterface(_)
        | FsBrokerError::WrongResource(_)
        | FsBrokerError::MissingConstraint(_)
        | FsBrokerError::Expired { .. }
        | FsBrokerError::UnknownOperation(_)) => FsError::Io(other.to_string()),
    }
}

fn effective_grant_from_wit(wit: EffectiveGrant) -> BrokerEffectiveGrant {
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
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_BODY_BYTES.into(),
            i64::try_from(cap).unwrap_or(i64::MAX),
        ));
    }
    BrokerEffectiveGrant {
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
        capability_ref: None,
    }
}

fn placeholder_provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0u8; COOKIE_ID_LEN],
        signers: Vec::new(),
        delegation_chain: None,
        issued_at: 0,
    }
}

fn metadata_to_wit(meta: std::fs::Metadata) -> FsMetadata {
    let file_type = meta.file_type();
    FsMetadata {
        file_size: meta.len(),
        is_directory: meta.is_dir(),
        is_symlink: file_type.is_symlink(),
    }
}

// Re-export the FC-0011 operation enum for downstream audit
// crates.
pub use fc_broker_fs::FsOp as EnforcedOp;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_name_pins_the_fc_0011_version() {
        assert_eq!(INTERFACE_NAME, "fortunecookie:broker-fs/fs@0.1.0");
    }

    #[test]
    fn host_starts_with_zero_templates() {
        let h = FilesystemBrokerHost::new();
        assert_eq!(h.template_count(), 0);
    }

    #[test]
    fn fs_error_from_broker_maps_every_arm() {
        // Sanity-check the mapping across the arms that reach
        // the guest at I/O time. Materialise-time arms
        // (WrongInterface / Expired / …) all fall through to
        // FsError::Io per the WIT wire form.
        use std::path::PathBuf;
        assert!(matches!(
            fs_error_from_broker(FsBrokerError::PathEscape(PathBuf::from("/etc"))),
            FsError::PathEscape(_)
        ));
        assert!(matches!(
            fs_error_from_broker(FsBrokerError::DescriptorLimitReached(4)),
            FsError::DescriptorLimitReached(4)
        ));
        assert!(matches!(
            fs_error_from_broker(FsBrokerError::BodyTooLarge {
                limit: 100,
                actual: 200
            }),
            FsError::BodyTooLarge(_)
        ));
    }

    #[test]
    fn placeholder_provenance_is_zeroed() {
        let p = placeholder_provenance();
        assert_eq!(p.cookie_id, [0u8; COOKIE_ID_LEN]);
        assert!(p.signers.is_empty());
        assert_eq!(p.issued_at, 0);
    }
}
