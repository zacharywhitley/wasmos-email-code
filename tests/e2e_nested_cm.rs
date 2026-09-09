//! End-to-end acceptance test for wasm-cm integration Phases 3 & 4.
//!
//! Composes guest-demo-nested-cm (calls Component::from_bytes on an
//! embedded inner component, then Instance::from_component + invoke)
//! with adapter-wasm-cm (portable component-model, runtime-guest inside)
//! and adapter-wasmtime (core), then drives through the Rust
//! wasmos-runtime host.
//!
//! Fixture rebuild recipe:
//!
//!   cargo component build --release \
//!     --package guest-demo-nested-cm \
//!     --package adapter-wasm-cm \
//!     --package adapter-wasmtime
//!
//!   wac plug \
//!     --plug target/wasm32-wasip1/release/adapter_wasm_cm.wasm \
//!     target/wasm32-wasip1/release/guest_demo_nested_cm.wasm \
//!     -o /tmp/intermediate_cm.wasm
//!
//!   wac plug \
//!     --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \
//!     /tmp/intermediate_cm.wasm \
//!     -o tests/e2e-fixtures/composed_nested_cm.wasm
//!
//! The two-step compose is required because both adapter-wasm-cm and
//! adapter-wasmtime export component-model; a single wac invocation
//! rejects the overlap. Layering: wasm-cm first satisfies the guest's
//! component-model import (which leaves core unsatisfied on the
//! adapter-wasm-cm side), then wasmtime plugs the remaining core.
//!
//! Return-code contract on the guest:
//!   +N (positive)  → inner component returned N (success)
//!   -1             → Component::from_bytes failed
//!   -2             → Instance::from_component failed
//!   -3             → Instance::invoke failed
//!   -4             → invoke returned empty result
//!   -5             → invoke returned unexpected shape

use std::path::PathBuf;

use wasmos_runtime::internal::{caps, HostState};
use wasmos_runtime::load_runtime_guest_bytes;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

fn composed_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/e2e-fixtures/composed_nested_cm.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_nested_component_via_adapter_wasm_cm() {
    let fixture = composed_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing composed fixture at {}. See file docstring for rebuild recipe.",
            fixture.display()
        );
    }

    let engine = Engine::default();
    let component =
        Component::from_file(&engine, &fixture).expect("load composed nested-cm component");

    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("load runtime-guest.wasm — build it in wasm-cm first");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the adapter");
    // Current adapter-wasm-cm imports `wasmcm:host/*` — the rebuild
    // of `tests/e2e-fixtures/composed_nested_cm.wasm` on 2026-09-09
    // picked up those imports. Same wiring as
    // `e2e_nested_cm_portable.rs` and `e2e_nested_cm_async.rs`.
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
        .expect("instantiate composed nested-cm component");

    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("find `run` export");

    let (result,) = run.call_async(&mut store, ()).await.expect("call run");

    match result {
        42 => { /* inner-noop's answer() = 42 — full loop closed */ }
        -1 => panic!("Component::from_bytes failed"),
        -2 => panic!("Instance::from_component failed"),
        -3 => panic!("Instance::invoke failed"),
        -84 => panic!("invoke returned empty result — codec dropped the return"),
        -85 => panic!("invoke returned unexpected shape — codec decode bug"),
        other => panic!("unexpected result {other} — expected 42 from inner-noop's answer()"),
    }
}
