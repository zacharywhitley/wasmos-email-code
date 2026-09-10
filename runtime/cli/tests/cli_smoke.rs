//! Smoke tests for the `wasmos-runtime` CLI. Invokes the compiled
//! binary via `std::process::Command`; captures stdout + exit code
//! and asserts against them.
//!
//! Fails on the build-artefact path rather than on `cargo run`
//! because these tests are gated on the binary being freshly built —
//! `cargo test -p wasmos-runtime-cli` builds it as a normal part of
//! the test target, so the artefact is guaranteed present.

use std::process::Command;

fn cli_binary() -> std::path::PathBuf {
    // `CARGO_BIN_EXE_<name>` is set by cargo for tests in the same
    // package as the binary — the canonical way to find the built
    // artefact without duplicating cargo's path logic.
    env!("CARGO_BIN_EXE_wasmos-runtime").into()
}

#[test]
fn info_prints_the_adr_38_format() {
    let output = Command::new(cli_binary())
        .arg("info")
        .output()
        .expect("run wasmos-runtime info");
    assert!(output.status.success(), "info exited non-zero: {output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    // ADR §38 markers — the metadata's Display impl produces this
    // exact shape.
    assert!(stdout.contains("WasmOS Runtime"), "{stdout}");
    assert!(stdout.contains("API:"), "{stdout}");
    assert!(stdout.contains("Channel:"), "{stdout}");
    assert!(stdout.contains("Implementation:"), "{stdout}");
    assert!(stdout.contains("Version:"), "{stdout}");
    assert!(stdout.contains("Adapter:"), "{stdout}");
    assert!(stdout.contains("Capabilities:"), "{stdout}");
    // A few specific capabilities that MUST be declared by the
    // built-in LTS adapter.
    assert!(stdout.contains("wasm:component-model"), "{stdout}");
    assert!(stdout.contains("wasi:p2"), "{stdout}");
}

#[test]
fn conform_prints_all_passed_and_exits_zero() {
    let output = Command::new(cli_binary())
        .arg("conform")
        .output()
        .expect("run conform");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "conform exited non-zero: status={}, stdout={stdout}",
        output.status
    );
    // Sanity — the report Display prints Total: N Passed: N.
    assert!(stdout.contains("Total:"), "{stdout}");
    assert!(stdout.contains("Passed:"), "{stdout}");
    // No FAIL / SKIP rows.
    assert!(
        !stdout.contains("FAIL"),
        "unexpected FAIL in conform output:\n{stdout}"
    );
    assert!(
        !stdout.contains("SKIP"),
        "unexpected SKIP in conform output:\n{stdout}"
    );
}

#[test]
fn run_missing_component_reports_error_and_exits_nonzero() {
    let output = Command::new(cli_binary())
        .args(["run", "--component", "/nonexistent-path-for-cli-test"])
        .output()
        .expect("run wasmos-runtime run");
    assert!(
        !output.status.success(),
        "run should exit non-zero on missing file"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to read"),
        "expected read-error message, got: {stderr}"
    );
}

#[test]
fn help_lists_all_subcommands() {
    let output = Command::new(cli_binary())
        .arg("--help")
        .output()
        .expect("run wasmos-runtime --help");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("info"), "{stdout}");
    assert!(stdout.contains("run"), "{stdout}");
    assert!(stdout.contains("conform"), "{stdout}");
}
