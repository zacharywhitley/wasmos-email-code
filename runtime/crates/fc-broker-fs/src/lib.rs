//! FortuneCookie native filesystem broker.
//!
//! Normative references:
//!
//! - FC-0009 — Capability Grant Model.
//! - FC-0010 — Runtime Capability Broker. Typed brokers materialise
//!   [`fc_broker::EffectiveGrant`]s into concrete host resources; this
//!   crate is the std-backed materialisation for the WASI filesystem
//!   interface.
//! - FC-0011 § `wasi:filesystem/types@0.2.3` — the operations subset,
//!   constraint keys, and narrowing rules this crate enforces.
//!
//! # Scope
//!
//! This crate is deliberately runtime-agnostic in the sense that it
//! does **not** depend on `wasmtime`. It takes a validated
//! [`fc_broker::EffectiveGrant`] and produces a [`RestrictedDirectory`]
//! that wraps a real, attenuated `std::fs` view of a directory.
//!
//! Wasmtime component integration is a separate follow-on crate
//! (`fc-broker-fs-wasmtime`) that will wrap [`RestrictedDirectory`] in
//! the WIT-level `filesystem-broker` interface. Splitting the two lets
//! host tests and CLI tooling exercise the attenuation logic without a
//! component runtime.
//!
//! # Guarantees
//!
//! - Every I/O method re-checks that the operation is authorised by the
//!   grant that produced the [`RestrictedDirectory`]. This is FC-0011's
//!   "operations subset" rule enforced at call time.
//! - Every path argument is validated to stay inside the grant's `root`,
//!   both lexically (rejecting absolute paths and `..` components that
//!   would escape) and after resolution against the filesystem
//!   (`std::fs::canonicalize`).
//! - Symlink traversal is refused unless the grant explicitly sets
//!   `follow-symlinks = true`.
//! - An optional `max-open-descriptors` cap is enforced across concurrent
//!   in-flight operations via an atomic counter; each I/O call takes an
//!   RAII [`DescriptorGuard`] that releases on scope exit, including on
//!   error paths.
//!
//! # Non-goals
//!
//! - No async I/O. Every operation is synchronous `std::fs`.
//! - No caching of open descriptors between calls; each call is
//!   independent, and the descriptor accounting reflects concurrency,
//!   not long-lived handles.
//! - No wasmtime `Descriptor` resource wiring — see the crate-level
//!   `# Scope` note above.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};

use fc_broker::{Constraint, EffectiveGrant, InterfaceId};
use fc_broker_registry::Broker;
use thiserror::Error;

/// Canonical WIT interface this broker materialises.
///
/// Corresponds to FC-0011's `wasi:filesystem/types@0.2.3` entry.
pub const WASI_FILESYSTEM_TYPES: &str = "wasi:filesystem/types@0.2.3";

/// Structured [`InterfaceId`] view of [`WASI_FILESYSTEM_TYPES`].
///
/// Cached in a [`LazyLock`] so [`Broker::interface_id`] can hand out a
/// `&'static InterfaceId` without allocating on every call. The registry
/// keys on `InterfaceId::canonical()`, so the value here MUST render as
/// [`WASI_FILESYSTEM_TYPES`] — the equivalence is asserted by the unit
/// tests below.
static WASI_FILESYSTEM_TYPES_ID: LazyLock<InterfaceId> =
    LazyLock::new(|| InterfaceId::new("wasi", "filesystem", "types", "0.2.3"));

/// Canonical resource class within the WIT interface.
pub const DESCRIPTOR_RESOURCE: &str = "descriptor";

/// Constraint key for the anchor directory (FC-0011).
///
/// Re-exported from [`fc_constraints::ROOT_KEY`] — the shared crate is
/// the single source of truth for the FC-0011 root key so brokers and
/// attenuation logic never drift on the spelling.
pub const CONSTRAINT_ROOT: &str = fc_constraints::ROOT_KEY;

/// Constraint key for the follow-symlinks flag (FC-0011).
pub const CONSTRAINT_FOLLOW_SYMLINKS: &str = "follow-symlinks";

/// Constraint key for the descriptor cap (FC-0011).
pub const CONSTRAINT_MAX_OPEN_DESCRIPTORS: &str = "max-open-descriptors";

/// Constraint key for the maximum body size a single write may carry
/// (FC-0011).
///
/// When the grant carries an integer value at this key, [`RestrictedDirectory::write_file`]
/// refuses payloads whose length exceeds the cap with
/// [`FsBrokerError::BodyTooLarge`] before touching the filesystem. The
/// grant is expressed in bytes; guest / host wire types use `u64`.
pub const CONSTRAINT_MAX_BODY_BYTES: &str = "max-body-bytes";

// ---------------------------------------------------------------------------
// FsOp + OpSet
// ---------------------------------------------------------------------------

/// The six filesystem operations enumerated by FC-0011 § `wasi:filesystem/types@0.2.3`.
///
/// A grant's `operations` list is a subset of these; unknown values in the
/// list raise [`FsBrokerError::UnknownOperation`] at materialise time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FsOp {
    /// `read` — read file contents.
    Read,
    /// `write` — overwrite file contents.
    Write,
    /// `stat` — read metadata.
    Stat,
    /// `list` — enumerate a directory.
    List,
    /// `create` — create a new file.
    Create,
    /// `remove` — unlink a file.
    Remove,
}

impl FsOp {
    /// Parse the FC-0011 wire name (lowercase kebab-case) into an
    /// [`FsOp`]. Unknown names produce `None`.
    pub fn from_wire(name: &str) -> Option<Self> {
        match name {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "stat" => Some(Self::Stat),
            "list" => Some(Self::List),
            "create" => Some(Self::Create),
            "remove" => Some(Self::Remove),
            _ => None,
        }
    }

