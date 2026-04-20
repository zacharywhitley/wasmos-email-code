//! S1.0 — Volume model and registry.
//!
//! A volume is a first-class storage resource that exists
//! independently of sessions. Sessions attach volumes; snapshots
//! reference them; reset preserves them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Volume schema version.
pub const VOLUME_SCHEMA_VERSION: u32 = 1;

// ----------------------------------------------------------------
// Volume identity
// ----------------------------------------------------------------

static VOLUME_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Generate a volume ID from name + creation context.
pub fn generate_volume_id(name: &str) -> String {
    let seq = VOLUME_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seed = format!(
        "vol:{}:{}:{}",
        name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        seq,
    );
    let hash = blake3::hash(seed.as_bytes());
    format!("vol-{}", &hash.to_hex()[..12])
}

// ----------------------------------------------------------------
// Volume kinds and modes
// ----------------------------------------------------------------

/// What kind of storage backing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VolumeKind {
    /// Raw block device (disk image).
    Block,
    /// File-backed filesystem image.
    Filesystem,
    /// Memory-only ephemeral storage.
    Tmpfs,
}

/// On-disk format of the volume data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VolumeFormat {
    /// Raw disk image.
    Raw,
    /// ext4 filesystem image.
    Ext4,
    /// squashfs (read-only compressed).
    Squashfs,
    /// No backing data (empty / tmpfs).
    Empty,
}

/// How a volume is attached to a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttachMode {
    /// Read-only — shared, no writes.
    ReadOnly,
    /// Read-write — exclusive, persists.
    ReadWrite,
    /// Copy-on-write — overlay discarded on reset.
    CopyOnWrite,
}

impl AttachMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
            Self::CopyOnWrite => "cow",
        }
    }

    pub fn survives_reset(&self) -> bool {
        match self {
            Self::ReadOnly => true,  // unchanged
            Self::ReadWrite => true, // persists
            Self::CopyOnWrite => false, // overlay discarded
        }
    }
}

// ----------------------------------------------------------------
// VolumeManifest
// ----------------------------------------------------------------

/// The volume contract — identity + metadata for a storage resource.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VolumeManifest {
    pub schema_version: u32,
    /// Unique volume identifier.
    pub id: String,
    /// Human-friendly name.
    pub name: String,
    /// Storage kind.
    pub kind: VolumeKind,
    /// On-disk format.
    pub format: VolumeFormat,
    /// Default attach mode.
    pub default_mode: AttachMode,
    /// Capacity in bytes.
    pub size_bytes: u64,
    /// Parent volume (for clones/forks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Content digest (for immutable volumes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Path to backing data file (relative to volume store).
    #[serde(default)]
    pub data_path: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Arbitrary metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl VolumeManifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse volume manifest: {}", e))
    }

    /// Compute canonical identity digest.
    pub fn identity_digest(&self) -> String {
        let val = serde_json::to_value(self).unwrap_or_default();
        let canonical = crate::trust::snapshot_format::canonical_json_value(&val);
        format!("blake3:{}", blake3::hash(canonical.as_bytes()).to_hex())
    }

    pub fn report(&self) {
        eprintln!("v86 volume: {} [{}]", self.id, self.name);
        eprintln!("  kind:     {:?}", self.kind);
        eprintln!("  format:   {:?}", self.format);
        eprintln!("  mode:     {}", self.default_mode.name());
        eprintln!("  size:     {} bytes ({} MiB)", self.size_bytes, self.size_bytes >> 20);
        if let Some(ref p) = self.parent {
            eprintln!("  parent:   {}", p);
        }
        if let Some(ref d) = self.digest {
            eprintln!("  digest:   {}", d);
        }
        if !self.data_path.is_empty() {
            eprintln!("  data:     {}", self.data_path);
        }
    }
}

// ----------------------------------------------------------------
// VolumeBinding — session attachment
// ----------------------------------------------------------------

/// How a volume is attached to a session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VolumeBinding {
    /// Volume ID being attached.
    pub volume_id: String,
    /// Guest-visible attachment point.
    pub attach_point: String,
    /// Attach mode (may override volume default).
    pub mode: AttachMode,
    /// Whether this binding is required for session start.
    pub required: bool,
}

/// Storage topology for a session.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StorageTopology {
    /// Attached volumes.
    pub bindings: Vec<VolumeBinding>,
    /// Active overlay ID (if any cow bindings exist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_overlay: Option<String>,
}

impl StorageTopology {
    pub fn has_persistent(&self) -> bool {
        self.bindings.iter().any(|b| b.mode == AttachMode::ReadWrite)
    }

    pub fn has_ephemeral(&self) -> bool {
        self.bindings.iter().any(|b| b.mode == AttachMode::CopyOnWrite)
    }

