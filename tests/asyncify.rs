//! Integration tests for the `--async-fallback=asyncify` surface (PR 3).
//!
//! Two rings:
//!
//! - **Shape tests** (always compiled) verify emit-time invariants:
//!   the JS_ASYNCIFY_DRIVER string inlines iff `AsyncFallback::Asyncify`
//!   is set AND `--async-imports` is non-empty, the `AsyncFallback::None`
//!   default preserves byte-identical output (snapshot invariant), and
//!   the JSPI-first precedence in `_selectSuspensionBackend` is
//!   textually locked (JSPI branch appears before the Asyncify branch).
//!
//! - **Round-trip test** (`--features asyncify`, node on PATH) exercises
//!   the end-to-end path: transpile with Asyncify, spawn Node with the
//!   `delete WebAssembly.Suspending / .promising` trick, invoke the
//!   exported `call` and confirm the wasm frame round-trips the async
//!   JS import via the driver. Simulates a non-JSPI host on real Node.
//!
//! Skips cleanly (with a printed reason) if the host lacks Node or
//! the reused fixture (`tests/fixtures/wasm/99-jspi-async-import.wasm`)
//! is missing, matching tests/jspi.rs discipline.

use std::path::PathBuf;
use std::process::Command;

use wit_js_bindgen::{
    asyncify_allowlist_for_test, generate_with_options, load_wit, select_world,
    transpile_component_with_options, AsyncFallback, AsyncImports, EmitOptions, Role,
};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fixture_wasm_bytes() -> Vec<u8> {
    let path = manifest_dir().join("tests/fixtures/wasm/99-jspi-async-import.wasm");
    std::fs::read(&path).expect("read 99-jspi-async-import.wasm")
}

/// Consumer-role emit — does NOT invoke the wasm-opt transform, so
/// shape tests can run under both feature-on and feature-off builds.
/// Uses the tiny WIT companion to the 99 fixture.
fn emit_consumer(fallback: AsyncFallback, specs: &[&str]) -> String {
    let wit = manifest_dir().join("tests/jspi/jspi.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load");
    let world = select_world(&resolve, &worlds, Some("jspi-demo")).expect("select");
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(specs.iter().copied()).unwrap(),
        async_fallback: fallback,
        ..EmitOptions::default()
    };
    generate_with_options(&resolve, world, Role::Consumer, opts)
        .expect("generate")
        .js
}

/// Transpile-role emit — invokes the wasm-opt transform under the
/// `asyncify` feature. Used only by the round-trip test.
#[cfg(feature = "asyncify")]
fn transpile(fallback: AsyncFallback, specs: &[&str]) -> String {
    let bytes = fixture_wasm_bytes();
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(specs.iter().copied()).unwrap(),
        async_fallback: fallback,
        ..EmitOptions::default()
    };
    transpile_component_with_options(&bytes, opts).expect("transpile")
}

// ── Shape tests (always compiled) ────────────────────────────────────

#[test]
fn asyncify_driver_inlined_when_fallback_asyncify() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains("_SUSPENSION_BACKENDS.asyncify = "),
        "expected JS_ASYNCIFY_DRIVER to be inlined under --async-fallback=asyncify"
    );
    // The registry's JSPI backend still appears (it's inline unconditionally
    // when --async-imports is non-empty), and the JSPI precedence is
    // preserved.
    assert!(
        js.contains("_SUSPENSION_BACKENDS.jspi"),
        "JSPI backend must still be present alongside Asyncify"
    );
}

#[test]
#[allow(non_snake_case)] fn asyncify_driver_NOT_inlined_when_fallback_none() {
    let js = emit_consumer(AsyncFallback::None, &["async-double"]);
    assert!(
        !js.contains("_SUSPENSION_BACKENDS.asyncify = "),
        "Asyncify driver must NOT be inlined under the default None fallback"
    );
    // JSPI backend is still there — the runtime seam is unconditional.
    assert!(js.contains("_SUSPENSION_BACKENDS.jspi"));
}

#[test]
#[allow(non_snake_case)] fn asyncify_driver_NOT_inlined_when_async_imports_empty() {
    // Even with AsyncFallback::Asyncify, the driver only inlines when
    // --async-imports is non-empty. Empty spec → no async wrapping →
    // no reason to bundle either the registry or the driver.
    let js = emit_consumer(AsyncFallback::Asyncify, &[]);
    assert!(
        !js.contains("_SUSPENSION_BACKENDS.asyncify = "),
        "Asyncify driver must NOT be inlined when --async-imports is empty"
    );
    // Snapshot invariant: no registry at all when async_imports is empty.
    assert!(
        !js.contains("_SUSPENSION_BACKENDS"),
        "suspension registry must NOT be inlined when --async-imports is empty"
    );
}

#[test]
fn jspi_precedence_locked_textually_before_asyncify() {
    // The JSPI-first precedence is load-bearing (per Phase B §6.1);
    // any refactor that alphabetises the backend registry or flips
    // iteration order breaks the fast path. Grep the emitted selector
    // and assert the JSPI branch appears BEFORE the Asyncify branch
    // in source order.
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    let jspi_pos = js.find("_SUSPENSION_BACKENDS.jspi\n")
        .or_else(|| js.find("_SUSPENSION_BACKENDS.jspi "))
        .expect("expected _SUSPENSION_BACKENDS.jspi reference in emitted output");
    let asyncify_pos = js
        .find("_SUSPENSION_BACKENDS.asyncify")
        .expect("expected _SUSPENSION_BACKENDS.asyncify reference in emitted output");
    assert!(
        jspi_pos < asyncify_pos,
        "JSPI backend must appear textually before Asyncify — precedence lock"
    );
}

