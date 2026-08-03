//! In-process snapshot store. Primarily for tests and short-lived
//! embedders. Clones on read and write so callers cannot mutate
//! the stored state.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::error::SnapshotError;
use crate::key::SnapshotKey;
use crate::store::SnapshotStore;
use crate::types::Snapshot;

pub struct MemorySnapshotStore {
    entries: RwLock<HashMap<String, Snapshot>>,
}

impl MemorySnapshotStore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
        }
    }
}

impl Default for MemorySnapshotStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotStore for MemorySnapshotStore {
    fn get(&self, key: &SnapshotKey) -> Result<Option<Snapshot>, SnapshotError> {
        let r = self
            .entries
            .read()
            .map_err(|e| SnapshotError::Io(std::io::Error::other(format!("lock poisoned: {e}"))))?;
        Ok(r.get(key.as_hex()).cloned())
    }

    fn put(&self, key: &SnapshotKey, snapshot: &Snapshot) -> Result<(), SnapshotError> {
        let mut w = self
            .entries
            .write()
            .map_err(|e| SnapshotError::Io(std::io::Error::other(format!("lock poisoned: {e}"))))?;
        w.insert(key.as_hex().to_string(), snapshot.clone());
        Ok(())
    }

    fn delete(&self, key: &SnapshotKey) -> Result<(), SnapshotError> {
        let mut w = self
            .entries
            .write()
            .map_err(|e| SnapshotError::Io(std::io::Error::other(format!("lock poisoned: {e}"))))?;
        w.remove(key.as_hex());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let store = MemorySnapshotStore::new();
        let snapshot = Snapshot::new(b"manifest".to_vec());
        let key = SnapshotKey::from_manifest_bytes(&snapshot.manifest_bytes);
        store.put(&key, &snapshot).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap(), snapshot);
        store.delete(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
    }
}
