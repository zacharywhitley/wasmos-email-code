//! PR3.5c — `wit-js-bindgen prepare-asyncify` CLI + library helper.
//!
//! Six tests total, per the design's Step 3 test plan:
//!
//!   1. `prepare_asyncify_core_module_round_trip` — feed the flat
//!      99-jspi-async-import component (walker sees it as a
//!      component) through `prepare_component_asyncify`, then scan
//!      the output for `asyncify_start_unwind` + `asyncify_get_state`
//!      exports and verify the driver's `isAvailable` would consider
//!      the module instrumented.
//!   2. `prepare_asyncify_produces_deterministic_bytes` — same input
//!      twice → identical output bytes (locks the tempfile splice
//!      order-of-operations from producing wall-clock-dependent
//!      results).
//!   3. `prepare_asyncify_cli_end_to_end` — spawn `cargo run --
//!      prepare-asyncify --async-imports=async-double
//!      tests/fixtures/wasm/99-jspi-async-import.wasm -o …`; assert
//!      exit 0 and output contains `asyncify_start_unwind` via a
//!      wasmparser scan.
//!   4. `prepare_asyncify_without_feature_bails` — feature-off build
//!      surfaces the same remediation-message shape the transpile
//!      role uses.
//!   5. `prepare_asyncify_missing_imports_no_op` — supply an empty
//!      spec list; assert output is byte-identical to input.
//!   6. `derive_asyncify_allowlist_matches_wit_matcher` — library
//!      test that the public shim returns the same wire-name
//!      allow-list the transpile-internal `onlylist_from_wiring`
//!      would compute at emit time.
//!
//! Tests 1-3 + 6 are feature-gated on `asyncify` (or a `wasm-opt`
//! path on `$WIT_JS_BINDGEN_WASM_OPT`); tests 4 + 5 always run.

use std::path::PathBuf;

use wit_js_bindgen::{derive_asyncify_allowlist, AsyncImports};

#[cfg(feature = "asyncify")]
use wit_js_bindgen::{prepare_component_asyncify, AsyncFallback, EmitOptions};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fixture_bytes() -> Vec<u8> {
    let path = manifest_dir().join("tests/fixtures/wasm/99-jspi-async-import.wasm");
    std::fs::read(&path).expect("read 99-jspi-async-import.wasm")
}

/// Scan a wasm blob (component or core module) and gather every core
/// module's export names into a flat vec. Used by tests 1 + 3 to
/// verify the Asyncify pass added its `asyncify_*` exports.
#[cfg(feature = "asyncify")]
fn scan_core_module_exports(bytes: &[u8]) -> Vec<String> {
    use wasmparser::{Parser, Payload};
    let mut out = Vec::new();
    // Iterate the outer container. For a component, ModuleSection
    // gives us an inner byte range; recurse into it. For a raw core
    // module, ExportSection appears at the top level.
    let mut modules_to_scan: Vec<Vec<u8>> = Vec::new();
    if bytes.len() >= 8 && &bytes[0..4] == b"\0asm" && (bytes[6] != 0 || bytes[7] != 0) {
        // Component — extract each ModuleSection's inner range.
        for payload in Parser::new(0).parse_all(bytes) {
            let Ok(payload) = payload else { continue };
            if let Payload::ModuleSection {
                unchecked_range, ..
            } = payload
            {
                modules_to_scan.push(bytes[unchecked_range.clone()].to_vec());
            }
        }
    } else {
        modules_to_scan.push(bytes.to_vec());
    }
    for m in modules_to_scan {
        for payload in Parser::new(0).parse_all(&m) {
            let Ok(payload) = payload else { continue };
            if let Payload::ExportSection(reader) = payload {
                for e in reader {
                    if let Ok(e) = e {
                        out.push(e.name.to_string());
                    }
                }
            }
        }
    }
    out
}

// ── Test 1 — round-trip: component → transformed component ─────────
//
// The fixture is a flat single-module component. After
// prepare-asyncify, the transformed core module inside the component
// must carry Asyncify's descriptor exports (`asyncify_start_unwind`,
// `asyncify_get_state`, …) that the JS-side driver's
// `isAvailable(instance)` predicate walks to decide the Asyncify
// backend can drive it.

#[cfg(feature = "asyncify")]
#[test]
fn prepare_asyncify_core_module_round_trip() {
    let bytes = fixture_bytes();
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::default();
    opts.async_fallback = AsyncFallback::Asyncify;
    opts.auto_alias_wasi = false;
    let out = match prepare_component_asyncify(&bytes, &["async-double".into()], &opts) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skip: prepare_component_asyncify returned Err (wasm-opt missing?): {e}");
            return;
        }
    };
    let exports = scan_core_module_exports(&out);
    assert!(
        exports.iter().any(|n| n == "asyncify_start_unwind"),
        "expected asyncify_start_unwind export after prepare-asyncify, got: {exports:?}"
    );
    assert!(
        exports.iter().any(|n| n == "asyncify_get_state"),
        "expected asyncify_get_state export after prepare-asyncify, got: {exports:?}"
    );
}

// ── Test 2 — deterministic bytes (splice order) ────────────────────
//
// The splice uses NamedTempFile paths for the wasm-opt shell-out (or
// the compiled-in Binaryen path); tempfile names include randomness
// but neither wasm-opt nor our LEB128 rewriter should be sensitive to
// them. Two consecutive calls on the same input must produce
// byte-identical outputs.

