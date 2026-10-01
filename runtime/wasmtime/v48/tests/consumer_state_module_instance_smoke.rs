//! Phase 6.14 — consumer_state carrier on ModuleInstance smoke.
//!
//! Instantiate a core module with a caller-supplied consumer state,
//! then reach it back through `ModuleInstance::consumer_state_mut`
//! and mutate it. Verifies:
//!   1. `context.consumer_state` moves into the instance handle.
//!   2. `consumer_state_mut` returns a live `&mut dyn Any` that
//!      downcasts to the concrete type.
//!   3. Mutations persist across the accessor calls (the state is
//!      owned by the instance, not a temporary).

use bytes::Bytes;

use wasmos_runtime_api::Runtime;
use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_api::context::ExecutionContext;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[derive(Debug)]
struct MyState {
    counter: u32,
    label: String,
}

const EMPTY_MODULE_WAT: &str = "(module)";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consumer_state_survives_instantiation_and_mutates() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");
    let bytes = Bytes::from(wat::parse_str(EMPTY_MODULE_WAT).unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("empty".to_string()),
    };
    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile");

    let ctx = ExecutionContext::new().with_consumer_state(MyState {
        counter: 0,
        label: "init".to_string(),
    });
    let mut instance = runtime
        .instantiate_module(&compiled, ctx)
        .await
        .expect("instantiate");

    {
        let state = instance.consumer_state_mut().expect("state present");
        let my = state
            .downcast_mut::<MyState>()
            .expect("downcast to MyState");
        assert_eq!(my.counter, 0);
        assert_eq!(my.label, "init");
        my.counter = 42;
        my.label = "mutated".to_string();
    }

    // Reach it again; mutations persist.
    {
        let state = instance.consumer_state_mut().expect("state still present");
        let my = state.downcast_mut::<MyState>().expect("still downcasts");
        assert_eq!(my.counter, 42);
        assert_eq!(my.label, "mutated");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consumer_state_absent_returns_none() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 runtime");
    let bytes = Bytes::from(wat::parse_str(EMPTY_MODULE_WAT).unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("empty".to_string()),
    };
    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile");

    // Default ExecutionContext, no consumer_state set.
    let ctx = ExecutionContext::new();
    let mut instance = runtime
        .instantiate_module(&compiled, ctx)
        .await
        .expect("instantiate");

    assert!(
        instance.consumer_state_mut().is_none(),
        "no consumer_state supplied → None"
    );
}
