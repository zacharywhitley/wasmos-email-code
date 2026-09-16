//! R0.1c/d — Block restore index + lazy block provider.
//!
//! At snapshot commit time, the block restore index records which
//! storage chunks are dirty in the overlay and where each one can
//! be found.  At restore time, the lazy block provider uses this
//! index for O(1) provider resolution — no parent walking needed.
//!
//! ## Block restore index (R0.1c)
//!
//! Compact artifact emitted alongside `activation.json`:
//!
//! ```json
//! {
//!   "format_version": 1,
//!   "attachment_id": "disk0",
//!   "total_size_bytes": 10240,
//!   "chunk_size": 65536,
//!   "total_chunks": 1,
//!   "entries": [
//!     { "chunk_index": 0, "provider": "current", "offset": 0, "size": 10240, "digest": "sha256:..." }
//!   ],
//!   "base_image_ref": "sha256:...",
//!   "integrity_digest": "sha256:..."
//! }
//! ```
//!
//! ## Lazy block provider (R0.1d)
//!
//! Binds storage lazily at restore.  The full disk image is not
//! reconstructed before resume.  Instead:
//!   1. Load the block restore index
//!   2. Bind a lazy provider that knows chunk locations
//!   3. Prefetch hot chunks (first N sectors — boot sector, MBR)
//!   4. Resume execution
//!   5. Fetch remaining chunks on demand via IdeBlockDevice

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

// ----------------------------------------------------------------
// BlockRestoreIndex (R0.1c)
// ----------------------------------------------------------------

/// Where a chunk's data can be found.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ChunkProvider {
    /// In the current snapshot's overlay file.
    Current,
    /// In a parent snapshot's overlay file.
    Parent,
    /// In the base image (no overlay data).
    BaseImage,
}

/// One entry in the block restore index.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct BlockIndexEntry {
    pub chunk_index: u64,
    pub provider: ChunkProvider,
    /// Byte offset within the overlay file for Current/Parent.
    /// For BaseImage, offset within the base image.
    pub offset: u64,
    /// Size of the chunk data in bytes.
    pub size: u64,
    /// SHA-256 digest of the chunk data.
    pub digest: String,
}

/// Compact index artifact for O(1) chunk provider resolution.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct BlockRestoreIndex {
    pub format_version: u32,
    pub attachment_id: String,
    pub total_size_bytes: u64,
    pub chunk_size: u64,
    pub total_chunks: u64,
    pub entries: Vec<BlockIndexEntry>,
    pub base_image_ref: String,
    pub integrity_digest: String,
}

/// Current block restore index format version.
pub const BLOCK_INDEX_FORMAT_VERSION: u32 = 1;

impl BlockRestoreIndex {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    /// Build a block restore index from a storage overlay segment.
    ///
    /// The overlay data is a flat disk image.  We chunk it into
    /// `chunk_size`-byte pieces, compute digests, and record each
    /// chunk as a `Current` provider entry.
    pub fn build(
        attachment_id: &str,
        overlay_data: &[u8],
        chunk_size: u64,
        base_image_ref: &str,
    ) -> Self {
        let total_size = overlay_data.len() as u64;
        let total_chunks = (total_size + chunk_size - 1) / chunk_size;
        let mut entries = Vec::with_capacity(total_chunks as usize);

        let mut offset = 0u64;
        let mut chunk_idx = 0u64;
        while offset < total_size {
            let end = (offset + chunk_size).min(total_size);
            let chunk_data = &overlay_data[offset as usize..end as usize];
            let hash = Sha256::digest(chunk_data);
            let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();

            entries.push(BlockIndexEntry {
                chunk_index: chunk_idx,
                provider: ChunkProvider::Current,
                offset,
                size: end - offset,
                digest: format!("sha256:{}", hex),
            });

            offset = end;
            chunk_idx += 1;
        }

        // Integrity: hash over all entry digests.
        let integrity_digest = {
            let mut hasher = Sha256::new();
            for entry in &entries {
                hasher.update(entry.digest.as_bytes());
            }
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            format!("sha256:{}", hex)
        };

        BlockRestoreIndex {
            format_version: BLOCK_INDEX_FORMAT_VERSION,
            attachment_id: attachment_id.into(),
            total_size_bytes: total_size,
            chunk_size,
            total_chunks: entries.len() as u64,
            entries,
            base_image_ref: base_image_ref.into(),
            integrity_digest,
        }
    }

