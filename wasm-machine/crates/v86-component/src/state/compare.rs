//! Comparison engine — Phase 5 of the State / Snapshot / Replay
//! Component.
//!
//! Structured diff of machine manifests, state manifests,
//! snapshot descriptors, and input logs.  Produces a
//! [`ComparisonReport`] with severity-tagged [`DiffEntry`]s that
//! downstream diagnostics, replay tooling, and audit records can
//! consume.
//!
//! Matches §15 — "The state layer should support structured
//! comparison of two manifests, two boot-ready states, two
//! runtime snapshots, or a runtime snapshot against a baseline
//! manifest."
//!
//! ## Severity scheme
//!
//!   * [`DiffSeverity::Info`] — metadata differences that don't
//!     affect behaviour (logical_version, created_at, snapshot_id).
//!   * [`DiffSeverity::Warning`] — semantic differences that affect
//!     execution but are potentially acceptable (warnings list,
//!     compatibility notes, replay eligibility drift).
//!   * [`DiffSeverity::Error`] — differences that make restore
//!     impossible or break reproducibility (machine_id, profile
//!     version, backend, schema version).
//!
//! ## Scope notes
//!
//! Phase 5 compares the metadata layer.  Byte-level comparison of
//! opaque backend snapshot blobs is out of scope — those come
//! from [`super::PausedRuntimePayload::backend_state`] and are
//! backend-specific; the comparison engine only checks whether
//! they are equal as byte slices, not what the differences mean.

use std::collections::BTreeMap;

use crate::control::MachineManifest;

use super::input_log::InputLog;
use super::types::{SnapshotDescriptor, StateManifest};

// ----------------------------------------------------------------
// DiffSeverity
// ----------------------------------------------------------------

/// Severity rank for a single comparison difference.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum DiffSeverity {
    /// Metadata difference that doesn't affect behaviour.
    Info,
    /// Semantic difference that affects execution but isn't
    /// necessarily fatal.
    Warning,
    /// Difference that makes restore / replay impossible.
    Error,
}

impl DiffSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            DiffSeverity::Info => "info",
            DiffSeverity::Warning => "warning",
            DiffSeverity::Error => "error",
        }
    }
}

impl std::fmt::Display for DiffSeverity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// DiffEntry
// ----------------------------------------------------------------

/// A single observed difference between two compared values.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct DiffEntry {
    /// Short stable code naming the diff category (e.g.
    /// `"machine-id"`, `"profile-version"`, `"artifact-set"`).
    /// Consumed by tooling; stable across minor schema changes.
    pub kind: String,
    pub severity: DiffSeverity,
    /// Human-readable summary of what differs.
    pub description: String,
    /// Left-side value, rendered to string.
    pub left: String,
    /// Right-side value, rendered to string.
    pub right: String,
}

impl DiffEntry {
    pub fn new(
        kind: impl Into<String>,
        severity: DiffSeverity,
        description: impl Into<String>,
        left: impl Into<String>,
        right: impl Into<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            severity,
            description: description.into(),
            left: left.into(),
            right: right.into(),
        }
    }
}

// ----------------------------------------------------------------
// ComparisonReport
// ----------------------------------------------------------------

/// Structured result of a comparison operation.
#[derive(
    Debug, Clone, Default, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct ComparisonReport {
    /// Identifier of the left operand (manifest id / snapshot id
    /// / log id / free-form label).
    pub left_id: String,
    pub right_id: String,
    pub diffs: Vec<DiffEntry>,
}

impl ComparisonReport {
    pub fn new(
        left_id: impl Into<String>,
        right_id: impl Into<String>,
    ) -> Self {
        Self {
            left_id: left_id.into(),
            right_id: right_id.into(),
            diffs: Vec::new(),
        }
    }

    /// `true` when no differences were recorded.
    pub fn is_identical(&self) -> bool {
        self.diffs.is_empty()
    }

    /// Maximum severity observed, if any.
    pub fn highest_severity(&self) -> Option<DiffSeverity> {
        self.diffs.iter().map(|d| d.severity).max()
    }

