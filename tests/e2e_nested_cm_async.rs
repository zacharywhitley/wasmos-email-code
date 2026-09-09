//! End-to-end for `wasmos:runtime/component-model.instance.invoke-async`
//! (docs/wasip3-plan.md §4 acceptance).
//!
//! Sibling of `e2e_nested_cm.rs`. That test drives a nested-CM guest
//! through sync `Instance::invoke`; this test drives the same
//! pipeline through `Instance::invoke_async`, which on adapter-wasmtime
//! routes through `host:wasmtime/component-func.call-async` and lands
//! on `wasmtime::component::Func::call_async` (Phase 7 real body per
//! `crates/adapter-wasmtime/src/lib.rs::invoke_via`).
//!
//! Fixture rebuild recipe:
//!
//!   cargo component build --release \
//!     --package guest-demo-nested-cm-async \
//!     --package adapter-wasmtime
//!   just build-adapter-wasm-cm
//!
//!   wac plug \
//!     --plug target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm \
//!     target/wasm32-wasip1/release/guest_demo_nested_cm_async.wasm \
//!     -o /tmp/intermediate_cm_async.wasm
//!
//!   wac plug \
//!     --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \
//!     /tmp/intermediate_cm_async.wasm \
//!     -o tests/e2e-fixtures/composed_nested_cm_async.wasm
//!
//! The two-step compose is identical to `e2e_nested_cm.rs`'s reason
//! — both adapters export component-model; a single wac invocation
//! rejects the overlap, so wasm-cm satisfies component-model first
//! and wasmtime plugs the remaining core.
//!
//! Return-code contract on the guest (mirrors the sync sibling):
//!   +N (positive)  → inner component returned N (success)
//!   -1x             → Component::from_bytes failed (category x)
//!   -2x             → Instance::from_component failed
//!   -3x             → Instance::invoke_async failed
//!   -84             → invoke returned empty result
//!   -85             → invoke returned unexpected shape

use std::path::PathBuf;

use wasmos_runtime::internal::{caps, HostState};
use wasmos_runtime::load_runtime_guest_bytes;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

fn composed_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/e2e-fixtures/composed_nested_cm_async.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_nested_component_via_invoke_async() {
    let fixture = composed_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing composed async fixture at {}. See file docstring for rebuild recipe.",
            fixture.display()
        );
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &fixture)
        .expect("load composed nested-cm-async component");

    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("load runtime-guest.wasm — build it in wasm-cm first");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the adapter");
    // Current adapter-wasm-cm imports `wasmcm:host/*` — same
    // portable-path wiring as `e2e_nested_cm_portable.rs`. Requires
    // HostState::with_engine + with_runtime_guest_bytes before
    // wasmcm:host/component-runtime becomes real (otherwise
    // Component::from_bytes returns Unsupported).
    caps::wasmcm_host(&mut linker).expect("wire wasmcm:host/core-engine");
    caps::wasmcm_component_runtime(&mut linker)
        .expect("wire wasmcm:host/component-runtime");

    let state = HostState::new()
        .with_engine(engine.clone())
        .with_runtime_guest_bytes(&runtime_guest_bytes)
        .expect("instantiate runtime-guest");

    let mut store = Store::new(&engine, state);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate composed nested-cm-async component");

    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("find `run` export");

    let (result,) = run.call_async(&mut store, ()).await.expect("call run");

    match result {
        42 => { /* inner-noop's answer() = 42 — full loop closed */ }
        -17..=-10 => panic!(
            "Component::from_bytes failed with category offset {} \
             (see err_sentinel in guest lib.rs)",
            -result % 10
        ),
        -27..=-20 => panic!("Instance::from_component failed (offset {})", -result % 10),
        -37..=-30 => panic!("Instance::invoke_async failed (offset {})", -result % 10),
        -84 => panic!("invoke_async returned empty result — codec dropped the return"),
        -85 => panic!("invoke_async returned unexpected shape — codec decode bug"),
        other => panic!("unexpected result {other} — expected 42 from inner-noop's answer()"),
    }
}

/// Static shape check: the compiled adapter-wasmtime.wasm exposes
/// `invoke-async` on `wasmos:runtime/component-model.instance` at the
/// WIT surface. Runs whenever the adapter has been built by
/// `cargo component build -p adapter-wasmtime`; skips cleanly when
/// the artefact isn't present (matches the pattern
/// `e2e_nested_cm.rs` uses for its composed fixture).
///
/// Not `#[ignore]`d — this is a genuine assertion about the shipped
/// WIT surface, independent of the guest-observable async work.
#[test]
fn adapter_wasmtime_exposes_invoke_async_at_wit_surface() {
    let candidates = [
        "target/wasm32-unknown-unknown/wasm-release/adapter_wasmtime.wasm",
        "target/wasm32-unknown-unknown/debug/adapter_wasmtime.wasm",
    ];
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let artefact = candidates
        .iter()
        .map(|p| manifest_dir.join(p))
        .find(|p| p.exists());
    let Some(artefact) = artefact else {
        eprintln!(
            "skipping: no adapter_wasmtime.wasm under target/. \
             Run `cargo component build -p adapter-wasmtime` first."
        );
        return;
    };

    let output = std::process::Command::new("wasm-tools")
        .arg("component")
        .arg("wit")
        .arg(&artefact)
        .output()
        .expect(
            "wasm-tools on PATH — install from \
                 https://github.com/bytecodealliance/wasm-tools",
        );

    assert!(
        output.status.success(),
        "wasm-tools component wit failed on {}:\n{}",
        artefact.display(),
        String::from_utf8_lossy(&output.stderr)
    );

    let wit_text = String::from_utf8(output.stdout).expect("wasm-tools output is UTF-8");
    assert!(
        wit_text.contains("invoke-async: func("),
        "expected `invoke-async` on wasmos:runtime/component-model.instance in \
         adapter-wasmtime's WIT surface — did the WIT edit revert unintentionally? \
         Component WIT extract was:\n{wit_text}"
    );
}
