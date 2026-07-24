//! Smoke tests for `wasmcm-cm-host-rust`.
//!
//! 1. Compile-time: `add_to_linker` accepts a store-state that
//!    implements `CoreEngineView`.
//! 2. Runtime: build a trivial core-Wasm module via WAT, drive it
//!    through the bindgen-generated `ce::Host` trait impl, and
//!    assert the return value round-trips.

use wasmcm_cm_host::bindings::wasmcm::host::core_engine as ce;
use wasmcm_cm_host::{add_to_linker, CoreEngineHostView, CoreEngineView};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Config, Engine};

struct S {
    engine: Engine,
    table: ResourceTable,
}

impl CoreEngineView for S {
    fn engine(&self) -> &Engine {
        &self.engine
    }
    fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    Engine::new(&cfg).unwrap()
}

#[test]
fn add_to_linker_succeeds() {
    let engine = engine();
    let mut linker: Linker<S> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("add_to_linker");
}

#[test]
fn compile_instantiate_call_answer_via_host_trait() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
        dispatcher: None,
    };

    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let module = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes)
        .expect("compile");
    let instance = <CoreEngineHostView as ce::Host>::instantiate(&mut view, module, vec![])
        .expect("instantiate");
    let func = <CoreEngineHostView as ce::Host>::instance_export_func(
        &mut view,
        instance,
        "answer".to_string(),
    )
    .expect("instance_export_func")
    .expect("export present");
    let results = <CoreEngineHostView as ce::Host>::call(&mut view, func, vec![])
        .expect("call");
    assert_eq!(results.len(), 1);
    match &results[0] {
        ce::CoreValue::I32(v) => assert_eq!(*v, 42),
        other => panic!("unexpected return: {other:?}"),
    }
}

#[test]
fn module_exports_reports_the_export() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = CoreEngineHostView {
        engine: engine.clone(),
        table: &mut table,
        dispatcher: None,
    };

    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();
    let module = <CoreEngineHostView as ce::Host>::compile(&mut view, bytes).unwrap();
    let exports = <CoreEngineHostView as ce::Host>::module_exports(&mut view, module);
    assert!(exports.iter().any(|(name, _)| name == "answer"));
}
