//! End-to-end test for the host-side
//! `ModuleInstance::compile_module_and_install_into_table`
//! primitive.
//!
//! Motivating workload: fiji-jit-broker's `JitBroker::arm_threshold`
//! runs host-side (outside a guest callback) and needs to install a
//! JIT-compiled body into a parent instance's indirect-function
//! table with `env.memory` + `env.__indirect_function_table`
//! satisfied by the parent's own exports. The callback-scope
//! `CoreImportContext::compile_module_and_install_into_table`
//! doesn't help: (a) reachable only inside a guest callback,
//! (b) instantiates the inner module with an empty imports slice.
//!
//! This host-side variant closes both gaps: reachable from the
//! consumer surface after `Runtime::instantiate_module`, and lets
//! the caller wire inner-module imports to the parent instance's
//! own exports via `CallerExportImport`.

use bytes::Bytes;
use wasmos_runtime_api::{
    CallerExportImport, CompileOptions, ComponentSource, CoreValue, ExecutionContext, Runtime,
    RuntimeConfig,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Parent host module: exports a memory and a funcref table so the
/// nested JIT-shaped module can import them.
const PARENT_WAT: &str = r#"
    (module
      (memory (export "memory") 1)
      (table (export "__indirect_function_table") 1 funcref)
      (func (export "table_size") (result i32)
        i32.const 1))
"#;

/// Inner "JIT-shaped" module: imports env.memory + env.__indirect_function_table
/// (exactly the shape fiji-jit-broker emits with W3-α field access +
/// W3-β pre-resolved invokes), exports a single func "jit_func".
///
/// The func writes 0xCAFEBABE at address 0 in the imported memory
/// then returns 1042 — proves the import binding is real, not a
/// wasmtime auto-fallback.
const INNER_WAT: &str = r#"
    (module
      (import "env" "memory" (memory 1))
      (import "env" "__indirect_function_table" (table 1 funcref))
      (func (export "jit_func") (param i32) (result i32)
        i32.const 0
        i32.const 0xcafebabe
        i32.store
        local.get 0
        i32.const 1000
        i32.add))
"#;

/// Inner "self-contained" module: no imports, exports "jit_func".
/// Used to prove the primitive still handles the empty-imports
/// case for `fiji_jit_instantiate_into_table`-style callers.
const INNER_SELF_CONTAINED_WAT: &str = r#"
    (module
      (func (export "jit_func") (param i32) (result i32)
        local.get 0
        i32.const 500
        i32.add))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_and_install_with_env_memory_and_table_imports() {
    let parent_wasm: Vec<u8> = wat::parse_str(PARENT_WAT).expect("parent wat");
    let inner_wasm: Vec<u8> = wat::parse_str(INNER_WAT).expect("inner wat");

    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
    let compiled = rt
        .compile_module(
            ComponentSource::Bytes {
                bytes: Bytes::from(parent_wasm),
                name: None,
            },
            CompileOptions::default(),
        )
        .await
        .expect("compile parent");

    let mut instance = rt
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate parent");

    let imports = [
        CallerExportImport::new("env", "memory", "memory"),
        CallerExportImport::new(
            "env",
            "__indirect_function_table",
            "__indirect_function_table",
        ),
    ];

    let tidx = instance
        .compile_module_and_install_into_table(
            &inner_wasm,
            "jit_func",
            "__indirect_function_table",
            &imports,
        )
        .await
        .expect("compile_module_and_install_into_table");

    // Initial parent table size was 1, so grow-by-1 returns
    // previous size == 1. That's the new slot index.
    assert_eq!(tidx, 1);

    // Dispatch the installed func via call_indirect at slot 1 with
    // arg = 42; expect 1042 back AND 0xCAFEBABE at memory[0..4].
    let results = instance
        .call_indirect(
            "__indirect_function_table",
            tidx,
            &[CoreValue::I32(42)],
        )
        .await
        .expect("call_indirect");
    assert_eq!(results, vec![CoreValue::I32(1042)]);

    let mut buf = [0u8; 4];
    instance
        .read_memory("memory", 0, &mut buf)
        .await
        .expect("read memory");
    assert_eq!(u32::from_le_bytes(buf), 0xCAFEBABE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_and_install_self_contained_no_imports() {
    let parent_wasm: Vec<u8> = wat::parse_str(PARENT_WAT).expect("parent wat");
    let inner_wasm: Vec<u8> = wat::parse_str(INNER_SELF_CONTAINED_WAT).expect("inner wat");

    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
    let compiled = rt
        .compile_module(
            ComponentSource::Bytes {
                bytes: Bytes::from(parent_wasm),
                name: None,
            },
            CompileOptions::default(),
        )
        .await
        .expect("compile parent");
    let mut instance = rt
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate parent");

    // Empty imports slice — the self-contained case.
    let tidx = instance
        .compile_module_and_install_into_table(
            &inner_wasm,
            "jit_func",
            "__indirect_function_table",
            &[],
        )
        .await
        .expect("compile_module_and_install_into_table");
    assert_eq!(tidx, 1);

    let results = instance
        .call_indirect(
            "__indirect_function_table",
            tidx,
            &[CoreValue::I32(42)],
        )
        .await
        .expect("call_indirect");
    assert_eq!(results, vec![CoreValue::I32(542)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_and_install_missing_caller_export_errors() {
    let parent_wasm: Vec<u8> = wat::parse_str(PARENT_WAT).expect("parent wat");
    let inner_wasm: Vec<u8> = wat::parse_str(INNER_WAT).expect("inner wat");

    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
    let compiled = rt
        .compile_module(
            ComponentSource::Bytes {
                bytes: Bytes::from(parent_wasm),
                name: None,
            },
            CompileOptions::default(),
        )
        .await
        .expect("compile parent");
    let mut instance = rt
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate parent");

    // Bind env.memory to a caller export that doesn't exist.
    let imports = [CallerExportImport::new("env", "memory", "nonexistent")];

    let err = instance
        .compile_module_and_install_into_table(
            &inner_wasm,
            "jit_func",
            "__indirect_function_table",
            &imports,
        )
        .await
        .expect_err("should error on missing caller export");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("nonexistent") || msg.contains("no export"),
        "unexpected error shape: {msg}"
    );
}
