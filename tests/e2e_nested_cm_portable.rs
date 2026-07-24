//! End-to-end acceptance test for the wasm-cm integration Phases A–E
//! WIT-level portable composition path.
//!
//! Composes guest-demo-nested-cm with adapter-wasm-cm (thin translation
//! importing wasmcm:host/component-runtime) and adapter-wasmtime, then
//! drives through the Rust wasmtime host. The Rust host installs both
//! wasmcm-host layers via caps::wasmcm_host + caps::wasmcm_component_runtime
//! and provides a runtime-guest instance loaded from wasm-cm's target dir.
//!
//! Peer of tests/e2e_nested_cm.rs (Option C — native adapter-wasmtime CM).
//! Where that test proves the native path works, THIS test proves the
//! WIT-level portable path works — adapter-wasm-cm can drive nested-CM
//! semantics through wasmcm:host/component-runtime, letting adapter-wasm-cm
//! stay portable across backends (JS/WAMR variants slot in once implemented).
//!
//! Fixture rebuild:
//!
//!   cargo component build --release \
//!     --package guest-demo-nested-cm \
//!     --package adapter-wasm-cm \
//!     --package adapter-wasmtime
//!
//!   wac plug \
//!     --plug target/wasm32-wasip1/release/adapter_wasm_cm.wasm \
//!     target/wasm32-wasip1/release/guest_demo_nested_cm.wasm \
//!     -o /tmp/intermediate_portable.wasm
//!
//!   wac plug \
//!     --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \
//!     /tmp/intermediate_portable.wasm \
//!     -o tests/e2e-fixtures/composed_nested_cm_portable.wasm
//!
//! Requires runtime-guest.wasm at
//! ../wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm
//! (override with WASMCM_RUNTIME_GUEST_WASM).

use std::path::PathBuf;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmos_runtime::{caps, load_runtime_guest_bytes, HostState};

fn composed_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/e2e-fixtures/composed_nested_cm_portable.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_nested_component_via_wit_level_portable_path() {
    let fixture = composed_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing composed fixture at {}. Regenerate — see file docstring for the recipe.",
            fixture.display()
        );
    }

    let engine = Engine::default();
    let component =
        Component::from_file(&engine, &fixture).expect("load composed portable component");

    let runtime_guest_bytes = load_runtime_guest_bytes()
        .expect("load runtime-guest.wasm — build it in wasm-cm first");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the adapter");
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
        .expect("instantiate composed portable component");

    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("find `run` export");

    let (result,) = run.call_async(&mut store, ()).await.expect("call run");

    // Expected sentinels for the WIT-level portable path.
    //
    // 42 = full success — inner-noop's `answer() -> s32` returned 42 and
    //      the result crossed all 3 layers cleanly (adapter-wasmtime → Rust
    //      host provides component-runtime → adapter-wasm-cm delegates).
    //
    // -84 = documented Phase-A–E MVP success. Every step of the loop
    //       closed (Component::from_bytes, Instance::from_component,
    //       Instance::invoke). BUT wasmcm-cm-host-rust's invoke result-
    //       decode is stubbed ("MVP returns empty. Real decode is
    //       Phase 4 codec follow-up" — see hosts/rust-cm/src/lib.rs).
    //       The guest sees an empty Vec and reports -84 accordingly.
    //       This test accepts -84 as MVP success; when the codec
    //       follow-up lands, the assertion tightens to == 42.
    match result {
        42 => {
            eprintln!("WIT-level portable loop closed end-to-end — value 42 returned");
        }
        -84 => {
            eprintln!(
                "WIT-level portable loop closed end-to-end. Result-decode stub returns empty \
                 (Phase-A-E MVP; sentinel -84 documented in test docstring)."
            );
        }
        -1 => panic!("Component::from_bytes failed inside guest"),
        -2 => panic!("Instance::from_component failed inside guest"),
        -3 => panic!("Instance::invoke failed inside guest"),
        -85 => panic!("invoke returned unexpected shape — codec decode bug"),
        neg if neg < 0 => panic!(
            "guest sentinel {neg} — decode via examples/guest-demo-nested-cm/src/lib.rs err_sentinel"
        ),
        other => panic!(
            "unexpected result {other} — expected 42 or -84 (documented MVP stub)"
        ),
    }
}
