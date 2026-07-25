//! `fc-opa-bridge-compile` CLI entry point.
//!
//! Thin wrapper over `fc_opa_bridge_compile::compile`. Parses args,
//! reads the policy file, and prints a one-line success summary.
//! All non-trivial work lives in `lib.rs` so integration tests can
//! exercise the compile path directly.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::Parser;

use fc_opa_bridge_compile::{compile, default_bridge_crate_path};

/// Compile a per-policy fc-opa-bridge WebAssembly component.
#[derive(Debug, Parser)]
#[command(
    name = "fc-opa-bridge-compile",
    about = "Compile a Rego policy into an fc-opa-bridge wasm component (FC-0028 §Toolchain).",
    long_about = None,
)]
struct Args {
    /// Path to the Rego policy source file to embed in the bridge.
    #[arg(long, value_name = "PATH")]
    policy: PathBuf,

    /// Where to write the produced .wasm component.
    #[arg(long, value_name = "PATH")]
    out: PathBuf,

    /// Path to the sibling fc-opa-bridge cargo-component crate.
    /// Defaults to `../fc-opa-bridge` relative to this CLI's
    /// manifest dir; override when driving a fork of the bridge
    /// crate that lives elsewhere.
    #[arg(long, value_name = "PATH")]
    bridge_crate: Option<PathBuf>,
}

fn run(args: Args) -> Result<()> {
    let policy_src = fs::read_to_string(&args.policy)
        .with_context(|| format!("read policy source file {}", args.policy.display()))?;
    let bridge_crate = args.bridge_crate.unwrap_or_else(default_bridge_crate_path);

    let output_abs = compile(&policy_src, &bridge_crate, &args.out)?;

    let size_bytes = fs::metadata(&output_abs)
        .map(|m| m.len())
        .unwrap_or_default();
    // One-line success message keeps the CLI's stdout easy to
    // pipe/consume from scripts. Size is reported in bytes; the
    // wasm is typically ~5 MiB but a slimmed policy may be less
    // and a heavier one more, so a raw byte count avoids
    // formatter drift.
    println!(
        "wrote {} ({} bytes)",
        output_abs.display(),
        size_bytes
    );
    Ok(())
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // anyhow's Debug prints the error chain; Display would
            // only show the outermost message and hide the
            // context() breadcrumbs that make failures diagnosable.
            eprintln!("fc-opa-bridge-compile: {e:?}");
            ExitCode::FAILURE
        }
    }
}
