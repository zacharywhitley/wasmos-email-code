//! The ADR-0029 §26-28 CI gate.
//!
//! This test fails the workspace build when a crate acquires or
//! loses a wasmtime dep without a corresponding update to
//! `runtime/dep-check/src/policy.rs`. When either direction of
//! drift occurs, both the tool output and the failure message name
//! the specific crate + the shortest dep path to a wasmtime crate,
//! so the operator can see exactly what to reconcile.

use std::path::PathBuf;

use wasmos_runtime_dep_check::{enforce, load_workspace};

#[test]
fn workspace_dep_boundary_matches_policy() {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let metadata = load_workspace(&workspace_root)
        .expect("cargo metadata against the wasmos workspace");

    match enforce(&metadata) {
        Ok(()) => {}
        Err(violation) => panic!(
            "ADR-0029 §26-28 dep-boundary policy drift:\n{violation}\n\n\
             Update runtime/dep-check/src/policy.rs after review — every \
             addition to MIGRATION_EXCEPTIONS is a Phase 4 debt entry that \
             must eventually drain to zero; every ADAPTER_ALLOWLIST addition \
             is an ADR-visible architectural decision. Do NOT expand the \
             lists to silence CI without a linked ADR update."
        ),
    }
}