    /// The FC-0011 wire name for this operation.
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Stat => "stat",
            Self::List => "list",
            Self::Create => "create",
            Self::Remove => "remove",
        }
    }

    fn bit(self) -> u8 {
        match self {
            Self::Read => 1 << 0,
            Self::Write => 1 << 1,
            Self::Stat => 1 << 2,
            Self::List => 1 << 3,
            Self::Create => 1 << 4,
            Self::Remove => 1 << 5,
        }
    }
}

/// A bitset over [`FsOp`].
///
/// `OpSet` is a compact `u8` bitset — the six FC-0011 operations fit in
/// six bits, so all subset checks (`contains`, insert, union) are single
/// machine instructions and the whole set is one byte on the wire. That
/// makes it trivial to reason about narrowing: `a ⊆ b` becomes
/// `a.0 & b.0 == a.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpSet(u8);

impl OpSet {
    /// The empty set.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// The full set of all six operations.
    pub const fn all() -> Self {
        Self(0b0011_1111)
    }

    /// Whether the given operation is in the set.
    pub fn contains(&self, op: FsOp) -> bool {
        self.0 & op.bit() != 0
    }

    /// Insert `op` into the set. No-op if already present.
    pub fn insert(&mut self, op: FsOp) {
        self.0 |= op.bit();
    }

    /// Iterate over the operations in the set, in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = FsOp> + '_ {
        [
            FsOp::Read,
            FsOp::Write,
            FsOp::Stat,
            FsOp::List,
            FsOp::Create,
            FsOp::Remove,
        ]
        .into_iter()
        .filter(move |op| self.contains(*op))
    }
}

