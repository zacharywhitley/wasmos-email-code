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
    // TLC invocation lands with the toolchain pin. For now the
    // `check` command runs the replay path against every declared
    // fixture, which is enough to detect injected implementation
    // defects.
    for fx in &m.fixtures {
        let fx_abs = root.join(fx);
        match replay_fixture(&fx_abs) {
            Ok(n) => eprintln!("replay OK ({n} steps): {}", fx_abs.display()),
            Err(e) => {
                eprintln!("REPLAY FAILED {}: {e}", fx_abs.display());
                return 1;
            }
        }
    }
    0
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
    let mut world = ReplayWorld::new();
    let summary = world.replay(&t)?;
    Ok(summary.steps_replayed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_root_is_relative() {
        assert!(default_root().is_relative());
    }
}
