//! End-to-end coverage for `wasmcm inspect --wit`.
//!
//! Runs the `wasmcm` binary against `wasi-p2-rs`'s `dist/` output —
//! specifically the clocks component, whose declared world exercises
//! resource imports (from `wasi:io/poll`), a leaf-op interface
//! (`wasip2:host/primitives`), and two exported interfaces
//! (`wasi:clocks/monotonic-clock`, `wasi:clocks/wall-clock`).
//!
//! Skips cleanly when `wasi-p2-rs/dist/wasi_p2_clocks.component.wasm`
//! is absent (matching the `external_corpus_agrees` posture in
//! `tests/differential`: no CI red for a missing out-of-tree drop).

use std::path::Path;
use std::process::Command;

/// The clocks component shipped by the sibling `wasi-p2-rs` repo. If
/// this file isn't there, the test bows out — this is the same
/// no-CI-red pattern used by the differential-tests corpus sweep.
const CLOCKS_FIXTURE: &str =
    "/Users/zacharywhitley/git/wasi-p2-rs/dist/wasi_p2_clocks.component.wasm";

#[test]
fn wit_output_names_world_and_clock_interfaces() {
    let fixture = Path::new(CLOCKS_FIXTURE);
    if !fixture.exists() {
        eprintln!(
            "skipping wit_output_names_world_and_clock_interfaces: fixture not present at {}",
            fixture.display(),
        );
        return;
    }

    // `cargo run --bin wasmcm --` respects the current workspace and
    // reuses whatever build the parent `cargo test` invocation
    // already produced. That keeps the test cheap on a warm build.
    let output = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--bin", "wasmcm", "--"])
        .arg("inspect")
        .arg("--wit")
        .arg(fixture)
        .output()
        .expect("cargo run --bin wasmcm should launch");

    assert!(
        output.status.success(),
        "wasmcm inspect --wit exited with {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );

    let stdout = String::from_utf8(output.stdout).expect("stdout is utf-8");

    // World header. `world_name_from_path` derives "clocks" from
    // wasi_p2_clocks.component.wasm.
    assert!(
        stdout.contains("world clocks"),
        "expected `world clocks` in output; got:\n{stdout}"
    );

    // Both clock interfaces should appear somewhere as top-level
    // export references. The exact wrapping syntax may evolve, so
    // we only check for the qualified interface names.
    for expected in ["monotonic-clock", "wall-clock"] {
        assert!(
            stdout.contains(expected),
            "expected `{expected}` in output; got:\n{stdout}"
        );
    }

    // Sanity: the output must at minimum look like a WIT document
    // (starts with a `package` header).
    assert!(
        stdout.trim_start().starts_with("package "),
        "output should begin with a WIT `package` header; got:\n{stdout}"
    );
}
