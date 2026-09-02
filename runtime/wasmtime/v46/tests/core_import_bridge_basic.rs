//! ADR-0029 Phase 6.9.d — end-to-end test for the v46
//! `core_import_bridge::install_core_imports` entry point.
//!
//! Mirror of v48's `core_import_bridge_basic.rs`. Verifies the
//! dynamic (async trait-object) dispatch path wires a
//! wasmos-registered handler into a consumer's own wasmtime v46
//! Linker, and that the guest export -> imported host fn round
//! trip produces the expected value.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    CoreImportContext, CoreImportFn, CoreImports, CoreValue, RuntimeResult,
};
use wasmos_runtime_wasmtime_v46::core_import_bridge;
use wasmtime::{Config, Engine, Linker, Module, Store};

struct DoubleFn;

#[async_trait]
impl CoreImportFn for DoubleFn {
    async fn call(
        &self,
        _ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        let n = match args.as_slice() {
            [CoreValue::I32(n)] => *n,
            _ => return Err(wasmos_runtime_api::RuntimeError::msg("expected [I32]")),
        };
        Ok(vec![CoreValue::I32(n * 2)])
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn install_core_imports_end_to_end() -> Result<(), Box<dyn std::error::Error>> {
    let wat = r#"
        (module
            (import "demo" "double" (func $double (param i32) (result i32)))
            (func (export "run") (param i32) (result i32)
                local.get 0
                call $double)
        )
    "#;

    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let module = Module::new(&engine, wat)?;

    let imports = CoreImports::new().register("demo", "double", Arc::new(DoubleFn));

    let mut linker: Linker<()> = Linker::new(&engine);
    core_import_bridge::install_core_imports(&mut linker, &module, &imports)?;

    let mut store = Store::new(&engine, ());
    let instance = linker.instantiate_async(&mut store, &module).await?;
    let run = instance.get_typed_func::<i32, i32>(&mut store, "run")?;
    let out = run.call_async(&mut store, 21).await?;
    assert_eq!(out, 42);
    Ok(())
}
