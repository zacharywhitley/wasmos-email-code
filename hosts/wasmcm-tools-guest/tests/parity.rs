//! Parity regressions: each `wasmos:tools/introspection` export must
//! produce output byte-identical to the corresponding `wasmcm` CLI
//! invocation.
//!
//! Each test skips cleanly when:
//! * `wasi-p2-rs/dist/wasi_p2_clocks.component.wasm` is absent (same
//!   posture as `wasmcm-cli/tests/inspect_wit.rs`), or
//! * `dist/wasmcm_tools.component.wasm` is absent — the workspace's
//!   `dist/` is out-of-tree; regenerate with:
//!
//! ```sh
//! cargo build -p wasmcm-tools-guest --target wasm32-unknown-unknown --release
//! wasm-tools component new \
//!     target/wasm32-unknown-unknown/release/wasmcm_tools_guest.wasm \
//!     -o dist/wasmcm_tools.component.wasm
//! ```
//!
//! Each test loads the built component into a fresh wasmtime engine
//! with `component-model` enabled, calls the exported function, and
//! diffs the return against the native CLI's stdout for the same
//! input bytes.

use std::path::{Path, PathBuf};
use std::process::Command;

use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Config, Engine, Store};

/// Sibling `wasi-p2-rs` clocks component. Deliberately shared with
/// `wasmcm-cli/tests/inspect_wit.rs` — same no-CI-red posture.
const CLOCKS_FIXTURE: &str =
    "/Users/zacharywhitley/git/wasi-p2-rs/dist/wasi_p2_clocks.component.wasm";

/// Sibling `wasi-p2-rs` host-primitives WIT source. Self-contained
/// (no `use` clauses) so `Resolve::push_str` in the guest can parse
/// it without a `deps/` tree.
const HOST_PRIMITIVES_WIT: &str = "/Users/zacharywhitley/git/wasi-p2-rs/wit/host-primitives.wit";

/// Path to the built tools component, relative to the workspace root.
const TOOLS_COMPONENT: &str = "dist/wasmcm_tools.component.wasm";

/// Fixed placeholder mirroring `wasmcm_tools_core::DEFAULT_COMPONENT_LABEL`.
/// Passed to the CLI via `--label=<component>` so its first line
/// matches the guest's fixed placeholder byte-for-byte.
const DEFAULT_LABEL: &str = "<component>";

/// Locate the workspace root by walking up from CARGO_MANIFEST_DIR
/// until a `Cargo.toml` with `[workspace]` shows up.
fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    loop {
        let candidate = p.join("Cargo.toml");
        if candidate.exists() {
            if let Ok(txt) = std::fs::read_to_string(&candidate) {
                if txt.contains("[workspace]") {
                    return p;
                }
            }
        }
        assert!(p.pop(), "could not find workspace root");
    }
}

/// Skip-guard shared by every test — returns the fixture bytes plus
/// the resolved path to the tools component blob, or [`None`] if
/// either sibling artifact is absent.
fn fixtures_or_skip(test_name: &str) -> Option<(Vec<u8>, PathBuf)> {
    let fixture = Path::new(CLOCKS_FIXTURE);
    if !fixture.exists() {
        eprintln!(
            "skipping {test_name}: {} not present (sibling wasi-p2-rs drop expected)",
            fixture.display()
        );
        return None;
    }
    let component_path = workspace_root().join(TOOLS_COMPONENT);
    if !component_path.exists() {
        eprintln!(
            "skipping {test_name}: {} not present. Regenerate with:\n\
             cargo build -p wasmcm-tools-guest --target wasm32-unknown-unknown --release\n\
             wasm-tools component new target/wasm32-unknown-unknown/release/wasmcm_tools_guest.wasm -o {TOOLS_COMPONENT}",
            component_path.display()
        );
        return None;
    }
    let bytes = std::fs::read(fixture).expect("read fixture bytes");
    Some((bytes, component_path))
}

/// Shell out to the native CLI, asserting success and returning
/// stdout as a UTF-8 string.
fn run_cli(args: &[&str]) -> String {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args(["run", "--quiet", "-p", "wasmcm-cli", "--bin", "wasmcm", "--"]);
    for a in args {
        cmd.arg(a);
    }
    let out = cmd.output().expect("cargo run --bin wasmcm should launch");
    assert!(
        out.status.success(),
        "native wasmcm CLI exited with {:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8(out.stdout).expect("stdout is utf-8")
}

/// Load the tools component and return an instantiated wasmtime
/// `(Store, Instance)` pair ready for two-step export lookup.
fn load_guest(
    component_path: &Path,
) -> (
    Store<()>,
    wasmtime::component::Instance,
) {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).expect("engine");
    let component = Component::from_file(&engine, component_path).expect("load component");
    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("instantiate component");
    (store, instance)
}

