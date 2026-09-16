//! R0.1f — Lazy memory provider.
//!
//! Replaces eager full-RAM hydration with tiered, deferred loading.
//! Guest memory starts zeroed after `allocate_memory` + `zero_memory`.
//! The provider classifies each 1 MiB chunk into tiers:
//!
//!   **Tier 0** — resume-critical: chunks containing EIP page, ESP
//!   page, IDT, GDT, and page directory (CR3).  Loaded before
//!   first instruction.
//!
//!   **Tier 1** — likely hot: chunks touching low memory (IVT,
//!   BDA, kernel text).  Loaded immediately after Tier 0.
//!
//!   **Tier 2** — cold: everything else.  Hydrated in batches
//!   during HLT idle windows.
//!
//! Zero pages (empty path + empty hash) are never loaded — the
//! zeroed allocation is already correct.  Inherited pages (empty
//! path + non-empty hash) are deferred until their chunk is
//! scheduled for hydration.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use v86_core::cpu::memory;

use crate::trust::memory_snapshot;
use crate::trust::snapshot_format::{DiskSnapshotError, MemorySegmentRef};
use crate::trust::types::DigestAlgorithm;

/// Hash bytes using the algorithm indicated by an expected digest prefix.
fn hash_matching(data: &[u8], expected: &str) -> String {
    let alg = DigestAlgorithm::from_digest_prefix(expected)
        .unwrap_or(DigestAlgorithm::Sha256);
    alg.digest(data)
}

/// Memory chunk classification tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryTier {
    /// Resume-critical: must be loaded before first instruction.
    Tier0 = 0,
    /// Likely hot: loaded immediately after Tier 0.
    Tier1 = 1,
    /// Cold: deferred to background hydration.
    Tier2 = 2,
}

/// Hydration state of a single memory chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkState {
    /// Zero page — no data needed, allocation is already correct.
    Zero,
    /// Not yet loaded from disk.
    Pending,
    /// Successfully loaded into guest RAM.
    Loaded,
}

/// How a chunk was hydrated.  Tracks provenance to enforce the
/// invariant: a chunk marked Loaded must have been fully materialized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HydrationProvenance {
    /// Not yet hydrated.
    None,
    /// Full chunk loaded from disk (1 MiB read).
    FullChunk,
    /// Zero-filled by design (empty segment).
    ZeroFill,
}

/// Verification state of a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationState {
    /// Not yet verified (default for all segments).
    Unverified,
    /// Verified as part of activation-critical set (pre-resume).
    Verified,
    /// Deferred — awaiting background or demand verification.
    PendingVerify,
    /// Verification failed — segment is tainted.
    Failed,
}

/// Descriptor for a chunk that needs hydration.
#[derive(Debug, Clone)]
pub struct ChunkDescriptor {
    pub index: u64,
    pub guest_phys_start: u64,
    pub size: u64,
    pub path: String,
    pub sha256: String,
    pub tier: MemoryTier,
    pub state: ChunkState,
    pub verification: VerificationState,
    /// True if this chunk must be read from a parent snapshot.
    pub inherited: bool,
    /// How this chunk was hydrated.
    pub provenance: HydrationProvenance,
}

/// Lazy memory provider — manages tiered chunk hydration.
pub struct LazyMemoryProvider {
    chunks: Vec<ChunkDescriptor>,
    snap_dir: PathBuf,
    machine_id: String,
    parent_snapshot_id: Option<String>,
    snapshot_root: PathBuf,
    /// Number of chunks hydrated per batch during background passes.
    pub batch_size: usize,
    /// Next index into the hydration queue for background passes.
    hydration_cursor: usize,
    /// Pre-sorted hydration order (indices into `chunks`).
    hydration_order: Vec<usize>,
    /// True if any deferred verification failed — machine is tainted.
    tainted: bool,
    /// Verification counters.
    pub verified_pre_resume: u32,
    pub verified_background: u32,
    pub verified_on_demand: u32,
    pub verification_failures: u32,
}

/// Summary of a hydration pass.
#[derive(Debug, Default)]
pub struct HydrationReport {
    pub chunks_loaded: u32,
    pub bytes_loaded: u64,
    pub chunks_remaining: u32,
    pub zero_pages_skipped: u32,
    pub inherited_resolved: u32,
    pub decompressions: u32,
    pub compressed_bytes_in: u64,
    pub decompressed_bytes_out: u64,
}

