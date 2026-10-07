//! Phase 2.4 — round-trip harness.
//!
//! For every Phase 1 acceptance-corpus fixture:
//!   1. decode bytes → CSIR
//!   2. lower CSIR → CEIR
//!   3. emit CEIR → bytes'
//!   4. assert `wasmparser::Validator::validate_all(bytes').is_ok()`
//!   5. assert bytes' == bytes  (pass-through determinism)
//!   6. decode bytes' → CSIR' and assert `print(CSIR') == print(CSIR)`

use std::path::{Path, PathBuf};

use component_middle::lower_program;
use wasmparser::Validator;

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .expect("manifest dir has a repo root")
        .to_path_buf()
}

fn run_round_trip(relative: &str) {
    let input = repo_root().join(relative);
    if !input.exists() {
        eprintln!("skipping {}: fixture not present on disk", input.display());
        return;
    }
    let bytes = std::fs::read(&input).expect("read fixture");
    let source_name = Path::new(relative)
        .file_name()
        .and_then(|s| s.to_str())
        .expect("fixture has a filename");

    // 1. decode
    let program = component_frontend::decode_component(&bytes, source_name)
        .unwrap_or_else(|e| panic!("decode failed for {}: {e}", relative));

    // 2. lower (round-trips through CEIR for parity with later slices)
    let ceir = lower_program(&program)
        .unwrap_or_else(|e| panic!("lower failed for {}: {e}", relative));

    // 3. emit
    let emitted =
        component_backend::emit_from_ceir(&program, &ceir).expect("emit succeeds for binary root");

    // 4. validator
    let mut validator = Validator::new();
    validator
        .validate_all(&emitted)
        .unwrap_or_else(|e| panic!("validator rejected emission for {}: {e}", relative));

    // 5. byte identity
    assert_eq!(
        emitted.as_slice(),
        bytes.as_slice(),
        "pass-through must be byte-identical for {}",
        relative
    );

    // 6. CSIR fingerprint matches
    let program_prime = component_frontend::decode_component(&emitted, source_name)
        .expect("re-decode after emit succeeds");
    let a = component_ir::Printer::new(&program).render();
    let b = component_ir::Printer::new(&program_prime).render();
    assert_eq!(
        a, b,
        "CSIR fingerprint drifted across round-trip for {}",
        relative
    );
}

#[test]
fn inner_noop() {
    run_round_trip("tests/e2e-fixtures/inner-noop.component.wasm");
}

#[test]
fn inner_01_scalar() {
    run_round_trip("tests/e2e-fixtures/inner-01-scalar.component.wasm");
}

#[test]
fn counter_resource() {
    run_round_trip("wit-js-bindgen/tests/fixtures/wasm/61-counter-resource.wasm");
}

#[test]
fn imported_resource() {
    run_round_trip("wit-js-bindgen/tests/fixtures/wasm/82-imported-resource.wasm");
}

#[test]
fn composed_nested_cm() {
    run_round_trip("tests/e2e-fixtures/composed_nested_cm.wasm");
}

#[test]
fn a1_multi_inst_nested() {
    run_round_trip("wit-js-bindgen/tests/fixtures/wasm/A1-multi-inst-nested.wasm");
}

#[test]
fn runtime_fixture_p3() {
    run_round_trip("runtime/fixtures-p3/wasmos_runtime_fixture_p3.component.wasm");
}

#[test]
fn canon_post_return() {
    run_round_trip("wit-js-bindgen/tests/fixtures/wasm/50-canon-post-return.wasm");
}

#[test]
fn canon_string_utf16() {
    run_round_trip("wit-js-bindgen/tests/fixtures/wasm/52-canon-string-utf16.wasm");
}

#[test]
fn zerofs_wasm() {
    run_round_trip("dist/zerofs-wasm.component.wasm");
}
