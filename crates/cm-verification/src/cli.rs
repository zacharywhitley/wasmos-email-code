//! Command-line surface.
//!
//! The CLI subcommands are:
//!
//! - `cm list` — enumerate manifests under
//!   `verification/component-model/manifests/`, validate each one,
//!   and print a summary table.
//! - `cm check <id>` — run the configured verification for one
//!   contract. (Phase 1 scaffold: validates manifest + replays
//!   fixtures. TLC invocation lands with the toolchain pin.)
//! - `cm replay <trace>` — load a canonical trace and replay it
//!   against the matching adapter.
//!
//! The entry binary lives at `src/bin/cm_verification.rs`; this
//! module holds the argument definitions and dispatch so the logic
//! stays testable from `#[test]` modules.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

use crate::{manifest, replay::ReplayWorld, trace};

/// Top-level CLI shape.
#[derive(Debug, Parser)]
#[command(
    name = "cm-verification",
    about = "WasmOS component-model verification orchestrator (ADR-0037)"
)]
pub struct Cli {
    /// Root of the verification tree. Defaults to
    /// `verification/component-model/` relative to the current
    /// working directory.
    #[arg(long, global = true)]
    pub verification_root: Option<PathBuf>,

    /// Which command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Namespace for component-model operations.
    Cm {
        /// What to do inside `cm`.
        #[command(subcommand)]
        action: CmAction,
    },
}

