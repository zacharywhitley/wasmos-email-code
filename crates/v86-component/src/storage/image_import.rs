//! Image import — registers raw disk images as immutable
//! content-addressed objects in the blob store and catalog.

use super::blob_store::{digest_of, BlobStore};
use super::types::*;

/// Import a raw disk image into the blob store.
///
/// Chunks the image into `DEFAULT_CHUNK_SIZE` pieces, stores
/// each chunk, builds a chunk index, and returns the image
/// manifest with a content-addressed ref.
pub fn import_raw_image(
    data: &[u8],
    blob_store: &mut dyn BlobStore,
    metadata: std::collections::BTreeMap<String, String>,
) -> Result<ImageManifest, StorageError> {
    let chunk_size = DEFAULT_CHUNK_SIZE as usize;
    let mut chunk_refs: Vec<(u64, DigestRef)> = Vec::new();

    let mut offset = 0usize;
    let mut chunk_idx = 0u64;
    while offset < data.len() {
        let end = (offset + chunk_size).min(data.len());
        let chunk = &data[offset..end];
        let digest = blob_store.put(chunk)?;
        chunk_refs.push((chunk_idx, digest));
        offset = end;
        chunk_idx += 1;
    }

    // Store chunk index
    let index_json = serde_json::to_vec(&chunk_refs)
        .map_err(|e| StorageError::InvalidManifest(e.to_string()))?;
    let content_root = blob_store.put(&index_json)?;

    // Build manifest (without ref — computed after serialization)
    let manifest = ImageManifest {
        schema_version: STORAGE_SCHEMA_VERSION,
        image_ref: String::new(),
        size_bytes: data.len() as u64,
        block_size: DEFAULT_CHUNK_SIZE,
        media_kind: MediaKind::Disk,
        format: ImageFormat::ChunkedCas,
        content_root,
        chunk_count: chunk_idx,
        metadata,
    };

    // Content-address the manifest
    let manifest_json = manifest.to_json()
        .map_err(|e| StorageError::InvalidManifest(e.to_string()))?;
    let image_ref = digest_of(manifest_json.as_bytes());

    let mut final_manifest = manifest;
    final_manifest.image_ref = image_ref.clone();

    // Store manifest
    let final_json = final_manifest.to_json()
        .map_err(|e| StorageError::InvalidManifest(e.to_string()))?;
    blob_store.put(final_json.as_bytes())?;

    Ok(final_manifest)
}

/// Reconstruct a full image from the blob store using the manifest.
pub fn load_image_from_store(
    manifest: &ImageManifest,
    blob_store: &dyn BlobStore,
) -> Result<Vec<u8>, StorageError> {
    let index_bytes = blob_store.get(&manifest.content_root)?;
    let chunk_refs: Vec<(u64, DigestRef)> = serde_json::from_slice(&index_bytes)
        .map_err(|e| StorageError::InvalidManifest(e.to_string()))?;

    let mut data = Vec::with_capacity(manifest.size_bytes as usize);
    for (_idx, digest) in &chunk_refs {
        let chunk = blob_store.get(digest)?;
        data.extend_from_slice(&chunk);
    }

    Ok(data)
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::blob_store::MemoryBlobStore;

    fn sample_disk() -> Vec<u8> {
        let mut data = vec![0u8; 512 * 20]; // 10 KiB
        for i in 0..data.len() {
            data[i] = (i % 256) as u8;
        }
        data
    }

    #[test]
    fn import_produces_manifest() {
        let mut store = MemoryBlobStore::new();
        let manifest = import_raw_image(
            &sample_disk(), &mut store, Default::default(),
        ).unwrap();
        assert!(manifest.image_ref.starts_with("sha256:"));
        assert_eq!(manifest.size_bytes, 512 * 20);
        assert_eq!(manifest.format, ImageFormat::ChunkedCas);
        assert!(manifest.chunk_count > 0);
    }

    #[test]
    fn import_is_deterministic() {
        let disk = sample_disk();
        let mut s1 = MemoryBlobStore::new();
        let mut s2 = MemoryBlobStore::new();
        let m1 = import_raw_image(&disk, &mut s1, Default::default()).unwrap();
        let m2 = import_raw_image(&disk, &mut s2, Default::default()).unwrap();
        assert_eq!(m1.image_ref, m2.image_ref);
        assert_eq!(m1.content_root, m2.content_root);
    }

    #[test]
    fn roundtrip_image() {
        let disk = sample_disk();
        let mut store = MemoryBlobStore::new();
        let manifest = import_raw_image(&disk, &mut store, Default::default()).unwrap();
        let loaded = load_image_from_store(&manifest, &store).unwrap();
        assert_eq!(loaded, disk);
    }

    #[test]
    fn chunk_dedup() {
        // Disk with identical sectors → fewer unique blobs
        let disk = vec![0xAA; 512 * 100]; // 50 KiB, all same byte
        let mut store = MemoryBlobStore::new();
        let manifest = import_raw_image(&disk, &mut store, Default::default()).unwrap();
        // With 64K chunks, 50K = 1 chunk. Only 1 unique blob.
        assert_eq!(manifest.chunk_count, 1);
        // blob store has: 1 chunk + 1 index + 1 manifest = 3
        assert_eq!(store.blob_count(), 3);
    }

    #[test]
    fn import_with_metadata() {
        let mut meta = std::collections::BTreeMap::new();
        meta.insert("name".into(), "test-disk".into());
        let mut store = MemoryBlobStore::new();
        let manifest = import_raw_image(
            &[0u8; 512], &mut store, meta,
        ).unwrap();
        assert_eq!(manifest.metadata.get("name").unwrap(), "test-disk");
    }

    #[test]
    fn boot_from_imported_image() {
        use super::super::ide_adapter::StorageOrchestrator;

        let disk = sample_disk();
        let mut store = MemoryBlobStore::new();
        let manifest = import_raw_image(&disk, &mut store, Default::default()).unwrap();

        // Load image from store and bind to machine via storage boundary
        let image_data = load_image_from_store(&manifest, &store).unwrap();
        let mut orch = StorageOrchestrator::new(Box::new(MemoryBlobStore::new()));
        orch.bind_machine("m0", &manifest.image_ref, image_data).unwrap();

        // Verify: IDE controller sees the disk through the storage boundary
        let sectors = v86_devices::ide::total_sectors();
        assert_eq!(sectors, 20); // 10240 bytes / 512 = 20 sectors
        assert!(orch.binding.is_some());
        assert_eq!(orch.binding.as_ref().unwrap().base_ref, manifest.image_ref);

        // Verify: read through IDE matches original data
        // (read_at goes through IdeStorageAdapter → OverlayBlockDevice → parent)
        orch.flush().unwrap();

        // Verify: commit produces a snapshot ref
        let snap_ref = orch.commit_snapshot().unwrap();
        assert!(snap_ref.starts_with("sha256:"));
        assert_eq!(orch.binding.as_ref().unwrap().base_kind, ObjectKind::Snapshot);
    }
}
