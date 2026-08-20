//! Integration test for the `--async-imports` flag and PR 1's
//! cross-browser suspension layer.
//!
//! Emits consumer + implementer bindings against `tests/jspi/jspi.wit`
//! and asserts:
//!
//! - imports declared as async are wrapped in the runtime primitive
//!   `_suspend(async (...args) => { ... })` — not
//!   `new WebAssembly.Suspending(...)` inline anymore (PR 1 abstraction
//!   seam; see `docs/design-async-phase-b.md`);
//! - the JSPI backend is registered in the runtime bundle so the same
//!   emitted `.mjs` still runs unchanged on JSPI hosts;
//! - the hard load-time throw is gone — a module with async imports
//!   loads on a host without JSPI, and only fails when a suspending
//!   call is actually invoked.
//!
//! Then, if the host has Node with `WebAssembly.Suspending` +
//! `WebAssembly.promising` available (Node 26+), runs the emitted
//! module against `tests/jspi/mod.wasm` through `tests/jspi/run.mjs`
//! and asserts a real round-trip through the JSPI suspending frame.

use std::path::{Path, PathBuf};
use std::process::Command;

use wit_js_bindgen::{
    generate_with_options, load_wit, select_world, AsyncImports, EmitOptions, Role,
};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn jspi_dir() -> PathBuf {
    manifest_dir().join("tests/jspi")
}

fn emit(role: Role, opts: EmitOptions) -> String {
    let (resolve, worlds) = load_wit(&jspi_dir().join("jspi.wit")).expect("load");
    let world = select_world(&resolve, &worlds, Some("jspi-demo")).expect("select");
    generate_with_options(&resolve, world, role, opts)
        .expect("generate")
        .js
}

#[test]
fn async_imports_wraps_named_import_in_local_driver() {
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(["async-double"]).unwrap(),
        ..EmitOptions::default()
    };
    let js = emit(Role::Consumer, opts);

    // PR 1: the hard load-time `throw` is gone; only a soft banner
    // remains. Modules with async imports now LOAD on hosts without
    // JSPI — they only fail if a suspending call is actually invoked.
    // See `docs/design-async-phase-b.md`.
    assert!(
        !js.contains("throw new Error(\"wit-js-bindgen: --async-imports requires"),
        "expected the hard load-time JSPI throw to be gone;\nemitted:\n{js}"
    );
    assert!(
        js.contains("// wit-js-bindgen: --async-imports supplied"),
        "expected the soft `--async-imports supplied` banner comment"
    );

    // The runtime suspension layer is inlined (from JS_SUSPENSION_REGISTRY)
    // so downstream call sites can name `_suspend` and `_invoke`.
    assert!(
        js.contains("function _suspend(asyncFn)"),
        "expected the _suspend runtime primitive to be inlined"
    );
    assert!(
        js.contains("_SUSPENSION_BACKENDS"),
        "expected the _SUSPENSION_BACKENDS registry to be inlined"
    );
    // JSPI backend still references the native constructors — the
    // registry forwards `_suspend` to them when the host provides them.
    assert!(
        js.contains("new WebAssembly.Suspending(asyncFn)"),
        "expected the JSPI backend to still forward to `new WebAssembly.Suspending`"
    );
    assert!(
        js.contains("WebAssembly.promising(exportFn)"),
        "expected the JSPI backend to still forward to `WebAssembly.promising`"
    );

    // PR3.5a — the Consumer wrap site now routes through the
    // per-instance `_driver.suspend(...)` façade (unifying JSPI and
    // Asyncify) rather than the module-scope `_suspend(...)` primitive
    // that PR3 emitted. See design step 1 (`SuspendSite::LocalDriver`).
    assert!(
        js.contains(
            r#"_wasmImports["$root"]["async-double"] = _driver.suspend(async (...args) => {"#
        ),
        "expected async-double to be wrapped in _driver.suspend(...);\nemitted:\n{js}"
    );
    assert!(
        !js.contains(r#"_wasmImports["$root"]["async-double"] = _suspend(async"#),
        "consumer wrap site must no longer emit the module-scope _suspend( primitive"
    );
    // The awaited call to the user-supplied impl.
    assert!(
        js.contains("await ((imports[\"async-double\"])"),
        "expected the wrapped dispatch to `await` the JS impl"
    );
}

