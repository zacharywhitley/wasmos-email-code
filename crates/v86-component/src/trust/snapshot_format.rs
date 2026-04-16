//! Disk snapshot format types — the structured bundle manifest
//! schema from the WasmMachine Snapshot Subsystem v1 spec.
//!
//! A snapshot is a published machine-state object consisting of
//! one manifest, one or more binary segments, and integrity
//! metadata.  The manifest is the commit point in the atomic
//! publication protocol (spec §8).
//!
//! Phase 1 defines the data types only.  Phase S1 will add the
//! actual serialize/deserialize, write/read, and atomic publish
//! behavior.

use super::types::{
    DigestAlgorithm, SnapshotKind, StorageAttachmentMode,
    TRUST_SCHEMA_VERSION,
};

/// Default memory chunk size for full RAM serialization: 1 MiB.
pub const DEFAULT_MEMORY_CHUNK_BYTES: u64 = 1024 * 1024;

// ----------------------------------------------------------------
// SnapshotManifest
// ----------------------------------------------------------------

/// The on-disk `manifest.json` — the commit point for an
/// atomically published snapshot.
///
/// Corresponds to §5 of the snapshot subsystem spec.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotManifest {
    pub schema_version: u32,
    pub snapshot_id: String,
    pub machine_id: String,
    pub parent_snapshot_id: Option<String>,
    pub created_at: String,
    pub snapshot_kind: SnapshotKind,
    pub runtime: RuntimeInfo,
    pub machine_shape: MachineShapeDescriptor,
    pub segments: SegmentIndex,
    pub integrity: IntegrityRecord,
    pub measurement: MeasurementRefs,
    pub flags: SnapshotFlags,
}

impl SnapshotManifest {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// RuntimeInfo
// ----------------------------------------------------------------

/// Engine / runtime version metadata embedded in every snapshot
/// manifest so restore can reject incompatible snapshots early.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct RuntimeInfo {
    pub engine: String,
    pub engine_version: String,
    pub build_id: String,
    /// Bump this when the binary layout of any serialized segment
    /// changes in a backwards-incompatible way.
    pub serialization_abi: u32,
}

impl Default for RuntimeInfo {
    fn default() -> Self {
        Self {
            engine: "wasmmachine".into(),
            engine_version: "0.1.0".into(),
            build_id: String::new(),
            serialization_abi: 1,
        }
    }
}

// ----------------------------------------------------------------
// MachineShapeDescriptor
// ----------------------------------------------------------------

/// Describes the exact machine topology a snapshot was captured
/// from.  Restore is fail-closed on any mismatch (spec §7).
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct MachineShapeDescriptor {
    pub guest_arch: String,
    pub cpu_model: String,
    pub vcpu_count: u32,
    pub memory_bytes: u64,
    pub firmware: FirmwareRef,
    pub devices: Vec<DeviceSnapshotDescriptor>,
}

// ----------------------------------------------------------------
// FirmwareRef
// ----------------------------------------------------------------

/// Firmware identity pinned in the machine shape.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct FirmwareRef {
    pub kind: String,
    pub sha256: String,
}

// ----------------------------------------------------------------
// DeviceSnapshotDescriptor
// ----------------------------------------------------------------

/// Per-device metadata for snapshot compatibility checking.
/// Each device serializer declares its kind, instance id, and
/// serialization version so restore can reject incompatible
/// device state (spec §6.3 / §15).
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DeviceSnapshotDescriptor {
    pub device_id: String,
    pub kind: String,
    pub serialization_version: u32,
}

// ----------------------------------------------------------------
// SegmentIndex
// ----------------------------------------------------------------

/// The `segments` section of a snapshot manifest: references to
/// all binary segment files plus their sizes and hashes.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SegmentIndex {
    pub cpu: Vec<CpuSegmentRef>,
    pub memory: Vec<MemorySegmentRef>,
    pub devices: Vec<DeviceSegmentRef>,
    pub storage: Vec<StorageSegmentRef>,
}

/// Reference to one vCPU's serialized state.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct CpuSegmentRef {
    pub vcpu_id: u32,
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Reference to one memory chunk.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct MemorySegmentRef {
    pub index: u64,
    pub guest_phys_start: u64,
    pub size: u64,
    pub path: String,
    pub sha256: String,
}

/// Reference to one device's serialized state.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DeviceSegmentRef {
    pub device_id: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Reference to a storage overlay or base-image record.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct StorageSegmentRef {
    pub attachment_id: String,
    pub mode: StorageAttachmentMode,
    pub base_image_sha256: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

// ----------------------------------------------------------------
// IntegrityRecord
// ----------------------------------------------------------------

/// Integrity metadata for the whole snapshot.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct IntegrityRecord {
    pub hash_algorithm: DigestAlgorithm,
    pub root_algorithm: String,
    /// Hex-encoded root hash over all segment descriptors.
    pub root: String,
}

