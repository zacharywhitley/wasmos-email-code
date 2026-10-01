//! Snapshot-style tests for the `component::walker` module.
//!
//! Verifies the walker's byte-tree counts against ground-truth
//! `wasm-tools print --skeleton` numbers recorded in the Phase 2a
//! doc (§2.1 of
//! `docs/wasmcm-interpreter-replacement-option-e-phase2a.md`).
//!
//! # Fixture strategy
//!
//! The `wasi-nn-ort-smoke.adopt.wasm` fixture is ~15 MB — too
//! large to commit into wit-js-bindgen's test corpus alongside the
//! ~400 byte WIT snapshots. Instead the test looks the fixture up
//! at build-time-known paths in the sibling cognition checkout:
//!
//! 1. `WIT_JS_BINDGEN_ADOPT_DIR` env var override (a directory
//!    holding `.adopt.wasm` files).
//! 2. `~/git/cognition/web/public/adopt/` — the deployed adopt
//!    artefact directory.
//! 3. `~/git/cognition/target/wasm32-wasip1/release/` — the
//!    `cargo build` output cognition's compose-adopt script
//!    consumes.
//!
//! If none of the probe paths yields the fixture, the test is
//! skipped with a `println!` diagnostic (not treated as failure).
//! Rebuilding the fixture in CI is a cognition-side concern; the
//! wit-js-bindgen unit-test loop should not depend on cognition's
//! full compose pipeline.

use std::path::{Path, PathBuf};

use wit_js_bindgen::walk_component;

fn find_fixture(name: &str) -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("WIT_JS_BINDGEN_ADOPT_DIR") {
        let p = PathBuf::from(dir).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    let home = std::env::var("HOME").ok()?;
    let probes = [
        PathBuf::from(&home)
            .join("git/cognition/web/public/adopt")
            .join(name),
        PathBuf::from(&home)
            .join("git/cognition/target/wasm32-wasip1/release")
            .join(name),
    ];
    probes.into_iter().find(|p| p.is_file())
}

fn walk_or_skip(fixture: &str) -> Option<wit_js_bindgen::ComponentTree> {
    let Some(path) = find_fixture(fixture) else {
        println!(
            "skipping: fixture `{fixture}` not found. Set WIT_JS_BINDGEN_ADOPT_DIR or \
             build cognition's adopt pipeline to populate \
             ~/git/cognition/{{web/public/adopt,target/wasm32-wasip1/release}}/{fixture}"
        );
        return None;
    };
    Some(walk_from(&path))
}

fn walk_from(path: &Path) -> wit_js_bindgen::ComponentTree {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    walk_component(&bytes).unwrap_or_else(|e| panic!("walk {}: {e}", path.display()))
}

/// Ground-truth counts for the smoke fixture, per Phase 2a doc
/// §2.1 (2026-08-13 measurement via `wasm-tools print --skeleton`).
///
/// These are the counts a full cross-check against wasm-tools
/// produces; if this test starts failing after a fixture rebuild,
/// re-record the numbers by running:
///
///     wasm-tools print --skeleton <fixture>.adopt.wasm | \
///       grep -c '(core module '
///
/// (and the analogous greps for instances / imports / exports)
/// before touching the walker code.
#[test]
fn smoke_adopt_wasi_nn_ort() {
    let Some(tree) = walk_or_skip("wasi-nn-ort-smoke.adopt.wasm") else {
        return;
    };
    assert_eq!(
        tree.core_modules.len(),
        27,
        "core module count vs Phase 2a §2.1 ground truth"
    );
    assert_eq!(
        tree.core_instances.len(),
        107,
        "core instance count vs Phase 2a §2.1 ground truth"
    );
    assert_eq!(
        tree.top_level_import_count(),
        3,
        "top-level component imports vs Phase 2a §2.1 ground truth"
    );
    assert_eq!(
        tree.top_level_export_count(),
        2,
        "top-level component exports vs Phase 2a §2.1 ground truth"
    );

    // The three top-level imports the smoke fixture declares.
    // Order + names come directly from the fixture's WIT world;
    // this pins the expected shape so a Phase 2c emitter has a
    // stable target.
    let names: Vec<&str> = tree
        .imports
        .iter()
        .filter(|i| i.component_path.is_empty())
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "browser:webgpu/types@0.9.0",
            "browser:webgpu/gpu@0.9.0",
            "wasip2:host/primitives@0.1.0",
        ],
        "top-level import names vs Phase 2a §2.1"
    );

    let export_names: Vec<&str> = tree
        .exports
        .iter()
        .filter(|e| e.component_path.is_empty())
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(
        export_names,
        vec![
            "tegmentum:wasi-nn-ort-mobilenet-smoke/tester",
            "wasi:cli/run@0.2.3",
        ],
        "top-level export names vs Phase 2a §2.1"
    );
}

/// Regression guard on the ORT lane's real workload — cognition's
/// `inflect.adopt.wasm`. Counts recorded here on 2026-08-13 via
/// `wasm-tools print --skeleton inflect.adopt.wasm` and the
/// walker's own inspect output — see the Phase 2b commit message
/// for provenance. The test only asserts counts (not the full
/// tree) so a benign fixture rebuild does not cascade.
#[test]
fn inflect_adopt() {
    let Some(tree) = walk_or_skip("inflect.adopt.wasm") else {
        return;
    };
    assert_eq!(tree.core_modules.len(), 25, "core modules");
    assert_eq!(tree.core_instances.len(), 98, "core instances");
    assert_eq!(tree.top_level_import_count(), 7, "top-level imports");
    assert_eq!(tree.top_level_export_count(), 1, "top-level exports");
}

/// Walking a truncated buffer must produce a clean typed error,
/// not a panic. Guards against the walker's byte-range checks
/// silently accepting a corrupt input.
#[test]
fn rejects_too_short_input() {
    let err = walk_component(&[0, 1, 2]).expect_err("expected TooShort");
    let msg = err.to_string();
    assert!(
        msg.contains("preamble is 8 bytes"),
        "unexpected error: {msg}"
    );
}

/// Walking a plain core module (not a component) must produce
/// a `NotAComponent` error. Guards against callers who accidentally
/// hand the CLI a `.wasm` core module rather than a composed one.
#[test]
fn rejects_core_module() {
    // Minimal core-module preamble: `\0asm` + version 1.
    let bytes = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    let err = walk_component(&bytes).expect_err("expected NotAComponent");
    let msg = err.to_string();
    assert!(
        msg.contains("does not identify a WebAssembly component"),
        "unexpected error: {msg}"
    );
}