/// Two-step lookup: outer interface instance, inner function.
fn resolve_func(
    store: &mut Store<()>,
    instance: &wasmtime::component::Instance,
    fn_name: &str,
) -> wasmtime::component::Func {
    let (_, iface_index) = instance
        .get_export(&mut *store, None, "wasmos:tools/introspection@0.1.0")
        .expect("introspection interface export missing");
    let (_, func_index) = instance
        .get_export(&mut *store, Some(&iface_index), fn_name)
        .unwrap_or_else(|| panic!("`{fn_name}` export missing"));
    instance
        .get_func(&mut *store, func_index)
        .unwrap_or_else(|| panic!("resolve `{fn_name}` func"))
}

/// Unwrap `Val::Result(Ok(Some(Val::String(_))))` — the `result<string, string>`
/// shape the four string-returning exports share.
fn unwrap_ok_string(val: &Val, fn_name: &str) -> String {
    match val {
        Val::Result(Ok(inner)) => match inner.as_deref() {
            Some(Val::String(s)) => s.clone(),
            other => panic!("`{fn_name}`: unexpected ok payload shape: {other:?}"),
        },
        Val::Result(Err(inner)) => panic!("`{fn_name}` returned err: {inner:?}"),
        other => panic!("`{fn_name}`: unexpected return shape: {other:?}"),
    }
}

/// Diff-with-tempfile-side-effect helper.
///
/// When the two strings disagree, drops both on disk (under
/// `std::env::temp_dir()`) so a follow-up `diff` off-thread has
/// something to look at, then panics with paths.
fn assert_byte_identical(native: &str, guest: &str, fn_name: &str) {
    if native != guest {
        let native_out = std::env::temp_dir().join(format!("wasmcm-tools-parity-{fn_name}-native"));
        let guest_out = std::env::temp_dir().join(format!("wasmcm-tools-parity-{fn_name}-guest"));
        let _ = std::fs::write(&native_out, native);
        let _ = std::fs::write(&guest_out, guest);
        panic!(
            "`{fn_name}` guest output differs from native CLI output\n  native: {}\n  guest:  {}",
            native_out.display(),
            guest_out.display(),
        );
    }
}

// -----------------------------------------------------------------
// Task-27 baseline: inspect-component (JSON manifest).
// -----------------------------------------------------------------

#[test]
fn guest_inspect_component_matches_native_cli() {
    let Some((fixture_bytes, component_path)) =
        fixtures_or_skip("inspect_component_matches_native_cli")
    else {
        return;
    };

    let native_json = run_cli(&[
        "inspect",
        "--wit",
        "--format=json",
        "--world-name=root",
        CLOCKS_FIXTURE,
    ]);
    let native_json = native_json.trim_end_matches('\n').to_owned();

    let guest_json = call_bytes_return_string(&component_path, "inspect-component", &fixture_bytes);
    assert_byte_identical(&native_json, &guest_json, "inspect-component");
}

// -----------------------------------------------------------------
// Follow-on: inspect-component-summary (plain text).
// -----------------------------------------------------------------

#[test]
fn guest_inspect_component_summary_matches_native_cli() {
    let Some((fixture_bytes, component_path)) =
        fixtures_or_skip("inspect_component_summary_matches_native_cli")
    else {
        return;
    };

    // Force the CLI's first line to match the guest's fixed
    // `DEFAULT_COMPONENT_LABEL`. The CLI's `print!` doesn't add a
    // trailing newline; the guest returns the string as-is. No trim.
    let native = run_cli(&[
        "inspect",
        &format!("--label={DEFAULT_LABEL}"),
        CLOCKS_FIXTURE,
    ]);

    let guest = call_bytes_return_string(&component_path, "inspect-component-summary", &fixture_bytes);
    assert_byte_identical(&native, &guest, "inspect-component-summary");
}

// -----------------------------------------------------------------
// Follow-on: inspect-component-text (WIT source).
// -----------------------------------------------------------------

