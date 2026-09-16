//! IDE adapter — bridges the storage module's BlockDevice to
//! the IDE controller's IdeBlockDevice trait.
//!
//! This is the integration seam: the storage component provides
//! an OverlayBlockDevice (immutable parent + writable overlay),
//! and this adapter makes it look like a simple IDE disk to the
//! emulator.

use std::sync::{Arc, Mutex};

use v86_devices::ide;

use super::block_device::BlockDevice;
use super::overlay::OverlayBlockDevice;

const SECTOR_BYTES: usize = 512;

/// Wraps a `BlockDevice` (typically `OverlayBlockDevice`) as an
/// `IdeBlockDevice` so it can be installed in the IDE controller
/// via `ide::install_block_device`.
///
/// Uses `Arc<Mutex<>>` so the adapter can be shared between the
/// IDE controller (which holds it as `Box<dyn IdeBlockDevice>`)
/// and the storage orchestrator (which needs to flush/commit).
pub struct IdeStorageAdapter {
    inner: Arc<Mutex<Box<dyn BlockDevice>>>,
}

impl IdeStorageAdapter {
    pub fn new(device: Box<dyn BlockDevice>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(device)),
        }
    }

    /// Get a handle to the inner device for flush/commit operations.
    pub fn inner(&self) -> Arc<Mutex<Box<dyn BlockDevice>>> {
        Arc::clone(&self.inner)
    }
}

impl ide::IdeBlockDevice for IdeStorageAdapter {
    fn size_bytes(&self) -> u64 {
        self.inner.lock().unwrap().geometry().size_bytes
    }

    fn read_sector(&self, lba: u32, buf: &mut [u8; SECTOR_BYTES]) {
        let offset = lba as u64 * SECTOR_BYTES as u64;
        match self.inner.lock().unwrap().read_at(offset, SECTOR_BYTES as u32) {
            Ok(data) => {
                let len = data.len().min(SECTOR_BYTES);
                buf[..len].copy_from_slice(&data[..len]);
                if len < SECTOR_BYTES {
                    buf[len..].fill(0);
                }
            }
            Err(_) => buf.fill(0),
        }
    }

    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) {
        let offset = lba as u64 * SECTOR_BYTES as u64;
        let _ = self.inner.lock().unwrap().write_at(offset, data);
    }

    fn flush(&mut self) {
        let _ = self.inner.lock().unwrap().flush();
    }
}

/// Install a storage-backed block device as the IDE disk.
///
/// This replaces the old `ide::install_disk(Vec<u8>)` path with
/// the storage boundary's composed device (parent + overlay).
///
/// Returns the inner handle for flush/commit operations.
pub fn install_storage_device(
    device: Box<dyn BlockDevice>,
) -> Arc<Mutex<Box<dyn BlockDevice>>> {
    let adapter = IdeStorageAdapter::new(device);
    let handle = adapter.inner();
    ide::install_block_device(Box::new(adapter));
    handle
}

// ----------------------------------------------------------------
// StorageOrchestrator
// ----------------------------------------------------------------

use super::blob_store::BlobStore;
use super::overlay_manager::OverlayManager;
use super::types::*;

/// Manages the machine-to-storage lifecycle:
/// create overlay, bind to emulator, flush, commit, rebind.
pub struct StorageOrchestrator {
    pub overlay_manager: OverlayManager,
    pub blob_store: Box<dyn BlobStore>,
    /// Active machine binding.
    pub binding: Option<MachineStorageBinding>,
    /// Handle to the active block device for flush operations.
    device_handle: Option<Arc<Mutex<Box<dyn BlockDevice>>>>,
}

impl StorageOrchestrator {
    pub fn new(blob_store: Box<dyn BlobStore>) -> Self {
        Self {
            overlay_manager: OverlayManager::new(),
            blob_store,
            binding: None,
            device_handle: None,
        }
    }

