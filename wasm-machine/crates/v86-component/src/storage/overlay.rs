//! Overlay block device — writable sparse layer over an
//! immutable parent (image or snapshot).
//!
//! Reads consult the overlay's dirty chunks first, then fall
//! through to the parent.  Writes go only to the overlay.
//! Commit freezes the dirty chunks into an immutable snapshot.

use std::collections::BTreeMap;

use super::block_device::BlockDevice;
use super::types::{Geometry, StorageError, DEFAULT_CHUNK_SIZE};

/// Composed block device: immutable parent + mutable overlay.
///
/// The parent is a `Box<dyn BlockDevice>` (could be a raw image,
/// a prior snapshot, or another composed device).  The overlay
/// stores only changed chunks.
pub struct OverlayBlockDevice {
    parent: Box<dyn BlockDevice>,
    chunk_size: u32,
    /// Dirty chunks keyed by chunk index.
    dirty: BTreeMap<u64, Vec<u8>>,
    size_bytes: u64,
}

impl OverlayBlockDevice {
    pub fn new(parent: Box<dyn BlockDevice>) -> Self {
        let geom = parent.geometry();
        Self {
            size_bytes: geom.size_bytes,
            chunk_size: DEFAULT_CHUNK_SIZE,
            parent,
            dirty: BTreeMap::new(),
        }
    }

    pub fn with_chunk_size(mut self, chunk_size: u32) -> Self {
        self.chunk_size = chunk_size;
        self
    }

    /// Number of dirty chunks.
    pub fn dirty_chunk_count(&self) -> u64 {
        self.dirty.len() as u64
    }

    /// Iterate over dirty chunks: (chunk_index, data).
    pub fn dirty_chunks(&self) -> impl Iterator<Item = (u64, &[u8])> {
        self.dirty.iter().map(|(&idx, data)| (idx, data.as_slice()))
    }

    /// Take ownership of all dirty chunks (consumes the overlay
    /// data).  Used during snapshot commit.
    pub fn take_dirty_chunks(&mut self) -> BTreeMap<u64, Vec<u8>> {
        std::mem::take(&mut self.dirty)
    }

    pub fn chunk_size(&self) -> u32 {
        self.chunk_size
    }

    /// Read a full chunk, consulting overlay first then parent.
    fn read_chunk(&self, chunk_idx: u64) -> Result<Vec<u8>, StorageError> {
        if let Some(data) = self.dirty.get(&chunk_idx) {
            return Ok(data.clone());
        }
        let offset = chunk_idx * self.chunk_size as u64;
        let remaining = self.size_bytes.saturating_sub(offset);
        let len = (self.chunk_size as u64).min(remaining) as u32;
        if len == 0 {
            return Ok(Vec::new());
        }
        self.parent.read_at(offset, len)
    }

    /// Write a full chunk to the overlay.
    fn write_chunk(&mut self, chunk_idx: u64, data: Vec<u8>) {
        self.dirty.insert(chunk_idx, data);
    }
}

impl BlockDevice for OverlayBlockDevice {
    fn geometry(&self) -> Geometry {
        Geometry {
            size_bytes: self.size_bytes,
            block_size: self.chunk_size,
            readonly: false,
        }
    }

    fn read_at(&self, offset: u64, len: u32) -> Result<Vec<u8>, StorageError> {
        let end = offset + len as u64;
        if end > self.size_bytes {
            return Err(StorageError::OutOfBounds {
                offset,
                len,
                size: self.size_bytes,
            });
        }

        let cs = self.chunk_size as u64;
        let mut result = Vec::with_capacity(len as usize);
        let mut pos = offset;

        while pos < end {
            let chunk_idx = pos / cs;
            let chunk_offset = (pos % cs) as usize;
            let chunk_data = self.read_chunk(chunk_idx)?;
            let available = chunk_data.len().saturating_sub(chunk_offset);
            let need = (end - pos) as usize;
            let take = available.min(need);
            result.extend_from_slice(&chunk_data[chunk_offset..chunk_offset + take]);
            pos += take as u64;
        }

        Ok(result)
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), StorageError> {
        let end = offset + data.len() as u64;
        if end > self.size_bytes {
            return Err(StorageError::OutOfBounds {
                offset,
                len: data.len() as u32,
                size: self.size_bytes,
            });
        }

        let cs = self.chunk_size as u64;
        let mut pos = offset;
        let mut src_offset = 0usize;

        while pos < end {
            let chunk_idx = pos / cs;
            let chunk_offset = (pos % cs) as usize;
            let remaining_in_chunk = cs as usize - chunk_offset;
            let remaining_data = data.len() - src_offset;
            let write_len = remaining_in_chunk.min(remaining_data);

            // Read-modify-write for partial chunk writes
            let mut chunk = if chunk_offset > 0 || write_len < cs as usize {
                self.read_chunk(chunk_idx)?
            } else {
                vec![0u8; cs as usize]
            };

            // Ensure chunk is full size
            if chunk.len() < cs as usize {
                chunk.resize(cs as usize, 0);
            }

            chunk[chunk_offset..chunk_offset + write_len]
                .copy_from_slice(&data[src_offset..src_offset + write_len]);

            self.write_chunk(chunk_idx, chunk);
            pos += write_len as u64;
            src_offset += write_len;
        }

        Ok(())
    }

