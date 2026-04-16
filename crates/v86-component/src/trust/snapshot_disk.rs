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
use super::snapshot_format::*;
use super::types::{
    DigestAlgorithm, SnapshotKind, StorageAttachmentMode, TRUST_SCHEMA_VERSION,
};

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

        // Step 2b: memory chunks
        let chunk_plan = memory_snapshot::chunk_plan(memory_bytes);
        let mut mem_refs = Vec::with_capacity(chunk_plan.len());
        for (idx, (start, size)) in chunk_plan.iter().enumerate() {
            let path = format!("memory/chunk-{:06}.bin", idx);
            let mut buf = Vec::with_capacity(*size as usize);
            memory_snapshot::save_memory_chunk(&mut buf, *start, *size)
                .map_err(|e| {
                    DiskSnapshotError::SerializationFailed {
                        device_id: "memory".into(),
                        reason: e.to_string(),
                    }
                })?;
            let hash = digest_raw(&buf);
            std::fs::write(temp_dir.join(&path), &buf)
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
            for mr in &mem_refs {
                hasher.update(mr.sha256.as_bytes());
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
                cpu: vec![CpuSegmentRef {
                    vcpu_id: 0,
                    path: cpu_path.into(),
                    size: cpu_bytes.len() as u64,
                    sha256: cpu_hash,
                }],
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
        // Verify memory segments
        for seg in &manifest.segments.memory {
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

        // Restore CPU
        for seg in &manifest.segments.cpu {
            let bytes = std::fs::read(snap_dir.join(&seg.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read {}: {}", seg.path, e),
                })?;
            cpu_snapshot::load_cpu_state(&mut bytes.as_slice()).map_err(
                |e| DiskSnapshotError::RestoreFailed {
                    reason: format!("load cpu: {}", e),
                },
            )?;
        }

        // Restore memory
        for seg in &manifest.segments.memory {
            let bytes = std::fs::read(snap_dir.join(&seg.path))
                .map_err(|e| DiskSnapshotError::RestoreFailed {
                    reason: format!("read {}: {}", seg.path, e),
                })?;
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
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_snapshot_manager_list_empty() {
        let dir = std::env::temp_dir().join("v86-snap-test-empty");
        let _ = std::fs::remove_dir_all(&dir);
        let mgr = DiskSnapshotManager::new(&dir);
        let list = mgr.list_snapshots("m0").unwrap();
        assert!(list.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
