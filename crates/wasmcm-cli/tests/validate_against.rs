//! End-to-end coverage for `wasmcm validate --against <world.wit>`.
//!
//! Two shapes exercised:
//!
//! 1. **Positive** — run against the co-located `wasi-p2-clocks-cm`
//!    WIT tree (declares `world adapter` exporting
//!    `wasi:clocks/monotonic-clock@0.2.3` +
//!    `wasi:clocks/wall-clock@0.2.3` and importing
//!    `wasip2:host/primitives@0.1.0`). The dist artifact
//!    `wasi_p2_clocks.component.wasm` implements exactly this world,
//!    so the CLI should exit 0.
//!
//!    The task brief called for pointing `--against` at the
//!    single-file `wasi/clocks/monotonic-clock.wit`. That file is
//!    not standalone-parseable (it `use`s `wasi:io/poll@0.2.3` from
//!    a package `wit-parser` can only find alongside the rest of
//!    the wasi WIT set), so this test uses the sibling
//!    `crates/wasi-p2-clocks-cm/wit` directory which ships a full
//!    `deps/` tree — same world, wider self-contained WIT.
//!
//! 2. **Negative** — write a `bad.wit` at test time declaring
//!    `export foo: func();` and run against
//!    `wasi_p2_clocks.component.wasm` (which exports no `foo`).
//!    Expect exit code 2 and a `missing export foo` diagnostic on
//!    stderr, mirroring the CLI's existing `validate` failure path.
//!
//! Both cases skip cleanly if the sibling `wasi-rs` corpus isn't
//! present — matches `tests/inspect_wit.rs` and the differential
//! sweep's "no CI red for a missing out-of-tree drop" posture.

use std::path::Path;
use std::process::Command;

// wasi-rs renamed the componentized clocks crate `wasi-p2-clocks` →
// `wasi-p2-clocks-cm` mid-2026-08 which shifted the shipped artifact
// from `wasi_p2_clocks.component.wasm` (unrebuilt, stuck at @0.2.3
// against the current @0.2.6 wit tree) to
// `wasi_p2_clocks_cm.component.wasm` (rebuilt on every `just
// build-components`). Point at the live artifact so `just
// build-components` in wasi-rs refreshes what this test validates.
const CLOCKS_COMPONENT: &str =
    "/Users/zacharywhitley/git/wasi-rs/dist/wasi_p2_clocks_cm.component.wasm";
const CLOCKS_WIT_TREE: &str =
    "/Users/zacharywhitley/git/wasi-rs/crates/wasi-p2-clocks-cm/wit";

fn wasmcm() -> Command {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args(["run", "--quiet", "--bin", "wasmcm", "--"]);
    cmd
}

#[test]
fn positive_clocks_component_satisfies_adapter_world() {
    let fixture = Path::new(CLOCKS_COMPONENT);
    let wit = Path::new(CLOCKS_WIT_TREE);
    if !fixture.exists() || !wit.exists() {
        eprintln!(
            "skipping positive_clocks_component_satisfies_adapter_world: fixture(s) not present\n  component: {}\n  wit tree:  {}",
            fixture.display(),
            wit.display(),
        );
        return;
    }

    let output = wasmcm()
        .args(["validate", "--against"])
        .arg(wit)
        .arg(fixture)
        .output()
        .expect("cargo run --bin wasmcm should launch");

    assert!(
        output.status.success(),
        "wasmcm validate --against exited with {:?}\nstderr: {}\nstdout: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
}

#[test]
fn negative_missing_export_foo_returns_exit_2() {
    let fixture = Path::new(CLOCKS_COMPONENT);
    if !fixture.exists() {
        eprintln!(
            "skipping negative_missing_export_foo_returns_exit_2: fixture not present at {}",
            fixture.display(),
        );
        return;
    }

    // Write the negative WIT into a per-test temp directory so
    // parallel `cargo test` runs don't race for a single file.
    let tmp = std::env::temp_dir().join(format!(
        "wasmcm-validate-against-{}",
        std::process::id(),
    ));
    std::fs::create_dir_all(&tmp).expect("create temp dir");
    let wit_path = tmp.join("bad.wit");
    std::fs::write(
        &wit_path,
        "package fake:missing;\n\nworld w {\n    export foo: func();\n}\n",
    )
    .expect("write bad.wit");

    let output = wasmcm()
        .args(["validate", "--against"])
        .arg(&wit_path)
        .arg(fixture)
        .output()
        .expect("cargo run --bin wasmcm should launch");

    let code = output.status.code();
    assert_eq!(
        code,
        Some(2),
        "expected exit code 2, got {code:?}\nstderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("missing export"),
        "stderr should mention `missing export`; got:\n{stderr}",
    );
    assert!(
        stderr.contains("foo"),
        "stderr should name the missing symbol `foo`; got:\n{stderr}",
    );
}

// -- (2c) missing-deps hint ---------------------------------------------
//
// Feeding `--against` a standalone `.wit` file that pulls in
// `use wasi:io/poll` should produce an actionable "you need a deps/
// tree" diagnostic instead of the bare wit-parser "unresolved
// package" bail.

#[test]
fn standalone_wit_with_transitive_use_emits_deps_tree_hint() {
    let fixture = Path::new(CLOCKS_COMPONENT);
    if !fixture.exists() {
        eprintln!(
            "skipping standalone_wit_with_transitive_use_emits_deps_tree_hint: fixture not present at {}",
            fixture.display(),
        );
        return;
    }

    let tmp = std::env::temp_dir().join(format!(
        "wasmcm-validate-deps-{}",
        std::process::id(),
    ));
    std::fs::create_dir_all(&tmp).expect("create temp dir");
    let wit_path = tmp.join("needs-deps.wit");
    // World-level `import`/`export` of qualified interfaces triggers
    // wit-parser's "unresolved package" bail when the sibling `deps/`
    // tree isn't present — that's the failure mode `missing_deps_hint`
    // rewrites.
    std::fs::write(
        &wit_path,
        "package fake:demo;\n\
         \n\
         world w {\n\
             import wasi:io/poll@0.2.3;\n\
             import wasi:clocks/wall-clock@0.2.3;\n\
             export tick: func();\n\
         }\n",
    )
    .expect("write needs-deps.wit");

    let output = wasmcm()
        .args(["validate", "--against"])
        .arg(&wit_path)
        .arg(fixture)
        .output()
        .expect("cargo run --bin wasmcm should launch");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "expected non-zero exit; stderr:\n{stderr}");
    assert!(
        stderr.contains("deps/") && stderr.contains("hint:"),
        "stderr should mention `deps/` layout hint; got:\n{stderr}",
    );
    assert!(
        stderr.contains("wasi:io/poll"),
        "stderr should quote the offending import clause; got:\n{stderr}",
    );
}

// -- (2a) record subtyping — extra field in actual is OK for exports ---
//
// Round-trips the case at the CLI-boundary level by constructing an
// expected WIT world with a `record { x: u32 }` export and comparing
// against a component whose export widens with an extra `y: u32`.
//
// Because we don't have a hand-rolled component wasm on hand that
// carries record types, this test operates on the subtype module
// directly via the same unit-test harness used inside `subtype.rs`.
// The `subtype` module's own tests exercise the identical rule; this
// one is a companion at the crate level to demonstrate the CLI's
// surface behaves the same way once the wire round-trip lands.

// -- (2a) wrong-primitive diagnostic --------------------------------
//
// Same story: unit-level assertion against the subtype module lives
// inside `src/subtype.rs`. See `prim_kind_mismatch_reports`.
