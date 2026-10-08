//! Evidence-bundle shape.
//!
//! A verification run produces a report describing which contract
//! was checked, under which configuration, against which
//! implementation revision, with which tool versions, and with what
//! status. The report is serializable JSON; CI consumes it and the
//! `wasmos verify cm report` command renders a human summary.
//!
//! Reports do not grow a bespoke storage layer — they land under
//! `verification/component-model/reports/` (gitignored) and the
//! evidence bundle layout from ADR-0037 §Repository layout holds.

use serde::{Deserialize, Serialize};

use crate::VerificationStatus;

/// One terminal verification report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    /// Contract identifier (`cm.resource-lifecycle`).
    pub contract: String,
    /// Configuration name (`small`, `medium`, `stress`, `ad-hoc`).
    pub configuration: String,
    /// Terminal status with its payload.
    #[serde(flatten)]
    pub status: VerificationStatus,
    /// Hashes identifying every input of the run. See
    /// [`ReportProvenance`].
    pub provenance: ReportProvenance,
    /// Named assumptions the run depended on (manifest-resolved).
    pub assumptions: Vec<String>,
}

/// Reproducibility metadata (ADR-0037 §Repository layout).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportProvenance {
    /// Git commit at the time of the run.
    pub git_commit: String,
    /// Whether the working tree had uncommitted changes.
    pub working_tree_clean: bool,
    /// Hash of the TLA+ module.
    pub model_hash: String,
    /// Hash of the configuration file used.
    pub configuration_hash: String,
    /// Hash of the implementation crate's Cargo.toml + src tree.
    pub implementation_hash: String,
    /// Pinned tool versions used by the run.
    pub tool_versions: ToolVersions,
}

/// Pinned tool versions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolVersions {
    /// JVM major version.
    pub java: String,
    /// TLA+ tools version (`tla2tools.jar`).
    pub tla_tools: String,
    /// Z3 version.
    pub z3: String,
    /// `rustc` version.
    pub rustc: String,
}
