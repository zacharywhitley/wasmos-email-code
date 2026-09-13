//! ADR-0031 end-to-end prototype smoke.
//!
// Test invokes the ADR-0031 §Embedder wire-up which is `unsafe` by
// design (raw-pointer install, matching wasmtime's own tls.rs
// pattern). Opt out of the workspace's `unsafe_code=deny` for this
// single call site.
#![allow(unsafe_code)]

//! Loads the fijivm-side `fiji-jit-composed.component.wasm` fixture
//! (produced by `wac compose` from the registrar + recipient halves —
//! see fijivm/scripts/build/fiji-jit-composed.wac), wires wasmos's
//! `host:wasmtime` + ADR-0031 primitive impls onto a `Store<HostState>`,
//! designates the composed instance as its own callback recipient (both
//! registrar and recipient live in the same composed component), and
//! runs the guest's `wasi:cli/run` export.
//!
//! Expected outcome — registrar's main flow succeeds through:
//!   1. resolve_callback_recipient("fiji:jit-loader-recipient") -> Some(1)
//!   2. define_func_with_callback(engine, store, "env",
//!        "fiji_jit_instantiate_into_table", [i32,i32]->[i32], 1, 1)
//!        -> Ok
//!   3. module_compile::from_binary(engine, outer_wat_bytes) -> Ok
//!   4. Instance::instantiate(store, outer) -> Ok
//!   5. instance.get_memory("memory") -> Some
//!   6. instance.get_table("table") -> Some
//!   7. recipient_init::initialize(&memory, &table) -> Ok
//!
//! The register-time slice is exercised end-to-end. The linker-callback
//! itself does not fire in this smoke because the outer module never
//! imports the registered `env.fiji_jit_instantiate_into_table`. That
//! second-stage smoke (guest module imports + calls the callback,
//! exercising the codec + dispatch + reborrow) is a follow-up test.

use std::path::PathBuf;

use wasmos_runtime::internal::{caps, HostState};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

fn fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/adr-0031/fiji-jit-composed.component.wasm");
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_register_time_slice() {
    let fixture = fixture_path();
    if !fixture.exists() {
        panic!(
            "missing ADR-0031 e2e fixture at {}. Regenerate via:\n\
             cd ~/git/fijivm && \\\n\
               cargo build --release --target wasm32-wasip2 -p fiji-jit-loader-host-registrar && \\\n\
               cargo build --release --target wasm32-wasip2 -p fiji-jit-loader-host-recipient && \\\n\
               wac compose scripts/build/fiji-jit-composed.wac \\\n\
                 -d fiji-recipient:cli=<path> -d fiji-registrar:cli=<path> \\\n\
                 -o build/fiji-jit-composed.component.wasm && \\\n\
               cp build/fiji-jit-composed.component.wasm \\\n\
                 ~/git/wasmos/tests/fixtures/adr-0031/",
            fixture.display()
        );
    }

    // Async engine — required for wasmos's default host:wasmtime impls
    // (some are marked `async` in the bindgen block). `async_support` is
    // deprecated in wasmtime 48 (default is now async); leave it out.
    let config = wasmtime::Config::new();
    let engine = Engine::new(&config).expect("engine");

    let component = Component::from_file(&engine, &fixture).expect("load fiji-jit-composed");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the guest");

    // Inherit stdio so the registrar's eprintln! diagnostics reach the
    // test's captured output — critical for debugging the smoke.
    let wasi_ctx = wasmtime_wasi::WasiCtxBuilder::new()
        .inherit_stdio()
        .build();
    let mut store = Store::new(&engine, HostState::with_wasi(wasi_ctx));

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate fiji-jit-composed");

    // ADR-0031 §Recipient identity — designate the composed instance
    // as its own callback recipient. In a real deployment the wasmos
    // manifest would name a distinct recipient component; because
    // this composed bundles registrar + recipient the same instance
    // plays both roles.
    {
        let host_state: &mut HostState = store.data_mut();
        host_state
            .callback_recipient_uris
            .insert("fiji:jit-loader-recipient".to_string(), 1);
        host_state.callback_recipients.insert(1, instance);
        host_state.next_callback_recipient_cap = 1;
    }

    // ADR-0031 §Embedder wire-up — install the outer store's raw
    // pointer in the callback-dispatch TLS BEFORE running the guest
    // future. This is the ADR-0031 §Path (a) mechanic: linker-callback
    // closures inside nested-wasm execution reborrow &mut Store<HostState>
    // via `callback_dispatch_tls::try_get` to invoke the recipient's
    // handle-linker-callback export.
    //
    // In production this happens inside wasmos's `invoke_with_scope`;
    // the test installs the same way manually so the second-stage
    // smoke (guest imports + calls the registered callback) exercises
    // the full dispatch path end-to-end.
    let raw_ptr = std::ptr::NonNull::from(&mut store);
    let _tls_guard =
        unsafe { wasmos_runtime::callback_dispatch_tls::install_raw(raw_ptr) };

    // Run the composed component's wasi:cli/run — this fires the
    // registrar's main. Registrar drives through: resolve ->
    // define_func_with_callback -> outer-module compile + instantiate
    // -> get_memory/get_table -> recipient_init::initialize ->
    // inner-module compile + instantiate + call, which invokes the
    // registered callback and exercises the full dispatch chain.
    let cmd = wasmtime_wasi::p2::bindings::Command::new(&mut store, &instance)
        .expect("bind wasmtime_wasi Command against composed component");

    let guest_result = cmd
        .wasi_cli_run()
        .call_run(&mut store)
        .await
        .expect("wasi:cli/run.run call succeeded at the host level");

    // Guest exited without a trap. The register-time slice ran
    // through the composed component's main — if `guest_result` is
    // Ok(()) the registrar's flow completed successfully; if Err(())
    // the guest signaled failure via wasi:cli/exit.
    assert_eq!(
        guest_result,
        Ok(()),
        "fiji-jit-composed's wasi:cli/run should complete successfully; \
         guest returned Err(()) — check stderr diagnostics for the failure step"
    );
}