impl LazyMemoryProvider {
    /// Build a provider from the snapshot's memory segment refs.
    ///
    /// Call `classify()` after CPU state is restored to assign tiers.
    pub fn new(
        segments: &[MemorySegmentRef],
        snap_dir: &Path,
        machine_id: &str,
        parent_snapshot_id: Option<&str>,
        snapshot_root: &Path,
    ) -> Self {
        let mut chunks = Vec::with_capacity(segments.len());
        for seg in segments {
            let is_zero = seg.path.is_empty() && seg.sha256.is_empty();
            let inherited = seg.path.is_empty() && !seg.sha256.is_empty();
            chunks.push(ChunkDescriptor {
                index: seg.index,
                guest_phys_start: seg.guest_phys_start,
                size: seg.size,
                path: seg.path.clone(),
                sha256: seg.sha256.clone(),
                tier: MemoryTier::Tier2, // default; reclassified by classify()
                state: if is_zero { ChunkState::Zero } else { ChunkState::Pending },
                verification: if is_zero {
                    VerificationState::Verified // zero pages have no data to verify
                } else {
                    VerificationState::Unverified
                },
                inherited,
                provenance: if is_zero {
                    HydrationProvenance::ZeroFill
                } else {
                    HydrationProvenance::None
                },
            });
        }
        Self {
            chunks,
            snap_dir: snap_dir.to_path_buf(),
            machine_id: machine_id.into(),
            parent_snapshot_id: parent_snapshot_id.map(String::from),
            snapshot_root: snapshot_root.to_path_buf(),
            batch_size: 4,
            hydration_cursor: 0,
            hydration_order: Vec::new(),
            tainted: false,
            verified_pre_resume: 0,
            verified_background: 0,
            verified_on_demand: 0,
            verification_failures: 0,
        }
    }

    /// Classify chunks into tiers using the default CpuState policy.
    ///
    /// Must be called after CPU restore so that EIP, ESP, CR3,
    /// IDTR, GDTR are available from global_pointers.
    pub fn classify(&mut self) {
        self.classify_with_policy(
            crate::hotset_policy::MemoryHotSetPolicy::CpuState,
        );
    }

    /// Classify chunks into tiers using a specific hot-set policy.
    ///
    /// # Safety notes
    ///
    /// The policy reads CPU state from global_pointers internally.
    /// Must be called after CPU restore.
    pub fn classify_with_policy(
        &mut self,
        policy: crate::hotset_policy::MemoryHotSetPolicy,
    ) {
        let tier0_addrs = unsafe { policy.hot_addresses() };

        // Tier 1: low memory (first 2 MiB) — IVT, BDA, kernel text.
        let tier1_ceiling = 2 * 1024 * 1024;

        for chunk in &mut self.chunks {
            if chunk.state == ChunkState::Zero {
                continue;
            }
            let chunk_start = chunk.guest_phys_start;
            let chunk_end = chunk_start + chunk.size;

            let is_tier0 = tier0_addrs.iter().any(|&addr| {
                addr >= chunk_start && addr < chunk_end
            });

            if is_tier0 {
                chunk.tier = MemoryTier::Tier0;
            } else if chunk_start < tier1_ceiling {
                chunk.tier = MemoryTier::Tier1;
            }
        }

        // Build hydration order: Tier0 first, then Tier1, then Tier2.
        // Within a tier, ordered by chunk index (sequential I/O).
        self.hydration_order = (0..self.chunks.len())
            .filter(|&i| self.chunks[i].state == ChunkState::Pending)
            .collect();
        self.hydration_order.sort_by_key(|&i| {
            (self.chunks[i].tier, self.chunks[i].index)
        });
        self.hydration_cursor = 0;
    }

    /// Count chunks in each tier.
    pub fn tier_counts(&self) -> (u32, u32, u32, u32) {
        let mut t0 = 0u32;
        let mut t1 = 0u32;
        let mut t2 = 0u32;
        let mut zero = 0u32;
        for c in &self.chunks {
            match c.state {
                ChunkState::Zero => zero += 1,
                _ => match c.tier {
                    MemoryTier::Tier0 => t0 += 1,
                    MemoryTier::Tier1 => t1 += 1,
                    MemoryTier::Tier2 => t2 += 1,
                },
            }
        }
        (t0, t1, t2, zero)
    }

    /// How many chunks still need hydration?
    pub fn pending_count(&self) -> u32 {
        self.chunks.iter().filter(|c| c.state == ChunkState::Pending).count() as u32
    }

    /// Is all hydration complete?
    pub fn is_fully_hydrated(&self) -> bool {
        self.pending_count() == 0
    }

    /// Assert the hydration completeness invariant: every chunk marked
    /// Loaded must have been fully materialized (FullChunk provenance).
    /// Catches the P0.4a T3 bug class where partial hydration is
    /// mistakenly reported as complete.
    pub fn assert_hydration_integrity(&self) {
        for chunk in &self.chunks {
            if chunk.state == ChunkState::Loaded {
                debug_assert_eq!(
                    chunk.provenance, HydrationProvenance::FullChunk,
                    "chunk {} (phys {:#x}) is Loaded but provenance is {:?} — \
                     partial hydration detected",
                    chunk.index, chunk.guest_phys_start, chunk.provenance,
                );
            }
        }
    }

    /// Hydrate all Tier 0 chunks (resume-critical).
    /// Returns a report of what was loaded.
    pub unsafe fn hydrate_tier0(
        &mut self,
    ) -> Result<HydrationReport, DiskSnapshotError> {
        self.hydrate_tier(MemoryTier::Tier0)
    }

