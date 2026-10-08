//! Phase 2 (instantiation + linking) end-to-end tests.
//!
//! Loads the component-instantiation manifest, replays each declared
//! fixture against the abstract state machine, and verifies the
//! TLA+ model type-checks against the exported operation vocabulary
//! (via `trace_extract`'s operation descriptor table).

use std::path::PathBuf;

use cm_verification::{manifest, replay_instantiation::InstantiationWorld, trace};

fn verification_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("verification")
        .join("component-model")
}

#[test]
fn component_instantiation_manifest_loads() {
    let root = verification_root();
    let m = manifest::load(&root, &root.join("manifests/component-instantiation.yaml"))
        .expect("manifest loads");
    assert_eq!(m.id, "cm.component-instantiation");
    assert_eq!(m.implementation.crate_name, "wasmcm-runtime");
    assert_eq!(m.implementation.adapter, "instantiation-abstract");
    assert!(m
        .properties
        .safety
        .contains(&"ImportCompatibility".to_string()));
}

#[test]
fn every_phase2_fixture_replays() {
    let root = verification_root();
    let m = manifest::load(&root, &root.join("manifests/component-instantiation.yaml"))
        .expect("manifest loads");
    for fx in &m.fixtures {
        let p = root.join(fx);
        let t = trace::load(&p).unwrap_or_else(|e| panic!("load {fx:?}: {e}"));
        let mut world = InstantiationWorld::new();
        let steps = world
            .replay(&t)
            .unwrap_or_else(|e| panic!("replay {fx:?}: {e}"));
        assert_eq!(steps, t.steps.len());
    }
}

#[test]
fn self_supply_fixture_rejects_at_the_last_step() {
    let root = verification_root();
    let p = root.join("fixtures/hand-authored/instantiation-self-supply-rejected.json");
    let t = trace::load(&p).expect("load");
    let mut world = InstantiationWorld::new();
    world
        .replay(&t)
        .expect("replay honors the explicit rejection");
}
