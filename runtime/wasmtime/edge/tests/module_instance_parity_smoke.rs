//! Edge-adapter parity smoke suite covering the ModuleInstance
//! primitives that landed on v48 first + the Phase 6.18 core-
//! global / core-table imports on `instantiate_module`.
//!
//! Kept as one test file so the whole edge/v48 delta is
//! auditable in one place. Each `#[test]` mirrors a specific v48
//! smoke test (same fixture WAT, same assertion shape); the
//! comment above each names its v48 counterpart.

use bytes::Bytes;

use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_api::context::ExecutionContext;
use wasmos_runtime_api::{
    CoreValue, GlobalDescriptor, Runtime, TableDescriptor, TableElementType,
};
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

// ─── memory_view + read/write/grow_memory (v48 memory_view_smoke.rs) ─

const MEMORY_MODULE_WAT: &str = r#"
    (module
        (memory (export "mem") 1)
        (func (export "write_i32") (param i32 i32)
            local.get 0
            local.get 1
            i32.store))
"#;

async fn compile_mem_module(runtime: &WasmtimeEdgeRuntime)
    -> wasmos_runtime_api::component::CompiledModule
{
    let bytes = Bytes::from(wat::parse_str(MEMORY_MODULE_WAT).unwrap());
    runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes,
                name: Some("mem-module".to_string()),
            },
            Default::default(),
        )
        .await
        .expect("compile")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_view_zero_copy_round_trip() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let compiled = compile_mem_module(&runtime).await;
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");

    {
        let mut view = instance.memory_view("mem").expect("memory_view mem");
        assert!(view.size_pages() >= 1, "memory has at least 1 page");
        let bs = view.bytes_mut();
        bs[0..4].copy_from_slice(&0xdeadbeefu32.to_le_bytes());
    }
    {
        let view = instance.memory_view("mem").expect("memory_view mem");
        let bs = view.bytes();
        let val = u32::from_le_bytes([bs[0], bs[1], bs[2], bs[3]]);
        assert_eq!(val, 0xdeadbeef, "host-side write visible via memory_view");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_view_missing_export_errors() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let compiled = compile_mem_module(&runtime).await;
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");
    assert!(instance.memory_view("nope").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_and_write_memory_round_trip() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let compiled = compile_mem_module(&runtime).await;
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");

    instance
        .write_memory("mem", 16, b"hello")
        .await
        .expect("write_memory");
    let mut buf = [0u8; 5];
    instance
        .read_memory("mem", 16, &mut buf)
        .await
        .expect("read_memory");
    assert_eq!(&buf, b"hello");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grow_memory_returns_previous_page_count() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let compiled = compile_mem_module(&runtime).await;
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");
    let before = instance.memory_size("mem").await.expect("memory_size");
    let prev_pages = instance.grow_memory("mem", 1).await.expect("grow_memory");
    let after = instance.memory_size("mem").await.expect("memory_size");
    // grow returns the previous page count; size grew by exactly one page.
    assert_eq!(prev_pages, 1);
    assert_eq!(after, before + 64 * 1024);
}

// ─── consumer_state (v48 consumer_state_module_instance_smoke.rs) ─

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consumer_state_survives_instantiation() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let compiled = compile_mem_module(&runtime).await;

    #[derive(Debug, PartialEq, Eq)]
    struct MyState {
        counter: u32,
        label: String,
    }

    // `with_consumer_state<T>` boxes internally — passing a bare
    // T (not `Box::new(T)`) keeps the TypeId as `MyState` so
    // downcast_mut::<MyState>() recovers it. Wrapping in Box first
    // stores `Box<Box<MyState>>` and the downcast fails.
    let ctx = ExecutionContext::new().with_consumer_state(MyState {
        counter: 42,
        label: "edge-parity".into(),
    });

    let mut instance = runtime
        .instantiate_module(&compiled, ctx)
        .await
        .expect("instantiate");
    let state = instance
        .consumer_state_mut()
        .expect("consumer_state should be Some")
        .downcast_mut::<MyState>()
        .expect("downcast to MyState");
    assert_eq!(state.counter, 42);
    assert_eq!(state.label, "edge-parity");
    state.counter += 1;
    // Round-trip: mutation visible on the next fetch.
    let again = instance
        .consumer_state_mut()
        .unwrap()
        .downcast_mut::<MyState>()
        .unwrap();
    assert_eq!(again.counter, 43);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consumer_state_absent_when_none_supplied() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let compiled = compile_mem_module(&runtime).await;
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");
    assert!(instance.consumer_state_mut().is_none());
}

// ─── call_indirect ──────────────────────────────────────────────

const INDIRECT_TABLE_MODULE_WAT: &str = r#"
    (module
        (type $void_i32 (func (result i32)))
        (func $return_seven (result i32) i32.const 7)
        (table (export "funcs") 1 funcref)
        (elem (i32.const 0) $return_seven))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_indirect_invokes_table_slot() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let bytes = Bytes::from(wat::parse_str(INDIRECT_TABLE_MODULE_WAT).unwrap());
    let compiled = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes,
                name: Some("indirect-module".to_string()),
            },
            Default::default(),
        )
        .await
        .expect("compile");
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");

    let out = instance
        .call_indirect("funcs", 0, &[])
        .await
        .expect("call_indirect slot 0");
    assert_eq!(out, vec![CoreValue::I32(7)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_indirect_out_of_bounds_errors() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let bytes = Bytes::from(wat::parse_str(INDIRECT_TABLE_MODULE_WAT).unwrap());
    let compiled = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes,
                name: Some("indirect-module".to_string()),
            },
            Default::default(),
        )
        .await
        .expect("compile");
    let mut instance = runtime
        .instantiate_module(&compiled, ExecutionContext::new())
        .await
        .expect("instantiate");

    let err = instance
        .call_indirect("funcs", 99, &[])
        .await
        .expect_err("out-of-bounds slot must error");
    assert!(err.to_string().contains("out-of-bounds"), "got {err}");
}

// ─── Phase 6.18 core_global + core_table imports (v48 global_table_imports_smoke.rs) ─

const IMPORTS_MODULE_WAT: &str = r#"
    (module
        (import "env" "stack_top" (global $g (mut i32)))
        (import "env" "dispatch_table" (table 4 funcref))
        (func (export "read_stack_top") (result i32)
            global.get $g))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instantiate_module_wires_global_and_table_imports_from_context() {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("edge runtime");
    let bytes = Bytes::from(wat::parse_str(IMPORTS_MODULE_WAT).unwrap());
    let compiled = runtime
        .compile_module(
            ComponentSource::Bytes {
                bytes,
                name: Some("imports-module".to_string()),
            },
            Default::default(),
        )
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
        );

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