#[test]
fn guest_inspect_component_text_matches_native_cli() {
    let Some((fixture_bytes, component_path)) =
        fixtures_or_skip("inspect_component_text_matches_native_cli")
    else {
        return;
    };

    // `--world-name=root` matches the guest's DEFAULT_WORLD_NAME so
    // the `world <name>` line is byte-identical. `print!` from the
    // CLI does NOT add a trailing newline; the guest returns as-is.
    let native = run_cli(&[
        "inspect",
        "--wit",
        "--world-name=root",
        CLOCKS_FIXTURE,
    ]);

    let guest = call_bytes_return_string(&component_path, "inspect-component-text", &fixture_bytes);
    assert_byte_identical(&native, &guest, "inspect-component-text");
}

// -----------------------------------------------------------------
// Follow-on: validate-component (result<_, string>).
// -----------------------------------------------------------------

#[test]
fn guest_validate_component_matches_native_cli() {
    let Some((fixture_bytes, component_path)) =
        fixtures_or_skip("validate_component_matches_native_cli")
    else {
        return;
    };

    // Native CLI exits 0 with empty stdout on validation success.
    let native = run_cli(&["validate", CLOCKS_FIXTURE]);
    assert!(
        native.is_empty(),
        "native `validate` on a clean component should print nothing; got: {native:?}"
    );

    // Guest: `result<_, string>` — success is Ok(None); we assert
    // that shape rather than a returned string.
    let (mut store, instance) = load_guest(&component_path);
    let func = resolve_func(&mut store, &instance, "validate-component");
    let arg = Val::List(fixture_bytes.iter().copied().map(Val::U8).collect());
    let mut results = [Val::Bool(false)];
    func.call(&mut store, &[arg], &mut results)
        .expect("validate-component call");
    match &results[0] {
        Val::Result(Ok(inner)) => assert!(
            inner.is_none(),
            "validate-component ok arm should be empty; got {inner:?}"
        ),
        Val::Result(Err(inner)) => panic!("guest returned err: {inner:?}"),
        other => panic!("unexpected return shape: {other:?}"),
    }
}

// -----------------------------------------------------------------
// Follow-on: validate-against (result<_, string>).
// -----------------------------------------------------------------

#[test]
fn guest_validate_against_matches_native_cli() {
    let Some((fixture_bytes, component_path)) =
        fixtures_or_skip("validate_against_matches_native_cli")
    else {
        return;
    };
    let wit_path = Path::new(HOST_PRIMITIVES_WIT);
    if !wit_path.exists() {
        eprintln!(
            "skipping validate_against parity test: {} not present",
            wit_path.display()
        );
        return;
    }
    let wit_source = std::fs::read_to_string(wit_path).expect("read wit source");

    // Native CLI exits 0 with empty stdout on satisfaction.
    let native = run_cli(&[
        "validate",
        "--against",
        HOST_PRIMITIVES_WIT,
        CLOCKS_FIXTURE,
    ]);
    assert!(
        native.is_empty(),
        "native `validate --against` on a satisfying pair should print nothing; got: {native:?}"
    );

    let (mut store, instance) = load_guest(&component_path);
    let func = resolve_func(&mut store, &instance, "validate-against");
    let bytes_val = Val::List(fixture_bytes.iter().copied().map(Val::U8).collect());
    let source_val = Val::String(wit_source);
    let mut results = [Val::Bool(false)];
    func.call(&mut store, &[bytes_val, source_val], &mut results)
        .expect("validate-against call");
    match &results[0] {
        Val::Result(Ok(inner)) => assert!(
            inner.is_none(),
            "validate-against ok arm should be empty; got {inner:?}"
        ),
        Val::Result(Err(inner)) => panic!("guest returned err: {inner:?}"),
        other => panic!("unexpected return shape: {other:?}"),
    }
}

// -----------------------------------------------------------------
// Helpers shared by the three bytes-in / string-out tests.
// -----------------------------------------------------------------

/// Call a `bytes: list<u8> -> result<string, string>` export and
/// unwrap the ok arm.
fn call_bytes_return_string(component_path: &Path, fn_name: &str, bytes: &[u8]) -> String {
    let (mut store, instance) = load_guest(component_path);
    let func = resolve_func(&mut store, &instance, fn_name);
    let arg = Val::List(bytes.iter().copied().map(Val::U8).collect());
    let mut results = [Val::Bool(false)];
    func.call(&mut store, &[arg], &mut results)
        .unwrap_or_else(|e| panic!("`{fn_name}` call: {e}"));
    unwrap_ok_string(&results[0], fn_name)
}
