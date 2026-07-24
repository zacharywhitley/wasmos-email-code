//! Parity regression: guest `inspect-component` output must be
//! byte-identical to `wasmcm inspect --wit --format=json --world-name=root`.
//!
//! Skips cleanly when:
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
//! The test loads the built component into a fresh wasmtime engine
//! with `component-model` enabled, calls the exported
//! `inspect-component`, and diffs the returned JSON against the
//! native CLI's stdout for the same input bytes.

use std::path::{Path, PathBuf};
use std::process::Command;

use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Config, Engine, Store};

/// Sibling `wasi-p2-rs` clocks component. Deliberately shared with
/// `wasmcm-cli/tests/inspect_wit.rs` — same no-CI-red posture.
const CLOCKS_FIXTURE: &str =
    "/Users/zacharywhitley/git/wasi-p2-rs/dist/wasi_p2_clocks.component.wasm";

/// Path to the built tools component, relative to the workspace root.
const TOOLS_COMPONENT: &str = "dist/wasmcm_tools.component.wasm";

/// Locate the workspace root by walking up from CARGO_MANIFEST_DIR
/// until a `Cargo.toml` with `[workspace]` shows up. Keeps this test
/// resilient to being run from any depth.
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

#[test]
fn guest_inspect_component_matches_native_cli() {
    let fixture = Path::new(CLOCKS_FIXTURE);
    if !fixture.exists() {
        eprintln!(
            "skipping parity test: {} not present (sibling wasi-p2-rs drop expected)",
            fixture.display()
        );
        return;
    }

    let root = workspace_root();
    let component_path = root.join(TOOLS_COMPONENT);
    if !component_path.exists() {
        eprintln!(
            "skipping parity test: {} not present. Regenerate with:\n\
             cargo build -p wasmcm-tools-guest --target wasm32-unknown-unknown --release\n\
             wasm-tools component new target/wasm32-unknown-unknown/release/wasmcm_tools_guest.wasm -o {TOOLS_COMPONENT}",
            component_path.display()
        );
        return;
    }

    // --- Native CLI JSON ---
    // Force the world name to the guest's default so the JSON bodies
    // stay byte-identical — the guest has no path context and always
    // uses `wasmcm_tools_core::DEFAULT_WORLD_NAME` ("root").
    let cli_out = Command::new(env!("CARGO"))
        .args([
            "run",
            "--quiet",
            "-p",
            "wasmcm-cli",
            "--bin",
            "wasmcm",
            "--",
        ])
        .arg("inspect")
        .arg("--wit")
        .arg("--format=json")
        .arg("--world-name=root")
        .arg(fixture)
        .output()
        .expect("cargo run --bin wasmcm should launch");
    assert!(
        cli_out.status.success(),
        "native wasmcm CLI exited with {:?}: {}",
        cli_out.status,
        String::from_utf8_lossy(&cli_out.stderr),
    );
    let native_json = String::from_utf8(cli_out.stdout).expect("stdout is utf-8");
    // The CLI's `println!` adds a trailing newline; the guest returns
    // the string as-is. Trim both to compare bodies.
    let native_json = native_json.trim_end_matches('\n').to_owned();

    // --- Guest JSON via wasmtime ---
    let fixture_bytes = std::fs::read(fixture).expect("read fixture bytes");
    let guest_json = run_guest_inspect_component(&component_path, &fixture_bytes);

    if native_json != guest_json {
        // Write out for offline inspection when the diff is nontrivial.
        let native_out = std::env::temp_dir().join("wasmcm-tools-parity-native.json");
        let guest_out = std::env::temp_dir().join("wasmcm-tools-parity-guest.json");
        let _ = std::fs::write(&native_out, &native_json);
        let _ = std::fs::write(&guest_out, &guest_json);
        panic!(
            "guest JSON differs from native CLI JSON\n  native: {}\n  guest:  {}",
            native_out.display(),
            guest_out.display(),
        );
    }
}

/// Load the tools component into a fresh wasmtime engine, call
/// `wasmos:tools/introspection.inspect-component(bytes)`, and return
/// the string on the `ok` branch. Panics with a clear message on any
/// trap or on the `err` branch.
fn run_guest_inspect_component(component_path: &Path, bytes: &[u8]) -> String {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).expect("engine");
    let component = Component::from_file(&engine, component_path).expect("load component");
    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("instantiate component");

    // Look up the exported instance `wasmos:tools/introspection@0.1.0`
    // then the `inspect-component` func within it. The two-step lookup
    // matches how wit-component wraps exports: an outer instance per
    // interface, an inner func per member.
    let (_, iface_index) = instance
        .get_export(&mut store, None, "wasmos:tools/introspection@0.1.0")
        .expect("introspection interface export missing");
    let (_, func_index) = instance
        .get_export(&mut store, Some(&iface_index), "inspect-component")
        .expect("inspect-component export missing");
    let func = instance
        .get_func(&mut store, func_index)
        .expect("resolve inspect-component func");

    let arg = Val::List(bytes.iter().copied().map(Val::U8).collect());
    let mut results = [Val::Bool(false)];
    func.call(&mut store, &[arg], &mut results)
        .expect("inspect-component call");

    match &results[0] {
        Val::Result(Ok(inner)) => match inner.as_deref() {
            Some(Val::String(s)) => s.clone(),
            other => panic!("unexpected ok payload shape: {other:?}"),
        },
        Val::Result(Err(inner)) => panic!("guest returned err: {inner:?}"),
        other => panic!("unexpected return shape: {other:?}"),
    }
}
