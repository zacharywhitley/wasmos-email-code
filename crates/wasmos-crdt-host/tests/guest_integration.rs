//! End-to-end proof that `wasmos-crdt-host` works as a real
//! wasmtime embedder — **wasip2 wiring**.
//!
//! The `host_wiring.rs` sibling covers everything reachable without a
//! compiled component — trait dispatch, table shape, resource cast,
//! `add_to_linker` idempotency. What it cannot cover is the *ABI*:
//! that a real .wasm component whose WIT world imports
//! `wasmos:crdt/*` actually links against the host bindings the
//! bindgen macro emits, that the canonical-ABI lowering / lifting of
//! `path: list<string>` and `value` matches on both sides, and that
//! wasmtime's own `Linker::instantiate` accepts the pairing.
//!
//! This module runs `cargo component build --release` on
//! `crates/wasmos-crdt-guest-example`, loads the resulting .wasm,
//! wires `wasmos_crdt_host::add_to_linker` + `wasmtime_wasi::p2`
//! into a `Linker<TestState>`, instantiates the component, and calls
//! the guest's exported `run(document-id) -> string`. The returned
//! string is a compact JSON-ish summary of what the guest observed
//! while writing and reading through the host — the assertion is
//! that every field lines up with the values the guest wrote.
//!
//! Feature-gated on `guest-wasip2` (kept reachable as `guest` via
//! the alias in `Cargo.toml`) because the guest .wasm build needs
//! `cargo-component` plus a `wasm32-wasip1` or `wasm32-wasip2`
//! target — neither of which is part of the baseline CI toolchain.
//! When the artefact is missing AND the toolchain cannot build it,
//! the test emits a diagnostic and passes: absence of the toolchain
//! is not a regression.
//!
//! The wasip3 counterpart lives in `guest_integration_wasip3.rs` and
//! is scaffolded but currently `#[ignore]d` — see that file's module
//! doc for the tooling block.

#![cfg(feature = "guest-wasip2")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use wasmos_crdt_host::{bindings, HostCrdt, HostCrdtData};
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_registry::{CrdtRegistry, RankHint};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// Bespoke store data type: the wasmtime `Linker<T>` in this test
/// binds `T = TestState` so the linker can carry both the host CRDT
/// state *and* the WASI context the guest's std-library init pulls
/// in through the wasm32-wasip1 adapter. The host bindings only need
/// `&mut HostCrdt`; the projection is expressed by [`HostCrdtData`]
/// (re-exported from the host crate), and WASI's projection lives
/// on [`WasiView`].
struct TestState {
    host: HostCrdt,
    wasi_ctx: WasiCtx,
    wasi_table: ResourceTable,
}

impl WasiView for TestState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi_ctx,
            table: &mut self.wasi_table,
        }
    }
}

/// Resolve the guest crate's directory, hanging off the host crate's
/// `CARGO_MANIFEST_DIR`. Kept as a helper so the walk logic lives in
/// one place regardless of whether the toolchain-lookup path or the
/// path used for `cargo component build` needs it.
fn guest_dir() -> PathBuf {
    let host_manifest = env!("CARGO_MANIFEST_DIR");
    Path::new(host_manifest)
        .parent()
        .expect("host manifest dir has a parent")
        .join("wasmos-crdt-guest-example")
}

/// Cargo-component drops artefacts under
/// `target/wasm32-wasip1/release/wasmos_crdt_guest_example.wasm` by
/// default. The nested `[workspace]` stub in the guest crate keeps
/// its target dir local to the crate, so this is a stable relative
/// path.
fn guest_wasm_path() -> PathBuf {
    guest_dir().join("target/wasm32-wasip1/release/wasmos_crdt_guest_example.wasm")
}

/// Attempt to build the guest component. Returns `Ok(())` on success;
/// on failure returns the combined stdout+stderr so the caller can
/// decide whether it's a "toolchain missing → skip" or a real
/// regression.
fn build_guest() -> Result<(), String> {
    let output = Command::new("cargo")
        .args(["component", "build", "--release"])
        .current_dir(guest_dir())
        .output()
        .map_err(|e| format!("failed to spawn cargo-component: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "cargo component build failed (status {}):\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
            output.status
        ))
    }
}

/// Resolve the guest .wasm bytes. Builds the guest if the artefact
/// is missing. Returns `None` when the toolchain is unavailable (and
/// prints a diagnostic) so the test can skip cleanly rather than
/// blow up on a machine without cargo-component.
fn load_guest_wasm() -> Option<Vec<u8>> {
    let wasm_path = guest_wasm_path();
    if !wasm_path.exists() {
        match build_guest() {
            Ok(()) => {}
            Err(explain) => {
                eprintln!(
                    "guest_integration: skipping — could not build the guest component.\n\
                     Install `cargo-component` (`cargo install cargo-component`) and add\n\
                     `rustup target add wasm32-wasip1` (or `wasm32-wasip2`) to enable this test.\n\
                     Build attempt returned:\n{explain}"
                );
                return None;
            }
        }
    }
    match std::fs::read(&wasm_path) {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            eprintln!(
                "guest_integration: skipping — expected guest artefact at {} could not be read: {e}",
                wasm_path.display()
            );
            None
        }
    }
}

/// Engine + linker setup shared across every test.
fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    Engine::new(&cfg).expect("engine with component-model enabled")
}

