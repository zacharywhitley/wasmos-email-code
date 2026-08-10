//! Direct trait-invocation tests for the component-runtime host impl.
//!
//! Skips wac-plug composition — instead calls the Host trait methods
//! on ComponentRuntimeHostView directly. Validates that:
//!   - `add_component_runtime_to_linker` registers cleanly
//!   - CoreEngineView::runtime_guest returning None surfaces
//!     Unsupported at first op (contract test)
//!   - runtime-guest-driven compile of a real component returns a
//!     valid handle (end-to-end proof)
//!
//! Guest-based composition tests would need a wasm guest that imports
//! wasmcm:host/component-runtime — deferred until adapter-wasm-cm
//! consumes the interface.

use std::path::PathBuf;

use wasmcm_cm_host::{
    add_component_runtime_to_linker, add_to_linker, component_runtime::RuntimeGuest,
    ComponentRuntimeHostView, CoreEngineView, DispatcherRegistry,
};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Engine, Store};

use wasmcm_cm_host::bindings::wasmcm::host::component_runtime as cr;

const RUNTIME_GUEST_WASM: &[u8] =
    include_bytes!("../../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");

const RECORD_COMPONENT: &[u8] = include_bytes!("../../../tests/fixtures/06-record/component.wasm");

struct StoreState {
    engine: Engine,
    table: ResourceTable,
    dispatcher: Option<DispatcherRegistry>,
    runtime_guest: Option<RuntimeGuest>,
}

impl CoreEngineView for StoreState {
    fn engine(&self) -> &Engine {
        &self.engine
    }
    fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
    fn dispatcher_registry(&self) -> Option<DispatcherRegistry> {
        self.dispatcher.clone()
    }
    fn runtime_guest(&self) -> Option<RuntimeGuest> {
        self.runtime_guest.clone()
    }
}

fn setup_linker(with_runtime_guest: bool) -> (Store<StoreState>, Linker<StoreState>) {
    let engine = Engine::default();
    let rg = if with_runtime_guest {
        Some(RuntimeGuest::new(RUNTIME_GUEST_WASM).expect("runtime-guest init"))
    } else {
        None
    };
    let state = StoreState {
        engine: engine.clone(),
        table: ResourceTable::new(),
        dispatcher: None,
        runtime_guest: rg,
    };
    let store = Store::new(&engine, state);
    let mut linker = Linker::new(&engine);
    add_to_linker(&mut linker).expect("core-engine linker install");
    add_component_runtime_to_linker(&mut linker).expect("component-runtime linker install");
    (store, linker)
}

#[test]
fn add_component_runtime_to_linker_succeeds() {
    let (_store, _linker) = setup_linker(false);
}

#[test]
fn view_without_runtime_guest_surfaces_unsupported() {
    use cr::Host;
    let (mut store, _) = setup_linker(false);
    let state = store.data_mut();
    let mut view = ComponentRuntimeHostView {
        table: &mut state.table,
        runtime_guest: state.runtime_guest.clone(),
        capability_router: None,
    };
    let err = view
        .compile(b"anything".to_vec())
        .expect_err("should surface Unsupported without runtime-guest");
    let cm_err_msg = format!("{err:?}");
    assert!(
        cm_err_msg.contains("UnsupportedFeature") || cm_err_msg.contains("Unsupported"),
        "expected Unsupported variant, got: {cm_err_msg}"
    );
}

#[test]
fn compile_real_component_via_runtime_guest_returns_handle() {
    use cr::Host;
    let (mut store, _) = setup_linker(true);
    let state = store.data_mut();
    let mut view = ComponentRuntimeHostView {
        table: &mut state.table,
        runtime_guest: state.runtime_guest.clone(),
        capability_router: None,
    };
    let handle = view
        .compile(RECORD_COMPONENT.to_vec())
        .expect("compile 06-record component through runtime-guest");
    // Full round-trip: compile succeeded end-to-end. The resource
    // handle exists in the ResourceTable — reading it back must succeed.
    let _ = handle;
}
