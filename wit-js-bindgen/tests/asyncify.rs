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
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(specs.iter().copied()).unwrap();
    opts.async_fallback = fallback;
    generate_with_options(&resolve, world, Role::Consumer, opts)
        .expect("generate")
        .js
}

/// Transpile-role emit — invokes the wasm-opt transform under the
/// `asyncify` feature. Used only by the round-trip test.
#[cfg(feature = "asyncify")]
fn transpile(fallback: AsyncFallback, specs: &[&str]) -> String {
    let bytes = fixture_wasm_bytes();
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(specs.iter().copied()).unwrap();
    opts.async_fallback = fallback;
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
#[allow(non_snake_case)]
fn asyncify_driver_NOT_inlined_when_fallback_none() {
    let js = emit_consumer(AsyncFallback::None, &["async-double"]);
    assert!(
        !js.contains("_SUSPENSION_BACKENDS.asyncify = "),
        "Asyncify driver must NOT be inlined under the default None fallback"
    );
    // JSPI backend is still there — the runtime seam is unconditional.
    assert!(js.contains("_SUSPENSION_BACKENDS.jspi"));
}

#[test]
#[allow(non_snake_case)]
fn asyncify_driver_NOT_inlined_when_async_imports_empty() {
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
    let jspi_pos = js
        .find("_SUSPENSION_BACKENDS.jspi\n")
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
fn dispatch_site_uses_local_driver() {
    // PR3.5a — Consumer wrap sites now route through the per-instance
    // `_driver.suspend(...)` bound inside `instantiate()`, unifying
    // JSPI and Asyncify under a single call shape. Locks that the
    // dispatch site does NOT hard-code `new WebAssembly.Suspending`
    // (which would bypass the Asyncify backend entirely) AND does
    // NOT fall back to the module-scope `_suspend(...)` primitive
    // (which calls `bindInstance(null)` and short-circuits to the
    // lazy-error thunk on any Asyncify-only host).
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains(
            r#"_wasmImports["$root"]["async-double"] = _driver.suspend(async (...args) => {"#
        ),
        "dispatch site must route through the per-instance _driver.suspend()"
    );
}

// ── PR3.5a Consumer-driver shape tests ─────────────────────────────

/// Consumer wrap sites route through `_driver.suspend(` when any
/// import matches the `--async-imports` allow-list, whether the
/// fallback is None (JSPI-only) or Asyncify. Locks the unified
/// call-shape invariant from the design (§Consumer emit).
#[test]
fn consumer_wrap_sites_use_local_driver() {
    for &fb in &[AsyncFallback::None, AsyncFallback::Asyncify] {
        let js = emit_consumer(fb, &["async-double"]);
        assert!(
            js.contains("_driver.suspend("),
            "expected _driver.suspend( in emit under {fb:?}\n{js}"
        );
        // The Consumer-role wrap sites must NOT fall back to the
        // module-scope `_suspend(` primitive — that primitive calls
        // `bindInstance(null)` and short-circuits the Asyncify path.
        assert!(
            !js.contains("_wasmImports[\"$root\"][\"async-double\"] = _suspend("),
            "consumer wrap site must not emit legacy _suspend( under {fb:?}\n{js}"
        );
    }
}

/// The `_driver` binding lives inside `instantiate()` and sequences
/// AFTER `WebAssembly.instantiate(...)`; a `bindInstance(null)` call
/// (as `_suspend`/`_invoke` do at module scope) cannot substitute
/// because Asyncify requires the real instance. Also enforces the
/// design's Risks §1 "exactly one bind per instantiate scope" gate.
#[test]
fn consumer_binds_driver_after_instantiate() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    let instantiate_pos = js
        .find("WebAssembly.instantiate(module, _wasmImports)")
        .expect("expected WebAssembly.instantiate(...) call site");
    let bind_pos = js
        .find("_SUSPENSION_BACKENDS[_backend].bindInstance(_instance,")
        .expect("expected bindInstance(_instance, ...) call");
    assert!(
        instantiate_pos < bind_pos,
        "bindInstance must sequence AFTER WebAssembly.instantiate"
    );
}

/// Risks §1 explicitly calls out the double-bind hazard from PR3's
/// dead block. The refactor must leave exactly one `bindInstance(_instance`
/// occurrence per `instantiate()` scope.
#[test]
fn consumer_binds_driver_exactly_once() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    let occurrences = js.matches("bindInstance(_instance").count();
    assert_eq!(
        occurrences, 1,
        "expected exactly one bindInstance(_instance ...) call in Consumer emit, got {occurrences}\n{js}"
    );
}

/// `SuspensionBackends` is a top-level `export const` when the caller
/// opted into `--async-imports`; it must NOT appear when the flag was
/// empty (else the symbol references `_SUSPENSION_BACKENDS`, which
/// itself is only inlined under `--async-imports`).
#[test]
fn consumer_exposes_suspension_backends_export() {
    let js_on = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js_on.contains("export const SuspensionBackends = Object.freeze("),
        "expected SuspensionBackends export under non-empty --async-imports"
    );
    let js_off = emit_consumer(AsyncFallback::None, &[]);
    assert!(
        !js_off.contains("SuspensionBackends"),
        "SuspensionBackends must NOT appear when --async-imports is empty"
    );
}

/// Consumer emit exposes the per-instance driver as a non-enumerable
/// `_driver` property on `_exports` so `tests/asyncify/run*.mjs` (and
/// advanced hosts) can invoke it directly.
#[test]
fn consumer_exports_driver_property() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains("Object.defineProperty(_exports, \"_driver\","),
        "expected _driver to be defined on _exports as a non-enumerable property"
    );
}

/// PR3.5a Fix B — the Consumer `_driver.invoke(...)` non-JSPI branch
/// must forward `arguments` as the SECOND parameter to
/// `_implDriver.invoke`, not chain `.apply(null, arguments)` off its
/// return value. `_implDriver.invoke(exportFn, args)` is `async` and
/// returns a Promise; calling `.apply` on the Promise throws
/// `TypeError: (intermediate value).apply is not a function` at the
/// first non-JSPI wasm→JS boundary. See src/marshal.rs `JS_ASYNCIFY_DRIVER`.
#[test]
fn consumer_driver_invoke_passes_arguments_as_second_arg() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains("_implDriver.invoke(exportFn, arguments)"),
        "expected _driver.invoke non-JSPI branch to forward arguments as the SECOND parameter to _implDriver.invoke(...)\nemit:\n{js}"
    );
    assert!(
        !js.contains("_implDriver.invoke(exportFn).apply"),
        "regression: _implDriver.invoke(exportFn).apply(...) would call .apply on a Promise (TypeError)\nemit:\n{js}"
    );
}

