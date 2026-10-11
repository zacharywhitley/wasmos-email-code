// WIT-surface regression check for the compiled component.
//
// Loads the wasm32-wasip2 release artifact (if present) and
// asserts that `wasm-tools component wit` reports the six Vela 2.0
// verbs with the right shape.  This closes the gap between the
// pure-logic schema tests (`src/schema.rs`) and full wasip2 model
// fixtures (which the project doesn't yet have a harness for —
// composed-host crate + model fetch required).
//
// Prerequisites:
//   * `cargo build --target wasm32-wasip2 --release -p vela2-component`
//     has been run (or will be, as part of the test suite).
//   * `wasm-tools` is on PATH.
//
// Behavior when prerequisites are missing: the test prints a
// human-readable skip reason and returns Ok — this keeps native
// `cargo test` green on contributor machines that haven't built
// the wasm artifact.  CI should run the build step first; see
// `scripts/compose-vela2-decide-plan.sh` for the full lane.

use std::process::Command;

const WASM_PATH: &str =
    "../../target/wasm32-wasip2/release/vela2_component.wasm";

const REQUIRED_EXPORTS: &[&str] = &[
    "choice: func(",
    "noul: func(",
    "set: func(",
    "score: func(",
    "span: func(",
    "batch: func(",
    // Types each verb's signature pulls in — these catch
    // regressions where a verb was renamed but the record
    // alongside got stale.
    "record vela2-choice-result",
    "record vela2-set-result",
    "record vela2-score-result",
    "record vela2-span",
    "record vela2-batch-question",
    "variant vela2-batch-answer",
    "enum vela2-question-kind",
];

fn resolve_wasm_path() -> Option<String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let p = std::path::Path::new(&manifest).join(WASM_PATH);
    if p.exists() { Some(p.to_string_lossy().into_owned()) } else { None }
}

fn have_wasm_tools() -> bool {
    Command::new("wasm-tools").arg("--version").output()
        .map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn component_wit_exports_all_six_verbs() {
    let Some(wasm) = resolve_wasm_path() else {
        eprintln!(
            "skip: {} not built — run `cargo build --target \
             wasm32-wasip2 --release -p vela2-component` first",
            WASM_PATH);
        return;
    };
    if !have_wasm_tools() {
        eprintln!("skip: `wasm-tools` not found on PATH");
        return;
    }
    let out = Command::new("wasm-tools")
        .args(["component", "wit", &wasm])
        .output()
        .expect("wasm-tools component wit should execute");
    assert!(out.status.success(),
        "wasm-tools component wit exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr));
    let wit = String::from_utf8_lossy(&out.stdout).into_owned();

    let mut missing: Vec<&&str> = Vec::new();
    for needle in REQUIRED_EXPORTS {
        if !wit.contains(needle) {
            missing.push(needle);
        }
    }
    assert!(missing.is_empty(),
        "compiled component is missing WIT surface:\n{:#?}\n\nfull WIT:\n{}",
        missing, wit);
}

#[test]
fn component_wit_exports_tegmentum_vela2_decide_world() {
    let Some(wasm) = resolve_wasm_path() else {
        eprintln!("skip: {} not built", WASM_PATH);
        return;
    };
    if !have_wasm_tools() { eprintln!("skip: wasm-tools not on PATH"); return; }
    let out = Command::new("wasm-tools")
        .args(["component", "wit", &wasm])
        .output().expect("wasm-tools component wit");
    assert!(out.status.success());
    let wit = String::from_utf8_lossy(&out.stdout);
    assert!(wit.contains("export tegmentum:ai/vela2-decide"),
        "component must export tegmentum:ai/vela2-decide world; got:\n{}", wit);
}
