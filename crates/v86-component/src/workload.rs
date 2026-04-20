//! W1.0 — Workload contract.
//!
//! A workload manifest declares what a snapshot artifact means
//! operationally: what it expects, what it allows, and what
//! invariants must hold before restore.
//!
//! The manifest is stored as `workload.json` adjacent to the
//! snapshot directory or embedded in a portable bundle.

use std::collections::BTreeMap;

/// Schema version for workload manifests.
pub const WORKLOAD_SCHEMA_VERSION: u32 = 1;

// ----------------------------------------------------------------
// WorkloadManifest
// ----------------------------------------------------------------

/// The workload contract — declares the operational semantics of
/// a snapshot artifact.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkloadManifest {
    /// Schema version.
    pub schema_version: u32,

    /// Human-readable workload name (e.g., "dev-shell", "rescue-env").
    pub name: String,

    /// Semantic version of this workload definition.
    pub version: String,

    /// Human-readable description.
    #[serde(default)]
    pub description: String,

    // ---- Artifact binding ----

    /// Identity digest of the bound snapshot artifact (R5.2).
    /// If present, restore MUST verify the artifact matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_identity: Option<String>,

    /// Integrity root hash of the bound snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_integrity_root: Option<String>,

    // ---- Operational contract ----

    /// What this workload is intended for.
    pub intended_use: IntendedUse,

    /// How this workload may be started.
    pub entry_mode: EntryMode,

    /// Console expectations.
    pub console: ConsolePolicy,

    /// Network policy.
    pub network: NetworkPolicy,

    /// Storage / mount expectations.
    pub storage: StoragePolicy,

    /// Resource ceilings.
    pub resources: ResourceLimits,

    // ---- Parameters ----

    /// Admissible environment variables / operator knobs.
    #[serde(default)]
    pub parameters: Vec<ParameterDef>,

    // ---- Trust hints ----

    /// Minimum acceptable restore policy mode.
    #[serde(default)]
    pub minimum_trust: Option<String>,

    /// Required signer ID (if set, only this signer's artifacts are accepted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_signer: Option<String>,

    // ---- Metadata ----

    /// Arbitrary key-value metadata.
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

/// What this workload is intended for.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntendedUse {
    /// Interactive shell session.
    InteractiveShell,
    /// Non-interactive batch/test runner.
    BatchRunner,
    /// Network appliance (router, DNS, etc.).
    Appliance,
    /// Rescue/recovery environment.
    RescueShell,
    /// Development environment.
    DevEnvironment,
    /// Custom use — described in metadata.
    Custom,
}

/// How this workload may be started.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntryMode {
    /// Resume from snapshot only — cold boot not allowed.
    ResumeOnly,
    /// Prefer resume, fall back to cold boot if snapshot unavailable.
    ResumeOrColdBoot,
    /// Cold boot only — no snapshot restore.
    ColdBootOnly,
}

/// Console expectations.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConsolePolicy {
    /// Whether the workload expects an interactive console (stdin).
    pub interactive: bool,
    /// Console device type.
    #[serde(default = "default_console_device")]
    pub device: String,
}

fn default_console_device() -> String { "serial".into() }

/// Network policy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NetworkPolicy {
    /// Whether the workload requires network access.
    pub required: bool,
    /// Allowed network modes.
    #[serde(default)]
    pub allowed_modes: Vec<String>,
}

/// Storage policy.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoragePolicy {
    /// Whether persistent storage is required.
    pub persistent_required: bool,
    /// Expected mount points.
    #[serde(default)]
    pub expected_mounts: Vec<MountExpectation>,
}

/// A single expected mount point.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MountExpectation {
    pub guest_path: String,
    pub kind: String, // "tmpfs", "ext4", "9p", etc.
    pub required: bool,
}

/// Resource ceilings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResourceLimits {
    /// Maximum memory in bytes (0 = no limit).
    pub max_memory_bytes: u64,
    /// Maximum vCPUs (0 = no limit).
    pub max_vcpus: u32,
}

