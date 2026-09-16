//! F1.0 — Filesystem attachment doctrine and guest exposure model.
//!
//! A filesystem attachment is a guest-visible hierarchical storage
//! surface, distinct from raw block storage. The guest sees a file
//! hierarchy; the control plane realizes it from an explicit backing.
//!
//! This mirrors the projection model:
//!   - block-storage = material block device
//!   - filesystem = guest-visible file hierarchy/interface
//!
//! Doctrine:
//!   - A filesystem is not "just a host path leaked into the VM"
//!   - The backing is explicit, inspectable, and overridable
//!   - Restore replays realization intent, not opaque FS state
//!   - The guest mechanism for seeing the filesystem is declared
//!   - Filesystem attachments are first-class in the resolution chain
//!
//! The five resource classes are now:
//!   - block-storage = raw persistence substrate
//!   - filesystem = hierarchical file exposure
//!   - network = transport interface
//!   - projection = external service exposure
//!   - compute = external execution

use std::collections::BTreeMap;

// ----------------------------------------------------------------
// Filesystem backing
// ----------------------------------------------------------------

/// How the filesystem is realized — what provides the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemBacking {
    /// Backed by a host directory (passthrough).
    HostDirectory,
    /// Synthetic: generated in-memory from a manifest.
    /// Used for config FS, tool drops, control plane state.
    Synthetic,
    /// Backed by a remote endpoint (object store, NFS, etc.).
    Remote,
    /// Backed by a compute attachment (wasm component providing FS).
    ComputeBacked,
}

impl FilesystemBacking {
    pub fn name(&self) -> &'static str {
        match self {
            Self::HostDirectory => "host-directory",
            Self::Synthetic => "synthetic",
            Self::Remote => "remote",
            Self::ComputeBacked => "compute-backed",
        }
    }

    /// Parse from string (matches BindingSpec.backing field).
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "host-directory" => Some(Self::HostDirectory),
            "synthetic" => Some(Self::Synthetic),
            "remote" => Some(Self::Remote),
            "compute" | "compute-backed" => Some(Self::ComputeBacked),
            _ => None,
        }
    }

    /// Whether this backing can be realized locally without network.
    pub fn is_local(&self) -> bool {
        matches!(self, Self::HostDirectory | Self::Synthetic)
    }
}

// ----------------------------------------------------------------
// Guest exposure method
// ----------------------------------------------------------------

/// How the filesystem surface is presented to the guest.
///
/// This is the key design seam: unlike compute/projection, the
/// guest kernel needs a concrete mechanism to see files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuestExposureMethod {
    /// Paravirtual shared folder device (e.g., virtio-9p-like).
    /// Best for dynamic, live-updating content.
    ParavirtualShare,
    /// Content injected into an existing mounted filesystem.
    /// Simplest: write files to a mounted ext4/FAT image before boot.
    InjectedMount,
    /// Synthetic block device containing a filesystem image.
    /// Guest mounts it normally; content is generated at realization.
    SyntheticImage,
    /// Plan 9 / 9P-like protocol over a paravirtual channel.
    /// Most flexible, but requires guest-side driver.
    Plan9Channel,
}

impl GuestExposureMethod {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ParavirtualShare => "paravirtual-share",
            Self::InjectedMount => "injected-mount",
            Self::SyntheticImage => "synthetic-image",
            Self::Plan9Channel => "plan9-channel",
        }
    }

    /// Whether this method requires a guest-side driver/module.
    pub fn requires_guest_driver(&self) -> bool {
        matches!(self, Self::ParavirtualShare | Self::Plan9Channel)
    }

    /// Whether content can be updated after boot.
    pub fn supports_live_update(&self) -> bool {
        matches!(self, Self::ParavirtualShare | Self::Plan9Channel)
    }
}

// ----------------------------------------------------------------
// Filesystem manifest
// ----------------------------------------------------------------

/// Declarative specification for a filesystem attachment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FilesystemManifest {
    /// Unique identifier.
    pub id: String,
    /// Human-friendly name.
    pub name: String,
    /// What backs this filesystem.
    pub backing: FilesystemBacking,
    /// Source (host path, remote URL, compute attachment name, or manifest).
    pub source: String,
    /// Guest mountpoint.
    pub mount_point: String,
    /// Access mode.
    pub mode: FilesystemMode,
    /// How the guest sees this filesystem.
    pub exposure: GuestExposureMethod,
    /// Whether to create the backing if it doesn't exist.
    pub create_if_absent: bool,
    /// For synthetic FS: the file tree specification.
    #[serde(default)]
    pub synthetic_tree: BTreeMap<String, SyntheticEntry>,
    /// Metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// Access mode for a filesystem attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemMode {
    ReadOnly,
    ReadWrite,
}