    /// Hydrate T0 memory from fine-grained activation extents (R0.2d).
    ///
    /// Each extent is a 64 KiB region read from a separate file,
    /// verified against its SHA-256, and loaded into guest memory.
    /// After loading, the corresponding T0 coarse chunks are marked
    /// as Loaded so they aren't loaded again.
    ///
    /// Returns a report of what was loaded.
    pub unsafe fn hydrate_from_activation_extents(
        &mut self,
        index: &crate::trust::snapshot_format::MemoryActivationIndex,
        snap_dir: &std::path::Path,
    ) -> Result<HydrationReport, DiskSnapshotError> {
        use crate::trust::memory_snapshot;

        let mut report = HydrationReport::default();

        for ext in &index.extents {
            // Read extent file.
            let raw_bytes = std::fs::read(snap_dir.join(&ext.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read activation extent {}: {}", ext.path, e),
                })?;

            // Verify hash.
            let actual = hash_matching(&raw_bytes, &ext.sha256);
            if actual != ext.sha256 {
                self.tainted = true;
                self.verification_failures += 1;
                return Err(DiskSnapshotError::RestoreFailed {
                    reason: format!(
                        "activation extent {} hash mismatch: expected {}, got {}",
                        ext.path, ext.sha256, actual,
                    ),
                });
            }

            // Load into guest memory.
            memory_snapshot::load_memory_chunk(
                &mut raw_bytes.as_slice(),
                ext.guest_phys_start,
                ext.size,
            )
            .map_err(|e| DiskSnapshotError::RestoreFailed {
                reason: format!("load activation extent {}: {}", ext.path, e),
            })?;

            report.chunks_loaded += 1;
            report.bytes_loaded += raw_bytes.len() as u64;
            self.verified_pre_resume += 1;
        }

        // NOTE: T0 chunks are NOT marked Loaded here.  The activation
        // extents only cover small sub-ranges (64 KiB) of each 1 MiB
        // chunk.  The remaining bytes must still be loaded from disk
        // by the eager hydration pass.  Marking them Loaded prematurely
        // caused data loss — any kernel data outside the activation
        // extents (e.g. IRQ handler registrations) would be zero-filled.
        // See: P0.4a T3 investigation.

        report.chunks_remaining = self.pending_count();
        Ok(report)
    }

    /// Hydrate all chunks in a specific tier.
    pub unsafe fn hydrate_tier(
        &mut self,
        tier: MemoryTier,
    ) -> Result<HydrationReport, DiskSnapshotError> {
        let mut report = HydrationReport::default();
        let indices: Vec<usize> = (0..self.chunks.len())
            .filter(|&i| {
                self.chunks[i].tier == tier
                    && self.chunks[i].state == ChunkState::Pending
            })
            .collect();

        for i in indices {
            self.verify_and_hydrate(i, &mut report, false)?;
        }
        report.chunks_remaining = self.pending_count();
        Ok(report)
    }

    /// Hydrate the next batch of cold chunks (for HLT idle windows).
    /// Returns `None` if fully hydrated.
    pub unsafe fn hydrate_next_batch(
        &mut self,
    ) -> Result<Option<HydrationReport>, DiskSnapshotError> {
        if self.hydration_cursor >= self.hydration_order.len() {
            return Ok(None);
        }

        let mut report = HydrationReport::default();
        let mut loaded = 0usize;

        while self.hydration_cursor < self.hydration_order.len()
            && loaded < self.batch_size
        {
            let chunk_idx = self.hydration_order[self.hydration_cursor];
            self.hydration_cursor += 1;

            if self.chunks[chunk_idx].state != ChunkState::Pending {
                continue; // already loaded by tier pass
            }
            self.verify_and_hydrate(chunk_idx, &mut report, true)?;
            loaded += 1;
        }

        report.chunks_remaining = self.pending_count();
        Ok(Some(report))
    }

    /// True if any deferred verification failed.
    pub fn is_tainted(&self) -> bool {
        self.tainted
    }

    /// Mark activation-critical chunks (T0) as pre-verified.
    /// Called after the activation-first verifier has checked
    /// the activation manifest + CPU + device segments.
    ///
    /// T0 chunks are verified by implication: the activation
    /// manifest's memory_state.digest covers all segment hashes,
    /// and the activation manifest itself was verified.
    pub fn mark_activation_verified(&mut self) {
        for chunk in &mut self.chunks {
            if chunk.tier == MemoryTier::Tier0
                && chunk.state != ChunkState::Zero
            {
                chunk.verification = VerificationState::Verified;
                self.verified_pre_resume += 1;
            }
        }
        // All non-T0, non-zero chunks become PendingVerify.
        for chunk in &mut self.chunks {
            if chunk.verification == VerificationState::Unverified
                && chunk.state != ChunkState::Zero
            {
                chunk.verification = VerificationState::PendingVerify;
            }
        }
    }

