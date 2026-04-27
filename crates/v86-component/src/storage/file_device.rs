//! S1.1 — File-backed block device.
//!
//! A BlockDevice backed by a file on disk. Supports:
//! - Read-only mode (for base images / ro volumes)
//! - Read-write mode (for persistent rw volumes)
//! - As parent for OverlayBlockDevice (cow mode)

use super::block_device::BlockDevice;
use super::types::{Geometry, StorageError};
use std::path::{Path, PathBuf};

/// File-backed block device.
pub struct FileBlockDevice {
    data: Vec<u8>,
    path: PathBuf,
    block_size: u32,
    readonly: bool,
    dirty: bool,
    /// Kept open for write-through to WASI filesystem (SAB visibility).
    backing_file: Option<std::fs::File>,
}

impl FileBlockDevice {
    /// Open or create a file-backed block device.
    ///
    /// If the file exists, it is loaded into memory.
    /// If it doesn't exist, a zero-filled device of `size_bytes` is created.
    pub fn open(path: &Path, size_bytes: u64, block_size: u32, readonly: bool) -> Result<Self, StorageError> {
        let data = if path.exists() {
            std::fs::read(path).map_err(|e| StorageError::Io(
                format!("read {}: {}", path.display(), e),
            ))?
        } else if !readonly {
            // Create zero-filled file
            let data = vec![0u8; size_bytes as usize];
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(path, &data).map_err(|e| StorageError::Io(
                format!("create {}: {}", path.display(), e),
            ))?;
            data
        } else {
            return Err(StorageError::NotFound {
                ref_id: format!("ro volume not found: {}", path.display()),
            });
        };

        // Keep a write handle open for write-through to WASI filesystem.
        let backing_file = if !readonly {
            match std::fs::OpenOptions::new().read(true).write(true).open(path) {
                Ok(f) => {
                    eprintln!("v86 file-device: write-through handle opened for {}", path.display());
                    Some(f)
                }
                Err(e) => {
                    eprintln!("v86 file-device: write-through unavailable for {}: {}", path.display(), e);
                    None
                }
            }
        } else {
            None
        };

        Ok(Self {
            data,
            path: path.to_path_buf(),
            block_size,
            readonly,
            dirty: false,
            backing_file,
        })
    }

    /// Create a new file-backed device with given initial data.
    pub fn create(path: &Path, data: Vec<u8>, block_size: u32, readonly: bool) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, &data).map_err(|e| StorageError::Io(
            format!("write {}: {}", path.display(), e),
        ))?;
        let backing_file = if !readonly {
            std::fs::OpenOptions::new().read(true).write(true).open(path).ok()
        } else {
            None
        };
        Ok(Self {
            data,
            path: path.to_path_buf(),
            block_size,
            readonly,
            dirty: false,
            backing_file,
        })
    }

    /// Get the backing file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the device has unflushed writes.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Get raw data reference (for overlay parent access).
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for FileBlockDevice {
    fn drop(&mut self) {
        // Auto-flush on drop — ensures writes are persisted when
        // the session terminates, even without explicit FLUSH CACHE.
        if self.dirty && !self.readonly {
            eprintln!("v86 file-device: auto-flush on drop ({} bytes)", self.data.len());
            let _ = std::fs::write(&self.path, &self.data);
        }
    }
}

impl BlockDevice for FileBlockDevice {
    fn geometry(&self) -> Geometry {
        Geometry {
            size_bytes: self.data.len() as u64,
            block_size: self.block_size,
            readonly: self.readonly,
        }
    }