/// A declared operator-tunable parameter.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ParameterDef {
    /// Environment variable name.
    pub env_var: String,
    /// Human-readable description.
    pub description: String,
    /// Default value (empty = no default, must be set).
    #[serde(default)]
    pub default: String,
    /// Whether this parameter is required.
    #[serde(default)]
    pub required: bool,
}

// ----------------------------------------------------------------
// Canonical hashing
// ----------------------------------------------------------------

impl WorkloadManifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse workload manifest: {}", e))
    }

    /// Canonical identity digest of this workload contract.
    pub fn contract_digest(&self) -> String {
        // Hash the canonical JSON (sorted keys, no whitespace).
        let val = serde_json::to_value(self).unwrap_or_default();
        let canonical = crate::trust::snapshot_format::canonical_json_value(&val);
        format!("blake3:{}", blake3::hash(canonical.as_bytes()).to_hex())
    }

    /// Load from a file path.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let json = std::fs::read_to_string(path)
            .map_err(|e| format!("read {}: {}", path.display(), e))?;
        Self::from_json(&json)
    }

    /// Save to a file path.
    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        std::fs::write(path, self.to_json())
            .map_err(|e| format!("write {}: {}", path.display(), e))
    }
}

// ----------------------------------------------------------------
// Admission validation
// ----------------------------------------------------------------

/// Result of validating a workload contract against the restore
/// environment.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AdmissionResult {
    pub admitted: bool,
    pub violations: Vec<AdmissionViolation>,
    pub warnings: Vec<String>,
}

/// A single contract violation that blocks admission.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AdmissionViolation {
    pub field: String,
    pub expected: String,
    pub actual: String,
    pub reason: String,
}

/// Validate a workload manifest against the restore environment.
pub fn validate_admission(
    manifest: &WorkloadManifest,
    snapshot_identity: &str,
    snapshot_integrity_root: &str,
    machine_memory_bytes: u64,
    machine_vcpus: u32,
    is_restore: bool,
    has_network: bool,
    has_interactive_console: bool,
) -> AdmissionResult {
    let mut violations = Vec::new();
    let mut warnings = Vec::new();

    // Artifact binding check.
    if let Some(ref expected_id) = manifest.artifact_identity {
        if !expected_id.is_empty() && expected_id != snapshot_identity {
            violations.push(AdmissionViolation {
                field: "artifact_identity".into(),
                expected: expected_id.clone(),
                actual: snapshot_identity.into(),
                reason: "snapshot identity does not match workload contract".into(),
            });
        }
    }

    if let Some(ref expected_root) = manifest.artifact_integrity_root {
        if !expected_root.is_empty() && expected_root != snapshot_integrity_root {
            violations.push(AdmissionViolation {
                field: "artifact_integrity_root".into(),
                expected: expected_root.clone(),
                actual: snapshot_integrity_root.into(),
                reason: "snapshot integrity root does not match workload contract".into(),
            });
        }
    }

    // Entry mode check.
    match manifest.entry_mode {
        EntryMode::ResumeOnly if !is_restore => {
            violations.push(AdmissionViolation {
                field: "entry_mode".into(),
                expected: "resume-only".into(),
                actual: "cold-boot".into(),
                reason: "workload requires snapshot restore, cold boot not allowed".into(),
            });
        }
        EntryMode::ColdBootOnly if is_restore => {
            violations.push(AdmissionViolation {
                field: "entry_mode".into(),
                expected: "cold-boot-only".into(),
                actual: "restore".into(),
                reason: "workload requires cold boot, snapshot restore not allowed".into(),
            });
        }
        _ => {}
    }

    // Resource ceiling checks.
    if manifest.resources.max_memory_bytes > 0
        && machine_memory_bytes > manifest.resources.max_memory_bytes
    {
        violations.push(AdmissionViolation {
            field: "resources.max_memory_bytes".into(),
            expected: format!("{}", manifest.resources.max_memory_bytes),
            actual: format!("{}", machine_memory_bytes),
            reason: "machine memory exceeds workload ceiling".into(),
        });
    }
    if manifest.resources.max_vcpus > 0 && machine_vcpus > manifest.resources.max_vcpus {
        violations.push(AdmissionViolation {
            field: "resources.max_vcpus".into(),
            expected: format!("{}", manifest.resources.max_vcpus),
            actual: format!("{}", machine_vcpus),
            reason: "machine vCPUs exceed workload ceiling".into(),
        });
    }

    // Network policy check.
    if manifest.network.required && !has_network {
        violations.push(AdmissionViolation {
            field: "network.required".into(),
            expected: "true".into(),
            actual: "false".into(),
            reason: "workload requires network but none available".into(),
        });
    }

    // Console check.
    if manifest.console.interactive && !has_interactive_console {
        warnings.push("workload expects interactive console but none detected".into());
    }

    AdmissionResult {
        admitted: violations.is_empty(),
        violations,
        warnings,
    }
}

