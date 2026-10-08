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
fn real_runtime_instantiates_multi_param_component() {
    // 02-multi-param carries sum9((u32)*9) -> u32 — exercises the
    // scalar-flat path with a wider arity than 01-scalar.
    let bytes = fixture_bytes("02-multi-param");
    let outcome = instantiate_component(&bytes).expect("real runtime drive");
    match outcome {
        InstantiateOutcome::Ready { export_names } => {
            assert!(
                export_names.contains(&"sum9".to_string()),
                "{export_names:?}"
            );
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn real_runtime_instantiates_two_modules_component() {
    // 11-two-modules composes two core modules — exercises the
    // multi-module instantiate path, catches regressions in the
    // core-instance orchestration code.
    let bytes = fixture_bytes("11-two-modules");
    let outcome = instantiate_component(&bytes).expect("real runtime drive");
    match outcome {
        InstantiateOutcome::Ready { export_names } => {
            // Non-empty surface — the exact name list depends on
            // the fixture, so we just assert the component published
            // at least one callable export.
            assert!(!export_names.is_empty(), "two-modules exposed no exports");
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn real_runtime_instantiates_composition_component() {
    // 13-composition exercises the composition path (two components
    // linked internally); the runtime must satisfy inner imports
    // from inner exports without caller-supplied imports.
    let bytes = fixture_bytes("13-composition");
    let outcome = instantiate_component(&bytes).expect("real runtime drive");
    // Any OK outcome counts — the point is proving the runtime
    // doesn't blow up on a composition shape. Some components under
    // this folder import `wasi:*` and will reject with
    // UnsatisfiedImport; both Ready and Rejected{UnsatisfiedImport}
    // are legitimate outcomes we want the adapter to produce
    // cleanly rather than panic.
    match outcome {
        InstantiateOutcome::Ready { .. } => {}
        InstantiateOutcome::Rejected { trap, .. } => {
            assert!(
                matches!(
                    trap,
                    "UnsatisfiedImport" | "ImportedExportMissing" | "Unsupported" | "Engine"
                ),
                "unexpected trap: {trap}"
            );
        }
    }
}

#[test]
fn real_runtime_handles_empty_component() {
    // 00-empty exposes nothing. The runtime must still return a
    // Ready instance with an empty export surface.
    let bytes = fixture_bytes("00-empty");
    let outcome = instantiate_component(&bytes).expect("real runtime drive");
    match outcome {
        InstantiateOutcome::Ready { export_names } => {
            assert!(
                export_names.is_empty(),
                "00-empty must have no exports, got {export_names:?}"
            );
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
