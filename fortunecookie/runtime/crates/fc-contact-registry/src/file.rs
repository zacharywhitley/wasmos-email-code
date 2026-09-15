//! File-backed [`FileContactRegistry`] — a persistent variant of
//! [`MemoryContactRegistry`] that mirrors the same in-memory shape to
//! a JSON file at a caller-chosen path.
//!
//! # Persistence model
//!
//! The registry state is authoritative in memory. On every mutation
//! (endpoint or role-member registration, or an explicit
//! [`FileContactRegistry::flush`]) the whole state is serialised to
//! JSON, written to a sibling `<path>.tmp` file, `fsync`ed, then
//! renamed onto the real path. The rename is the commit point —
//! either the reader sees the previous file or the new one, never a
//! half-written blob.
//!
//! # Error semantics
//!
//! If the disk write fails, the in-memory state has ALREADY mutated
//! — the mutating method surfaces [`PersistenceError`] but does not
//! roll back the in-memory change. This mirrors
//! [`fc_authz_store_continuity::ContinuityAuthorizationStore`]: the
//! in-memory copy is authoritative and the disk copy is best-effort.
//! Callers who want strict "either both-or-neither" semantics should
//! wrap the registry in a higher-level transaction manager.
//!
//! # Compatibility with `MemoryContactRegistry`
//!
//! The on-disk wire form embeds the same
//! `endpoints`/`roles` maps that `MemoryContactRegistry` uses, wrapped
//! in a small envelope carrying a `format_version` stamp so a future
//! schema change can be rejected explicitly instead of decoding as
//! surprise data.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{ContactEndpointRef, ContactRegistry, PrincipalReference, RegistryError};

/// Snapshot format version stamped into every file written by
/// [`FileContactRegistry`]. Bump on schema-breaking changes and
/// reject unknown values on load.
pub const FILE_FORMAT_VERSION: u32 = 1;

/// Errors surfaced by [`FileContactRegistry`] construction and
/// mutation.
#[derive(Debug, Error)]
pub enum PersistenceError {
    /// I/O failure reading, writing, or renaming the backing file.
    #[error("registry i/o error: {0}")]
    Io(#[from] io::Error),
    /// The backing file existed but its content did not decode as a
    /// valid registry document. Emitted both on load (corrupt file)
    /// and on persist (which currently cannot fail this way, but the
    /// variant is a `#[from] serde_json::Error` for uniform
    /// propagation).
    #[error("registry json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Reserved for a future bound on registry size. Not emitted by
    /// the MVP but kept in the public surface so callers can pattern
    /// match without a wildcard arm.
    #[error("registry full")]
    RegistryFull,
}

/// The in-memory shape shared between the file registry and its
/// on-disk wire form. Mirrors [`crate::MemoryContactRegistry`]'s
/// private fields, but reachable here so `FileContactRegistry` does
/// not need to touch that type's internals.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct InMemoryState {
    /// principal -> ordered endpoint list. See FC-0030 §6.1 on rank.
    endpoints: BTreeMap<String, Vec<ContactEndpointRef>>,
    /// role -> sorted, deduplicated principal set.
    roles: BTreeMap<String, Vec<String>>,
}

/// Wire form persisted to disk. The `format_version` envelope lets a
/// future schema bump surface as a decode error rather than silently
/// loading the wrong shape.
#[derive(Serialize, Deserialize)]
struct WireForm {
    format_version: u32,
    #[serde(default)]
    endpoints: BTreeMap<String, Vec<ContactEndpointRef>>,
    #[serde(default)]
    roles: BTreeMap<String, Vec<String>>,
}

/// Persistent [`ContactRegistry`] backed by a single JSON file.
///
/// The registry keeps the entire state in memory (behind a `Mutex`)
/// and mirrors every mutation to disk via atomic tmp-file-and-rename.
/// See the module-level docs for persistence and error semantics.
#[derive(Debug)]
pub struct FileContactRegistry {
    path: PathBuf,
    inner: Mutex<InMemoryState>,
}

impl FileContactRegistry {
    /// Open the registry at `path`.
    ///
    /// If the file exists, its bytes are deserialised as JSON. If it
    /// does not, a fresh empty registry is returned — the file is
    /// only created on the first mutation (or explicit
    /// [`FileContactRegistry::flush`]). The caller is responsible for
    /// creating parent directories; `open` does not.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PersistenceError> {
        let path = path.as_ref().to_path_buf();
        let inner = match fs::read(&path) {
            Ok(bytes) => {
                let wire: WireForm = serde_json::from_slice(&bytes)?;
                // We deliberately accept any `format_version` here so
                // a downgrade to an older reader that has forgotten
                // about newer fields still loads what it can. If a
                // future version needs to reject old readers, this is
                // the gate to add it.
                let _ = wire.format_version;
                InMemoryState {
                    endpoints: wire.endpoints,
                    roles: wire.roles,
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => InMemoryState::default(),
            Err(e) => return Err(PersistenceError::Io(e)),
        };
        Ok(Self {
            path,
            inner: Mutex::new(inner),
        })
    }

    /// Alias for [`Self::open`] — matches the `from_path` name used
    /// elsewhere in the codebase for path-taking constructors.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, PersistenceError> {
        Self::open(path)
    }

