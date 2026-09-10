//! The dedicated gate for the two invariant-holding crates.
//!
//! `wasmos-runtime-api` and `wasmos-runtime-conformance` MUST have
//! zero wasmtime crates in their transitive dep graph. This is the
//! whole point of the abstraction: the contract crate and the
//! executable specification are runtime-independent.
//!
//! Regressions here are severe — they don't just add debt (that's
//! what `MIGRATION_EXCEPTIONS` is for), they break the abstraction's
//! foundation. This test guards against them explicitly, separate
//! from `workspace_dep_boundary_matches_policy` which is the
//! whole-workspace check.

use std::path::PathBuf;

use wasmos_runtime_dep_check::{WasmtimeConsumers, load_workspace};

#[test]
fn runtime_api_has_zero_wasmtime_deps() {
    let consumers = observed_consumers();
    assert!(
        !consumers.consumers.contains_key("wasmos-runtime-api"),
        "wasmos-runtime-api MUST be wasmtime-free; observed a wasmtime dep chain. \
         This is a foundational regression, not a Phase 4 migration debt entry — \
         do NOT add wasmos-runtime-api to MIGRATION_EXCEPTIONS. The api crate is \
         the runtime-independent contract; if it depends on wasmtime, the whole \
         abstraction is defeated."
    );
}

#[test]
fn runtime_conformance_has_zero_wasmtime_deps() {
    let consumers = observed_consumers();
    assert!(
        !consumers
            .consumers
            .contains_key("wasmos-runtime-conformance"),
        "wasmos-runtime-conformance MUST be wasmtime-free; observed a wasmtime dep \
         chain. The conformance suite is the executable specification of the \
         runtime contract — it exercises every operation without naming a wasmtime \
         type. A wasmtime dep here means the conformance surface itself is \
         wasmtime-shaped, which defeats the point (ADR-0029 §29-30)."
    );
}

fn observed_consumers() -> WasmtimeConsumers {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let metadata = load_workspace(&workspace_root).expect("cargo metadata");
    WasmtimeConsumers::find(&metadata)
}
