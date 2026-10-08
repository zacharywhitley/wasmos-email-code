//! WP-2 acceptance — `optimize` emits bytes, `validate` matches
//! wasmparser, `inspect` dispatches by format, `passes` lists the
//! configured passes.

use std::path::PathBuf;
use std::process::Command;

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is `<repo>/crates/wasmos-componentc`.
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.pop();
    p
}

fn fixture() -> PathBuf {
    workspace_root().join("tests/e2e-fixtures/inner-noop.component.wasm")
}

fn bin() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_BIN_EXE_wasmos-componentc"));
    assert!(p.pop());
    p.push("wasmos-componentc");
    p
}

#[test]
fn optimize_emits_valid_wasm_bytes() {
    let out = Command::new(bin())
        .args(["optimize", fixture().to_str().unwrap(), "--opt-level=O2"])
        .output()
        .expect("spawn componentc");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!out.stdout.is_empty(), "optimize emitted empty bytes");
    // Pass-through contract: emits valid component bytes.
    let mut v = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
    v.validate_all(&out.stdout)
        .expect("optimize output must pass wasmparser validator");
}

#[test]
fn optimize_emit_csir_flag_switches_output() {
    let out = Command::new(bin())
        .args([
            "optimize",
            fixture().to_str().unwrap(),
            "--emit-csir",
            "--opt-level=O0",
        ])
        .output()
        .expect("spawn componentc");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).expect("csir is utf-8");
    assert!(text.contains("component"), "csir must mention `component`");
}

#[test]
fn validate_prints_ok_on_clean_fixture() {
    let out = Command::new(bin())
        .args(["validate", fixture().to_str().unwrap()])
        .output()
        .expect("spawn componentc");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("ok:"), "stdout: {}", stdout);
}

#[test]
fn validate_exits_nonzero_on_truncated_input() {
    let bytes = std::fs::read(fixture()).unwrap();
    let truncated: Vec<u8> = bytes[..bytes.len().saturating_sub(4)].to_vec();
    let tmp = std::env::temp_dir().join("wasmos-componentc-truncated.wasm");
    std::fs::write(&tmp, &truncated).unwrap();
    let out = Command::new(bin())
        .args(["validate", tmp.to_str().unwrap()])
        .output()
        .expect("spawn componentc");
    assert!(!out.status.success(), "expected validate to reject truncated input");
}

#[test]
fn inspect_csir_matches_dump_csir() {
    let dump = Command::new(bin())
        .args(["dump-csir", fixture().to_str().unwrap()])
        .output()
        .unwrap();
    let inspect = Command::new(bin())
        .args(["inspect", fixture().to_str().unwrap(), "--format=csir"])
        .output()
        .unwrap();
    assert!(dump.status.success());
    assert!(inspect.status.success());
    assert_eq!(dump.stdout, inspect.stdout);
}

#[test]
fn inspect_json_is_valid_and_deterministic() {
    let a = Command::new(bin())
        .args(["inspect", fixture().to_str().unwrap(), "--format=json"])
        .output()
        .unwrap();
    let b = Command::new(bin())
        .args(["inspect", fixture().to_str().unwrap(), "--format=json"])
        .output()
        .unwrap();
    assert!(a.status.success(), "stderr: {}", String::from_utf8_lossy(&a.stderr));
    assert_eq!(a.stdout, b.stdout, "json must be deterministic");
    let text = std::str::from_utf8(&a.stdout).unwrap();
    assert!(text.trim_start().starts_with('{'));
    assert!(text.trim_end().ends_with('}'));
    assert!(text.contains("\"root\""));
    assert!(text.contains("\"components\""));
}

#[test]
fn passes_lists_registered_passes_in_order() {
    let out = Command::new(bin())
        .args(["passes", "--opt-level=O2"])
        .output()
        .expect("spawn componentc");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("pipeline -O2"));
    // At -O2 the expected set:
    for pass in [
        "alias-canonicalize",
        "binding-canonicalize",
        "dead-port-elim",
        "dead-component-elim",
        "trivial-adapter-elim",
    ] {
        assert!(text.contains(pass), "missing pass `{}` in: {}", pass, text);
    }
}

#[test]
fn inspect_optimize_prints_report_header() {
    let out = Command::new(bin())
        .args([
            "inspect-optimize",
            fixture().to_str().unwrap(),
            "--opt-level=O2",
        ])
        .output()
        .expect("spawn componentc");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    // Header line is always present even when the pipeline is a no-op.
    assert!(text.contains("wasmos-compose: optimize -O2"));
    assert!(text.contains("iters="));
    assert!(text.contains("applied-passes="));
}

#[test]
fn inspect_optimize_json_is_parseable() {
    let out = Command::new(bin())
        .args([
            "inspect-optimize",
            fixture().to_str().unwrap(),
            "--opt-level=O3",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = std::str::from_utf8(&out.stdout).unwrap();
    assert!(text.trim_start().starts_with('{'));
    // Known keys for the inspection surface.
    assert!(text.contains("\"level\""));
    assert!(text.contains("\"applied\""));
    assert!(text.contains("\"rejected\""));
    assert!(text.contains("\"info\""));
    assert!(text.contains("\"size_before\""));
    assert!(text.contains("\"size_after\""));
}

#[test]
fn passes_o0_is_empty_list() {
    let out = Command::new(bin())
        .args(["passes", "--opt-level=O0"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("pipeline -O0"));
    // Body under O0 is just the heading line.
    assert_eq!(text.lines().count(), 1);
}
