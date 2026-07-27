//! Smoke tests for `wasmcm-cm-host-wamr`.
//!
//! 1. Compile-time: `add_to_linker` accepts a store-state that
//!    implements `WamrCoreEngineView`.
//! 2. Default-build runtime: compile/instantiate/call all report
//!    `Unsupported` with a clear diagnostic.
//! 3. `--features wamr` runtime tests are `#[ignore]` — they need
//!    WAMR's C sources built (cmake + toolchain), which we don't
//!    wire into CI at this milestone.

use wasmcm_cm_host_wamr::bindings::wasmcm::host::core_engine as ce;
use wasmcm_cm_host_wamr::{
    add_to_linker, new_dispatcher_registry, DispatcherPool, DispatcherRegistry,
    WamrCoreEngineHostView, WamrCoreEngineView,
};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Config, Engine};

struct S {
    engine: Engine,
    table: ResourceTable,
    dispatcher: DispatcherRegistry,
    pool: std::sync::Arc<DispatcherPool>,
}

impl WamrCoreEngineView for S {
    fn engine(&self) -> &Engine {
        &self.engine
    }
    fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
    fn dispatcher_registry(&self) -> Option<DispatcherRegistry> {
        Some(self.dispatcher.clone())
    }
    fn dispatcher_pool(&self) -> Option<std::sync::Arc<DispatcherPool>> {
        Some(self.pool.clone())
    }
}

fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    Engine::new(&cfg).unwrap()
}

fn fresh_view<'a>(engine: &Engine, table: &'a mut ResourceTable) -> WamrCoreEngineHostView<'a> {
    WamrCoreEngineHostView {
        engine: engine.clone(),
        table,
        dispatcher: Some(new_dispatcher_registry()),
        pool: Some(std::sync::Arc::new(DispatcherPool::new())),
    }
}

#[test]
fn add_to_linker_succeeds() {
    let engine = engine();
    let mut linker: Linker<S> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("add_to_linker");
}

#[test]
fn default_build_compile_reports_unsupported() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = fresh_view(&engine, &mut table);

    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let result = <WamrCoreEngineHostView as ce::Host>::compile(&mut view, bytes);
    #[cfg(not(feature = "wamr"))]
    match result {
        Err(ce::Error::UnsupportedFeature(msg)) => {
            assert!(
                msg.contains("--features wamr"),
                "diagnostic should name the feature gate: {msg}"
            );
        }
        other => panic!("expected UnsupportedFeature under default build, got {other:?}"),
    }
    #[cfg(feature = "wamr")]
    assert!(result.is_ok(), "compile should succeed under --features wamr");
}

#[test]
fn engine_capabilities_reports_interp_defaults() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = fresh_view(&engine, &mut table);
    let caps = <WamrCoreEngineHostView as ce::Host>::query_engine_capabilities(&mut view);
    // WAMR interp baseline — matches ADR-013's function-by-function
    // table. Bulk-memory + multi-value + reference-types on;
    // SIMD/GC/memory64/tail-call off.
    assert!(caps.multi_value);
    assert!(caps.reference_types);
    assert!(caps.bulk_memory);
    assert!(!caps.simd);
    assert!(!caps.gc);
    assert!(!caps.tail_call);
}

#[test]
fn dispatcher_pool_capacity_matches_adr() {
    let pool = DispatcherPool::new();
    for i in 0..wasmcm_cm_host_wamr::POOL_SIZE {
        assert!(pool.reserve(i as u64).is_ok());
    }
    // Overflow surfaces the pool ceiling per ADR-013 Blocker 2.
    assert!(pool.reserve(9999).is_err());
}

#[test]
#[ignore = "requires --features wamr and WAMR C sources built via cmake"]
fn wamr_compile_instantiate_call_answer() {
    let engine = engine();
    let mut table = ResourceTable::new();
    let mut view = fresh_view(&engine, &mut table);

    let wat = br#"
        (module
          (func (export "answer") (result i32)
            i32.const 42))
    "#;
    let bytes = wat::parse_bytes(wat).unwrap().into_owned();

    let module = <WamrCoreEngineHostView as ce::Host>::compile(&mut view, bytes)
        .expect("compile");
    let instance = <WamrCoreEngineHostView as ce::Host>::instantiate(&mut view, module, vec![])
        .expect("instantiate");
    let func = <WamrCoreEngineHostView as ce::Host>::instance_export_func(
        &mut view,
        instance,
        "answer".to_string(),
    )
    .expect("instance_export_func")
    .expect("export present");
    let results = <WamrCoreEngineHostView as ce::Host>::call(&mut view, func, vec![])
        .expect("call");
    assert_eq!(results.len(), 1);
    match &results[0] {
        ce::CoreValue::I32(v) => assert_eq!(*v, 42),
        other => panic!("unexpected return: {other:?}"),
    }
}
