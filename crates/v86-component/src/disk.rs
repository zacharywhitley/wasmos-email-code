//! S1.4 — Durable block device model.
//!
//! A disk is an external durable resource with independent identity
//! and lifecycle. Snapshots reference disks; they do not contain them.
//! Reset reverts execution state but preserves durable disks.
//!
//! Doctrine:
//!   - Disks have stable IDs independent of snapshots/sessions.
//!   - Snapshots record disk attachment references, not disk data.
//!   - Reset preserves attached durable disks.
//!   - Restore reattaches referenced disks.
//!   - Deleting a snapshot does not delete referenced disks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ----------------------------------------------------------------
// Disk identity
// ----------------------------------------------------------------

static DISK_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Generate a stable disk ID.
pub fn generate_disk_id(name: &str) -> String {
    let seq = DISK_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seed = format!("disk:{}:{}:{}", name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis()).unwrap_or(0),
        seq,
    );
    format!("disk-{}", &blake3::hash(seed.as_bytes()).to_hex()[..12])
}

// ----------------------------------------------------------------
// Enums
// ----------------------------------------------------------------

/// Bus/interface type for the disk attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BusType {
    Ide,
    VirtioBlk,
}

/// Mutability mode for the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskMode {
    /// Read-write — guest writes persist to backing file.
    ReadWrite,
    /// Read-only — guest writes rejected at device level.
    ReadOnly,
    /// Copy-on-write — writes go to ephemeral overlay, discarded on reset.
    CopyOnWrite,
}

impl DiskMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReadWrite => "rw",
            Self::ReadOnly => "ro",
            Self::CopyOnWrite => "cow",
        }
    }

    pub fn survives_reset(&self) -> bool {
        match self {
            Self::ReadWrite => true,
            Self::ReadOnly => true,  // unchanged
            Self::CopyOnWrite => false,  // overlay discarded
        }
    }

    pub fn survives_snapshot_delete(&self) -> bool {
        // Disks always survive snapshot deletion — they are external.
        true
    }
}

/// Lifecycle class for the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskLifecycle {
    /// External durable — survives all session/snapshot operations.
    External,
    /// Session-scoped — destroyed when session terminates.
    SessionScoped,
}

// ----------------------------------------------------------------
// DiskManifest
// ----------------------------------------------------------------

/// The identity and metadata of a durable block device.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiskManifest {
    /// Stable disk identifier.
    pub id: String,
    /// Human-friendly name.
    pub name: String,
    /// Host-side backing file path.
    pub backing_path: String,
    /// Disk size in bytes.
    pub size_bytes: u64,
    /// Bus type.
    pub bus: BusType,
    /// Default mutability mode.
    pub mode: DiskMode,
    /// Lifecycle class.
    pub lifecycle: DiskLifecycle,
    /// Content digest of the backing file (optional, for immutable disks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Arbitrary metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

impl DiskManifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse disk manifest: {}", e))
    }

    pub fn report(&self) {
        eprintln!("v86 disk: {} [{}]", self.id, self.name);
        eprintln!("  backing: {}", self.backing_path);
        eprintln!("  size:    {} bytes ({} MiB)", self.size_bytes, self.size_bytes >> 20);
        eprintln!("  bus:     {:?}", self.bus);
        eprintln!("  mode:    {}", self.mode.name());
        eprintln!("  lifecycle: {:?}", self.lifecycle);
        if let Some(ref d) = self.content_digest {
            eprintln!("  digest:  {}", d);
        }
    }

    /// Check if the backing file exists on disk.
    pub fn backing_exists(&self) -> bool {
        Path::new(&self.backing_path).exists()
    }
}

// ----------------------------------------------------------------
// DiskAttachment — snapshot/session reference to a disk
// ----------------------------------------------------------------

/// A reference from a snapshot or session to an attached disk.
/// This is what gets stored in snapshot metadata — NOT the disk data.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiskAttachment {
    /// Disk ID being attached.
    pub disk_id: String,
    /// Mode override (may differ from disk default).
    pub mode: DiskMode,
    /// Bus type.
    pub bus: BusType,
    /// Guest-visible device hint (e.g., "sda", "hda").
    pub guest_device: String,
    /// Whether this attachment is required for restore.
    pub required: bool,
}