impl FilesystemMode {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReadOnly => "ro",
            Self::ReadWrite => "rw",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "rw" | "readwrite" | "read-write" => Self::ReadWrite,
            _ => Self::ReadOnly,
        }
    }
}

/// A single entry in a synthetic filesystem tree.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum SyntheticEntry {
    /// A file with content.
    File { content: String },
    /// A directory (contents defined by other entries with path prefix).
    Directory,
    /// A symlink.
    Symlink { target: String },
}

impl FilesystemManifest {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.mount_point.is_empty() {
            errors.push("mount_point is required".into());
        }
        if !self.mount_point.starts_with('/') {
            errors.push("mount_point must be an absolute path".into());
        }
        if self.backing == FilesystemBacking::HostDirectory && self.source.is_empty() {
            errors.push("host-directory backing requires a source path".into());
        }
        if self.backing == FilesystemBacking::Remote && self.source.is_empty() {
            errors.push("remote backing requires a source URL/endpoint".into());
        }
        if self.backing == FilesystemBacking::ComputeBacked && self.source.is_empty() {
            errors.push("compute-backed FS requires a compute attachment name".into());
        }
        if self.backing == FilesystemBacking::Synthetic && self.synthetic_tree.is_empty() {
            errors.push("synthetic backing requires at least one tree entry".into());
        }

        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "filesystem: {} [{}]",
            self.id, self.name,
        ));
        lines.push(format!(
            "  backing:  {} (source={})",
            self.backing.name(), self.source,
        ));
        lines.push(format!(
            "  mount:    {} ({})",
            self.mount_point, self.mode.name(),
        ));
        lines.push(format!(
            "  exposure: {} (driver_needed={}, live_update={})",
            self.exposure.name(),
            self.exposure.requires_guest_driver(),
            self.exposure.supports_live_update(),
        ));
        if self.create_if_absent {
            lines.push("  create:   yes".into());
        }
        if !self.synthetic_tree.is_empty() {
            lines.push(format!("  tree:     {} entries", self.synthetic_tree.len()));
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Restore semantics
// ----------------------------------------------------------------

/// How filesystem state is handled across snapshot/restore.
///
/// Doctrine: restore replays filesystem realization intent,
/// not opaque host FS session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemRestorePolicy {
    /// Re-realize from the same source (host dir, synthetic spec, etc.).
    /// Content may differ if the source changed between snapshot and restore.
    ReRealize,
    /// Content is part of the snapshot — restored byte-for-byte.
    /// Only viable for small synthetic or image-backed FS.
    SnapshotInline,
    /// Content is referenced by hash — verified on restore.
    /// Similar to block-storage snapshot references.
    ContentAddressed,
    /// Ephemeral — not restored. Fresh empty FS on every restore.
    Ephemeral,
}

impl FilesystemRestorePolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ReRealize => "re-realize",
            Self::SnapshotInline => "snapshot-inline",
            Self::ContentAddressed => "content-addressed",
            Self::Ephemeral => "ephemeral",
        }
    }

    /// Whether the restore source is guaranteed to match the snapshot.
    pub fn is_deterministic(&self) -> bool {
        matches!(self, Self::SnapshotInline | Self::ContentAddressed)
    }
}

// ----------------------------------------------------------------
// Constructors for common patterns
// ----------------------------------------------------------------

/// Create a host-directory backed filesystem (shared folder style).
pub fn host_directory_share(
    name: &str,
    host_path: &str,
    mount_point: &str,
    mode: FilesystemMode,
) -> FilesystemManifest {
    FilesystemManifest {
        id: format!("fs-{}", name),
        name: name.into(),
        backing: FilesystemBacking::HostDirectory,
        source: host_path.into(),
        mount_point: mount_point.into(),
        mode,
        exposure: GuestExposureMethod::InjectedMount,
        create_if_absent: false,
        synthetic_tree: BTreeMap::new(),
        metadata: BTreeMap::new(),
    }
}