/// `cm`-namespace actions.
#[derive(Debug, Subcommand)]
pub enum CmAction {
    /// List known contracts with their status.
    List {
        /// Fail with a non-zero exit code on any manifest validation error.
        #[arg(long)]
        strict: bool,
    },
    /// Validate a contract's manifest and run the implementation
    /// replay for its fixtures. Does not yet invoke TLC — the model
    /// checker lands with the toolchain install.
    Check {
        /// Contract id (`cm.resource-lifecycle`).
        id: String,
        /// Configuration name (`small`, `medium`, `stress`).
        #[arg(long, default_value = "small")]
        config: String,
    },
    /// Replay a canonical trace against its matching adapter.
    Replay {
        /// Path to the trace JSON file.
        path: PathBuf,
    },
    /// Render a short summary of a report under `reports/`. With no
    /// argument, picks the newest. With a path, reads that file.
    Report {
        /// Optional path to a specific report file.
        #[arg(long)]
        path: Option<PathBuf>,
    },
    /// Run TLC against a .tla + .cfg pair and, on an invariant
    /// violation, extract the counterexample into a canonical trace
    /// JSON file under `fixtures/regressions/`.
    Counterexample {
        /// Path to the .tla file, relative to the verification root.
        tla: PathBuf,
        /// Path to the .cfg file, relative to the verification root.
        cfg: PathBuf,
        /// Contract id to record in the resulting trace.
        #[arg(long, default_value = "cm.resource-lifecycle")]
        model: String,
        /// Model version to record in the resulting trace.
        #[arg(long, default_value = "1")]
        model_version: u32,
        /// Configuration label to record in the resulting trace.
        #[arg(long, default_value = "small")]
        configuration: String,
        /// Optional output path. Defaults to
        /// `fixtures/regressions/<timestamp>-<property>.json` under
        /// the verification root.
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

/// Default location of the verification tree relative to CWD.
pub fn default_root() -> PathBuf {
    PathBuf::from("verification/component-model")
}

/// Dispatch a parsed CLI invocation. Returns a process exit code.
pub fn run(cli: Cli) -> i32 {
    let root = cli.verification_root.unwrap_or_else(default_root);
    match cli.command {
        Command::Cm { action } => dispatch_cm(&root, action),
    }
}

fn dispatch_cm(root: &Path, action: CmAction) -> i32 {
    match action {
        CmAction::List { strict } => cmd_list(root, strict),
        CmAction::Check { id, config } => cmd_check(root, &id, &config),
        CmAction::Replay { path } => cmd_replay(&path),
        CmAction::Report { path } => cmd_report(root, path.as_deref()),
        CmAction::Counterexample {
            tla,
            cfg,
            model,
            model_version,
            configuration,
            out,
        } => cmd_counterexample(
            root,
            &tla,
            &cfg,
            &model,
            model_version,
            &configuration,
            out.as_deref(),
        ),
    }
}

fn cmd_list(root: &Path, strict: bool) -> i32 {
    let manifests_dir = root.join("manifests");
    let dir_iter = match std::fs::read_dir(&manifests_dir) {
        Ok(it) => it,
        Err(e) => {
            eprintln!("cannot read manifests dir {}: {e}", manifests_dir.display());
            return 2;
        }
    };
    let mut had_err = false;
    println!(
        "{:<32} {:<8} {:<12} configurations",
        "id", "version", "adapter"
    );
    println!("{}", "-".repeat(80));
    for entry in dir_iter.filter_map(Result::ok) {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("yaml") {
            continue;
        }
        match manifest::load(root, &p) {
            Ok(m) => {
                let configs: Vec<_> = m.configurations.keys().cloned().collect();
                println!(
                    "{:<32} {:<8} {:<12} {}",
                    m.id,
                    m.version,
                    m.implementation.adapter,
                    configs.join(",")
                );
            }
            Err(e) => {
                had_err = true;
                eprintln!("INVALID {}: {e}", p.display());
            }
        }
    }
    if strict && had_err {
        1
    } else {
        0
    }
}

fn cmd_check(root: &Path, id: &str, config: &str) -> i32 {
    let manifests_dir = root.join("manifests");
    let dir_iter = match std::fs::read_dir(&manifests_dir) {
        Ok(it) => it,
        Err(e) => {
            eprintln!("cannot read manifests dir {}: {e}", manifests_dir.display());
            return 2;
        }
    };
    let mut found = None;
    for entry in dir_iter.filter_map(Result::ok) {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("yaml") {
            continue;
        }
        match manifest::load(root, &p) {
            Ok(m) if m.id == id => {
                found = Some(m);
                break;
            }
            Ok(_) => {}
            Err(e) => eprintln!("INVALID {}: {e}", p.display()),
        }
    }
    let Some(m) = found else {
        eprintln!(
            "no manifest found for contract '{id}' under {}",
            manifests_dir.display()
        );
        return 2;
    };
    if !m.configurations.contains_key(config) {
        eprintln!("configuration '{config}' not declared for '{id}'");
        return 2;
    }
    eprintln!(
        "contract {id} config {config}: manifest ok ({} fixtures)",
        m.fixtures.len()
    );
    // Replay every declared fixture, recording per-fixture outcome.
    let mut replay_results: Vec<crate::report::ReplayOutcome> = Vec::new();
    let mut had_mismatch = false;
    for fx in &m.fixtures {
        let fx_abs = root.join(fx);
        let (result, steps, reason) = match replay_fixture(&fx_abs) {
            Ok(n) => {
                eprintln!("replay OK ({n} steps): {}", fx_abs.display());
                ("passed".to_string(), n, String::new())
            }
            Err(e) => {
                eprintln!("REPLAY FAILED {}: {e}", fx_abs.display());
                had_mismatch = true;
                ("failed".to_string(), 0, e.to_string())
            }
        };
        replay_results.push(crate::report::ReplayOutcome {
            fixture: fx.clone(),
            result,
            steps,
            reason,
        });
    }

    // Derive the terminal status from the replay results. A richer
    // status model lands when TLC is actually driven from here
    // (Phase 1b beyond is wiring that in).
    let status = if had_mismatch {
        crate::VerificationStatus::ImplementationMismatch {
            step_index: 0,
            model_expectation: "trace replay".to_string(),
            actual: "see per-fixture outcomes".to_string(),
        }
    } else {
        crate::VerificationStatus::PassedBounded {
            // No TLC run yet from this command, so the count is the
            // number of trace steps replayed.
            states_explored: replay_results.iter().map(|r| r.steps as u64).sum(),
        }
    };

    let report = crate::report::build(&m, root, config, status, replay_results);
    if let Err(e) = write_report(root, &report) {
        eprintln!("report write failed: {e}");
        return 2;
    }
    if had_mismatch {
        1
    } else {
        0
    }
}

fn write_report(root: &Path, report: &crate::report::VerificationReport) -> anyhow::Result<()> {
    let reports_dir = root.join("reports");
    std::fs::create_dir_all(&reports_dir)?;
    let fname = crate::report::default_filename(
        &report.contract,
        &report.configuration,
        report.run_started_unix,
    );
    let out = reports_dir.join(&fname);
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(&out, json)?;
    eprintln!("report written: {}", out.display());
    Ok(())
}

fn cmd_report(root: &Path, path: Option<&Path>) -> i32 {
    let report_path = match path {
        Some(p) => p.to_path_buf(),
        None => match newest_report(root) {
            Some(p) => p,
            None => {
                eprintln!(
                    "no reports found under {} (run `cm check <id>` first)",
                    root.join("reports").display()
                );
                return 2;
            }
        },
    };
    let text = match std::fs::read_to_string(&report_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cannot read {}: {e}", report_path.display());
            return 2;
        }
    };
    let report: crate::report::VerificationReport = match serde_json::from_str(&text) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("invalid report at {}: {e}", report_path.display());
            return 2;
        }
    };
    print!("{}", crate::report::render_summary(&report));
    0
}