/// The set of disk attachments for a machine state.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttachmentSet {
    pub disks: Vec<DiskAttachment>,
}

impl AttachmentSet {
    pub fn is_empty(&self) -> bool {
        self.disks.is_empty()
    }

    /// Report what happens to each disk on reset.
    pub fn reset_report(&self) -> Vec<(String, &'static str)> {
        self.disks.iter().map(|a| {
            (a.disk_id.clone(), if a.mode.survives_reset() { "preserved" } else { "overlay discarded" })
        }).collect()
    }

    /// Validate that all required disks exist in the registry.
    pub fn validate(&self, registry: &DiskRegistry) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        for a in &self.disks {
            match registry.get(&a.disk_id) {
                Some(disk) => {
                    if !disk.backing_exists() {
                        errors.push(format!(
                            "disk '{}' backing file missing: {}",
                            a.disk_id, disk.backing_path,
                        ));
                    }
                }
                None => {
                    if a.required {
                        errors.push(format!("required disk '{}' not in registry", a.disk_id));
                    }
                }
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}

// ----------------------------------------------------------------
// DiskRegistry
// ----------------------------------------------------------------

/// Persistent disk catalog — tracks all known durable disks.
pub struct DiskRegistry {
    store: DiskStore,
    path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct DiskStore {
    disks: BTreeMap<String, DiskManifest>,
}

impl DiskRegistry {
    pub fn open(path: &Path) -> Self {
        let store: DiskStore = std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self { store, path: path.to_path_buf() }
    }

    pub fn default_path() -> PathBuf {
        PathBuf::from("/tmp/.wasmmachine/disks.json")
    }

    /// Default backing directory for disk images.
    pub fn default_backing_dir() -> PathBuf {
        PathBuf::from("/tmp/.wasmmachine/disks")
    }

    /// Create a new disk with a blank backing file.
    pub fn create(
        &mut self,
        name: &str,
        size_bytes: u64,
        mode: DiskMode,
    ) -> Result<DiskManifest, String> {
        let id = generate_disk_id(name);
        let backing_dir = Self::default_backing_dir();
        let _ = std::fs::create_dir_all(&backing_dir);
        let backing_path = backing_dir.join(format!("{}.img", id));

        // Create blank backing file.
        let zeros = vec![0u8; size_bytes as usize];
        std::fs::write(&backing_path, &zeros)
            .map_err(|e| format!("create backing file: {}", e))?;

        let disk = DiskManifest {
            id: id.clone(),
            name: name.into(),
            backing_path: backing_path.to_string_lossy().into(),
            size_bytes,
            bus: BusType::Ide,
            mode,
            lifecycle: DiskLifecycle::External,
            content_digest: None,
            created_at: timestamp_now(),
            metadata: BTreeMap::new(),
        };
        self.store.disks.insert(id, disk.clone());
        self.save();
        Ok(disk)
    }

    /// Register an existing disk (e.g., from V86_DISK path).
    pub fn register(&mut self, disk: DiskManifest) {
        self.store.disks.insert(disk.id.clone(), disk);
        self.save();
    }

    pub fn get(&self, id: &str) -> Option<&DiskManifest> {
        self.store.disks.get(id)
    }

    pub fn get_by_name(&self, name: &str) -> Option<&DiskManifest> {
        self.store.disks.values().find(|d| d.name == name)
    }

    pub fn list(&self) -> Vec<&DiskManifest> {
        self.store.disks.values().collect()
    }

    /// Remove a disk from the registry (does NOT delete the backing file).
    pub fn unregister(&mut self, id: &str) -> bool {
        let removed = self.store.disks.remove(id).is_some();
        if removed { self.save(); }
        removed
    }

    /// Remove a disk and delete its backing file.
    pub fn destroy(&mut self, id: &str) -> Result<bool, String> {
        if let Some(disk) = self.store.disks.remove(id) {
            let _ = std::fs::remove_file(&disk.backing_path);
            self.save();
            Ok(true)
        } else {
            Ok(false)
        }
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
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_id_is_unique() {
        let id1 = generate_disk_id("test");
        let id2 = generate_disk_id("test");
        assert_ne!(id1, id2);
        assert!(id1.starts_with("disk-"));
    }

    #[test]
    fn manifest_json_roundtrip() {
        let d = DiskManifest {
            id: "disk-abc123".into(),
            name: "data".into(),
            backing_path: "/tmp/data.img".into(),
            size_bytes: 4 << 20,
            bus: BusType::Ide,
            mode: DiskMode::ReadWrite,
            lifecycle: DiskLifecycle::External,
            content_digest: None,
            created_at: "0ms".into(),
            metadata: BTreeMap::new(),
        };
        let json = d.to_json();
        let parsed = DiskManifest::from_json(&json).unwrap();
        assert_eq!(parsed, d);
    }

    #[test]
    fn mode_semantics() {
        assert!(DiskMode::ReadWrite.survives_reset());
        assert!(DiskMode::ReadOnly.survives_reset());
        assert!(!DiskMode::CopyOnWrite.survives_reset());
        // All modes survive snapshot deletion
        assert!(DiskMode::ReadWrite.survives_snapshot_delete());
        assert!(DiskMode::CopyOnWrite.survives_snapshot_delete());
    }

    #[test]
    fn attachment_set_validation() {
        let tmp = std::env::temp_dir().join("v86-test-disk-reg.json");
        let _ = std::fs::remove_file(&tmp);
        let mut reg = DiskRegistry::open(&tmp);
        let disk = reg.create("test", 1024, DiskMode::ReadWrite).unwrap();

        let set = AttachmentSet {
            disks: vec![DiskAttachment {
                disk_id: disk.id.clone(),
                mode: DiskMode::ReadWrite,
                bus: BusType::Ide,
                guest_device: "sda".into(),
                required: true,
            }],
        };
        assert!(set.validate(&reg).is_ok());

        // Missing disk
        let bad_set = AttachmentSet {
            disks: vec![DiskAttachment {
                disk_id: "nonexistent".into(),
                mode: DiskMode::ReadWrite,
                bus: BusType::Ide,
                guest_device: "sda".into(),
                required: true,
            }],
        };
        assert!(bad_set.validate(&reg).is_err());

        let _ = std::fs::remove_file(&tmp);
        let _ = reg.destroy(&disk.id);
    }

    #[test]
    fn registry_create_and_list() {
        let tmp = std::env::temp_dir().join("v86-test-disk-reg2.json");
        let _ = std::fs::remove_file(&tmp);
        let mut reg = DiskRegistry::open(&tmp);

        let d = reg.create("mydata", 2048, DiskMode::ReadWrite).unwrap();
        assert_eq!(reg.list().len(), 1);
        assert!(reg.get(&d.id).is_some());
        assert!(reg.get_by_name("mydata").is_some());

        // Unregister does not delete backing
        let path = d.backing_path.clone();
        assert!(reg.unregister(&d.id));
        assert!(reg.list().is_empty());
        assert!(Path::new(&path).exists()); // backing still exists

        // Destroy deletes backing
        let d2 = reg.create("temp", 1024, DiskMode::ReadWrite).unwrap();
        let path2 = d2.backing_path.clone();
        assert!(reg.destroy(&d2.id).unwrap());
        assert!(!Path::new(&path2).exists()); // backing deleted

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_report() {
        let set = AttachmentSet {
            disks: vec![
                DiskAttachment {
                    disk_id: "d1".into(), mode: DiskMode::ReadWrite,
                    bus: BusType::Ide, guest_device: "sda".into(), required: true,
                },
                DiskAttachment {
                    disk_id: "d2".into(), mode: DiskMode::CopyOnWrite,
                    bus: BusType::Ide, guest_device: "sdb".into(), required: false,
                },
            ],
        };
        let report = set.reset_report();
        assert_eq!(report[0], ("d1".into(), "preserved"));
        assert_eq!(report[1], ("d2".into(), "overlay discarded"));
    }
}
