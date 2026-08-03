//! Filesystem-backed snapshot store.
//!
//! Layout:
//!
//! ```text
//! <root>/
//!     <snapshot-key-hex>.json     — one snapshot per key
//! ```
//!
//! Writes go through a temp-file-then-rename so a concurrent
//! reader never observes a torn JSON blob.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::SnapshotError;
use crate::key::SnapshotKey;
use crate::store::SnapshotStore;
use crate::types::Snapshot;

pub struct FsSnapshotStore {
    root: PathBuf,
}

impl FsSnapshotStore {
    /// Open a snapshot store rooted at `root`. Creates the root
    /// if absent.
    ///
    /// # Errors
    ///
    /// Filesystem errors during directory creation surface as
    /// [`SnapshotError::Io`].
    pub fn open(root: impl AsRef<Path>) -> Result<Self, SnapshotError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn path_for(&self, key: &SnapshotKey) -> PathBuf {
        self.root.join(format!("{}.json", key.as_hex()))
    }
}

impl SnapshotStore for FsSnapshotStore {
    fn get(&self, key: &SnapshotKey) -> Result<Option<Snapshot>, SnapshotError> {
        let path = self.path_for(key);
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(SnapshotError::from(e)),
        };
        let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
        if snapshot.schema_version != Snapshot::CURRENT_SCHEMA_VERSION {
            // Silently miss on schema mismatch — the layer above
            // rebuilds. Deleting the stale file avoids future
            // re-reads of the same bad state.
            let _ = fs::remove_file(&path);
            return Ok(None);
        }
        Ok(Some(snapshot))
    }

    fn put(&self, key: &SnapshotKey, snapshot: &Snapshot) -> Result<(), SnapshotError> {
        let final_path = self.path_for(key);
        let temp_path = self.root.join(format!(".tmp-{}", std::process::id()));

        let bytes = serde_json::to_vec(snapshot)?;
        {
            let mut f = fs::File::create(&temp_path)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        fs::rename(&temp_path, &final_path)?;
        Ok(())
    }

    fn delete(&self, key: &SnapshotKey) -> Result<(), SnapshotError> {
        match fs::remove_file(self.path_for(key)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SnapshotError::from(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_snapshot() -> Snapshot {
        let mut s = Snapshot::new(br#"{"target":{"digest":"blake3:aa"}}"#.to_vec());
        s.verified_kid = Some("primary".into());
        s.digest_closure = vec!["blake3:aa".into()];
        s.extensions.insert("test:v1".into(), b"payload".to_vec());
        s
    }

    #[test]
    fn put_then_get_roundtrip() {
        let dir = TempDir::new().unwrap();
        let store = FsSnapshotStore::open(dir.path()).unwrap();
        let snapshot = sample_snapshot();
        let key = SnapshotKey::from_manifest_bytes(&snapshot.manifest_bytes);

        store.put(&key, &snapshot).unwrap();
        let got = store.get(&key).unwrap().expect("expected hit");
        assert_eq!(got, snapshot);
    }

    #[test]
    fn get_miss_is_none() {
        let dir = TempDir::new().unwrap();
        let store = FsSnapshotStore::open(dir.path()).unwrap();
        let key = SnapshotKey::from_manifest_bytes(b"never stored");
        assert!(store.get(&key).unwrap().is_none());
    }

    #[test]
    fn delete_then_get_none() {
        let dir = TempDir::new().unwrap();
        let store = FsSnapshotStore::open(dir.path()).unwrap();
        let snapshot = sample_snapshot();
        let key = SnapshotKey::from_manifest_bytes(&snapshot.manifest_bytes);

        store.put(&key, &snapshot).unwrap();
        store.delete(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
    }

    #[test]
    fn delete_of_missing_is_noop() {
        let dir = TempDir::new().unwrap();
        let store = FsSnapshotStore::open(dir.path()).unwrap();
        let key = SnapshotKey::from_manifest_bytes(b"absent");
        store.delete(&key).unwrap();
    }

    #[test]
    fn schema_mismatch_reports_miss() {
        let dir = TempDir::new().unwrap();
        let store = FsSnapshotStore::open(dir.path()).unwrap();
        let key = SnapshotKey::from_manifest_bytes(b"any");

        // Write a snapshot with a wrong schema_version directly.
        let bad = serde_json::json!({
            "schema_version": 9999,
            "manifest_bytes": [],
            "verified_kid": null,
            "digest_closure": [],
            "extensions": {}
        });
        fs::write(store.path_for(&key), serde_json::to_vec(&bad).unwrap()).unwrap();

        assert!(store.get(&key).unwrap().is_none());
        // The stale file should have been cleaned up.
        assert!(!store.path_for(&key).exists());
    }
}