fn newest_report(root: &Path) -> Option<PathBuf> {
    let reports_dir = root.join("reports");
    let dir = std::fs::read_dir(&reports_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in dir.filter_map(Result::ok) {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(mtime) = meta.modified() {
                match &best {
                    Some((best_mtime, _)) if mtime <= *best_mtime => {}
                    _ => {
                        best = Some((mtime, p));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

fn cmd_replay(path: &Path) -> i32 {
    match replay_fixture(path) {
        Ok(n) => {
            eprintln!("replay OK ({n} steps): {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("REPLAY FAILED {}: {e}", path.display());
            1
        }
    }
}

fn replay_fixture(path: &Path) -> anyhow::Result<usize> {
    let t = trace::load(path)?;
    replay_trace(&t)
}

/// Dispatch a trace to the right adapter by its `model` field.
fn replay_trace(t: &trace::CanonicalTrace) -> anyhow::Result<usize> {
    match t.model.as_str() {
        "cm.resource-lifecycle" => {
            let mut world = ReplayWorld::new();
            let summary = world.replay(t)?;
            Ok(summary.steps_replayed)
        }
        "cm.component-instantiation" => {
            let mut world = crate::replay_instantiation::InstantiationWorld::new();
            let steps = world.replay(t)?;
            Ok(steps)
        }
        other => anyhow::bail!("no replay adapter registered for model '{other}'"),
    }
}

fn cmd_counterexample(
    root: &Path,
    tla: &Path,
    cfg: &Path,
    model: &str,
    model_version: u32,
    configuration: &str,
    out: Option<&Path>,
) -> i32 {
    let tla_abs = root.join(tla);
    let cfg_abs = root.join(cfg);
    let run = match crate::tlc::run(root, &tla_abs, &cfg_abs) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("tlc run failed: {e}");
            return 2;
        }
    };
    let trace =
        match crate::trace_extract::extract(&run.output, model, model_version, configuration) {
            Ok(t) => t,
            Err(crate::trace_extract::ExtractError::NoViolation) => {
                eprintln!(
                    "TLC accepted the spec; no counterexample to extract.\n\
                 Exit code: {}",
                    run.exit_code
                );
                return 1;
            }
            Err(e) => {
                eprintln!("counterexample extraction failed: {e}");
                return 2;
            }
        };

    // Resolve the output path. Default: `fixtures/regressions/<ts>-<property>.json`
    // under the verification root.
    let out_path = out.map(Path::to_path_buf).unwrap_or_else(|| {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let prop = trace
            .violated_property
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        root.join("fixtures/regressions")
            .join(format!("{ts}-{prop}.json"))
    });
    if let Some(parent) = out_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!("could not create {}: {e}", parent.display());
            return 2;
        }
    }
    let json = match serde_json::to_string_pretty(&trace) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("could not serialize trace: {e}");
            return 2;
        }
    };
    if let Err(e) = std::fs::write(&out_path, json) {
        eprintln!("could not write {}: {e}", out_path.display());
        return 2;
    }
    eprintln!(
        "extracted counterexample ({} steps, violated {}) -> {}",
        trace.steps.len(),
        trace.violated_property.as_deref().unwrap_or("?"),
        out_path.display()
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_root_is_relative() {
        assert!(default_root().is_relative());
    }
}