    /// Count diffs at exactly `severity`.
    pub fn count_by_severity(&self, severity: DiffSeverity) -> usize {
        self.diffs.iter().filter(|d| d.severity == severity).count()
    }

    /// One-line status suitable for diagnostics dumps.
    pub fn summary(&self) -> String {
        if self.is_identical() {
            return format!("{} == {}: identical", self.left_id, self.right_id);
        }
        format!(
            "{} vs {}: {} diffs ({} error, {} warning, {} info)",
            self.left_id,
            self.right_id,
            self.diffs.len(),
            self.count_by_severity(DiffSeverity::Error),
            self.count_by_severity(DiffSeverity::Warning),
            self.count_by_severity(DiffSeverity::Info),
        )
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    fn push(
        &mut self,
        kind: impl Into<String>,
        severity: DiffSeverity,
        description: impl Into<String>,
        left: impl Into<String>,
        right: impl Into<String>,
    ) {
        self.diffs
            .push(DiffEntry::new(kind, severity, description, left, right));
    }
}

// ----------------------------------------------------------------
// compare_machine_manifests
// ----------------------------------------------------------------

/// Compare two [`crate::control::MachineManifest`]s field-by-field.
///
/// Machine-id / profile / provider / schema drifts are `Error`.
/// Artifact set / device roster / capability / persistence /
/// determinism differences are `Warning`.  `logical_version` and
/// warnings-list membership are `Info`.
pub fn compare_machine_manifests(
    left: &MachineManifest,
    right: &MachineManifest,
) -> ComparisonReport {
    let left_id = format!(
        "manifest[{}@{}]",
        left.machine_id, left.logical_version,
    );
    let right_id = format!(
        "manifest[{}@{}]",
        right.machine_id, right.logical_version,
    );
    let mut report = ComparisonReport::new(left_id, right_id);

    if left.spec_version != right.spec_version {
        report.push(
            "spec-version",
            DiffSeverity::Error,
            "spec_version drift",
            left.spec_version.to_string(),
            right.spec_version.to_string(),
        );
    }

    if left.machine_id != right.machine_id {
        report.push(
            "machine-id",
            DiffSeverity::Error,
            "machine id differs",
            &left.machine_id,
            &right.machine_id,
        );
    }

    if left.resolved_profile_id != right.resolved_profile_id {
        report.push(
            "profile-id",
            DiffSeverity::Error,
            "resolved profile id differs",
            &left.resolved_profile_id,
            &right.resolved_profile_id,
        );
    }

    if left.resolved_profile_version != right.resolved_profile_version {
        report.push(
            "profile-version",
            DiffSeverity::Error,
            "resolved profile version differs",
            left.resolved_profile_version.to_string(),
            right.resolved_profile_version.to_string(),
        );
    }

    if left.resolved_provider_id != right.resolved_provider_id {
        report.push(
            "provider-id",
            DiffSeverity::Error,
            "resolved provider id differs",
            &left.resolved_provider_id,
            &right.resolved_provider_id,
        );
    }

    // Artifact hashes — set comparison by artifact_id so reordering
    // doesn't create noise.
    let left_artifacts: BTreeMap<&str, &crate::control::ArtifactHashEntry> =
        left.artifact_hashes.iter().map(|a| (a.artifact_id.as_str(), a)).collect();
    let right_artifacts: BTreeMap<&str, &crate::control::ArtifactHashEntry> =
        right.artifact_hashes.iter().map(|a| (a.artifact_id.as_str(), a)).collect();
    for id in left_artifacts.keys().chain(right_artifacts.keys()) {
        match (left_artifacts.get(id), right_artifacts.get(id)) {
            (Some(l), Some(r)) if l != r => {
                report.push(
                    "artifact-entry",
                    DiffSeverity::Warning,
                    format!("artifact '{}' differs", id),
                    format!("{:?}", l),
                    format!("{:?}", r),
                );
            }
            (Some(_), None) => {
                report.push(
                    "artifact-removed",
                    DiffSeverity::Warning,
                    format!("artifact '{}' present in left but missing in right", id),
                    id.to_string(),
                    String::new(),
                );
            }
            (None, Some(_)) => {
                report.push(
                    "artifact-added",
                    DiffSeverity::Warning,
                    format!("artifact '{}' added on right", id),
                    String::new(),
                    id.to_string(),
                );
            }
            _ => {}
        }
    }

    // Device roster — set comparison by device_id.
    let left_devices: BTreeMap<&str, &crate::substrate::AttachedDevice> = left
        .attached_devices
        .iter()
        .map(|d| (d.device_id.as_str(), d))
        .collect();
    let right_devices: BTreeMap<&str, &crate::substrate::AttachedDevice> = right
        .attached_devices
        .iter()
        .map(|d| (d.device_id.as_str(), d))
        .collect();
    for id in left_devices.keys().chain(right_devices.keys()) {
        match (left_devices.get(id), right_devices.get(id)) {
            (Some(l), Some(r)) if l != r => {
                report.push(
                    "device-entry",
                    DiffSeverity::Warning,
                    format!("device '{}' differs", id),
                    format!("{:?}", l),
                    format!("{:?}", r),
                );
            }
            (Some(_), None) => {
                report.push(
                    "device-removed",
                    DiffSeverity::Warning,
                    format!("device '{}' removed", id),
                    id.to_string(),
                    String::new(),
                );
            }
            (None, Some(_)) => {
                report.push(
                    "device-added",
                    DiffSeverity::Warning,
                    format!("device '{}' added", id),
                    String::new(),
                    id.to_string(),
                );
            }
            _ => {}
        }
    }

    if left.effective_capabilities != right.effective_capabilities {
        report.push(
            "capabilities",
            DiffSeverity::Warning,
            "effective capabilities differ",
            format!("{:?}", left.effective_capabilities),
            format!("{:?}", right.effective_capabilities),
        );
    }

    if left.persistence_summary != right.persistence_summary {
        report.push(
            "persistence",
            DiffSeverity::Warning,
            "persistence policy differs",
            format!("{:?}", left.persistence_summary),
            format!("{:?}", right.persistence_summary),
        );
    }

    if left.determinism_summary != right.determinism_summary {
        report.push(
            "determinism",
            DiffSeverity::Warning,
            "determinism mode differs",
            format!("{:?}", left.determinism_summary),
            format!("{:?}", right.determinism_summary),
        );
    }

    if left.logical_version != right.logical_version {
        report.push(
            "logical-version",
            DiffSeverity::Info,
            "logical version advanced",
            left.logical_version.to_string(),
            right.logical_version.to_string(),
        );
    }

    if left.warnings != right.warnings {
        report.push(
            "warnings",
            DiffSeverity::Info,
            format!(
                "warnings list differs (left={}, right={})",
                left.warnings.len(),
                right.warnings.len(),
            ),
            format!("{:?}", left.warnings),
            format!("{:?}", right.warnings),
        );
    }

    report
}

// ----------------------------------------------------------------
// compare_state_manifests
// ----------------------------------------------------------------

/// Compare two state manifests.  Schema version drift is `Error`;
/// replay eligibility / determinism / snapshot class changes are
/// `Warning`; device participation / input log ref drift are
/// `Warning`; compatibility notes are `Info`.
pub fn compare_state_manifests(
    left: &StateManifest,
    right: &StateManifest,
) -> ComparisonReport {
    let left_id = format!("state-manifest[{}]", left.machine_id);
    let right_id = format!("state-manifest[{}]", right.machine_id);
    let mut report = ComparisonReport::new(left_id, right_id);

    if left.machine_id != right.machine_id {
        report.push(
            "machine-id",
            DiffSeverity::Error,
            "state manifest machine id differs",
            &left.machine_id,
            &right.machine_id,
        );
    }

    if left.schema_version != right.schema_version {
        report.push(
            "schema-version",
            DiffSeverity::Error,
            "state manifest schema version drifted",
            left.schema_version.to_string(),
            right.schema_version.to_string(),
        );
    }

    if left.snapshot_class != right.snapshot_class {
        report.push(
            "snapshot-class",
            DiffSeverity::Warning,
            "snapshot class differs",
            left.snapshot_class.to_string(),
            right.snapshot_class.to_string(),
        );
    }

    if left.replay_eligibility != right.replay_eligibility {
        report.push(
            "replay-eligibility",
            DiffSeverity::Warning,
            "replay eligibility differs",
            left.replay_eligibility.to_string(),
            right.replay_eligibility.to_string(),
        );
    }

    if left.determinism_class != right.determinism_class {
        report.push(
            "determinism-class",
            DiffSeverity::Warning,
            "determinism class differs",
            left.determinism_class.to_string(),
            right.determinism_class.to_string(),
        );
    }

    if left.machine_manifest_ref != right.machine_manifest_ref {
        report.push(
            "manifest-ref",
            DiffSeverity::Info,
            "underlying machine manifest ref differs",
            &left.machine_manifest_ref,
            &right.machine_manifest_ref,
        );
    }

    // Device participation — set comparison by device_id.
    let left_dp: BTreeMap<&str, &super::types::DeviceParticipationEntry> = left
        .device_participation
        .iter()
        .map(|e| (e.device_id.as_str(), e))
        .collect();
    let right_dp: BTreeMap<&str, &super::types::DeviceParticipationEntry> = right
        .device_participation
        .iter()
        .map(|e| (e.device_id.as_str(), e))
        .collect();
    for id in left_dp.keys().chain(right_dp.keys()) {
        match (left_dp.get(id), right_dp.get(id)) {
            (Some(l), Some(r)) if l != r => {
                report.push(
                    "device-participation",
                    DiffSeverity::Warning,
                    format!("device '{}' participation differs", id),
                    l.participation.to_string(),
                    r.participation.to_string(),
                );
            }
            (Some(_), None) | (None, Some(_)) => {
                report.push(
                    "device-participation-presence",
                    DiffSeverity::Warning,
                    format!("device '{}' participation presence differs", id),
                    left_dp
                        .get(id)
                        .map(|e| e.participation.to_string())
                        .unwrap_or_default(),
                    right_dp
                        .get(id)
                        .map(|e| e.participation.to_string())
                        .unwrap_or_default(),
                );
            }
            _ => {}
        }
    }

    if left.input_log_refs != right.input_log_refs {
        report.push(
            "input-log-refs",
            DiffSeverity::Warning,
            "input log ref list differs",
            format!("{:?}", left.input_log_refs),
            format!("{:?}", right.input_log_refs),
        );
    }

    if left.compatibility_notes != right.compatibility_notes {
        report.push(
            "compatibility-notes",
            DiffSeverity::Info,
            format!(
                "compatibility notes differ (left={}, right={})",
                left.compatibility_notes.len(),
                right.compatibility_notes.len(),
            ),
            format!("{:?}", left.compatibility_notes),
            format!("{:?}", right.compatibility_notes),
        );
    }

    report
}

// ----------------------------------------------------------------
// compare_snapshot_descriptors
// ----------------------------------------------------------------

/// Compare two snapshot descriptors.  Delegates to
/// [`compare_state_manifests`] for the embedded state manifest,
/// then adds top-level descriptor diffs (backend id, storage
/// ref, created_at, snapshot id).
pub fn compare_snapshot_descriptors(
    left: &SnapshotDescriptor,
    right: &SnapshotDescriptor,
) -> ComparisonReport {
    let mut report = compare_state_manifests(&left.state_manifest, &right.state_manifest);
    report.left_id = format!("snapshot[{}]", left.snapshot_id);
    report.right_id = format!("snapshot[{}]", right.snapshot_id);

    if left.snapshot_id != right.snapshot_id {
        report.push(
            "snapshot-id",
            DiffSeverity::Info,
            "snapshot identifiers differ",
            &left.snapshot_id,
            &right.snapshot_id,
        );
    }

    if left.machine_id != right.machine_id {
        report.push(
            "machine-id",
            DiffSeverity::Error,
            "descriptor machine id differs",
            &left.machine_id,
            &right.machine_id,
        );
    }

    if left.snapshot_class != right.snapshot_class {
        report.push(
            "descriptor-snapshot-class",
            DiffSeverity::Warning,
            "descriptor snapshot class differs from embedded manifest",
            left.snapshot_class.to_string(),
            right.snapshot_class.to_string(),
        );
    }

    if left.backend_id != right.backend_id {
        report.push(
            "backend-id",
            DiffSeverity::Error,
            "snapshot backend id differs",
            &left.backend_id,
            &right.backend_id,
        );
    }

    if left.storage_ref != right.storage_ref {
        report.push(
            "storage-ref",
            DiffSeverity::Info,
            "storage reference differs",
            &left.storage_ref,
            &right.storage_ref,
        );
    }

    if left.created_at != right.created_at {
        report.push(
            "created-at",
            DiffSeverity::Info,
            "creation timestamp differs",
            &left.created_at,
            &right.created_at,
        );
    }

    report
}

// ----------------------------------------------------------------
// compare_input_logs
// ----------------------------------------------------------------

/// Compare two input logs.  Entry-count / entry-content /
/// finalization drift is `Warning`; source declarations
/// differences are `Warning`; machine id mismatch is `Error`.
pub fn compare_input_logs(left: &InputLog, right: &InputLog) -> ComparisonReport {
    let mut report = ComparisonReport::new(
        format!("input-log[{}]", left.log_id),
        format!("input-log[{}]", right.log_id),
    );

    if left.machine_id != right.machine_id {
        report.push(
            "machine-id",
            DiffSeverity::Error,
            "input log machine id differs",
            &left.machine_id,
            &right.machine_id,
        );
    }

    if left.finalized != right.finalized {
        report.push(
            "finalized",
            DiffSeverity::Warning,
            "finalization state differs",
            left.finalized.to_string(),
            right.finalized.to_string(),
        );
    }

    if left.entries.len() != right.entries.len() {
        report.push(
            "entry-count",
            DiffSeverity::Warning,
            "entry count differs",
            left.entries.len().to_string(),
            right.entries.len().to_string(),
        );
    } else if left.entries != right.entries {
        report.push(
            "entry-content",
            DiffSeverity::Warning,
            "entry content differs",
            format!("{} entries", left.entries.len()),
            format!("{} entries", right.entries.len()),
        );
    }

    if left.sources != right.sources {
        report.push(
            "sources",
            DiffSeverity::Warning,
            "declared source list differs",
            format!("{:?}", left.sources),
            format!("{:?}", right.sources),
        );
    }

    if left.log_id != right.log_id {
        report.push(
            "log-id",
            DiffSeverity::Info,
            "log ids differ",
            &left.log_id,
            &right.log_id,
        );
    }

    report
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{
        ArtifactType, CapabilitySet, DeterminismMode, TrustState,
    };
    use crate::control::{
        ArtifactHashEntry, MachineManifest, PersistencePolicy, SPEC_VERSION,
    };
    use crate::profile::DeviceClass;
    use crate::substrate::AttachedDevice;

    fn base_manifest() -> MachineManifest {
        MachineManifest {
            machine_id: "m0".into(),
            spec_version: SPEC_VERSION,
            resolved_profile_id: "linux-direct-v1".into(),
            resolved_profile_version: 1,
            resolved_provider_id: "linux-direct-v1".into(),
            artifact_hashes: vec![ArtifactHashEntry {
                artifact_id: "kernel".into(),
                artifact_type: ArtifactType::LinuxKernel,
                size_bytes: 1024,
                content_hash: Some("sha256:aaa".into()),
                trust_state: TrustState::Verified,
            }],
            attached_devices: vec![AttachedDevice {
                device_id: "pit".into(),
                device_class: DeviceClass::Timer,
                ready: true,
            }],
            effective_capabilities: CapabilitySet::default(),
            persistence_summary: PersistencePolicy::default(),
            determinism_summary: DeterminismMode::BestEffort,
            warnings: vec![],
            logical_version: 1,
        }
    }

    // ---- DiffSeverity / ComparisonReport ----

    #[test]
    fn severity_ordering_info_lt_warning_lt_error() {
        assert!(DiffSeverity::Info < DiffSeverity::Warning);
        assert!(DiffSeverity::Warning < DiffSeverity::Error);
    }

    #[test]
    fn comparison_report_identical_is_empty() {
        let report = ComparisonReport::new("a", "b");
        assert!(report.is_identical());
        assert!(report.highest_severity().is_none());
        assert!(report.summary().contains("identical"));
    }

    #[test]
    fn comparison_report_highest_severity_picks_max() {
        let mut report = ComparisonReport::new("a", "b");
        report.push("x", DiffSeverity::Info, "d", "l", "r");
        report.push("y", DiffSeverity::Warning, "d", "l", "r");
        report.push("z", DiffSeverity::Error, "d", "l", "r");
        assert_eq!(report.highest_severity(), Some(DiffSeverity::Error));
        assert_eq!(report.count_by_severity(DiffSeverity::Info), 1);
        assert_eq!(report.count_by_severity(DiffSeverity::Warning), 1);
        assert_eq!(report.count_by_severity(DiffSeverity::Error), 1);
    }

    #[test]
    fn comparison_report_json_roundtrip() {
        let mut report = ComparisonReport::new("a", "b");
        report.push("x", DiffSeverity::Warning, "desc", "L", "R");
        let json = report.to_json().unwrap();
        let parsed = ComparisonReport::from_json(&json).unwrap();
        assert_eq!(parsed, report);
    }

    // ---- compare_machine_manifests ----

    #[test]
    fn machine_manifest_identical_produces_empty_report() {
        let m = base_manifest();
        let report = compare_machine_manifests(&m, &m);
        assert!(report.is_identical());
    }

    #[test]
    fn machine_id_mismatch_is_error() {
        let a = base_manifest();
        let mut b = base_manifest();
        b.machine_id = "m1".into();
        let report = compare_machine_manifests(&a, &b);
        assert!(!report.is_identical());
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "machine-id" && d.severity == DiffSeverity::Error));
    }

    #[test]
    fn profile_version_drift_is_error() {
        let a = base_manifest();
        let mut b = base_manifest();
        b.resolved_profile_version = 2;
        let report = compare_machine_manifests(&a, &b);
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "profile-version"
                && d.severity == DiffSeverity::Error));
    }

    #[test]
    fn capabilities_drift_is_warning() {
        let a = base_manifest();
        let mut b = base_manifest();
        b.effective_capabilities.network_read = true;
        let report = compare_machine_manifests(&a, &b);
        assert_eq!(
            report.highest_severity(),
            Some(DiffSeverity::Warning),
        );
        assert!(report.diffs.iter().any(|d| d.kind == "capabilities"));
    }

    #[test]
    fn logical_version_drift_is_info() {
        let a = base_manifest();
        let mut b = base_manifest();
        b.logical_version = 2;
        let report = compare_machine_manifests(&a, &b);
        assert_eq!(
            report.highest_severity(),
            Some(DiffSeverity::Info),
        );
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "logical-version"));
    }

    #[test]
    fn artifact_set_added_removed_detected() {
        let a = base_manifest();
        let mut b = base_manifest();
        b.artifact_hashes.push(ArtifactHashEntry {
            artifact_id: "initrd".into(),
            artifact_type: ArtifactType::Initrd,
            size_bytes: 256,
            content_hash: Some("sha256:bbb".into()),
            trust_state: TrustState::Verified,
        });
        let report = compare_machine_manifests(&a, &b);
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "artifact-added"));
    }

    #[test]
    fn device_roster_added_detected() {
        let a = base_manifest();
        let mut b = base_manifest();
        b.attached_devices.push(AttachedDevice {
            device_id: "uart0".into(),
            device_class: DeviceClass::Console,
            ready: true,
        });
        let report = compare_machine_manifests(&a, &b);
        assert!(report.diffs.iter().any(|d| d.kind == "device-added"));
    }

    // ---- compare_state_manifests ----

    #[test]
    fn state_manifest_identical_produces_empty_report() {
        let m = StateManifest::new("m0", "logical_version=1", super::super::SnapshotClass::BootReady);
        let report = compare_state_manifests(&m, &m);
        assert!(report.is_identical());
    }

    #[test]
    fn state_manifest_schema_version_drift_is_error() {
        let a = StateManifest::new("m0", "logical_version=1", super::super::SnapshotClass::BootReady);
        let mut b = a.clone();
        b.schema_version = 99;
        let report = compare_state_manifests(&a, &b);
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "schema-version"
                && d.severity == DiffSeverity::Error));
    }

    #[test]
    fn state_manifest_replay_eligibility_drift_is_warning() {
        let a = StateManifest::new(
            "m0",
            "logical_version=1",
            super::super::SnapshotClass::PausedRuntime,
        );
        let mut b = a.clone();
        b.replay_eligibility = super::super::ReplayEligibility::ReplayableWithInputLog;
        let report = compare_state_manifests(&a, &b);
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "replay-eligibility"
                && d.severity == DiffSeverity::Warning));
    }

    #[test]
    fn state_manifest_input_log_refs_drift_is_warning() {
        let a = StateManifest::new("m0", "logical_version=1", super::super::SnapshotClass::PausedRuntime);
        let mut b = a.clone();
        b.input_log_refs.push("log-1".into());
        let report = compare_state_manifests(&a, &b);
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "input-log-refs"
                && d.severity == DiffSeverity::Warning));
    }

    // ---- compare_snapshot_descriptors ----

    fn sample_descriptor(snapshot_id: &str, backend: &str) -> SnapshotDescriptor {
        SnapshotDescriptor {
            snapshot_id: snapshot_id.into(),
            machine_id: "m0".into(),
            snapshot_class: super::super::SnapshotClass::BootReady,
            created_at: "logical_version=1".into(),
            state_manifest: StateManifest::new(
                "m0",
                "logical_version=1",
                super::super::SnapshotClass::BootReady,
            ),
            storage_ref: format!("mem://{}", snapshot_id),
            backend_id: backend.into(),
        }
    }

    #[test]
    fn snapshot_descriptor_identical_except_id_produces_info_only() {
        let a = sample_descriptor("snap-a", "v86-core");
        let b = sample_descriptor("snap-b", "v86-core");
        let report = compare_snapshot_descriptors(&a, &b);
        assert!(!report.is_identical());
        assert_eq!(report.highest_severity(), Some(DiffSeverity::Info));
    }

    #[test]
    fn snapshot_descriptor_backend_mismatch_is_error() {
        let a = sample_descriptor("snap-a", "v86-core");
        let b = sample_descriptor("snap-b", "other-core");
        let report = compare_snapshot_descriptors(&a, &b);
        assert_eq!(report.highest_severity(), Some(DiffSeverity::Error));
        assert!(report.diffs.iter().any(|d| d.kind == "backend-id"));
    }

    // ---- compare_input_logs ----

    #[test]
    fn input_log_identical_empty_report() {
        use super::super::InputLogManager;
        let mut mgr = InputLogManager::new();
        let id = mgr.create("m0");
        let log = mgr.get(&id).unwrap();
        let report = compare_input_logs(log, log);
        assert!(report.is_identical());
    }

    #[test]
    fn input_log_entry_count_mismatch_is_warning() {
        use super::super::InputLogManager;
        let mut mgr = InputLogManager::new();
        let a_id = mgr.create("m0");
        let b_id = mgr.create("m0");
        mgr.record_wall_clock(&a_id, 10, "rtc", 100).unwrap();
        // b_id has zero entries — same machine id, different counts.
        let a = mgr.get(&a_id).unwrap().clone();
        let b = mgr.get(&b_id).unwrap().clone();
        let report = compare_input_logs(&a, &b);
        assert!(report.diffs.iter().any(|d| d.kind == "entry-count"));
    }

    #[test]
    fn input_log_machine_mismatch_is_error() {
        use super::super::InputLogManager;
        let mut mgr = InputLogManager::new();
        let a_id = mgr.create("m0");
        let b_id = mgr.create("m1");
        let a = mgr.get(&a_id).unwrap().clone();
        let b = mgr.get(&b_id).unwrap().clone();
        let report = compare_input_logs(&a, &b);
        assert!(report
            .diffs
            .iter()
            .any(|d| d.kind == "machine-id"
                && d.severity == DiffSeverity::Error));
    }
}