/// Create a synthetic config filesystem.
pub fn config_filesystem(
    name: &str,
    mount_point: &str,
    entries: BTreeMap<String, SyntheticEntry>,
) -> FilesystemManifest {
    FilesystemManifest {
        id: format!("fs-{}", name),
        name: name.into(),
        backing: FilesystemBacking::Synthetic,
        source: "inline".into(),
        mount_point: mount_point.into(),
        mode: FilesystemMode::ReadOnly,
        exposure: GuestExposureMethod::SyntheticImage,
        create_if_absent: true,
        synthetic_tree: entries,
        metadata: BTreeMap::new(),
    }
}

/// Create an artifact/tool-drop filesystem.
pub fn tool_drop_filesystem(
    name: &str,
    host_path: &str,
    mount_point: &str,
) -> FilesystemManifest {
    FilesystemManifest {
        id: format!("fs-{}", name),
        name: name.into(),
        backing: FilesystemBacking::HostDirectory,
        source: host_path.into(),
        mount_point: mount_point.into(),
        mode: FilesystemMode::ReadOnly,
        exposure: GuestExposureMethod::InjectedMount,
        create_if_absent: false,
        synthetic_tree: BTreeMap::new(),
        metadata: BTreeMap::new(),
    }
}

/// Create a compute-backed filesystem (wasm component provides FS).
pub fn compute_backed_filesystem(
    name: &str,
    compute_attachment: &str,
    mount_point: &str,
    mode: FilesystemMode,
) -> FilesystemManifest {
    FilesystemManifest {
        id: format!("fs-{}", name),
        name: name.into(),
        backing: FilesystemBacking::ComputeBacked,
        source: compute_attachment.into(),
        mount_point: mount_point.into(),
        mode,
        exposure: GuestExposureMethod::ParavirtualShare,
        create_if_absent: false,
        synthetic_tree: BTreeMap::new(),
        metadata: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Backing --

    #[test]
    fn backing_from_str() {
        assert_eq!(FilesystemBacking::from_str("host-directory"), Some(FilesystemBacking::HostDirectory));
        assert_eq!(FilesystemBacking::from_str("synthetic"), Some(FilesystemBacking::Synthetic));
        assert_eq!(FilesystemBacking::from_str("remote"), Some(FilesystemBacking::Remote));
        assert_eq!(FilesystemBacking::from_str("compute"), Some(FilesystemBacking::ComputeBacked));
        assert_eq!(FilesystemBacking::from_str("compute-backed"), Some(FilesystemBacking::ComputeBacked));
        assert_eq!(FilesystemBacking::from_str("unknown"), None);
    }

    #[test]
    fn backing_locality() {
        assert!(FilesystemBacking::HostDirectory.is_local());
        assert!(FilesystemBacking::Synthetic.is_local());
        assert!(!FilesystemBacking::Remote.is_local());
        assert!(!FilesystemBacking::ComputeBacked.is_local());
    }

    // -- Exposure method --

    #[test]
    fn exposure_properties() {
        assert!(!GuestExposureMethod::InjectedMount.requires_guest_driver());
        assert!(!GuestExposureMethod::SyntheticImage.requires_guest_driver());
        assert!(GuestExposureMethod::ParavirtualShare.requires_guest_driver());
        assert!(GuestExposureMethod::Plan9Channel.requires_guest_driver());

        assert!(GuestExposureMethod::ParavirtualShare.supports_live_update());
        assert!(GuestExposureMethod::Plan9Channel.supports_live_update());
        assert!(!GuestExposureMethod::InjectedMount.supports_live_update());
        assert!(!GuestExposureMethod::SyntheticImage.supports_live_update());
    }

    // -- Mode --

    #[test]
    fn mode_parsing() {
        assert_eq!(FilesystemMode::from_str("ro"), FilesystemMode::ReadOnly);
        assert_eq!(FilesystemMode::from_str("rw"), FilesystemMode::ReadWrite);
        assert_eq!(FilesystemMode::from_str("readwrite"), FilesystemMode::ReadWrite);
        assert_eq!(FilesystemMode::from_str("anything"), FilesystemMode::ReadOnly);
    }

    // -- Validation --

    #[test]
    fn valid_host_directory_passes() {
        let fs = host_directory_share("data", "/tmp", "/mnt/data", FilesystemMode::ReadOnly);
        assert!(fs.validate().is_ok());
    }

    #[test]
    fn empty_mount_point_rejected() {
        let mut fs = host_directory_share("bad", "/tmp", "", FilesystemMode::ReadOnly);
        fs.mount_point = String::new();
        let errs = fs.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("mount_point")));
    }

    #[test]
    fn relative_mount_point_rejected() {
        let mut fs = host_directory_share("bad", "/tmp", "relative/path", FilesystemMode::ReadOnly);
        fs.mount_point = "relative/path".into();
        let errs = fs.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("absolute")));
    }

    #[test]
    fn host_directory_needs_source() {
        let mut fs = host_directory_share("bad", "", "/mnt/x", FilesystemMode::ReadOnly);
        fs.source = String::new();
        let errs = fs.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("source path")));
    }

    #[test]
    fn synthetic_needs_tree() {
        let mut fs = config_filesystem("cfg", "/cfg", BTreeMap::new());
        fs.synthetic_tree.clear();
        let errs = fs.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("tree entry")));
    }

    #[test]
    fn valid_synthetic_with_entries() {
        let mut entries = BTreeMap::new();
        entries.insert("config.json".into(), SyntheticEntry::File {
            content: r#"{"key":"value"}"#.into(),
        });
        let fs = config_filesystem("cfg", "/cfg", entries);
        assert!(fs.validate().is_ok());
    }

    #[test]
    fn compute_backed_needs_source() {
        let mut fs = compute_backed_filesystem("db", "", "/mnt/db", FilesystemMode::ReadOnly);
        fs.source = String::new();
        let errs = fs.validate().unwrap_err();
        assert!(errs.iter().any(|e| e.contains("compute attachment")));
    }

    // -- Constructors --

    #[test]
    fn host_directory_constructor() {
        let fs = host_directory_share("share", "/host/data", "/mnt/share", FilesystemMode::ReadWrite);
        assert_eq!(fs.backing, FilesystemBacking::HostDirectory);
        assert_eq!(fs.source, "/host/data");
        assert_eq!(fs.mount_point, "/mnt/share");
        assert_eq!(fs.mode, FilesystemMode::ReadWrite);
        assert_eq!(fs.exposure, GuestExposureMethod::InjectedMount);
    }

    #[test]
    fn config_filesystem_constructor() {
        let mut entries = BTreeMap::new();
        entries.insert("env".into(), SyntheticEntry::File { content: "prod".into() });
        let fs = config_filesystem("env", "/cfg", entries);
        assert_eq!(fs.backing, FilesystemBacking::Synthetic);
        assert_eq!(fs.mode, FilesystemMode::ReadOnly);
        assert_eq!(fs.exposure, GuestExposureMethod::SyntheticImage);
        assert_eq!(fs.synthetic_tree.len(), 1);
    }

    #[test]
    fn compute_backed_constructor() {
        let fs = compute_backed_filesystem("wasm-fs", "compute.storage", "/mnt/wasm", FilesystemMode::ReadOnly);
        assert_eq!(fs.backing, FilesystemBacking::ComputeBacked);
        assert_eq!(fs.source, "compute.storage");
        assert_eq!(fs.exposure, GuestExposureMethod::ParavirtualShare);
    }

    // -- Explain --

    #[test]
    fn explain_includes_all_fields() {
        let fs = host_directory_share("test", "/data", "/mnt/test", FilesystemMode::ReadOnly);
        let explain = fs.explain();
        assert!(explain.contains("fs-test"));
        assert!(explain.contains("host-directory"));
        assert!(explain.contains("/data"));
        assert!(explain.contains("/mnt/test"));
        assert!(explain.contains("ro"));
        assert!(explain.contains("injected-mount"));
    }

    // -- Restore policy --

    #[test]
    fn restore_policy_determinism() {
        assert!(FilesystemRestorePolicy::SnapshotInline.is_deterministic());
        assert!(FilesystemRestorePolicy::ContentAddressed.is_deterministic());
        assert!(!FilesystemRestorePolicy::ReRealize.is_deterministic());
        assert!(!FilesystemRestorePolicy::Ephemeral.is_deterministic());
    }

    // -- JSON roundtrip --

    #[test]
    fn manifest_json_roundtrip() {
        let mut entries = BTreeMap::new();
        entries.insert("hello.txt".into(), SyntheticEntry::File { content: "world".into() });
        let fs = config_filesystem("cfg", "/cfg", entries);
        let json = fs.to_json();
        let parsed: FilesystemManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "cfg");
        assert_eq!(parsed.backing, FilesystemBacking::Synthetic);
        assert_eq!(parsed.synthetic_tree.len(), 1);
    }
}