    /// Verify the index's integrity digest.
    pub fn verify_integrity(&self) -> bool {
        let mut hasher = Sha256::new();
        for entry in &self.entries {
            hasher.update(entry.digest.as_bytes());
        }
        let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
        let expected = format!("sha256:{}", hex);
        expected == self.integrity_digest
    }

    /// Look up which provider owns chunk N.  O(1) if entries are
    /// stored in order (which they are from `build()`).
    pub fn lookup(&self, chunk_index: u64) -> Option<&BlockIndexEntry> {
        if chunk_index < self.entries.len() as u64 {
            let entry = &self.entries[chunk_index as usize];
            if entry.chunk_index == chunk_index {
                return Some(entry);
            }
        }
        // Fallback linear scan.
        self.entries.iter().find(|e| e.chunk_index == chunk_index)
    }
}

// ----------------------------------------------------------------
// LazyBlockProvider (R0.1d)
// ----------------------------------------------------------------

/// Hydration state for a block chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockChunkState {
    /// Not yet loaded.
    Pending,
    /// Loaded into the disk buffer.
    Loaded,
}

/// Lazy block provider — binds storage at restore without eagerly
/// reconstructing the full disk image.
pub struct LazyBlockProvider {
    index: BlockRestoreIndex,
    overlay_path: PathBuf,
    chunk_states: Vec<BlockChunkState>,
    /// The disk buffer being populated.  Allocated at full size
    /// but only populated chunks are valid.
    disk_buffer: Vec<u8>,
    /// Batch size for background hydration.
    pub batch_size: usize,
    /// Next chunk to hydrate in background passes.
    hydration_cursor: usize,
}

/// Summary of a block hydration pass.
#[derive(Debug, Default)]
pub struct BlockHydrationReport {
    pub chunks_loaded: u32,
    pub bytes_loaded: u64,
    pub chunks_remaining: u32,
}

impl LazyBlockProvider {
    /// Create a lazy block provider from a block restore index.
    ///
    /// Allocates the full disk buffer (zeroed) but does not load
    /// any chunk data.
    pub fn new(
        index: BlockRestoreIndex,
        overlay_path: &Path,
    ) -> Self {
        let total_chunks = index.total_chunks as usize;
        let disk_buffer = vec![0u8; index.total_size_bytes as usize];
        let chunk_states = vec![BlockChunkState::Pending; total_chunks];

        Self {
            index,
            overlay_path: overlay_path.to_path_buf(),
            chunk_states,
            disk_buffer,
            batch_size: 8,
            hydration_cursor: 0,
        }
    }

    /// How many chunks still need loading?
    pub fn pending_count(&self) -> u32 {
        self.chunk_states.iter().filter(|&&s| s == BlockChunkState::Pending).count() as u32
    }

    /// Is the disk fully hydrated?
    pub fn is_fully_hydrated(&self) -> bool {
        self.pending_count() == 0
    }

    /// Load a specific chunk from the overlay file into the buffer.
    fn load_chunk(&mut self, chunk_idx: usize) -> Result<u64, String> {
        if chunk_idx >= self.chunk_states.len() {
            return Err(format!("chunk {} out of range", chunk_idx));
        }
        if self.chunk_states[chunk_idx] == BlockChunkState::Loaded {
            return Ok(0);
        }

        let entry = &self.index.entries[chunk_idx];
        match entry.provider {
            ChunkProvider::Current => {
                // Read from the overlay file at the recorded offset.
                let data = std::fs::read(&self.overlay_path)
                    .map_err(|e| format!("read overlay: {}", e))?;
                let start = entry.offset as usize;
                let end = start + entry.size as usize;
                if end > data.len() {
                    return Err(format!(
                        "overlay truncated: need {}..{}, have {}",
                        start, end, data.len(),
                    ));
                }
                let buf_start = chunk_idx * self.index.chunk_size as usize;
                let buf_end = buf_start + entry.size as usize;
                self.disk_buffer[buf_start..buf_end]
                    .copy_from_slice(&data[start..end]);
            }
            ChunkProvider::Parent | ChunkProvider::BaseImage => {
                // For now, both parent and base image chunks stay
                // as zero in the buffer.  A full implementation
                // would read from the parent chain or base image.
                // This is sufficient for the overlay-only case
                // (which is what create_snapshot produces).
            }
        }

        self.chunk_states[chunk_idx] = BlockChunkState::Loaded;
        Ok(entry.size)
    }

