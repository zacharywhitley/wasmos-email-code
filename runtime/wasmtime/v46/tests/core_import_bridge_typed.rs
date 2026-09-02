//! ADR-0029 D2 typed-args slice — end-to-end test for v46's
//! typed-dispatch path.
//!
//! Mirror of v48's `core_import_bridge_typed.rs`. Verifies the
//! bridge wires typed handlers through `linker.func_new` (sync)
//! and that a scalar handler and a tuple-arg handler both round-
//! trip through wasmtime v46's async engine.

use wasmos_runtime_api::{CoreImportContext, CoreImports, RuntimeResult};
use wasmos_runtime_wasmtime_v46::core_import_bridge;
use wasmtime::{Config, Engine, Linker, Module, Store};

#[tokio::test(flavor = "multi_thread")]
async fn install_typed_core_import_end_to_end() -> Result<(), Box<dyn std::error::Error>> {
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

    let imports = CoreImports::new().register_typed(
        "demo",
        "double",
        |_ctx: &mut CoreImportContext<'_>, n: i32| -> RuntimeResult<i32> { Ok(n * 2) },
    );

    let mut linker: Linker<()> = Linker::new(&engine);
    core_import_bridge::install_core_imports(&mut linker, &module, &imports)?;

    let mut store = Store::new(&engine, ());
    let instance = linker.instantiate_async(&mut store, &module).await?;
    let run = instance.get_typed_func::<i32, i32>(&mut store, "run")?;
    let out = run.call_async(&mut store, 21).await?;
    assert_eq!(out, 42);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_handler_tuple_arg_and_i64_return() -> Result<(), Box<dyn std::error::Error>> {
    let wat = r#"
        (module
            (import "tvm" "alloc" (func $alloc (param i32 i32) (result i64)))
            (func (export "run") (param i32 i32) (result i64)
                local.get 0
                local.get 1
                call $alloc)
        )
    "#;

    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let module = Module::new(&engine, wat)?;

    let imports = CoreImports::new().register_typed(
        "tvm",
        "alloc",
        |_ctx: &mut CoreImportContext<'_>, (region, size): (i32, i32)| -> RuntimeResult<i64> {
            Ok(((region as i64) << 32) | (size as i64))
        },
    );

    let mut linker: Linker<()> = Linker::new(&engine);
    core_import_bridge::install_core_imports(&mut linker, &module, &imports)?;

    let mut store = Store::new(&engine, ());
    let instance = linker.instantiate_async(&mut store, &module).await?;
    let run = instance.get_typed_func::<(i32, i32), i64>(&mut store, "run")?;
    let out = run.call_async(&mut store, (5, 64)).await?;
    assert_eq!(out, 0x0000_0005_0000_0040);
    Ok(())
}