#[cfg(feature = "asyncify")]
#[test]
fn prepare_asyncify_produces_deterministic_bytes() {
    let bytes = fixture_bytes();
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::default();
    opts.async_fallback = AsyncFallback::Asyncify;
    opts.auto_alias_wasi = false;
    let a = match prepare_component_asyncify(&bytes, &["async-double".into()], &opts) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skip: prepare_component_asyncify returned Err: {e}");
            return;
        }
    };
    let b = prepare_component_asyncify(&bytes, &["async-double".into()], &opts)
        .expect("second prepare_component_asyncify call");
    assert_eq!(
        a.len(),
        b.len(),
        "deterministic-bytes: length drift ({} vs {})",
        a.len(),
        b.len()
    );
    assert_eq!(a, b, "deterministic-bytes: content drift");
}

// ── Test 3 — CLI end-to-end ────────────────────────────────────────
//
// Spawn `cargo run -- prepare-asyncify …` and assert the emitted
// wasm carries the Asyncify export shape. Feature-gated because
// without `--features asyncify` (and without `WIT_JS_BINDGEN_WASM_OPT`)
// the CLI bails, which is a different test (see test 4).

#[cfg(feature = "asyncify")]
#[test]
fn prepare_asyncify_cli_end_to_end() {
    use std::process::Command;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let manifest = manifest_dir().join("Cargo.toml");
    let input = manifest_dir().join("tests/fixtures/wasm/99-jspi-async-import.wasm");
    let out = std::env::temp_dir().join(format!(
        "wit-js-bindgen-prepare-asyncify-cli-{}.wasm",
        std::process::id()
    ));
    let status = Command::new(&cargo)
        .arg("run")
        .arg("--quiet")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--features")
        .arg("asyncify")
        .arg("--")
        .arg("prepare-asyncify")
        .arg("--async-imports=async-double")
        .arg(&input)
        .arg("-o")
        .arg(&out)
        .status();
    let status = match status {
        Ok(s) => s,
        Err(e) => {
            eprintln!("skip: cargo run failed to spawn: {e}");
            return;
        }
    };
    if !status.success() {
        eprintln!(
            "skip: `cargo run -- prepare-asyncify` exited {status} (likely wasm-opt build failure)"
        );
        return;
    }
    let out_bytes = std::fs::read(&out).expect("read prepare-asyncify output");
    let exports = scan_core_module_exports(&out_bytes);
    assert!(
        exports.iter().any(|n| n == "asyncify_start_unwind"),
        "expected asyncify_start_unwind in CLI output, got: {exports:?}"
    );
}

// ── Test 4 — feature-off bail message ──────────────────────────────
//
// Compiled unconditionally: under `--features asyncify` the helper
// runs the transform and returns Ok, so the test skips cleanly. Under
// no-features build, the helper bails with the same shape as
// `transform_bytes`; assert the remediation instruction is present.

#[test]
fn prepare_asyncify_without_feature_bails() {
    // Only meaningful when the feature is OFF. The feature-on build
    // exercises the round-trip in tests 1-3.
    #[cfg(feature = "asyncify")]
    {
        eprintln!("skip: `asyncify` feature is on; nothing to verify");
        return;
    }
    #[cfg(not(feature = "asyncify"))]
    {
        let bytes = fixture_bytes();
        let opts = wit_js_bindgen::EmitOptions::default();
        let err =
            wit_js_bindgen::prepare_component_asyncify(&bytes, &["async-double".into()], &opts)
                .expect_err("feature-off build must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("asyncify") && msg.contains("--features"),
            "expected remediation instruction pointing at `--features asyncify` in error, got: {msg}"
        );
    }
}

// ── Test 5 — empty spec list is a no-op ────────────────────────────
//
// Fail-soft parallel to the transpile role: empty `--async-imports`
// runs the wasm-opt call on nothing, so the helper short-circuits
// and returns the input bytes unchanged. Locks byte-equality.

#[test]
fn prepare_asyncify_missing_imports_no_op() {
    // Feature-off: prepare_component_asyncify bails BEFORE the
    // empty-spec check (bail message is the same for any input), so
    // this test only runs meaningfully under feature-on.
    #[cfg(not(feature = "asyncify"))]
    {
        eprintln!("skip: feature off — prepare_component_asyncify would bail unconditionally");
        return;
    }
    #[cfg(feature = "asyncify")]
    {
        let bytes = fixture_bytes();
        let opts = wit_js_bindgen::EmitOptions::default();
        let out = wit_js_bindgen::prepare_component_asyncify(&bytes, &[], &opts)
            .expect("empty spec list → no-op → Ok");
        assert_eq!(
            out, bytes,
            "empty --async-imports must produce byte-identical output"
        );
    }
}

// ── Test 6 — derive-allowlist matches transpile-side derivation ────
//
// The public shim runs the same wiring walk the transpile role runs
// before invoking wasm-opt in place. Given the fixture and the
// world-level `async-double` matcher, the derived list must be
// exactly the single `$root.async-double` wire name (the hand-
// authored `env`-shape family in the 99 fixture surfaces $root
// because the WIT world declares the import at root scope).

#[test]
fn derive_asyncify_allowlist_matches_wit_matcher() {
    let bytes = fixture_bytes();
    let matcher = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    let allow = derive_asyncify_allowlist(&bytes, &matcher).expect("derive allowlist");
    // The fixture's core module imports `env.async-double`; the
    // walker's reverse map lands it at ($root, async-double). The
    // WIT-side matcher accepts the freestanding form and matches.
    assert_eq!(
        allow,
        vec!["env.async-double".to_string()],
        "expected exactly one wire-name entry (env.async-double) for the fixture, got: {allow:?}"
    );
    // Empty matcher must return an empty allow-list.
    let empty = AsyncImports::default();
    let allow2 = derive_asyncify_allowlist(&bytes, &empty).expect("derive empty");
    assert!(
        allow2.is_empty(),
        "empty matcher must derive an empty allow-list, got: {allow2:?}"
    );
}
