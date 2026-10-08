//! End-to-end TLC → extract → replay loop.
//!
//! This test is gated behind the TLA+ toolchain being installed at
//! `verification/component-model/tools/_install/tla2tools.jar`. If
//! the jar is missing, the test prints a skip reason and succeeds —
//! the standard CI tier installs the toolchain, so the test actually
//! runs there.

use std::path::PathBuf;

use cm_verification::{replay::ReplayWorld, tlc, trace_extract};

fn verification_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("verification")
        .join("component-model")
}

#[test]
fn tlc_extracts_use_after_drop_counterexample() {
    let root = verification_root();
    let jar = root.join("tools/_install/tla2tools.jar");
    if !jar.exists() {
        eprintln!(
            "skipping: TLA+ toolchain not installed at {}. Run tools/install.sh.",
            jar.display()
        );
        return;
    }
    let tla = root.join("tla/ResourceLifecycle_UseAfterDrop.tla");
    let cfg = root.join("tla/ResourceLifecycle_UseAfterDrop.cfg");
    let run = tlc::run(&root, &tla, &cfg).expect("tlc spawns");
    let trace = trace_extract::extract(&run.output, "cm.resource-lifecycle", 1, "small")
        .expect("extraction yields a counterexample");
    assert_eq!(trace.violated_property.as_deref(), Some("NoUseAfterDrop"));
    assert!(!trace.steps.is_empty());
    // The counterexample must start with CreateResource — any
    // DropOwnedHandle without a preceding create would be trivially
    // rejected by the model, not a real counterexample.
    assert_eq!(trace.steps[0].operation, "CreateResource");

    // The extracted actions are all legal under the CORRECT Rust
    // implementation (the mutation lives in the model, not in Rust).
    // So replay against wasmcm-resources must succeed — this closes
    // the loop: the model's counterexample is parseable by the
    // orchestrator and the actions it names map 1:1 onto real crate
    // operations.
    let mut world = ReplayWorld::new();
    world
        .replay(&trace)
        .expect("replay succeeds on correct impl");

    // Clean up the TLC trace-exploration artefact alongside the spec.
    for entry in std::fs::read_dir(root.join("tla"))
        .unwrap()
        .filter_map(Result::ok)
    {
        let p = entry.path();
        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            if name.contains("_TTrace_") {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}
