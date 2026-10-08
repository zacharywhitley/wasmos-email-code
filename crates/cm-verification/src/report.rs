//! Evidence-bundle shape.
//!
//! A verification run produces a report describing which contract
//! was checked, under which configuration, against which
//! implementation revision, with which tool versions, and with what
//! status. The report is serializable JSON; CI consumes it and the
//! `cm report` command renders a human summary.
//!
//! Reports land under `verification/component-model/reports/` named
//! `<timestamp>-<contract>-<configuration>.json`. The directory is
//! gitignored — operators curate interesting runs into
//! `fixtures/regressions/` by hand.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::{manifest::Manifest, VerificationStatus};

/// One terminal verification report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    /// Contract identifier (`cm.resource-lifecycle`).
    pub contract: String,
    /// Configuration name (`small`, `medium`, `stress`, `ad-hoc`).
    pub configuration: String,
    /// Unix epoch seconds the run started at.
    pub run_started_unix: u64,
    /// Terminal status with its payload.
    #[serde(flatten)]
    pub status: VerificationStatus,
    /// Hashes identifying every input of the run. See
    /// [`ReportProvenance`].
    pub provenance: ReportProvenance,
    /// Named assumptions the run depended on (manifest-resolved).
    pub assumptions: Vec<String>,
    /// Fixtures replayed during the run and their outcomes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replay: Vec<ReplayOutcome>,
    /// Coverage breakdown — the eight metrics from design §15.6.
    /// `None` when the run didn't compute coverage; coverage never
    /// collapses to a single percentage per ADR-0037.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
}

/// Verification coverage, broken down per metric. Design §15.6.
///
/// `None`-valued fields distinguish "not measured" from "measured
/// as zero" — the orchestrator records which metrics were in scope
/// for this run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Coverage {
    /// Model transitions exercised at least once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transitions_covered: Option<u32>,
    /// Model transitions declared in the spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transitions_total: Option<u32>,
    /// Declared properties checked (should equal properties_total
    /// on a clean run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties_checked: Option<u32>,
    /// Declared properties total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties_total: Option<u32>,
    /// Count of replayed traces (fixture + extracted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed_traces: Option<u32>,
    /// Model mutants detected (TLA+ side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_mutants_detected: Option<u32>,
    /// Implementation mutants detected (Rust side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impl_mutants_detected: Option<u32>,
    /// Canonical-ABI primitive types with full round-trip coverage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi_primitives_covered: Option<u32>,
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
    /// Hash of the implementation crate's Cargo.toml.
    pub implementation_hash: String,
    /// Pinned tool versions used by the run.
    pub tool_versions: ToolVersions,
}

/// Pinned tool versions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolVersions {
    /// Rust compiler version (`rustc --version` output).
    pub rustc: String,
    /// Whether the pinned TLA+ toolchain jar is present.
    pub tla_tools_installed: bool,
}

/// One replayed-fixture outcome recorded in a report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayOutcome {
    /// Fixture path relative to the verification root.
    pub fixture: PathBuf,
    /// Outcome label (`passed`, `failed`).
    pub result: String,
    /// Number of steps replayed before the first mismatch (or total,
    /// on success).
    pub steps: usize,
    /// Human-readable reason on failure; empty on success.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Build a report from a manifest + terminal status + replay outcomes.
///
/// Reads the manifest's referenced spec, configuration, and
/// implementation Cargo.toml to compute content hashes.
/// Shells out to `git` for commit + working-tree-clean.
#[must_use]
pub fn build(
    manifest: &Manifest,
    verification_root: &Path,
    configuration: &str,
    status: VerificationStatus,
    replay: Vec<ReplayOutcome>,
) -> VerificationReport {
    let cfg_rel = manifest
        .configurations
        .get(configuration)
        .cloned()
        .unwrap_or_else(|| PathBuf::from(configuration));

    let model_hash = hash_file(&verification_root.join(&manifest.specification));
    let configuration_hash = hash_file(&verification_root.join(&cfg_rel));
    // Implementation hash: Cargo.toml at the declared crate manifest
    // path, resolved relative to the repo root.
    let repo_root = verification_root.join("..").join("..");
    let impl_hash = hash_file(&repo_root.join(&manifest.implementation.manifest));

    VerificationReport {
        contract: manifest.id.clone(),
        configuration: configuration.to_string(),
        run_started_unix: now_unix(),
        status,
        provenance: ReportProvenance {
            git_commit: git_commit(),
            working_tree_clean: git_clean(),
            model_hash,
            configuration_hash,
            implementation_hash: impl_hash,
            tool_versions: ToolVersions {
                rustc: rustc_version(),
                tla_tools_installed: verification_root
                    .join("tools/_install/tla2tools.jar")
                    .exists(),
            },
        },
        assumptions: manifest.assumptions.clone(),
        replay,
        coverage: None,
    }
}

