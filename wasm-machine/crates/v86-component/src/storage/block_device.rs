//! Block device trait — the runtime-facing interface.
//!
//! The emulator binds to this trait.  It does not know whether
//! bytes come from an immutable image, a writable overlay, a
//! committed snapshot, or a remote store.

use super::types::{Geometry, StorageError};

/// Runtime block device interface consumed by the emulator.
///
/// Implementations compose parent chains + overlays into a single
/// byte-addressable disk view.  The emulator calls read/write/flush
/// without knowing anything about storage internals.
pub trait BlockDevice: Send {
    /// Device geometry.
    fn geometry(&self) -> Geometry;

    /// Read `len` bytes starting at `offset`.
    fn read_at(&self, offset: u64, len: u32) -> Result<Vec<u8>, StorageError>;

    /// Write `data` starting at `offset`.
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), StorageError>;

    /// Flush dirty state to the overlay backing store.
    /// Does NOT create a snapshot — just ensures durability.
    fn flush(&mut self) -> Result<(), StorageError>;

    /// Whether this device is read-only.
    fn is_readonly(&self) -> bool {
        self.geometry().readonly
    }
}

/// A simple in-memory block device backed by a `Vec<u8>`.
/// Used for testing and as the simplest possible implementation.
pub struct MemoryBlockDevice {
    data: Vec<u8>,
    block_size: u32,
    readonly: bool,
}

impl MemoryBlockDevice {
    pub fn new(size: u64, block_size: u32) -> Self {
        Self {
            data: vec![0u8; size as usize],
            block_size,
            readonly: false,
        }
    }

    pub fn from_bytes(data: Vec<u8>, block_size: u32) -> Self {
        Self {
            data,
            block_size,
            readonly: false,
        }
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        self.readonly = readonly;
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }
}

impl BlockDevice for MemoryBlockDevice {
    fn geometry(&self) -> Geometry {
        Geometry {
            size_bytes: self.data.len() as u64,
            block_size: self.block_size,
            readonly: self.readonly,
        }
    }

    fn read_at(&self, offset: u64, len: u32) -> Result<Vec<u8>, StorageError> {
        let end = offset + len as u64;
        if end > self.data.len() as u64 {
            return Err(StorageError::OutOfBounds {
                offset,
                len,
                size: self.data.len() as u64,
            });
        }
        Ok(self.data[offset as usize..end as usize].to_vec())
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), StorageError> {
        if self.readonly {
            return Err(StorageError::ReadOnly);
        }
        let end = offset as usize + data.len();
        if end > self.data.len() {
            return Err(StorageError::OutOfBounds {
                offset,
                len: data.len() as u32,
                size: self.data.len() as u64,
            });
        }
        self.data[offset as usize..end].copy_from_slice(data);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StorageError> {
        Ok(())
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_device_read_write() {
        let mut dev = MemoryBlockDevice::new(1024, 512);
        dev.write_at(0, b"hello").unwrap();
        let data = dev.read_at(0, 5).unwrap();
        assert_eq!(&data, b"hello");
    }

    #[test]
    fn memory_device_out_of_bounds() {
        let dev = MemoryBlockDevice::new(1024, 512);
        assert!(dev.read_at(1000, 100).is_err());
    }

    #[test]
    fn memory_device_readonly() {
        let mut dev = MemoryBlockDevice::new(1024, 512);
        dev.set_readonly(true);
        assert!(dev.write_at(0, b"x").is_err());
        assert!(dev.is_readonly());
    }

    #[test]
    fn memory_device_geometry() {
        let dev = MemoryBlockDevice::new(2048, 512);
        let g = dev.geometry();
        assert_eq!(g.size_bytes, 2048);
        assert_eq!(g.block_size, 512);
        assert!(!g.readonly);
    }

    #[test]
    fn memory_device_from_bytes() {
        let data = vec![0xAA; 512];
        let dev = MemoryBlockDevice::from_bytes(data, 512);
        let read = dev.read_at(0, 512).unwrap();
        assert!(read.iter().all(|&b| b == 0xAA));
    }
}
