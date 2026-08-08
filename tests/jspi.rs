//! Integration test for the `--async-imports` (JSPI) flag.
//!
//! Emits consumer + implementer bindings against tests/jspi/jspi.wit
//! and asserts the shape of the emitted code. Then, if the host has
//! Node with `WebAssembly.Suspending` + `WebAssembly.promising`
//! available (Node 26+), runs the emitted module against
//! tests/jspi/mod.wasm through tests/jspi/run.mjs and asserts a real
//! round-trip through the JSPI suspending frame — an async JS import
//! called from a promising-wrapped wasm export, returning the
//! resolved value to wasm.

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
fn async_imports_wraps_named_import_in_suspending() {
    let opts = EmitOptions {
        async_imports: AsyncImports::from_specs(["async-double"]).unwrap(),
        ..EmitOptions::default()
    };
    let js = emit(Role::Consumer, opts);

    // Guard block at load time.
    assert!(
        js.contains("--async-imports requires WebAssembly.Suspending"),
        "expected JSPI availability guard in emitted module"
    );
    // The dispatch site — the async-double import wrapped in Suspending
    // with an async arrow (so the awaited call resolves the impl's
    // Promise before lowering).
    assert!(
        js.contains(
            r#"_wasmImports["$root"]["async-double"] = new WebAssembly.Suspending(async (...args) => {"#
        ),
        "expected async-double to be wrapped in WebAssembly.Suspending;\nemitted:\n{js}"
    );
    // The awaited call to the user-supplied impl.
    assert!(
        js.contains("await ((imports[\"async-double\"])"),
        "expected the wrapped dispatch to `await` the JS impl"
    );
}

#[test]
fn async_imports_leaves_unnamed_imports_sync() {
    // No spec — the flag is a no-op and no wrap should appear.
    let js = emit(Role::Consumer, EmitOptions::default());
    assert!(!js.contains("WebAssembly.Suspending"));
    assert!(!js.contains("--async-imports requires"));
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
            r#"_wasmImports["$root"]["async-double"] = new WebAssembly.Suspending(async (...args) => {"#
        ),
        "expected implementer-role dispatch to be Suspending-wrapped too;\nemitted:\n{js}"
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
