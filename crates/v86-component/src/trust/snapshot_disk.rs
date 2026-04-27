//! Disk snapshot manager — orchestrates CPU/memory/device
//! serialization, manifest construction, integrity hashing, and
//! the atomic publish protocol from the Snapshot Subsystem v1
//! spec §8.
//!
//! ## Atomic publication protocol
//!
//!   1. Create temp directory under the snapshot root
//!   2. Write all binary segments (CPU, memory chunks, devices)
//!   3. Compute SHA-256 for each segment
//!   4. Build the manifest with segment hashes + integrity root
//!   5. Write manifest.json last (the commit point)
//!   6. Rename temp directory to final snapshot path
//!
//! If the process crashes before step 6, the snapshot is not
//! published — the temp directory is orphaned and harmless.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::canonicalize::digest_raw;
use super::cpu_snapshot::{self, CPU_SERIALIZATION_VERSION, CPU_SNAPSHOT_SIZE};
use super::device_wrappers;
use super::memory_snapshot;
use super::signing::{SignatureEntry, SignedEnvelope};
use super::snapshot_format::*;
use super::types::{
    DigestAlgorithm, SignatureAlgorithm, SnapshotKind, StorageAttachmentMode,
    TRUST_SCHEMA_VERSION,
};
use super::verify::{EnvelopeBuilder, SignatureVerifier, SignatureVerifyResult};

// ----------------------------------------------------------------
// DiskSnapshotManager
// ----------------------------------------------------------------

/// Orchestrates snapshot creation and restoration on the local
/// filesystem.
pub struct DiskSnapshotManager {
    snapshot_root: PathBuf,
    next_id: u64,
}

impl DiskSnapshotManager {
    pub fn new(snapshot_root: impl Into<PathBuf>) -> Self {
        Self {
            snapshot_root: snapshot_root.into(),
            next_id: 0,
        }
    }

    /// Build an [`ActivationManifest`] from a fully constructed
    /// [`SnapshotManifest`].  The activation manifest is a compact
    /// restore entry root that carries only refs and digests — no
    /// full segment indices.
    fn build_activation(
        manifest: &SnapshotManifest,
    ) -> ActivationManifest {
        Self::build_activation_with_refs(manifest, None, None)
    }

    fn build_activation_with_refs(
        manifest: &SnapshotManifest,
        block_restore_index_ref: Option<String>,
        memory_restore_index_ref: Option<String>,
    ) -> ActivationManifest {
        // CPU state ref: hash over all CPU segment hashes.
        let cpu_state = {
            let mut hasher = Sha256::new();
            let mut total: u64 = 0;
            for seg in &manifest.segments.cpu {
                hasher.update(seg.sha256.as_bytes());
                total += seg.size;
            }
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            ActivationStateRef {
                segment_count: manifest.segments.cpu.len() as u32,
                total_bytes: total,
                digest: format!("sha256:{}", hex),
            }
        };

        // Memory state ref: hash over all non-zero memory segment hashes.
        let memory_state = {
            let mut hasher = Sha256::new();
            let mut total: u64 = 0;
            for seg in &manifest.segments.memory {
                if !seg.sha256.is_empty() {
                    hasher.update(seg.sha256.as_bytes());
                }
                if !seg.path.is_empty() {
                    total += seg.size;
                }
            }
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            ActivationStateRef {
                segment_count: manifest.segments.memory.len() as u32,
                total_bytes: total,
                digest: format!("sha256:{}", hex),
            }
        };

        // Storage state ref.
        let storage_state = {
            let mut hasher = Sha256::new();
            let mut total: u64 = 0;
            for seg in &manifest.segments.storage {
                hasher.update(seg.sha256.as_bytes());
                total += seg.size;
            }
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            ActivationStateRef {
                segment_count: manifest.segments.storage.len() as u32,
                total_bytes: total,
                digest: format!("sha256:{}", hex),
            }
        };

        // Device state ref.
        let device_state = {
            let mut hasher = Sha256::new();
            let mut total: u64 = 0;
            for seg in &manifest.segments.devices {
                hasher.update(seg.sha256.as_bytes());
                total += seg.size;
            }
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            ActivationStateRef {
                segment_count: manifest.segments.devices.len() as u32,
                total_bytes: total,
                digest: format!("sha256:{}", hex),
            }
        };

        // Machine config hash — digest of the machine shape JSON.
        let machine_config_hash = {
            let shape_json = serde_json::to_string(&manifest.machine_shape)
                .unwrap_or_default();
            let hash = Sha256::digest(shape_json.as_bytes());
            let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
            format!("sha256:{}", hex)
        };

        // Activation integrity root — hash over all state ref digests.
        let integrity_root = {
            let mut hasher = Sha256::new();
            hasher.update(cpu_state.digest.as_bytes());
            hasher.update(memory_state.digest.as_bytes());
            hasher.update(storage_state.digest.as_bytes());
            hasher.update(device_state.digest.as_bytes());
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            format!("sha256:{}", hex)
        };

        ActivationManifest {
            format_version: ACTIVATION_FORMAT_VERSION,
            snapshot_ref: manifest.snapshot_id.clone(),
            machine_id: manifest.machine_id.clone(),
            parent_ref: manifest.parent_snapshot_id.clone(),
            machine_config_hash,
            cpu_state,
            memory_state,
            storage_state,
            device_state,
            block_restore_index_ref,
            memory_restore_index_ref,
            hotset_profile_ref: None,
            integrity_root,
            created_at: manifest.created_at.clone(),
        }
    }

