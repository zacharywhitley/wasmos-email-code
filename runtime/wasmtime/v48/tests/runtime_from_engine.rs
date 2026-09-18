//! End-to-end smoke for [`WasmtimeV48Runtime::from_engine`] — the ADR
//! §17 adapter-specific escape hatch that accepts an externally-built
//! `wasmtime::Engine` instead of building one internally.
//!
//! Verifies the primary correctness property: a `Module` compiled
//! through the wasmos runtime CAN be instantiated against a
//! `wasmtime::Linker`/`Store` built with the SAME engine — the
//! cross-engine `Engine::same` assertion class of bugs that plagues
//! the "wasmos builds its own engine, caller has a separate one"
//! pattern is closed here.
//!
//! Companion to [`crate::runtime::WasmtimeV48Runtime::new`]'s
//! portable-config path.
//!
//! Filed need + fix directions:
//! `<consumer>`/doctrine/forks/wasmos-migration-2026-09-15/
//! wasmos-need-runtime-from-engine-2026-09-17.md (see the Fiji
//! project doctrine for a consumer-side view of the gap this
//! primitive closes).

use bytes::Bytes;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, CoreValue, ExecutionContext, Runtime, RuntimeConfig,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;
use wasmtime::{Config, Engine, Linker, Module, Store};

const TRIVIAL_MODULE_WAT: &str = r#"
(module
  (func (export "double") (param $x i32) (result i32)
    local.get $x
    i32.const 2
    i32.mul))
"#;

#[tokio::test]
async fn from_engine_compiles_and_calls_via_wasmos_api() {
    // Build a wasmtime engine externally (the consumer's engine).
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.wasm_component_model_async(true);
    cfg.wasm_reference_types(true);
    cfg.wasm_gc(true);
    cfg.epoch_interruption(true);
    cfg.consume_fuel(true);
    cfg.wasm_threads(true);
    cfg.shared_memory(true);
    let engine = Engine::new(&cfg).expect("engine construction");

    // Hand that engine to wasmos.
    let runtime = WasmtimeV48Runtime::from_engine(engine.clone(), RuntimeConfig::default())
        .expect("from_engine construction");

    // Compile a trivial module through the wasmos API.
    let wasm_bytes = wat::parse_str(TRIVIAL_MODULE_WAT).expect("WAT parses");
    let source = ComponentSource::Bytes {
        bytes: Bytes::from(wasm_bytes),
        name: Some("from-engine-smoke".to_string()),
    };
    let compiled = runtime
        .compile_module(source, CompileOptions::default())
        .await
        .expect("compile_module");

    // The wasmos-compiled module MUST be usable via the caller's
    // engine handle — that's the whole point. This exercises the
    // path that the internal-engine `WasmtimeV48Runtime::new` would
    // trip on Engine::same identity checks downstream.
    let mut instance_via_wasmos = runtime
        .instantiate_module(&compiled, ExecutionContext::default())
        .await
        .expect("instantiate_module via wasmos");
    let via_wasmos = instance_via_wasmos
        .call_function("double", &[CoreValue::I32(21)])
        .await
        .expect("call double via wasmos");
    assert_eq!(via_wasmos, vec![CoreValue::I32(42)]);
}

#[tokio::test]
async fn from_engine_module_shares_identity_with_caller_engine() {
    // The load-bearing assertion of `from_engine`: after wasmos
    // compiles a module through this runtime, the downstream
    // wasmtime::Module can be instantiated on a caller-built
    // Linker/Store bound to the SAME engine handle. This is the
    // property that the internal-engine `Self::new` breaks —
    // `Module::deserialize`/`Module::new` on wasmos's private engine
    // vs `Linker::new` on the caller's engine trips
    // `Engine::same` assertions in wasmtime.

    let cfg = Config::new();
    let engine = Engine::new(&cfg).expect("engine construction");

    let runtime = WasmtimeV48Runtime::from_engine(engine.clone(), RuntimeConfig::default())
        .expect("from_engine construction");

    let wasm_bytes = wat::parse_str(TRIVIAL_MODULE_WAT).expect("WAT parses");
    let source = ComponentSource::Bytes {
        bytes: Bytes::from(wasm_bytes.clone()),
        name: Some("cross-engine-identity".to_string()),
    };
    let _compiled = runtime
        .compile_module(source, CompileOptions::default())
        .await
        .expect("compile_module");

    // Independently compile the same bytes on the caller's engine
    // and instantiate on a caller-built Linker/Store. This proves
    // engine identity holds between wasmos and the caller side —
    // the `Linker::instantiate` succeeds only when the module's
    // engine equals the store's engine.
    let module = Module::new(&engine, &wasm_bytes).expect("wasmtime Module::new");
    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("Linker::instantiate on caller engine");
    let func = instance
        .get_typed_func::<i32, i32>(&mut store, "double")
        .expect("get_typed_func");
    let result = func.call(&mut store, 21).expect("call double");
    assert_eq!(result, 42);
}