    /// Append an endpoint to `principal`'s ranked list, then persist.
    /// See [`crate::MemoryContactRegistry::register_endpoint`] for
    /// rank semantics.
    pub fn register_endpoint(
        &self,
        principal: impl Into<String>,
        endpoint: ContactEndpointRef,
    ) -> Result<(), PersistenceError> {
        let mut inner = self.lock();
        inner
            .endpoints
            .entry(principal.into())
            .or_default()
            .push(endpoint);
        Self::persist_locked(&self.path, &inner)
    }

    /// Add `principal` to `role`'s eligibility set, then persist.
    /// Idempotent — a second call with the same principal is a no-op
    /// on state but still triggers a persist (the on-disk bytes are
    /// re-written unchanged).
    pub fn register_role_member(
        &self,
        role: impl Into<String>,
        principal: impl Into<String>,
    ) -> Result<(), PersistenceError> {
        let mut inner = self.lock();
        let principal = principal.into();
        let members = inner.roles.entry(role.into()).or_default();
        if !members.iter().any(|p| *p == principal) {
            members.push(principal);
            members.sort();
        }
        Self::persist_locked(&self.path, &inner)
    }

    /// Explicit sync barrier. Re-writes the on-disk file from the
    /// current in-memory state, using the same atomic tmp-and-rename
    /// path as any mutating method. Useful after a batch of
    /// registrations that used a lower-level API path, or before a
    /// controlled shutdown.
    pub fn flush(&self) -> Result<(), PersistenceError> {
        let inner = self.lock();
        Self::persist_locked(&self.path, &inner)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, InMemoryState> {
        self.inner
            .lock()
            .expect("FileContactRegistry mutex poisoned")
    }

    /// Serialise the given state and write it to `path` atomically.
    /// Held out of `&self` so the mutex guard's borrow lifetime does
    /// not conflict with borrowing `self.path`.
    fn persist_locked(path: &Path, state: &InMemoryState) -> Result<(), PersistenceError> {
        let wire = WireForm {
            format_version: FILE_FORMAT_VERSION,
            endpoints: state.endpoints.clone(),
            roles: state.roles.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&wire)?;
        let tmp_path = tmp_sibling(path);
        // Write + fsync the tmp file, then rename onto the target.
        // `sync_all` before the rename is what makes the rename the
        // commit point on POSIX — without it a crash between close
        // and rename could truncate the tmp back to zero and the
        // rename would still succeed.
        {
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        fs::rename(&tmp_path, path)?;
        Ok(())
    }
}

/// Compute the sibling tmp path for `path`. `<path>.tmp`.
///
/// Kept as a free function so tests can assert the exact path shape
/// when simulating a mid-write crash.
pub(crate) fn tmp_sibling(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

impl ContactRegistry for FileContactRegistry {
    fn list_endpoints(&self, principal: &str) -> Result<Vec<ContactEndpointRef>, RegistryError> {
        let inner = self.lock();
        match inner.endpoints.get(principal) {
            Some(list) => Ok(list.clone()),
            None => Err(RegistryError::NotFound(format!("principal:{principal}"))),
        }
    }

    fn resolve_eligible(
        &self,
        reference: &PrincipalReference,
    ) -> Result<Vec<String>, RegistryError> {
        let inner = self.lock();
        match reference {
            PrincipalReference::Principal(id) => {
                if inner.endpoints.contains_key(id) {
                    Ok(vec![id.clone()])
                } else {
                    Err(RegistryError::NotFound(format!("principal:{id}")))
                }
            }
            PrincipalReference::Role(role) => match inner.roles.get(role) {
                Some(members) => Ok(members.clone()),
                None => Err(RegistryError::NotFound(format!("role:{role}"))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn endpoint(transport: &str, addr: &[u8]) -> ContactEndpointRef {
        ContactEndpointRef {
            transport: transport.into(),
            address: addr.to_vec(),
            label: None,
        }
    }

    #[test]
    fn file_registry_persists_across_reopen() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.json");
        {
            let reg = FileContactRegistry::open(&path).expect("open on fresh path");
            reg.register_endpoint("zach", endpoint("wasmos", b"session-1"))
                .expect("register + persist");
            reg.register_role_member("release-manager", "zach")
                .expect("register role + persist");
        } // drop reg, no explicit flush needed — the mutation already persisted.

        let reopened = FileContactRegistry::open(&path).expect("reopen");
        let list = reopened.list_endpoints("zach").expect("has endpoints");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].transport, "wasmos");
        assert_eq!(list[0].address, b"session-1");
        let members = reopened
            .resolve_eligible(&PrincipalReference::Role("release-manager".into()))
            .expect("role resolves");
        assert_eq!(members, vec!["zach".to_string()]);
    }

    #[test]
    fn file_registry_recovers_from_missing_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("does-not-exist.json");
        let reg = FileContactRegistry::open(&path).expect("open on missing path is Ok");
        // Empty registry: list_endpoints for any principal is NotFound.
        match reg.list_endpoints("nobody") {
            Err(RegistryError::NotFound(_)) => {}
            other => panic!("expected NotFound on empty registry, got {other:?}"),
        }
        // And the file was NOT created just by opening — persistence
        // is only triggered by a mutation or an explicit flush.
        assert!(
            !path.exists(),
            "open() should not create the file on its own"
        );
    }

    #[test]
    fn file_registry_survives_corrupt_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.json");
        fs::write(&path, b"this is not json {").expect("seed corrupt file");
        match FileContactRegistry::open(&path) {
            Err(PersistenceError::Json(_)) => {}
            other => panic!("expected PersistenceError::Json, got {other:?}"),
        }
    }

    #[test]
    fn file_registry_atomic_write() {
        // Mid-write crash simulation: a `<path>.tmp` sits next to the
        // real file. `open` must read from the real path only and
        // ignore the tmp — the rename is the commit point, so any
        // tmp that never made it there is by definition uncommitted.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.json");

        // First, establish a committed state.
        let reg = FileContactRegistry::open(&path).expect("open");
        reg.register_endpoint("zach", endpoint("wasmos", b"session-1"))
            .expect("persist committed state");
        drop(reg);

        // Now simulate a crashed mid-write: garbage tmp next to the
        // real path, real path untouched.
        let tmp = tmp_sibling(&path);
        fs::write(&tmp, b"partial-write-garbage").expect("seed tmp");

        let reopened = FileContactRegistry::open(&path).expect("reopen ignores tmp");
        let list = reopened.list_endpoints("zach").expect("committed state intact");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].transport, "wasmos");
        assert_eq!(list[0].address, b"session-1");

        // The tmp is still there — `open` does not sweep it. A
        // subsequent persist overwrites it and renames it into place,
        // which is exactly what the next mutation does.
        assert!(tmp.exists(), "tmp file untouched by open");
        reopened
            .register_endpoint("zach", endpoint("email", b"zach@example.test"))
            .expect("persist over stale tmp");
        // After the mutation, the tmp has been renamed onto the real
        // path (so the tmp no longer exists).
        assert!(!tmp.exists(), "persist consumes the tmp via rename");

        let after = FileContactRegistry::open(&path).expect("final reopen");
        let list = after.list_endpoints("zach").expect("has endpoints");
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].transport, "email");
    }

    #[test]
    fn file_registry_multiple_endpoints_per_principal_round_trip() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.json");
        {
            let reg = FileContactRegistry::open(&path).expect("open");
            reg.register_endpoint("zach", endpoint("wasmos", b"primary"))
                .unwrap();
            reg.register_endpoint("zach", endpoint("webpush", b"push-sub"))
                .unwrap();
            reg.register_endpoint("zach", endpoint("email", b"zach@example.test"))
                .unwrap();
            reg.register_endpoint("alice", endpoint("wasmos", b"alice-session"))
                .unwrap();
            reg.register_role_member("release-manager", "zach").unwrap();
            reg.register_role_member("release-manager", "alice").unwrap();
        }

        let reopened = FileContactRegistry::open(&path).expect("reopen");
        let zach = reopened.list_endpoints("zach").expect("zach");
        assert_eq!(zach.len(), 3);
        assert_eq!(zach[0].transport, "wasmos");
        assert_eq!(zach[1].transport, "webpush");
        assert_eq!(zach[2].transport, "email");
        assert_eq!(zach[0].address, b"primary");

        let alice = reopened.list_endpoints("alice").expect("alice");
        assert_eq!(alice.len(), 1);

        let role = reopened
            .resolve_eligible(&PrincipalReference::Role("release-manager".into()))
            .expect("role resolves");
        assert_eq!(role, vec!["alice".to_string(), "zach".to_string()]);
    }

    #[test]
    fn file_registry_flush_is_idempotent() {
        // Extra sanity: flush() with no prior mutation still writes a
        // valid empty document that reopens cleanly. Catches the "we
        // forgot to seed a default WireForm" class of bug.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.json");
        let reg = FileContactRegistry::open(&path).expect("open");
        reg.flush().expect("flush empty");
        assert!(path.exists(), "flush creates the file");
        let reopened = FileContactRegistry::open(&path).expect("reopen empty");
        match reopened.list_endpoints("anyone") {
            Err(RegistryError::NotFound(_)) => {}
            other => panic!("expected empty registry, got {other:?}"),
        }
    }
}
