//! Overlay manager — lifecycle of overlays and snapshot commit.
//!
//! Creates writable overlays over immutable bases, commits them
//! to content-addressed snapshots, and provides overlay rotation
//! after commit.

use std::collections::BTreeMap;

use super::blob_store::{digest_of, BlobStore};
use super::types::*;

/// Manages overlay lifecycle: create, commit, discard.
pub struct OverlayManager {
    next_id: u64,
    /// Active overlay metadata (not the block device itself —
    /// that's held by the emulator).
    overlays: BTreeMap<OverlayId, OverlayState>,
}

impl OverlayManager {
    pub fn new() -> Self {
        Self {
            next_id: 0,
            overlays: BTreeMap::new(),
        }
    }

    /// Create a new overlay over a parent (image or snapshot).
    pub fn create_overlay(
        &mut self,
        parent_ref: &str,
        parent_kind: ObjectKind,
        size_bytes: u64,
        block_size: u32,
    ) -> OverlayId {
        self.next_id += 1;
        let id = format!("overlay-{:04}", self.next_id);
        self.overlays.insert(
            id.clone(),
            OverlayState {
                overlay_id: id.clone(),
                parent_ref: parent_ref.into(),
                parent_kind,
                size_bytes,
                block_size,
                dirty_chunk_count: 0,
                created_at: String::new(),
                metadata: BTreeMap::new(),
            },
        );
        id
    }

    /// Get overlay state.
    pub fn get_overlay(&self, id: &str) -> Option<&OverlayState> {
        self.overlays.get(id)
    }

    /// Commit an overlay's dirty chunks to a snapshot.
    ///
    /// Takes the dirty chunks from the overlay block device,
    /// stores them in the blob store, builds a snapshot manifest,
    /// and returns the snapshot ref.
    pub fn commit_overlay(
        &mut self,
        overlay_id: &str,
        dirty_chunks: BTreeMap<u64, Vec<u8>>,
        blob_store: &mut dyn BlobStore,
    ) -> Result<(DigestRef, StorageSnapshotManifest), StorageError> {
        let state = self.overlays.get(overlay_id).ok_or_else(|| {
            StorageError::NotFound {
                ref_id: overlay_id.into(),
            }
        })?;

        // Store each dirty chunk in the blob store
        let mut chunk_refs: Vec<(u64, DigestRef)> = Vec::new();
        for (idx, data) in &dirty_chunks {
            let digest = blob_store.put(data)?;
            chunk_refs.push((*idx, digest));
        }

        // Build a chunk index and store it
        let chunk_index = serde_json::to_vec(&chunk_refs).map_err(|e| {
            StorageError::InvalidManifest(e.to_string())
        })?;
        let delta_root = blob_store.put(&chunk_index)?;

        // Build snapshot manifest
        let manifest = StorageSnapshotManifest {
            schema_version: STORAGE_SCHEMA_VERSION,
            snapshot_ref: String::new(), // filled after content-addressing
            parent_ref: state.parent_ref.clone(),
            parent_kind: state.parent_kind,
            size_bytes: state.size_bytes,
            block_size: state.block_size,
            delta_root: delta_root.clone(),
            delta_chunk_count: dirty_chunks.len() as u64,
            created_at: String::new(),
            metadata: BTreeMap::new(),
        };

        // Content-address the manifest
        let manifest_json = manifest.to_json().map_err(|e| {
            StorageError::InvalidManifest(e.to_string())
        })?;
        let snapshot_ref = digest_of(manifest_json.as_bytes());

        let mut final_manifest = manifest;
        final_manifest.snapshot_ref = snapshot_ref.clone();

        // Store the manifest itself
        let final_json = final_manifest.to_json().map_err(|e| {
            StorageError::InvalidManifest(e.to_string())
        })?;
        blob_store.put(final_json.as_bytes())?;

        // Remove the overlay (it's now committed)
        self.overlays.remove(overlay_id);

        Ok((snapshot_ref, final_manifest))
    }

    /// Discard an overlay without committing.
    pub fn discard_overlay(&mut self, overlay_id: &str) -> Result<(), StorageError> {
        self.overlays
            .remove(overlay_id)
            .map(|_| ())
            .ok_or_else(|| StorageError::NotFound {
                ref_id: overlay_id.into(),
            })
    }
}

impl Default for OverlayManager {
    fn default() -> Self {
        Self::new()
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::blob_store::MemoryBlobStore;
    use super::*;

    #[test]
    fn create_and_get_overlay() {
        let mut mgr = OverlayManager::new();
        let id = mgr.create_overlay("sha256:base", ObjectKind::Image, 1024, 512);
        let state = mgr.get_overlay(&id).unwrap();
        assert_eq!(state.parent_ref, "sha256:base");
        assert_eq!(state.parent_kind, ObjectKind::Image);
    }

    #[test]
    fn commit_produces_snapshot_ref() {
        let mut mgr = OverlayManager::new();
        let mut store = MemoryBlobStore::new();
        let id = mgr.create_overlay("sha256:base", ObjectKind::Image, 1024, 256);

        let mut dirty = BTreeMap::new();
        dirty.insert(0, vec![0xAA; 256]);
        dirty.insert(2, vec![0xBB; 256]);

        let (snap_ref, manifest) = mgr.commit_overlay(&id, dirty, &mut store).unwrap();
        assert!(snap_ref.starts_with("sha256:"));
        assert_eq!(manifest.parent_ref, "sha256:base");
        assert_eq!(manifest.delta_chunk_count, 2);

        // Overlay is removed after commit
        assert!(mgr.get_overlay(&id).is_none());
    }

    #[test]
    fn commit_stores_chunks_in_blob_store() {
        let mut mgr = OverlayManager::new();
        let mut store = MemoryBlobStore::new();
        let id = mgr.create_overlay("sha256:base", ObjectKind::Image, 1024, 256);

        let mut dirty = BTreeMap::new();
        dirty.insert(0, vec![0xFF; 256]);

        let (_, _) = mgr.commit_overlay(&id, dirty, &mut store).unwrap();
        // Blob store should have: chunk blob + chunk index + manifest
        assert!(store.blob_count() >= 3);
    }

    #[test]
    fn discard_overlay() {
        let mut mgr = OverlayManager::new();
        let id = mgr.create_overlay("sha256:base", ObjectKind::Image, 1024, 256);
        mgr.discard_overlay(&id).unwrap();
        assert!(mgr.get_overlay(&id).is_none());
    }

    #[test]
    fn discard_nonexistent_fails() {
        let mut mgr = OverlayManager::new();
        assert!(mgr.discard_overlay("ghost").is_err());
    }

    #[test]
    fn snapshot_lineage() {
        let mut mgr = OverlayManager::new();
        let mut store = MemoryBlobStore::new();

        // First overlay on image
        let id1 = mgr.create_overlay("sha256:img", ObjectKind::Image, 1024, 256);
        let mut d1 = BTreeMap::new();
        d1.insert(0, vec![1; 256]);
        let (snap1, m1) = mgr.commit_overlay(&id1, d1, &mut store).unwrap();
        assert_eq!(m1.parent_kind, ObjectKind::Image);

        // Second overlay on first snapshot
        let id2 = mgr.create_overlay(&snap1, ObjectKind::Snapshot, 1024, 256);
        let mut d2 = BTreeMap::new();
        d2.insert(1, vec![2; 256]);
        let (_, m2) = mgr.commit_overlay(&id2, d2, &mut store).unwrap();
        assert_eq!(m2.parent_ref, snap1);
        assert_eq!(m2.parent_kind, ObjectKind::Snapshot);
    }
}
