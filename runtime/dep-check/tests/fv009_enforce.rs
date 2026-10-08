//! FV-009 enforcement test — no production crate depends on
//! `cm-verification`.
//!
//! Runs `cargo metadata` on the real workspace and asserts the
//! dependency graph is clean. If someone adds a Normal/Build edge
//! from a production crate to cm-verification, CI blocks here with
//! a message naming the offending crate and the full chain.
//!
//! Dev-deps are permitted — cm-verification's own tests/benches can
//! depend on anything in the workspace.

use std::path::PathBuf;

use wasmos_runtime_dep_check::{fv009, load_workspace};

#[test]
fn no_production_crate_depends_on_cm_verification() {
    // Walk up two levels from CARGO_MANIFEST_DIR (runtime/dep-check/)
    // to the workspace root.
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("Cargo.toml");
    let metadata = load_workspace(&workspace_root).expect("cargo metadata");
    if let Err(msg) = fv009::enforce(&metadata) {
        panic!("{msg}");
    }
}