    /// Emit fine-grained activation memory extents (R0.2d).
    ///
    /// Runs the activation analysis on current CPU state, maps
    /// touched pages to 64 KiB extents, extracts those regions
    /// from guest memory, and writes them as separate files.
    ///
    /// # Safety
    ///
    /// Reads from guest memory via `memory::mem8`. CPU state must
    /// be valid in global_pointers.
    unsafe fn emit_activation_extents(
        &self,
        snap_dir: &Path,
        memory_bytes: u64,
    ) -> Result<Option<MemoryActivationIndex>, DiskSnapshotError> {
        use v86_core::cpu::memory;

        if memory::mem8.is_null() {
            return Ok(None);
        }

        let census = crate::activation_analysis::analyze_activation_set();
        let extent_size = ACTIVATION_EXTENT_SIZE;

        // Map touched pages to 64 KiB extent-aligned regions.
        let mut extent_starts: Vec<u64> = census.pages.iter()
            .map(|p| (p.phys_addr / extent_size) * extent_size)
            .collect();
        extent_starts.sort_unstable();
        extent_starts.dedup();

        // Filter out extents beyond guest memory.
        extent_starts.retain(|&start| start < memory_bytes);

        if extent_starts.is_empty() {
            return Ok(None);
        }

        // Create activation directory.
        let act_dir = snap_dir.join("activation");
        std::fs::create_dir_all(&act_dir)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("mkdir activation: {}", e),
            })?;

        let mut extents = Vec::with_capacity(extent_starts.len());
        for &start in &extent_starts {
            let size = extent_size.min(memory_bytes - start);
            let slice = std::slice::from_raw_parts(
                memory::mem8.add(start as usize),
                size as usize,
            );

            let hash = {
                let h = Sha256::digest(slice);
                let hex: String = h.iter().map(|b| format!("{:02x}", b)).collect();
                format!("sha256:{}", hex)
            };

            let filename = format!("extent-{:08x}.bin", start);
            let path = format!("activation/{}", filename);
            std::fs::write(act_dir.join(&filename), slice)
                .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                    reason: format!("write {}: {}", path, e),
                })?;

            extents.push(ActivationExtent {
                guest_phys_start: start,
                size,
                path,
                sha256: hash,
            });
        }

        // Integrity digest over all extent hashes.
        let integrity_digest = {
            let mut hasher = Sha256::new();
            for ext in &extents {
                hasher.update(ext.sha256.as_bytes());
            }
            let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            format!("sha256:{}", hex)
        };

        let index = MemoryActivationIndex {
            format_version: MEMORY_ACTIVATION_INDEX_VERSION,
            extent_size,
            extents,
            integrity_digest,
        };

        // Write the index.
        let index_json = index.to_json().map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("activation index: {}", e),
            }
        })?;
        std::fs::write(snap_dir.join("memory-activation-index.json"), &index_json)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write activation index: {}", e),
            })?;

        eprintln!(
            "snapshot: emitted {} activation extents ({} KiB) in {} × {} KiB",
            index.extents.len(),
            index.extents.iter().map(|e| e.size).sum::<u64>() / 1024,
            index.extents.len(),
            extent_size / 1024,
        );

        Ok(Some(index))
    }

    /// Create a quiesced snapshot of the current machine state.
    ///
    /// # Safety
    ///
    /// The caller must ensure the vCPU is quiesced — no concurrent
    /// execution, no in-flight timer callbacks, no device mutation.
    pub unsafe fn create_snapshot(
        &mut self,
        machine_id: &str,
        memory_bytes: u64,
        firmware_kind: &str,
        firmware_sha256: &str,
        device_serializers: &[&dyn DeviceSnapshotWriter],
        parent_snapshot_id: Option<&str>,
        include_storage_overlay: bool,
        compress_memory: bool,
    ) -> Result<SnapshotRef, DiskSnapshotError> {
        self.next_id += 1;
        let snapshot_id = format!("snap-{}-{:04}", machine_id, self.next_id);

        let final_dir = self
            .snapshot_root
            .join(machine_id)
            .join(&snapshot_id);
        let temp_dir = self
            .snapshot_root
            .join(machine_id)
            .join(format!(".tmp-{}", snapshot_id));

        // Step 1: create temp directory tree
        std::fs::create_dir_all(temp_dir.join("cpu"))
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("mkdir cpu: {}", e),
            })?;
        std::fs::create_dir_all(temp_dir.join("memory"))
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("mkdir memory: {}", e),
            })?;
        std::fs::create_dir_all(temp_dir.join("devices"))
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("mkdir devices: {}", e),
            })?;

        // Step 2a: CPU state
        let cpu_path = "cpu/vcpu0.bin";
        let cpu_bytes = {
            let mut buf = Vec::with_capacity(CPU_SNAPSHOT_SIZE);
            cpu_snapshot::save_cpu_state(&mut buf).map_err(|e| {
                DiskSnapshotError::SerializationFailed {
                    device_id: "cpu".into(),
                    reason: e.to_string(),
                }
            })?;
            buf
        };
        let cpu_hash = digest_raw(&cpu_bytes);
        std::fs::write(temp_dir.join(cpu_path), &cpu_bytes)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write cpu: {}", e),
            })?;

        // Step 2a-bis: firmware window (ROM overlay above RAM)
        let fw_path = "cpu/firmware-window.bin";
        let fw_bytes = {
            let mut buf = Vec::new();
            memory_snapshot::save_firmware_window(&mut buf).map_err(|e| {
                DiskSnapshotError::SerializationFailed {
                    device_id: "firmware-window".into(),
                    reason: e.to_string(),
                }
            })?;
            buf
        };
        let fw_hash = digest_raw(&fw_bytes);
        std::fs::write(temp_dir.join(fw_path), &fw_bytes)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write firmware window: {}", e),
            })?;

        // Step 2b: memory chunks (with zero-page elimination +
        // incremental dedup against parent snapshot)
        let chunk_plan = memory_snapshot::chunk_plan(memory_bytes);
        let parent_chunk_hashes = self.load_parent_chunk_hashes(
            machine_id,
            parent_snapshot_id,
            &chunk_plan,
        );
        let mut mem_refs = Vec::with_capacity(chunk_plan.len());
        let mut elided_zero = 0u64;
        let mut elided_unchanged = 0u64;
        for (idx, (start, size)) in chunk_plan.iter().enumerate() {
            // Zero-page elimination (cheapest check first)
            if memory_snapshot::is_chunk_zero(*start, *size) {
                elided_zero += 1;
                mem_refs.push(MemorySegmentRef {
                    index: idx as u64,
                    guest_phys_start: *start,
                    size: *size,
                    path: String::new(),
                    sha256: String::new(),
                });
                continue;
            }
            // Serialize the chunk
            let mut raw_buf = Vec::with_capacity(*size as usize);
            memory_snapshot::save_memory_chunk(&mut raw_buf, *start, *size)
                .map_err(|e| {
                    DiskSnapshotError::SerializationFailed {
                        device_id: "memory".into(),
                        reason: e.to_string(),
                    }
                })?;
            // Compute hash for dedup comparison
            let raw_hash = digest_raw(&raw_buf);
            // Incremental dedup: if this chunk is unchanged from
            // the parent, skip writing — the restore path will
            // read it from the parent instead.
            if let Some(parent_hash) = parent_chunk_hashes.get(&(idx as u64)) {
                if *parent_hash == raw_hash {
                    elided_unchanged += 1;
                    mem_refs.push(MemorySegmentRef {
                        index: idx as u64,
                        guest_phys_start: *start,
                        size: *size,
                        path: String::new(),
                        sha256: raw_hash,
                    });
                    continue;
                }
            }
            // Write the chunk (optionally compressed)
            let (path, write_buf) = if compress_memory {
                let compressed = memory_snapshot::compress_chunk(&raw_buf);
                (format!("memory/chunk-{:06}.bin.gz", idx), compressed)
            } else {
                (format!("memory/chunk-{:06}.bin", idx), raw_buf)
            };
            let hash = digest_raw(&write_buf);
            std::fs::write(temp_dir.join(&path), &write_buf)
                .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                    reason: format!("write {}: {}", path, e),
                })?;
            mem_refs.push(MemorySegmentRef {
                index: idx as u64,
                guest_phys_start: *start,
                size: *size,
                path,
                sha256: hash,
            });
        }
        if elided_zero > 0 || elided_unchanged > 0 {
            eprintln!(
                "snapshot: elided {} zero + {} unchanged chunks ({} MiB saved)",
                elided_zero,
                elided_unchanged,
                (elided_zero + elided_unchanged)
                    * (super::snapshot_format::DEFAULT_MEMORY_CHUNK_BYTES
                        / (1024 * 1024)),
            );
        }

        // Step 2b-bis: activation memory extents (R0.2d)
        // Run activation analysis on the just-captured CPU state to
        // determine which 64 KiB regions are in the T0 activation set.
        // Extract those regions directly from guest memory and store
        // them as separate verified files.
        let activation_index = unsafe {
            self.emit_activation_extents(&temp_dir, memory_bytes)?
        };
        let activation_index_ref = activation_index.as_ref().map(|idx| {
            idx.integrity_digest.clone()
        });

        // Step 2c: device state
        let mut device_descs = Vec::new();
        let mut device_refs = Vec::new();
        for dev in device_serializers {
            let path = format!("devices/{}.bin", dev.device_id());
            let mut buf = Vec::new();
            dev.save(&mut buf).map_err(|e| {
                DiskSnapshotError::SerializationFailed {
                    device_id: dev.device_id().into(),
                    reason: format!("{}", e),
                }
            })?;
            let hash = digest_raw(&buf);
            let size = buf.len() as u64;
            std::fs::write(temp_dir.join(&path), &buf)
                .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                    reason: format!("write {}: {}", path, e),
                })?;
            device_descs.push(DeviceSnapshotDescriptor {
                device_id: dev.device_id().into(),
                kind: dev.kind().into(),
                serialization_version: dev.serialization_version(),
            });
            device_refs.push(DeviceSegmentRef {
                device_id: dev.device_id().into(),
                path,
                size,
                sha256: hash,
            });
        }

        // Step 2d: storage overlay (Phase S2)
        let mut storage_refs = Vec::new();
        let mut includes_overlay = false;
        let mut block_index_ref: Option<String> = None;
        if include_storage_overlay {
            std::fs::create_dir_all(temp_dir.join("storage"))
                .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                    reason: format!("mkdir storage: {}", e),
                })?;
            let base_hash = device_wrappers::disk_content_hash();
            let overlay_path = "storage/overlay-0.bin";
            let mut buf = Vec::new();
            let size = device_wrappers::save_disk_overlay(&mut buf)
                .map_err(|e| DiskSnapshotError::SerializationFailed {
                    device_id: "ide0-disk".into(),
                    reason: e.to_string(),
                })?;
            if size > 0 {
                let hash = digest_raw(&buf);
                std::fs::write(temp_dir.join(overlay_path), &buf)
                    .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                        reason: format!("write overlay: {}", e),
                    })?;

                // R0.1c: build and write block restore index
                let block_index = crate::block_restore::BlockRestoreIndex::build(
                    "disk0",
                    &buf,
                    crate::storage::types::DEFAULT_CHUNK_SIZE as u64,
                    &base_hash,
                );
                let block_index_json = block_index.to_json().map_err(|e| {
                    DiskSnapshotError::ManifestInvalid {
                        reason: format!("block restore index: {}", e),
                    }
                })?;
                std::fs::write(
                    temp_dir.join("block-restore-index.json"),
                    &block_index_json,
                )
                .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                    reason: format!("write block restore index: {}", e),
                })?;
                block_index_ref = Some(block_index.integrity_digest.clone());

                storage_refs.push(StorageSegmentRef {
                    attachment_id: "disk0".into(),
                    mode: StorageAttachmentMode::Overlay,
                    base_image_sha256: base_hash,
                    path: overlay_path.into(),
                    size,
                    sha256: hash,
                });
                includes_overlay = true;
            }
        }

        // Step 3: compute integrity root over all segment hashes
        let root_hash = {
            let mut hasher = Sha256::new();
            hasher.update(cpu_hash.as_bytes());
            hasher.update(fw_hash.as_bytes());
            for mr in &mem_refs {
                if !mr.sha256.is_empty() {
                    hasher.update(mr.sha256.as_bytes());
                }
            }
            for dr in &device_refs {
                hasher.update(dr.sha256.as_bytes());
            }
            for sr in &storage_refs {
                hasher.update(sr.sha256.as_bytes());
            }
            let hash = hasher.finalize();
            let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
            format!("sha256:{}", hex)
        };

        // Step 3b: capture contract validation (R0.5)
        let capture_report = crate::capture_contract::validate_capture();
        capture_report.report();

        // Step 4: build manifest
        let manifest = SnapshotManifest {
            schema_version: TRUST_SCHEMA_VERSION,
            snapshot_id: snapshot_id.clone(),
            machine_id: machine_id.into(),
            parent_snapshot_id: parent_snapshot_id.map(String::from),
            created_at: format!("seq-{}", self.next_id),
            snapshot_kind: SnapshotKind::Quiesced,
            runtime: RuntimeInfo::default(),
            machine_shape: MachineShapeDescriptor {
                guest_arch: "x86_32".into(),
                cpu_model: "v86-compatible-v1".into(),
                vcpu_count: 1,
                memory_bytes,
                firmware: FirmwareRef {
                    kind: firmware_kind.into(),
                    sha256: firmware_sha256.into(),
                },
                devices: device_descs,
            },
            segments: SegmentIndex {
                cpu: vec![
                    CpuSegmentRef {
                        vcpu_id: 0,
                        path: cpu_path.into(),
                        size: cpu_bytes.len() as u64,
                        sha256: cpu_hash,
                    },
                    CpuSegmentRef {
                        vcpu_id: 0,
                        path: fw_path.into(),
                        size: fw_bytes.len() as u64,
                        sha256: fw_hash,
                    },
                ],
                memory: mem_refs,
                devices: device_refs,
                storage: storage_refs,
            },
            integrity: IntegrityRecord {
                hash_algorithm: DigestAlgorithm::Sha256,
                root_algorithm: "sha256-linear-v1".into(),
                root: root_hash.clone(),
            },
            measurement: MeasurementRefs::default(),
            flags: SnapshotFlags {
                compressed: compress_memory,
                includes_storage_overlay: includes_overlay,
                capture_class: capture_report.capture_class.name().into(),
                activation_safe: capture_report.activation_safe,
                ..SnapshotFlags::default()
            },
            disk_attachments: None,
        };

        // Step 5a: write activation manifest (compact restore root)
        let activation = Self::build_activation_with_refs(
            &manifest, block_index_ref, activation_index_ref,
        );
        let activation_json = activation.to_json().map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("activation manifest: {}", e),
            }
        })?;
        std::fs::write(temp_dir.join("activation.json"), &activation_json)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write activation: {}", e),
            })?;

        // Step 5b: write full manifest last (commit point)
        let manifest_json = manifest.to_json().map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: e.to_string(),
            }
        })?;
        std::fs::write(temp_dir.join("manifest.json"), &manifest_json)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write manifest: {}", e),
            })?;

        // Step 6: atomic rename
        if final_dir.exists() {
            return Err(DiskSnapshotError::AtomicPublishFailed {
                reason: format!("snapshot dir already exists: {:?}", final_dir),
            });
        }
        std::fs::rename(&temp_dir, &final_dir).map_err(|e| {
            DiskSnapshotError::AtomicPublishFailed {
                reason: format!("rename {:?} -> {:?}: {}", temp_dir, final_dir, e),
            }
        })?;

        Ok(SnapshotRef {
            snapshot_id,
            machine_id: machine_id.into(),
            path: final_dir.to_string_lossy().into(),
            root_hash,
        })
    }

    /// Verify a snapshot's integrity by re-hashing all segments
    /// and comparing against the manifest.
    pub fn verify_snapshot(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<SnapshotVerifyReport, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let manifest = self.read_manifest(&snap_dir)?;
        let mut mismatches = Vec::new();

        // Verify CPU segments
        for seg in &manifest.segments.cpu {
            self.verify_segment(&snap_dir, &seg.path, &seg.sha256, &mut mismatches)?;
        }
        // Verify memory segments (skip elided zero-page chunks)
        for seg in &manifest.segments.memory {
            if seg.path.is_empty() {
                continue;
            }
            self.verify_segment(&snap_dir, &seg.path, &seg.sha256, &mut mismatches)?;
        }
        // Verify device segments
        for seg in &manifest.segments.devices {
            self.verify_segment(&snap_dir, &seg.path, &seg.sha256, &mut mismatches)?;
        }
        // Verify storage segments
        for seg in &manifest.segments.storage {
            self.verify_segment(&snap_dir, &seg.path, &seg.sha256, &mut mismatches)?;
        }

        Ok(SnapshotVerifyReport {
            snapshot_id: snapshot_id.into(),
            valid: mismatches.is_empty(),
            mismatches,
        })
    }

    /// Verify only the activation-critical set: activation manifest,
    /// CPU segments, and device segments.  Memory and storage
    /// segments are deferred to verify-before-hydrate.
    ///
    /// Returns the same report structure as `verify_snapshot` but
    /// only covers the activation-critical subset.
    pub fn verify_activation_set(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<SnapshotVerifyReport, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);

        // Verify activation manifest integrity first.
        let activation = self.read_activation(&snap_dir)?;
        if !Self::verify_activation(&activation) {
            return Ok(SnapshotVerifyReport {
                snapshot_id: snapshot_id.into(),
                valid: false,
                mismatches: vec![
                    "activation manifest integrity root mismatch".into(),
                ],
            });
        }

        // Read the full manifest for segment paths.
        let manifest = self.read_manifest(&snap_dir)?;
        let mut mismatches = Vec::new();

        // Verify CPU segments (activation-critical).
        for seg in &manifest.segments.cpu {
            self.verify_segment(&snap_dir, &seg.path, &seg.sha256, &mut mismatches)?;
        }
        // Verify device segments (activation-critical).
        for seg in &manifest.segments.devices {
            self.verify_segment(&snap_dir, &seg.path, &seg.sha256, &mut mismatches)?;
        }

        // Memory and storage segments are NOT verified here.
        // They will be verified on-demand by the lazy providers.

        Ok(SnapshotVerifyReport {
            snapshot_id: snapshot_id.into(),
            valid: mismatches.is_empty(),
            mismatches,
        })
    }

    /// Restore CPU + memory state from a verified snapshot.
    ///
    /// # Safety
    ///
    /// vCPU must be quiesced.  Memory must already be allocated
    /// at the size recorded in the manifest.
    pub unsafe fn restore_snapshot(
        &self,
        machine_id: &str,
        snapshot_id: &str,
        device_loaders: &mut [&mut dyn DeviceSnapshotLoader],
    ) -> Result<SnapshotManifest, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let manifest = self.read_manifest(&snap_dir)?;

        // Restore CPU + firmware window
        for seg in &manifest.segments.cpu {
            let bytes = std::fs::read(snap_dir.join(&seg.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read {}: {}", seg.path, e),
                })?;
            if seg.path.contains("firmware-window") {
                memory_snapshot::load_firmware_window(
                    &mut bytes.as_slice(),
                )
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("load firmware window: {}", e),
                })?;
            } else {
                cpu_snapshot::load_cpu_state(&mut bytes.as_slice())
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("load cpu: {}", e),
                    })?;
            }
        }

        // Restore memory.  Three cases per chunk:
        //   1. path is empty + hash is empty → zero page, skip
        //      (allocate_memory already zeros)
        //   2. path is empty + hash is non-empty → inherited from
        //      parent, read from the parent snapshot chain
        //   3. path is non-empty → read from this snapshot
        for seg in &manifest.segments.memory {
            if seg.path.is_empty() && seg.sha256.is_empty() {
                continue; // zero page
            }
            if seg.path.is_empty() && !seg.sha256.is_empty() {
                // Inherited from parent — walk chain to find
                // the chunk on disk.
                let chunk_bytes = self.read_inherited_chunk(
                    machine_id,
                    manifest.parent_snapshot_id.as_deref(),
                    seg.index,
                    seg.guest_phys_start,
                    seg.size,
                )?;
                memory_snapshot::load_memory_chunk(
                    &mut chunk_bytes.as_slice(),
                    seg.guest_phys_start,
                    seg.size,
                )
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!(
                        "load inherited chunk {}: {}",
                        seg.index, e,
                    ),
                })?;
                continue;
            }
            let raw_bytes = std::fs::read(snap_dir.join(&seg.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read {}: {}", seg.path, e),
                })?;
            let bytes = if seg.path.ends_with(".gz") {
                memory_snapshot::decompress_chunk(&raw_bytes).map_err(
                    |e| DiskSnapshotError::RestoreFailed {
                        reason: format!("decompress {}: {}", seg.path, e),
                    },
                )?
            } else {
                raw_bytes
            };
            memory_snapshot::load_memory_chunk(
                &mut bytes.as_slice(),
                seg.guest_phys_start,
                seg.size,
            )
            .map_err(|e| DiskSnapshotError::RestoreFailed {
                reason: format!("load memory chunk {}: {}", seg.index, e),
            })?;
        }

        // Restore storage overlays (skip when external disk is provided
        // via V86_DISK — the FileBlockDevice is already installed).
        let skip_disk_overlay = std::env::var("V86_SKIP_DISK_OVERLAY").is_ok();
        for seg in &manifest.segments.storage {
            if seg.mode == StorageAttachmentMode::Overlay {
                if skip_disk_overlay {
                    eprintln!("v86 restore: skipping disk overlay (external disk attached)");
                    continue;
                }
                let bytes = std::fs::read(snap_dir.join(&seg.path))
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("read {}: {}", seg.path, e),
                    })?;
                device_wrappers::load_disk_overlay(
                    &mut bytes.as_slice(),
                    seg.size,
                )
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("load overlay {}: {}", seg.attachment_id, e),
                })?;
            }
        }

        // Restore devices
        let device_map: BTreeMap<&str, &DeviceSegmentRef> = manifest
            .segments
            .devices
            .iter()
            .map(|d| (d.device_id.as_str(), d))
            .collect();
        for loader in device_loaders.iter_mut() {
            if let Some(seg) = device_map.get(loader.device_id()) {
                let bytes = std::fs::read(snap_dir.join(&seg.path))
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("read {}: {}", seg.path, e),
                    })?;
                loader.load(&mut bytes.as_slice()).map_err(|e| {
                    DiskSnapshotError::RestoreFailed {
                        reason: format!(
                            "load device {}: {}",
                            loader.device_id(),
                            e,
                        ),
                    }
                })?;
            }
        }

        Ok(manifest)
    }

    /// Timed variant of [`restore_snapshot`] that records per-phase
    /// latency and byte counts into a [`RestoreTimer`].
    ///
    /// # Safety
    ///
    /// Same requirements as `restore_snapshot`.
    pub unsafe fn restore_snapshot_timed(
        &self,
        machine_id: &str,
        snapshot_id: &str,
        device_loaders: &mut [&mut dyn DeviceSnapshotLoader],
        timer: &mut crate::restore_timing::RestoreTimer,
        memory_policy: crate::hotset_policy::MemoryHotSetPolicy,
        block_policy: crate::hotset_policy::BlockHotSetPolicy,
    ) -> Result<(
        SnapshotManifest,
        crate::lazy_memory::LazyMemoryProvider,
        Option<crate::block_restore::LazyBlockProvider>,
    ), DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);

        // Phase 1: load the compact activation manifest (sole entry root).
        timer.begin("activation-read");
        let activation = self.read_activation(&snap_dir);
        timer.end();

        if let Ok(ref act) = activation {
            // Verify activation integrity before proceeding.
            timer.begin("activation-verify");
            if !Self::verify_activation(act) {
                timer.end();
                return Err(DiskSnapshotError::RestoreFailed {
                    reason: "activation manifest integrity check failed".into(),
                });
            }
            timer.end();
            eprintln!(
                "v86 restore: activation manifest OK — cpu={} mem={} stor={} dev={} segments",
                act.cpu_state.segment_count,
                act.memory_state.segment_count,
                act.storage_state.segment_count,
                act.device_state.segment_count,
            );
        } else {
            // Fallback: activation.json missing (pre-R0.1b snapshot).
            eprintln!("v86 restore: no activation.json, falling back to full manifest");
        }

        // Phase 2: load the full snapshot manifest for segment paths.
        timer.begin("extended-manifest-read");
        let manifest = self.read_manifest(&snap_dir)?;
        timer.end();

        // Restore CPU + firmware window
        timer.begin("cpu-restore");
        let mut cpu_bytes_total: u64 = 0;
        for seg in &manifest.segments.cpu {
            let bytes = std::fs::read(snap_dir.join(&seg.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read {}: {}", seg.path, e),
                })?;
            cpu_bytes_total += bytes.len() as u64;
            if seg.path.contains("firmware-window") {
                memory_snapshot::load_firmware_window(
                    &mut bytes.as_slice(),
                )
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("load firmware window: {}", e),
                })?;
            } else {
                cpu_snapshot::load_cpu_state(&mut bytes.as_slice())
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("load cpu: {}", e),
                    })?;
            }
        }
        timer.end_with_bytes(cpu_bytes_total);

        // Lazy memory restore (R0.1f): bind provider, classify,
        // hydrate only hot pages before resume.
        timer.begin("memory-bind");
        let mut mem_provider = crate::lazy_memory::LazyMemoryProvider::new(
            &manifest.segments.memory,
            &snap_dir,
            machine_id,
            manifest.parent_snapshot_id.as_deref(),
            &self.snapshot_root,
        );
        // Classify tiers using the selected memory hot-set policy.
        mem_provider.classify_with_policy(memory_policy);
        eprintln!(
            "v86 restore: memory policy: {}",
            memory_policy.name(),
        );
        let (t0, t1, t2, zero) = mem_provider.tier_counts();
        timer.end();
        eprintln!(
            "v86 restore: memory tiers — T0={} T1={} T2={} zero={}",
            t0, t1, t2, zero,
        );
        for _ in 0..zero {
            timer.record_zero_page();
        }

        // Hydrate Tier 0 (resume-critical pages).
        // R0.2d: prefer fine-grained activation extents if available.
        timer.begin("activation-index-read");
        let act_index = self.read_memory_activation_index(&snap_dir);
        timer.end();

        timer.begin("hot-page-prefetch");
        let mut hot_bytes = 0u64;
        if let Ok(ref idx) = act_index {
            if idx.verify_integrity() {
                // Fine-grained activation path — verify+hydrate 64 KiB extents.
                let act_report = mem_provider.hydrate_from_activation_extents(
                    idx, &snap_dir,
                )?;
                hot_bytes += act_report.bytes_loaded;
                eprintln!(
                    "v86 restore: activation extents — {} extents, {} bytes, {} remaining",
                    act_report.chunks_loaded, act_report.bytes_loaded,
                    mem_provider.pending_count(),
                );
            } else {
                eprintln!("v86 restore: activation index integrity failed, falling back to coarse T0");
                let t0_report = mem_provider.hydrate_tier0()?;
                hot_bytes += t0_report.bytes_loaded;
            }
        } else {
            // No activation index — fall back to coarse T0 hydration.
            eprintln!("v86 restore: no activation index, using coarse T0 hydration");
            let t0_report = mem_provider.hydrate_tier0()?;
            hot_bytes += t0_report.bytes_loaded;
        }
        // R0.6: when paging is enabled, partial memory hydration is
        // unsafe — the page fault handler needs all page table pages
        // and kernel text/data hydrated.  Without demand paging in the
        // emulator core, we must hydrate ALL remaining chunks before
        // resume.  Activation-first VERIFICATION is still valid (saves
        // ~60ms), but memory HYDRATION must be complete.
        let paging_enabled = {
            let cr0 = *v86_core::cpu::global_pointers::cr.add(0) as u64;
            cr0 & 0x8000_0000 != 0
        };

        if paging_enabled {
            // R1.2: Eager hydration for paged guests.
            // Single-pass: read file → hash → load into RAM.
            // With V86_SKIP_COLD_VERIFY=1, skip hashing of non-
            // activation chunks for faster restore (weaker trust).
            let skip_cold_verify = std::env::var("V86_SKIP_COLD_VERIFY")
                .map_or(false, |v| v == "1");
            if skip_cold_verify {
                eprintln!("v86 restore: SKIP_COLD_VERIFY — loading without hash verification");
            }
            let eager_report = if skip_cold_verify {
                mem_provider.hydrate_all_no_verify()?
            } else {
                mem_provider.hydrate_all_eager()?
            };
            hot_bytes += eager_report.bytes_loaded;
            timer.end_with_bytes(hot_bytes);
            eprintln!(
                "v86 restore: paging enabled — eager load: {} bytes, {} pending verify",
                hot_bytes, mem_provider.pending_verify_count(),
            );
        } else {
            // Non-paged guests: lazy hydration is safe.
            let t1_report = mem_provider.hydrate_tier(
                crate::lazy_memory::MemoryTier::Tier1,
            )?;
            hot_bytes += t1_report.bytes_loaded;
            timer.end_with_bytes(hot_bytes);
            eprintln!(
                "v86 restore: paging disabled — lazy hydration: {} bytes, T1: {} chunks, {} deferred",
                hot_bytes,
                t1_report.chunks_loaded,
                mem_provider.pending_count(),
            );
        }

        // P0.4a invariant: every Loaded chunk must have full provenance.
        mem_provider.assert_hydration_integrity();

        // Lazy storage restore (R0.1c/d): load block index, bind
        // provider, prefetch hot chunks, defer cold.
        timer.begin("block-index-read");
        let block_index = self.read_block_index(&snap_dir);
        timer.end();

        let mut block_provider: Option<crate::block_restore::LazyBlockProvider> = None;
        if let Ok(index) = block_index {
            timer.begin("block-bind");
            if !index.verify_integrity() {
                timer.end();
                return Err(DiskSnapshotError::RestoreFailed {
                    reason: "block restore index integrity check failed".into(),
                });
            }
            // Find the overlay file path from the storage segment.
            let overlay_path = manifest.segments.storage
                .iter()
                .find(|s| s.mode == StorageAttachmentMode::Overlay)
                .map(|s| snap_dir.join(&s.path));
            if let Some(ref ov_path) = overlay_path {
                let mut provider = crate::block_restore::LazyBlockProvider::new(
                    index, ov_path,
                );
                timer.end();

                // Prefetch hot blocks using the selected policy.
                timer.begin("block-hot-prefetch");
                eprintln!(
                    "v86 restore: block policy: {}",
                    block_policy.name(),
                );
                let hot_report = provider.hydrate_by_policy(&block_policy)
                    .map_err(|e| {
                        DiskSnapshotError::RestoreFailed {
                            reason: format!("block hot prefetch: {}", e),
                        }
                    })?;
                timer.end_with_bytes(hot_report.bytes_loaded);
                eprintln!(
                    "v86 restore: block hot prefetch — {} chunks, {} bytes, {} remaining",
                    hot_report.chunks_loaded, hot_report.bytes_loaded,
                    provider.pending_count(),
                );
                block_provider = Some(provider);
            } else {
                timer.end();
            }
        } else {
            // No block index — fall back to eager storage restore.
            eprintln!("v86 restore: no block restore index, falling back to eager storage");
            timer.begin("storage-restore-eager");
            let mut storage_bytes: u64 = 0;
            for seg in &manifest.segments.storage {
                if seg.mode == StorageAttachmentMode::Overlay {
                    let bytes = std::fs::read(snap_dir.join(&seg.path))
                        .map_err(|e| DiskSnapshotError::RestoreFailed {
                            reason: format!("read {}: {}", seg.path, e),
                        })?;
                    storage_bytes += bytes.len() as u64;
                    device_wrappers::load_disk_overlay(
                        &mut bytes.as_slice(),
                        seg.size,
                    )
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("load overlay {}: {}", seg.attachment_id, e),
                    })?;
                }
            }
            timer.end_with_bytes(storage_bytes);
        }

        // Restore devices
        timer.begin("device-restore");
        let mut device_bytes: u64 = 0;
        let device_map: BTreeMap<&str, &DeviceSegmentRef> = manifest
            .segments
            .devices
            .iter()
            .map(|d| (d.device_id.as_str(), d))
            .collect();
        for loader in device_loaders.iter_mut() {
            if let Some(seg) = device_map.get(loader.device_id()) {
                let bytes = std::fs::read(snap_dir.join(&seg.path))
                    .map_err(|e| DiskSnapshotError::RestoreFailed {
                        reason: format!("read {}: {}", seg.path, e),
                    })?;
                device_bytes += bytes.len() as u64;
                loader.load(&mut bytes.as_slice()).map_err(|e| {
                    DiskSnapshotError::RestoreFailed {
                        reason: format!(
                            "load device {}: {}",
                            loader.device_id(),
                            e,
                        ),
                    }
                })?;
            }
        }
        timer.end_with_bytes(device_bytes);

        Ok((manifest, mem_provider, block_provider))
    }

    /// List snapshot ids for a machine.
    pub fn list_snapshots(
        &self,
        machine_id: &str,
    ) -> Result<Vec<String>, DiskSnapshotError> {
        let machine_dir = self.snapshot_root.join(machine_id);
        if !machine_dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(&machine_dir).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read_dir: {}", e),
            }
        })? {
            let entry = entry.map_err(|e| DiskSnapshotError::ManifestInvalid {
                reason: format!("dir entry: {}", e),
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && entry.path().join("manifest.json").exists() {
                ids.push(name);
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Produce a structured inspection report for a snapshot.
    /// Reads the manifest and computes verification status without
    /// modifying any state.
    pub fn inspect_snapshot(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<SnapshotInspectReport, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let manifest = self.read_manifest(&snap_dir)?;
        let verify = self.verify_snapshot(machine_id, snapshot_id)?;

        let total_segment_bytes: u64 = manifest
            .segments
            .cpu
            .iter()
            .map(|s| s.size)
            .sum::<u64>()
            + manifest.segments.memory.iter().map(|s| s.size).sum::<u64>()
            + manifest
                .segments
                .devices
                .iter()
                .map(|s| s.size)
                .sum::<u64>()
            + manifest
                .segments
                .storage
                .iter()
                .map(|s| s.size)
                .sum::<u64>();

        Ok(SnapshotInspectReport {
            snapshot_id: snapshot_id.into(),
            machine_id: machine_id.into(),
            parent_snapshot_id: manifest.parent_snapshot_id.clone(),
            created_at: manifest.created_at.clone(),
            snapshot_kind: manifest.snapshot_kind,
            schema_version: manifest.schema_version,
            guest_arch: manifest.machine_shape.guest_arch.clone(),
            cpu_model: manifest.machine_shape.cpu_model.clone(),
            vcpu_count: manifest.machine_shape.vcpu_count,
            memory_bytes: manifest.machine_shape.memory_bytes,
            firmware_kind: manifest.machine_shape.firmware.kind.clone(),
            device_count: manifest.machine_shape.devices.len(),
            device_ids: manifest
                .machine_shape
                .devices
                .iter()
                .map(|d| d.device_id.clone())
                .collect(),
            cpu_segments: manifest.segments.cpu.len(),
            memory_chunks: manifest.segments.memory.len(),
            device_segments: manifest.segments.devices.len(),
            storage_segments: manifest.segments.storage.len(),
            total_segment_bytes,
            integrity_root: manifest.integrity.root.clone(),
            includes_storage_overlay: manifest.flags.includes_storage_overlay,
            signed: manifest.flags.signed,
            compressed: manifest.flags.compressed,
            integrity_valid: verify.valid,
            integrity_mismatches: verify.mismatches,
        })
    }

    /// Verify that the manifest's integrity root matches the
    /// re-derived root from all segment hashes.
    pub fn verify_integrity_root(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<bool, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let manifest = self.read_manifest(&snap_dir)?;

        let mut hasher = Sha256::new();
        for seg in &manifest.segments.cpu {
            hasher.update(seg.sha256.as_bytes());
        }
        for seg in &manifest.segments.memory {
            hasher.update(seg.sha256.as_bytes());
        }
        for seg in &manifest.segments.devices {
            hasher.update(seg.sha256.as_bytes());
        }
        for seg in &manifest.segments.storage {
            hasher.update(seg.sha256.as_bytes());
        }
        let hash = hasher.finalize();
        let hex: String = hash.iter().map(|b| format!("{:02x}", b)).collect();
        let derived = format!("sha256:{}", hex);

        Ok(derived == manifest.integrity.root)
    }

    /// Walk the parent chain on disk from `snapshot_id` back to the
    /// root (a snapshot with no parent).  Returns the chain ordered
    /// from root to tip, plus a flag indicating whether the chain
    /// is complete.
    pub fn walk_parent_chain(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<ParentChainResult, DiskSnapshotError> {
        let mut chain = Vec::new();
        let mut current = snapshot_id.to_string();
        let mut complete = false;
        let mut missing_parent = None;

        loop {
            let snap_dir = self
                .snapshot_root
                .join(machine_id)
                .join(&current);
            let manifest = match self.read_manifest(&snap_dir) {
                Ok(m) => m,
                Err(_) => {
                    missing_parent = Some(current);
                    break;
                }
            };
            chain.push(ParentChainEntry {
                snapshot_id: current.clone(),
                parent_snapshot_id: manifest.parent_snapshot_id.clone(),
                created_at: manifest.created_at.clone(),
                integrity_root: manifest.integrity.root.clone(),
            });
            match manifest.parent_snapshot_id {
                Some(parent) => current = parent,
                None => {
                    complete = true;
                    break;
                }
            }
        }
        chain.reverse();
        Ok(ParentChainResult {
            chain,
            complete,
            missing_parent,
        })
    }

    /// Sign an already-published snapshot.  Builds a
    /// [`SignedEnvelope`] over the integrity root + manifest
    /// metadata, writes it to `integrity/signature.json`, and
    /// updates the manifest's `flags.signed` field.
    ///
    /// The `signature_bytes` are opaque to this function — the
    /// caller is responsible for computing them with the
    /// appropriate crypto (Ed25519, TPM quote, etc.).  This
    /// function just packages them into the on-disk format.
    ///
    /// Signing is post-hoc and orthogonal to creation per §4.1
    /// of the trust design.
    pub fn sign_snapshot(
        &self,
        machine_id: &str,
        snapshot_id: &str,
        signer_id: &str,
        algorithm: SignatureAlgorithm,
        signature_bytes: &str,
    ) -> Result<(), DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let mut manifest = self.read_manifest(&snap_dir)?;

        let mut metadata = std::collections::BTreeMap::new();
        metadata.insert("machine_id".into(), machine_id.into());
        metadata.insert("snapshot_id".into(), snapshot_id.into());
        metadata.insert("integrity_root".into(), manifest.integrity.root.clone());

        let envelope = EnvelopeBuilder::build_unsigned(
            "snapshot-signature",
            vec![manifest.integrity.root.clone()],
            metadata,
        )
        .map_err(|e| DiskSnapshotError::ManifestInvalid {
            reason: format!("build envelope: {}", e),
        })?
        .with_signature(SignatureEntry {
            signer_id: signer_id.into(),
            algorithm,
            signature: signature_bytes.into(),
        });

        // Write signature file
        let integrity_dir = snap_dir.join("integrity");
        std::fs::create_dir_all(&integrity_dir).map_err(|e| {
            DiskSnapshotError::AtomicPublishFailed {
                reason: format!("mkdir integrity: {}", e),
            }
        })?;
        let sig_json = envelope.to_json().map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("serialize signature: {}", e),
            }
        })?;
        std::fs::write(integrity_dir.join("signature.json"), &sig_json)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write signature: {}", e),
            })?;

        // Update manifest flags
        manifest.flags.signed = true;
        manifest.measurement.operator_statement_ref =
            Some(envelope.content_digest.clone());
        let manifest_json = manifest.to_json().map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("re-serialize manifest: {}", e),
            }
        })?;
        std::fs::write(snap_dir.join("manifest.json"), &manifest_json)
            .map_err(|e| DiskSnapshotError::AtomicPublishFailed {
                reason: format!("write manifest: {}", e),
            })?;

        Ok(())
    }

    /// Verify the signature on a signed snapshot using the
    /// provided [`SignatureVerifier`].
    ///
    /// Returns `None` if the snapshot has no signature file.
    /// Returns `Some(results)` with one entry per signature in
    /// the envelope.
    pub fn verify_snapshot_signature(
        &self,
        machine_id: &str,
        snapshot_id: &str,
        verifier: &dyn SignatureVerifier,
    ) -> Result<Option<Vec<SignatureVerifyResult>>, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let sig_path = snap_dir.join("integrity/signature.json");
        if !sig_path.exists() {
            return Ok(None);
        }
        let sig_json = std::fs::read_to_string(&sig_path).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read signature: {}", e),
            }
        })?;
        let envelope = SignedEnvelope::from_json(&sig_json).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("parse signature: {}", e),
            }
        })?;
        let results = verifier.verify_envelope(&envelope);
        Ok(Some(results))
    }

    /// Read the signed envelope from a snapshot, if present.
    pub fn read_signature_envelope(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<Option<SignedEnvelope>, DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        let sig_path = snap_dir.join("integrity/signature.json");
        if !sig_path.exists() {
            return Ok(None);
        }
        let sig_json = std::fs::read_to_string(&sig_path).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read signature: {}", e),
            }
        })?;
        let envelope = SignedEnvelope::from_json(&sig_json).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("parse signature: {}", e),
            }
        })?;
        Ok(Some(envelope))
    }

    /// Delete a snapshot from disk.
    pub fn delete_snapshot(
        &self,
        machine_id: &str,
        snapshot_id: &str,
    ) -> Result<(), DiskSnapshotError> {
        let snap_dir = self
            .snapshot_root
            .join(machine_id)
            .join(snapshot_id);
        if !snap_dir.exists() {
            return Ok(());
        }
        std::fs::remove_dir_all(&snap_dir).map_err(|e| {
            DiskSnapshotError::AtomicPublishFailed {
                reason: format!("remove_dir_all: {}", e),
            }
        })?;
        Ok(())
    }

    /// Walk the parent chain to find and read an inherited chunk.
    fn read_inherited_chunk(
        &self,
        machine_id: &str,
        parent_id: Option<&str>,
        chunk_index: u64,
        _guest_phys_start: u64,
        _size: u64,
    ) -> Result<Vec<u8>, DiskSnapshotError> {
        let mut current_parent = parent_id.map(String::from);
        while let Some(pid) = current_parent {
            let pdir = self.snapshot_root.join(machine_id).join(&pid);
            let pmanifest = self.read_manifest(&pdir)?;
            if let Some(seg) = pmanifest
                .segments
                .memory
                .iter()
                .find(|s| s.index == chunk_index)
            {
                if !seg.path.is_empty() {
                    let raw = std::fs::read(pdir.join(&seg.path))
                        .map_err(|e| DiskSnapshotError::RestoreFailed {
                            reason: format!(
                                "read inherited chunk {} from {}: {}",
                                chunk_index, pid, e,
                            ),
                        })?;
                    return if seg.path.ends_with(".gz") {
                        memory_snapshot::decompress_chunk(&raw).map_err(
                            |e| DiskSnapshotError::RestoreFailed {
                                reason: format!("decompress: {}", e),
                            },
                        )
                    } else {
                        Ok(raw)
                    };
                }
                // This parent also inherited it — keep walking
            }
            current_parent = pmanifest.parent_snapshot_id;
        }
        Err(DiskSnapshotError::RestoreFailed {
            reason: format!(
                "inherited chunk {} not found in any parent",
                chunk_index,
            ),
        })
    }

    /// Load parent snapshot's per-chunk content hashes for
    /// incremental dedup.  Returns a map of chunk_index → raw
    /// content hash (hash of uncompressed bytes, NOT the on-disk
    /// compressed hash).
    ///
    /// For chunks that were elided in the parent (empty path +
    /// non-empty hash = inherited from grandparent), we include
    /// the hash so the current snapshot can also skip writing if
    /// the content hasn't changed.
    fn load_parent_chunk_hashes(
        &self,
        machine_id: &str,
        parent_id: Option<&str>,
        _chunk_plan: &[(u64, u64)],
    ) -> BTreeMap<u64, String> {
        let mut hashes = BTreeMap::new();
        let Some(pid) = parent_id else {
            return hashes;
        };
        let parent_dir = self.snapshot_root.join(machine_id).join(pid);
        let Ok(manifest) = self.read_manifest(&parent_dir) else {
            return hashes;
        };
        for seg in &manifest.segments.memory {
            if !seg.sha256.is_empty() {
                hashes.insert(seg.index, seg.sha256.clone());
            }
        }
        hashes
    }

    fn read_manifest(
        &self,
        snap_dir: &Path,
    ) -> Result<SnapshotManifest, DiskSnapshotError> {
        let manifest_path = snap_dir.join("manifest.json");
        let json = std::fs::read_to_string(&manifest_path).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read manifest: {}", e),
            }
        })?;
        SnapshotManifest::from_json(&json).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("parse manifest: {}", e),
            }
        })
    }

    fn read_activation(
        &self,
        snap_dir: &Path,
    ) -> Result<ActivationManifest, DiskSnapshotError> {
        let path = snap_dir.join("activation.json");
        let json = std::fs::read_to_string(&path).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read activation: {}", e),
            }
        })?;
        ActivationManifest::from_json(&json).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("parse activation: {}", e),
            }
        })
    }

    /// Verify the activation manifest's integrity root by recomputing
    /// it from the state ref digests.
    fn verify_activation(activation: &ActivationManifest) -> bool {
        let mut hasher = Sha256::new();
        hasher.update(activation.cpu_state.digest.as_bytes());
        hasher.update(activation.memory_state.digest.as_bytes());
        hasher.update(activation.storage_state.digest.as_bytes());
        hasher.update(activation.device_state.digest.as_bytes());
        let hex: String = hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect();
        let expected = format!("sha256:{}", hex);
        expected == activation.integrity_root
    }

    fn read_memory_activation_index(
        &self,
        snap_dir: &Path,
    ) -> Result<MemoryActivationIndex, DiskSnapshotError> {
        let path = snap_dir.join("memory-activation-index.json");
        let json = std::fs::read_to_string(&path).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read memory activation index: {}", e),
            }
        })?;
        MemoryActivationIndex::from_json(&json).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("parse memory activation index: {}", e),
            }
        })
    }

    fn read_block_index(
        &self,
        snap_dir: &Path,
    ) -> Result<crate::block_restore::BlockRestoreIndex, DiskSnapshotError> {
        let path = snap_dir.join("block-restore-index.json");
        let json = std::fs::read_to_string(&path).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("read block restore index: {}", e),
            }
        })?;
        crate::block_restore::BlockRestoreIndex::from_json(&json).map_err(|e| {
            DiskSnapshotError::ManifestInvalid {
                reason: format!("parse block restore index: {}", e),
            }
        })
    }

    fn verify_segment(
        &self,
        snap_dir: &Path,
        path: &str,
        expected_hash: &str,
        mismatches: &mut Vec<String>,
    ) -> Result<(), DiskSnapshotError> {
        let bytes = std::fs::read(snap_dir.join(path)).map_err(|e| {
            DiskSnapshotError::RestoreFailed {
                reason: format!("read {}: {}", path, e),
            }
        })?;
        let actual = digest_raw(&bytes);
        if actual != expected_hash {
            mismatches.push(format!(
                "{}: expected {}, got {}",
                path, expected_hash, actual,
            ));
        }
        Ok(())
    }
}

