// Integration test for the ADR-0029 escape-hatch bridge wiring the
// abstraction-side TVM handler onto a consumer-owned wasmtime Linker.
//
// Pre-Arc-B this test verified the (now-retired) wasmtime bindgen
// helpers `wasmos_host_primitives::tvm::{add_tvm_runtime_to_linker,
// add_tvm_runtime_to_linker_with_tiered_vm}` accepted a `Linker<T>`.
// Those helpers are gone; the abstraction path shipping in
// `wasmos_host_primitives::tvm::HostTvmRuntime` is
// installed onto a wasmtime linker via
// `wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`.
//
// The unit tests inside `wasmos_host_primitives::tvm`
// cover the handler's own branches (null handle, oversize len,
// list-length mismatch, empty-lists, basic-path fallback, tiered-VM
// upgrade). Full end-to-end coverage — abstraction handler + escape-
// hatch bridge + real wasmtime component → guest calls
// `session::load-by-handle` → satisfier reads region + spool-loads —
// lives in the sibling binaries `tvm-tiered-native-host` (wasmtime +
// guest wasm) and `tvm-tiered-demo` (Rust-level SyncHostCall dispatch).
//
// This test complements them by exercising the seam those don't
// reach in a plain `cargo test` run: the type surface of
// `install_host_call<S>` accepting an `Arc<dyn SyncHostCall>` built
// from `HostTvmRuntime`, against a consumer-owned `Linker<S>`. A
// signature drift in either half would surface here as a compile
// error before it hit the bench binaries.

use std::sync::Arc;

use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine};

use tvm_wasmtime::SharedTvmHost;
use wasmos_host_primitives::tvm::{HostTvmRuntime, INTERFACE_NAME};
use wasmos_runtime_api::SyncHostCall;

/// Trivial consumer store data — the abstraction handler owns its own
/// state, so nothing about `HostTvmRuntime` needs to live here.
struct TieredVmHostState;

/// Empty component — imports nothing, exports nothing. Chosen because
/// `install_host_call` is a documented no-op when the component
/// doesn't import the interface being installed; that no-op path is
/// what this test exercises. The type surface of the call
/// (`Linker<S>` + `Arc<dyn SyncHostCall>` + `INTERFACE_NAME`) is the
/// interesting bit — if any of those drift, this test fails to
/// compile before shipping.
///
/// Full end-to-end coverage against a component that DOES import
/// `host:tvm-runtime/runtime@0.1.0` lives in
/// `tvm-tiered-native-host` (`crates/tvm-tiered-native-host`) which
/// instantiates the real `tvm-tiered-smoke-guest` wasm and calls
/// `wasi:cli/run.run()` through it.
const EMPTY_COMPONENT_WAT: &str = r#"
(component)
"#;

fn make_engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    Engine::new(&config).expect("wasmtime Engine::new")
}

#[test]
fn install_host_call_accepts_host_tvm_runtime_handler() {
    let engine = make_engine();
    let component = Component::new(&engine, EMPTY_COMPONENT_WAT).expect("empty component");
    let mut linker: Linker<TieredVmHostState> = Linker::new(&engine);

    let handler: Arc<dyn SyncHostCall> = Arc::new(HostTvmRuntime::new());
    wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call::<TieredVmHostState>(
        &engine,
        &mut linker,
        &component,
        INTERFACE_NAME,
        handler,
    )
    .expect("install_host_call: basic-path handler + empty component → no-op");
}

#[test]
fn install_host_call_accepts_tiered_vm_handler() {
    let engine = make_engine();
    let component = Component::new(&engine, EMPTY_COMPONENT_WAT).expect("empty component");
    let mut linker: Linker<TieredVmHostState> = Linker::new(&engine);

    let handler: Arc<dyn SyncHostCall> =
        Arc::new(HostTvmRuntime::new().with_tiered_vm(SharedTvmHost::new()));
    wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call::<TieredVmHostState>(
        &engine,
        &mut linker,
        &component,
        INTERFACE_NAME,
        handler,
    )
    .expect("install_host_call: tiered-VM handler + empty component → no-op");
}

#[test]
fn install_host_call_no_op_survives_repeat_registration() {
    // Two back-to-back installs against the same linker should each
    // succeed — the no-op path leaves the linker untouched, so a
    // second registration doesn't collide with a phantom entry from
    // the first. Guards against a regression where the bridge would
    // partially wire something even in the no-op branch.
    let engine = make_engine();
    let component = Component::new(&engine, EMPTY_COMPONENT_WAT).expect("empty component");
    let mut linker: Linker<TieredVmHostState> = Linker::new(&engine);

    for _ in 0..2 {
        let handler: Arc<dyn SyncHostCall> =
            Arc::new(HostTvmRuntime::new().with_tiered_vm(SharedTvmHost::new()));
        wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call::<TieredVmHostState>(
            &engine,
            &mut linker,
            &component,
            INTERFACE_NAME,
            handler,
        )
        .expect("install_host_call: repeat no-op registration");
    }
}