/// Default report filename for a run.
#[must_use]
pub fn default_filename(contract: &str, configuration: &str, ts: u64) -> String {
    format!("{ts}-{contract}-{configuration}.json")
}

/// Render a one-screen summary of a report for human consumption.
#[must_use]
pub fn render_summary(report: &VerificationReport) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    writeln!(s, "contract      {}", report.contract).ok();
    writeln!(s, "configuration {}", report.configuration).ok();
    writeln!(
        s,
        "status        {}",
        serde_json::to_value(&report.status)
            .ok()
            .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string())
    )
    .ok();
    writeln!(
        s,
        "git commit    {}{}",
        report.provenance.git_commit,
        if report.provenance.working_tree_clean {
            ""
        } else {
            " (dirty)"
        }
    )
    .ok();
    writeln!(s, "model hash    {}", report.provenance.model_hash).ok();
    writeln!(s, "config hash   {}", report.provenance.configuration_hash).ok();
    writeln!(s, "impl hash     {}", report.provenance.implementation_hash).ok();
    writeln!(s, "rustc         {}", report.provenance.tool_versions.rustc).ok();
    writeln!(
        s,
        "TLA+ tools    {}",
        if report.provenance.tool_versions.tla_tools_installed {
            "installed"
        } else {
            "missing"
        }
    )
    .ok();
    if !report.replay.is_empty() {
        writeln!(s, "replay").ok();
        for r in &report.replay {
            writeln!(
                s,
                "  {:<7} {} ({} steps)",
                r.result,
                r.fixture.display(),
                r.steps
            )
            .ok();
        }
    }
    if !report.assumptions.is_empty() {
        writeln!(s, "assumptions").ok();
        for a in &report.assumptions {
            writeln!(s, "  - {a}").ok();
        }
    }
    s
}

fn hash_file(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => format!("blake3:{}", blake3::hash(&bytes).to_hex()),
        Err(_) => "blake3:unavailable".to_string(),
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn git_commit() -> String {
    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

fn git_clean() -> bool {
    Command::new("git")
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .map(|o| o.stdout.is_empty())
        .unwrap_or(false)
}

fn rustc_version() -> String {
    Command::new("rustc")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VerificationStatus;

    #[test]
    fn default_filename_is_sorted_by_timestamp() {
        let a = default_filename("cm.x", "small", 100);
        let b = default_filename("cm.x", "small", 200);
        assert!(a < b);
    }

    #[test]
    fn render_summary_handles_empty_fields() {
        let report = VerificationReport {
            contract: "cm.x".to_string(),
            configuration: "small".to_string(),
            run_started_unix: 0,
            status: VerificationStatus::PassedBounded {
                states_explored: 42,
            },
            provenance: ReportProvenance {
                git_commit: "abc".to_string(),
                working_tree_clean: true,
                model_hash: "blake3:0".to_string(),
                configuration_hash: "blake3:0".to_string(),
                implementation_hash: "blake3:0".to_string(),
                tool_versions: ToolVersions {
                    rustc: "rustc 1.80".to_string(),
                    tla_tools_installed: false,
                },
            },
            assumptions: vec![],
            replay: vec![],
            coverage: None,
        };
        let text = render_summary(&report);
        assert!(text.contains("contract"));
        assert!(text.contains("passed_bounded"));
    }
}