impl AdmissionResult {
    /// Print human-readable report.
    pub fn report(&self) {
        if self.admitted {
            eprintln!("v86 workload: admission PASSED");
        } else {
            eprintln!("v86 workload: admission DENIED");
            for v in &self.violations {
                eprintln!("  VIOLATION: {} — {}", v.field, v.reason);
                eprintln!("    expected: {}", v.expected);
                eprintln!("    actual:   {}", v.actual);
            }
        }
        for w in &self.warnings {
            eprintln!("  warning: {}", w);
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Reference workload constructors
// ----------------------------------------------------------------

/// Create a dev-shell workload manifest.
pub fn dev_shell_manifest(
    artifact_identity: Option<&str>,
    artifact_integrity_root: Option<&str>,
) -> WorkloadManifest {
    WorkloadManifest {
        schema_version: WORKLOAD_SCHEMA_VERSION,
        name: "dev-shell".into(),
        version: "1.0.0".into(),
        description: "Interactive Linux development shell with busybox".into(),
        artifact_identity: artifact_identity.map(String::from),
        artifact_integrity_root: artifact_integrity_root.map(String::from),
        intended_use: IntendedUse::DevEnvironment,
        entry_mode: EntryMode::ResumeOrColdBoot,
        console: ConsolePolicy {
            interactive: true,
            device: "serial".into(),
        },
        network: NetworkPolicy {
            required: false,
            allowed_modes: vec!["none".into(), "nat".into()],
        },
        storage: StoragePolicy {
            persistent_required: false,
            expected_mounts: vec![
                MountExpectation {
                    guest_path: "/tmp".into(),
                    kind: "tmpfs".into(),
                    required: false,
                },
            ],
        },
        resources: ResourceLimits {
            max_memory_bytes: 128 * 1024 * 1024, // 128 MiB ceiling
            max_vcpus: 1,
        },
        parameters: vec![
            ParameterDef {
                env_var: "V86_QUIET".into(),
                description: "Suppress diagnostic output".into(),
                default: "0".into(),
                required: false,
            },
        ],
        minimum_trust: Some("strict".into()),
        required_signer: None,
        metadata: BTreeMap::new(),
    }
}

// ----------------------------------------------------------------
// Portable bundle
// ----------------------------------------------------------------

/// A portable workload bundle — everything needed to restore a
/// workload in a single transferable unit.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkloadBundle {
    pub schema_version: u32,
    /// The workload contract.
    pub workload: WorkloadManifest,
    /// Snapshot manifest (from the snapshot dir).
    pub snapshot_manifest_path: String,
    /// Snapshot data directory (relative path).
    pub snapshot_data_path: String,
    /// Optional signature over the workload contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_signature: Option<ContractSignature>,
}

/// Signature over the workload contract.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ContractSignature {
    pub signer_id: String,
    pub algorithm: String,
    pub signature: String,
    pub contract_digest: String,
}

impl WorkloadBundle {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<Self, String> {
        serde_json::from_str(s).map_err(|e| format!("parse bundle: {}", e))
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_shell_manifest_roundtrip() {
        let m = dev_shell_manifest(Some("blake3:test"), Some("sha256:root"));
        let json = m.to_json();
        let parsed = WorkloadManifest::from_json(&json).unwrap();
        assert_eq!(parsed, m);
        assert_eq!(parsed.name, "dev-shell");
        assert_eq!(parsed.intended_use, IntendedUse::DevEnvironment);
    }