    /// Hydrate the first N chunks (hot — boot sector, partition table).
    pub fn hydrate_hot(&mut self, count: usize) -> Result<BlockHydrationReport, String> {
        let mut report = BlockHydrationReport::default();
        let limit = count.min(self.chunk_states.len());
        for i in 0..limit {
            let bytes = self.load_chunk(i)?;
            if bytes > 0 {
                report.chunks_loaded += 1;
                report.bytes_loaded += bytes;
            }
        }
        report.chunks_remaining = self.pending_count();
        Ok(report)
    }

    /// Hydrate chunks selected by a hot-set policy.
    pub fn hydrate_by_policy(
        &mut self,
        policy: &crate::hotset_policy::BlockHotSetPolicy,
    ) -> Result<BlockHydrationReport, String> {
        let hot_chunks = policy.hot_chunks(
            &self.disk_buffer,
            self.index.chunk_size,
        );
        let mut report = BlockHydrationReport::default();
        for chunk_idx in hot_chunks {
            if (chunk_idx as usize) < self.chunk_states.len() {
                let bytes = self.load_chunk(chunk_idx as usize)?;
                if bytes > 0 {
                    report.chunks_loaded += 1;
                    report.bytes_loaded += bytes;
                }
            }
        }
        report.chunks_remaining = self.pending_count();
        Ok(report)
    }

    /// Hydrate the next batch of chunks (for background passes).
    pub fn hydrate_next_batch(&mut self) -> Result<Option<BlockHydrationReport>, String> {
        if self.hydration_cursor >= self.chunk_states.len() {
            return Ok(None);
        }

        let mut report = BlockHydrationReport::default();
        let mut loaded = 0usize;

        while self.hydration_cursor < self.chunk_states.len()
            && loaded < self.batch_size
        {
            let idx = self.hydration_cursor;
            self.hydration_cursor += 1;

            if self.chunk_states[idx] == BlockChunkState::Loaded {
                continue;
            }
            let bytes = self.load_chunk(idx)?;
            if bytes > 0 {
                report.chunks_loaded += 1;
                report.bytes_loaded += bytes;
                loaded += 1;
            }
        }

        report.chunks_remaining = self.pending_count();
        Ok(Some(report))
    }

    /// Take ownership of the fully hydrated disk buffer.
    ///
    /// Panics if not all chunks are loaded.
    pub fn take_disk_buffer(self) -> Vec<u8> {
        assert!(
            self.is_fully_hydrated(),
            "cannot take disk buffer: {} chunks pending",
            self.pending_count(),
        );
        self.disk_buffer
    }

    /// Get a reference to the current disk buffer (may be partial).
    pub fn disk_buffer(&self) -> &[u8] {
        &self.disk_buffer
    }

    /// Get the total disk size.
    pub fn total_size(&self) -> u64 {
        self.index.total_size_bytes
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_overlay() -> Vec<u8> {
        let mut data = vec![0u8; 256 * 1024]; // 256 KiB
        for i in 0..data.len() {
            data[i] = (i % 256) as u8;
        }
        data
    }

    #[test]
    fn build_index_from_overlay() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build(
            "disk0",
            &overlay,
            64 * 1024, // 64 KiB chunks
            "sha256:base-image",
        );
        assert_eq!(index.format_version, BLOCK_INDEX_FORMAT_VERSION);
        assert_eq!(index.attachment_id, "disk0");
        assert_eq!(index.total_size_bytes, 256 * 1024);
        assert_eq!(index.chunk_size, 64 * 1024);
        assert_eq!(index.total_chunks, 4);
        assert_eq!(index.entries.len(), 4);
        assert!(index.integrity_digest.starts_with("sha256:"));
    }

