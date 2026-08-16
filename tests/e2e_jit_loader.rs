//! End-to-end integration test for F-Wasmos-Guest-JIT-Loader.
//!
//! Loads the `guest-demo-jit-loader.wasm` component (built via
//! `cargo component build --release --package guest-demo-jit-loader`),
//! wires the wasmos native `host:wasmtime` implementation, invokes the
//! guest's `run()` export, and asserts the install index it returns.
//!
//! Unlike `e2e_smoke.rs`, this test does NOT go through `wac plug` —
//! the guest imports `host:wasmtime` directly, satisfied by the host at
//! link time. No composition step needed.
//!
//! Parallel-realization proof for
//! [F-JIT-Loader-Java-Reference r.5.f](https://github.com/tegmentum/fiji/blob/main/doctrine/specs/f-jit-loader-java-reference-r5f-parity-pass-2026-07-27.md)
//! (Fiji's JVM-hosted realization via wasmtime4j Caller<T>). Same
//! install semantics, different tier: guest-driven via WIT vs
//! host-driven via JNI.

#![allow(deprecated)]

use std::path::PathBuf;

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmos_runtime::internal::{caps, HostState};

fn guest_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("target/wasm32-wasip1/release/guest_demo_jit_loader.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_jit_loader_installs_inner_funcref_into_outer_table() {
    let fixture = guest_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing guest fixture at {}. Regenerate via:\n\
             cargo component build --release --package guest-demo-jit-loader",
            fixture.display()
        );
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &fixture)
        .expect("load guest-demo-jit-loader component");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    // wit-bindgen-rt's default cdylib pulls wasi:cli/environment (and a few
    // sibling p2 interfaces) — wire the WASI p2 impls so instantiate_async
    // resolves them.
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the guest");

    let mut store = Store::new(&engine, HostState::new());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate guest-demo-jit-loader");

    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("find `run` export on guest-demo-jit-loader");

    let (result,) = run.call_async(&mut store, ()).await.expect("call run");

    // Expected: 1 = install index (outer.table's WAT-declared initial size).
    // Any negative value is a guest-side error path — see world.wit for the
    // error-code table.
    assert_eq!(
        result, 1,
        "guest-demo-jit-loader.run() should return install index 1 \
         (see world.wit for negative-code error catalog); \
         got {result}"
    );
}
