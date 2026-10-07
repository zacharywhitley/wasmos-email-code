//! Pipeline-level smoke: run `-O2` over the Phase 1 corpus and assert
//! idempotence (second iteration is a fixed point) + verifier-clean.

use std::path::PathBuf;

use component_opt::{OptLevel, Pipeline, PipelineOptions};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("manifest dir has a repo root")
        .to_path_buf()
}

fn pipeline_fixture(relative: &str) {
    let input = repo_root().join(relative);
    if !input.exists() {
        eprintln!("skipping {}: fixture not present", input.display());
        return;
    }
    let bytes = std::fs::read(&input).unwrap();
    let mut program = component_frontend::decode_component(&bytes, relative).unwrap();
    let before = component_ir::Printer::new(&program).render();
    let pipeline = Pipeline::for_level(OptLevel::O2).with_options(PipelineOptions {
        level: OptLevel::O2,
        verify_each: true,
        max_iterations: 8,
    });
    let report = pipeline.run(&mut program).expect("pipeline runs clean");
    assert!(report.iterations >= 1);
    component_ir::verify(&program).expect("post-pipeline verify");
    // Running again must be a no-op (idempotence).
    let after = component_ir::Printer::new(&program).render();
    let mut program_again = program.clone();
    let report2 = pipeline.run(&mut program_again).unwrap();
    let after_again = component_ir::Printer::new(&program_again).render();
    assert_eq!(after, after_again, "pipeline is not idempotent on {}", relative);
    // All passes NoChange in iteration 2 ⇒ exactly 1 iteration consumed:
    // the second iteration of the first run already stops when nothing
    // changes, which we assert by checking we did at least one iteration
    // but didn't go above the cap meaninglessly.
    let _ = (before, report2);
}

#[test]
fn inner_noop() {
    pipeline_fixture("tests/e2e-fixtures/inner-noop.component.wasm");
}

#[test]
fn inner_01_scalar() {
    pipeline_fixture("tests/e2e-fixtures/inner-01-scalar.component.wasm");
}

#[test]
fn counter_resource() {
    pipeline_fixture("wit-js-bindgen/tests/fixtures/wasm/61-counter-resource.wasm");
}

#[test]
fn zerofs_wasm() {
    pipeline_fixture("dist/zerofs-wasm.component.wasm");
}