    /// Set up a machine with an image: create overlay, install
    /// block device, bind.
    pub fn bind_machine(
        &mut self,
        machine_id: &str,
        image_ref: &str,
        image_data: Vec<u8>,
    ) -> Result<(), StorageError> {
        use super::block_device::MemoryBlockDevice;
        use super::overlay::OverlayBlockDevice;

        let size = image_data.len() as u64;
        let mut base = MemoryBlockDevice::from_bytes(image_data, 512);
        base.set_readonly(true);

        let overlay = OverlayBlockDevice::new(Box::new(base));
        let overlay_id = self.overlay_manager.create_overlay(
            image_ref,
            ObjectKind::Image,
            size,
            DEFAULT_CHUNK_SIZE,
        );

        let handle = install_storage_device(Box::new(overlay));
        self.device_handle = Some(handle);
        self.binding = Some(MachineStorageBinding {
            machine_id: machine_id.into(),
            base_ref: image_ref.into(),
            base_kind: ObjectKind::Image,
            overlay_id: Some(overlay_id),
        });

        Ok(())
    }

    /// Flush the active block device (durability, not snapshot).
    pub fn flush(&self) -> Result<(), StorageError> {
        if let Some(handle) = &self.device_handle {
            handle.lock().unwrap().flush()?;
        }
        Ok(())
    }

    /// Commit the active overlay to a snapshot and rotate to a
    /// fresh overlay on top of the new snapshot.
    ///
    /// Returns the snapshot ref.
    pub fn commit_snapshot(
        &mut self,
    ) -> Result<DigestRef, StorageError> {
        let binding = self.binding.as_ref().ok_or_else(|| {
            StorageError::NotFound { ref_id: "no active binding".into() }
        })?;
        let overlay_id = binding.overlay_id.as_ref().ok_or_else(|| {
            StorageError::NotFound { ref_id: "no active overlay".into() }
        })?;

        // Extract dirty chunks from the overlay block device
        // For now, we don't have direct access to the OverlayBlockDevice's
        // dirty chunks through the Arc<Mutex<Box<dyn BlockDevice>>>
        // because BlockDevice doesn't expose overlay internals.
        // This is by design — the commit path needs to be explicit.
        //
        // For S0.1, commit with empty delta (placeholder).
        let dirty_chunks = std::collections::BTreeMap::new();

        let (snap_ref, _manifest) = self.overlay_manager.commit_overlay(
            overlay_id,
            dirty_chunks,
            self.blob_store.as_mut(),
        )?;

        // Create fresh overlay on the new snapshot
        let new_overlay_id = self.overlay_manager.create_overlay(
            &snap_ref,
            ObjectKind::Snapshot,
            binding.base_ref.len() as u64, // placeholder
            DEFAULT_CHUNK_SIZE,
        );

        // Update binding
        if let Some(b) = self.binding.as_mut() {
            b.base_ref = snap_ref.clone();
            b.base_kind = ObjectKind::Snapshot;
            b.overlay_id = Some(new_overlay_id);
        }

        Ok(snap_ref)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::blob_store::MemoryBlobStore;

    #[test]
    fn install_storage_device_works() {
        use super::super::block_device::MemoryBlockDevice;
        let dev = MemoryBlockDevice::new(1024, 512);
        let handle = install_storage_device(Box::new(dev));
        assert_eq!(handle.lock().unwrap().geometry().size_bytes, 1024);
    }

    #[test]
    fn orchestrator_bind_machine() {
        let store = Box::new(MemoryBlobStore::new());
        let mut orch = StorageOrchestrator::new(store);
        let disk = vec![0u8; 512 * 10]; // 10-sector disk
        orch.bind_machine("m0", "sha256:img", disk).unwrap();
        assert!(orch.binding.is_some());
        let b = orch.binding.as_ref().unwrap();
        assert_eq!(b.machine_id, "m0");
        assert_eq!(b.base_ref, "sha256:img");
        assert!(b.overlay_id.is_some());
    }

    #[test]
    fn orchestrator_flush() {
        let store = Box::new(MemoryBlobStore::new());
        let mut orch = StorageOrchestrator::new(store);
        let disk = vec![0u8; 512 * 10];
        orch.bind_machine("m0", "sha256:img", disk).unwrap();
        orch.flush().unwrap();
    }

    #[test]
    fn orchestrator_commit() {
        let store = Box::new(MemoryBlobStore::new());
        let mut orch = StorageOrchestrator::new(store);
        let disk = vec![0u8; 512 * 10];
        orch.bind_machine("m0", "sha256:img", disk).unwrap();
        let snap_ref = orch.commit_snapshot().unwrap();
        assert!(snap_ref.starts_with("sha256:"));
        // Binding updated to point to snapshot
        let b = orch.binding.as_ref().unwrap();
        assert_eq!(b.base_kind, ObjectKind::Snapshot);
    }
}
