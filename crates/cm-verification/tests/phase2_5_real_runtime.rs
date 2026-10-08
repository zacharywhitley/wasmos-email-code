//! Phase 2.5 — real-runtime instantiation smoke test.
//!
//! Drives `wasmcm_runtime::Runtime::instantiate` through the
//! cm-verification oracle layer against the compiled scalar-only
//! component at `wasm-cm/tests/fixtures/01-scalar/component.wasm`.
//! Asserts the outcome lifts into `Ready { export_names: ["add"] }`.
//!
//! This closes the roadmap's §2 known-limitation: the Phase 2
//! abstract adapter is now paired with a real-runtime adapter
//! driving the same instantiation state machine on actual Component
//! Model bytes.

use std::path::PathBuf;

use cm_verification::replay_instantiation_real::{instantiate_component, InstantiateOutcome};

fn fixture_bytes(name: &str) -> Vec<u8> {
    // Walk from crates/cm-verification/ up two levels to the repo
    // root, then down into wasm-cm/tests/fixtures/<name>/component.wasm.
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("wasm-cm")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm");
    std::fs::read(&p).unwrap_or_else(|e| panic!("could not read {}: {e}", p.display()))
}

#[test]
fn real_runtime_instantiates_scalar_component() {
    let bytes = fixture_bytes("01-scalar");
    let outcome = instantiate_component(&bytes).expect("real runtime drive");
    match outcome {
        InstantiateOutcome::Ready { export_names } => {
            // The 01-scalar fixture exposes `add(u32,u32) -> u32`.
            assert_eq!(export_names, vec!["add".to_string()]);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn real_runtime_rejects_bogus_bytes_cleanly() {
    let bytes = b"not a wasm component at all";
    match instantiate_component(bytes) {
        Err(cm_verification::replay_instantiation_real::RealReplayError::Parse(_)) => {}
        other => panic!("expected Parse error, got {other:?}"),
    }
}
