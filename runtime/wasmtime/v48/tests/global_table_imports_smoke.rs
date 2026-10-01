//! Phase 6.18 Shape A — Global + Table import wire-up smoke.
//!
//! Instantiates a core module that imports a global + a table,
//! with descriptors supplied via `ExecutionContext::
//! core_global_imports` / `core_table_imports`. Verifies the
//! module instantiates cleanly (imports resolved from the
//! descriptors) and that the exported global getter returns
//! the initial value from the descriptor.

use bytes::Bytes;

use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_api::context::ExecutionContext;
use wasmos_runtime_api::{CoreValue, GlobalDescriptor, Runtime, TableDescriptor, TableElementType};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Imports:
///   env.stack_top: i32 var
///   env.dispatch_table: funcref table (min 4)
/// Exports:
///   read_stack_top() -> i32 — returns global.get(stack_top)
const IMPORTS_MODULE_WAT: &str = r#"
    (module
        (import "env" "stack_top" (global $g (mut i32)))
        (import "env" "dispatch_table" (table 4 funcref))
        (func (export "read_stack_top") (result i32)
            global.get $g))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_wires_global_and_table_imports_from_context() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");

    let bytes = Bytes::from(wat::parse_str(IMPORTS_MODULE_WAT).unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("imports-module".to_string()),
    };
    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile");

    let ctx = ExecutionContext::new()
        .with_global_import(
            "env",
            "stack_top",
            GlobalDescriptor {
                initial: CoreValue::I32(0xCAFE_BABE_u32 as i32),
                mutable: true,
            },
        )
        .with_table_import(
            "env",
            "dispatch_table",
            TableDescriptor {
                element: TableElementType::FuncRef,
                min_slots: 4,
                max_slots: None,
            },
        )
        .with_fuel(1_000_000);

    let mut instance = runtime
        .instantiate_module(&compiled, ctx)
        .await
        .expect("instantiate with global+table imports wired from context");

    let out = instance
        .call_function("read_stack_top", &[])
        .await
        .expect("call read_stack_top");
    assert_eq!(
        out,
        vec![CoreValue::I32(0xCAFE_BABE_u32 as i32)],
        "exported getter returns the descriptor's initial value"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_without_imports_still_works() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");

    let bytes = Bytes::from(wat::parse_str("(module)").unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("empty".to_string()),
    };
    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile");

    // Empty context; empty core_global_imports + core_table_imports.
    let ctx = ExecutionContext::new();
    let _instance = runtime
        .instantiate_module(&compiled, ctx)
        .await
        .expect("empty maps → no-op");
}