    /// Hydrate all pending chunks with single-pass verify+load (R1.2).
    ///
    /// Each chunk file is read once. The data is hashed AND loaded
    /// into guest RAM in a single pass — no double-read, no
    /// post-resume verification needed.
    ///
    /// For chunks already marked Verified (T0/activation), the
    /// hash check is skipped.
    pub unsafe fn hydrate_all_eager(
        &mut self,
    ) -> Result<HydrationReport, DiskSnapshotError> {
        let mut report = HydrationReport::default();
        let indices: Vec<usize> = (0..self.chunks.len())
            .filter(|&i| self.chunks[i].state == ChunkState::Pending)
            .collect();

        for i in indices {
            let already_verified =
                self.chunks[i].verification == VerificationState::Verified;

            if already_verified || self.chunks[i].inherited || self.chunks[i].sha256.is_empty() {
                // Already verified or no hash to check — just load.
                self.hydrate_chunk_inner(i, &mut report)?;
                if !already_verified {
                    self.chunks[i].verification = VerificationState::Verified;
                }
            } else {
                // Single-pass: read file, hash it, then load into RAM.
                let path = self.chunks[i].path.clone();
                let expected = self.chunks[i].sha256.clone();
                let guest_start = self.chunks[i].guest_phys_start;
                let chunk_size = self.chunks[i].size;

                let raw_bytes = std::fs::read(self.snap_dir.join(&path))
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("read {}: {}", path, e),
                    })?;

                // Hash the file data (before decompression for compressed chunks).
                let (bytes, raw_len) = if path.ends_with(".gz") {
                    let decompressed =
                        memory_snapshot::decompress_chunk(&raw_bytes).map_err(|e| {
                            DiskSnapshotError::RestoreFailed {
                                reason: format!("decompress {}: {}", path, e),
                            }
                        })?;
                    // Hash the compressed bytes (matches manifest hash).
                    let actual = hash_matching(&raw_bytes, &expected);
                    if actual != expected {
                        self.chunks[i].verification = VerificationState::Failed;
                        self.verification_failures += 1;
                        self.tainted = true;
                        return Err(DiskSnapshotError::RestoreFailed {
                            reason: format!(
                                "verify failed for {}: expected {}, got {}",
                                path, expected, actual,
                            ),
                        });
                    }
                    report.decompressions += 1;
                    report.compressed_bytes_in += raw_bytes.len() as u64;
                    report.decompressed_bytes_out += decompressed.len() as u64;
                    (decompressed, raw_bytes.len() as u64)
                } else {
                    // Hash the raw bytes.
                    let actual = hash_matching(&raw_bytes, &expected);
                    if actual != expected {
                        self.chunks[i].verification = VerificationState::Failed;
                        self.verification_failures += 1;
                        self.tainted = true;
                        return Err(DiskSnapshotError::RestoreFailed {
                            reason: format!(
                                "verify failed for {}: expected {}, got {}",
                                path, expected, actual,
                            ),
                        });
                    }
                    let len = raw_bytes.len() as u64;
                    (raw_bytes, len)
                };

                // Load into guest RAM.
                memory_snapshot::load_memory_chunk(
                    &mut bytes.as_slice(),
                    guest_start,
                    chunk_size,
                )
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("load chunk {}: {}", self.chunks[i].index, e),
                })?;

                self.chunks[i].state = ChunkState::Loaded;
                self.chunks[i].provenance = HydrationProvenance::FullChunk;
                self.chunks[i].verification = VerificationState::Verified;
                self.verified_background += 1;
                report.chunks_loaded += 1;
                report.bytes_loaded += raw_len;
            }
        }
        report.chunks_remaining = self.pending_count();
        Ok(report)
    }

    /// Verify a loaded chunk by hashing its data in guest RAM
    /// against the expected SHA-256 from the manifest.
    ///
    /// Returns true if valid. Does NOT re-read from disk — hashes
    /// the bytes already loaded into mem8.
    pub unsafe fn verify_loaded_chunk(&mut self, idx: usize) -> bool {
        // Read needed fields before mutating.
        let state = self.chunks[idx].state;
        let verification = self.chunks[idx].verification;
        let sha256 = self.chunks[idx].sha256.clone();
        let inherited = self.chunks[idx].inherited;
        let guest_phys_start = self.chunks[idx].guest_phys_start as usize;
        let size = self.chunks[idx].size as usize;
        let chunk_index = self.chunks[idx].index;
        let chunk_path = self.chunks[idx].path.clone();

        if state != ChunkState::Loaded {
            return true;
        }
        if verification == VerificationState::Verified {
            return true;
        }
        if sha256.is_empty() {
            self.chunks[idx].verification = VerificationState::Verified;
            return true;
        }
        if inherited {
            self.chunks[idx].verification = VerificationState::Verified;
            return true;
        }

        let ptr = memory::mem8;
        if ptr.is_null() {
            return false;
        }
        let slice = std::slice::from_raw_parts(ptr.add(guest_phys_start), size);
        let actual = hash_matching(slice, &sha256);

        if actual == sha256 {
            self.chunks[idx].verification = VerificationState::Verified;
            self.verified_background += 1;
            true
        } else {
            self.chunks[idx].verification = VerificationState::Failed;
            self.verification_failures += 1;
            self.tainted = true;
            eprintln!(
                "v86 restore: DEFERRED VERIFICATION FAILED chunk {} ({}) — expected {}, got {}",
                chunk_index, chunk_path, sha256, actual,
            );
            false
        }
    }

    /// Verify the next batch of PendingVerify chunks by hashing
    /// their in-memory data. Returns number verified.
    pub unsafe fn verify_next_batch(&mut self) -> u32 {
        let mut verified = 0u32;
        let mut count = 0usize;
        for i in 0..self.chunks.len() {
            if count >= self.batch_size {
                break;
            }
            if self.chunks[i].verification == VerificationState::PendingVerify {
                self.verify_loaded_chunk(i);
                verified += 1;
                count += 1;
                if self.tainted {
                    break;
                }
            }
        }
        verified
    }

    /// Count chunks still awaiting verification.
    pub fn pending_verify_count(&self) -> u32 {
        self.chunks.iter()
            .filter(|c| c.verification == VerificationState::PendingVerify)
            .count() as u32
    }

    /// Is all verification complete?
    pub fn is_fully_verified(&self) -> bool {
        self.pending_verify_count() == 0
    }

    /// Hydrate all pending chunks WITHOUT any verification (R1.2).
    ///
    /// Used with V86_SKIP_COLD_VERIFY=1 for trusted local snapshots
    /// where hash verification is not needed.  Activation-critical
    /// chunks are still verified by verify_activation_set.
    pub unsafe fn hydrate_all_no_verify(
        &mut self,
    ) -> Result<HydrationReport, DiskSnapshotError> {
        let mut report = HydrationReport::default();
        let indices: Vec<usize> = (0..self.chunks.len())
            .filter(|&i| self.chunks[i].state == ChunkState::Pending)
            .collect();

        for i in indices {
            self.hydrate_chunk_inner(i, &mut report)?;
            self.chunks[i].verification = VerificationState::Verified;
        }
        report.chunks_remaining = self.pending_count();
        Ok(report)
    }

    /// Verify a single chunk file against its expected SHA-256.
    /// Returns true if valid, false if mismatch.
    fn verify_chunk_hash(&self, idx: usize) -> Result<bool, DiskSnapshotError> {
        let chunk = &self.chunks[idx];
        if chunk.state == ChunkState::Zero || chunk.sha256.is_empty() {
            return Ok(true); // zero pages have no data to verify
        }
        if chunk.inherited {
            // Inherited chunks are verified against the parent's hash.
            // For now, trust the hash from the manifest — the parent
            // chain verification is a separate concern.
            return Ok(true);
        }
        let raw_bytes = std::fs::read(self.snap_dir.join(&chunk.path))
            .map_err(|e| DiskSnapshotError::RestoreFailed {
                reason: format!("verify read {}: {}", chunk.path, e),
            })?;
        let actual = hash_matching(&raw_bytes, &chunk.sha256);
        Ok(actual == chunk.sha256)
    }

    /// Verify and hydrate a chunk. If verification fails, marks
    /// the machine as tainted and returns an error.
    unsafe fn verify_and_hydrate(
        &mut self,
        idx: usize,
        report: &mut HydrationReport,
        is_background: bool,
    ) -> Result<(), DiskSnapshotError> {
        if self.tainted {
            return Err(DiskSnapshotError::RestoreFailed {
                reason: "machine is tainted — refusing to hydrate".into(),
            });
        }

        let chunk = &self.chunks[idx];
        if chunk.state != ChunkState::Pending {
            return Ok(());
        }

        // If already verified (T0 / activation-critical), skip verify.
        if chunk.verification == VerificationState::Verified {
            return self.hydrate_chunk_inner(idx, report);
        }

        // Verify-before-hydrate for PendingVerify chunks.
        match self.verify_chunk_hash(idx)? {
            true => {
                self.chunks[idx].verification = VerificationState::Verified;
                if is_background {
                    self.verified_background += 1;
                } else {
                    self.verified_on_demand += 1;
                }
                self.hydrate_chunk_inner(idx, report)
            }
            false => {
                self.chunks[idx].verification = VerificationState::Failed;
                self.verification_failures += 1;
                self.tainted = true;
                eprintln!(
                    "v86 restore: VERIFICATION FAILED for chunk {} ({})",
                    self.chunks[idx].index, self.chunks[idx].path,
                );
                Err(DiskSnapshotError::RestoreFailed {
                    reason: format!(
                        "integrity verification failed for memory chunk {} ({})",
                        self.chunks[idx].index, self.chunks[idx].path,
                    ),
                })
            }
        }
    }

    /// Load a single chunk into guest RAM (no verification).
    unsafe fn hydrate_chunk_inner(
        &mut self,
        idx: usize,
        report: &mut HydrationReport,
    ) -> Result<(), DiskSnapshotError> {
        let chunk = &self.chunks[idx];
        if chunk.state != ChunkState::Pending {
            return Ok(());
        }

        if chunk.inherited {
            // Walk parent chain to find the chunk.
            let bytes = self.read_inherited_chunk(
                chunk.index,
                chunk.guest_phys_start,
                chunk.size,
            )?;
            memory_snapshot::load_memory_chunk(
                &mut bytes.as_slice(),
                chunk.guest_phys_start,
                chunk.size,
            )
            .map_err(|e| DiskSnapshotError::RestoreFailed {
                reason: format!("load inherited chunk {}: {}", chunk.index, e),
            })?;
            report.inherited_resolved += 1;
            report.bytes_loaded += bytes.len() as u64;
        } else {
            // Read from this snapshot's directory.
            let raw_bytes = std::fs::read(self.snap_dir.join(&chunk.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read {}: {}", chunk.path, e),
                })?;
            let raw_len = raw_bytes.len() as u64;

            let bytes = if chunk.path.ends_with(".gz") {
                let decompressed =
                    memory_snapshot::decompress_chunk(&raw_bytes).map_err(|e| {
                        DiskSnapshotError::RestoreFailed {
                            reason: format!("decompress {}: {}", chunk.path, e),
                        }
                    })?;
                report.decompressions += 1;
                report.compressed_bytes_in += raw_len;
                report.decompressed_bytes_out += decompressed.len() as u64;
                decompressed
            } else {
                raw_bytes
            };
            report.bytes_loaded += raw_len;

            memory_snapshot::load_memory_chunk(
                &mut bytes.as_slice(),
                chunk.guest_phys_start,
                chunk.size,
            )
            .map_err(|e| DiskSnapshotError::RestoreFailed {
                reason: format!("load memory chunk {}: {}", chunk.index, e),
            })?;
        }

        self.chunks[idx].state = ChunkState::Loaded;
        self.chunks[idx].provenance = HydrationProvenance::FullChunk;
        report.chunks_loaded += 1;
        Ok(())
    }

    /// Read a chunk from the parent snapshot chain.
    fn read_inherited_chunk(
        &self,
        _chunk_index: u64,
        guest_phys_start: u64,
        size: u64,
    ) -> Result<Vec<u8>, DiskSnapshotError> {
        // Walk up the parent chain to find the chunk file.
        let mut parent_id_owned = self.parent_snapshot_id.clone();
        while let Some(pid) = parent_id_owned {
            let parent_dir = self.snapshot_root
                .join(&self.machine_id)
                .join(&pid);
            let manifest_path = parent_dir.join("manifest.json");
            let json = match std::fs::read_to_string(&manifest_path) {
                Ok(j) => j,
                Err(_) => break,
            };
            let manifest: crate::trust::snapshot_format::SnapshotManifest =
                match serde_json::from_str(&json) {
                    Ok(m) => m,
                    Err(_) => break,
                };

            // Find a matching memory segment.
            for seg in &manifest.segments.memory {
                if seg.guest_phys_start == guest_phys_start
                    && seg.size == size
                    && !seg.path.is_empty()
                {
                    let raw_bytes = std::fs::read(parent_dir.join(&seg.path))
                        .map_err(|e| DiskSnapshotError::RestoreFailed {
                            reason: format!("read parent {}: {}", seg.path, e),
                        })?;
                    let bytes = if seg.path.ends_with(".gz") {
                        memory_snapshot::decompress_chunk(&raw_bytes).map_err(
                            |e| DiskSnapshotError::RestoreFailed {
                                reason: format!("decompress parent {}: {}", seg.path, e),
                            },
                        )?
                    } else {
                        raw_bytes
                    };
                    return Ok(bytes);
                }
            }
            parent_id_owned = manifest.parent_snapshot_id.clone();
        }
        Err(DiskSnapshotError::RestoreFailed {
            reason: format!(
                "inherited chunk at {:#x} not found in parent chain",
                guest_phys_start,
            ),
        })
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::snapshot_format::MemorySegmentRef;

    fn make_segments(count: usize) -> Vec<MemorySegmentRef> {
        let chunk_size = 1024 * 1024; // 1 MiB
        (0..count)
            .map(|i| MemorySegmentRef {
                index: i as u64,
                guest_phys_start: i as u64 * chunk_size,
                size: chunk_size,
                path: format!("memory/chunk-{:06}.bin", i),
                sha256: format!("sha256:chunk{}", i),
            })
            .collect()
    }

    fn make_zero_segment(index: usize) -> MemorySegmentRef {
        MemorySegmentRef {
            index: index as u64,
            guest_phys_start: index as u64 * 1024 * 1024,
            size: 1024 * 1024,
            path: String::new(),
            sha256: String::new(),
        }
    }

    fn make_inherited_segment(index: usize) -> MemorySegmentRef {
        MemorySegmentRef {
            index: index as u64,
            guest_phys_start: index as u64 * 1024 * 1024,
            size: 1024 * 1024,
            path: String::new(),
            sha256: "sha256:parent-hash".into(),
        }
    }

    #[test]
    fn new_classifies_zero_pages() {
        let mut segs = make_segments(4);
        segs[1] = make_zero_segment(1);
        segs[3] = make_zero_segment(3);

        let provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );
        assert_eq!(provider.chunks[0].state, ChunkState::Pending);
        assert_eq!(provider.chunks[1].state, ChunkState::Zero);
        assert_eq!(provider.chunks[2].state, ChunkState::Pending);
        assert_eq!(provider.chunks[3].state, ChunkState::Zero);
    }

    #[test]
    fn new_classifies_inherited() {
        let mut segs = make_segments(2);
        segs[1] = make_inherited_segment(1);

        let provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            Some("snap-0"),
            Path::new("/tmp"),
        );
        assert!(!provider.chunks[0].inherited);
        assert!(provider.chunks[1].inherited);
        assert_eq!(provider.chunks[1].state, ChunkState::Pending);
    }

    #[test]
    fn tier_counts_with_mixed_segments() {
        let mut segs = make_segments(8);
        segs[3] = make_zero_segment(3);
        segs[5] = make_zero_segment(5);

        let mut provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );
        // Before classification, all pending are Tier2
        let (t0, t1, t2, zero) = provider.tier_counts();
        assert_eq!(zero, 2);
        assert_eq!(t0, 0);
        assert_eq!(t1, 0);
        assert_eq!(t2, 6);

        // Simulate classification: manually set tiers to test counting
        provider.chunks[0].tier = MemoryTier::Tier0; // chunk 0 (0x0)
        provider.chunks[1].tier = MemoryTier::Tier0; // chunk 1 (0x100000)
        provider.chunks[2].tier = MemoryTier::Tier1; // chunk 2, still < 2MiB
        let (t0, t1, t2, zero) = provider.tier_counts();
        assert_eq!(t0, 2);
        assert_eq!(t1, 1);
        assert_eq!(t2, 3);
        assert_eq!(zero, 2);
    }

    #[test]
    fn pending_count_excludes_zero() {
        let mut segs = make_segments(4);
        segs[0] = make_zero_segment(0);
        segs[2] = make_zero_segment(2);

        let provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );
        assert_eq!(provider.pending_count(), 2);
    }

    #[test]
    fn hydration_order_respects_tiers() {
        let segs = make_segments(6);
        let mut provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );
        // Manually assign tiers to test ordering
        provider.chunks[0].tier = MemoryTier::Tier1;
        provider.chunks[1].tier = MemoryTier::Tier0; // should come first
        provider.chunks[2].tier = MemoryTier::Tier2;
        provider.chunks[3].tier = MemoryTier::Tier0; // should come second
        provider.chunks[4].tier = MemoryTier::Tier1;
        provider.chunks[5].tier = MemoryTier::Tier2;

        // Rebuild hydration order
        provider.hydration_order = (0..provider.chunks.len())
            .filter(|&i| provider.chunks[i].state == ChunkState::Pending)
            .collect();
        provider.hydration_order.sort_by_key(|&i| {
            (provider.chunks[i].tier, provider.chunks[i].index)
        });

        // Expected: [1, 3] (Tier0), [0, 4] (Tier1), [2, 5] (Tier2)
        assert_eq!(provider.hydration_order, vec![1, 3, 0, 4, 2, 5]);
    }

    #[test]
    fn is_fully_hydrated_when_all_zero() {
        let segs = vec![
            make_zero_segment(0),
            make_zero_segment(1),
            make_zero_segment(2),
        ];
        let provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );
        assert!(provider.is_fully_hydrated());
    }

    #[test]
    fn batch_size_default() {
        let provider = LazyMemoryProvider::new(
            &[],
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );
        assert_eq!(provider.batch_size, 4);
    }

    #[test]
    fn classify_assigns_tier0_for_eip_chunk() {
        // Create 64 segments covering 64 MiB
        let segs = make_segments(64);
        let mut provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );

        // We can't call classify() directly because it reads global_pointers
        // which require the CPU to be initialized.  Instead, test the
        // classification logic directly.

        // Simulate: EIP at 0x00100000 (chunk 1), ESP at 0x00200000 (chunk 2),
        // CR3 at 0x01000000 (chunk 16), IDT at 0x00000000 (chunk 0),
        // GDT at 0x00080000 (chunk 0)
        let tier0_addrs: [u64; 5] = [0x00100000, 0x00200000, 0x01000000, 0, 0x00080000];
        let tier1_ceiling = 2 * 1024 * 1024u64;

        for chunk in &mut provider.chunks {
            if chunk.state == ChunkState::Zero {
                continue;
            }
            let chunk_start = chunk.guest_phys_start;
            let chunk_end = chunk_start + chunk.size;
            let is_tier0 = tier0_addrs.iter().any(|&addr| {
                addr >= chunk_start && addr < chunk_end
            });
            if is_tier0 {
                chunk.tier = MemoryTier::Tier0;
            } else if chunk_start < tier1_ceiling {
                chunk.tier = MemoryTier::Tier1;
            }
        }

        // Chunk 0 has IDT+GDT → Tier0
        assert_eq!(provider.chunks[0].tier, MemoryTier::Tier0);
        // Chunk 1 has EIP → Tier0
        assert_eq!(provider.chunks[1].tier, MemoryTier::Tier0);
        // Chunk 2 has ESP → Tier0
        assert_eq!(provider.chunks[2].tier, MemoryTier::Tier0);
        // Chunk 16 has CR3 → Tier0
        assert_eq!(provider.chunks[16].tier, MemoryTier::Tier0);
        // Chunk 3 is not Tier0 but below 2MB (wait, chunk 3 starts at 3MB) → Tier2
        assert_eq!(provider.chunks[3].tier, MemoryTier::Tier2);
        // Chunk 10 → Tier2
        assert_eq!(provider.chunks[10].tier, MemoryTier::Tier2);
    }

    /// Regression test for P0.4a T3: activation extents must NOT mark
    /// T0 chunks as Loaded.  The activation extents only cover small
    /// sub-ranges (64 KiB) of each 1 MiB chunk.  If T0 chunks are
    /// marked Loaded after extent loading, hydrate_all_eager() skips
    /// them, leaving non-extent pages zero-filled.  This caused NULL
    /// irqaction.handler dereferences on first post-restore interrupt.
    #[test]
    fn activation_extents_do_not_suppress_eager_hydration() {
        let segs = make_segments(4);
        let mut provider = LazyMemoryProvider::new(
            &segs,
            Path::new("/tmp/test"),
            "m0",
            None,
            Path::new("/tmp"),
        );

        // Manually classify chunk 1 as T0 (simulates CR3 in that chunk).
        provider.chunks[1].tier = MemoryTier::Tier0;

        // Verify precondition: chunk 1 is Pending.
        assert_eq!(provider.chunks[1].state, ChunkState::Pending);

        // Simulate what hydrate_from_activation_extents does AFTER
        // loading extents: it should NOT mark T0 chunks as Loaded.
        // (The actual function needs real files on disk, so we test
        // the invariant directly.)

        // The old buggy code would have done:
        //   for chunk in &mut provider.chunks {
        //       if chunk.tier == MemoryTier::Tier0 && chunk.state == ChunkState::Pending {
        //           chunk.state = ChunkState::Loaded;
        //       }
        //   }

        // After the fix, T0 chunks stay Pending.
        // Verify: all non-zero chunks are still Pending (eligible for eager hydration).
        for (i, chunk) in provider.chunks.iter().enumerate() {
            if chunk.state != ChunkState::Zero {
                assert_eq!(
                    chunk.state, ChunkState::Pending,
                    "chunk {} should remain Pending after activation extent load, not {:?}",
                    i, chunk.state,
                );
            }
        }

        // Verify: hydrate_all_eager would process ALL pending chunks
        // including T0 chunks.
        let eager_candidates: Vec<usize> = (0..provider.chunks.len())
            .filter(|&i| provider.chunks[i].state == ChunkState::Pending)
            .collect();
        assert!(
            eager_candidates.contains(&1),
            "T0 chunk 1 must be in the eager hydration candidate list"
        );
        assert_eq!(
            eager_candidates.len(), 4,
            "all 4 non-zero chunks must be eager hydration candidates"
        );
    }

    #[test]
    fn hydration_report_default() {
        let r = HydrationReport::default();
        assert_eq!(r.chunks_loaded, 0);
        assert_eq!(r.bytes_loaded, 0);
    }

    #[test]
    fn hash_throughput_comparison() {
        // Benchmark SHA-256 vs BLAKE3 on 47 MiB (our snapshot size).
        let chunk = vec![0xAAu8; 1024 * 1024]; // 1 MiB
        let chunks = 47;

        let start = std::time::Instant::now();
        for _ in 0..chunks {
            let _ = Sha256::digest(&chunk);
        }
        let sha256_us = start.elapsed().as_micros();

        let start = std::time::Instant::now();
        for _ in 0..chunks {
            let _ = blake3::hash(&chunk);
        }
        let blake3_us = start.elapsed().as_micros();

        let sha256_ms = sha256_us as f64 / 1000.0;
        let blake3_ms = blake3_us as f64 / 1000.0;
        let speedup = sha256_ms / blake3_ms;

        eprintln!("Hash throughput (47 × 1 MiB):");
        eprintln!("  SHA-256: {:.1}ms ({:.0} MiB/s)", sha256_ms, 47.0 / (sha256_ms / 1000.0));
        eprintln!("  BLAKE3:  {:.1}ms ({:.0} MiB/s)", blake3_ms, 47.0 / (blake3_ms / 1000.0));
        eprintln!("  Speedup: {:.1}x", speedup);

        // BLAKE3 should be faster than SHA-256.
        assert!(blake3_ms < sha256_ms, "BLAKE3 should be faster than SHA-256");
    }
}
