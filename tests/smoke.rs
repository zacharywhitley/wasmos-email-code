//! Smoke test: build the CLI (via cargo), point it at a small demo component,
//! assert the exit code and stdout match what `run` returned.

use std::process::Command;

fn cli_path() -> std::path::PathBuf {
    // `cargo test` sets CARGO_BIN_EXE_<name> for each binary in this package.
    env!("CARGO_BIN_EXE_wasmtime-cli").into()
}

#[test]
fn cli_runs_hello_component_and_propagates_exit_code() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");
    assert!(component.exists(), "missing {}", component.display());

    let out = Command::new(cli_path())
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("run() -> u32 = 7"),
        "unexpected stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(out.status.code(), Some(7), "exit code wrong: stderr={stderr:?}");
}

#[test]
fn cli_list_exports_reports_run() {
    let component = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("hello.wat");

    let out = Command::new(cli_path())
        .arg("--list-exports")
        .arg(&component)
        .output()
        .expect("spawn cli");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "cli failed: stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("- run"), "expected `run` export listed, got: {stdout}");
}