    fn read_at(&self, offset: u64, len: u32) -> Result<Vec<u8>, StorageError> {
        let start = offset as usize;
        let end = start + len as usize;
        if end > self.data.len() {
            return Err(StorageError::Io(
                format!("read past end: offset={} len={} size={}", offset, len, self.data.len()),
            ));
        }
        Ok(self.data[start..end].to_vec())
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), StorageError> {
        static CALL_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let cc = CALL_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if cc < 5 {
            eprintln!("v86 file-device: >>> write_at CALLED offset={} len={} call#{}", offset, data.len(), cc);
        }
        if self.readonly {
            return Err(StorageError::ReadOnly);
        }
        let start = offset as usize;
        let end = start + data.len();
        if end > self.data.len() {
            return Err(StorageError::Io(
                format!("write past end: offset={} len={} size={}", offset, data.len(), self.data.len()),
            ));
        }
        self.data[start..end].copy_from_slice(data);

        // Write-through to the backing WASI file so SharedArrayBuffer
        // sees the update from the main thread.
        static WT_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let wc = WT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(ref mut f) = self.backing_file {
            use std::io::{Seek, SeekFrom, Write};
            match f.seek(SeekFrom::Start(offset)) {
                Ok(pos) => {
                    match f.write_all(data) {
                        Ok(()) => {
                            if wc < 3 {
                                eprintln!("v86 file-device: write-through OK offset={} len={} seeked_to={}", offset, data.len(), pos);
                            }
                        }
                        Err(e) => eprintln!("v86 file-device: write_all failed: {}", e),
                    }
                }
                Err(e) => eprintln!("v86 file-device: seek failed: {}", e),
            }
        } else if wc < 3 {
            eprintln!("v86 file-device: no backing file for write-through");
        }

        self.dirty = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StorageError> {
        if self.dirty && !self.readonly {
            eprintln!(
                "v86 file-device: flushing {} ({} bytes) to {}",
                if self.dirty { "dirty" } else { "clean" },
                self.data.len(),
                self.path.display(),
            );
            std::fs::write(&self.path, &self.data).map_err(|e| StorageError::Io(
                format!("flush {}: {}", self.path.display(), e),
            ))?;
            self.dirty = false;
        }
        Ok(())
    }
}

// ----------------------------------------------------------------
// Volume realization
// ----------------------------------------------------------------

use crate::volume::{VolumeManifest, AttachMode};

/// Volume store directory.
pub fn volume_store_dir() -> PathBuf {
    std::env::var("V86_VOLUME_STORE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/.wasmmachine/volumes"))
}

/// Realize a volume manifest as a BlockDevice.
///
/// Returns a boxed BlockDevice ready for IDE attachment.
pub fn realize_volume(
    manifest: &VolumeManifest,
    mode: AttachMode,
) -> Result<Box<dyn BlockDevice>, StorageError> {
    let store = volume_store_dir();
    let _ = std::fs::create_dir_all(&store);

    // Determine backing file path
    let backing_path = if !manifest.data_path.is_empty() {
        PathBuf::from(&manifest.data_path)
    } else {
        store.join(format!("{}.img", manifest.id))
    };

    match mode {
        AttachMode::ReadOnly => {
            let dev = FileBlockDevice::open(&backing_path, manifest.size_bytes, 512, true)?;
            Ok(Box::new(dev))
        }
        AttachMode::ReadWrite => {
            let dev = FileBlockDevice::open(&backing_path, manifest.size_bytes, 512, false)?;
            Ok(Box::new(dev))
        }
        AttachMode::CopyOnWrite => {
            // Create a readonly base + writable overlay
            let base = FileBlockDevice::open(&backing_path, manifest.size_bytes, 512, true)?;
            let overlay = super::overlay::OverlayBlockDevice::new(Box::new(base));
            Ok(Box::new(overlay))
        }
    }
}

