//! `cargo run --bin scan` — prints the observed wasmtime consumers
//! plus the `enforce` verdict. Useful for populating
//! `MIGRATION_EXCEPTIONS` when a new consumer legitimately lands,
//! and for CI logs.
//!
//! Not required to run the check — the actual gate is
//! `runtime/dep-check/tests/enforce.rs`, which fails the build if
//! the policy drifts. This binary is the operator-facing view.

use std::path::PathBuf;
use std::process::ExitCode;

use wasmos_runtime_dep_check::{WasmtimeConsumers, enforce, load_workspace};

fn main() -> ExitCode {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let metadata = match load_workspace(&workspace_root) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("failed to load workspace metadata: {e}");
            return ExitCode::from(2);
        }
    };

    let consumers = WasmtimeConsumers::find(&metadata);
    println!(
        "Observed wasmtime consumers ({}):",
        consumers.consumers.len()
    );
    for (name, path) in &consumers.consumers {
        println!("  {name}: {path}");
    }
    println!();

    match enforce(&metadata) {
        Ok(()) => {
            println!("PASS — architectural invariant holds.");
            ExitCode::SUCCESS
        }
        Err(violation) => {
            println!("FAIL:\n{violation}");
            ExitCode::from(1)
        }
    }
}
