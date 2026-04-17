//! Storage object model — S0.1 Phase 1.
//!
//! Defines the four resource types (image, overlay, snapshot,
//! machine attachment) and their manifest structures.

use std::collections::BTreeMap;

/// Default chunk size for delta storage: 64 KiB.
pub const DEFAULT_CHUNK_SIZE: u32 = 64 * 1024;

/// Storage schema version.
pub const STORAGE_SCHEMA_VERSION: u32 = 1;

// ----------------------------------------------------------------
// DigestRef
// ----------------------------------------------------------------

/// Content-addressed reference.  Format: `sha256:<hex>`.
pub type DigestRef = String;

/// Mutable overlay handle.
pub type OverlayId = String;

// ----------------------------------------------------------------
// MediaKind
// ----------------------------------------------------------------

#[derive(
    Debug, Clone, Copy, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum MediaKind {
    Disk,
    Cdrom,
    Other,
}

// ----------------------------------------------------------------
// ImageFormat
// ----------------------------------------------------------------

#[derive(
    Debug, Clone, Copy, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ImageFormat {
    Raw,
    ChunkedCas,
}

// ----------------------------------------------------------------
// ObjectKind
// ----------------------------------------------------------------

#[derive(
    Debug, Clone, Copy, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ObjectKind {
    Image,
    Snapshot,
}

// ----------------------------------------------------------------
// ImageManifest
// ----------------------------------------------------------------

/// Immutable base disk image manifest.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct ImageManifest {
    pub schema_version: u32,
    pub image_ref: DigestRef,
    pub size_bytes: u64,
    pub block_size: u32,
    pub media_kind: MediaKind,
    pub format: ImageFormat,
    /// Content root — for Raw format, the digest of the full image;
    /// for ChunkedCas, the digest of the chunk index.
    pub content_root: DigestRef,
    /// Number of chunks (for ChunkedCas format).
    pub chunk_count: u64,
    pub metadata: BTreeMap<String, String>,
}

impl ImageManifest {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// SnapshotManifest (storage-level, distinct from trust layer)
// ----------------------------------------------------------------

/// Immutable committed overlay state manifest.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct StorageSnapshotManifest {
    pub schema_version: u32,
    pub snapshot_ref: DigestRef,
    /// Parent: either an image ref or a prior snapshot ref.
    pub parent_ref: DigestRef,
    pub parent_kind: ObjectKind,
    pub size_bytes: u64,
    pub block_size: u32,
    /// Content root of the delta (changed chunks only).
    pub delta_root: DigestRef,
    /// Number of changed chunks in the delta.
    pub delta_chunk_count: u64,
    pub created_at: String,
    pub metadata: BTreeMap<String, String>,
}

impl StorageSnapshotManifest {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// OverlayState
// ----------------------------------------------------------------

/// Mutable write layer over an immutable base.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct OverlayState {
    pub overlay_id: OverlayId,
    pub parent_ref: DigestRef,
    pub parent_kind: ObjectKind,
    pub size_bytes: u64,
    pub block_size: u32,
    pub dirty_chunk_count: u64,
    pub created_at: String,
    pub metadata: BTreeMap<String, String>,
}

// ----------------------------------------------------------------
// Geometry
// ----------------------------------------------------------------

/// Block device geometry visible to the emulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub size_bytes: u64,
    pub block_size: u32,
    pub readonly: bool,
}

// ----------------------------------------------------------------
// ObjectDescriptor
// ----------------------------------------------------------------

/// Catalog entry for an image or snapshot.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct ObjectDescriptor {
    pub object_ref: DigestRef,
    pub kind: ObjectKind,
    pub size_bytes: u64,
    pub block_size: u32,
    pub parent_ref: Option<DigestRef>,
    pub metadata: BTreeMap<String, String>,
}

// ----------------------------------------------------------------
// MachineStorageBinding
// ----------------------------------------------------------------

/// Describes which storage objects a machine is currently using.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct MachineStorageBinding {
    pub machine_id: String,
    pub base_ref: DigestRef,
    pub base_kind: ObjectKind,
    pub overlay_id: Option<OverlayId>,
}

// ----------------------------------------------------------------
// StorageError
// ----------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum StorageError {
    NotFound { ref_id: String },
    ReadOnly,
    OutOfBounds { offset: u64, len: u32, size: u64 },
    Io(String),
    AlreadyExists { ref_id: String },
    InvalidManifest(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { ref_id } => write!(f, "not found: {}", ref_id),
            Self::ReadOnly => write!(f, "device is read-only"),
            Self::OutOfBounds { offset, len, size } => {
                write!(f, "out of bounds: offset={} len={} size={}", offset, len, size)
            }
            Self::Io(msg) => write!(f, "storage I/O: {}", msg),
            Self::AlreadyExists { ref_id } => write!(f, "already exists: {}", ref_id),
            Self::InvalidManifest(msg) => write!(f, "invalid manifest: {}", msg),
        }
    }
}

impl std::error::Error for StorageError {}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_manifest_json_roundtrip() {
        let m = ImageManifest {
            schema_version: STORAGE_SCHEMA_VERSION,
            image_ref: "sha256:aaa".into(),
            size_bytes: 64 * 1024 * 1024,
            block_size: DEFAULT_CHUNK_SIZE,
            media_kind: MediaKind::Disk,
            format: ImageFormat::ChunkedCas,
            content_root: "sha256:bbb".into(),
            chunk_count: 1024,
            metadata: BTreeMap::new(),
        };
        let json = m.to_json().unwrap();
        let parsed = ImageManifest::from_json(&json).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn snapshot_manifest_json_roundtrip() {
        let m = StorageSnapshotManifest {
            schema_version: STORAGE_SCHEMA_VERSION,
            snapshot_ref: "sha256:ccc".into(),
            parent_ref: "sha256:aaa".into(),
            parent_kind: ObjectKind::Image,
            size_bytes: 64 * 1024 * 1024,
            block_size: DEFAULT_CHUNK_SIZE,
            delta_root: "sha256:ddd".into(),
            delta_chunk_count: 42,
            created_at: "2026-04-17T00:00:00Z".into(),
            metadata: BTreeMap::new(),
        };
        let json = m.to_json().unwrap();
        let parsed = StorageSnapshotManifest::from_json(&json).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn geometry_default() {
        let g = Geometry {
            size_bytes: 1024 * 1024,
            block_size: 512,
            readonly: false,
        };
        assert!(!g.readonly);
    }

    #[test]
    fn storage_error_display() {
        let e = StorageError::OutOfBounds { offset: 100, len: 50, size: 120 };
        assert!(e.to_string().contains("out of bounds"));
    }
}