// ----------------------------------------------------------------
// Device snapshot traits (thin wrappers for static device modules)
// ----------------------------------------------------------------

/// Trait for writing device state to a snapshot segment.
pub trait DeviceSnapshotWriter {
    fn device_id(&self) -> &str;
    fn kind(&self) -> &str;
    fn serialization_version(&self) -> u32;
    fn save(&self, writer: &mut dyn std::io::Write) -> std::io::Result<()>;
}

/// Trait for loading device state from a snapshot segment.
pub trait DeviceSnapshotLoader {
    fn device_id(&self) -> &str;
    fn load(&mut self, reader: &mut dyn std::io::Read) -> std::io::Result<()>;
}

// ----------------------------------------------------------------
// SnapshotVerifyReport
// ----------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SnapshotVerifyReport {
    pub snapshot_id: String,
    pub valid: bool,
    pub mismatches: Vec<String>,
}

// ----------------------------------------------------------------
// SnapshotInspectReport
// ----------------------------------------------------------------

/// Structured inspection output for a snapshot — everything a
/// CLI `inspect` command would show.
#[derive(Debug, Clone)]
pub struct SnapshotInspectReport {
    pub snapshot_id: String,
    pub machine_id: String,
    pub parent_snapshot_id: Option<String>,
    pub created_at: String,
    pub snapshot_kind: super::types::SnapshotKind,
    pub schema_version: u32,
    pub guest_arch: String,
    pub cpu_model: String,
    pub vcpu_count: u32,
    pub memory_bytes: u64,
    pub firmware_kind: String,
    pub device_count: usize,
    pub device_ids: Vec<String>,
    pub cpu_segments: usize,
    pub memory_chunks: usize,
    pub device_segments: usize,
    pub storage_segments: usize,
    pub total_segment_bytes: u64,
    pub integrity_root: String,
    pub includes_storage_overlay: bool,
    pub signed: bool,
    pub compressed: bool,
    pub integrity_valid: bool,
    pub integrity_mismatches: Vec<String>,
}