    /// Describe reset behavior for each binding.
    pub fn reset_summary(&self) -> Vec<(String, &'static str)> {
        self.bindings.iter().map(|b| {
            let behavior = if b.mode.survives_reset() {
                "persists"
            } else {
                "discarded"
            };
            (b.volume_id.clone(), behavior)
        }).collect()
    }
}

// ----------------------------------------------------------------
// VolumeRegistry
// ----------------------------------------------------------------

/// Persistent volume catalog.
pub struct VolumeRegistry {
    store: VolumeStore,
    path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct VolumeStore {
    volumes: BTreeMap<String, VolumeManifest>,
}

impl VolumeRegistry {
    /// Open or create a volume registry.
    pub fn open(path: &Path) -> Self {
        let store: VolumeStore = std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self { store, path: path.to_path_buf() }
    }

    /// Default registry path.
    pub fn default_path() -> PathBuf {
        PathBuf::from("/tmp/.wasmmachine/volumes.json")
    }

    /// Create and register a new volume.
    pub fn create(
        &mut self,
        name: &str,
        kind: VolumeKind,
        format: VolumeFormat,
        mode: AttachMode,
        size_bytes: u64,
    ) -> VolumeManifest {
        let id = generate_volume_id(name);
        let now = timestamp_now();
        let vol = VolumeManifest {
            schema_version: VOLUME_SCHEMA_VERSION,
            id: id.clone(),
            name: name.into(),
            kind,
            format,
            default_mode: mode,
            size_bytes,
            parent: None,
            digest: None,
            data_path: String::new(),
            created_at: now,
            metadata: BTreeMap::new(),
        };
        self.store.volumes.insert(id, vol.clone());
        self.save();
        vol
    }

    /// Register an existing volume manifest.
    pub fn register(&mut self, vol: VolumeManifest) {
        self.store.volumes.insert(vol.id.clone(), vol);
        self.save();
    }

    /// Get a volume by ID.
    pub fn get(&self, id: &str) -> Option<&VolumeManifest> {
        self.store.volumes.get(id)
    }

    /// Get a volume by name (first match).
    pub fn get_by_name(&self, name: &str) -> Option<&VolumeManifest> {
        self.store.volumes.values().find(|v| v.name == name)
    }

    /// List all volumes.
    pub fn list(&self) -> Vec<&VolumeManifest> {
        self.store.volumes.values().collect()
    }

    /// Clone a volume (creates a new volume with parent reference).
    pub fn clone_volume(&mut self, source_id: &str, new_name: &str) -> Result<VolumeManifest, String> {
        let source = self.store.volumes.get(source_id)
            .ok_or_else(|| format!("volume not found: {}", source_id))?
            .clone();
        let id = generate_volume_id(new_name);
        let now = timestamp_now();
        let vol = VolumeManifest {
            schema_version: VOLUME_SCHEMA_VERSION,
            id: id.clone(),
            name: new_name.into(),
            kind: source.kind,
            format: source.format,
            default_mode: source.default_mode,
            size_bytes: source.size_bytes,
            parent: Some(source.id),
            digest: source.digest.clone(),
            data_path: source.data_path.clone(),
            created_at: now,
            metadata: BTreeMap::new(),
        };
        self.store.volumes.insert(id, vol.clone());
        self.save();
        Ok(vol)
    }

    /// Remove a volume.
    pub fn remove(&mut self, id: &str) -> bool {
        let removed = self.store.volumes.remove(id).is_some();
        if removed { self.save(); }
        removed
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(&self.store).unwrap_or_default();
        let _ = std::fs::write(&self.path, json);
    }
}

fn timestamp_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_else(|_| "unknown".into())
}

// ----------------------------------------------------------------
// Volume constructors for common patterns
// ----------------------------------------------------------------

/// Create a persistent data volume manifest.
pub fn data_volume(name: &str, size_mib: u64) -> VolumeManifest {
    VolumeManifest {
        schema_version: VOLUME_SCHEMA_VERSION,
        id: generate_volume_id(name),
        name: name.into(),
        kind: VolumeKind::Block,
        format: VolumeFormat::Raw,
        default_mode: AttachMode::ReadWrite,
        size_bytes: size_mib * 1024 * 1024,
        parent: None,
        digest: None,
        data_path: String::new(),
        created_at: timestamp_now(),
        metadata: BTreeMap::new(),
    }
}

/// Create an ephemeral scratch volume manifest.
pub fn scratch_volume(name: &str, size_mib: u64) -> VolumeManifest {
    VolumeManifest {
        schema_version: VOLUME_SCHEMA_VERSION,
        id: generate_volume_id(name),
        name: name.into(),
        kind: VolumeKind::Tmpfs,
        format: VolumeFormat::Empty,
        default_mode: AttachMode::CopyOnWrite,
        size_bytes: size_mib * 1024 * 1024,
        parent: None,
        digest: None,
        data_path: String::new(),
        created_at: timestamp_now(),
        metadata: BTreeMap::new(),
    }
}