    #[test]
    fn index_entries_are_sequential() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        for (i, entry) in index.entries.iter().enumerate() {
            assert_eq!(entry.chunk_index, i as u64);
            assert_eq!(entry.provider, ChunkProvider::Current);
            assert_eq!(entry.offset, i as u64 * 64 * 1024);
            assert_eq!(entry.size, 64 * 1024);
            assert!(entry.digest.starts_with("sha256:"));
        }
    }

    #[test]
    fn index_json_roundtrip() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        let json = index.to_json().unwrap();
        let parsed = BlockRestoreIndex::from_json(&json).unwrap();
        assert_eq!(parsed, index);
    }

    #[test]
    fn verify_integrity_passes() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        assert!(index.verify_integrity());
    }

    #[test]
    fn verify_integrity_fails_tampered() {
        let overlay = sample_overlay();
        let mut index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        index.entries[0].digest = "sha256:tampered".into();
        assert!(!index.verify_integrity());
    }

    #[test]
    fn lookup_by_index() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        let entry = index.lookup(2).unwrap();
        assert_eq!(entry.chunk_index, 2);
        assert_eq!(entry.offset, 128 * 1024);
    }

    #[test]
    fn lookup_out_of_range() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        assert!(index.lookup(100).is_none());
    }

    #[test]
    fn index_deterministic() {
        let overlay = sample_overlay();
        let i1 = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        let i2 = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        assert_eq!(i1, i2);
        assert_eq!(i1.integrity_digest, i2.integrity_digest);
    }

    #[test]
    fn empty_overlay_produces_empty_index() {
        let index = BlockRestoreIndex::build("disk0", &[], 64 * 1024, "sha256:base");
        assert_eq!(index.total_chunks, 0);
        assert!(index.entries.is_empty());
    }

    #[test]
    fn partial_last_chunk() {
        // 100 KiB with 64 KiB chunks → 2 chunks, last is 36 KiB
        let overlay = vec![0xAA; 100 * 1024];
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        assert_eq!(index.total_chunks, 2);
        assert_eq!(index.entries[0].size, 64 * 1024);
        assert_eq!(index.entries[1].size, 36 * 1024);
    }

    // --- LazyBlockProvider tests ---

    #[test]
    fn provider_new_all_pending() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        let provider = LazyBlockProvider::new(index, Path::new("/tmp/test/overlay.bin"));
        assert_eq!(provider.pending_count(), 4);
        assert!(!provider.is_fully_hydrated());
        assert_eq!(provider.total_size(), 256 * 1024);
    }

    #[test]
    fn provider_hydrate_hot_from_file() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");

        // Write overlay to a temp file
        let dir = std::env::temp_dir().join("v86-block-test-hot");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let overlay_path = dir.join("overlay.bin");
        std::fs::write(&overlay_path, &overlay).unwrap();

        let mut provider = LazyBlockProvider::new(index, &overlay_path);
        let report = provider.hydrate_hot(2).unwrap();
        assert_eq!(report.chunks_loaded, 2);
        assert_eq!(report.bytes_loaded, 128 * 1024);
        assert_eq!(provider.pending_count(), 2);

        // Verify loaded data matches
        let chunk_0 = &provider.disk_buffer()[0..64 * 1024];
        assert_eq!(chunk_0, &overlay[0..64 * 1024]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_hydrate_next_batch() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");

        let dir = std::env::temp_dir().join("v86-block-test-batch");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let overlay_path = dir.join("overlay.bin");
        std::fs::write(&overlay_path, &overlay).unwrap();

        let mut provider = LazyBlockProvider::new(index, &overlay_path);
        provider.batch_size = 2;

        let report1 = provider.hydrate_next_batch().unwrap().unwrap();
        assert_eq!(report1.chunks_loaded, 2);
        assert_eq!(provider.pending_count(), 2);

        let report2 = provider.hydrate_next_batch().unwrap().unwrap();
        assert_eq!(report2.chunks_loaded, 2);
        assert!(provider.is_fully_hydrated());

        // Next batch returns None
        assert!(provider.hydrate_next_batch().unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_take_buffer_after_full_hydration() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");

        let dir = std::env::temp_dir().join("v86-block-test-take");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let overlay_path = dir.join("overlay.bin");
        std::fs::write(&overlay_path, &overlay).unwrap();

        let mut provider = LazyBlockProvider::new(index, &overlay_path);
        provider.hydrate_hot(4).unwrap(); // load all
        assert!(provider.is_fully_hydrated());

        let buffer = provider.take_disk_buffer();
        assert_eq!(buffer, overlay);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_smaller_than_overlay() {
        let overlay = sample_overlay();
        let index = BlockRestoreIndex::build("disk0", &overlay, 64 * 1024, "sha256:base");
        let index_json = index.to_json().unwrap();
        assert!(
            index_json.len() < overlay.len(),
            "index ({}) should be smaller than overlay ({})",
            index_json.len(), overlay.len(),
        );
    }
}