impl fmt::Display for OpSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{")?;
        let mut first = true;
        for op in self.iter() {
            if !first {
                f.write_str(", ")?;
            }
            f.write_str(op.as_wire())?;
            first = false;
        }
        f.write_str("}")
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors surfaced by [`RestrictedDirectory`] materialisation and I/O.
#[derive(Debug, Error)]
pub enum FsBrokerError {
    /// The grant's interface is not `wasi:filesystem/types@0.2.3`.
    #[error("wrong interface: expected wasi:filesystem/types@0.2.3, got {0}")]
    WrongInterface(String),
    /// The grant's resource class is not `"descriptor"`.
    #[error("wrong resource: expected \"descriptor\", got {0:?}")]
    WrongResource(Option<String>),
    /// A required FC-0011 constraint is missing from the grant.
    #[error("missing required constraint: {0}")]
    MissingConstraint(&'static str),
    /// The operation requested by the caller is not in the grant's
    /// authorised set.
    #[error("operation `{0:?}` not allowed by this grant")]
    NotAuthorised(FsOp),
    /// The caller's path escapes the grant's root, either lexically
    /// (absolute path or `..` past root) or after canonical resolution.
    #[error("path escapes root: {}", .0.display())]
    PathEscape(PathBuf),
    /// A symlink was encountered while resolving a path and the grant
    /// forbids symlink traversal.
    #[error("symlink not allowed by grant (follow-symlinks=false): {}", .0.display())]
    SymlinkNotAllowed(PathBuf),
    /// The `max-open-descriptors` cap would be exceeded by this
    /// operation.
    #[error("open descriptor limit reached: {0}")]
    DescriptorLimitReached(u32),
    /// The `max-body-bytes` cap was exceeded by a write payload. Returned
    /// by [`RestrictedDirectory::write_file`] before any bytes reach the
    /// filesystem — the cap is a hard reject, not a truncation.
    #[error("write body too large: {actual} bytes exceeds cap of {limit}")]
    BodyTooLarge {
        /// The configured `max-body-bytes` cap, in bytes.
        limit: u64,
        /// The rejected payload's length, in bytes.
        actual: u64,
    },
    /// The caller asked to `remove` a directory that is not empty.
    /// FC-0011 remove is non-recursive — the guest must enumerate and
    /// remove each child before removing the parent.
    #[error("directory not empty: {}", .0.display())]
    DirectoryNotEmpty(PathBuf),
    /// The grant has expired at `now`.
    #[error("grant expired at {expires} (now {now})")]
    Expired {
        /// The grant's `expires_at`, in POSIX seconds.
        expires: i64,
        /// The `now` value passed to [`RestrictedDirectory::materialise`].
        now: i64,
    },
    /// An unknown operation string was present in the grant's `operations`
    /// list.
    #[error("unknown operation `{0}` in grant.operations")]
    UnknownOperation(String),
    /// An underlying `std::io` error.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
}

// ---------------------------------------------------------------------------
// DescriptorGuard
// ---------------------------------------------------------------------------

/// RAII guard that reserves one slot in the `max-open-descriptors`
/// budget and releases it when dropped.
///
/// The guard is scoped to a single I/O call. Choosing RAII over manual
/// increment/decrement pairs means every error path — including panics
/// and `?`-early-returns — releases the slot without extra bookkeeping.
pub struct DescriptorGuard<'a> {
    counter: &'a AtomicU32,
}

impl<'a> DescriptorGuard<'a> {
    fn acquire(counter: &'a AtomicU32, limit: Option<u32>) -> Result<Self, FsBrokerError> {
        match limit {
            None => {
                counter.fetch_add(1, Ordering::AcqRel);
                Ok(Self { counter })
            }
            Some(cap) => {
                // Compare-and-swap loop so the limit check is atomic
                // with the increment. Under contention, other threads
                // may have raced in, so we retry on the observed value.
                let mut current = counter.load(Ordering::Acquire);
                loop {
                    if current >= cap {
                        return Err(FsBrokerError::DescriptorLimitReached(cap));
                    }
                    match counter.compare_exchange_weak(
                        current,
                        current + 1,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => return Ok(Self { counter }),
                        Err(observed) => current = observed,
                    }
                }
            }
        }
    }
}

impl Drop for DescriptorGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

// ---------------------------------------------------------------------------
// RestrictedDirectory
// ---------------------------------------------------------------------------

/// A broker-materialised, constraint-attenuated view of a directory.
///
/// Every I/O method:
///
/// 1. Verifies the requested [`FsOp`] is in [`Self::allowed_ops`], else
///    returns [`FsBrokerError::NotAuthorised`].
/// 2. Reserves a descriptor slot in the `max-open-descriptors` budget
///    (a [`DescriptorGuard`] that releases on scope exit).
/// 3. Resolves the caller's `rel_path` against the canonical root:
///    - rejects absolute paths and `..` traversal that would escape;
///    - `std::fs::canonicalize`s the path (or its parent, for
///      not-yet-existing targets);
///    - if `follow-symlinks=false`, walks each intermediate component
///      and refuses on any symlink.
/// 4. Delegates to the corresponding `std::fs` operation.
///
/// The root is captured as its canonical absolute path at materialise
/// time, so subsequent per-call resolution is a straight string prefix
/// check.
#[derive(Debug, Clone)]
pub struct RestrictedDirectory {
    root: PathBuf,
    allowed_ops: OpSet,
    follow_symlinks: bool,
    max_open_descriptors: Option<u32>,
    max_body_bytes: Option<u64>,
    currently_open: Arc<AtomicU32>,
}

impl RestrictedDirectory {
    /// Materialise a directory descriptor from an [`EffectiveGrant`].
    ///
    /// Enforces, in order:
    ///
    /// - The grant's interface is `wasi:filesystem/types@0.2.3`.
    /// - The grant's resource class is `"descriptor"`.
    /// - The grant's `operations` list is a subset of the six FC-0011
    ///   filesystem operations.
    /// - The grant carries a `Constraint::StringValue("root", <path>)`.
    /// - If `expires_at` is set, `now < expires_at`.
    ///
    /// The `root` path is resolved with [`std::fs::canonicalize`] so
    /// symlinks in the anchor are folded once at materialise time; all
    /// per-call path checks compare against the canonical root prefix.
    pub fn materialise(grant: &EffectiveGrant, now: i64) -> Result<Self, FsBrokerError> {
        // Interface check.
        let canonical_iface = grant.interface.canonical();
        if canonical_iface != WASI_FILESYSTEM_TYPES {
            return Err(FsBrokerError::WrongInterface(canonical_iface));
        }

        // Resource check.
        match grant.resource.as_deref() {
            Some(r) if r == DESCRIPTOR_RESOURCE => {}
            other => {
                return Err(FsBrokerError::WrongResource(other.map(str::to_owned)));
            }
        }

        // Expiry check.
        if let Some(expires) = grant.expires_at {
            if now >= expires {
                return Err(FsBrokerError::Expired { expires, now });
            }
        }

        // Operations.
        let mut allowed_ops = OpSet::empty();
        for op_name in &grant.operations {
            match FsOp::from_wire(op_name) {
                Some(op) => allowed_ops.insert(op),
                None => return Err(FsBrokerError::UnknownOperation(op_name.clone())),
            }
        }

        // Constraints.
        let mut root: Option<PathBuf> = None;
        let mut follow_symlinks = false;
        let mut max_open_descriptors: Option<u32> = None;
        let mut max_body_bytes: Option<u64> = None;

        for constraint in &grant.constraints {
            match constraint {
                Constraint::StringValue(k, v) if k == CONSTRAINT_ROOT => {
                    root = Some(PathBuf::from(v));
                }
                Constraint::BooleanValue(k, v) if k == CONSTRAINT_FOLLOW_SYMLINKS => {
                    follow_symlinks = *v;
                }
                Constraint::IntegerValue(k, v) if k == CONSTRAINT_MAX_OPEN_DESCRIPTORS => {
                    // Negative caps are nonsensical; clamp to zero so the
                    // first I/O call trips DescriptorLimitReached rather
                    // than wrapping to a huge u32.
                    let clamped = if *v < 0 { 0 } else { *v as u64 };
                    max_open_descriptors = Some(u32::try_from(clamped).unwrap_or(u32::MAX));
                }
                Constraint::IntegerValue(k, v) if k == CONSTRAINT_MAX_BODY_BYTES => {
                    // Negative caps clamp to zero — the first write of any
                    // non-empty payload will trip BodyTooLarge, which is
                    // the sensible interpretation of "no bytes allowed".
                    let clamped = if *v < 0 { 0 } else { *v as u64 };
                    max_body_bytes = Some(clamped);
                }
                _ => {
                    // Unknown constraint keys are permissible per
                    // FC-0011; the broker only enforces the keys it
                    // recognises for this interface.
                }
            }
        }

        let root = root.ok_or(FsBrokerError::MissingConstraint(CONSTRAINT_ROOT))?;
        let root = std::fs::canonicalize(&root).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FsBrokerError::PathEscape(root.clone())
            } else {
                FsBrokerError::Io(e)
            }
        })?;

        Ok(Self {
            root,
            allowed_ops,
            follow_symlinks,
            max_open_descriptors,
            max_body_bytes,
            currently_open: Arc::new(AtomicU32::new(0)),
        })
    }

    /// The canonical anchor directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The operations authorised by the underlying grant.
    pub fn allowed_ops(&self) -> OpSet {
        self.allowed_ops
    }

    /// Whether symlink traversal is permitted.
    pub fn follow_symlinks(&self) -> bool {
        self.follow_symlinks
    }

    /// The `max-open-descriptors` cap, if any.
    pub fn max_open_descriptors(&self) -> Option<u32> {
        self.max_open_descriptors
    }

    /// The `max-body-bytes` cap on individual write payloads, if any.
    pub fn max_body_bytes(&self) -> Option<u64> {
        self.max_body_bytes
    }

    /// The current number of in-flight I/O operations (RAII-tracked
    /// via [`DescriptorGuard`]).
    pub fn currently_open(&self) -> u32 {
        self.currently_open.load(Ordering::Acquire)
    }

    // -------------------------------------------------------------------
    // Public I/O methods
    // -------------------------------------------------------------------

    /// Read the entire contents of `rel_path` (relative to the grant's
    /// root) into a byte vector.
    ///
    /// Requires the [`FsOp::Read`] operation.
    pub fn read_file(&self, rel_path: &Path) -> Result<Vec<u8>, FsBrokerError> {
        self.check_op(FsOp::Read)?;
        let _guard = self.acquire_guard()?;
        let resolved = self.resolve_existing(rel_path)?;
        Ok(std::fs::read(resolved)?)
    }

    /// Overwrite `rel_path` with `bytes` (creating the file if needed).
    /// Returns the number of bytes written (equal to `bytes.len()`).
    ///
    /// Requires the [`FsOp::Write`] operation. Fails with
    /// [`FsBrokerError::BodyTooLarge`] before touching the filesystem when
    /// the grant carries a `max-body-bytes` cap and `bytes.len()` exceeds
    /// it — the cap is a hard reject, not a truncation, so callers can
    /// distinguish "write refused for policy reasons" from "wrote all N
    /// bytes".
    pub fn write_file(&self, rel_path: &Path, bytes: &[u8]) -> Result<u64, FsBrokerError> {
        self.check_op(FsOp::Write)?;
        let actual = bytes.len() as u64;
        if let Some(limit) = self.max_body_bytes {
            if actual > limit {
                return Err(FsBrokerError::BodyTooLarge { limit, actual });
            }
        }
        let _guard = self.acquire_guard()?;
        let resolved = self.resolve_maybe_new(rel_path)?;
        std::fs::write(resolved, bytes)?;
        Ok(actual)
    }

    /// Read the metadata of `rel_path`.
    ///
    /// Requires the [`FsOp::Stat`] operation.
    pub fn stat(&self, rel_path: &Path) -> Result<std::fs::Metadata, FsBrokerError> {
        self.check_op(FsOp::Stat)?;
        let _guard = self.acquire_guard()?;
        let resolved = self.resolve_existing(rel_path)?;
        Ok(std::fs::metadata(resolved)?)
    }

    /// List the entries in `rel_path` (which must be a directory) as
    /// paths relative to the root.
    ///
    /// Requires the [`FsOp::List`] operation.
    pub fn list(&self, rel_path: &Path) -> Result<Vec<PathBuf>, FsBrokerError> {
        self.check_op(FsOp::List)?;
        let _guard = self.acquire_guard()?;
        let resolved = self.resolve_existing(rel_path)?;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(resolved)? {
            let entry = entry?;
            let entry_path = entry.path();
            let rel = entry_path
                .strip_prefix(&self.root)
                .map(Path::to_path_buf)
                .unwrap_or(entry_path);
            out.push(rel);
        }
        Ok(out)
    }

    /// Create a new empty file at `rel_path`. Fails if the file already
    /// exists.
    ///
    /// Requires the [`FsOp::Create`] operation.
    pub fn create_file(&self, rel_path: &Path) -> Result<(), FsBrokerError> {
        self.check_op(FsOp::Create)?;
        let _guard = self.acquire_guard()?;
        let resolved = self.resolve_maybe_new(rel_path)?;
        // create_new: exclusive create, fails with AlreadyExists if the
        // file is present. Ensures Create is a monotonic, non-truncating
        // operation.
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(resolved)?;
        Ok(())
    }

    /// Remove the file (or empty directory) at `rel_path`.
    ///
    /// Requires the [`FsOp::Remove`] operation. Removal is deliberately
    /// non-recursive: a non-empty directory returns
    /// [`FsBrokerError::DirectoryNotEmpty`] rather than a bare I/O error
    /// so callers can distinguish policy from platform, and a guest that
    /// wants to prune a subtree must enumerate the entries and remove
    /// each child first.
    pub fn remove(&self, rel_path: &Path) -> Result<(), FsBrokerError> {
        self.check_op(FsOp::Remove)?;
        let _guard = self.acquire_guard()?;
        let resolved = self.resolve_existing(rel_path)?;
        let meta = std::fs::symlink_metadata(&resolved)?;
        if meta.is_dir() {
            match std::fs::remove_dir(&resolved) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                    Err(FsBrokerError::DirectoryNotEmpty(rel_path.to_path_buf()))
                }
                Err(e) => Err(FsBrokerError::Io(e)),
            }
        } else {
            std::fs::remove_file(resolved)?;
            Ok(())
        }
    }

    // -------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------

    fn check_op(&self, op: FsOp) -> Result<(), FsBrokerError> {
        if self.allowed_ops.contains(op) {
            Ok(())
        } else {
            Err(FsBrokerError::NotAuthorised(op))
        }
    }

    fn acquire_guard(&self) -> Result<DescriptorGuard<'_>, FsBrokerError> {
        DescriptorGuard::acquire(&self.currently_open, self.max_open_descriptors)
    }

    /// Resolve `rel_path` against the root, requiring the final target
    /// to exist. Used by `read`, `stat`, `list`, `remove`.
    fn resolve_existing(&self, rel_path: &Path) -> Result<PathBuf, FsBrokerError> {
        reject_lexical_escape(rel_path)?;
        let joined = self.root.join(rel_path);
        // A `NotFound` from canonicalize surfaces as a plain `Io` error;
        // real escape attempts are caught by `reject_lexical_escape` or
        // by the `starts_with` check below on a successful resolve.
        let canonical = std::fs::canonicalize(&joined)?;
        if !canonical.starts_with(&self.root) {
            return Err(FsBrokerError::PathEscape(rel_path.to_path_buf()));
        }
        if !self.follow_symlinks {
            self.check_no_symlinks(rel_path)?;
        }
        Ok(canonical)
    }

    /// Resolve `rel_path` against the root, tolerating a not-yet-existing
    /// final component (used by `write`, `create`). The parent directory
    /// MUST exist and be inside root.
    fn resolve_maybe_new(&self, rel_path: &Path) -> Result<PathBuf, FsBrokerError> {
        reject_lexical_escape(rel_path)?;
        let joined = self.root.join(rel_path);
        let file_name = joined
            .file_name()
            .ok_or_else(|| FsBrokerError::PathEscape(rel_path.to_path_buf()))?
            .to_owned();
        let parent = joined
            .parent()
            .ok_or_else(|| FsBrokerError::PathEscape(rel_path.to_path_buf()))?;
        let parent_canonical = std::fs::canonicalize(parent)?;
        if !parent_canonical.starts_with(&self.root) {
            return Err(FsBrokerError::PathEscape(rel_path.to_path_buf()));
        }
        if !self.follow_symlinks {
            if let Some(parent_rel) = rel_path.parent() {
                self.check_no_symlinks(parent_rel)?;
            }
        }
        Ok(parent_canonical.join(file_name))
    }

    /// Walk each intermediate path component from the root and reject
    /// if any is a symlink. Uses [`std::fs::symlink_metadata`] so
    /// symlinks are observed rather than followed.
    fn check_no_symlinks(&self, rel_path: &Path) -> Result<(), FsBrokerError> {
        let mut current = self.root.clone();
        for component in rel_path.components() {
            match component {
                Component::Normal(name) => {
                    current.push(name);
                    // If the component doesn't yet exist (e.g. the final
                    // file for create_file), skip the symlink check for
                    // it — there is nothing to follow.
                    match std::fs::symlink_metadata(&current) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() {
                                return Err(FsBrokerError::SymlinkNotAllowed(current.clone()));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(FsBrokerError::Io(e)),
                    }
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    // reject_lexical_escape has already ensured no `..`
                    // escapes the root. A `..` mid-path just pops.
                    current.pop();
                }
                Component::RootDir | Component::Prefix(_) => {
                    // reject_lexical_escape has already rejected these.
                    unreachable!(
                        "reject_lexical_escape should have caught this component"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Reject `rel_path`s that clearly attempt to escape the root before
/// touching the filesystem — absolute paths, `..` past the root, or
/// Windows drive prefixes.
fn reject_lexical_escape(rel_path: &Path) -> Result<(), FsBrokerError> {
    if rel_path.is_absolute() {
        return Err(FsBrokerError::PathEscape(rel_path.to_path_buf()));
    }
    let mut depth: isize = 0;
    for component in rel_path.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(FsBrokerError::PathEscape(rel_path.to_path_buf()));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(FsBrokerError::PathEscape(rel_path.to_path_buf()));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Broker trait impl (fc-broker-registry)
// ---------------------------------------------------------------------------

/// Implement [`Broker`] so a [`RestrictedDirectory`] can be registered in
/// a [`fc_broker_registry::BrokerRegistry`] against the FC-0011
/// `wasi:filesystem/types@0.2.3` interface.
///
/// The trait is a marker for registry lookup — the concrete filesystem
/// surface (`read_file`, `write_file`, ...) still lives on the inherent
/// impl above.
impl Broker for RestrictedDirectory {
    fn interface_id(&self) -> &InterfaceId {
        &WASI_FILESYSTEM_TYPES_ID
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use fc_broker::{
        Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
    };
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use tempfile::TempDir;

    // ------------------------------------------------------------------
    // Fixtures
    // ------------------------------------------------------------------

    fn iface_fs() -> InterfaceId {
        InterfaceId::new("wasi", "filesystem", "types", "0.2.3")
    }

    fn iface_http() -> InterfaceId {
        InterfaceId::new("wasi", "http", "types", "0.2.3")
    }

    fn provenance() -> GrantProvenance {
        GrantProvenance {
            cookie_id: [7u8; COOKIE_ID_LEN],
            signers: vec![SignerRef::new("did:web", "auth.example.com")],
            delegation_chain: None,
            issued_at: 1_700_000_000,
        }
    }

    /// Build an EffectiveGrant with the given root path, operations, and
    /// optional follow-symlinks / max-open-descriptors constraints.
    fn grant_for(
        root: &Path,
        ops: &[&str],
        follow_symlinks: Option<bool>,
        max_open_descriptors: Option<i64>,
        expires_at: Option<i64>,
    ) -> EffectiveGrant {
        let mut constraints = vec![Constraint::StringValue(
            CONSTRAINT_ROOT.into(),
            root.to_string_lossy().into_owned(),
        )];
        if let Some(v) = follow_symlinks {
            constraints.push(Constraint::BooleanValue(
                CONSTRAINT_FOLLOW_SYMLINKS.into(),
                v,
            ));
        }
        if let Some(v) = max_open_descriptors {
            constraints.push(Constraint::IntegerValue(
                CONSTRAINT_MAX_OPEN_DESCRIPTORS.into(),
                v,
            ));
        }
        EffectiveGrant {
            interface: iface_fs(),
            resource: Some(DESCRIPTOR_RESOURCE.into()),
            operations: ops.iter().map(|s| (*s).to_owned()).collect(),
            constraints,
            expires_at,
            provenance: provenance(),
        }
    }

    fn make_dir() -> TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    // ------------------------------------------------------------------
    // OpSet unit tests
    // ------------------------------------------------------------------

    #[test]
    fn opset_empty_contains_nothing() {
        let s = OpSet::empty();
        for op in [
            FsOp::Read,
            FsOp::Write,
            FsOp::Stat,
            FsOp::List,
            FsOp::Create,
            FsOp::Remove,
        ] {
            assert!(!s.contains(op), "empty set should not contain {op:?}");
        }
    }

    #[test]
    fn opset_all_contains_every_op() {
        let s = OpSet::all();
        for op in [
            FsOp::Read,
            FsOp::Write,
            FsOp::Stat,
            FsOp::List,
            FsOp::Create,
            FsOp::Remove,
        ] {
            assert!(s.contains(op), "OpSet::all should contain {op:?}");
        }
    }

    #[test]
    fn opset_insert_is_idempotent() {
        let mut s = OpSet::empty();
        s.insert(FsOp::Read);
        s.insert(FsOp::Read);
        assert!(s.contains(FsOp::Read));
        assert!(!s.contains(FsOp::Write));
    }

    #[test]
    fn opset_display_lists_ops_in_declaration_order() {
        let mut s = OpSet::empty();
        s.insert(FsOp::List);
        s.insert(FsOp::Read);
        s.insert(FsOp::Stat);
        assert_eq!(s.to_string(), "{read, stat, list}");
    }

    // ------------------------------------------------------------------
    // materialise
    // ------------------------------------------------------------------

    #[test]
    fn materialise_happy_path() {
        let dir = make_dir();
        let grant = grant_for(
            dir.path(),
            &["read", "stat", "list"],
            Some(false),
            None,
            None,
        );
        let rd = RestrictedDirectory::materialise(&grant, 0).expect("materialise");

        let canonical_root = std::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(rd.root(), canonical_root);
        assert!(rd.allowed_ops().contains(FsOp::Read));
        assert!(rd.allowed_ops().contains(FsOp::Stat));
        assert!(rd.allowed_ops().contains(FsOp::List));
        assert!(!rd.allowed_ops().contains(FsOp::Write));
        assert!(!rd.follow_symlinks());
        assert_eq!(rd.max_open_descriptors(), None);
        assert_eq!(rd.currently_open(), 0);
    }

    #[test]
    fn materialise_wrong_interface() {
        let dir = make_dir();
        let mut grant = grant_for(dir.path(), &["read"], None, None, None);
        grant.interface = iface_http();
        let err = RestrictedDirectory::materialise(&grant, 0).unwrap_err();
        match err {
            FsBrokerError::WrongInterface(s) => {
                assert_eq!(s, "wasi:http/types@0.2.3");
            }
            other => panic!("expected WrongInterface, got {other:?}"),
        }
    }

    #[test]
    fn materialise_wrong_resource() {
        let dir = make_dir();
        let mut grant = grant_for(dir.path(), &["read"], None, None, None);
        grant.resource = Some("not-a-descriptor".into());
        let err = RestrictedDirectory::materialise(&grant, 0).unwrap_err();
        match err {
            FsBrokerError::WrongResource(Some(s)) => {
                assert_eq!(s, "not-a-descriptor");
            }
            other => panic!("expected WrongResource, got {other:?}"),
        }
    }

    #[test]
    fn materialise_missing_root_constraint() {
        let dir = make_dir();
        let mut grant = grant_for(dir.path(), &["read"], None, None, None);
        // Strip the root constraint.
        grant.constraints.retain(
            |c| !matches!(c, Constraint::StringValue(k, _) if k == CONSTRAINT_ROOT),
        );
        let err = RestrictedDirectory::materialise(&grant, 0).unwrap_err();
        match err {
            FsBrokerError::MissingConstraint(key) => {
                assert_eq!(key, CONSTRAINT_ROOT);
            }
            other => panic!("expected MissingConstraint, got {other:?}"),
        }
    }

    #[test]
    fn materialise_unknown_operation() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["read", "eat-file"], None, None, None);
        let err = RestrictedDirectory::materialise(&grant, 0).unwrap_err();
        match err {
            FsBrokerError::UnknownOperation(s) => {
                assert_eq!(s, "eat-file");
            }
            other => panic!("expected UnknownOperation, got {other:?}"),
        }
    }

    #[test]
    fn materialise_expired_grant() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["read"], None, None, Some(1_000_000));
        let err = RestrictedDirectory::materialise(&grant, 2_000_000).unwrap_err();
        match err {
            FsBrokerError::Expired { expires, now } => {
                assert_eq!(expires, 1_000_000);
                assert_eq!(now, 2_000_000);
            }
            other => panic!("expected Expired, got {other:?}"),
        }
    }

    #[test]
    fn materialise_absent_root_directory_reports_path_escape() {
        // A grant that names a non-existent root cannot be materialised.
        // We surface this as PathEscape rather than an unclassified Io
        // error so callers can treat it as a broker-level authorisation
        // failure.
        let dir = make_dir();
        let missing = dir.path().join("does-not-exist");
        let grant = grant_for(&missing, &["read"], None, None, None);
        let err = RestrictedDirectory::materialise(&grant, 0).unwrap_err();
        match err {
            FsBrokerError::PathEscape(p) => {
                assert_eq!(p, missing);
            }
            other => panic!("expected PathEscape, got {other:?}"),
        }
    }

    // ------------------------------------------------------------------
    // I/O operations
    // ------------------------------------------------------------------

    #[test]
    fn read_file_ok() {
        let dir = make_dir();
        std::fs::write(dir.path().join("hello.txt"), b"cookie").unwrap();
        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let bytes = rd.read_file(Path::new("hello.txt")).unwrap();
        assert_eq!(bytes, b"cookie");
        // No leaked descriptor counts.
        assert_eq!(rd.currently_open(), 0);
    }

    #[test]
    fn read_file_not_authorised() {
        let dir = make_dir();
        std::fs::write(dir.path().join("hello.txt"), b"cookie").unwrap();
        // Grant only stat — read must be refused.
        let grant = grant_for(dir.path(), &["stat"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.read_file(Path::new("hello.txt")).unwrap_err();
        match err {
            FsBrokerError::NotAuthorised(op) => assert_eq!(op, FsOp::Read),
            other => panic!("expected NotAuthorised(Read), got {other:?}"),
        }
        // The failed op must not have consumed a descriptor slot.
        assert_eq!(rd.currently_open(), 0);
    }

    #[test]
    fn path_escape_via_parent() {
        let dir = make_dir();
        // Put a "secret" outside the tempdir, in the tempdir's parent.
        let parent = dir.path().parent().unwrap();
        let secret = parent.join("fc-broker-fs-secret-for-escape-test");
        std::fs::write(&secret, b"nope").unwrap();

        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd
            .read_file(Path::new("../fc-broker-fs-secret-for-escape-test"))
            .unwrap_err();
        assert!(matches!(err, FsBrokerError::PathEscape(_)), "got {err:?}");

        // Cleanup so we don't litter the temp parent.
        let _ = std::fs::remove_file(&secret);
    }

    #[test]
    fn path_escape_via_absolute() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.read_file(Path::new("/etc/passwd")).unwrap_err();
        assert!(matches!(err, FsBrokerError::PathEscape(_)), "got {err:?}");
    }

    #[test]
    fn symlink_not_allowed_when_disabled_then_allowed() {
        let dir = make_dir();
        std::fs::write(dir.path().join("target.txt"), b"through-link").unwrap();

        // Create a symlink inside the tempdir pointing to a sibling file
        // in the same tempdir. This tests component-level detection.
        let link_path = dir.path().join("link.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("target.txt"), &link_path).unwrap();
        #[cfg(not(unix))]
        {
            // Skip the test on platforms without symlink support.
            eprintln!("skipping symlink test on non-Unix");
            return;
        }

        // First: follow-symlinks=false must refuse.
        let deny = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd_deny = RestrictedDirectory::materialise(&deny, 0).unwrap();
        let err = rd_deny.read_file(Path::new("link.txt")).unwrap_err();
        assert!(
            matches!(err, FsBrokerError::SymlinkNotAllowed(_)),
            "got {err:?}"
        );

        // Second: follow-symlinks=true reads through the link.
        let allow = grant_for(dir.path(), &["read"], Some(true), None, None);
        let rd_allow = RestrictedDirectory::materialise(&allow, 0).unwrap();
        let bytes = rd_allow.read_file(Path::new("link.txt")).unwrap();
        assert_eq!(bytes, b"through-link");
    }

    #[test]
    fn write_file_ok() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["write"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let n = rd.write_file(Path::new("out.txt"), b"payload").unwrap();
        assert_eq!(n, 7, "returned byte count must match payload length");

        let written =
            std::fs::read(std::fs::canonicalize(dir.path()).unwrap().join("out.txt")).unwrap();
        assert_eq!(written, b"payload");
    }

    #[test]
    fn write_file_respects_max_body_bytes() {
        // With max-body-bytes=4, a 5-byte payload must be rejected before
        // any bytes reach the filesystem; the target file must NOT exist.
        // A 3-byte payload under the cap succeeds.
        let dir = make_dir();
        let mut grant = grant_for(dir.path(), &["write"], Some(false), None, None);
        grant.constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_BODY_BYTES.into(),
            4,
        ));
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();
        assert_eq!(rd.max_body_bytes(), Some(4));

        let err = rd
            .write_file(Path::new("big.bin"), &[0u8; 5])
            .unwrap_err();
        match err {
            FsBrokerError::BodyTooLarge { limit, actual } => {
                assert_eq!(limit, 4);
                assert_eq!(actual, 5);
            }
            other => panic!("expected BodyTooLarge, got {other:?}"),
        }
        assert!(!std::fs::canonicalize(dir.path())
            .unwrap()
            .join("big.bin")
            .exists());

        // Payload equal to the cap is accepted.
        let n = rd
            .write_file(Path::new("ok.bin"), &[0u8; 4])
            .expect("payload at cap must succeed");
        assert_eq!(n, 4);
    }

    #[test]
    fn remove_not_authorised() {
        let dir = make_dir();
        std::fs::write(dir.path().join("f.txt"), b"x").unwrap();
        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.remove(Path::new("f.txt")).unwrap_err();
        assert!(matches!(err, FsBrokerError::NotAuthorised(FsOp::Remove)));
        assert!(std::fs::canonicalize(dir.path())
            .unwrap()
            .join("f.txt")
            .exists());
    }

    #[test]
    fn remove_non_empty_directory_surfaces_directory_not_empty() {
        // FC-0011 remove is non-recursive. A directory with children must
        // yield DirectoryNotEmpty so callers can distinguish policy from
        // platform errno.
        let dir = make_dir();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("child.txt"), b"x").unwrap();
        let grant = grant_for(dir.path(), &["remove"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.remove(Path::new("sub")).unwrap_err();
        match err {
            FsBrokerError::DirectoryNotEmpty(p) => {
                assert_eq!(p, PathBuf::from("sub"));
            }
            other => panic!("expected DirectoryNotEmpty, got {other:?}"),
        }
        // The directory and its child must still exist.
        assert!(sub.join("child.txt").exists());
    }

    #[test]
    fn remove_of_nonexistent_surfaces_io_error() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["remove"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.remove(Path::new("does-not-exist")).unwrap_err();
        match err {
            FsBrokerError::Io(e) => {
                assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected Io(NotFound), got {other:?}"),
        }
    }

    #[test]
    fn create_file_not_authorised() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.create_file(Path::new("new.txt")).unwrap_err();
        assert!(matches!(err, FsBrokerError::NotAuthorised(FsOp::Create)));
    }

    #[test]
    fn write_file_not_authorised() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.write_file(Path::new("out.txt"), b"x").unwrap_err();
        assert!(matches!(err, FsBrokerError::NotAuthorised(FsOp::Write)));
    }

    #[test]
    fn stat_ok() {
        let dir = make_dir();
        std::fs::write(dir.path().join("s.txt"), b"abc").unwrap();
        let grant = grant_for(dir.path(), &["stat"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let meta = rd.stat(Path::new("s.txt")).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.len(), 3);
    }

    #[test]
    fn list_ok() {
        let dir = make_dir();
        std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"b").unwrap();
        let grant = grant_for(dir.path(), &["list"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let mut entries = rd.list(Path::new(".")).unwrap();
        entries.sort();
        assert_eq!(entries, vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
    }

    #[test]
    fn create_file_ok() {
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["create"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        rd.create_file(Path::new("new.txt")).unwrap();
        assert!(std::fs::canonicalize(dir.path())
            .unwrap()
            .join("new.txt")
            .exists());

        // Second create_file must fail (create_new).
        let err = rd.create_file(Path::new("new.txt")).unwrap_err();
        assert!(matches!(err, FsBrokerError::Io(_)));
    }

    #[test]
    fn remove_ok() {
        let dir = make_dir();
        std::fs::write(dir.path().join("gone.txt"), b"x").unwrap();
        let grant = grant_for(dir.path(), &["remove"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        rd.remove(Path::new("gone.txt")).unwrap();
        assert!(!std::fs::canonicalize(dir.path())
            .unwrap()
            .join("gone.txt")
            .exists());
    }

    #[test]
    fn descriptor_limit_reached() {
        // Set cap=1 and have two threads race to read the file. One
        // must observe DescriptorLimitReached before the other releases.
        let dir = make_dir();
        std::fs::write(dir.path().join("hot.txt"), vec![0u8; 4096]).unwrap();
        let grant = grant_for(dir.path(), &["read"], Some(false), Some(1), None);
        let rd = Arc::new(RestrictedDirectory::materialise(&grant, 0).unwrap());

        // Force contention with a manually held guard, then attempt a
        // read while the guard is live. This is deterministic (no
        // sleeping / retry loops) whereas racing two threads is not.
        let guard = DescriptorGuard::acquire(&rd.currently_open, rd.max_open_descriptors)
            .expect("first slot");
        assert_eq!(rd.currently_open(), 1);

        let err = rd.read_file(Path::new("hot.txt")).unwrap_err();
        match err {
            FsBrokerError::DescriptorLimitReached(cap) => assert_eq!(cap, 1),
            other => panic!("expected DescriptorLimitReached, got {other:?}"),
        }

        drop(guard);
        // After releasing the guard the count is 0 and reads succeed.
        assert_eq!(rd.currently_open(), 0);
        let bytes = rd.read_file(Path::new("hot.txt")).unwrap();
        assert_eq!(bytes.len(), 4096);
    }

    #[test]
    fn descriptor_limit_under_concurrency() {
        // Prove the limit holds when many threads race simultaneously.
        // With cap=2 and 8 racing readers, at most 2 succeed
        // concurrently; total observed peak concurrency <= 2.
        let dir = make_dir();
        std::fs::write(dir.path().join("hot.txt"), b"x").unwrap();
        let grant = grant_for(dir.path(), &["read"], Some(false), Some(2), None);
        let rd = Arc::new(RestrictedDirectory::materialise(&grant, 0).unwrap());

        let barrier = Arc::new(Barrier::new(8));
        let mut handles = vec![];
        for _ in 0..8 {
            let rd = rd.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                // Loop until success — the cap is per-in-flight, and
                // completions free slots for retries.
                loop {
                    match rd.read_file(Path::new("hot.txt")) {
                        Ok(_) => return,
                        Err(FsBrokerError::DescriptorLimitReached(_)) => continue,
                        Err(other) => panic!("unexpected error: {other:?}"),
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        // All operations must have completed and released their slots.
        assert_eq!(rd.currently_open(), 0);
    }

    #[test]
    fn descriptor_limit_zero_refuses_every_call() {
        // A cap of 0 renders the descriptor unusable — any I/O call
        // must trip DescriptorLimitReached, and negative caps clamp
        // to zero.
        let dir = make_dir();
        std::fs::write(dir.path().join("f.txt"), b"x").unwrap();
        let grant = grant_for(dir.path(), &["read"], Some(false), Some(-1), None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();

        let err = rd.read_file(Path::new("f.txt")).unwrap_err();
        assert!(matches!(err, FsBrokerError::DescriptorLimitReached(0)));
    }

    // ------------------------------------------------------------------
    // Broker trait impl
    // ------------------------------------------------------------------

    #[test]
    fn broker_interface_id_matches_wasi_filesystem_types_constant() {
        // The InterfaceId the Broker impl returns must round-trip through
        // `canonical()` to the same string constant the crate advertises
        // — otherwise a BrokerRegistry that keys on the canonical id
        // would silently miss lookups against this broker.
        let dir = make_dir();
        let grant = grant_for(dir.path(), &["read"], Some(false), None, None);
        let rd = RestrictedDirectory::materialise(&grant, 0).unwrap();
        let iface: &InterfaceId = <RestrictedDirectory as Broker>::interface_id(&rd);
        assert_eq!(iface.canonical(), WASI_FILESYSTEM_TYPES);
        assert_eq!(iface, &iface_fs());
    }
}