    #[test]
    fn contract_digest_is_deterministic() {
        let m1 = dev_shell_manifest(None, None);
        let m2 = dev_shell_manifest(None, None);
        assert_eq!(m1.contract_digest(), m2.contract_digest());
    }

    #[test]
    fn contract_digest_changes_with_name() {
        let m1 = dev_shell_manifest(None, None);
        let mut m2 = dev_shell_manifest(None, None);
        m2.name = "other-shell".into();
        assert_ne!(m1.contract_digest(), m2.contract_digest());
    }

    #[test]
    fn admission_passes_for_matching_artifact() {
        let m = dev_shell_manifest(Some("blake3:correct"), None);
        let r = validate_admission(&m, "blake3:correct", "sha256:r", 64<<20, 1, true, false, true);
        assert!(r.admitted);
    }

    #[test]
    fn admission_rejects_wrong_identity() {
        let m = dev_shell_manifest(Some("blake3:expected"), None);
        let r = validate_admission(&m, "blake3:wrong", "sha256:r", 64<<20, 1, true, false, true);
        assert!(!r.admitted);
        assert!(r.violations.iter().any(|v| v.field == "artifact_identity"));
    }

    #[test]
    fn admission_rejects_resume_only_on_cold_boot() {
        let mut m = dev_shell_manifest(None, None);
        m.entry_mode = EntryMode::ResumeOnly;
        let r = validate_admission(&m, "", "", 64<<20, 1, false, false, true);
        assert!(!r.admitted);
        assert!(r.violations.iter().any(|v| v.field == "entry_mode"));
    }

    #[test]
    fn admission_rejects_memory_over_ceiling() {
        let m = dev_shell_manifest(None, None);
        // manifest ceiling is 128 MiB, try 256 MiB
        let r = validate_admission(&m, "", "", 256<<20, 1, true, false, true);
        assert!(!r.admitted);
        assert!(r.violations.iter().any(|v| v.field == "resources.max_memory_bytes"));
    }

    #[test]
    fn admission_passes_memory_under_ceiling() {
        let m = dev_shell_manifest(None, None);
        let r = validate_admission(&m, "", "", 64<<20, 1, true, false, true);
        assert!(r.admitted);
    }

    #[test]
    fn admission_rejects_network_required_but_absent() {
        let mut m = dev_shell_manifest(None, None);
        m.network.required = true;
        let r = validate_admission(&m, "", "", 64<<20, 1, true, false, true);
        assert!(!r.admitted);
        assert!(r.violations.iter().any(|v| v.field == "network.required"));
    }

    #[test]
    fn admission_warns_interactive_without_console() {
        let m = dev_shell_manifest(None, None);
        let r = validate_admission(&m, "", "", 64<<20, 1, true, false, false);
        assert!(r.admitted); // warning, not violation
        assert!(!r.warnings.is_empty());
    }

    #[test]
    fn bundle_roundtrip() {
        let m = dev_shell_manifest(Some("blake3:x"), None);
        let bundle = WorkloadBundle {
            schema_version: 1,
            workload: m,
            snapshot_manifest_path: "snapshots/shell-ready/manifest.json".into(),
            snapshot_data_path: "snapshots/shell-ready".into(),
            contract_signature: None,
        };
        let json = bundle.to_json();
        let parsed = WorkloadBundle::from_json(&json).unwrap();
        assert_eq!(parsed.workload.name, "dev-shell");
    }
}
