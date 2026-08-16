//! End-to-end smoke test for wasm-cm integration Phases 1-3.
//!
//! Composes guest-demo-portable with adapter-wasmtime via wac plug at build
//! time (see build_composed_fixture), loads the result in wasmtime, calls
//! guest.run(), asserts the return value is 42.
//!
//! Validates the whole loop: WIT split (Phase 1), consumer repairs, real
//! adapter-wasmtime core impl (Phase 2) all working through a real
//! wasmtime host.
//!
//! Does NOT exercise adapter-wasm-cm's Component::from_bytes end-to-end
//! yet — guest-demo-portable only creates a Runtime, doesn't nest a
//! component. A guest that calls Component::from_bytes on an embedded
//! nested component would drive adapter-wasm-cm's full path; that's Phase-4-
//! shaped work.

#![allow(deprecated)]

use std::path::PathBuf;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmos_runtime::internal::{caps, HostState};

fn composed_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/e2e-fixtures/composed_wasmtime.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_guest_portable_runs_via_adapter_wasmtime() {
    let fixture = composed_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing composed fixture at {}. Regenerate via:\n\
             cargo component build --release --package guest-demo-portable --package adapter-wasmtime\n\
             wac plug --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \\\n\
                      target/wasm32-wasip1/release/guest_demo_portable.wasm \\\n\
                      -o tests/e2e-fixtures/composed_wasmtime.wasm",
            fixture.display()
        );
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &fixture)
        .expect("load composed component");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the adapter");

    let mut store = Store::new(&engine, HostState::new());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate composed component");

    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("find `run` export");

    let (result,) = run.call_async(&mut store, ()).await.expect("call run");

    assert_eq!(result, 42, "guest-demo-portable.run() should return 42");
}