// ----------------------------------------------------------------
// MeasurementRefs
// ----------------------------------------------------------------

/// Optional trust/attestation references embedded in the snapshot
/// manifest.  These tie the snapshot into the lineage chain.
#[derive(
    Debug, Clone, PartialEq, Eq, Default,
    serde::Serialize, serde::Deserialize,
)]
pub struct MeasurementRefs {
    pub input_log_root: Option<String>,
    pub operator_statement_ref: Option<String>,
    pub tpm_quote_ref: Option<String>,
}

// ----------------------------------------------------------------
// SnapshotFlags
// ----------------------------------------------------------------

/// Boolean flags that describe the snapshot's characteristics.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotFlags {
    pub compressed: bool,
    pub includes_storage_overlay: bool,
    pub signed: bool,
}

impl Default for SnapshotFlags {
    fn default() -> Self {
        Self {
            compressed: false,
            includes_storage_overlay: false,
            signed: false,
        }
    }
}

// ----------------------------------------------------------------
// SnapshotCreatePolicy
// ----------------------------------------------------------------

/// Caller-supplied policy for snapshot creation (spec §13).
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotCreatePolicy {
    pub resume_after: bool,
    pub include_storage_overlays: bool,
    pub sign_snapshot: bool,
    pub capture_input_log_root: bool,
}

impl Default for SnapshotCreatePolicy {
    fn default() -> Self {
        Self {
            resume_after: false,
            include_storage_overlays: false,
            sign_snapshot: false,
            capture_input_log_root: false,
        }
    }
}

// ----------------------------------------------------------------
// SnapshotRef
// ----------------------------------------------------------------

/// Lightweight handle returned after a successful snapshot
/// creation.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotRef {
    pub snapshot_id: String,
    pub machine_id: String,
    pub path: String,
    pub root_hash: String,
}

// ----------------------------------------------------------------
// DiskSnapshotError
// ----------------------------------------------------------------

/// Error cases for disk snapshot operations (spec §16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskSnapshotError {
    PauseFailed { reason: String },
    QuiesceFailed { reason: String },
    SerializationFailed { device_id: String, reason: String },
    HashMismatch { segment: String, expected: String, found: String },
    ManifestInvalid { reason: String },
    IncompatibleMachineShape { reason: String },
    MissingBaseImage { attachment_id: String },
    UnsupportedSerializationVersion { device_id: String, found: u32 },
    RestoreFailed { reason: String },
    AtomicPublishFailed { reason: String },
}

impl std::fmt::Display for DiskSnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PauseFailed { reason } => write!(f, "pause failed: {}", reason),
            Self::QuiesceFailed { reason } => write!(f, "quiesce failed: {}", reason),
            Self::SerializationFailed { device_id, reason } => {
                write!(f, "serialization of '{}' failed: {}", device_id, reason)
            }
            Self::HashMismatch { segment, expected, found } => {
                write!(f, "hash mismatch for '{}': expected {}, found {}", segment, expected, found)
            }
            Self::ManifestInvalid { reason } => write!(f, "invalid manifest: {}", reason),
            Self::IncompatibleMachineShape { reason } => {
                write!(f, "incompatible machine shape: {}", reason)
            }
            Self::MissingBaseImage { attachment_id } => {
                write!(f, "missing base image for '{}'", attachment_id)
            }
            Self::UnsupportedSerializationVersion { device_id, found } => {
                write!(f, "unsupported serialization version {} for '{}'", found, device_id)
            }
            Self::RestoreFailed { reason } => write!(f, "restore failed: {}", reason),
            Self::AtomicPublishFailed { reason } => {
                write!(f, "atomic publish failed: {}", reason)
            }
        }
    }
}