#[test]
fn dispatch_site_uses_suspend_primitive() {
    // The wrap-site emission is unchanged from PR 1 — Asyncify's
    // integration is purely at the backend-registration layer. Verify
    // the dispatch site still emits `_suspend(async (...args) => ...)`
    // and does NOT accidentally hard-code `new WebAssembly.Suspending`
    // (which would bypass the Asyncify backend entirely).
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains(r#"_wasmImports["$root"]["async-double"] = _suspend(async (...args) => {"#),
        "dispatch site must route through _suspend primitive"
    );
}

// ── Walk-correctness #3 allow-list shape tests (always compiled) ────
//
// These live in the same file as the PR 3d shape tests so a single
// `cargo test --test asyncify` (feature-off) exercises the whole
// allow-list-derivation surface. The round-trip test below is
// feature-gated because it needs wasm-opt on PATH.

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = manifest_dir().join("tests/fixtures/wasm").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn asyncify_allowlist_unions_over_activations() {
    // A2-multi-inst-nested-async.wasm: nested $inner instantiated
    // twice at root — one activation reaches
    // `("local:demo/log-sync", "log")`, the other reaches
    // `("$root", "log-async")`. With --async-imports=log-async the
    // freestanding-form matcher hits `($root, "log-async")` only via
    // the second activation.
    //
    // Pre-Step-7 the walker returned a single candidate (the first-
    // sorted activation) and the second surface was silently dropped
    // — the wire `host.log` was NOT in the allow-list.
    //
    // Post-Step-7 the walker returns the union and the matcher tests
    // every candidate; `host.log` is opted in.
    let bytes = fixture_bytes("A2-multi-inst-nested-async.wasm");
    let allowlist = asyncify_allowlist_for_test(&bytes, &["log-async"])
        .expect("derive A2 allow-list");
    assert!(
        allowlist.iter().any(|s| s == "host.log"),
        "expected `host.log` in the async allow-list for A2 \
         (union over activations must pick up `$root.log-async`); \
         got: {allowlist:?}",
    );
}

#[test]
fn asyncify_allowlist_empty_on_A1_when_matcher_has_no_hits() {
    // A1-multi-inst-nested.wasm: both activations reach sync
    // interface terminals (`local:demo/log-sync`, `local:demo/log-async`).
    // With --async-imports=log-async (world-freestanding grammar)
    // NEITHER activation matches — the matcher looks for a `$root`
    // freestanding named `log-async`, which A1 does not have.
    //
    // Companion to `asyncify_driver_NOT_inlined_when_async_imports_empty`
    // — asserts the union-widen doesn't accidentally match iface
    // namespaces via the freestanding-form spec.
    let bytes = fixture_bytes("A1-multi-inst-nested.wasm");
    let allowlist = asyncify_allowlist_for_test(&bytes, &["log-async"])
        .expect("derive A1 allow-list");
    assert!(
        allowlist.is_empty(),
        "A1 has no `$root`-freestanding `log-async`; matcher must miss \
         both iface activations. got: {allowlist:?}",
    );
}

// ── Round-trip test (feature-gated) ──────────────────────────────────

/// End-to-end: transpile with Asyncify, spawn Node with the JSPI
/// globals deleted, invoke the export, confirm the wasm frame
/// suspended and resumed via the driver.
///
/// Skipped when:
///   * the `asyncify` cargo feature is off (transform can't run)
///   * `node` isn't on PATH
///   * `wasm-opt` couldn't produce the transformed bytes (e.g.
///     Binaryen C++ build failed in the sysroot).
#[cfg(feature = "asyncify")]
#[test]
fn asyncify_round_trip_non_jspi() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };

    let js = transpile(AsyncFallback::Asyncify, &["async-double"]);

    // Sanity: transform actually ran (asyncify_start_unwind appears in
    // one of the base64-embedded modules). If it didn't, the driver
    // can't drive anything.
    // Loose check — we can't decode the base64 blobs at test time
    // cheaply, but the driver bindInstance call site references the
    // asyncify_get_state export by name.
    assert!(
        js.contains("asyncify_get_state"),
        "expected the emitted output to reference asyncify_get_state \
         (Binaryen transform did not run — check --features asyncify \
         and wasm-opt availability)"
    );

    let tmp = std::env::temp_dir().join("wit-js-bindgen-asyncify-roundtrip");
    std::fs::create_dir_all(&tmp).unwrap();
    let mjs = tmp.join("bindings.mjs");
    std::fs::write(&mjs, js).unwrap();

    let driver_path = manifest_dir().join("tests/asyncify/run.mjs");
    if !driver_path.exists() {
        eprintln!("skip: {} missing", driver_path.display());
        return;
    }

    let out = Command::new(&node)
        .arg(&driver_path)
        .arg("--no-jspi")
        .arg(&mjs)
        .output()
        .expect("spawn node");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "asyncify round-trip failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("ASYNCIFY_OK"),
        "expected ASYNCIFY_OK sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

fn which(bin: &str) -> Option<PathBuf> {
    let out = Command::new("sh").arg("-c").arg(format!("command -v {bin}")).output().ok()?;
    if !out.status.success() { return None; }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(PathBuf::from(s)) }
}
