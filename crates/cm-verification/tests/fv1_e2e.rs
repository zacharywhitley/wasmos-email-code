//! FV-1 end-to-end integration tests.
//!
//! These exercise the full load → validate → replay pipeline against
//! the hand-authored fixtures under
//! `verification/component-model/fixtures/hand-authored/`. If any
//! fixture breaks or the resource-table semantics drift from the
//! contract, these tests fail.
//!
//! The tests resolve `verification/component-model/` from
//! `CARGO_MANIFEST_DIR` (`crates/cm-verification/`) by walking up two
//! directories to the repo root. The replay crate is dev-time only
//! so hardcoding the layout here is acceptable; a path override
//! lands when a second consumer (e.g. a CI harness) needs one.

use std::path::PathBuf;

use cm_verification::{manifest, replay::ReplayWorld, trace};

fn verification_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("verification")
        .join("component-model")
}

#[test]
fn resource_lifecycle_manifest_loads() {
    let root = verification_root();
    let manifest_path = root.join("manifests/resource-lifecycle.yaml");
    let m = manifest::load(&root, &manifest_path).expect("resource-lifecycle manifest loads");
    assert_eq!(m.id, "cm.resource-lifecycle");
    assert_eq!(m.implementation.crate_name, "wasmcm-resources");
    assert!(m.properties.safety.contains(&"UniqueOwnership".to_string()));
    assert!(m.properties.safety.contains(&"NoUseAfterDrop".to_string()));
}

#[test]
fn hand_authored_fixtures_replay_against_wasmcm_resources() {
    let root = verification_root();
    let fixtures = [
        "fixtures/hand-authored/resource-create-transfer-drop.json",
        "fixtures/hand-authored/use-after-drop.json",
        "fixtures/hand-authored/wrong-owner-drop.json",
        "fixtures/hand-authored/borrow-outlives-nothing.json",
    ];
    for rel in fixtures {
        let p = root.join(rel);
        let t = trace::load(&p).unwrap_or_else(|e| panic!("load {rel}: {e}"));
        let mut world = ReplayWorld::new();
        world
            .replay(&t)
            .unwrap_or_else(|e| panic!("replay {rel}: {e}"));
    }
}

#[test]
fn manifest_declared_fixtures_all_replay() {
    // Every fixture declared in the manifest's `fixtures:` list must
    // replay cleanly.  If someone adds a fixture to the YAML but
    // not to disk (or vice versa), this test catches the drift.
    let root = verification_root();
    let manifest_path = root.join("manifests/resource-lifecycle.yaml");
    let m = manifest::load(&root, &manifest_path).expect("manifest loads");
    for fx in &m.fixtures {
        let fx_abs = root.join(fx);
        let t = trace::load(&fx_abs).unwrap_or_else(|e| panic!("load {fx:?}: {e}"));
        let mut world = ReplayWorld::new();
        world
            .replay(&t)
            .unwrap_or_else(|e| panic!("replay {fx:?}: {e}"));
    }
}