#[test]
fn async_imports_leaves_unnamed_imports_sync() {
    // No spec — the flag is a no-op and no dispatch-site wrap should
    // appear. (The `_suspend` primitive itself is always inlined via
    // JS_SUSPENSION_REGISTRY when async_imports is non-empty; when it
    // is empty, neither the registry nor any dispatch site should
    // exist.)
    let js = emit(Role::Consumer, EmitOptions::default());
    assert!(
        !js.contains("] = _suspend(async"),
        "expected no dispatch-site _suspend wrap when --async-imports is empty"
    );
    assert!(!js.contains("// wit-js-bindgen: --async-imports supplied"));
    assert!(
        !js.contains("_SUSPENSION_BACKENDS"),
        "registry should not be inlined when --async-imports is empty"
    );
    // Sync dispatch shape preserved.
    assert!(js.contains(r#"_wasmImports["$root"]["async-double"] = (...args) => {"#));
}

#[test]
fn async_imports_applies_to_implementer_role_too() {
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(["async-double"]).unwrap(),
        ..EmitOptions::default()
    };
    let js = emit(Role::Implementer, opts);
    assert!(
        js.contains(
            r#"_wasmImports["$root"]["async-double"] = _suspend(async (...args) => {"#
        ),
        "expected implementer-role dispatch to be _suspend-wrapped too;\nemitted:\n{js}"
    );
}

#[test]
fn async_imports_iface_wildcard_matches_all_funcs() {
    // Interface-scoped WIT — use the adapter-wasm-cm world if present,
    // otherwise skip. Kept as a light structural check; the AsyncImports
    // matcher's own unit tests exercise the ns/wildcard parsing.
    let m = AsyncImports::from_specs(["wasmos:host/http@0.1.0"]).unwrap();
    assert!(m.matches("wasmos:host/http@0.1.0", "fetch"));
    assert!(m.matches("wasmos:host/http@0.1.0", "any-other-name"));
    assert!(!m.matches("wasmos:host/timers@0.1.0", "fetch"));
}

/// Real Node + JSPI round trip. Skipped (with a printed reason) if the
/// host lacks Node, JSPI, or wat2wasm-produced fixtures.
#[test]
fn jspi_round_trip_on_real_node() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    if !probe_node_has_jspi(&node) {
        eprintln!("skip: this Node build lacks WebAssembly.Suspending / .promising");
        return;
    }

    let wasm = jspi_dir().join("mod.wasm");
    if !wasm.exists() {
        eprintln!(
            "skip: {} missing (regenerate with `wat2wasm tests/jspi/mod.wat -o tests/jspi/mod.wasm`)",
            wasm.display()
        );
        return;
    }

    // Emit consumer bindings with the JSPI wrap.
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(["async-double"]).unwrap(),
        ..EmitOptions::default()
    };
    let out = emit(Role::Consumer, opts);
    let tmp = std::env::temp_dir().join("wit-js-bindgen-jspi-test");
    std::fs::create_dir_all(&tmp).unwrap();
    let mjs = tmp.join("jspi-demo.mjs");
    std::fs::write(&mjs, out).unwrap();

    let status = Command::new(&node)
        .arg(jspi_dir().join("run.mjs"))
        .arg(&mjs)
        .arg(&wasm)
        .output()
        .expect("spawn node");

    let stdout = String::from_utf8_lossy(&status.stdout);
    let stderr = String::from_utf8_lossy(&status.stderr);
    assert!(
        status.status.success(),
        "JSPI round-trip failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.trim_end().starts_with("OK 42"),
        "unexpected stdout: {stdout}\nstderr: {stderr}"
    );
}

/// PR 1 load-invariant test: the emitted module must LOAD on hosts
/// without JSPI. Under the pre-PR-1 hard-guard behavior this would
/// throw at module load; now it should evaluate to a module object
/// with `instantiate` exposed, with the `"none"` backend selected.
/// Only actually invoking a suspending import throws.
///
/// Simulates a non-JSPI host by deleting `WebAssembly.Suspending` +
/// `.promising` from the child Node process before importing the
/// emitted module.
#[test]
fn module_loads_on_host_without_jspi() {
    let node = match which("node") {
        Some(p) => p,
        None => {
            eprintln!("skip: no `node` on PATH");
            return;
        }
    };
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(["async-double"]).unwrap(),
        ..EmitOptions::default()
    };
    let out = emit(Role::Consumer, opts);
    let tmp = std::env::temp_dir().join("wit-js-bindgen-nojspi-loadtest");
    std::fs::create_dir_all(&tmp).unwrap();
    let mjs = tmp.join("jspi-demo.mjs");
    std::fs::write(&mjs, out).unwrap();

    // Build the import URL. Escape defensively even though this is a
    // temp-dir path we just wrote.
    let url = format!("file://{}", mjs.display());
    let url_lit = url.replace('\\', "\\\\").replace('\'', "\\'");
    let script = format!(
        r#"
        delete WebAssembly.Suspending;
        delete WebAssembly.promising;
        const mod = await import('{url_lit}');
        if (typeof mod.instantiate !== 'function') {{
            console.error('missing instantiate export');
            process.exit(2);
        }}
        console.log('LOADED');
        "#,
    );

    let out = Command::new(&node)
        .arg("--input-type=module")
        .arg("-e")
        .arg(&script)
        .output()
        .expect("spawn node");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "module failed to load without JSPI:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.trim_end().ends_with("LOADED"),
        "unexpected stdout: {stdout}\nstderr: {stderr}"
    );
}

fn which(bin: &str) -> Option<PathBuf> {
    let out = Command::new("sh").arg("-c").arg(format!("command -v {bin}")).output().ok()?;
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

fn probe_node_has_jspi(node: &Path) -> bool {
    let out = Command::new(node)
        .arg("-e")
        .arg(
            "process.exit((typeof WebAssembly.Suspending === 'function' \
             && typeof WebAssembly.promising === 'function') ? 0 : 1);",
        )
        .output();
    matches!(out, Ok(o) if o.status.success())
}