impl std::error::Error for DiskSnapshotError {}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> SnapshotManifest {
        SnapshotManifest {
            schema_version: TRUST_SCHEMA_VERSION,
            snapshot_id: "snap-001".into(),
            machine_id: "m0".into(),
            parent_snapshot_id: None,
            created_at: "2026-04-15T20:48:10Z".into(),
            snapshot_kind: SnapshotKind::Quiesced,
            runtime: RuntimeInfo::default(),
            machine_shape: MachineShapeDescriptor {
                guest_arch: "x86_32".into(),
                cpu_model: "v86-compatible-v1".into(),
                vcpu_count: 1,
                memory_bytes: 64 * 1024 * 1024,
                firmware: FirmwareRef {
                    kind: "seabios".into(),
                    sha256: "sha256:fw-hash".into(),
                },
                devices: vec![
                    DeviceSnapshotDescriptor {
                        device_id: "pit".into(),
                        kind: "pit".into(),
                        serialization_version: 1,
                    },
                    DeviceSnapshotDescriptor {
                        device_id: "rtc".into(),
                        kind: "rtc".into(),
                        serialization_version: 1,
                    },
                ],
            },
            segments: SegmentIndex {
                cpu: vec![CpuSegmentRef {
                    vcpu_id: 0,
                    path: "cpu/vcpu0.bin".into(),
                    size: 4096,
                    sha256: "sha256:cpu0".into(),
                }],
                memory: vec![MemorySegmentRef {
                    index: 0,
                    guest_phys_start: 0,
                    size: DEFAULT_MEMORY_CHUNK_BYTES,
                    path: "memory/chunk-000000.bin".into(),
                    sha256: "sha256:mem0".into(),
                }],
                devices: vec![DeviceSegmentRef {
                    device_id: "pit".into(),
                    path: "devices/pit.bin".into(),
                    size: 128,
                    sha256: "sha256:pit-state".into(),
                }],
                storage: vec![],
            },
            integrity: IntegrityRecord {
                hash_algorithm: DigestAlgorithm::Sha256,
                root_algorithm: "sha256-merkle-v1".into(),
                root: "sha256:root-hash".into(),
            },
            measurement: MeasurementRefs::default(),
            flags: SnapshotFlags::default(),
        }
    }

    #[test]
    fn snapshot_manifest_json_roundtrip() {
        let m = sample_manifest();
        let json = m.to_json().unwrap();
        assert!(json.contains("\"quiesced\""));
        assert!(json.contains("v86-compatible-v1"));
        let parsed = SnapshotManifest::from_json(&json).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn snapshot_manifest_has_correct_schema_version() {
        let m = sample_manifest();
        assert_eq!(m.schema_version, TRUST_SCHEMA_VERSION);
    }

    #[test]
    fn snapshot_manifest_with_parent() {
        let mut m = sample_manifest();
        m.parent_snapshot_id = Some("snap-000".into());
        let json = m.to_json().unwrap();
        assert!(json.contains("snap-000"));
    }

    #[test]
    fn snapshot_manifest_with_storage_overlay() {
        let mut m = sample_manifest();
        m.segments.storage.push(StorageSegmentRef {
            attachment_id: "disk0".into(),
            mode: StorageAttachmentMode::Overlay,
            base_image_sha256: "sha256:base-disk".into(),
            path: "storage/overlay-0.bin".into(),
            size: 8 * 1024 * 1024,
            sha256: "sha256:overlay-hash".into(),
        });
        m.flags.includes_storage_overlay = true;
        let json = m.to_json().unwrap();
        assert!(json.contains("\"overlay\""));
        let parsed = SnapshotManifest::from_json(&json).unwrap();
        assert_eq!(parsed.segments.storage.len(), 1);
        assert!(parsed.flags.includes_storage_overlay);
    }

    #[test]
    fn snapshot_create_policy_defaults() {
        let p = SnapshotCreatePolicy::default();
        assert!(!p.resume_after);
        assert!(!p.include_storage_overlays);
        assert!(!p.sign_snapshot);
        assert!(!p.capture_input_log_root);
    }

    #[test]
    fn disk_snapshot_error_display() {
        let e = DiskSnapshotError::HashMismatch {
            segment: "cpu/vcpu0.bin".into(),
            expected: "sha256:aaa".into(),
            found: "sha256:bbb".into(),
        };
        let msg = e.to_string();
        assert!(msg.contains("hash mismatch"));
        assert!(msg.contains("vcpu0.bin"));
    }

    #[test]
    fn device_snapshot_descriptor_serde() {
        let d = DeviceSnapshotDescriptor {
            device_id: "ne2k-pci-0".into(),
            kind: "ne2000".into(),
            serialization_version: 1,
        };
        let json = serde_json::to_string(&d).unwrap();
        let parsed: DeviceSnapshotDescriptor = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, d);
    }

    #[test]
    fn snapshot_ref_serde() {
        let r = SnapshotRef {
            snapshot_id: "snap-001".into(),
            machine_id: "m0".into(),
            path: "/snapshots/m0/snap-001".into(),
            root_hash: "sha256:root".into(),
        };
        let json = serde_json::to_string(&r).unwrap();
        let parsed: SnapshotRef = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, r);
    }
}