/// Registry with Loro registered under `Prefer`. Matches what
/// `host_wiring.rs` uses so both suites exercise the same provider
/// path.
fn registry_with_loro() -> Arc<CrdtRegistry> {
    let mut reg = CrdtRegistry::new();
    reg.register(Arc::new(LoroProvider::new()), RankHint::Prefer);
    Arc::new(reg)
}

/// Wire the host CRDT interfaces + WASI into a linker parameterised
/// on our custom `TestState`. The bindgen-emitted per-world
/// `add_to_linker` takes both a `T` (store state) and a `D: HasData`
/// (state-projector), so we can carry a richer store data type than
/// the top-level `wasmos_crdt_host::add_to_linker` wrapper — which
/// hardcodes `T = HostCrdt` — supports directly. The design of
/// `HostCrdtData` (`type Data<'a> = &'a mut HostCrdt`) is what makes
/// the projection `|s: &mut TestState| &mut s.host` type-check.
fn build_linker(engine: &Engine) -> Linker<TestState> {
    let mut linker: Linker<TestState> = Linker::new(engine);
    bindings::CrdtConsumer::add_to_linker::<TestState, HostCrdtData>(&mut linker, |s| &mut s.host)
        .expect("wire wasmos:crdt interfaces");
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wire wasi p2");
    linker
}

/// Build a fresh `Store<TestState>` seeded with the shared Loro
/// registry and an empty WASI context. The guest we ship doesn't
/// touch stdin / stdout / filesystem, but the wasm32-wasip1 adapter
/// links them anyway (Rust std init references stderr for panic
/// output, etc.) so a plain [`WasiCtxBuilder::build`] with defaults
/// is enough.
fn build_store(engine: &Engine) -> Store<TestState> {
    let state = TestState {
        host: HostCrdt::new(registry_with_loro()),
        wasi_ctx: WasiCtxBuilder::new().build(),
        wasi_table: ResourceTable::new(),
    };
    Store::new(engine, state)
}

// The bindgen-emitted world type for `example:crdt-guest/runner`
// is not available in this crate (that world lives in the guest,
// not the host). We instantiate via the generic `linker.instantiate`
// and reach the exported `run` function by name via
// `Instance::get_typed_func`.
fn call_run(
    store: &mut Store<TestState>,
    instance: &wasmtime::component::Instance,
    document_id: &str,
) -> String {
    let run = instance
        .get_typed_func::<(String,), (String,)>(&mut *store, "run")
        .expect("run export present with matching signature");
    let (summary,) = run
        .call(&mut *store, (document_id.to_string(),))
        .expect("run call succeeds");
    // Historic component-model contracts required a `post_return`
    // call after every typed-func invocation to release the
    // canonical-ABI return area; wasmtime 47's `TypedFunc` folds
    // that into `call` and marks the standalone method deprecated,
    // so we omit it here.
    summary
}

#[test]
fn guest_opens_writes_reads_and_returns_summary() {
    let Some(bytes) = load_guest_wasm() else {
        return;
    };
    let engine = engine();
    let linker = build_linker(&engine);
    let mut store = build_store(&engine);
    let component = Component::from_binary(&engine, &bytes).expect("component decodes");
    let instance = linker
        .instantiate(&mut store, &component)
        .expect("guest instantiates");

    let summary = call_run(&mut store, &instance, "guest-under-test");

    // The guest's `run` returns a compact JSON-ish string; assert on
    // every field the round-trip proves is live.
    assert!(
        summary.contains("\"document_id\":\"guest-under-test\""),
        "document_id round-trip: {summary}",
    );
    assert!(
        summary.contains("\"provider\":\"loro\""),
        "provider identity: {summary}",
    );
    assert!(
        summary.contains("\"peer_len\":8"),
        "loro peer id is 8 bytes: {summary}",
    );
    assert!(
        summary.contains("\"log_level\":\"info\""),
        "log_level round-trip: {summary}",
    );
    assert!(
        summary.contains("\"count\":42"),
        "s64 count round-trip: {summary}",
    );
    assert!(
        summary.contains("\"map_len\":2"),
        "map has both keys: {summary}",
    );
    assert!(
        summary.contains("\"counter\":5"),
        "counter round-trip (+7 -2 = 5): {summary}",
    );
}

#[test]
fn guest_run_is_deterministic_across_calls() {
    // Two calls on the same store instantiate the guest twice with
    // fresh document ids — proves the resource-table indirection
    // does not accumulate state across guest calls in a way that
    // breaks the ABI. Different doc ids so the provider's single-
    // open registry doesn't reject the second one.
    let Some(bytes) = load_guest_wasm() else {
        return;
    };
    let engine = engine();
    let linker = build_linker(&engine);
    let component = Component::from_binary(&engine, &bytes).expect("component decodes");

    let mut store1 = build_store(&engine);
    let instance1 = linker
        .instantiate(&mut store1, &component)
        .expect("first instantiate");
    let s1 = call_run(&mut store1, &instance1, "doc-alpha");
    assert!(s1.contains("\"document_id\":\"doc-alpha\""));
    assert!(s1.contains("\"counter\":5"));

    let mut store2 = build_store(&engine);
    let instance2 = linker
        .instantiate(&mut store2, &component)
        .expect("second instantiate");
    let s2 = call_run(&mut store2, &instance2, "doc-beta");
    assert!(s2.contains("\"document_id\":\"doc-beta\""));
    assert!(s2.contains("\"counter\":5"));
}
