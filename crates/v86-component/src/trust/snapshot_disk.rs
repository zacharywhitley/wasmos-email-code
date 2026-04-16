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
                ..SnapshotFlags::default()
            },
        };

        // Step 5: write manifest last (commit point)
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

        // Restore storage overlays
        for seg in &manifest.segments.storage {
            if seg.mode == StorageAttachmentMode::Overlay {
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
}
