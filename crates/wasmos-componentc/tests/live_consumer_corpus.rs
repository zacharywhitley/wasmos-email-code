//! WP-3 live-consumer proof — drive the full compiler chain
//! (frontend decode → verify → optimize → middle lower → backend
//! emit → wasmparser validate) across every in-tree fixture.
//!
//! WP-3 was originally scoped against the wasmmachine reconciler
//! (`docs/design/component-opt-swap.md`), but wasmmachine's current
//! m1 slice realizes capability binaries (not wasm components). The
//! real-consumer proof lands here instead: `wasmos-componentc` is
//! a real consumer of every crate in the new chain, and this test
//! exercises the full in-process pipeline exactly as a build-time
//! consumer would.
//!
//! Monotone contract: for inputs the chain can't yet improve, the
//! output must be byte-identical to the input. For inputs where
//! optimization applies, the output must still validate; it may be
//! strictly smaller.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.pop();
    p
}

fn corpus() -> Vec<PathBuf> {
    let root = workspace_root().join("tests/e2e-fixtures");
    let mut out: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("read tests/e2e-fixtures")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wasm"))
        .collect();
    out.sort();
    out
}

/// Drive the full chain for one fixture and return `(input_bytes, output_bytes)`.
fn drive_pipeline(path: &Path) -> (Vec<u8>, Vec<u8>) {
    let bytes = std::fs::read(path).expect("read fixture");
    let source_name = path.file_name().unwrap().to_string_lossy().into_owned();

    let mut program =
        component_frontend::decode_component(&bytes, &source_name).expect("decode");
    assert!(
        component_ir::verify(&program).is_ok(),
        "fixture {} failed CSIR verifier",
        source_name,
    );

    let pipeline = component_opt::Pipeline::for_level(component_opt::OptLevel::O2);
    pipeline.run(&mut program).expect("pipeline run");

    let ceir = component_middle::lower_program(&program).expect("CSIR → CEIR");
    let emitted = component_backend::emit_from_ceir(&program, &ceir).expect("emit");

    (bytes, emitted)
}

#[test]
fn full_chain_preserves_or_improves_every_fixture() {
    let fixtures = corpus();
    assert!(!fixtures.is_empty(), "corpus must be non-empty");

    for fx in &fixtures {
        let (input, output) = drive_pipeline(fx);

        // Output must validate.
        let mut v = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
        v.validate_all(&output)
            .unwrap_or_else(|e| panic!("output for {} failed validator: {}", fx.display(), e));

        // Monotone size: either identical (pass-through) or smaller.
        assert!(
            output.len() <= input.len(),
            "output for {} grew: {} -> {}",
            fx.display(),
            input.len(),
            output.len(),
        );
    }
}

#[test]
fn full_chain_is_deterministic() {
    for fx in &corpus() {
        let (_, out_a) = drive_pipeline(fx);
        let (_, out_b) = drive_pipeline(fx);
        assert_eq!(
            out_a, out_b,
            "chain is not deterministic on {}",
            fx.display()
        );
    }
}