/// Create a read-only base image volume manifest.
pub fn base_image_volume(name: &str, size_bytes: u64, digest: &str, data_path: &str) -> VolumeManifest {
    VolumeManifest {
        schema_version: VOLUME_SCHEMA_VERSION,
        id: generate_volume_id(name),
        name: name.into(),
        kind: VolumeKind::Block,
        format: VolumeFormat::Raw,
        default_mode: AttachMode::ReadOnly,
        size_bytes,
        parent: None,
        digest: Some(digest.into()),
        data_path: data_path.into(),
        created_at: timestamp_now(),
        metadata: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_id_is_unique() {
        let id1 = generate_volume_id("test");
        let id2 = generate_volume_id("test");
        assert_ne!(id1, id2);
        assert!(id1.starts_with("vol-"));
    }

    #[test]
    fn manifest_json_roundtrip() {
        let v = data_volume("my-data", 256);
        let json = v.to_json();
        let parsed = VolumeManifest::from_json(&json).unwrap();
        assert_eq!(parsed.name, "my-data");
        assert_eq!(parsed.size_bytes, 256 * 1024 * 1024);
        assert_eq!(parsed.default_mode, AttachMode::ReadWrite);
    }

    #[test]
    fn attach_mode_reset_semantics() {
        assert!(AttachMode::ReadOnly.survives_reset());
        assert!(AttachMode::ReadWrite.survives_reset());
        assert!(!AttachMode::CopyOnWrite.survives_reset());
    }

    #[test]
    fn topology_reset_summary() {
        let topo = StorageTopology {
            bindings: vec![
                VolumeBinding {
                    volume_id: "vol-data".into(),
                    attach_point: "/dev/sda".into(),
                    mode: AttachMode::ReadWrite,
                    required: true,
                },
                VolumeBinding {
                    volume_id: "vol-cache".into(),
                    attach_point: "/dev/sdb".into(),
                    mode: AttachMode::CopyOnWrite,
                    required: false,
                },
            ],
            active_overlay: None,
        };
        let summary = topo.reset_summary();
        assert_eq!(summary[0], ("vol-data".into(), "persists"));
        assert_eq!(summary[1], ("vol-cache".into(), "discarded"));
        assert!(topo.has_persistent());
        assert!(topo.has_ephemeral());
    }

    #[test]
    fn registry_create_and_list() {
        let tmp = std::env::temp_dir().join("v86-test-volumes.json");
        let _ = std::fs::remove_file(&tmp);

        let mut reg = VolumeRegistry::open(&tmp);
        assert!(reg.list().is_empty());

        let v = reg.create("test-data", VolumeKind::Block, VolumeFormat::Raw, AttachMode::ReadWrite, 1<<20);
        assert_eq!(reg.list().len(), 1);
        assert!(reg.get(&v.id).is_some());
        assert!(reg.get_by_name("test-data").is_some());

        // Reload from disk
        let reg2 = VolumeRegistry::open(&tmp);
        assert_eq!(reg2.list().len(), 1);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn registry_clone_volume() {
        let tmp = std::env::temp_dir().join("v86-test-clone.json");
        let _ = std::fs::remove_file(&tmp);

        let mut reg = VolumeRegistry::open(&tmp);
        let original = reg.create("base", VolumeKind::Block, VolumeFormat::Raw, AttachMode::ReadOnly, 1<<20);
        let cloned = reg.clone_volume(&original.id, "forked").unwrap();

        assert_eq!(cloned.parent, Some(original.id.clone()));
        assert_eq!(cloned.name, "forked");
        assert_eq!(reg.list().len(), 2);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn registry_remove() {
        let tmp = std::env::temp_dir().join("v86-test-remove.json");
        let _ = std::fs::remove_file(&tmp);

        let mut reg = VolumeRegistry::open(&tmp);
        let v = reg.create("ephemeral", VolumeKind::Tmpfs, VolumeFormat::Empty, AttachMode::CopyOnWrite, 1<<20);
        assert_eq!(reg.list().len(), 1);
        assert!(reg.remove(&v.id));
        assert!(reg.list().is_empty());

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn constructors_produce_correct_defaults() {
        let d = data_volume("data", 100);
        assert_eq!(d.kind, VolumeKind::Block);
        assert_eq!(d.default_mode, AttachMode::ReadWrite);

        let s = scratch_volume("tmp", 50);
        assert_eq!(s.kind, VolumeKind::Tmpfs);
        assert_eq!(s.default_mode, AttachMode::CopyOnWrite);

        let b = base_image_volume("rootfs", 1<<30, "blake3:abc", "/images/root.img");
        assert_eq!(b.kind, VolumeKind::Block);
        assert_eq!(b.default_mode, AttachMode::ReadOnly);
        assert_eq!(b.digest, Some("blake3:abc".into()));
    }
}