/// The design's loosened first-arg accept-list widens `instantiate()`
/// to take Uint8Array / ArrayBuffer / Response in addition to
/// Module / Promise<Module>. Emitted only under `--async-imports`
/// non-empty; the default (empty) path must stay byte-identical, so
/// verify the widening is scoped.
#[test]
fn consumer_module_bytes_accepted_when_async_imports_supplied() {
    let js_on = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js_on.contains("module instanceof Uint8Array || module instanceof ArrayBuffer"),
        "expected widened accept-list under non-empty --async-imports"
    );
    let js_off = emit_consumer(AsyncFallback::None, &[]);
    assert!(
        !js_off.contains("module instanceof Uint8Array"),
        "widened accept-list must not leak into the empty-async-imports path (snapshot invariant)"
    );
}

// ── Task #16 export auto-wrap shape tests ─────────────────────────
//
// Locks the design's three acceptance criteria for the emit-side
// export auto-wrap (docs/design-async-phase-b-export-autowrap.md):
//
//   (1) Consumer emit wraps `_exports[<name>]` through
//       `_driver.invoke(...)` when `--async-imports` is non-empty
//       AND `async_fallback != None`.
//   (2) transpile emit does the same in `emit_transpile_instantiate`.
//   (3) `AsyncFallback::None` stays byte-invariant — the wrap-open /
//       wrap-close pair must collapse to empty strings, matching
//       the pre-Task-#16 bare-closure shape.

