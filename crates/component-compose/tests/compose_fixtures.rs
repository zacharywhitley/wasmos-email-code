//! Phase 3.2 smoke: compose two Phase-1 corpus fixtures with a
//! connection declared via the programmatic API; verify the composed
//! program.

use std::path::PathBuf;

use component_compose::ComposeBuilder;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("manifest dir has a repo root")
        .to_path_buf()
}

#[test]
fn compose_two_fixtures_without_connections() {
    let fixture_a = repo_root().join("tests/e2e-fixtures/inner-noop.component.wasm");
    let fixture_b = repo_root().join("tests/e2e-fixtures/inner-01-scalar.component.wasm");
    if !fixture_a.exists() || !fixture_b.exists() {
        eprintln!("skipping: fixtures missing");
        return;
    }
    let a_bytes = std::fs::read(&fixture_a).unwrap();
    let b_bytes = std::fs::read(&fixture_b).unwrap();
    let mut builder = ComposeBuilder::new();
    let _a = builder.add_component("inner-noop", &a_bytes).unwrap();
    let _b = builder.add_component("inner-01-scalar", &b_bytes).unwrap();
    let program = builder.finish().expect("compose finishes");
    assert!(
        program.root().is_some(),
        "composed program has a root component"
    );
    assert_eq!(
        program.components[program.root().unwrap()]
            .nested
            .len(),
        2,
        "root has two nested participants"
    );
}

#[test]
fn empty_builder_errors() {
    let builder = ComposeBuilder::new();
    assert!(builder.finish().is_err());
}