impl SnapshotInspectReport {
    /// Human-readable summary for CLI output.
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("Snapshot:  {}", self.snapshot_id));
        lines.push(format!("Machine:   {}", self.machine_id));
        if let Some(p) = &self.parent_snapshot_id {
            lines.push(format!("Parent:    {}", p));
        }
        lines.push(format!("Created:   {}", self.created_at));
        lines.push(format!("Kind:      {}", self.snapshot_kind));
        lines.push(format!("Schema:    v{}", self.schema_version));
        lines.push(format!(
            "Shape:     {} {} vCPU={} RAM={}",
            self.guest_arch, self.cpu_model, self.vcpu_count, self.memory_bytes,
        ));
        lines.push(format!("Firmware:  {}", self.firmware_kind));
        lines.push(format!(
            "Devices:   {} [{}]",
            self.device_count,
            self.device_ids.join(", "),
        ));
        lines.push(format!(
            "Segments:  {} cpu, {} memory, {} device, {} storage ({} bytes total)",
            self.cpu_segments,
            self.memory_chunks,
            self.device_segments,
            self.storage_segments,
            self.total_segment_bytes,
        ));
        lines.push(format!("Root:      {}", self.integrity_root));
        let mut flags = Vec::new();
        if self.includes_storage_overlay {
            flags.push("overlay");
        }
        if self.signed {
            flags.push("signed");
        }
        if self.compressed {
            flags.push("compressed");
        }
        if flags.is_empty() {
            flags.push("none");
        }
        lines.push(format!("Flags:     {}", flags.join(", ")));
        let status = if self.integrity_valid {
            "VALID"
        } else {
            "INVALID"
        };
        lines.push(format!("Integrity: {}", status));
        if !self.integrity_mismatches.is_empty() {
            for m in &self.integrity_mismatches {
                lines.push(format!("  MISMATCH: {}", m));
            }
        }
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// ParentChainResult
// ----------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ParentChainResult {
    pub chain: Vec<ParentChainEntry>,
    pub complete: bool,
    pub missing_parent: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParentChainEntry {
    pub snapshot_id: String,
    pub parent_snapshot_id: Option<String>,
    pub created_at: String,
    pub integrity_root: String,
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("v86-snap-test-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn disk_snapshot_manager_list_empty() {
        let dir = test_dir("list-empty");
        let mgr = DiskSnapshotManager::new(&dir);
        let list = mgr.list_snapshots("m0").unwrap();
        assert!(list.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_fake_snapshot(
        root: &Path,
        machine_id: &str,
        snapshot_id: &str,
        parent: Option<&str>,
    ) -> SnapshotManifest {
        use super::super::snapshot_format::*;
        use super::super::types::*;

        let snap_dir = root.join(machine_id).join(snapshot_id);
        std::fs::create_dir_all(snap_dir.join("cpu")).unwrap();
        std::fs::create_dir_all(snap_dir.join("memory")).unwrap();
        std::fs::create_dir_all(snap_dir.join("devices")).unwrap();

        let cpu_data = vec![0u8; 64];
        let cpu_hash = digest_raw(&cpu_data);
        std::fs::write(snap_dir.join("cpu/vcpu0.bin"), &cpu_data).unwrap();

        let manifest = SnapshotManifest {
            schema_version: TRUST_SCHEMA_VERSION,
            snapshot_id: snapshot_id.into(),
            machine_id: machine_id.into(),
            parent_snapshot_id: parent.map(String::from),
            created_at: "test".into(),
            snapshot_kind: SnapshotKind::Quiesced,
            runtime: RuntimeInfo::default(),
            machine_shape: MachineShapeDescriptor {
                guest_arch: "x86_32".into(),
                cpu_model: "v86-compatible-v1".into(),
                vcpu_count: 1,
                memory_bytes: 64 * 1024,
                firmware: FirmwareRef {
                    kind: "test".into(),
                    sha256: "sha256:fw".into(),
                },
                devices: vec![
                    DeviceSnapshotDescriptor {
                        device_id: "rtc".into(),
                        kind: "cmos-rtc".into(),
                        serialization_version: 1,
                    },
                ],
            },
            segments: SegmentIndex {
                cpu: vec![CpuSegmentRef {
                    vcpu_id: 0,
                    path: "cpu/vcpu0.bin".into(),
                    size: 64,
                    sha256: cpu_hash.clone(),
                }],
                memory: vec![],
                devices: vec![],
                storage: vec![],
            },
            integrity: IntegrityRecord {
                hash_algorithm: DigestAlgorithm::Sha256,
                root_algorithm: "sha256-linear-v1".into(),
                root: {
                    let mut h = Sha256::new();
                    h.update(cpu_hash.as_bytes());
                    let hash = h.finalize();
                    let hex: String =
                        hash.iter().map(|b| format!("{:02x}", b)).collect();
                    format!("sha256:{}", hex)
                },
            },
            measurement: MeasurementRefs::default(),
            flags: SnapshotFlags::default(),
            disk_attachments: None,
        };

        let json = manifest.to_json().unwrap();
        std::fs::write(snap_dir.join("manifest.json"), &json).unwrap();
        manifest
    }

    #[test]
    fn verify_snapshot_valid() {
        let dir = test_dir("verify-valid");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        let report = mgr.verify_snapshot("m0", "snap-1").unwrap();
        assert!(report.valid);
        assert!(report.mismatches.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_snapshot_corrupt_detects_mismatch() {
        let dir = test_dir("verify-corrupt");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        // Corrupt the CPU segment
        std::fs::write(
            dir.join("m0/snap-1/cpu/vcpu0.bin"),
            b"corrupted!",
        )
        .unwrap();
        let report = mgr.verify_snapshot("m0", "snap-1").unwrap();
        assert!(!report.valid);
        assert_eq!(report.mismatches.len(), 1);
        assert!(report.mismatches[0].contains("cpu/vcpu0.bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_integrity_root_valid() {
        let dir = test_dir("root-valid");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        assert!(mgr.verify_integrity_root("m0", "snap-1").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspect_snapshot_produces_report() {
        let dir = test_dir("inspect");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        let report = mgr.inspect_snapshot("m0", "snap-1").unwrap();
        assert_eq!(report.snapshot_id, "snap-1");
        assert_eq!(report.machine_id, "m0");
        assert_eq!(report.vcpu_count, 1);
        assert_eq!(report.cpu_segments, 1);
        assert!(report.integrity_valid);
        let summary = report.summary();
        assert!(summary.contains("snap-1"));
        assert!(summary.contains("VALID"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspect_summary_shows_invalid_on_corruption() {
        let dir = test_dir("inspect-corrupt");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        std::fs::write(
            dir.join("m0/snap-1/cpu/vcpu0.bin"),
            b"bad",
        )
        .unwrap();
        let report = mgr.inspect_snapshot("m0", "snap-1").unwrap();
        assert!(!report.integrity_valid);
        assert!(report.summary().contains("INVALID"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_parent_chain_single() {
        let dir = test_dir("chain-single");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        let result = mgr.walk_parent_chain("m0", "snap-1").unwrap();
        assert!(result.complete);
        assert_eq!(result.chain.len(), 1);
        assert_eq!(result.chain[0].snapshot_id, "snap-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_parent_chain_linked() {
        let dir = test_dir("chain-linked");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        write_fake_snapshot(&dir, "m0", "snap-2", Some("snap-1"));
        write_fake_snapshot(&dir, "m0", "snap-3", Some("snap-2"));
        let result = mgr.walk_parent_chain("m0", "snap-3").unwrap();
        assert!(result.complete);
        assert_eq!(result.chain.len(), 3);
        assert_eq!(result.chain[0].snapshot_id, "snap-1");
        assert_eq!(result.chain[1].snapshot_id, "snap-2");
        assert_eq!(result.chain[2].snapshot_id, "snap-3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_parent_chain_broken() {
        let dir = test_dir("chain-broken");
        let mgr = DiskSnapshotManager::new(&dir);
        // snap-2 points to snap-1 which doesn't exist
        write_fake_snapshot(&dir, "m0", "snap-2", Some("snap-1"));
        let result = mgr.walk_parent_chain("m0", "snap-2").unwrap();
        assert!(!result.complete);
        assert_eq!(result.missing_parent.as_deref(), Some("snap-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Phase S4: signing ----

    #[test]
    fn sign_snapshot_writes_signature_file() {
        let dir = test_dir("sign-write");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);

        mgr.sign_snapshot(
            "m0",
            "snap-1",
            "operator-1",
            super::super::types::SignatureAlgorithm::Ed25519,
            "deadbeefcafebabe",
        )
        .unwrap();

        // Signature file exists
        let sig_path = dir.join("m0/snap-1/integrity/signature.json");
        assert!(sig_path.exists());

        // Manifest updated
        let manifest_json =
            std::fs::read_to_string(dir.join("m0/snap-1/manifest.json")).unwrap();
        let manifest: SnapshotManifest =
            serde_json::from_str(&manifest_json).unwrap();
        assert!(manifest.flags.signed);
        assert!(manifest.measurement.operator_statement_ref.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_signature_with_null_verifier() {
        let dir = test_dir("verify-sig-null");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        mgr.sign_snapshot(
            "m0",
            "snap-1",
            "op-1",
            super::super::types::SignatureAlgorithm::Ed25519,
            "sig-bytes",
        )
        .unwrap();

        let verifier = super::super::verify::NullVerifier;
        let results = mgr
            .verify_snapshot_signature("m0", "snap-1", &verifier)
            .unwrap();
        assert!(results.is_some());
        let results = results.unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].is_valid());
        assert_eq!(results[0].signer_id(), "op-1");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_signature_returns_none_when_unsigned() {
        let dir = test_dir("verify-sig-none");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);

        let verifier = super::super::verify::NullVerifier;
        let results = mgr
            .verify_snapshot_signature("m0", "snap-1", &verifier)
            .unwrap();
        assert!(results.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_signature_envelope_roundtrip() {
        let dir = test_dir("sig-envelope-rt");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        mgr.sign_snapshot(
            "m0",
            "snap-1",
            "op-1",
            super::super::types::SignatureAlgorithm::Ed25519,
            "cafebabe",
        )
        .unwrap();

        let envelope = mgr
            .read_signature_envelope("m0", "snap-1")
            .unwrap()
            .unwrap();
        assert!(envelope.is_signed());
        assert_eq!(envelope.signatures[0].signer_id, "op-1");
        assert_eq!(envelope.signatures[0].signature, "cafebabe");
        assert_eq!(envelope.envelope_type, "snapshot-signature");
        assert!(envelope.measurement_refs[0].starts_with("sha256:"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspect_shows_signed_flag() {
        let dir = test_dir("inspect-signed");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        mgr.sign_snapshot(
            "m0",
            "snap-1",
            "op-1",
            super::super::types::SignatureAlgorithm::Ed25519,
            "sig",
        )
        .unwrap();

        let report = mgr.inspect_snapshot("m0", "snap-1").unwrap();
        assert!(report.signed);
        let summary = report.summary();
        assert!(summary.contains("signed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_and_delete() {
        let dir = test_dir("list-delete");
        let mgr = DiskSnapshotManager::new(&dir);
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        write_fake_snapshot(&dir, "m0", "snap-2", Some("snap-1"));
        let list = mgr.list_snapshots("m0").unwrap();
        assert_eq!(list, vec!["snap-1", "snap-2"]);
        mgr.delete_snapshot("m0", "snap-1").unwrap();
        let list = mgr.list_snapshots("m0").unwrap();
        assert_eq!(list, vec!["snap-2"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- R0.1b: activation manifest ----

    #[test]
    fn build_activation_from_snapshot_manifest() {
        let snap = write_fake_snapshot(
            &test_dir("act-build"),
            "m0", "snap-1", None,
        );
        let act = DiskSnapshotManager::build_activation(&snap);
        assert_eq!(act.format_version, ACTIVATION_FORMAT_VERSION);
        assert_eq!(act.snapshot_ref, "snap-1");
        assert_eq!(act.machine_id, "m0");
        assert!(act.parent_ref.is_none());
        assert_eq!(act.cpu_state.segment_count, 1);
        assert_eq!(act.cpu_state.total_bytes, 64);
        assert!(act.machine_config_hash.starts_with("sha256:"));
        assert!(act.integrity_root.starts_with("sha256:"));
    }

    #[test]
    fn build_activation_with_parent() {
        let mut snap = write_fake_snapshot(
            &test_dir("act-parent"),
            "m0", "snap-2", Some("snap-1"),
        );
        snap.parent_snapshot_id = Some("snap-1".into());
        let act = DiskSnapshotManager::build_activation(&snap);
        assert_eq!(act.parent_ref, Some("snap-1".into()));
    }

    #[test]
    fn verify_activation_passes_valid() {
        let snap = write_fake_snapshot(
            &test_dir("act-verify-ok"),
            "m0", "snap-1", None,
        );
        let act = DiskSnapshotManager::build_activation(&snap);
        assert!(DiskSnapshotManager::verify_activation(&act));
    }

    #[test]
    fn verify_activation_fails_tampered() {
        let snap = write_fake_snapshot(
            &test_dir("act-verify-bad"),
            "m0", "snap-1", None,
        );
        let mut act = DiskSnapshotManager::build_activation(&snap);
        act.cpu_state.digest = "sha256:tampered".into();
        assert!(!DiskSnapshotManager::verify_activation(&act));
    }

    #[test]
    fn activation_is_smaller_than_full_manifest() {
        let snap = write_fake_snapshot(
            &test_dir("act-size"),
            "m0", "snap-1", None,
        );
        let act = DiskSnapshotManager::build_activation(&snap);
        let snap_json = snap.to_json().unwrap();
        let act_json = act.to_json().unwrap();
        assert!(
            act_json.len() < snap_json.len(),
            "activation ({} bytes) should be smaller than snapshot ({} bytes)",
            act_json.len(), snap_json.len(),
        );
    }

    #[test]
    fn activation_deterministic() {
        let snap = write_fake_snapshot(
            &test_dir("act-determ"),
            "m0", "snap-1", None,
        );
        let a1 = DiskSnapshotManager::build_activation(&snap);
        let a2 = DiskSnapshotManager::build_activation(&snap);
        assert_eq!(a1, a2);
        assert_eq!(a1.integrity_root, a2.integrity_root);
    }

    #[test]
    fn read_activation_roundtrip() {
        let dir = test_dir("act-read-rt");
        let snap = write_fake_snapshot(&dir, "m0", "snap-1", None);
        let act = DiskSnapshotManager::build_activation(&snap);
        let act_json = act.to_json().unwrap();
        let snap_dir = dir.join("m0/snap-1");
        std::fs::write(snap_dir.join("activation.json"), &act_json).unwrap();

        let mgr = DiskSnapshotManager::new(&dir);
        let loaded = mgr.read_activation(&snap_dir).unwrap();
        assert_eq!(loaded, act);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_activation_missing_falls_back() {
        let dir = test_dir("act-missing");
        write_fake_snapshot(&dir, "m0", "snap-1", None);
        let snap_dir = dir.join("m0/snap-1");
        // No activation.json written → should error
        let mgr = DiskSnapshotManager::new(&dir);
        assert!(mgr.read_activation(&snap_dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