#[test]
fn consumer_exports_are_wrapped_through_driver_invoke() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    // Task #16 fix: `_driver.invoke` is called on the RAW wasm export
    // (`_instance.exports["call"]`), NOT on a JS closure — feeding a
    // closure to `WebAssembly.promising` fails the shape check inside
    // `_driver.invoke`, which then returns the closure unwrapped and
    // suspends outside a promising frame → `SuspendError`. The hoisted
    // `const _p_call = _driver.invoke(_instance.exports["call"]);`
    // line is the load-bearing wrap site.
    assert!(
        js.contains(r#"const _p_call = _driver.invoke(_instance.exports["call"]);"#),
        "Consumer export `call` should hoist `_driver.invoke(_instance.exports[\"call\"])`; \
         got emit fragment:\n{}",
        js.lines()
            .filter(|l| l.contains("_driver.invoke") || l.contains("_exports[\"call\"]"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    assert!(
        js.contains(r#"_exports["call"] = async (...args) => {"#),
        "Consumer export `call` closure should be `async (...args) =>` under auto-wrap; \
         got emit fragment:\n{}",
        js.lines()
            .filter(|l| l.contains("_exports[\"call\"]"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// Byte-invariance under `AsyncFallback::None`: the auto-wrap gate
/// stays off even when the caller supplies `--async-imports`, and
/// the emitted shape matches the pre-Task-#16 bare-closure form
/// (`_exports["call"] = (...args) => {...}`, no `_driver.invoke(`
/// prefix). Guards the design's §Scope invariant that JSPI-only
/// fixtures do not drift.
#[test]
fn consumer_jspi_only_mode_stays_byte_identical_at_wrap_site() {
    let js = emit_consumer(AsyncFallback::None, &["async-double"]);
    // Wrap-site is a bare arrow — no `_driver.invoke(` prefix.
    assert!(
        js.contains(r#"_exports["call"] = (...args) => {"#),
        "JSPI-only mode must emit the bare closure (no _driver.invoke wrap); \
         got emit fragment:\n{}",
        js.lines()
            .filter(|l| l.contains("_exports[\"call\"]"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    // Belt-and-braces negative: the wrap prefix must NOT appear on
    // `_exports["call"]` when the classifier is off.
    assert!(
        !js.contains(r#"_exports["call"] = _driver.invoke("#),
        "JSPI-only mode leaked _driver.invoke( wrap into _exports[\"call\"]; \
         AsyncFallback::None must stay byte-identical to the pre-Task-#16 shape"
    );
}

/// Symmetric test for the transpile role — mirrors
/// `consumer_exports_are_wrapped_through_driver_invoke` against the
/// 9X-jspi-dual fixture. Feature-gated because the transpile helper
/// needs the wasm-opt transform (matches
/// `dual_two_blob_layout`).
#[cfg(feature = "asyncify")]
#[test]
fn transpile_exports_are_wrapped_through_driver_invoke() {
    let js = transpile(AsyncFallback::Dual, &["async-double"]);
    assert!(
        js.contains(r#"const _p_call = _driver.invoke(_instance.exports["call"]);"#),
        "transpile export `call` should hoist `_driver.invoke(_instance.exports[\"call\"])`; \
         got emit fragment:\n{}",
        js.lines()
            .filter(|l| l.contains("_driver.invoke") || l.contains("_exports[\"call\"]"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    assert!(
        js.contains(r#"_exports["call"] = async (...args) => {"#),
        "transpile export `call` closure should be `async (...args) =>` under auto-wrap; \
         got emit fragment:\n{}",
        js.lines()
            .filter(|l| l.contains("_exports[\"call\"]"))
            .collect::<Vec<_>>()
            .join("\n"),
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
    let allowlist =
        asyncify_allowlist_for_test(&bytes, &["log-async"]).expect("derive A2 allow-list");
    assert!(
        allowlist.iter().any(|s| s == "host.log"),
        "expected `host.log` in the async allow-list for A2 \
         (union over activations must pick up `$root.log-async`); \
         got: {allowlist:?}",
    );
}

#[test]
#[allow(non_snake_case)] // A1 label matches the fixture filename; keep it grep-able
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
    let allowlist =
        asyncify_allowlist_for_test(&bytes, &["log-async"]).expect("derive A1 allow-list");
    assert!(
        allowlist.is_empty(),
        "A1 has no `$root`-freestanding `log-async`; matcher must miss \
         both iface activations. got: {allowlist:?}",
    );
}

// ── PR3.5d Step 4 — prepare-asyncify banner ──────────────────────────

/// The banner recommends the `prepare-asyncify` CLI and shows the
/// exact `wasm-opt` invocation + derived allow-list. Gated on
/// Consumer/Implementer role + non-empty `--async-imports` + a
/// fallback that needs the transform (Asyncify or Dual — Dual
/// downgrades to Asyncify for these roles at the CLI parser).
#[test]
fn banner_appears_in_consumer_asyncify_emit() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains("--- prepare-asyncify ---"),
        "expected --- prepare-asyncify --- banner in Consumer emit under Asyncify"
    );
    assert!(
        js.contains("wit-js-bindgen prepare-asyncify"),
        "expected the CLI recommendation line in the banner"
    );
    assert!(
        js.contains("wasm-opt --asyncify --pass-arg=asyncify-imports@"),
        "expected the manual wasm-opt fallback line in the banner"
    );
    assert!(
        js.contains("$root.async-double"),
        "expected the derived allow-list to include $root.async-double"
    );
}

/// Snapshot invariant guard: the banner must not appear when the
/// caller did not opt into an Asyncify-shaped build. Fires under
/// `AsyncFallback::None` regardless of whether `--async-imports`
/// was supplied.
#[test]
fn banner_absent_under_none_mode() {
    let js_none_with_imports = emit_consumer(AsyncFallback::None, &["async-double"]);
    assert!(
        !js_none_with_imports.contains("--- prepare-asyncify ---"),
        "banner must NOT appear under AsyncFallback::None (JSPI-only shape)"
    );
    let js_none_empty = emit_consumer(AsyncFallback::None, &[]);
    assert!(
        !js_none_empty.contains("--- prepare-asyncify ---"),
        "banner must NOT appear when --async-imports is empty (snapshot invariant)"
    );
    // Empty async-imports under Asyncify: also no banner (nothing to list).
    let js_asyncify_empty = emit_consumer(AsyncFallback::Asyncify, &[]);
    assert!(
        !js_asyncify_empty.contains("--- prepare-asyncify ---"),
        "banner must NOT appear when --async-imports is empty even under Asyncify"
    );
}

/// The transpile role owns the wasm bytes and runs the transform
/// itself — the caller-facing banner is not applicable and must not
/// leak into transpile output.
#[cfg(feature = "asyncify")]
#[test]
fn banner_absent_in_transpile_emit() {
    let js = transpile(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        !js.contains("--- prepare-asyncify ---"),
        "transpile emit must NOT include the caller-facing prepare-asyncify banner"
    );
}

/// Implementer emit gets the same banner — the createImportBag()
/// caller runs `WebAssembly.instantiate` themselves and needs the
/// same preparation guidance.
#[test]
fn banner_appears_in_implementer_asyncify_emit() {
    let wit = manifest_dir().join("tests/jspi/jspi.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load");
    let world = select_world(&resolve, &worlds, Some("jspi-demo")).expect("select");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    opts.async_fallback = AsyncFallback::Asyncify;
    let js = generate_with_options(&resolve, world, Role::Implementer, opts)
        .expect("generate implementer")
        .js;
    assert!(
        js.contains("--- prepare-asyncify ---"),
        "expected banner in Implementer emit under Asyncify"
    );
    assert!(
        js.contains("Role `implementer`"),
        "expected implementer role tag in the banner"
    );
}

// ── PR3.5d Step 4 — Dual → Asyncify degrade on non-transpile roles ──

/// `--role=consumer --async-fallback=dual` downgrades to Asyncify at
/// the CLI parser layer. The emitter itself only sees
/// `AsyncFallback::Asyncify` under Consumer, so this test locks the
/// EMIT SHAPE that the downgrade routes through — it does NOT spawn
/// the CLI or verify the stderr warning text. The stderr-warning half
/// of the coverage remains an intentional gap; closing it requires a
/// subprocess assertion that spawns the CLI binary (see the follow-up
/// note in the commit that introduced this rename).
#[test]
fn dual_consumer_emit_shape_matches_asyncify_under_dual() {
    // The CLI layer performs the downgrade; the emitter itself sees
    // only `AsyncFallback::Asyncify` under Consumer. We assert the
    // emitter path here (the warner is unit-tested at the shared
    // helper level in src/main.rs). The CLI-level end-to-end
    // assertion is left to a manual smoke test; here we lock the
    // shape at the emitter layer that the downgrade routes through.
    let js_dual = emit_consumer(AsyncFallback::Dual, &["async-double"]);
    // Under the Consumer/Implementer emit path, AsyncFallback::Dual
    // and AsyncFallback::Asyncify produce the same shape (the Dual
    // two-blob emit is a transpile-only capability). The banner
    // appears under both because both `needs_asyncify_transform()`.
    assert!(
        js_dual.contains("--- prepare-asyncify ---"),
        "banner must appear under Consumer + Dual (which degrades to Asyncify)"
    );
    // Consumer emit has no Dual two-blob picker — that machinery is
    // scoped to transpile. Verify the tell-tale idents are absent.
    assert!(
        !js_dual.contains("_module_bytes_0_asyncify"),
        "Consumer emit under Dual must not emit transpile's `_module_bytes_0_asyncify` ident"
    );
    assert!(
        !js_dual.contains("function _selectBlob()"),
        "Consumer emit under Dual must not inline transpile's _selectBlob picker"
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
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {bin}"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

// ── PR3.5d Consumer round-trip (checked-in pre-asyncified fixture) ──

/// End-to-end: emit Consumer bindings for `tests/asyncify/simple.wit`
/// under `AsyncFallback::Asyncify + async_imports=["async-double"]`,
/// then hand a pre-asyncified core module (checked in at
/// `tests/fixtures/wasm/99-jspi-async-import.asyncify.wasm`) to the
/// emitted `instantiate()` via `tests/asyncify/run-consumer.mjs`.
///
/// Skipped cleanly when:
///   * `node` is not on PATH
///   * the pre-asyncified fixture is missing (regenerate via
///     `tests/fixtures/wat/README.md`).
///
/// Not gated on the `asyncify` cargo feature — the Consumer role does
/// NOT call `wasm-opt` (unlike transpile), so no Binaryen is needed
/// at test time. The pre-asyncified fixture is checked in.
#[test]
fn consumer_asyncify_round_trip_no_jspi() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };

    let fixture = manifest_dir().join("tests/fixtures/wasm/99-jspi-async-import.asyncify.wasm");
    if !fixture.exists() {
        eprintln!(
            "skip: pre-asyncified fixture missing at {} (regenerate per tests/fixtures/wat/README.md)",
            fixture.display()
        );
        return;
    }

    // Emit Consumer bindings for the tiny WIT.
    let wit = manifest_dir().join("tests/asyncify/simple.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load simple.wit");
    let world = select_world(&resolve, &worlds, Some("simple")).expect("select simple");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    opts.async_fallback = AsyncFallback::Asyncify;
    let js = generate_with_options(&resolve, world, Role::Consumer, opts)
        .expect("generate consumer")
        .js;

    // Sanity: the banner and the SuspensionBackends export both need
    // to be present for the harness to succeed (banner is just a
    // comment, but its absence would mean an emit regression).
    assert!(
        js.contains("--- prepare-asyncify ---"),
        "banner missing from emit — Consumer round-trip precondition failed"
    );

    let tmp = std::env::temp_dir().join("wit-js-bindgen-consumer-roundtrip");
    std::fs::create_dir_all(&tmp).unwrap();
    let mjs = tmp.join("consumer.mjs");
    std::fs::write(&mjs, js).unwrap();

    let driver_path = manifest_dir().join("tests/asyncify/run-consumer.mjs");
    if !driver_path.exists() {
        eprintln!("skip: {} missing", driver_path.display());
        return;
    }

    let out = Command::new(&node)
        .arg(&driver_path)
        .arg("--no-jspi")
        .arg(&mjs)
        .arg(&fixture)
        .output()
        .expect("spawn node");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "consumer asyncify round-trip failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("ASYNCIFY_OK"),
        "expected ASYNCIFY_OK sentinel:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("OK 42"),
        "expected OK 42:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

// ── PR3.5d Implementer round-trip (checked-in pre-asyncified fixture) ─

/// End-to-end: emit Implementer bindings for `tests/asyncify/simple.wit`
/// under `AsyncFallback::Asyncify + async_imports=["async-double"]`,
/// then instantiate the pre-asyncified core module (checked in at
/// `tests/fixtures/wasm/99-jspi-async-import.asyncify.wasm`) via
/// `tests/asyncify/run-implementer.mjs`.
///
/// The harness drives the Implementer's `createImportBag()` flow
/// externally (unlike Consumer's self-contained `instantiate()`):
///   1. Compile the pre-asyncified core module.
///   2. Build a proxy driver that satisfies the PR3.5b validation gate
///      (`memoryProvider.driver.suspend` typeof "function"). Under JSPI
///      the proxy delegates to `SuspensionBackends.jspi.bindInstance(null)`
///      eagerly; under Asyncify the proxy lazily binds
///      `SuspensionBackends.asyncify.bindInstance(instance, ...)` after
///      instantiation completes.
///   3. Call `createImportBag(impls, { memory, realloc, driver })`.
///   4. `WebAssembly.instantiate` the module with that import bag.
///   5. Route the exported `call` through `driver.invoke(fn, args)` and
///      assert the suspending host import round-tripped its value.
///
/// Skipped cleanly when:
///   * `node` is not on PATH
///   * the pre-asyncified fixture is missing (regenerate per
///     `tests/fixtures/wat/README.md`).
///
/// Not gated on the `asyncify` cargo feature — the Implementer role
/// does NOT call `wasm-opt` (the pre-asyncified fixture is checked in),
/// mirroring the Consumer round-trip discipline directly above.
#[test]
fn implementer_asyncify_round_trip_no_jspi() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };

    let fixture = manifest_dir().join("tests/fixtures/wasm/99-jspi-async-import.asyncify.wasm");
    if !fixture.exists() {
        eprintln!(
            "skip: pre-asyncified fixture missing at {} (regenerate per tests/fixtures/wat/README.md)",
            fixture.display()
        );
        return;
    }

    // Emit Implementer bindings for the tiny WIT.
    let wit = manifest_dir().join("tests/asyncify/simple.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load simple.wit");
    let world = select_world(&resolve, &worlds, Some("simple")).expect("select simple");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    opts.async_fallback = AsyncFallback::Asyncify;
    let js = generate_with_options(&resolve, world, Role::Implementer, opts)
        .expect("generate implementer")
        .js;

    // Sanity: the banner + validation guard + SuspensionBackends export
    // are all preconditions for the harness. Their absence would mean
    // an emit regression that would surface as a confusing runtime
    // failure downstream.
    assert!(
        js.contains("--- prepare-asyncify ---"),
        "banner missing from emit — Implementer round-trip precondition failed"
    );
    assert!(
        js.contains("SuspensionBackends.asyncify.bindInstance"),
        "validation-throw pointer missing — Implementer round-trip precondition failed"
    );

    let tmp = std::env::temp_dir().join("wit-js-bindgen-implementer-roundtrip");
    std::fs::create_dir_all(&tmp).unwrap();
    let mjs = tmp.join("implementer.mjs");
    std::fs::write(&mjs, js).unwrap();

    let driver_path = manifest_dir().join("tests/asyncify/run-implementer.mjs");
    if !driver_path.exists() {
        eprintln!("skip: {} missing", driver_path.display());
        return;
    }

    // Run the harness twice — once with JSPI globals intact (BACKEND
    // jspi + JSPI_OK sentinel), once with them deleted (BACKEND
    // asyncify + ASYNCIFY_OK sentinel). Each arm probes a distinct
    // wrap-site dispatch path.
    let run = |no_jspi: bool| -> (bool, String, String) {
        let mut cmd = Command::new(&node);
        cmd.arg(&driver_path);
        if no_jspi {
            cmd.arg("--no-jspi");
        }
        cmd.arg(&mjs).arg(&fixture);
        let out = cmd.output().expect("spawn node");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    // Asyncify arm — always runs (the pre-asyncified fixture is
    // checked in; JSPI globals are deleted inside the harness).
    let (ok_a, stdout_a, stderr_a) = run(true);
    assert!(
        ok_a,
        "implementer --no-jspi round-trip failed:\nstdout: {stdout_a}\nstderr: {stderr_a}"
    );
    assert!(
        stdout_a.contains("BACKEND asyncify"),
        "expected BACKEND asyncify under --no-jspi:\nstdout: {stdout_a}\nstderr: {stderr_a}"
    );
    assert!(
        stdout_a.contains("ASYNCIFY_OK 42"),
        "expected ASYNCIFY_OK 42 sentinel:\nstdout: {stdout_a}\nstderr: {stderr_a}"
    );
    assert!(
        stdout_a.contains("OK 42"),
        "expected OK 42:\nstdout: {stdout_a}\nstderr: {stderr_a}"
    );

    // JSPI arm — only meaningful on a Node that ships JSPI globals;
    // skip cleanly otherwise so the test still exercises the Asyncify
    // path on older Node builds.
    let jspi_probe = Command::new(&node)
        .arg("-e")
        .arg("process.exit(typeof WebAssembly.Suspending === 'function' && typeof WebAssembly.promising === 'function' ? 0 : 1)")
        .output()
        .expect("probe node for JSPI");
    if !jspi_probe.status.success() {
        eprintln!("skip JSPI arm: this Node lacks WebAssembly.Suspending / promising");
        return;
    }
    let (ok_b, stdout_b, stderr_b) = run(false);
    assert!(
        ok_b,
        "implementer JSPI round-trip failed:\nstdout: {stdout_b}\nstderr: {stderr_b}"
    );
    assert!(
        stdout_b.contains("BACKEND jspi"),
        "expected BACKEND jspi:\nstdout: {stdout_b}\nstderr: {stderr_b}"
    );
    assert!(
        stdout_b.contains("JSPI_OK 42"),
        "expected JSPI_OK 42 sentinel:\nstdout: {stdout_b}\nstderr: {stderr_b}"
    );
    assert!(
        stdout_b.contains("OK 42"),
        "expected OK 42:\nstdout: {stdout_b}\nstderr: {stderr_b}"
    );
}

// ── PR3.5a snapshot fixture ────────────────────────────────────────

/// Emit the tiny `tests/asyncify/simple.wit` WIT under
/// `AsyncFallback::Asyncify + async_imports=["async-double"]` (Consumer
/// role) and compare against the checked-in snapshot at
/// `tests/expected/9X-consumer-jspi-asyncify/`. Locks the full new
/// emit shape end-to-end so any drift on the module-scope registry,
/// driver binding, wrap sites, or `SuspensionBackends` export is
/// caught in one place. BLESS=1 to regenerate.
#[test]
fn consumer_jspi_asyncify_snapshot() {
    let wit = manifest_dir().join("tests/asyncify/simple.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load simple.wit");
    let world = select_world(&resolve, &worlds, Some("simple")).expect("select simple");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    opts.async_fallback = AsyncFallback::Asyncify;
    let out = generate_with_options(&resolve, world, Role::Consumer, opts)
        .expect("generate consumer-jspi-asyncify snapshot");

    let expected_root = manifest_dir().join("tests/expected/9X-consumer-jspi-asyncify");
    let expected_js = expected_root.join(format!("{}.mjs", out.world_name));
    let expected_ts = expected_root.join(format!("{}.d.ts", out.world_name));

    if std::env::var("BLESS").is_ok() {
        std::fs::create_dir_all(&expected_root).unwrap();
        std::fs::write(&expected_js, &out.js).unwrap();
        std::fs::write(&expected_ts, &out.ts).unwrap();
        return;
    }

    let expected_js_s = std::fs::read_to_string(&expected_js)
        .expect("expected 9X-consumer-jspi-asyncify mjs missing (run with BLESS=1)");
    let expected_ts_s = std::fs::read_to_string(&expected_ts)
        .expect("expected 9X-consumer-jspi-asyncify d.ts missing (run with BLESS=1)");
    assert_eq!(out.js, expected_js_s, "consumer-jspi-asyncify js drift");
    assert_eq!(out.ts, expected_ts_s, "consumer-jspi-asyncify d.ts drift");
}

// ── PR 4 — Dual round-trip tests (feature-gated, node-on-PATH) ────────
//
// Two host-shape scenarios per the design's Gap 5a/5c coverage:
//
//   (1) `dual_mode_prefers_jspi_on_jspi_host` — JSPI globals present,
//       loader picks the pristine blob, exports.call runs suspending
//       through `WebAssembly.promising`. Asserts BACKEND jspi + OK 42
//       AND that asyncify_* exports are ABSENT on the compiled
//       instance (locks: pristine-blob-was-compiled, not the
//       transformed one).
//   (2) `dual_mode_falls_back_to_asyncify_on_non_jspi_host` — JSPI
//       globals deleted before import, loader picks the transformed
//       blob, driver pumps the state machine. Asserts BACKEND
//       asyncify + OK 42 AND that asyncify_* exports ARE present
//       (locks: transformed-blob-was-compiled).

/// Transpile a Dual bindings.mjs to a fresh temp file, or `None` if
/// the transpile helper is not compiled in (asyncify feature off).
#[cfg(feature = "asyncify")]
fn write_dual_bindings(subdir: &str) -> Option<PathBuf> {
    let js = transpile(AsyncFallback::Dual, &["async-double"]);
    let tmp = std::env::temp_dir().join(format!("wit-js-bindgen-dual-roundtrip-{subdir}"));
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        eprintln!("skip: cannot mkdir tempdir for dual round-trip: {e}");
        return None;
    }
    let mjs = tmp.join("bindings.mjs");
    if let Err(e) = std::fs::write(&mjs, js) {
        eprintln!("skip: cannot write bindings.mjs: {e}");
        return None;
    }
    Some(mjs)
}

/// End-to-end round trip under a JSPI-capable Node. Verifies the
/// pre-compile picker chose the pristine blob (asyncify_* exports
/// must be absent).
#[cfg(feature = "asyncify")]
#[test]
fn dual_mode_prefers_jspi_on_jspi_host() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    // JSPI must actually be available on the host — else this
    // test degenerates into the Asyncify one. A quick probe: if
    // `node -e 'process.exit(typeof WebAssembly.Suspending === "function" ? 0 : 1)'`
    // returns non-zero, skip.
    let probe = Command::new(&node)
        .arg("-e")
        .arg("process.exit(typeof WebAssembly.Suspending === 'function' && typeof WebAssembly.promising === 'function' ? 0 : 1)")
        .output()
        .expect("probe node for JSPI");
    if !probe.status.success() {
        eprintln!("skip: this Node lacks JSPI globals (WebAssembly.Suspending / promising)");
        return;
    }
    let mjs = match write_dual_bindings("jspi") {
        Some(p) => p,
        None => return,
    };
    let driver = manifest_dir().join("tests/asyncify/run.mjs");
    if !driver.exists() {
        eprintln!("skip: {} missing", driver.display());
        return;
    }
    let out = Command::new(&node)
        .arg(&driver)
        // No --no-jspi: leave the JSPI globals intact.
        .arg(&mjs)
        .output()
        .expect("spawn node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "dual JSPI round-trip failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("BACKEND jspi"),
        "expected BACKEND jspi:\nstdout: {stdout}"
    );
    assert!(
        stdout.contains("OK 42"),
        "expected OK 42:\nstdout: {stdout}"
    );
}

/// End-to-end round trip with JSPI deleted — the emit picks the
/// Asyncify-transformed blob at compile time; the driver pumps the
/// state machine. Verifies the pre-compile picker chose the
/// transformed blob (asyncify_* exports must be present).
#[cfg(feature = "asyncify")]
#[test]
fn dual_mode_falls_back_to_asyncify_on_non_jspi_host() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let mjs = match write_dual_bindings("asyncify") {
        Some(p) => p,
        None => return,
    };
    let driver = manifest_dir().join("tests/asyncify/run.mjs");
    if !driver.exists() {
        eprintln!("skip: {} missing", driver.display());
        return;
    }
    let out = Command::new(&node)
        .arg(&driver)
        .arg("--no-jspi")
        .arg(&mjs)
        .output()
        .expect("spawn node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "dual --no-jspi round-trip failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("BACKEND asyncify"),
        "expected BACKEND asyncify:\nstdout: {stdout}"
    );
    assert!(
        stdout.contains("OK 42"),
        "expected OK 42:\nstdout: {stdout}"
    );
}

// ── PR 4 Step 9 — Dual pre-compile-picker probe (Gap 5c) ─────────────
//
// The Dual emit inlines `_selectBlob()` which runs at module load
// and pins the picked backend into `_preferredBackend` before any
// `WebAssembly.compile`. This test asserts:
//
//   (a) With JSPI globals intact  → picker returns "jspi"
//   (b) With JSPI globals deleted → picker returns "asyncify"
//   (c) Never "none" — the picker's fallthrough is asyncify, and the
//       dual-probe.mjs driver hard-fails if it ever observes "none".
//
// The probe reads `_activeSuspensionBackend` off the value returned
// from `instantiate()`, which is a non-enumerable mirror of
// `_preferredBackend` under Dual (Step 6). No suspending export is
// invoked — this test isolates the pre-compile pick from the
// runtime asyncify driver seam.

#[cfg(feature = "asyncify")]
fn run_dual_probe(no_jspi: bool) -> (bool, String, String) {
    let node = match which("node") {
        Some(p) => p,
        None => return (false, String::new(), "no-node".into()),
    };
    let js = transpile(AsyncFallback::Dual, &["async-double"]);
    let subdir = if no_jspi {
        "probe-no-jspi"
    } else {
        "probe-jspi"
    };
    let tmp = std::env::temp_dir().join(format!("wit-js-bindgen-dual-{subdir}"));
    std::fs::create_dir_all(&tmp).expect("mkdir probe tempdir");
    let mjs = tmp.join("bindings.mjs");
    std::fs::write(&mjs, js).expect("write bindings.mjs");
    let driver = manifest_dir().join("tests/asyncify/dual-probe.mjs");
    assert!(driver.exists(), "missing driver: {}", driver.display());
    let mut cmd = Command::new(&node);
    cmd.arg(&driver);
    if no_jspi {
        cmd.arg("--no-jspi");
    }
    cmd.arg(&mjs);
    let out = cmd.output().expect("spawn node");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[cfg(feature = "asyncify")]
#[test]
fn dual_pre_compile_probe_never_returns_asyncify_without_globals() {
    // Skip cleanly if this host's Node lacks JSPI globals — the (a)
    // arm would then also probe as "asyncify" and the two arms would
    // no longer contrast.
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let jspi_probe = Command::new(&node)
        .arg("-e")
        .arg("process.exit(typeof WebAssembly.Suspending === 'function' && typeof WebAssembly.promising === 'function' ? 0 : 1)")
        .output()
        .expect("probe node for JSPI");
    if !jspi_probe.status.success() {
        eprintln!("skip: this Node lacks JSPI globals — cannot distinguish jspi vs asyncify arms");
        return;
    }

    // (a) JSPI intact → picker returns "jspi".
    let (ok_a, stdout_a, stderr_a) = run_dual_probe(false);
    assert!(
        ok_a,
        "probe-jspi failed:\nstdout: {stdout_a}\nstderr: {stderr_a}"
    );
    assert!(
        stdout_a.contains("PREFERRED jspi"),
        "expected PREFERRED jspi (globals intact):\nstdout: {stdout_a}\nstderr: {stderr_a}"
    );
    assert!(
        !stdout_a.contains("PREFERRED none"),
        "picker must never return 'none':\nstdout: {stdout_a}"
    );

    // (b) JSPI deleted → picker returns "asyncify".
    let (ok_b, stdout_b, stderr_b) = run_dual_probe(true);
    assert!(
        ok_b,
        "probe-no-jspi failed:\nstdout: {stdout_b}\nstderr: {stderr_b}"
    );
    assert!(
        stdout_b.contains("PREFERRED asyncify"),
        "expected PREFERRED asyncify (globals deleted):\nstdout: {stdout_b}\nstderr: {stderr_b}"
    );
    assert!(
        !stdout_b.contains("PREFERRED none"),
        "picker must never return 'none':\nstdout: {stdout_b}"
    );
}

// ── PR 4 Step 10 — Dual invariants (shape tests, feature-gated) ──────
//
// Text-grep assertions against the emitted .mjs — no wasm executed.
// Feature-gated on `asyncify` because the shape tests need the
// wasm-opt-generated second blob to exist (the whole point of Dual
// is a two-blob layout). Matches Step 8's gating discipline: skip
// the whole file when the feature is off rather than maintain a
// separate feature-off harness with a pre-transformed fixture.
//
// Each test locks one Dual-specific invariant so a regression in
// isolation surfaces with a targeted failure rather than a giant
// snapshot diff.

#[cfg(feature = "asyncify")]
#[test]
fn dual_mode_emits_both_module_variants_in_mjs() {
    // Two blob idents must appear, both as `_b64ToU8` initialisers.
    // Their base64 payloads must differ in length — a transformed
    // blob is always strictly larger than its pristine origin, so
    // an accidental "both idents point at the same bytes" regression
    // (e.g. sidecar map keying wrong) shows up as identical lengths.
    let dual = transpile(AsyncFallback::Dual, &["async-double"]);
    assert!(
        dual.contains("const _module_bytes_0 = _b64ToU8("),
        "expected pristine ident _module_bytes_0 present under Dual"
    );
    assert!(
        dual.contains("const _module_bytes_0_asyncify = _b64ToU8("),
        "expected transformed ident _module_bytes_0_asyncify present under Dual"
    );
    // Extract the two base64 payload lengths. The emit writes the
    // payload as chunked string literals separated by `+`, e.g.
    //   const _module_bytes_0 = _b64ToU8(
    //       "chunk1..." +
    //       "chunk2..." +
    //       ""
    //   );
    // Sum every `"..."` chunk between the opening `(` and the
    // matching `);` so a comparison across the whole payload
    // (not just the first chunk, which is always 76 chars) is
    // meaningful.
    fn b64_total_len(hay: &str, needle: &str) -> Option<usize> {
        let start = hay.find(needle)? + needle.len();
        let end = hay[start..].find(");")? + start;
        let region = &hay[start..end];
        let mut total = 0usize;
        let mut rest = region;
        while let Some(open) = rest.find('"') {
            let after_open = &rest[open + 1..];
            let close = after_open.find('"')?;
            total += close;
            rest = &after_open[close + 1..];
        }
        Some(total)
    }
    let pristine_len =
        b64_total_len(&dual, "const _module_bytes_0 = _b64ToU8(").expect("pristine base64 present");
    let asyncify_len = b64_total_len(&dual, "const _module_bytes_0_asyncify = _b64ToU8(")
        .expect("asyncify base64 present");
    assert_ne!(
        pristine_len, asyncify_len,
        "pristine and asyncify base64 payloads have identical lengths — \
         transform likely did not run or sidecar map keying is wrong"
    );
}

#[cfg(feature = "asyncify")]
#[test]
fn dual_mode_compile_loop_switches_on_preferred_backend() {
    // The compile loop must ternary on _preferredBackend and pick
    // the asyncify ident on "asyncify", the pristine ident otherwise.
    // A regression that swaps the branches (or drops the ternary
    // entirely) shows up here before either round-trip test runs.
    let dual = transpile(AsyncFallback::Dual, &["async-double"]);
    assert!(
        dual.contains(
            r#"_preferredBackend === "asyncify" ? _module_bytes_0_asyncify : _module_bytes_0"#
        ),
        "expected Dual compile-loop ternary on _preferredBackend picking asyncify vs pristine"
    );
}

#[cfg(feature = "asyncify")]
#[test]
fn dual_asyncify_driver_still_inlined() {
    // Dual still bundles the Asyncify driver — same runtime seam
    // once instantiated. The picker only decides which blob to
    // compile; the driver is what actually pumps the state machine
    // when the Asyncify blob is picked.
    let dual = transpile(AsyncFallback::Dual, &["async-double"]);
    assert!(
        dual.contains("_SUSPENSION_BACKENDS.asyncify = "),
        "expected JS_ASYNCIFY_DRIVER to be inlined under --async-fallback=dual"
    );
    assert!(
        dual.contains("_SUSPENSION_BACKENDS.jspi"),
        "JSPI backend must still be present alongside Asyncify"
    );
}

#[cfg(feature = "asyncify")]
#[test]
fn dual_jspi_precedence_locked_under_dual() {
    // Same JSPI-first precedence lock as PR 3's asyncify-only test.
    // The runtime `_selectSuspensionBackend` still picks jspi over
    // asyncify when both are available (Dual doesn't change that);
    // any refactor that alphabetises the registry breaks the fast
    // path.
    let dual = transpile(AsyncFallback::Dual, &["async-double"]);
    let jspi_pos = dual
        .find("_SUSPENSION_BACKENDS.jspi\n")
        .or_else(|| dual.find("_SUSPENSION_BACKENDS.jspi "))
        .expect("expected _SUSPENSION_BACKENDS.jspi reference in Dual emit");
    let asyncify_pos = dual
        .find("_SUSPENSION_BACKENDS.asyncify")
        .expect("expected _SUSPENSION_BACKENDS.asyncify reference in Dual emit");
    assert!(
        jspi_pos < asyncify_pos,
        "JSPI backend must appear textually before Asyncify under Dual — precedence lock"
    );
}

#[cfg(feature = "asyncify")]
#[test]
fn dual_selectblob_declaration_precedes_preferredbackend_call() {
    // Source-order sanity: `function _selectBlob() { … }` must appear
    // BEFORE `const _preferredBackend = _selectBlob();` — otherwise
    // the module-load reference throws ReferenceError. Locks the
    // §4.1 fix from the design.
    let dual = transpile(AsyncFallback::Dual, &["async-double"]);
    let decl = dual
        .find("function _selectBlob()")
        .expect("expected _selectBlob declaration");
    let call = dual
        .find("const _preferredBackend = _selectBlob();")
        .expect("expected _preferredBackend initialiser");
    assert!(
        decl < call,
        "_selectBlob declaration must precede _preferredBackend call"
    );
}

#[cfg(feature = "asyncify")]
#[test]
fn asyncify_single_blob_shape_unchanged_by_pr4() {
    // Regression guard: Asyncify-single-blob mode must still emit
    // ONE blob (no `_module_bytes_0_asyncify` ident), the plain
    // WebAssembly.compile call (no ternary), and no
    // `function _selectBlob()`. Locks that Dual's changes stay
    // gated behind `ships_both_module_variants()`.
    let single = transpile(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        single.contains("const _module_bytes_0 = _b64ToU8("),
        "expected pristine ident present under Asyncify-single-blob mode"
    );
    assert!(
        !single.contains("_module_bytes_0_asyncify"),
        "Asyncify-single-blob must NOT emit the _asyncify-suffixed ident"
    );
    assert!(
        !single.contains("_preferredBackend"),
        "Asyncify-single-blob must NOT declare _preferredBackend"
    );
    assert!(
        !single.contains("function _selectBlob()"),
        "Asyncify-single-blob must NOT inline the Dual blob picker"
    );
    // The plain compile-loop shape (no ternary) must survive.
    assert!(
        single.contains("WebAssembly.compile(_module_bytes_0)"),
        "Asyncify-single-blob compile line must be the plain form"
    );
}

// ── PR3.5b Implementer-role emit tests ─────────────────────────────

/// Implementer-role emit against the same tiny `simple.wit` fixture
/// the Consumer PR3.5a snapshot uses. Under `AsyncFallback::Asyncify`
/// the wrap sites route through `_mp.driver.suspend(...)` and the
/// entry-point validation demands `memoryProvider.driver`.
fn emit_implementer(fallback: AsyncFallback, specs: &[&str]) -> String {
    let wit = manifest_dir().join("tests/asyncify/simple.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load simple.wit");
    let world = select_world(&resolve, &worlds, Some("simple")).expect("select simple");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(specs.iter().copied()).unwrap();
    opts.async_fallback = fallback;
    generate_with_options(&resolve, world, Role::Implementer, opts)
        .expect("generate implementer")
        .js
}

/// Under `--async-fallback=asyncify` with a non-empty `--async-imports`,
/// `createImportBag` must throw at entry when the caller forgot to
/// hand us a driver via `memoryProvider.driver`. The message must
/// name both the config field (`memoryProvider.driver`) AND the
/// construction path (`SuspensionBackends.asyncify.bindInstance`) so
/// callers can wire it up without opening the emit source. Design
/// Risks §4.
#[test]
fn implementer_missing_driver_throws_under_asyncify() {
    let js = emit_implementer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js.contains("createImportBag: --async-fallback=asyncify was configured at generate time"),
        "expected entry-point throw message under Asyncify\nemit:\n{js}"
    );
    assert!(
        js.contains("memoryProvider.driver"),
        "throw message must name the memoryProvider.driver field\nemit:\n{js}"
    );
    assert!(
        js.contains("SuspensionBackends.asyncify.bindInstance"),
        "throw message must point at SuspensionBackends.asyncify.bindInstance\nemit:\n{js}"
    );
    // Guard-condition text must match the shape the wrap sites need:
    // presence + `.suspend` function.
    assert!(
        js.contains("!memoryProvider.driver || typeof memoryProvider.driver.suspend !== \"function\""),
        "expected structural guard on memoryProvider.driver + typeof suspend === function\nemit:\n{js}"
    );
}

/// Under Asyncify/Dual the Implementer wrap sites emit
/// `_mp.driver.suspend(...)` (the driver the caller must now supply).
/// Under None the same sites keep the module-scope `_suspend(...)`
/// primitive — byte-invariance for the JSPI-only path.
#[test]
fn implementer_wrap_sites_use_provider_driver() {
    let js_async = emit_implementer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js_async.contains("_mp.driver.suspend("),
        "expected _mp.driver.suspend( in Implementer emit under Asyncify\nemit:\n{js_async}"
    );
    // Wrap sites must NOT fall back to the module-scope `_suspend(`
    // primitive under Asyncify — `_suspend`'s `bindInstance(null)`
    // trips Asyncify's isAvailable(null)==false path.
    assert!(
        !js_async.contains("_wasmImports[\"$root\"][\"async-double\"] = _suspend("),
        "implementer wrap site must not emit legacy _suspend( under Asyncify\nemit:\n{js_async}"
    );

    // Under None, `_mp.driver` must NOT appear — the field is
    // optional (byte-invariance with pre-PR3.5b None output) and any
    // wrap remains on the module-scope primitive.
    let js_none = emit_implementer(AsyncFallback::None, &["async-double"]);
    assert!(
        !js_none.contains("_mp.driver"),
        "implementer emit under None must not reference _mp.driver\nemit:\n{js_none}"
    );
    assert!(
        js_none.contains("_wasmImports[\"$root\"][\"async-double\"] = _suspend("),
        "expected legacy _suspend( at implementer wrap site under None\nemit:\n{js_none}"
    );
}

/// Under `AsyncFallback::None` the `memoryProvider.driver` field is
/// optional and neither the validation branch nor any wrap-site
/// reference to `_mp.driver` may appear. This is the byte-invariance
/// guarantee the design promises Implementer callers running on the
/// JSPI-only path.
#[test]
fn implementer_driver_field_optional_under_none() {
    let js = emit_implementer(AsyncFallback::None, &["async-double"]);
    assert!(
        !js.contains("createImportBag: --async-fallback=asyncify"),
        "None-mode Implementer emit must not include the Asyncify entry-point throw\nemit:\n{js}"
    );
    assert!(
        !js.contains("_mp.driver"),
        "None-mode Implementer emit must not reference _mp.driver\nemit:\n{js}"
    );
}

/// `SuspensionBackends` is a top-level `export const` when the
/// Implementer emit was configured with a non-empty `--async-imports`
/// (mirrors the Consumer emit gate). Absent when async_imports is
/// empty. Design §Scope "Runtime: add a top-level export const
/// SuspensionBackends ... when async_imports non-empty and role ∈
/// {Consumer, Implementer}".
#[test]
fn implementer_exposes_suspension_backends_export() {
    let js_on = emit_implementer(AsyncFallback::Asyncify, &["async-double"]);
    assert!(
        js_on.contains("export const SuspensionBackends = Object.freeze("),
        "expected SuspensionBackends export in Implementer emit under non-empty --async-imports\nemit:\n{js_on}"
    );
    let js_off = emit_implementer(AsyncFallback::None, &[]);
    assert!(
        !js_off.contains("SuspensionBackends"),
        "SuspensionBackends must NOT appear when Implementer --async-imports is empty\nemit:\n{js_off}"
    );
}

/// End-to-end snapshot fixture — locks the full new Implementer emit
/// shape (validation block + `_mp.driver.suspend` wrap sites +
/// `SuspensionBackends` export) so any drift is caught in one place.
/// BLESS=1 to regenerate.
#[test]
fn implementer_jspi_asyncify_snapshot() {
    let wit = manifest_dir().join("tests/asyncify/simple.wit");
    let (resolve, worlds) = load_wit(&wit).expect("load simple.wit");
    let world = select_world(&resolve, &worlds, Some("simple")).expect("select simple");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    opts.async_fallback = AsyncFallback::Asyncify;
    let out = generate_with_options(&resolve, world, Role::Implementer, opts)
        .expect("generate implementer-jspi-asyncify snapshot");

    let expected_root = manifest_dir().join("tests/expected/9X-implementer-jspi-asyncify");
    let expected_js = expected_root.join(format!("{}.impl.mjs", out.world_name));
    let expected_ts = expected_root.join(format!("{}.impl.d.ts", out.world_name));

    if std::env::var("BLESS").is_ok() {
        std::fs::create_dir_all(&expected_root).unwrap();
        std::fs::write(&expected_js, &out.js).unwrap();
        std::fs::write(&expected_ts, &out.ts).unwrap();
        return;
    }

    let expected_js_s = std::fs::read_to_string(&expected_js)
        .expect("expected 9X-implementer-jspi-asyncify mjs missing (run with BLESS=1)");
    let expected_ts_s = std::fs::read_to_string(&expected_ts)
        .expect("expected 9X-implementer-jspi-asyncify d.ts missing (run with BLESS=1)");
    assert_eq!(out.js, expected_js_s, "implementer-jspi-asyncify js drift");
    assert_eq!(
        out.ts, expected_ts_s,
        "implementer-jspi-asyncify d.ts drift"
    );
}

// ── Bonus: `_invoke` primitive (src/marshal.rs) shape guardrail ────

/// Bonus fix — `_invoke` in `JS_SUSPENSION_REGISTRY` had the same
/// `.apply-on-Promise` shape the per-instance driver `.invoke` façade
/// carried before PR3.5a Fix B. `_SUSPENSION_BACKENDS.asyncify.bindInstance(null).invoke(exportFn)`
/// returns a Promise (async fn), so chaining an implicit
/// `.apply(null, ...)` off the return via `_invoke(fn)(args)` throws
/// at the first non-JSPI wasm→JS boundary. Fixed by wrapping the
/// Asyncify branch in a callable that forwards `arguments` as the
/// SECOND parameter to `bindInstance(null).invoke`, mirroring the
/// per-instance driver façade shape.
///
/// Only reached from the none-backend fallback shim today (no live
/// crash path), but the wrong shape is fragile — assert the correct
/// shape is inlined and the buggy shape cannot resurface.
#[test]
fn invoke_primitive_wraps_asyncify_branch_in_callable() {
    let js = emit_consumer(AsyncFallback::Asyncify, &["async-double"]);
    // The corrected _invoke primitive dispatches to a JSPI direct-
    // return branch and an Asyncify wrap-in-callable branch. Assert
    // the wrap-in-callable branch is present and passes `arguments`
    // as the SECOND parameter (matches JS_ASYNCIFY_DRIVER's
    // `invoke(exportFn, args)` signature).
    assert!(
        js.contains(".bindInstance(null).invoke(exportFn, arguments)"),
        "expected _invoke primitive to forward arguments as the SECOND parameter to bindInstance(null).invoke(...)\nemit:\n{js}"
    );
    // Regression guard: the naked `bindInstance(null).invoke(exportFn)`
    // return would leak a Promise up to the caller and trap the
    // caller's implicit `.apply(...)` call.
    assert!(
        !js.contains("return _SUSPENSION_BACKENDS[backend].bindInstance(null).invoke(exportFn);"),
        "regression: _invoke primitive must not return a bare Promise (Asyncify branch)\nemit:\n{js}"
    );
}
