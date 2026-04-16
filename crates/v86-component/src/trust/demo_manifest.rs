//! Demo manifest schema — defines the structure of a publishable
//! demo bundle for the S0 end-to-end lifecycle closure.
//!
//! A demo manifest describes a curated machine experience:
//! which base image, firmware, and snapshots are included, and
//! how the web demo should present them.
//!
//! ## On-disk layout
//!
//! ```text
//! demo/alpine-shell/
//!   demo-manifest.json
//!   base/
//!     disk.img           (optional — only if demo uses a disk)
//!     firmware.bin        (optional — only if bundled, not built-in)
//!   snapshots/
//!     shell-ready/
//!       manifest.json     (SnapshotManifest from trust/snapshot_format)
//!       cpu/
//!       memory/
//!       devices/
//!     boot-ready/
//!       manifest.json
//!       ...
//! ```

// ----------------------------------------------------------------
// DemoManifest
// ----------------------------------------------------------------

/// Top-level manifest for a demo bundle.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DemoManifest {
    /// Schema version for the demo manifest format.
    pub schema_version: u32,
    /// Human-readable demo name (e.g. "Alpine Shell").
    pub name: String,
    /// Short description for catalog display.
    pub description: String,
    /// Machine configuration.
    pub machine: DemoMachineConfig,
    /// Available entry points — each is a snapshot the user can
    /// start from.
    pub entries: Vec<DemoEntry>,
    /// Optional base artifacts bundled with the demo.
    pub base_artifacts: Vec<DemoArtifact>,
}

pub const DEMO_MANIFEST_VERSION: u32 = 1;

impl DemoManifest {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            schema_version: DEMO_MANIFEST_VERSION,
            name: name.into(),
            description: description.into(),
            machine: DemoMachineConfig::default(),
            entries: Vec::new(),
            base_artifacts: Vec::new(),
        }
    }

    pub fn with_entry(mut self, entry: DemoEntry) -> Self {
        self.entries.push(entry);
        self
    }

    pub fn with_artifact(mut self, artifact: DemoArtifact) -> Self {
        self.base_artifacts.push(artifact);
        self
    }

    pub fn with_machine(mut self, machine: DemoMachineConfig) -> Self {
        self.machine = machine;
        self
    }

    /// Find the default entry (first entry marked as default, or
    /// the first entry if none are marked).
    pub fn default_entry(&self) -> Option<&DemoEntry> {
        self.entries
            .iter()
            .find(|e| e.default)
            .or_else(|| self.entries.first())
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// DemoMachineConfig
// ----------------------------------------------------------------

/// Machine shape for the demo.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DemoMachineConfig {
    pub memory_bytes: u64,
    pub firmware: String,
    pub guest_arch: String,
    pub cpu_model: String,
}

impl Default for DemoMachineConfig {
    fn default() -> Self {
        Self {
            memory_bytes: 64 * 1024 * 1024,
            firmware: "seabios".into(),
            guest_arch: "x86_32".into(),
            cpu_model: "v86-compatible-v1".into(),
        }
    }
}

// ----------------------------------------------------------------
// DemoEntry
// ----------------------------------------------------------------

/// A single entry point in the demo — typically a snapshot that
/// the user can start from.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DemoEntry {
    /// Entry identifier (e.g. "shell-ready", "cold-boot").
    pub id: String,
    /// Human-readable label for the UI.
    pub label: String,
    /// How this entry should be started.
    pub kind: DemoEntryKind,
    /// Relative path to the snapshot directory (from the demo
    /// bundle root).  `None` for cold-boot entries.
    pub snapshot_path: Option<String>,
    /// Whether this is the default entry shown first.
    pub default: bool,
}

/// How a demo entry starts the machine.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum DemoEntryKind {
    /// Restore from a captured snapshot — fast, no boot.
    SnapshotRestore,
    /// Cold boot from firmware — shows full boot sequence.
    ColdBoot,
    /// Boot + apply a disk overlay for persistent state.
    PersistentRestore,
}

// ----------------------------------------------------------------
// DemoArtifact
// ----------------------------------------------------------------

/// A base artifact bundled with the demo.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DemoArtifact {
    /// Artifact identifier (e.g. "disk", "firmware", "kernel").
    pub id: String,
    /// Relative path from the demo bundle root.
    pub path: String,
    /// SHA-256 hash for integrity verification.
    pub sha256: String,
    /// Size in bytes.
    pub size: u64,
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_manifest_json_roundtrip() {
        let manifest = DemoManifest::new("Alpine Shell", "Interactive Alpine Linux shell")
            .with_machine(DemoMachineConfig {
                memory_bytes: 128 * 1024 * 1024,
                firmware: "seabios".into(),
                guest_arch: "x86_32".into(),
                cpu_model: "v86-compatible-v1".into(),
            })
            .with_entry(DemoEntry {
                id: "shell-ready".into(),
                label: "Shell Ready (instant)".into(),
                kind: DemoEntryKind::SnapshotRestore,
                snapshot_path: Some("snapshots/shell-ready".into()),
                default: true,
            })
            .with_entry(DemoEntry {
                id: "cold-boot".into(),
                label: "Cold Boot (full boot sequence)".into(),
                kind: DemoEntryKind::ColdBoot,
                snapshot_path: None,
                default: false,
            })
            .with_artifact(DemoArtifact {
                id: "disk".into(),
                path: "base/disk.img".into(),
                sha256: "sha256:abc123".into(),
                size: 64 * 1024 * 1024,
            });

        let json = manifest.to_json().unwrap();
        assert!(json.contains("Alpine Shell"));
        assert!(json.contains("shell-ready"));
        assert!(json.contains("snapshot-restore"));
        let parsed = DemoManifest::from_json(&json).unwrap();
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn default_entry_picks_marked_default() {
        let manifest = DemoManifest::new("test", "test")
            .with_entry(DemoEntry {
                id: "a".into(),
                label: "A".into(),
                kind: DemoEntryKind::ColdBoot,
                snapshot_path: None,
                default: false,
            })
            .with_entry(DemoEntry {
                id: "b".into(),
                label: "B".into(),
                kind: DemoEntryKind::SnapshotRestore,
                snapshot_path: Some("snapshots/b".into()),
                default: true,
            });
        assert_eq!(manifest.default_entry().unwrap().id, "b");
    }

    #[test]
    fn default_entry_falls_back_to_first() {
        let manifest = DemoManifest::new("test", "test")
            .with_entry(DemoEntry {
                id: "a".into(),
                label: "A".into(),
                kind: DemoEntryKind::ColdBoot,
                snapshot_path: None,
                default: false,
            });
        assert_eq!(manifest.default_entry().unwrap().id, "a");
    }

    #[test]
    fn demo_entry_kind_serde() {
        let json = serde_json::to_string(&DemoEntryKind::PersistentRestore).unwrap();
        assert_eq!(json, "\"persistent-restore\"");
        let parsed: DemoEntryKind = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, DemoEntryKind::PersistentRestore);
    }

    #[test]
    fn demo_manifest_schema_version() {
        let m = DemoManifest::new("test", "test");
        assert_eq!(m.schema_version, DEMO_MANIFEST_VERSION);
    }
}
