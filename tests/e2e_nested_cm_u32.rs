//! Type-aware Value coercion acceptance test.
//!
//! Companion to e2e_nested_cm — validates that adapter-wasmtime's
//! InstanceRes::invoke consults param-kinds and coerces VI32 -> CvU32
//! when the target function expects u32. Without the coercion, the
//! wasmtime call would fail with a type mismatch and surface as
//! Internal via map_host_err.
//!
//! Fixture rebuild recipe:
//!
//!   cargo component build --release \
//!     --package guest-demo-nested-cm-u32 \
//!     --package adapter-wasmtime
//!
//!   wac plug \
//!     --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \
//!     target/wasm32-wasip1/release/guest_demo_nested_cm_u32.wasm \
//!     -o tests/e2e-fixtures/composed_nested_cm_u32.wasm
//!
//! Guest calls `add: func(u32, u32) -> u32` with VI32(5) + VI32(7);
//! expected result is 12.

#![allow(deprecated)]

use std::path::PathBuf;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmos_runtime::{caps, HostState};

fn composed_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/e2e-fixtures/composed_nested_cm_u32.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_nested_cm_u32_signature_coerces() {
    let fixture = composed_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing composed fixture at {}. See file docstring for rebuild recipe.",
            fixture.display()
        );
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &fixture)
        .expect("load composed nested-cm-u32 component");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the adapter");

    let mut store = Store::new(&engine, HostState::new());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate composed nested-cm-u32 component");

    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("find `run` export");

    let (result,) = run.call_async(&mut store, ()).await.expect("call run");

    match result {
        12 => { /* add(5, 7) = 12 — u32 signature coercion works */ }
        -13 => panic!("Component::from_bytes returned InvalidArgument"),
        -23 => panic!("Instance::from_component returned InvalidArgument"),
        -33 => panic!("Instance::invoke returned InvalidArgument — coercion failed"),
        -37 => panic!("Instance::invoke returned Internal — coercion still missing"),
        -84 => panic!("invoke returned empty result — codec dropped the return"),
        -85 => panic!("invoke returned unexpected shape — codec decode bug"),
        other => panic!(
            "unexpected result {other} — expected 12 from add(5,7)"
        ),
    }
}