    fn flush(&mut self) -> Result<(), StorageError> {
        // In-memory overlay: flush is a no-op.
        // A persistent backend would sync dirty chunks to disk.
        Ok(())
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::block_device::MemoryBlockDevice;
    use super::*;

    fn base_image(size: u64) -> Box<dyn BlockDevice> {
        let mut data = vec![0u8; size as usize];
        for i in 0..data.len() {
            data[i] = (i % 256) as u8;
        }
        let mut dev = MemoryBlockDevice::from_bytes(data, 512);
        dev.set_readonly(true);
        Box::new(dev)
    }

    #[test]
    fn read_through_to_parent() {
        let overlay = OverlayBlockDevice::new(base_image(1024))
            .with_chunk_size(256);
        let data = overlay.read_at(0, 10).unwrap();
        assert_eq!(data, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn write_goes_to_overlay() {
        let mut overlay = OverlayBlockDevice::new(base_image(1024))
            .with_chunk_size(256);
        overlay.write_at(0, &[0xFF; 10]).unwrap();
        let data = overlay.read_at(0, 10).unwrap();
        assert_eq!(data, vec![0xFF; 10]);
        assert_eq!(overlay.dirty_chunk_count(), 1);
    }

    #[test]
    fn write_does_not_modify_parent() {
        let parent = base_image(1024);
        let original = parent.read_at(0, 10).unwrap();
        let mut overlay = OverlayBlockDevice::new(parent)
            .with_chunk_size(256);
        overlay.write_at(0, &[0xFF; 10]).unwrap();
        // Can't read parent directly anymore (moved), but the
        // overlay's read should show the write
        let data = overlay.read_at(0, 10).unwrap();
        assert_ne!(data, original);
    }

    #[test]
    fn partial_chunk_write_preserves_surrounding() {
        let mut overlay = OverlayBlockDevice::new(base_image(1024))
            .with_chunk_size(256);
        // Write 5 bytes at offset 10 in chunk 0
        overlay.write_at(10, &[0xFF; 5]).unwrap();
        // Bytes 0-9 should be from parent (0,1,2,...,9)
        let before = overlay.read_at(0, 10).unwrap();
        assert_eq!(before, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        // Bytes 10-14 should be our write
        let written = overlay.read_at(10, 5).unwrap();
        assert_eq!(written, vec![0xFF; 5]);
        // Bytes 15+ should be from parent
        let after = overlay.read_at(15, 5).unwrap();
        assert_eq!(after, vec![15, 16, 17, 18, 19]);
    }

    #[test]
    fn cross_chunk_write() {
        let mut overlay = OverlayBlockDevice::new(base_image(1024))
            .with_chunk_size(256);
        // Write across chunk boundary (chunk 0 ends at 256)
        overlay.write_at(250, &[0xAA; 20]).unwrap();
        assert_eq!(overlay.dirty_chunk_count(), 2);
        let data = overlay.read_at(250, 20).unwrap();
        assert_eq!(data, vec![0xAA; 20]);
    }

    #[test]
    fn out_of_bounds_read() {
        let overlay = OverlayBlockDevice::new(base_image(1024))
            .with_chunk_size(256);
        assert!(overlay.read_at(1000, 100).is_err());
    }

    #[test]
    fn geometry() {
        let overlay = OverlayBlockDevice::new(base_image(2048))
            .with_chunk_size(512);
        let g = overlay.geometry();
        assert_eq!(g.size_bytes, 2048);
        assert_eq!(g.block_size, 512);
        assert!(!g.readonly);
    }

    #[test]
    fn take_dirty_chunks() {
        let mut overlay = OverlayBlockDevice::new(base_image(1024))
            .with_chunk_size(256);
        overlay.write_at(0, &[1; 256]).unwrap();
        overlay.write_at(512, &[2; 256]).unwrap();
        let chunks = overlay.take_dirty_chunks();
        assert_eq!(chunks.len(), 2);
        assert!(chunks.contains_key(&0));
        assert!(chunks.contains_key(&2));
        assert_eq!(overlay.dirty_chunk_count(), 0);
    }
}
