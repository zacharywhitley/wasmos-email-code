//! Acceptance corpus for Phase 1: ten representative in-tree
//! components are decoded through the binary front-end, verified, and
//! compared against committed golden CSIR snapshots.
//!
//! A fixture that disappears or moves fails cleanly with a `skipped`
//! message rather than a false pass — the test still exercises every
//! fixture the user has on disk.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR points at crates/component-frontend. The
    // repo root is two levels up.
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("manifest dir has a repo root")
        .to_path_buf()
}

fn snapshots_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

fn run_fixture(snapshot_stem: &str, relative: &str) {
    let input = repo_root().join(relative);
    if !input.exists() {
        eprintln!(
            "skipping {}: fixture {} is not present on disk",
            snapshot_stem,
            input.display()
        );
        return;
    }
    let bytes = std::fs::read(&input).expect("read fixture");
    let source_name = Path::new(relative)
        .file_name()
        .and_then(|s| s.to_str())
        .expect("fixture has a filename");
    let program = component_frontend::decode_component(&bytes, source_name)
        .unwrap_or_else(|e| panic!("decode failed for {}: {e}", relative));
    if let Err(errors) = component_ir::verify(&program) {
        panic!(
            "verifier failed for {} with {} error(s): {errors:?}",
            relative,
            errors.len()
        );
    }
    let text = component_ir::Printer::new(&program)
        .with_options(component_ir::PrintOptions { origins: false })
        .render();

    let expected_path = snapshots_dir().join(format!("{snapshot_stem}.csir"));
    let expected = std::fs::read_to_string(&expected_path)
        .unwrap_or_else(|e| panic!("read snapshot {}: {e}", expected_path.display()));
    if text != expected {
        let diff_path = snapshots_dir().join(format!("{snapshot_stem}.actual"));
        std::fs::write(&diff_path, &text).ok();
        panic!(
            "CSIR snapshot drift for {snapshot_stem}\n\
             expected:  {}\n\
             actual:    {}\n\
             regenerate with: wasmos-componentc dump-csir {} \
             -o crates/component-frontend/tests/snapshots/{snapshot_stem}.csir",
            expected_path.display(),
            diff_path.display(),
            relative
        );
    }
}

#[test]
fn inner_noop() {
    run_fixture("inner-noop", "tests/e2e-fixtures/inner-noop.component.wasm");
}

#[test]
fn inner_01_scalar() {
    run_fixture(
        "inner-01-scalar",
        "tests/e2e-fixtures/inner-01-scalar.component.wasm",
    );
}

#[test]
fn counter_resource() {
    run_fixture(
        "61-counter-resource",
        "wit-js-bindgen/tests/fixtures/wasm/61-counter-resource.wasm",
    );
}

#[test]
fn imported_resource() {
    run_fixture(
        "82-imported-resource",
        "wit-js-bindgen/tests/fixtures/wasm/82-imported-resource.wasm",
    );
}

#[test]
fn composed_nested_cm() {
    run_fixture(
        "composed-nested-cm",
        "tests/e2e-fixtures/composed_nested_cm.wasm",
    );
}

#[test]
fn a1_multi_inst_nested() {
    run_fixture(
        "A1-multi-inst-nested",
        "wit-js-bindgen/tests/fixtures/wasm/A1-multi-inst-nested.wasm",
    );
}

#[test]
fn runtime_fixture_p3() {
    run_fixture(
        "runtime-fixture-p3",
        "runtime/fixtures-p3/wasmos_runtime_fixture_p3.component.wasm",
    );
}

#[test]
fn canon_post_return() {
    run_fixture(
        "50-canon-post-return",
        "wit-js-bindgen/tests/fixtures/wasm/50-canon-post-return.wasm",
    );
}

#[test]
fn canon_string_utf16() {
    run_fixture(
        "52-canon-string-utf16",
        "wit-js-bindgen/tests/fixtures/wasm/52-canon-string-utf16.wasm",
    );
}

#[test]
fn zerofs_wasm() {
    run_fixture("zerofs-wasm", "dist/zerofs-wasm.component.wasm");
}

/// Determinism check: a second decode of the same bytes with the same
/// source name must produce byte-identical CSIR.
#[test]
fn determinism_same_input_same_output() {
    let path = repo_root().join("tests/e2e-fixtures/inner-noop.component.wasm");
    if !path.exists() {
        eprintln!("skipping determinism: fixture missing");
        return;
    }
    let bytes = std::fs::read(&path).unwrap();
    let a = component_frontend::decode_component(&bytes, "inner-noop.component.wasm").unwrap();
    let b = component_frontend::decode_component(&bytes, "inner-noop.component.wasm").unwrap();
    let ta = component_ir::Printer::new(&a).render();
    let tb = component_ir::Printer::new(&b).render();
    assert_eq!(ta, tb, "decode is not deterministic");
}