/// Discard (reset) a cow overlay by re-realizing from the base.
/// For rw volumes, flush to disk (persist).
/// For ro volumes, no-op.
pub fn reset_volume(
    manifest: &VolumeManifest,
    mode: AttachMode,
    device: &mut dyn BlockDevice,
) -> Result<(), StorageError> {
    match mode {
        AttachMode::ReadOnly => Ok(()), // nothing to do
        AttachMode::ReadWrite => device.flush(), // persist
        AttachMode::CopyOnWrite => Ok(()), // caller should re-realize
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_device_create_and_read() {
        let tmp = std::env::temp_dir().join("v86-test-fbd.img");
        let _ = std::fs::remove_file(&tmp);

        let dev = FileBlockDevice::open(&tmp, 4096, 512, false).unwrap();
        assert_eq!(dev.geometry().size_bytes, 4096);
        assert!(!dev.geometry().readonly);

        let data = dev.read_at(0, 512).unwrap();
        assert_eq!(data.len(), 512);
        assert!(data.iter().all(|&b| b == 0));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn file_device_write_and_flush() {
        let tmp = std::env::temp_dir().join("v86-test-fbd-write.img");
        let _ = std::fs::remove_file(&tmp);

        let mut dev = FileBlockDevice::open(&tmp, 1024, 512, false).unwrap();
        dev.write_at(0, b"hello").unwrap();
        assert!(dev.is_dirty());

        dev.flush().unwrap();
        assert!(!dev.is_dirty());

        // Verify persisted
        let reloaded = std::fs::read(&tmp).unwrap();
        assert_eq!(&reloaded[..5], b"hello");

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn file_device_readonly_rejects_write() {
        let tmp = std::env::temp_dir().join("v86-test-fbd-ro.img");
        std::fs::write(&tmp, vec![0u8; 512]).unwrap();

        let mut dev = FileBlockDevice::open(&tmp, 512, 512, true).unwrap();
        assert!(dev.geometry().readonly);
        assert!(dev.write_at(0, b"x").is_err());

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn realize_rw_volume() {
        let tmp = std::env::temp_dir().join("v86-test-realize-rw.img");
        let _ = std::fs::remove_file(&tmp);

        let manifest = crate::volume::VolumeManifest {
            schema_version: 1,
            id: "test-vol".into(),
            name: "test".into(),
            kind: crate::volume::VolumeKind::Block,
            format: crate::volume::VolumeFormat::Raw,
            default_mode: AttachMode::ReadWrite,
            size_bytes: 2048,
            parent: None,
            digest: None,
            data_path: tmp.to_string_lossy().into(),
            created_at: String::new(),
            metadata: std::collections::BTreeMap::new(),
        };

        let mut dev = realize_volume(&manifest, AttachMode::ReadWrite).unwrap();
        assert_eq!(dev.geometry().size_bytes, 2048);
        assert!(!dev.geometry().readonly);

        // Write and flush
        dev.write_at(100, b"persistent").unwrap();
        dev.flush().unwrap();

        // Re-open and verify
        let dev2 = realize_volume(&manifest, AttachMode::ReadWrite).unwrap();
        let data = dev2.read_at(100, 10).unwrap();
        assert_eq!(&data, b"persistent");

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn realize_cow_volume_discards_on_reopen() {
        let tmp = std::env::temp_dir().join("v86-test-realize-cow.img");
        // Create base with known content
        std::fs::write(&tmp, vec![0xAA; 1024]).unwrap();

        let manifest = crate::volume::VolumeManifest {
            schema_version: 1,
            id: "test-cow".into(),
            name: "test-cow".into(),
            kind: crate::volume::VolumeKind::Block,
            format: crate::volume::VolumeFormat::Raw,
            default_mode: AttachMode::CopyOnWrite,
            size_bytes: 1024,
            parent: None,
            digest: None,
            data_path: tmp.to_string_lossy().into(),
            created_at: String::new(),
            metadata: std::collections::BTreeMap::new(),
        };

        // Write via cow overlay
        let mut dev = realize_volume(&manifest, AttachMode::CopyOnWrite).unwrap();
        dev.write_at(0, b"overlay-data").unwrap();
        let read = dev.read_at(0, 12).unwrap();
        assert_eq!(&read, b"overlay-data");

        // Re-realize (simulates reset) — overlay discarded
        let dev2 = realize_volume(&manifest, AttachMode::CopyOnWrite).unwrap();
        let read2 = dev2.read_at(0, 12).unwrap();
        // Should be back to original 0xAA base
        assert_eq!(read2, vec![0xAA; 12]);

        let _ = std::fs::remove_file(&tmp);
    }
}
